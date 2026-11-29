//! JWT（HS256）+ RBAC 鉴权。claim 结构与 Node 一致：{ userId, username, role, se, exp, iat, ... }。
//! 角色一律以数据库为准（token 里的 role 可能已过期）；session_epoch 快照（se）比当前值小 ⇒ KICKED。

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{FromRequestParts, Request};
use axum::http::request::Parts;
use axum::response::Response;
use axum::Json;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::db::Db;
use crate::respond;
use crate::state::AppState;
use crate::util::{friendly_ban_reason, is_time_active, normalize_role, role_rank};

pub const TOKEN_TTL_SECS: i64 = 86400;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Claims {
    #[serde(rename = "userId")]
    pub user_id: i64,
    pub username: String,
    pub role: String,
    #[serde(default)]
    pub se: i64,
    #[serde(default = "default_zero")]
    pub exp: i64,
    #[serde(default = "default_zero")]
    pub iat: i64,
    // 2FA 票据字段（purpose='2fa'）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyId: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tf: Option<i64>,
}

fn default_zero() -> i64 {
    0
}

pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// 签发登录 token（全站唯一出口）
pub fn sign_token(state: &AppState, user_id: i64, username: &str, role: &str) -> String {
    let se = state
        .db
        .query_one("SELECT session_epoch FROM users WHERE id = ?", vec![user_id.into()])
        .ok()
        .flatten()
        .and_then(|r| r.get("session_epoch").and_then(|v| v.as_i64()))
        .unwrap_or(0);
    issue_jwt(state, user_id, username, role, se, TOKEN_TTL_SECS, |_| {})
}

fn issue_jwt(
    state: &AppState,
    user_id: i64,
    username: &str,
    role: &str,
    se: i64,
    ttl_secs: i64,
    extra: impl FnOnce(&mut Claims),
) -> String {
    let now = now_secs();
    let mut claims = Claims {
        user_id,
        username: username.to_string(),
        role: role.to_string(),
        se,
        exp: now + ttl_secs,
        iat: now,
        purpose: None,
        app: None,
        via: None,
        keyId: None,
        tf: None,
    };
    extra(&mut claims);
    jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(state.config.jwt_secret.as_bytes()),
    )
    .expect("JWT 签名失败")
}

/// 2FA 挑战票据（5 分钟）
pub fn sign_2fa_ticket(
    state: &AppState,
    user_id: i64,
    username: &str,
    app_raw: &str,
    via: &str,
    extra_key_id: Option<i64>,
) -> String {
    let now = now_secs();
    let claims = Claims {
        user_id,
        username: username.to_string(),
        role: String::new(),
        se: 0,
        exp: now + 300,
        iat: now,
        purpose: Some("2fa".to_string()),
        app: Some(app_raw.to_string()),
        via: Some(via.to_string()),
        keyId: extra_key_id,
        tf: Some(1),
    };
    jsonwebtoken::encode(
        &jsonwebtoken::Header::new(jsonwebtoken::Algorithm::HS256),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(state.config.jwt_secret.as_bytes()),
    )
    .expect("JWT 签名失败")
}

pub fn verify_jwt(state: &AppState, token: &str) -> Option<Claims> {
    let mut validation = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::HS256);
    validation.validate_exp = true;
    jsonwebtoken::decode::<Claims>(
        token,
        &jsonwebtoken::DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
        &validation,
    )
    .map(|d| d.claims)
    .ok()
}

/// 2FA 票据校验（签名 + 未过期 + purpose='2fa'）
pub fn verify_2fa_ticket(state: &AppState, ticket: &str) -> Option<Claims> {
    let claims = verify_jwt(state, ticket)?;
    if claims.purpose.as_deref() != Some("2fa") || claims.user_id <= 0 {
        return None;
    }
    Some(claims)
}

/// 轻量登录态校验（更新鉴权用）：只验 JWT + 账号存在/未停用/未踢，不做封禁拦截
pub fn user_payload_of(state: &AppState, auth_header: Option<&str>) -> Option<Claims> {
    let h = auth_header?;
    let token = h.strip_prefix("Bearer ")?;
    let claims = verify_jwt(state, token)?;
    let fresh = load_actor_by_id(&state.db, claims.user_id)?;
    if let Some(s) = fresh.get("status").and_then(|v| v.as_str()) {
        if !s.is_empty() && s != "active" {
            return None;
        }
    }
    let cur_epoch = fresh.get("session_epoch").and_then(|v| v.as_i64()).unwrap_or(0);
    if cur_epoch > 0 && claims.se < cur_epoch {
        return None;
    }
    Some(claims)
}

/// 加载鉴权用的用户行（仅关键列）
pub fn load_actor_by_id(db: &Db, user_id: i64) -> Option<Value> {
    db.query_one(
        "SELECT id, username, role, status, session_epoch, banned_until, ban_reason, ban_level, mid_strike, mid_strike_day FROM users WHERE id = ?",
        vec![user_id.into()],
    )
    .ok()
    .flatten()
}

// ─────────────────────────── 封禁判定 ───────────────────────────

#[derive(Debug, Clone)]
pub struct BanInfo {
    pub until: Option<String>,
    pub reason: String,
    pub permanent: bool,
    pub level: String,
}

pub fn active_ban_of(user: &Value) -> Option<BanInfo> {
    let status = user.get("status").and_then(|v| v.as_str()).unwrap_or("");
    if status == "banned" {
        return Some(BanInfo {
            until: None,
            reason: user
                .get("ban_reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("管理员封禁")
                .to_string(),
            permanent: true,
            level: "manual".to_string(),
        });
    }
    let until = user.get("banned_until").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if !until.is_empty() && is_time_active(&until) {
        return Some(BanInfo {
            until: Some(until),
            reason: user
                .get("ban_reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("环境检测异常")
                .to_string(),
            permanent: false,
            level: user
                .get("ban_level")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        });
    }
    None
}

/// 该账号最近一条申诉
pub fn appeal_of(db: &Db, user_id: i64) -> Option<Value> {
    let r = db
        .query_one(
            "SELECT id, status, reply, created_at, handled_at FROM appeals WHERE user_id = ? ORDER BY id DESC LIMIT 1",
            vec![user_id.into()],
        )
        .ok()
        .flatten()?;
    Some(json!({
        "id": r.get("id").cloned().unwrap_or(Value::Null),
        "status": r.get("status").cloned().unwrap_or(Value::Null),
        "reply": r.get("reply").cloned().unwrap_or(Value::String(String::new())),
        "createdAt": r.get("created_at").cloned().unwrap_or(Value::Null),
        "handledAt": r.get("handled_at").cloned().unwrap_or(Value::Null),
    }))
}

pub fn ban_message_of(ban: &BanInfo, appeal: Option<&Value>) -> String {
    let when = match &ban.until {
        Some(u) if !ban.permanent => format!("封禁至 {}", u.chars().take(10).collect::<String>()),
        _ => "永久封禁".to_string(),
    };
    let mut s = format!("账号已被{}：{}", when, friendly_ban_reason(&ban.reason));
    if let Some(ap) = appeal {
        let status = ap.get("status").and_then(|v| v.as_str()).unwrap_or("");
        let map = match status {
            "pending" => "申诉已提交，等待处理",
            "approved" => "申诉已通过",
            "rejected" => "申诉已被驳回",
            other => other,
        };
        let reply = ap.get("reply").and_then(|v| v.as_str()).unwrap_or("");
        s += &format!("（{}{}）", map, if reply.is_empty() { String::new() } else { format!("：{}", reply) });
    } else if !ban.permanent {
        s += "。如认为判定有误，可在登录页提交申诉，我们会人工复核。";
    }
    s
}

/// 封禁拦截响应体（RequireAuth 与 /login 共用）
pub fn ban_response(ban: &BanInfo, appeal: Option<&Value>) -> Response {
    respond::json_status(
        axum::http::StatusCode::FORBIDDEN,
        json!({
            "success": false,
            "code": "BANNED",
            "message": ban_message_of(ban, appeal),
            "until": ban.until,
            "permanent": ban.permanent,
            "appeal": appeal,
        }),
    )
}

// ─────────────────────────── 鉴权 Extractor ───────────────────────────

/// 已认证用户（authMiddleware 的 Rust 版）
#[derive(Clone)]
pub struct RequireAuth(pub Value);

impl RequireAuth {
    pub fn id(&self) -> i64 {
        self.0.get("id").and_then(|v| v.as_i64()).unwrap_or(0)
    }
    pub fn username(&self) -> String {
        self.0.get("username").and_then(|v| v.as_str()).unwrap_or("").to_string()
    }
    pub fn role(&self) -> String {
        normalize_role(self.0.get("role").and_then(|v| v.as_str()).unwrap_or("user")).to_string()
    }
    pub fn rank(&self) -> i64 {
        role_rank(&self.role())
    }
}

fn extract_bearer(parts: &Parts) -> Option<String> {
    parts
        .headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").map(|s| s.to_string()))
}

impl FromRequestParts<Arc<AppState>> for RequireAuth {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        let h = parts.headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok());
        let Some(token) = h.and_then(|v| v.strip_prefix("Bearer ")) else {
            return Err(respond::json_status(
                axum::http::StatusCode::UNAUTHORIZED,
                json!({ "success": false, "code": "NO_TOKEN", "message": "未登录" }),
            ));
        };
        let claims = verify_jwt(state, token).ok_or_else(|| {
            respond::json_status(
                axum::http::StatusCode::UNAUTHORIZED,
                json!({ "success": false, "code": "TOKEN_INVALID", "message": "Token无效" }),
            )
        })?;
        let fresh = load_actor_by_id(&state.db, claims.user_id).ok_or_else(|| {
            respond::json_status(
                axum::http::StatusCode::UNAUTHORIZED,
                json!({ "success": false, "code": "ACCOUNT_GONE", "message": "账号不存在或已被删除" }),
            )
        })?;
        if let Some(ban) = active_ban_of(&fresh) {
            let ap = appeal_of(&state.db, claims.user_id);
            return Err(ban_response(&ban, ap.as_ref()));
        }
        if let Some(s) = fresh.get("status").and_then(|v| v.as_str()) {
            if !s.is_empty() && s != "active" {
                return Err(respond::json_status(
                    axum::http::StatusCode::FORBIDDEN,
                    json!({ "success": false, "message": "账号已被停用" }),
                ));
            }
        }
        let cur_epoch = fresh.get("session_epoch").and_then(|v| v.as_i64()).unwrap_or(0);
        if cur_epoch > 0 && claims.se < cur_epoch {
            return Err(respond::json_status(
                axum::http::StatusCode::UNAUTHORIZED,
                json!({ "success": false, "code": "KICKED", "message": "账号已被管理员强制下线，请重新登录" }),
            ));
        }
        state.last_seen.lock().unwrap().insert(claims.user_id, std::time::Instant::now());
        let role = normalize_role(fresh.get("role").and_then(|v| v.as_str()).unwrap_or("user")).to_string();
        let mut obj = fresh;
        obj["role"] = json!(role);
        Ok(RequireAuth(obj))
    }
}

/// staffMiddleware：管理员及以上
pub struct RequireStaff(pub RequireAuth);
impl RequireStaff {
    pub fn auth(&self) -> &RequireAuth {
        &self.0
    }
}
impl FromRequestParts<Arc<AppState>> for RequireStaff {
    type Rejection = Response;
    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        let auth = RequireAuth::from_request_parts(parts, state).await?;
        if auth.rank() < 2 {
            return Err(respond::json_status(
                axum::http::StatusCode::FORBIDDEN,
                json!({ "success": false, "message": "无权限" }),
            ));
        }
        Ok(RequireStaff(auth))
    }
}

/// adminMiddleware：与 staffMiddleware 同级（Node 中 admin=staff=rank≥2）
pub struct RequireAdmin(pub RequireAuth);
impl RequireAdmin {
    pub fn auth(&self) -> &RequireAuth {
        &self.0
    }
}
impl FromRequestParts<Arc<AppState>> for RequireAdmin {
    type Rejection = Response;
    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        let auth = RequireAuth::from_request_parts(parts, state).await?;
        if auth.rank() < 2 {
            return Err(respond::json_status(
                axum::http::StatusCode::FORBIDDEN,
                json!({ "success": false, "message": "无权限" }),
            ));
        }
        Ok(RequireAdmin(auth))
    }
}

/// developerMiddleware：仅开发者
pub struct RequireDeveloper(pub RequireAuth);
impl RequireDeveloper {
    pub fn auth(&self) -> &RequireAuth {
        &self.0
    }
}
impl FromRequestParts<Arc<AppState>> for RequireDeveloper {
    type Rejection = Response;
    async fn from_request_parts(parts: &mut Parts, state: &Arc<AppState>) -> Result<Self, Self::Rejection> {
        let auth = RequireAuth::from_request_parts(parts, state).await?;
        if auth.role() != "developer" {
            return Err(respond::json_status(
                axum::http::StatusCode::FORBIDDEN,
                json!({ "success": false, "message": "仅开发者可操作" }),
            ));
        }
        Ok(RequireDeveloper(auth))
    }
}

/// 计算请求来源 IP（x-real-ip → x-forwarded-for 最左 → ConnectInfo）
pub fn client_ip(parts: &Parts) -> String {
    let x_real_ip = parts.headers.get("x-real-ip").and_then(|v| v.to_str().ok()).map(str::trim).filter(|s| !s.is_empty());
    let xff = parts
        .headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or("").trim().to_string())
        .filter(|s| !s.is_empty());
    let remote = parts
        .extensions
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0.ip().to_string());
    crate::util::client_ip_from_parts(x_real_ip, xff.as_deref(), remote.as_deref())
}

/// 中间件版客户端 IP（不消费 parts）
pub fn client_ip_from_request(req: &Request) -> String {
    let parts = req.headers();
    let x_real_ip = parts.get("x-real-ip").and_then(|v| v.to_str().ok()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let xff = parts
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(',').next().unwrap_or("").trim().to_string())
        .filter(|s| !s.is_empty());
    let remote = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0.ip().to_string());
    crate::util::client_ip_from_parts(x_real_ip.as_deref(), xff.as_deref(), remote.as_deref())
}

/// 登录来源应用名（login_app）：client/console → 展示名
pub fn login_app_name_from_raw(raw: Option<&str>) -> &'static str {
    match raw.unwrap_or("").trim().to_lowercase().as_str() {
        "client" | "kunclient" => "KunClient",
        "console" => "官网控制台",
        _ => "KunClient",
    }
}

/// 目标账号守卫（guardTarget）：检出 + canManage；失败已写响应并返回 None
pub fn guard_target(
    state: &AppState,
    actor_role: &str,
    id: i64,
) -> Result<Value, Response> {
    if id <= 0 {
        return Err(respond::err(RESPONSE_400, "无效的用户 ID"));
    }
    let target = state
        .db
        .query_one("SELECT id, username, role, status FROM users WHERE id = ?", vec![id.into()])
        .ok()
        .flatten()
        .ok_or_else(|| respond::err(axum::http::StatusCode::NOT_FOUND, "用户不存在"))?;
    let target_role = target.get("role").and_then(|v| v.as_str()).unwrap_or("user").to_string();
    if !crate::util::can_manage(actor_role, &target_role) {
        return Err(respond::err(
            axum::http::StatusCode::FORBIDDEN,
            "权限不足：不能管理同级或更高等级的账号（仅开发者可管理全部）",
        ));
    }
    Ok(target)
}

const RESPONSE_400: axum::http::StatusCode = axum::http::StatusCode::BAD_REQUEST;

/// 卡密守卫（guardKey）
pub fn guard_key(state: &AppState, auth: &RequireAuth, id: i64) -> Result<Value, Response> {
    let key = state
        .db
        .query_one("SELECT * FROM license_keys WHERE id = ?", vec![id.into()])
        .ok()
        .flatten()
        .ok_or_else(|| respond::err(axum::http::StatusCode::NOT_FOUND, "卡密不存在"))?;
    if auth.rank() < 2 {
        let owner = key.get("owner_id").and_then(|v| v.as_i64()).unwrap_or(-1);
        if owner != auth.id() {
            return Err(respond::err(
                axum::http::StatusCode::FORBIDDEN,
                "权限不足：只能管理自己签发的卡密",
            ));
        }
    }
    Ok(key)
}
