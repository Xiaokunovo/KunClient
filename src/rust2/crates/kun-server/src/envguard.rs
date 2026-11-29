//! 环境检测 → 时限封禁（2026-09-30）。server.js 对应大段逻辑的移植：
//!   · LOW 信号只记录；MID 按自然日累积达阈值才封；HIGH 立即封；
//!   · MITM 三项信号（intercept_tool/proxy_intercept/root_ca_injected）24h ≥2 种组合升级 high；
//!   · 工作人员（admin/developer）豁免；env_auto_ban_enabled=0 全部只记录；
//!   · 熔断：同 build 1 小时内 ≥N(默认5) 个不同账号报 challenge_fail/nonce_invalid/bad_hmac → 不封；
//!   · 匿名（未登录）按 IP 封；
//!   · 封禁只拦新请求、绝不主动踢人。

use std::collections::HashMap;
use std::sync::Arc;

use chrono::Utc;
use serde_json::json;

use crate::auth;
use crate::db::{get_setting, save_db};
use crate::mail;
use crate::state::AppState;
use crate::util::{is_time_active, now_iso};

pub fn signal_level(signal: &str) -> &'static str {
    match signal {
        "challenge_fail" | "nonce_invalid" | "multi_instance" => "high",
        "bad_hmac" | "integrity_fail" | "debug_bypassed" | "inline_hook" | "injected_module"
        | "intercept_tool" | "proxy_intercept" | "root_ca_injected" | "known_tool" => "mid",
        _ => "low",
    }
}

pub fn env_auto_ban_enabled(state: &AppState) -> bool {
    get_setting(&state.db, "env_auto_ban_enabled", "1") == "1"
}
pub fn env_high_days(state: &AppState) -> i64 {
    get_setting(&state.db, "env_ban_high_days", "7").trim().parse().unwrap_or(7)
}
pub fn env_mid_days(state: &AppState) -> i64 {
    get_setting(&state.db, "env_ban_mid_days", "3").trim().parse().unwrap_or(3)
}
pub fn env_mid_threshold(state: &AppState) -> i64 {
    get_setting(&state.db, "env_mid_strike_threshold", "3").trim().parse().unwrap_or(3)
}
pub fn env_ban_ip_hours(state: &AppState) -> i64 {
    get_setting(&state.db, "env_ban_ip_hours", "6").trim().parse().unwrap_or(6)
}

pub const MITM_SIGNALS: [&str; 3] = ["intercept_tool", "proxy_intercept", "root_ca_injected"];
pub const MID_NEEDS_COMPANY: [&str; 2] = ["known_tool", "proxy_intercept"];
pub const BREAKER_SIGNALS: [&str; 3] = ["bad_hmac", "challenge_fail", "nonce_invalid"];
pub const ANON_BAN_SIGNALS: [&str; 5] = [
    "challenge_fail",
    "nonce_invalid",
    "integrity_fail",
    "inline_hook",
    "injected_module",
];

pub fn record_env_report(
    state: &AppState,
    user_id: i64,
    username: &str,
    level: &str,
    signal: &str,
    detail: &str,
    build: &str,
    ip: &str,
) {
    let _ = state.db.run(
        "INSERT INTO env_reports (user_id, username, level, signal, detail, build, ip) VALUES (?,?,?,?,?,?,?)",
        vec![
            user_id.into(),
            username.chars().take(200).collect::<String>().into(),
            level.into(),
            signal.into(),
            detail.chars().take(500).collect::<String>().into(),
            build.chars().take(40).collect::<String>().into(),
            ip.into(),
        ],
    );
}

/// 该账号 24 小时内是否出现过硬 MID 信号（不含配置类两条）
pub fn has_hard_mid_today(state: &AppState, user_id: i64) -> bool {
    state.db.count(
        "SELECT COUNT(*) FROM env_reports WHERE user_id=? AND signal IN ('bad_hmac','integrity_fail','debug_bypassed','inline_hook','injected_module','intercept_tool','root_ca_injected') AND datetime(created_at) > datetime('now', '-1 day')",
        vec![user_id.into()],
    ) > 0
}

/// 同账号 24h 内 MITM 特征种类 ≥2（计数含本次）
pub fn mitm_combo_hit(state: &AppState, user_id: i64) -> bool {
    state.db.count(
        "SELECT COUNT(DISTINCT signal) FROM env_reports WHERE user_id=? AND signal IN ('intercept_tool','proxy_intercept','root_ca_injected') AND datetime(created_at) > datetime('now', '-1 day')",
        vec![user_id.into()],
    ) >= 2
}

pub fn mitm_combo_hit_by_ip(state: &AppState, ip: &str) -> bool {
    if ip.trim().is_empty() {
        return false;
    }
    state.db.count(
        "SELECT COUNT(DISTINCT signal) FROM env_reports WHERE ip=? AND user_id=0 AND signal IN ('intercept_tool','proxy_intercept','root_ca_injected') AND datetime(created_at) > datetime('now', '-1 day')",
        vec![ip.into()],
    ) >= 2
}

/// 熔断：同 build 1 小时内 ≥N（默认5）个**不同账号**报熔断信号 → 该 build 不封
pub fn env_breaker_tripped(state: &AppState, build: &str) -> bool {
    let b = build.trim();
    if b.is_empty() {
        return false;
    }
    let need = get_setting(&state.db, "env_breaker_accounts", "5").trim().parse::<i64>().unwrap_or(5);
    let c = state.db.count(
        "SELECT COUNT(DISTINCT user_id) FROM env_reports WHERE signal IN ('bad_hmac','challenge_fail','nonce_invalid') AND build=? AND datetime(created_at) > datetime('now', '-1 hour')",
        vec![b.into()],
    );
    if c >= need {
        eprintln!(
            "[EnvBreaker] build {} 近 1 小时内有 {} 个账号触发熔断信号 —— 疑似密钥/版本失配，自动封禁已熔断",
            b, c
        );
        return true;
    }
    false
}

pub fn auto_ban_count(state: &AppState, user_id: i64, days: i64) -> i64 {
    if user_id == 0 {
        return 0;
    }
    state.db.count(
        &format!("SELECT COUNT(*) FROM env_bans WHERE user_id=? AND datetime(created_at) > datetime('now', '-{} days')", days),
        vec![user_id.into()],
    )
}

/// 封禁截止 ISO（N 天后；days<=0 则为现在）
pub fn ban_until_iso(days: i64) -> String {
    let n = if days > 0 { days } else { 0 };
    (Utc::now() + chrono::Duration::milliseconds(n * crate::util::DAY_MS))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// 落一次时限封禁（重复违规升级：第 1 次基础天数；第 2~3 次 ×2；第 4 次起 ×3；封顶 30 天）
pub fn apply_timed_ban(
    state: &Arc<AppState>,
    user_id: i64,
    username: &str,
    days: i64,
    reason: &str,
    level: &str,
) -> (String, i64) {
    let base = days.max(1);
    let prior = auto_ban_count(state, user_id, 90);
    let mult = if prior >= 3 {
        3
    } else if prior >= 1 {
        2
    } else {
        1
    };
    let final_days = (base * mult).min(30);
    let until = ban_until_iso(final_days);
    let _ = state.db.run(
        "UPDATE users SET banned_until=?, ban_reason=?, ban_level=? WHERE id=?",
        vec![until.clone().into(), reason.chars().take(200).collect::<String>().into(), level.into(), user_id.into()],
    );
    let _ = state.db.run(
        "INSERT INTO env_bans (user_id, level, days, reason, created_at) VALUES (?,?,?,?,?)",
        vec![user_id.into(), level.into(), final_days.into(), reason.chars().take(200).collect::<String>().into(), now_iso().into()],
    );
    save_db();
    let extra = if mult > 1 {
        format!("，90 天内第 {} 次违规 ×{}", prior + 1, mult)
    } else {
        String::new()
    };
    eprintln!(
        "[EnvBan] 账号 #{} {} 自动封禁 {} 天（{}）{}：{}",
        user_id, username, final_days, level, extra, reason
    );
    // 不 await：SMTP 可能几秒；失败已在 send_account_mail 内吞掉
    let info = mail::AccountMailInfo {
        reason: reason.to_string(),
        until: until.clone(),
        level: level.to_string(),
        days: final_days,
        ..Default::default()
    };
    let state2 = Arc::clone(state);
    let uname = username.to_string();
    tokio::spawn(async move {
        let user = json!({ "id": user_id, "username": uname });
        let _ = mail::send_account_mail(&state2, "ban", Some(&user), &info).await;
    });
    (until, final_days)
}

/// 分级处置。永远先落流水再谈处置。返回结果 JSON（含 banned/until/days...）
pub fn evaluate_env_signal(
    state: &Arc<AppState>,
    user: &serde_json::Value,
    signal: &str,
    detail: &str,
    build: &str,
    ip: &str,
) -> serde_json::Value {
    let level = signal_level(signal);
    let user_id = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let username = user.get("username").and_then(|v| v.as_str()).unwrap_or("").to_string();
    record_env_report(state, user_id, &username, level, signal, detail, build, ip);

    let role = user.get("role").and_then(|v| v.as_str()).unwrap_or("user");
    if role == "developer" || role == "admin" {
        return json!({ "level": level, "banned": false, "note": "工作人员账号豁免" });
    }
    if !env_auto_ban_enabled(state) {
        return json!({ "level": level, "banned": false, "note": "自动封禁总开关已关闭" });
    }
    if level == "low" {
        return json!({ "level": level, "banned": false, "note": "弱信号只记录，不参与自动封禁" });
    }
    if BREAKER_SIGNALS.contains(&signal) && env_breaker_tripped(state, build) {
        return json!({ "level": level, "banned": false, "note": "同类信号批量出现，疑似密钥/版本失配，已熔断" });
    }

    if level == "high" {
        // 多开是「账号共享」：按 MID 档天数，但仍立即封、不等累积
        let days = if signal == "multi_instance" {
            env_mid_days(state)
        } else {
            env_high_days(state)
        };
        let reason = format!("{}: {}", signal, detail);
        let (until, final_days) = apply_timed_ban(state, user_id, &username, days, &reason, "high");
        return json!({ "level": level, "banned": true, "until": until, "days": final_days });
    }

    // MITM 组合判据（优先于 MID 累积）
    if MITM_SIGNALS.contains(&signal) && mitm_combo_hit(state, user_id) {
        let reason = format!("{} 组合命中（24h 内 ≥2 类中间人特征）: {}", signal, detail);
        let (until, final_days) = apply_timed_ban(state, user_id, &username, env_high_days(state), &reason, "high");
        return json!({
            "level": "high", "banned": true, "until": until, "days": final_days,
            "combo": true, "source": signal,
        });
    }

    // 「配置类」MID 信号：单独出现只记录
    if MID_NEEDS_COMPANY.contains(&signal) && !has_hard_mid_today(state, user_id) {
        return json!({ "level": level, "banned": false, "note": "该信号单独出现时只记录，不单独封禁" });
    }

    // MID：按自然日累积，达阈值才封
    let today = Utc::now().format("%Y-%m-%d").to_string();
    let mid_strike = user.get("mid_strike").and_then(|v| v.as_i64()).unwrap_or(0);
    let mid_strike_day = user.get("mid_strike_day").and_then(|v| v.as_str()).unwrap_or("");
    let strike = if mid_strike_day == today { mid_strike + 1 } else { 1 };
    let _ = state.db.run(
        "UPDATE users SET mid_strike=?, mid_strike_day=? WHERE id=?",
        vec![strike.into(), today.clone().into(), user_id.into()],
    );
    save_db();
    let threshold = env_mid_threshold(state);
    if strike < threshold {
        return json!({ "level": level, "banned": false, "strike": strike, "need": threshold, "note": "MID 信号累积中，未达阈值" });
    }
    let reason = format!("{} ×{}: {}", signal, strike, detail);
    let (until, final_days) = apply_timed_ban(state, user_id, &username, env_mid_days(state), &reason, "mid");
    json!({ "level": level, "banned": true, "until": until, "days": final_days, "strike": strike })
}

/// 匿名（未登录）上报的处置 —— 按 IP。只落流水 / 封 IP，不累积账号级字段。
pub fn evaluate_anon_env_signal(
    state: &Arc<AppState>,
    ip: &str,
    signal: &str,
    detail: &str,
    build: &str,
) -> serde_json::Value {
    let level = signal_level(signal);
    record_env_report(state, 0, "", level, signal, detail, build, ip);
    if level == "low" {
        return json!({ "level": level, "banned": false, "note": "弱信号只记录，不参与自动封禁" });
    }
    if !env_auto_ban_enabled(state) {
        return json!({ "level": level, "banned": false, "note": "自动封禁总开关已关闭" });
    }
    if BREAKER_SIGNALS.contains(&signal) && env_breaker_tripped(state, build) {
        return json!({ "level": level, "banned": false, "note": "同类信号批量出现，疑似密钥/版本失配，已熔断" });
    }
    let combo = MITM_SIGNALS.contains(&signal) && mitm_combo_hit_by_ip(state, ip);
    if !ANON_BAN_SIGNALS.contains(&signal) && !combo {
        let note = if MITM_SIGNALS.contains(&signal) {
            "未登录：单条中间人特征只记录，组合成立才封 IP"
        } else {
            "未登录：该信号只记录，不封 IP"
        };
        return json!({ "level": level, "banned": false, "ip": true, "note": note });
    }
    let hours = env_ban_ip_hours(state);
    // 已被封着的出口不续封、不重复发信
    let already = banned_ip_row(state, ip);
    let reason = format!(
        "匿名环境检测 {}: {} {}{}",
        level,
        signal,
        detail,
        if combo { "（中间人组合）" } else { "" }
    );
    let until = ban_ip(state, ip, hours, &reason);
    if until.is_some() && already.is_none() {
        let state2 = Arc::clone(state);
        let ip2 = ip.to_string();
        let build2 = build.to_string();
        let detail2 = detail.to_string();
        let signal2 = signal.to_string();
        let level2 = level.to_string();
        let combo2 = combo;
        tokio::spawn(async move {
            let _ = mail::send_dev_alert(
                &state2,
                "【KunClient】未登录客户端触发环境封禁",
                &[
                    format!("来源 IP：{}", ip2),
                    format!("命中信号：{}（{}）{}", signal2, level2, if combo2 { " · 中间人组合" } else { "" }),
                    format!("详情：{}", if detail2.is_empty() { "-" } else { &detail2 }),
                    format!("客户端版本：{}", if build2.is_empty() { "-" } else { &build2 }),
                    format!("处置：已封禁该 IP {} 小时", hours),
                    format!("时间：{}", now_iso()),
                    "解封方式：控制台 → IP 封禁 → 删除该条目".to_string(),
                ],
            )
            .await;
        });
    }
    json!({ "level": level, "banned": until.is_some(), "until": until, "hours": hours, "ip": true, "combo": combo })
}

/// 按 IP 封禁（写 banned_ips 表；拦截在中间件）
pub fn ban_ip(state: &AppState, ip: &str, hours: i64, reason: &str) -> Option<String> {
    let clean = ip.trim();
    if clean.is_empty() || hours <= 0 {
        return None;
    }
    let expire_at = (Utc::now() + chrono::Duration::hours(hours))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let _ = state.db.run(
        "INSERT OR REPLACE INTO banned_ips (ip, reason, created_by, created_at, expire_at) VALUES (?,?,?,?,?)",
        vec![
            clean.into(),
            reason.chars().take(200).collect::<String>().into(),
            None::<i64>.into(),
            now_iso().into(),
            expire_at.clone().into(),
        ],
    );
    save_db();
    eprintln!("[EnvBan] IP {} 自动封禁 {} 小时：{}", clean, hours, reason);
    Some(expire_at)
}

/// 生效中的封禁记录；已过期 / 表不存在一律 None（= 不拦）
pub fn banned_ip_row(state: &AppState, ip: &str) -> Option<serde_json::Value> {
    if ip.trim().is_empty() {
        return None;
    }
    let row = state
        .db
        .query_one(
            "SELECT ip, reason, expire_at, created_at FROM banned_ips WHERE ip = ?",
            vec![ip.into()],
        )
        .ok()
        .flatten()?;
    let expire = row.get("expire_at").and_then(|v| v.as_str()).unwrap_or("");
    if !expire.is_empty() && !is_time_active(expire) {
        return None;
    }
    Some(row)
}

/// bannedIpRow → 用户可见的拦截文案
pub fn ban_ip_message(row: &serde_json::Value) -> String {
    let expire = row.get("expire_at").and_then(|v| v.as_str()).unwrap_or("");
    let until = if expire.is_empty() {
        "（永久封禁）".to_string()
    } else {
        format!("（封禁至 {}）", expire.chars().take(10).collect::<String>())
    };
    let reason = row.get("reason").and_then(|v| v.as_str()).unwrap_or("");
    format!(
        "你的 IP 已被管理员封禁{}{}",
        until,
        if reason.is_empty() { String::new() } else { format!("：{}", reason) }
    )
}


