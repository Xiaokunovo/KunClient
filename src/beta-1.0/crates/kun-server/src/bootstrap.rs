//! 启动播种：建表 → 默认设置 → 管理员/开发者播种 → 卡密样例 → 订阅系统初始化 →
//! VIP 回填 → 一次性合规清理 → 客户端日志目录清理。
//! 失败只告警、不退出（与 Node 一致——订阅坏掉不应连累登录等既有功能）。

use std::sync::Arc;

use crate::db::{get_setting, seed_setting, set_setting};
use crate::state::AppState;

pub fn bootstrap(state: &Arc<AppState>) -> Result<(), String> {
    // ① 建全部表（users / 环境检测 / 订阅……）
    state.db.init_schema().map_err(|e| format!("init_schema: {}", e))?;
    crate::subscription::init_schema(state).map_err(|e| format!("subscription init_schema: {}", e))?;

    // ② 默认设置（只补不覆盖；Node 的 seedSetting 语义）
    let cfg = &state.config;
    let seeds: &[(&str, String)] = &[
        ("login_mail_notify", "1".into()),
        ("version", "1.0.4".into()),
        ("download_url", format!("{}/assets/KunClient.exe", cfg.public_url)),
        ("build_date", "2026-09-13".into()),
        ("changelog", "1. 全新 Fluent UI 界面\n2. EDL 页面重构与性能优化\n3. 用户信息移至设置\n4. 多项问题修复与体验优化".into()),
        ("force_update", "1".into()),
        ("min_client_version", String::new()),
        ("download_guard", "off".into()),
        ("env_ban_ip_hours", "24".into()),
        ("client_log_retention_days", "30".into()),
        ("dev_alert_email", String::new()),
        ("env_auto_ban_enabled", "1".into()),
        ("env_ban_high_days", "7".into()),
        ("env_ban_mid_days", "3".into()),
        ("env_mid_strike_threshold", "3".into()),
        ("env_multi_instance_threshold", "3".into()),
        ("env_breaker_accounts", "5".into()),
        ("admin_email", cfg.admin_email.clone()),
        ("feedback_notify", "1".into()),
        ("announcement", String::new()),
        ("tool_expire", String::new()),
        ("paid_mode", "0".into()),
        ("vip_required", "0".into()),
        ("vip_trial_days", "0".into()),
        ("vip_price_note", String::new()),
        ("site_stage", "beta".into()),
        ("site_download_enabled", "1".into()),
        ("internal_stage", "0".into()),
        ("cloud_update_enabled", "1".into()),
        (
            "subscription_enforced",
            if cfg.subscription.enforced { "1".into() } else { "0".into() },
        ),
        ("subscription_trial_days", cfg.subscription.trial_days.max(0).to_string()),
        ("subscription_trial_enabled",
            if cfg.subscription.trial_enabled { "1".into() } else { "0".into() },
        ),
        // 数据库自动整理（2026-11）：默认开启，24 小时一轮
        ("auto_maintenance_enabled", "1".into()),
        ("maintenance_interval_hours", "24".into()),
        ("env_report_retention_days", "90".into()),
    ];
    for (k, v) in seeds {
        seed_setting(&state.db, k, v);
    }

    // ③ 管理员播种（admin.password 为空则跳过；admin.sync=true 时每次启动强制同步密码）
    let admin_user = cfg.admin.username.trim().to_string();
    let admin_pass = cfg.admin.password.clone();
    if admin_pass.trim().is_empty() {
        eprintln!("[配置] 未配置管理员密码（config.local.json → admin.password 或环境变量 KUN_SERVER_ADMIN_PASS），跳过管理员账号播种/同步");
    } else {
        let exists = state
            .db
            .query_one("SELECT id FROM users WHERE username = ?", vec![admin_user.clone().into()])
            .ok()
            .flatten()
            .is_some();
        if !exists {
            let _ = state.db.run(
                "INSERT INTO users (username, password, role, status) VALUES (?, ?, 'admin', 'active')",
                vec![admin_user.clone().into(), crate::routes::hash_password(&admin_pass).into()],
            );
        } else if cfg.admin.sync {
            let _ = state.db.run(
                "UPDATE users SET password = ? WHERE username = ?",
                vec![crate::routes::hash_password(&admin_pass).into(), admin_user.clone().into()],
            );
        }
    }

    // ④ 开发者播种（最高权，全局唯一；已存在则校正为 developer）
    let dev_user = cfg.developer.username.trim().to_string();
    if dev_user.is_empty() {
        eprintln!("[配置] 未配置开发者账号（config.local.json → developer.username），跳过开发者播种");
    } else {
        let dev_pass = cfg.developer.password.clone();
        let dev_row = state
            .db
            .query_one("SELECT id, role FROM users WHERE username = ?", vec![dev_user.clone().into()])
            .ok()
            .flatten();
        match dev_row {
            None => {
                if dev_pass.trim().is_empty() {
                    eprintln!("[配置] 开发者账号「{}」不存在，且未配置 developer.password，无法创建", dev_user);
                } else {
                    let _ = state.db.run(
                        "INSERT INTO users (username, password, role, status) VALUES (?, ?, 'developer', 'active')",
                        vec![dev_user.clone().into(), crate::routes::hash_password(&dev_pass).into()],
                    );
                    eprintln!("[配置] 已创建开发者账号「{}」（最高权）", dev_user);
                }
            }
            Some(row) => {
                let role = row.get("role").and_then(|v| v.as_str()).unwrap_or("user").to_string();
                if crate::util::normalize_role(&role) != "developer" {
                    let _ = state.db.run("UPDATE users SET role = 'developer' WHERE id = ?", vec![row.get("id").cloned().unwrap_or(json_zero()).into()]);
                    eprintln!("[配置] 已把账号「{}」提升为开发者（最高权）", dev_user);
                }
                if !dev_pass.trim().is_empty() && cfg.developer.sync {
                    let _ = state.db.run(
                        "UPDATE users SET password = ? WHERE id = ?",
                        vec![crate::routes::hash_password(&dev_pass).into(), row.get("id").cloned().unwrap_or(json_zero()).into()],
                    );
                }
            }
        }
    }

    // ⑤ 样例卡密（库为空时插 5 个）
    let key_count = state.db.count("SELECT COUNT(*) FROM license_keys", vec![]);
    if key_count == 0 {
        for _ in 0..5 {
            let _ = state.db.run(
                "INSERT INTO license_keys (key_code, status) VALUES (?, 'active')",
                vec![crate::util::generate_key().into()],
            );
        }
    }

    // ⑥ 兼容历史数据：老账号回填 vip_level='vip'（仍在有效期内的）
    {
        let legacy = state
            .db
            .query_all("SELECT id, vip_level, vip_expire_at FROM users", vec![])
            .unwrap_or_default();
        let mut fixed = 0i64;
        for u in legacy {
            let lv = u.get("vip_level").and_then(|v| v.as_str()).unwrap_or("normal").to_string();
            let expire = u.get("vip_expire_at").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if crate::util::normalize_vip_level(&lv) == "normal" && crate::util::is_vip_active(Some(&expire)) {
                let _ = state.db.run("UPDATE users SET vip_level = 'vip' WHERE id = ?", vec![u.get("id").cloned().unwrap_or(json_zero()).into()]);
                fixed += 1;
            }
        }
        if fixed > 0 {
            eprintln!("[迁移] 已把 {} 个老会员账号的 vip_level 回填为 vip", fixed);
        }
    }

    // ⑦ 订阅系统：套餐种子 + 旧 VIP 迁移（失败只告警）
    crate::subscription::seed_plans(state);
    let migrated = crate::subscription::migrate_legacy(state);
    if migrated > 0 {
        eprintln!("[订阅] 旧数据迁移完成：{} 个账号", migrated);
    } else {
        eprintln!("[订阅] 表结构、套餐种子与旧数据迁移就绪");
    }

    // ⑧ 一次性合规清理（历史 IP 抹除，幂等）
    if get_setting(&state.db, "privacy_ip_purged", "0") != "1" {
        let _ = state.db.run("UPDATE login_logs SET ip_address = '' WHERE ip_address IS NOT NULL AND ip_address <> ''", vec![]);
        let _ = state.db.run("UPDATE usage_logs SET ip_address = '' WHERE ip_address IS NOT NULL AND ip_address <> ''", vec![]);
        set_setting(&state.db, "privacy_ip_purged", "1");
        eprintln!("[Privacy] 已清除历史登录/使用日志中留存的 IP 地址");
    }

    // ⑨ 客户端日志：目录 + 启动清理（定期清理由 main 起定时器）
    prune_client_logs(state, "启动");

    Ok(())
}

fn json_zero() -> serde_json::Value {
    serde_json::json!(0)
}

/// 客户端日志清理：删过期文件/行 + 孤儿文件（Node pruneClientLogs 的移植）
pub fn prune_client_logs(state: &Arc<AppState>, reason: &str) {
    let dir = &state.config.client_log_dir;
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("[ClientLogs] 创建目录失败: {}", e);
        return;
    }
    let days = get_setting(&state.db, "client_log_retention_days", "30")
        .trim()
        .parse::<i64>()
        .unwrap_or(30)
        .max(1);
    let rows = state
        .db
        .query_all(
            "SELECT id, file FROM client_logs WHERE datetime(created_at) < datetime('now', ?)",
            vec![format!("-{} days", days).into()],
        )
        .unwrap_or_default();
    let mut removed = 0i64;
    for row in &rows {
        if let Some(file) = row.get("file").and_then(|v| v.as_str()) {
            if !file.is_empty() {
                let name = std::path::Path::new(file)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let _ = std::fs::remove_file(dir.join(name));
            }
        }
        let _ = state.db.run("DELETE FROM client_logs WHERE id = ?", vec![row.get("id").cloned().unwrap_or(json_zero()).into()]);
        removed += 1;
    }
    // 孤儿文件：目录里没有对应行的 client-log-N.json 且过期 → 删
    let known: std::collections::HashSet<String> = state
        .db
        .query_all("SELECT file FROM client_logs", vec![])
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| r.get("file").and_then(|v| v.as_str()).map(str::to_string))
        .collect();
    let mut orphans = 0i64;
    if let Ok(rd) = std::fs::read_dir(dir) {
        // 正则只编译一次：循环里每轮 new 一次纯属浪费（清理任务会被定期调用）。
        let re = regex::Regex::new(r"^client-log-\d+\.json$").unwrap();
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !re.is_match(&name) || known.contains(&name) {
                continue;
            }
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .map(|t| t < std::time::SystemTime::now() - std::time::Duration::from_secs((days * 24 * 3600) as u64))
                .unwrap_or(false);
            if old {
                let _ = std::fs::remove_file(entry.path());
                orphans += 1;
            }
        }
    }
    if removed > 0 || orphans > 0 {
        crate::db::save_db();
        eprintln!("[ClientLogs] {}：清理过期日志 {} 份、孤儿文件 {} 个（保留 {} 天）", reason, removed, orphans, days);
    }
}
