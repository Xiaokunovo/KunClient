//! 路由注册与共享 helper。

pub mod admin_api;
pub mod auth;
pub mod client_api;
pub mod feedback;
pub mod keys;
pub mod static_assets;
pub mod subscription_api;
pub mod users;

use std::sync::Arc;

use axum::body::Bytes;
use axum::Router;
use serde_json::{json, Value};

use crate::db::Db;
use crate::state::AppState;
use crate::util::is_valid_email;

/// 从请求中取缓存的 rawBody（中间件保证存在；缺失时回退空）
#[derive(Clone)]
pub struct RawBodyBytes(pub Bytes);

pub fn raw_body(req: &axum::extract::Request) -> Option<Bytes> {
    req.extensions().get::<crate::middleware::RawBody>().map(|r| r.0.clone())
}

/// 解析 body 为 JSON；空 body → {}；非法 → None
pub fn parse_body_json(bytes: &[u8]) -> Value {
    if bytes.is_empty() {
        return json!({});
    }
    serde_json::from_slice(bytes).unwrap_or(Value::Null)
}

/// Node 的 truthy 判定（true/'true'/1/'1'）
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        Some(Value::String(s)) => {
            let s = s.trim();
            s == "true" || s == "1"
        }
        _ => false,
    }
}

pub fn email_of(body: &Value) -> String {
    body.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string()
}

// ─────────────────────────── 验证码暴力破解防护 ───────────────────────────

const CODE_FAIL_MAX: i64 = 5;
const CODE_FAIL_WINDOW_MS: i64 = 15 * 60 * 1000;
pub const CODE_LOCKED_MSG: &str = "验证码尝试次数过多已作废，请重新获取";

fn code_fail_key(email: &str, type_: &str) -> String {
    format!("{}|{}", email, type_)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 清理并读取失败计数；返回 None = 未锁定
fn code_fail_state(state: &AppState, email: &str, type_: &str) -> Option<i64> {
    let key = code_fail_key(email, type_);
    let mut map = state.code_fails.lock().unwrap();
    if let Some(v) = map.get(&key) {
        if now_ms() > v.expire_at_ms {
            map.remove(&key);
            return None;
        }
        return Some(v.n);
    }
    None
}

pub fn code_fail_locked(state: &AppState, email: &str, type_: &str) -> bool {
    code_fail_state(state, email, type_).map(|n| n >= CODE_FAIL_MAX).unwrap_or(false)
}

pub fn code_fail_hit(state: &AppState, email: &str, type_: &str) {
    let key = code_fail_key(email, type_);
    let mut map = state.code_fails.lock().unwrap();
    let entry = map.entry(key).or_default();
    entry.n += 1;
    entry.expire_at_ms = now_ms() + CODE_FAIL_WINDOW_MS;
}

pub fn code_fail_clear(state: &AppState, email: &str, type_: &str) {
    state.code_fails.lock().unwrap().remove(&code_fail_key(email, type_));
}

pub enum CodeCheck {
    Locked,
    NotFound,
    Row(Value),
}

/// 统一的验证码校验出口
pub fn fetch_valid_code(state: &AppState, email: &str, type_: &str, code: &str) -> CodeCheck {
    if code_fail_locked(state, email, type_) {
        return CodeCheck::Locked;
    }
    let row = state
        .db
        .query_one(
            "SELECT * FROM verification_codes WHERE email = ? AND code = ? AND type = ? AND datetime(expires_at) > datetime('now') ORDER BY id DESC LIMIT 1",
            vec![email.into(), code.into(), type_.into()],
        )
        .ok()
        .flatten();
    match row {
        Some(r) => CodeCheck::Row(r),
        None => {
            code_fail_hit(state, email, type_);
            CodeCheck::NotFound
        }
    }
}

/// 验证码 60 秒频控 / 每小时 10 条硬上限 / 绑定发信前置检查
pub fn code_recently_sent(state: &AppState, email: &str, type_: Option<&str>) -> bool {
    let sql = match type_ {
        Some(_) => {
            "SELECT id FROM verification_codes WHERE email = ? AND type = ? AND created_at > datetime('now', '-60 seconds') LIMIT 1"
        }
        None => "SELECT id FROM verification_codes WHERE email = ? AND created_at > datetime('now', '-60 seconds') LIMIT 1",
    };
    let params = match type_ {
        Some(t) => vec![email.into(), t.into()],
        None => vec![email.into()],
    };
    state.db.query_one(sql, params).ok().flatten().is_some()
}

pub fn code_hourly_cap_reached(state: &AppState, email: &str) -> bool {
    state.db.count(
        "SELECT COUNT(*) AS n FROM verification_codes WHERE email = ? AND created_at > datetime('now', '-1 hour')",
        vec![email.into()],
    ) >= 10
}

pub fn new_code_expires_at() -> String {
    (chrono::Utc::now() + chrono::Duration::minutes(10))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn is_valid_email_address(email: &str) -> bool {
    is_valid_email(email)
}

// ─────────────────────────── 使用日志 / 登录日志 ───────────────────────────

pub fn log_usage(state: &AppState, user_id: i64, username: &str, feature: &str, detail: &str) {
    let _ = state.db.run(
        "INSERT INTO usage_logs (user_id, username, feature, detail) VALUES (?, ?, ?, ?)",
        vec![user_id.into(), username.into(), feature.into(), detail.chars().take(500).collect::<String>().into()],
    );
    crate::db::save_db();
}

pub fn insert_login_log(state: &AppState, user_id: Option<i64>, username: &str, status: &str, ip: &str, login_app: &str) {
    let _ = state.db.run(
        "INSERT INTO login_logs (user_id, username, status, ip_address, login_app) VALUES (?, ?, ?, ?, ?)",
        vec![
            user_id.into(),
            username.into(),
            status.into(),
            ip.into(),
            login_app.into(),
        ],
    );
    crate::db::save_db();
}

/// 密码/会员辅助：签发 token 前置
pub fn hash_password(pw: &str) -> String {
    bcrypt::hash(pw, 10).unwrap_or_else(|_| "$2b$10$invalidinvalidinvalidinvalid1234567890ab".to_string())
}

pub fn verify_password(pw: &str, hash: &str) -> bool {
    bcrypt::verify(pw, hash).unwrap_or(false)
}

/// 全站路由表（lib.rs 调用）
pub fn router(state: Arc<AppState>) -> Router<Arc<AppState>> {
    Router::new()
        .merge(auth::routes())
        .merge(users::routes())
        .merge(keys::routes())
        .merge(feedback::routes())
        .merge(client_api::routes())
        .merge(admin_api::routes())
        .merge(subscription_api::routes())
        .merge(static_assets::routes())
}
