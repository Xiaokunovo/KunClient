//! 订阅系统内核（2026-11），subscription.js 的移植。
//! 常量/盐值与 Node 逐字一致：FOREVER_DAYS=36500、FOREVER_END_ISO=9999-12-31、
//! PERMANENT_PLAN_CODE='forever'、CODE_ALPHABET 去 0/O/1/I、FALLBACK_PLANS 月2800/年12800。
//! 永久套餐 active=0 + saleable=0：后台可选、前台不发售。
//! 金额按套餐价由服务端计算，绝不信任客户端。

use std::sync::Arc;

use rsa::pkcs1v15::Pkcs1v15Sign;
use rsa::pkcs8::DecodePublicKey;
use rsa::RsaPublicKey;
use sha2::Sha256;

use crate::db::{get_setting, Db, Param};
use crate::state::AppState;
use crate::util::{now_iso, to_date, iso_or_null, DAY_MS, FOREVER_DAYS, is_vip_active, is_vip_forever, days_left_of, effective_vip_level, vip_level_label};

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
fn all(db: &Db, sql: &str, params: Vec<Param>) -> Vec<serde_json::Value> {
    db.query_all(sql, params).unwrap_or_default()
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

// ─────────────────────────── Afdian Webhook ───────────────────────────

/// 爱发电签名串：out_trade_no + user_id + plan_id + total_amount 直接拼接
pub fn afdian_verify_sign(state: &AppState, order: &serde_json::Value, sign: &str) -> bool {
    let pub_key = afdian_webhook_public_key(state);
    let sig = sign.trim();
    if pub_key.is_empty() || sig.is_empty() {
        return false;
    }
    let part = |k: &str| {
        order.get(k)
            .map(|v| match v {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default()
    };
    let sign_str = format!("{}{}{}{}", part("out_trade_no"), part("user_id"), part("plan_id"), part("total_amount"));
    let sig_bytes = match base64::Engine::decode(&base64::engine::general_purpose::STANDARD, sig.as_bytes()) {
        Ok(b) => b,
        Err(_) => return false,
    };
    let key = match RsaPublicKey::from_public_key_pem(pub_key.trim()) {
        Ok(k) => k,
        Err(e) => {
            eprintln!("[爱发电] webhookPublicKey 解析失败: {}", e);
            return false;
        }
    };
    use rsa::signature::Verifier;
    key.verify(Pkcs1v15Sign::new::<Sha256>(), sign_str.as_bytes(), &sig_bytes).is_ok()
}

/// "28.00" → 分；格式非法返回 None
pub fn yuan_to_cents(v: &str) -> Option<i64> {
    let s = v.trim();
    let re = regex::Regex::new(r"^\d+(\.\d{1,2})?$").unwrap();
    if !re.is_match(s) {
        return None;
    }
    let mut it = s.splitn(2, '.');
    let yuan: i64 = it.next()?.parse().ok()?;
    let frac = it.next().unwrap_or("");
    let frac2 = format!("{:0<2}", &frac[..frac.len().min(2)]);
    let cents: i64 = frac2.parse().ok()?;
    Some(yuan * 100 + cents)
}

fn afdian_find_pending_order(
    db: &Db,
    txn: &str,
    custom_order_id: &str,
) -> Option<serde_json::Value> {
    let t = txn.trim();
    let c = custom_order_id.trim();
    if t.is_empty() && c.is_empty() {
        return None;
    }
    for key in [t, c].into_iter().filter(|k| !k.is_empty()) {
        let rows = all(
            db,
            "SELECT * FROM subscription_orders WHERE status = 'pending' AND (provider_txn = ? OR order_no = ?) LIMIT 5",
            vec![key.into(), key.into()],
        );
        for r in rows {
            let pt = r.get("provider_txn").and_then(|v| v.as_str()).unwrap_or("");
            let no = r.get("order_no").and_then(|v| v.as_str()).unwrap_or("");
            if pt == key || no == key {
                return Some(r);
            }
        }
    }
    let rs = all(
        db,
        "SELECT * FROM subscription_orders WHERE status = 'pending' AND provider = 'afdian'",
        vec![],
    );
    for r in rs {
        let meta_str = r.get("meta").and_then(|v| v.as_str()).unwrap_or("{}");
        let meta: serde_json::Value = serde_json::from_str(meta_str).unwrap_or(serde_json::json!({}));
        let m = &meta["custom_order_id"];
        let m = m.as_str().unwrap_or("");
        if (!c.is_empty() && m == c) || (!t.is_empty() && m == t) {
            return Some(r);
        }
    }
    None
}

pub struct AfdianResult {
    pub ec: i64,
    pub em: String,
    pub activated: bool,
}

pub fn afdian_handle_notify(state: &Arc<AppState>, body: &serde_json::Value) -> AfdianResult {
    let data = body.get("data").filter(|v| v.is_object());
    let order = data
        .and_then(|d| d.get("order"))
        .or_else(|| body.get("order"))
        .unwrap_or(body);
    let type_ok = match data {
        Some(d) => d.get("type").and_then(|v| v.as_str()).unwrap_or("") == "order",
        None => body.get("type").and_then(|v| v.as_str()).unwrap_or("order") == "order",
    };
    let status = order.get("status").and_then(|v| v.as_i64()).unwrap_or(0);
    if !type_ok || status != 2 {
        // 非交易成功：当作已确认，避免平台重复推送
        return AfdianResult { ec: 200, em: "ok".into(), activated: false };
    }
    let sign = data
        .and_then(|d| d.get("sign"))
        .or_else(|| body.get("sign"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let pub_key = afdian_webhook_public_key(state);
    if !pub_key.is_empty() && !afdian_verify_sign(state, order, &sign) {
        return AfdianResult { ec: 400005, em: "sign validation failed".into(), activated: false };
    }
    let txn = order
        .get("out_trade_no")
        .or_else(|| order.get("custom_order_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let custom_order_id = order.get("custom_order_id").and_then(|v| v.as_str()).unwrap_or("");
    let row = afdian_find_pending_order(&state.db, &txn, custom_order_id);
    let mut activated = false;
    if let Some(row) = row {
        let expected_cents = row.get("amount_cents").and_then(|v| v.as_i64()).map(|n| n.max(0)).unwrap_or(0);
        let paid_cents = order.get("total_amount").and_then(|v| v.as_str()).and_then(yuan_to_cents);
        if paid_cents.map(|p| p < expected_cents).unwrap_or(true) {
            eprintln!(
                "[爱发电] Webhook 金额不足，未自动开通：orderNo={} expected={} paid={} txn={}",
                row.get("order_no").and_then(|v| v.as_str()).unwrap_or("-"),
                expected_cents,
                order.get("total_amount").and_then(|v| v.as_str()).unwrap_or(""),
                txn
            );
            return AfdianResult { ec: 200, em: "amount mismatch".into(), activated: false };
        }
        let txn_owned = txn.clone();
    let txn_used = if txn_owned.is_empty() {
        format!("AFD-{}", row.get("order_no").and_then(|v| v.as_str()).unwrap_or(""))
    } else {
        txn_owned
    };
    mark_order_paid(state, &row, "afdian", Some(&txn_used), None);
        activated = true;
    }
    AfdianResult { ec: 200, em: "ok".into(), activated }
}

// ─────────────────────────── 建表 / 种子 / 迁移 ───────────────────────────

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

pub fn seed_plans(state: &AppState) {
    let configured: Vec<&crate::config::PlanSeed> = state.config.subscription.plans.iter().collect();
    let seeds: Vec<(&str, &str, i64, i64, i64, i64)> = if configured.is_empty() {
        FALLBACK_PLANS
            .iter()
            .map(|(c, n, p, d, _, s)| (*c, *n, *p, *d, 0, *s))
            .collect()
    } else {
        configured
            .iter()
            .map(|p| (p.code.as_str(), p.name.as_str(), p.price_cents, p.duration_days, p.sort, if p.active == Some(false) { 0 } else { 1 }))
            .collect()
    };
    for (code, name, price, days, sort, active) in seeds {
        let code = code.trim().to_lowercase();
        let code_re = regex::Regex::new(r"^[a-z0-9_-]{2,32}$").unwrap();
        if !code_re.is_match(&code) {
            eprintln!("[订阅] 套餐 code 非法，已跳过: {:?}", code);
            continue;
        }
        let badge = configured
            .iter()
            .find(|p| p.code.trim().to_lowercase() == code)
            .map(|p| p.badge.clone())
            .unwrap_or_default();
        let _ = state.db.run(
            "INSERT OR IGNORE INTO subscription_plans (code, name, price_cents, duration_days, badge, sort, active, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            vec![
                code.as_str().into(),
                name.into(),
                price.max(0).into(),
                clamp(days, 1, 36500).into(),
                badge.into(),
                sort.into(),
                active.into(),
                now_iso().into(),
            ],
        );
    }
    // 兜底两个标准套餐
    for (code, name, price, days, _badge, sort) in FALLBACK_PLANS {
        let _ = state.db.run(
            "INSERT OR IGNORE INTO subscription_plans (code, name, price_cents, duration_days, badge, sort, active, saleable, created_at) VALUES (?, ?, ?, ?, '', ?, 1, 1, ?)",
            vec![code.into(), name.into(), price.into(), days.into(), sort.into(), now_iso().into()],
        );
    }
    // 永久套餐：只补不覆盖；active=0 saleable=0（后台可选、前台不发售）
    let _ = state.db.run(
        "INSERT OR IGNORE INTO subscription_plans (code, name, price_cents, duration_days, badge, sort, active, saleable, created_at) VALUES (?, '永久订阅', 0, ?, '', 999, 0, 0, ?)",
        vec![PERMANENT_PLAN_CODE.into(), FOREVER_DAYS.into(), now_iso().into()],
    );
}

pub fn migrate_legacy(state: &AppState) -> usize {
    let mut migrated = 0;
    let users = all(
        &state.db,
        "SELECT id, username, vip_expire_at FROM users WHERE vip_expire_at IS NOT NULL AND vip_expire_at <> ''",
        vec![],
    );
    for u in users {
        let vip = u.get("vip_expire_at").and_then(|v| v.as_str()).unwrap_or("");
        if !is_vip_active(Some(vip)) {
            continue;
        }
        let uid = u.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        if active_sub_row(state, uid).is_some() {
            continue;
        }
        let Some(end) = to_date(vip) else { continue };
        let end = end.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let _ = state.db.run(
            "INSERT INTO subscriptions (user_id, plan_code, status, period_start, period_end, auto_renew, source, source_id, note, created_at, updated_at) VALUES (?, 'legacy', 'active', ?, ?, 0, 'legacy', NULL, ?, ?, ?)",
            vec![uid.into(), now_iso().into(), end.into(), "迁移自旧 VIP 到期时间".into(), now_iso().into(), now_iso().into()],
        );
        add_event(&state.db, uid, None, "legacy_migrate", &serde_json::json!({ "vipExpireAt": vip }));
        migrated += 1;
    }
    if migrated > 0 {
        eprintln!("[订阅] 已迁移 {} 个历史 VIP 账号为订阅（source=legacy）", migrated);
    }
    migrated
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

pub fn entitlement_of(state: &AppState, user: &serde_json::Value) -> serde_json::Value {
    let u = load_entitlement_user(state, user);
    let server_time = now_iso();
    let enforced = subscription_enforced(state);
    let role = u.get("role").and_then(|v| v.as_str()).unwrap_or("user").to_string();
    let staff = crate::util::is_staff(&role);
    let uid = u.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let active = if uid > 0 { active_sub_row(state, uid) } else { None };
    let live = active.clone().or_else(|| if uid > 0 { latest_live_sub_row(state, uid) } else { None });
    let vip_expire = u.get("vip_expire_at").and_then(|v| v.as_str()).unwrap_or("");
    let legacy_vip_active = is_vip_active(Some(vip_expire));
    let legacy_plan = live.is_none() && legacy_vip_active;
    let has_paid_access = active.is_some() || legacy_plan;
    let had_any = live.is_some() || legacy_vip_active;
    let tool_expire = get_setting(&state.db, "tool_expire", "");

    let (licensed, reason): (bool, String) = if !enforced {
        (true, String::new())
    } else if staff {
        (true, String::new())
    } else if has_paid_access {
        (true, String::new())
    } else if tool_expire_reached(state) {
        (false, "工具授权已到期，请联系管理员续期".to_string())
    } else {
        (
            false,
            if had_any {
                "订阅已到期，请续费后使用工具".to_string()
            } else {
                "需要开通订阅后才能使用工具".to_string()
            },
        )
    };

    let subscription = match &live {
        Some(row) => Some(sub_json(state, row)),
        None => {
            if legacy_plan {
                Some(serde_json::json!({
                    "status": "active",
                    "planCode": "legacy",
                    "planName": source_plan_name("legacy").unwrap_or("历史会员迁移"),
                    "periodStart": serde_json::Value::Null,
                    "periodEnd": iso_or_null(vip_expire),
                    "daysLeft": days_left_of(Some(vip_expire)),
                    "source": "legacy",
                    "autoRenew": false,
                }))
            } else {
                None
            }
        }
    };

    let t_enabled = trial_enabled(state);
    let t_days = trial_days(state);
    let t_used = u.get("trial_used_at").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false);
    let trial_eligible = t_enabled
        && !t_used
        && !has_paid_access
        && !staff
        && !(uid > 0 && ever_paid_subscription(state, uid));

    // 旧字段兼容
    let vip_expire_at = live
        .as_ref()
        .map(|row| row.get("period_end").and_then(|v| v.as_str()).and_then(iso_or_null))
        .unwrap_or_else(|| if legacy_plan { iso_or_null(vip_expire) } else { None });
    let vip_days = match &live {
        Some(row) => sub_json(state, row)["daysLeft"].as_i64().unwrap_or(0),
        None => days_left_of(if legacy_plan { Some(vip_expire) } else { None }),
    };
    let vip_level_raw = u.get("vip_level").and_then(|v| v.as_str()).unwrap_or("normal");
    let eff_level = effective_vip_level(Some(vip_level_raw), Some(vip_expire));
    let vip_level = if has_paid_access && eff_level == "normal" {
        "vip".to_string()
    } else if has_paid_access {
        eff_level.to_string()
    } else {
        "normal".to_string()
    };

    serde_json::json!({
        "licensed": licensed,
        "reason": reason,
        "enforced": enforced,
        "serverTime": server_time,
        "subscription": subscription,
        "trial": { "enabled": t_enabled, "days": t_days, "eligible": trial_eligible, "used": t_used },
        "isStaff": staff,
        "legacy": {
            "vipExpireAt": u.get("vip_expire_at").cloned().unwrap_or(serde_json::Value::Null),
            "vipLevel": eff_level,
            "vipDaysLeft": days_left_of(Some(vip_expire)),
        },
        "paidMode": false,
        "vipRequired": false,
        "toolExpire": tool_expire,
        "isVip": has_paid_access,
        "vipExpireAt": vip_expire_at,
        "vipDaysLeft": vip_days,
        "vipLevel": vip_level,
        "vipLevelLabel": vip_level_label(&vip_level),
        "vipPermanent": is_vip_forever(vip_expire_at.as_deref()),
        "role": role,
        "isAdmin": staff,
    })
}

// ─────────────────────────── 订单 / 支付 ───────────────────────────

pub fn new_order_no() -> String {
    let d = chrono::Utc::now();
    format!(
        "S{:04}{:02}{:02}{:02}{:02}{:02}{}",
        d.format("%Y"),
        d.format("%m"),
        d.format("%d"),
        d.format("%H"),
        d.format("%M"),
        d.format("%S"),
        crate::util::random_hex(4).to_uppercase()
    )
}

pub fn order_public(state: &AppState, row: &serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "id": row.get("id"),
        "orderNo": row.get("order_no"),
        "planCode": row.get("plan_code"),
        "planName": plan_name_of(state, row.get("plan_code").and_then(|v| v.as_str()).unwrap_or("")),
        "amountCents": row.get("amount_cents").and_then(|v| v.as_i64()).unwrap_or(0),
        "currency": row.get("currency").and_then(|v| v.as_str()).unwrap_or("CNY"),
        "status": row.get("status"),
        "provider": row.get("provider").and_then(|v| v.as_str()).unwrap_or(""),
        "createdAt": iso_or_null(row.get("created_at").and_then(|v| v.as_str()).unwrap_or("")),
        "paidAt": iso_or_null(row.get("paid_at").and_then(|v| v.as_str()).unwrap_or("")),
        "closedAt": iso_or_null(row.get("closed_at").and_then(|v| v.as_str()).unwrap_or("")),
        "expiresAt": iso_or_null(row.get("pay_token_expires_at").and_then(|v| v.as_str()).unwrap_or("")),
    })
}

pub fn close_expired_orders(state: &AppState) {
    let _ = state.db.run(
        "UPDATE subscription_orders SET status = 'closed', closed_at = ? WHERE status = 'pending' AND pay_token_expires_at IS NOT NULL AND datetime(pay_token_expires_at) < datetime('now')",
        vec![now_iso().into()],
    );
}

pub fn order_by_token(state: &AppState, token: &str) -> Option<serde_json::Value> {
    q1(
        &state.db,
        "SELECT * FROM subscription_orders WHERE pay_token = ?",
        vec![token.into()],
    )
}

/// 支付成功后的唯一落库路径。幂等：仅 status='pending' 的行会被写成 'paid'。
pub fn mark_order_paid(
    state: &AppState,
    order: &serde_json::Value,
    provider: &str,
    txn: Option<&str>,
    actor_id: Option<i64>,
) -> serde_json::Value {
    let ts = now_iso();
    let meta_str = order.get("meta").and_then(|v| v.as_str()).unwrap_or("{}");
    let meta: serde_json::Value = serde_json::from_str(meta_str).unwrap_or(serde_json::json!({}));
    let plan_code = order.get("plan_code").and_then(|v| v.as_str()).unwrap_or("");
    let plan = plan_row(state, plan_code);
    let meta_days = to_int(&meta["durationDays"], plan.as_ref().map(|p| p.get("duration_days").and_then(|v| v.as_i64()).unwrap_or(30)).unwrap_or(30));
    let days = clamp(meta_days, 0, FOREVER_DAYS);
    let order_id = order.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let _ = state.db.run(
        "UPDATE subscription_orders SET status = 'paid', provider = ?, provider_txn = ?, paid_at = ? WHERE id = ? AND status = 'pending'",
        vec![provider.into(), txn.map(|s| s.to_string()).into(), ts.into(), order_id.into()],
    );
    let fresh = q1(&state.db, "SELECT * FROM subscription_orders WHERE id = ?", vec![order_id.into()]);
    let fresh = match fresh {
        Some(f) if f.get("status").and_then(|v| v.as_str()) == Some("paid") => f,
        other => return serde_json::json!({ "order": other, "activation": null }),
    };
    let user_id = order.get("user_id").and_then(|v| v.as_i64()).unwrap_or(0);
    let order_no = order.get("order_no").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let (subscription, days_granted, _permanent) = activate(
        state,
        user_id,
        &ActivateOpts {
            days,
            plan_code: Some(plan_code.to_string()),
            source: Some("order".to_string()),
            source_id: Some(order_id),
            actor_id,
            event_kind: Some("order_paid".to_string()),
            note: Some(format!("订单 {} 支付成功（{}）", order_no, provider)),
            ..Default::default()
        },
    );
    add_event(
        &state.db,
        user_id,
        None,
        "order_paid",
        &serde_json::json!({
            "orderId": order_id,
            "orderNo": order_no,
            "amountCents": order.get("amount_cents").and_then(|v| v.as_i64()).unwrap_or(0),
            "provider": provider,
        }),
    );
    serde_json::json!({
        "order": fresh,
        "activation": { "subscription": subscription, "days": days_granted },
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
