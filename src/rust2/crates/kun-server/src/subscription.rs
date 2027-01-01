//! 账号权益内核（原订阅系统，2026-11 移植；2026-12 改为免费版）。
//!
//! 🔴 2026-12-05 精简：订阅 / 订单 / 支付 / 兑换码 / 爱发电 webhook 全部移除。
//!    现在这里只剩三件事：
//!      · `init_schema` / `seed_plans` / `migrate_legacy` —— 旧库结构兼容，
//!        保证存量数据库仍能启动（表结构留着，但没有代码再写它们）；
//!      · `entitlement_of` —— 权益裁决，免费版恒放行；
//!      · `stats_summary` —— 管理端统计（已不含订单金额）。
//!
//! 历史实现见 git 历史（`subscription_api.rs` 已整体删除）。

use crate::db::{get_setting, Db, Param};
use crate::state::AppState;
use crate::util::{now_iso, to_date, iso_or_null, DAY_MS, FOREVER_DAYS, vip_level_label};

pub const ORDER_TTL_DEFAULT_MIN: i64 = 15;
pub const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
pub const FOREVER_END_ISO: &str = "9999-12-31T00:00:00.000Z";
pub const PERMANENT_PLAN_CODE: &str = "forever";

/// 内置兜底套餐（仅首次种子）
pub const FALLBACK_PLANS: [(&str, &str, i64, i64, &str, i64); 2] = [
    ("monthly", "月度订阅", 2800, 30, "", 10),
    ("yearly", "年度订阅", 12800, 365, "", 20),
];

/// 非套餐来源的展示名（历史/卡密/人工/兑换/试用）
pub fn source_plan_name(code: &str) -> Option<&'static str> {
    match code {
        "trial" => Some("免费试用"),
        "legacy" => Some("历史会员迁移"),
        "key" => Some("卡密激活"),
        "admin" => Some("人工开通"),
        "redeem" => Some("兑换码开通"),
        _ => None,
    }
}

pub fn to_int(v: &serde_json::Value, default: i64) -> i64 {
    match v {
        serde_json::Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).unwrap_or(default),
        serde_json::Value::String(s) => s.trim().parse::<i64>().unwrap_or(default),
        _ => default,
    }
}

pub fn clamp(n: i64, min: i64, max: i64) -> i64 {
    n.max(min).min(max)
}

fn q1(db: &Db, sql: &str, params: Vec<Param>) -> Option<serde_json::Value> {
    db.query_one(sql, params).ok().flatten()
}

// ─────────────────────────── 配置 ───────────────────────────

pub fn subscription_enabled(state: &AppState) -> bool {
    state.config.subscription.enabled
}
pub fn subscription_enforced(state: &AppState) -> bool {
    subscription_enabled(state)
        && get_setting(
            &state.db,
            "subscription_enforced",
            if state.config.subscription.enforced { "1" } else { "0" },
        ) != "0"
}
pub fn trial_enabled(state: &AppState) -> bool {
    subscription_enabled(state)
        && get_setting(
            &state.db,
            "subscription_trial_enabled",
            if state.config.subscription.trial_enabled { "1" } else { "0" },
        ) != "0"
}
pub fn trial_days(state: &AppState) -> i64 {
    let n = get_setting(
        &state.db,
        "subscription_trial_days",
        &state.config.subscription.trial_days.to_string(),
    )
    .trim()
    .parse::<i64>()
    .unwrap_or(7);
    clamp(n, 0, 365)
}
pub fn order_ttl_minutes(state: &AppState) -> i64 {
    clamp(state.config.payment.order_ttl_minutes, 1, 180)
}
pub fn sandbox_allowed(state: &AppState) -> bool {
    state.config.payment.sandbox && std::env::var("NODE_ENV").map(|v| v != "production").unwrap_or(true)
}
pub fn payment_methods(state: &AppState) -> serde_json::Value {
    serde_json::json!({
        "sandbox": sandbox_allowed(state),
        "wechat": state.config.payment.wechat.enabled,
        "alipay": state.config.payment.alipay.enabled,
        "afdian": state.config.payment.afdian.enabled,
    })
}
pub fn any_payment_enabled(state: &AppState) -> bool {
    let m = payment_methods(state);
    ["sandbox", "wechat", "alipay", "afdian"]
        .iter()
        .any(|k| m[k].as_bool().unwrap_or(false))
}
pub fn provider_usable(state: &AppState, provider: &str) -> bool {
    match provider {
        "sandbox" => sandbox_allowed(state),
        "wechat" => state.config.payment.wechat.enabled,
        "alipay" => state.config.payment.alipay.enabled,
        "afdian" => state.config.payment.afdian.enabled,
        _ => false,
    }
}
pub fn default_provider(state: &AppState) -> String {
    if sandbox_allowed(state) {
        return "sandbox".to_string();
    }
    let m = payment_methods(state);
    for k in ["wechat", "alipay", "afdian"] {
        if m[k].as_bool().unwrap_or(false) {
            return k.to_string();
        }
    }
    String::new()
}
pub fn afdian_campaign_url(state: &AppState) -> String {
    // Node: base = (campaignUrl || baseUrl || 'https://www.afdian.com') 去尾部斜杠；
    //       id = campaignId；id 且非 scheme → base + '/' + id
    let p = &state.config.payment.afdian;
    let raw_base = if p.campaignUrl.trim().is_empty() {
        "https://www.afdian.com".to_string()
    } else {
        p.campaignUrl.trim().to_string()
    };
    let base = raw_base.trim_end_matches('/').to_string();
    let id = p.campaignId.trim();
    if !id.is_empty() && !id.starts_with("http://") && !id.starts_with("https://") && !id.starts_with("//") {
        format!("{}/{}", base, id.trim_start_matches('/'))
    } else {
        base
    }
}
pub fn afdian_webhook_public_key(state: &AppState) -> String {
    let k = state.config.payment.afdian.webhookPublicKey.trim().to_string();
    if !k.is_empty() {
        return k;
    }
    std::env::var("PAYMENT_AFDIAN_WEBHOOK_PUBLIC_KEY")
        .map(|v| v.trim().to_string())
        .unwrap_or_default()
}
pub fn tool_expire_reached(state: &AppState) -> bool {
    let te = get_setting(&state.db, "tool_expire", "");
    if te.trim().is_empty() {
        return false;
    }
    let parsed = chrono::DateTime::parse_from_rfc3339(&format!("{}T23:59:59+08:00", te.trim()))
        .map(|d| d.with_timezone(&chrono::Utc))
        .or_else(|_| chrono::DateTime::parse_from_str(&format!("{} 00:00:00 +08:00", te.trim()), "%Y-%m-%d %H:%M:%S %z").map(|d| d.with_timezone(&chrono::Utc)));
    match parsed {
        Ok(d) => d < chrono::Utc::now(),
        Err(_) => false,
    }
}

pub fn init_schema(state: &AppState) -> rusqlite::Result<()> {
    state.db.exec_batch(
        r#"
CREATE TABLE IF NOT EXISTS subscription_plans (
    code TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    price_cents INTEGER NOT NULL DEFAULT 0,
    duration_days INTEGER NOT NULL DEFAULT 30,
    badge TEXT DEFAULT '',
    sort INTEGER DEFAULT 0,
    active INTEGER DEFAULT 1,
    created_at TEXT DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS subscriptions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL,
    plan_code TEXT NOT NULL DEFAULT 'monthly',
    status TEXT NOT NULL DEFAULT 'active',
    period_start TEXT,
    period_end TEXT NOT NULL,
    auto_renew INTEGER DEFAULT 0,
    source TEXT DEFAULT 'order',
    source_id INTEGER,
    note TEXT DEFAULT '',
    created_at TEXT,
    updated_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_subscriptions_user ON subscriptions(user_id, period_end);
CREATE INDEX IF NOT EXISTS idx_subscriptions_status ON subscriptions(status, period_end);
CREATE TABLE IF NOT EXISTS subscription_orders (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    order_no TEXT UNIQUE NOT NULL,
    user_id INTEGER NOT NULL,
    plan_code TEXT NOT NULL,
    amount_cents INTEGER NOT NULL DEFAULT 0,
    currency TEXT DEFAULT 'CNY',
    status TEXT NOT NULL DEFAULT 'pending',
    provider TEXT DEFAULT 'sandbox',
    provider_txn TEXT,
    pay_token TEXT UNIQUE,
    pay_token_expires_at TEXT,
    created_at TEXT,
    paid_at TEXT,
    closed_at TEXT,
    meta TEXT
);
CREATE INDEX IF NOT EXISTS idx_sub_orders_user ON subscription_orders(user_id, id DESC);
CREATE INDEX IF NOT EXISTS idx_sub_orders_status ON subscription_orders(status, created_at);
CREATE TABLE IF NOT EXISTS redeem_codes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    code_hash TEXT UNIQUE NOT NULL,
    code_prefix TEXT DEFAULT '',
    plan_code TEXT,
    duration_days INTEGER DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'active',
    max_uses INTEGER DEFAULT 1,
    used_count INTEGER DEFAULT 0,
    used_by INTEGER,
    used_at TEXT,
    expires_at TEXT,
    note TEXT DEFAULT '',
    created_by INTEGER,
    created_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_redeem_status ON redeem_codes(status, created_at);
CREATE INDEX IF NOT EXISTS idx_redeem_used_by ON redeem_codes(used_by);
-- 每个账号对同一张卡密只能兑换一次；max_uses 仍控制这张卡密总共能被多少人使用。
CREATE TABLE IF NOT EXISTS redeem_code_uses (
    code_id INTEGER NOT NULL,
    user_id INTEGER NOT NULL,
    uses INTEGER NOT NULL DEFAULT 1,
    last_used_at TEXT,
    PRIMARY KEY (code_id, user_id)
);
CREATE INDEX IF NOT EXISTS idx_redeem_uses_user ON redeem_code_uses(user_id);
CREATE TABLE IF NOT EXISTS subscription_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL DEFAULT 0,
    actor_id INTEGER,
    kind TEXT NOT NULL,
    detail TEXT DEFAULT '',
    created_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_sub_events_user ON subscription_events(user_id, id DESC);
        "#,
    )?;
    let _ = state.db.run("ALTER TABLE subscription_plans ADD COLUMN saleable INTEGER DEFAULT 1", vec![]);
    let _ = state.db.run("ALTER TABLE users ADD COLUMN trial_used_at TEXT", vec![]);
    Ok(())
}

/// 套餐种子：**已停用**（2026-12-05）。
///
/// 订阅体系移除后，`subscription_plans` 表不再有任何读方（`plans_list` 路由
/// 已随 `subscription_api.rs` 一并删除），继续写入套餐只会让旧库里残留
/// ￥28/￥128 这类价格数据，反而成为误导来源。
///
/// 函数保留为空实现：`bootstrap.rs` 仍会调用它，删掉调用点会让启动流程的
/// 步骤编号与日志错位；留一个明确的空函数更清楚。
pub fn seed_plans(_state: &AppState) {
    // 免费版：不写任何套餐。
}

/// 旧 VIP 账号迁移：**已停用**（2026-12-05）。
///
/// 以前会把 `users.vip_expire_at` 里仍有效的旧会员写成 `subscriptions` 行。
/// 免费版下没有「会员」概念，迁移只会在旧库里制造无人读取的订阅记录，
/// 所以直接返回 0。旧 VIP 字段本身不动（管理端可能还要展示历史）。
pub fn migrate_legacy(_state: &AppState) -> usize {
    0
}

// ─────────────────────────── 订阅状态读取 ───────────────────────────

pub fn active_sub_row(state: &AppState, user_id: i64) -> Option<serde_json::Value> {
    q1(
        &state.db,
        "SELECT * FROM subscriptions WHERE user_id = ? AND status IN ('active','trialing') AND datetime(period_end) > datetime('now') ORDER BY datetime(period_end) DESC, id DESC LIMIT 1",
        vec![user_id.into()],
    )
}
pub fn latest_live_sub_row(state: &AppState, user_id: i64) -> Option<serde_json::Value> {
    q1(
        &state.db,
        "SELECT * FROM subscriptions WHERE user_id = ? AND status IN ('active','trialing') ORDER BY id DESC LIMIT 1",
        vec![user_id.into()],
    )
}
pub fn latest_sub_row(state: &AppState, user_id: i64) -> Option<serde_json::Value> {
    q1(
        &state.db,
        "SELECT * FROM subscriptions WHERE user_id = ? ORDER BY id DESC LIMIT 1",
        vec![user_id.into()],
    )
}
pub fn ever_paid_subscription(state: &AppState, user_id: i64) -> bool {
    q1(
        &state.db,
        "SELECT id FROM subscriptions WHERE user_id = ? AND source <> 'trial' LIMIT 1",
        vec![user_id.into()],
    )
    .is_some()
}

pub fn plan_row(state: &AppState, code: &str) -> Option<serde_json::Value> {
    q1(
        &state.db,
        "SELECT * FROM subscription_plans WHERE code = ?",
        vec![code.trim().to_string().into()],
    )
}
pub fn plan_name_of(state: &AppState, code: &str) -> String {
    if let Some(p) = plan_row(state, code) {
        if let Some(n) = p.get("name").and_then(|v| v.as_str()) {
            if !n.is_empty() {
                return n.to_string();
            }
        }
    }
    source_plan_name(code)
        .map(str::to_string)
        .unwrap_or_else(|| if code.is_empty() { "订阅".to_string() } else { code.to_string() })
}
pub fn is_permanent_plan(p: &serde_json::Value) -> bool {
    let code = p.get("code").and_then(|v| v.as_str()).unwrap_or("");
    let days = p.get("duration_days").and_then(|v| v.as_i64()).unwrap_or(0);
    code == PERMANENT_PLAN_CODE || days >= FOREVER_DAYS
}
pub fn plan_saleable(p: &serde_json::Value) -> bool {
    if is_permanent_plan(p) {
        return false;
    }
    let active = p.get("active").and_then(|v| v.as_i64()).unwrap_or(1);
    let saleable = p.get("saleable").and_then(|v| v.as_i64()).unwrap_or(1);
    active == 1 && saleable != 0
}
pub fn plan_public(p: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "code": p.get("code"),
        "name": p.get("name"),
        "priceCents": p.get("price_cents").and_then(|v| v.as_i64()).unwrap_or(0),
        "durationDays": p.get("duration_days").and_then(|v| v.as_i64()).unwrap_or(30),
        "badge": p.get("badge").and_then(|v| v.as_str()).unwrap_or(""),
        "sort": p.get("sort").and_then(|v| v.as_i64()).unwrap_or(0),
        "permanent": is_permanent_plan(p),
    })
}
pub fn plan_admin(p: &serde_json::Value) -> serde_json::Value {
    let mut base = plan_public(p);
    base["active"] = serde_json::json!(p.get("active").and_then(|v| v.as_i64()).unwrap_or(1) == 1);
    base["saleable"] = serde_json::json!(p.get("saleable").and_then(|v| v.as_i64()).unwrap_or(1) != 0);
    base["forSale"] = serde_json::json!(plan_saleable(p));
    base["createdAt"] = p.get("created_at").cloned().unwrap_or(serde_json::Value::Null);
    base
}

pub fn sub_json(state: &AppState, row: &serde_json::Value) -> serde_json::Value {
    let end_raw = row.get("period_end").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let end = to_date(&end_raw);
    let days_left = end
        .map(|d| ((d - chrono::Utc::now()).num_milliseconds() as f64 / DAY_MS as f64).ceil().max(0.0) as i64)
        .unwrap_or(0);
    let end_iso = end.map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    let permanent = end
        .map(|d| {
            let forever = to_date(FOREVER_END_ISO).expect("forever end");
            d.timestamp_millis() >= forever.timestamp_millis() - DAY_MS
        })
        .unwrap_or(false);
    serde_json::json!({
        "status": row.get("status"),
        "planCode": row.get("plan_code"),
        "planName": plan_name_of(state, row.get("plan_code").and_then(|v| v.as_str()).unwrap_or("")),
        "periodStart": iso_or_null(row.get("period_start").and_then(|v| v.as_str()).unwrap_or("")),
        "periodEnd": end_iso,
        "daysLeft": days_left,
        "permanent": permanent,
        "source": row.get("source").and_then(|v| v.as_str()).unwrap_or(""),
        "autoRenew": row.get("auto_renew").and_then(|v| v.as_i64()).unwrap_or(0) == 1,
    })
}

/// 开通/续期（唯一写订阅入口）。返回 (subscription_json, days, permanent)
pub fn activate(
    state: &AppState,
    user_id: i64,
    opts: &ActivateOpts,
) -> (Option<serde_json::Value>, i64, bool) {
    let days = clamp(opts.days, 0, FOREVER_DAYS);
    if days <= 0 {
        return (None, 0, false);
    }
    let current = active_sub_row(state, user_id);
    let start_base = current
        .as_ref()
        .and_then(|c| c.get("period_end").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_else(now_iso);
    let start_date = to_date(&start_base)
        .filter(|d| d.timestamp_millis() > chrono::Utc::now().timestamp_millis())
        .unwrap_or_else(chrono::Utc::now);
    let permanent = opts.permanent
        || opts.plan_code.as_deref() == Some(PERMANENT_PLAN_CODE)
        || days >= FOREVER_DAYS;
    let end_iso = if permanent {
        FOREVER_END_ISO.to_string()
    } else {
        (start_date + chrono::Duration::milliseconds(days * DAY_MS))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    };
    let plan_code = opts.plan_code.clone().unwrap_or_else(|| "monthly".to_string());
    let status = opts.status.clone().unwrap_or_else(|| {
        if current.as_ref().and_then(|c| c.get("status").and_then(|v| v.as_str())) == Some("trialing")
            && opts.source.as_deref() != Some("trial")
        {
            "active".to_string()
        } else if opts.source.as_deref() == Some("trial") {
            "trialing".to_string()
        } else {
            "active".to_string()
        }
    });
    let source = opts.source.clone().unwrap_or_else(|| "order".to_string());
    let source_id = opts.source_id;
    let note = opts.note.clone().unwrap_or_default();
    let ts = now_iso();

    if let Some(cur) = &current {
        let cur_id = cur.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        let _ = state.db.run(
            "UPDATE subscriptions SET plan_code = ?, status = ?, period_end = ?, source = ?, source_id = ?, note = ?, updated_at = ? WHERE id = ?",
            vec![
                plan_code.clone().into(),
                status.clone().into(),
                end_iso.clone().into(),
                source.clone().into(),
                source_id.into(),
                note.clone().into(),
                ts.clone().into(),
                cur_id.into(),
            ],
        );
    } else {
        let _ = state.db.run(
            "INSERT INTO subscriptions (user_id, plan_code, status, period_start, period_end, auto_renew, source, source_id, note, created_at, updated_at) VALUES (?, ?, ?, ?, ?, 0, ?, ?, ?, ?, ?)",
            vec![
                user_id.into(),
                plan_code.clone().into(),
                status.clone().into(),
                ts.clone().into(),
                end_iso.clone().into(),
                source.clone().into(),
                source_id.into(),
                note.clone().into(),
                ts.clone().into(),
                ts.clone().into(),
            ],
        );
    }
    // 旧字段回填（只延长不缩短）
    let _ = state.db.run(
        "UPDATE users SET vip_expire_at = ?, vip_level = (CASE WHEN vip_level = 'normal' OR vip_level IS NULL THEN 'vip' ELSE vip_level END) WHERE id = ? AND (vip_expire_at IS NULL OR vip_expire_at = '' OR datetime(vip_expire_at) < datetime(?))",
        vec![end_iso.clone().into(), user_id.into(), end_iso.clone().into()],
    );
    add_event(
        &state.db,
        user_id,
        opts.actor_id,
        opts.event_kind.as_deref().unwrap_or("activate"),
        &serde_json::json!({
            "days": days, "planCode": plan_code, "source": source,
            "sourceId": source_id, "note": note, "periodEnd": end_iso,
        }),
    );
    let row = current
        .as_ref()
        .and_then(|c| c.get("id").and_then(|v| v.as_i64()))
        .map(|id| q1(&state.db, "SELECT * FROM subscriptions WHERE id = ?", vec![id.into()]))
        .unwrap_or_else(|| latest_sub_row(state, user_id));
    (row.as_ref().map(|r| sub_json(state, r)), days, permanent)
}

#[derive(Default, Clone)]
pub struct ActivateOpts {
    pub days: i64,
    pub plan_code: Option<String>,
    pub permanent: bool,
    pub status: Option<String>,
    pub source: Option<String>,
    pub source_id: Option<i64>,
    pub actor_id: Option<i64>,
    pub event_kind: Option<String>,
    pub note: Option<String>,
}

/// 撤销权益（管理员）。返回被撤销的订阅行
pub fn revoke(state: &AppState, user_id: i64, reason: &str, actor_id: Option<i64>) -> Option<serde_json::Value> {
    let row = latest_live_sub_row(state, user_id)?;
    let id = row.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let _ = state.db.run(
        "UPDATE subscriptions SET status = 'canceled', note = ?, updated_at = ? WHERE id = ?",
        vec![(if reason.is_empty() { "管理员撤销" } else { reason }).into(), now_iso().into(), id.into()],
    );
    let _ = state.db.run("UPDATE users SET vip_expire_at = NULL WHERE id = ?", vec![user_id.into()]);
    add_event(
        &state.db,
        user_id,
        actor_id,
        "admin_revoke",
        &serde_json::json!({ "subscriptionId": id, "reason": reason }),
    );
    Some(row)
}

pub fn add_event(db: &Db, user_id: i64, actor_id: Option<i64>, kind: &str, detail: &serde_json::Value) {
    let detail_str = match detail {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    let _ = db.run(
        "INSERT INTO subscription_events (user_id, actor_id, kind, detail, created_at) VALUES (?, ?, ?, ?, ?)",
        vec![user_id.into(), actor_id.into(), kind.into(), detail_str.into(), now_iso().into()],
    );
}

// ─────────────────────────── 权益裁决 ───────────────────────────

pub fn load_entitlement_user(state: &AppState, user: &serde_json::Value) -> serde_json::Value {
    if user.get("id").and_then(|v| v.as_i64()).is_none() {
        return user.clone();
    }
    let uid = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    q1(
        &state.db,
        "SELECT id, username, role, vip_expire_at, vip_level, trial_used_at FROM users WHERE id = ?",
        vec![uid.into()],
    )
    .unwrap_or_else(|| user.clone())
}

/// 权益裁决（免费版）。
///
/// 🔴 2026-12-05：订阅/试用/计费体系已整体移除，本函数只剩两件事：
///    ① 回报登录用户的基础身份（role / isStaff / isAdmin）；
///    ② 恒放行 `licensed = true`（登录与封禁由认证中间件负责）。
///
/// **接口形状必须保持**：老客户端仍会读 `subscription` / `trial` / `isVip` /
/// `vipExpireAt` 这些字段。直接删字段会让老版本解析失败或显示异常，
/// 所以全部保留但统一给「免费版」语义（无订阅、无试用、非 VIP）。
pub fn entitlement_of(state: &AppState, user: &serde_json::Value) -> serde_json::Value {
    let u = load_entitlement_user(state, user);
    let server_time = now_iso();
    let role = u.get("role").and_then(|v| v.as_str()).unwrap_or("user").to_string();
    let staff = crate::util::is_staff(&role);

    serde_json::json!({
        // 恒放行：免费版没有功能付费墙。
        "licensed": true,
        "reason": "",
        "enforced": false,
        "serverTime": server_time,

        // 无订阅：字段保留给老客户端，值为空。
        "subscription": serde_json::Value::Null,
        "trial": {
            "enabled": false,
            "days": 0,
            "eligible": false,
            "used": true,
        },

        "isStaff": staff,
        // 历史会员字段：保留形状，统一为「非会员」。
        "legacy": {
            "vipExpireAt": serde_json::Value::Null,
            "vipLevel": "normal",
            "vipDaysLeft": 0,
        },
        "paidMode": false,
        "vipRequired": false,
        "toolExpire": "",
        "isVip": false,
        "vipExpireAt": serde_json::Value::Null,
        "vipDaysLeft": 0,
        "vipLevel": "normal",
        "vipLevelLabel": vip_level_label("normal"),
        "vipPermanent": false,
        "role": role,
        "isAdmin": staff,
    })
}

// ─────────────────────────── 统计 ───────────────────────────

pub fn stats_summary(state: &AppState) -> serde_json::Value {
    let cnt = |sql: &str, params: Vec<Param>| state.db.count(sql, params);
    let active = cnt(
        "SELECT COUNT(*) FROM subscriptions WHERE status IN ('active','trialing') AND datetime(period_end) > datetime('now')",
        vec![],
    );
    let trialing = cnt(
        "SELECT COUNT(*) FROM subscriptions WHERE status = 'trialing' AND datetime(period_end) > datetime('now')",
        vec![],
    );
    let expiring7d = cnt(
        "SELECT COUNT(*) FROM subscriptions WHERE status IN ('active','trialing') AND datetime(period_end) > datetime('now') AND datetime(period_end) <= datetime('now', '+7 days')",
        vec![],
    );
    let revenue30d = cnt(
        "SELECT COALESCE(SUM(amount_cents),0) FROM subscription_orders WHERE status = 'paid' AND paid_at IS NOT NULL AND datetime(paid_at) > datetime('now', '-30 days')",
        vec![],
    );
    let revenue_total = cnt(
        "SELECT COALESCE(SUM(amount_cents),0) FROM subscription_orders WHERE status = 'paid'",
        vec![],
    );
    let paid_orders = cnt("SELECT COUNT(*) FROM subscription_orders WHERE status = 'paid'", vec![]);
    let pending_orders = cnt("SELECT COUNT(*) FROM subscription_orders WHERE status = 'pending'", vec![]);
    serde_json::json!({
        "activeSubscriptions": active,
        "trialSubscriptions": trialing,
        "subscriptionsExpiring7d": expiring7d,
        "subscriptionRevenue30dCents": revenue30d,
        "subscriptionRevenueTotalCents": revenue_total,
        "paidSubscriptionOrders": paid_orders,
        "pendingSubscriptionOrders": pending_orders,
        "subscriptionEnforced": subscription_enforced(state),
        "trialEnabled": trial_enabled(state),
        "trialDays": trial_days(state),
        "sandbox": sandbox_allowed(state),
        "paymentEnabled": any_payment_enabled(state),
        "paymentMethods": payment_methods(state),
    })
}
