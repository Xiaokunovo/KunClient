//! 请求管线（Node 注册顺序的移植）。每层独立中间件，最终注册顺序在 lib.rs：
//!   安全头 → CORS → rawBody 捕获(1MB/16MB) → /api 封禁 → /api 全局限流 → v1 重写(/api/* → /api/v2/*)
//!   → 客户端版本闸门 → v2 签名守卫 → API 报文体加密 → 业务路由 → /api 404
//! from_fn 中间件的执行顺序与添加顺序相反（后加的先执行），见 lib.rs 注释。

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use tower::ServiceExt;
use bytes::Bytes;
use http_body_util::BodyExt;
use serde_json::json;

use crate::auth::{self, client_ip_from_request};
use crate::respond;
use crate::state::AppState;
use crate::util::{client_version_of, hmac_sha256_base64, sha256_hex, is_newer_version};

/// rawBody 缓存（Node req.rawBody）：sigGuard 用密文字节验签；日志/加密中间件替换为明文
#[derive(Clone)]
pub struct RawBody(pub Bytes);

/// 标记请求来自 v1 重写（sigGuard 放行）
#[derive(Clone, Default)]
pub struct V1Rewritten;

/// 标记请求已通过 v2 签名校验
#[derive(Clone, Default)]
pub struct V2Signed;

/// API 加密会话（密钥缓存）标记——仅 encActive 请求携带用于响应加密
#[derive(Clone)]
pub struct EncSession {
    pub s2c: [u8; 32],
}

const GLOBAL_BODY_LIMIT: usize = 1024 * 1024;
// 2026-12-22：上传完整会话日志放宽到 8MB 原始 / 16MB JSON（base64 膨胀后仍能容纳）。
const LOGS_BODY_LIMIT: usize = 16 * 1024 * 1024;

fn body_limit_for(path: &str) -> usize {
    // Node 在全局解析器之前按路径给 client/logs 挂 16mb；此处合并到一处
    if path.starts_with("/api/v2/client/logs") {
        LOGS_BODY_LIMIT
    } else {
        GLOBAL_BODY_LIMIT
    }
}

/// 捕获原始请求体字节并放回 Body（供 sigGuard/encGuard/client-logs 使用）。
/// 只对 /api 路径生效 —— 静态资源路径直接放行，避免整包缓冲。
pub async fn raw_body_mw(State(_state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    if !path.starts_with("/api") {
        return next.run(req).await;
    }
    let (parts, body) = req.into_parts();
    let limit = body_limit_for(&path);
    // Content-Length 明显超限时直接拒绝，连第一块都不用读。
    if let Some(len) = parts
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        if len > limit as u64 {
            return respond::err_code(StatusCode::PAYLOAD_TOO_LARGE, "PAYLOAD_TOO_LARGE", "请求体过大");
        }
    }
    // 逐块累计并在超过上限的瞬间中止：先 collect 全量再判长度会被大包打爆内存。
    let collected = http_body_util::Limited::new(Body::from(body), limit).collect().await;
    let bytes = match collected {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return respond::err_code(StatusCode::PAYLOAD_TOO_LARGE, "PAYLOAD_TOO_LARGE", "请求体过大")
        }
    };
    if bytes.len() > limit {
        return respond::err_code(StatusCode::PAYLOAD_TOO_LARGE, "PAYLOAD_TOO_LARGE", "请求体过大");
    }
    let mut req = Request::from_parts(parts, Body::from(bytes.clone()));
    req.extensions_mut().insert(RawBody(bytes));
    next.run(req).await
}

/// 安全响应头
pub async fn security_headers_mw(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    h.insert(header::X_FRAME_OPTIONS, "SAMEORIGIN".parse().unwrap());
    h.insert(header::REFERRER_POLICY, "strict-origin-when-cross-origin".parse().unwrap());
    h.insert(header::HeaderName::from_static("x-permitted-cross-domain-policies"), "none".parse().unwrap());
    h.insert(header::HeaderName::from_static("permissions-policy"), "geolocation=(), microphone=(), camera=()".parse().unwrap());
    resp
}

const CORS_ORIGINS: [&str; 4] = [
    "https://kunawa.cn",
    "https://www.kunawa.cn",
    "http://kunawa.cn",
    "http://www.kunawa.cn",
];

/// CORS 收敛：白名单来源 + 无 Origin 放行；OPTIONS 预检 204
pub async fn cors_mw(req: Request, next: Next) -> Response {
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let allowed = origin.as_deref().map(|o| CORS_ORIGINS.contains(&o)).unwrap_or(false);

    // 预检
    if req.method() == axum::http::Method::OPTIONS {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::NO_CONTENT;
        let h = resp.headers_mut();
        if allowed {
            if let Some(o) = &origin {
                h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, o.parse().unwrap());
                h.insert(header::ACCESS_CONTROL_ALLOW_METHODS, "GET,POST,PUT,DELETE,PATCH,OPTIONS".parse().unwrap());
                h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, "Content-Type,Authorization,X-Enc,X-Sig-Sid,X-Sig-Ts,X-Sig-Nonce,X-Sig".parse().unwrap());
                h.insert(header::VARY, "Origin".parse().unwrap());
            }
        }
        return resp;
    }

    let mut resp = next.run(req).await;
    if allowed {
        if let Some(o) = &origin {
            let h = resp.headers_mut();
            h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, o.parse().unwrap());
            h.insert(header::VARY, "Origin".parse().unwrap());
        }
    }
    resp
}

/// /api 封禁（banned_ips 生效中）
pub async fn ip_ban_mw(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    if !req.uri().path().starts_with("/api") {
        return next.run(req).await;
    }
    let ip = client_ip_from_request(&req);
    if let Some(row) = crate::envguard::banned_ip_row(&state, &ip) {
        return respond::json_status(
            StatusCode::FORBIDDEN,
            json!({
                "success": false,
                "code": "IP_BANNED",
                "message": crate::envguard::ban_ip_message(&row),
            }),
        );
    }
    next.run(req).await
}

/// /api 全局限流（600 次/分钟/IP）
pub async fn api_limiter_mw(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    if !req.uri().path().starts_with("/api") {
        return next.run(req).await;
    }
    let ip = client_ip_from_request(&req);
    if !state.limiters.api.hit(&ip) {
        return respond::rate_limited(60);
    }
    next.run(req).await
}

/// v1 → v2 路径重写（/api/<非 v2> → /api/v2/<path>，带 Deprecation 头）
pub async fn v1_rewrite_mw(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    if path.starts_with("/api") && !path.starts_with("/api/v2") {
        // ⚠️ axum 的路由匹配在中间件之前完成：只改 URI 无法让请求落到 v2 路由
        // （会命中 fallback → 404）。这里改为「二次分发」：构造一份纯 v2 路由表
        // （无 fallback/无本中间件，避免递归），把请求路径改写后直接 oneshot。
        let new_path = if path == "/api" { "/api/v2".to_string() } else { format!("/api/v2{}", &path[4..]) };
        let pq = if let Some(q) = req.uri().query() {
            format!("{}?{}", new_path, q)
        } else {
            new_path
        };
        let mut req = req;
        *req.uri_mut() = axum::http::Uri::builder()
            .path_and_query(pq)
            .build()
            .unwrap_or_else(|_| req.uri().clone());
        req.extensions_mut().insert(V1Rewritten);
        // 重写后仍必须走完整的内层中间件链（版本闸门 / 签名守卫 / 报文体加密），
        // 否则旧客户端走 /api/login 就能绕过版本闸门与加密守卫。
        let v2_router = crate::routes::router(state.clone())
            .with_state(state.clone())
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                api_enc_guard_mw,
            ))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                sig_guard_mw,
            ))
            .layer(axum::middleware::from_fn_with_state(
                state.clone(),
                version_gate_mw,
            ));
        let mut response = v2_router.oneshot(req).await.expect("infallible router");
        response
            .headers_mut()
            .insert(axum::http::header::HeaderName::from_static("deprecation"), "v1; sunset=\"2026-12-31\"".parse().unwrap());
        return response;
    }
    next.run(req).await
}

/// 需要版本闸门的「客户端专用」路径
const CLIENT_GATED_PATHS: [&str; 18] = [
    "/api/v2/login",
    "/api/v2/register",
    "/api/v2/auth/key-login",
    "/api/v2/auth/code-login",
    "/api/v2/auth/code-register",
    "/api/v2/auth/send-code",
    "/api/v2/auth/reset-password",
    "/api/v2/app/check",
    "/api/v2/app/consume",
    "/api/v2/app/quota",
    "/api/v2/client/env/challenge",
    "/api/v2/client/env/challenge-anon",
    "/api/v2/client/env/report",
    "/api/v2/client/env/anonymous",
    "/api/v2/client/handshake",
    "/api/v2/profile",
    "/api/v2/appeal",
    "/api/v2/client/logs",
];

fn min_client_version(state: &AppState) -> String {
    crate::db::get_setting(&state.db, "min_client_version", "").trim().to_string()
}

fn is_internal_stage(state: &AppState) -> bool {
    crate::db::get_setting(&state.db, "internal_stage", "0") == "1"
}

/// 内测阶段 / 云端更新开关
pub fn is_cloud_update_enabled(state: &AppState) -> bool {
    crate::db::get_setting(&state.db, "cloud_update_enabled", "1") == "1"
}
pub fn is_cloud_update_open(state: &AppState) -> bool {
    is_cloud_update_enabled(state) && !is_internal_stage(state)
}

/// 客户端版本硬闸门
pub async fn version_gate_mw(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    if !CLIENT_GATED_PATHS.contains(&path.as_str()) {
        return next.run(req).await;
    }
    // 内测阶段不执行版本闸门；未配置底线放行；非 KunClient 请求放行
    if is_internal_stage(&state) {
        return next.run(req).await;
    }
    let min = min_client_version(&state);
    if min.is_empty() {
        return next.run(req).await;
    }
    let ua = req.headers().get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    let v = client_version_of(Some(ua));
    if v.is_empty() {
        return next.run(req).await;
    }
    if !is_newer_version(&min, &v) {
        return next.run(req).await;
    }
    let download_url = crate::mail::resolve_download_url(&state);
    eprintln!(
        "[VersionGate] 拒绝旧版客户端 {} < {}  {} {}",
        v,
        min,
        req.method(),
        path
    );
    respond::json_status(
        StatusCode::UPGRADE_REQUIRED,
        json!({
            "success": false,
            "code": "VERSION_TOO_OLD",
            "minVersion": min,
            "clientVersion": v,
            "downloadUrl": download_url,
            "message": format!("当前客户端版本过低（要求 {} 或更高），请到官网下载最新版本后重试。", min),
        }),
    )
}

// ─────────────────────────── v2 签名守卫 ───────────────────────────

const SIG_TS_WINDOW_MS: i64 = 120 * 1000;
const SIG_SESSION_TTL_MS: i64 = 24 * 60 * 60 * 1000;
const SIG_NONCE_TTL_MS: i64 = 5 * 60 * 1000;

const SIG_REQUIRED_PATHS: [&str; 14] = [
    "/api/v2/login",
    "/api/v2/register",
    "/api/v2/auth/key-login",
    "/api/v2/auth/code-login",
    "/api/v2/auth/code-register",
    "/api/v2/app/check",
    "/api/v2/app/consume",
    "/api/v2/client/env/challenge",
    "/api/v2/client/env/report",
    "/api/v2/client/env/challenge-anon",
    "/api/v2/client/env/anonymous",
    "/api/v2/usage/log",
    "/api/v2/feedback",
    "/api/v2/client/logs",
];

fn now_ms() -> i64 {
    crate::util::now_ms()
}

fn sig_session_prune(state: &AppState) {
    let now = now_ms();
    let mut map = state.sig_sessions.lock().unwrap();
    let expired_sids: Vec<String> = map
        .iter()
        .filter(|(_, s)| s.expire_at_ms <= now)
        .map(|(k, _)| k.clone())
        .collect();
    for sid in expired_sids {
        map.remove(&sid);
    }
    for s in map.values_mut() {
        s.used_nonces.retain(|_, exp| *exp > now);
    }
}

/// 签发握手会话（sid/secret hex；secret 只走 HTTPS 一次）
pub fn sig_issue_session(state: &AppState) -> (String, String, i64) {
    sig_session_prune(state);
    if state.sig_sessions.lock().unwrap().len() > 50_000 {
        sig_session_prune(state);
    }
    let sid = crate::util::random_hex(16);
    let secret = crate::util::random_hex(32);
    state.sig_sessions.lock().unwrap().insert(
        sid.clone(),
        crate::state::SigSession { secret: secret.clone(), expire_at_ms: now_ms() + SIG_SESSION_TTL_MS, used_nonces: Default::default() },
    );
    (sid, secret, SIG_SESSION_TTL_MS / 1000)
}

fn timing_safe_eq(a: &str, b: &str) -> bool {
    crate::util::timing_safe_eq(a, b)
}

pub async fn sig_guard_mw(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    // v1 重写请求放行
    if req.extensions().get::<V1Rewritten>().is_some() {
        return next.run(req).await;
    }
    let path = req.uri().path().to_string();
    let mut req = req;

    // 版本签票只认经统一校验的正式会话：账号存在、启用、未封禁、session_epoch 一致，
    // 且不是 2FA 挑战票据。此时尚未校验请求签名，只有签名通过才会继续到业务路由。
    let verified = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .and_then(|token| auth::RequireAuth::from_token(&state, token).ok());
    if let Some(auth) = verified {
        req.extensions_mut().insert(auth);
    }

    let x_enc = req.headers().get("x-enc").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let need = SIG_REQUIRED_PATHS.contains(&path.as_str()) || !x_enc.is_empty();

    let sid = req.headers().get("x-sig-sid").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let ts = req.headers().get("x-sig-ts").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let nonce = req.headers().get("x-sig-nonce").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let sig = req.headers().get("x-sig").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();

    if sid.is_empty() || ts.is_empty() || nonce.is_empty() || sig.is_empty() {
        if !need {
            return next.run(req).await;
        }
        return respond::json_status(
            StatusCode::UNAUTHORIZED,
            json!({ "success": false, "code": "SIG_REQUIRED", "message": "客户端版本过旧，请升级到最新版本" }),
        );
    }

    let session = state.sig_sessions.lock().unwrap().get(&sid).map(|s| (s.secret.clone(), s.expire_at_ms));
    let Some((secret, expire_at_ms)) = session else {
        if !need {
            return next.run(req).await;
        }
        return respond::json_status(
            StatusCode::UNAUTHORIZED,
            json!({ "success": false, "code": "SIG_SESSION_EXPIRED", "message": "签名会话已过期，请重新握手" }),
        );
    };
    if expire_at_ms <= now_ms() {
        if !need {
            return next.run(req).await;
        }
        return respond::json_status(
            StatusCode::UNAUTHORIZED,
            json!({ "success": false, "code": "SIG_SESSION_EXPIRED", "message": "签名会话已过期，请重新握手" }),
        );
    }
    let ts_num: i64 = ts.parse().unwrap_or(i64::MIN);
    if ts_num == i64::MIN || (now_ms() - ts_num).abs() > SIG_TS_WINDOW_MS {
        if !need {
            return next.run(req).await;
        }
        return respond::json_status(
            StatusCode::UNAUTHORIZED,
            json!({ "success": false, "code": "SIG_EXPIRED", "message": "请求时间戳超出允许窗口" }),
        );
    }
    let raw = req.extensions().get::<RawBody>().map(|r| r.0.clone()).unwrap_or_default();
    let body_hash = sha256_hex(raw.as_ref());
    let expected = hmac_sha256_base64(
        secret.as_bytes(),
        &format!("{}\n{}\n{}\n{}\n{}", ts, nonce, req.method(), path, body_hash),
    );
    if !timing_safe_eq(&sig, &expected) {
        if !need {
            return next.run(req).await;
        }
        return respond::json_status(
            StatusCode::UNAUTHORIZED,
            json!({ "success": false, "code": "SIG_INVALID", "message": "请求签名校验失败" }),
        );
    }
    // 同一把锁内完成「查重 + 写入」：此前先查后写分两次加锁，并发下同一 nonce
    // 的多个请求都能通过重放检查（重放竞态）。
    let replayed_now = {
        let mut map = state.sig_sessions.lock().unwrap();
        match map.get_mut(&sid) {
            Some(s) => {
                if s.used_nonces.contains_key(&nonce) {
                    true
                } else {
                    s.used_nonces.insert(nonce.clone(), now_ms() + SIG_NONCE_TTL_MS);
                    false
                }
            }
            None => false,
        }
    };
    if replayed_now {
        if !need {
            return next.run(req).await;
        }
        return respond::json_status(
            StatusCode::UNAUTHORIZED,
            json!({ "success": false, "code": "SIG_REPLAY", "message": "检测到重放请求" }),
        );
    }
    req.extensions_mut().insert(V2Signed);
    next.run(req).await
}

// ─────────────────────────── API 报文体加密（AES-256-GCM） ───────────────────────────

const API_ENC_ALG: &str = "A256GCM";
const API_ENC_VERSION: i64 = 1;
const API_ENC_AAD: &[u8] = b"KunClient-ENC-v1";
const API_ENC_PUBLIC_PATHS: [&str; 11] = [
    "/api/v2/client/handshake",
    "/api/v2/app/version",
    "/api/v2/app/update-manifest",
    "/api/app/update-manifest",
    "/api/v2/packages/tools/meta",
    "/api/v2/packages/scrcpy/meta",
    "/api/v2/health",
    "/api/v2/site/info",
    "/api/v2/announcement",
    "/api/v2/subscription/plans",
    "/api/v2/afdian/webhook",
];
const API_ENC_PUBLIC_PREFIXES: [&str; 5] = [
    "/api/v2/app/download/",
    "/api/v2/packages/",
    "/api/v2/tools/",
    "/api/v2/loaders/",
    "/api/v2/pay/",
];

fn api_enc_exempt(path: &str) -> bool {
    API_ENC_PUBLIC_PATHS.contains(&path) || API_ENC_PUBLIC_PREFIXES.iter().any(|p| path.starts_with(p))
}

fn hkdf32(ikm: &[u8], salt: &[u8], info: &str) -> [u8; 32] {
    use hkdf::Hkdf;
    use sha2::Sha256;
    let hk = Hkdf::<Sha256>::new(Some(salt), ikm);
    let mut okm = [0u8; 32];
    hk.expand(info.as_bytes(), &mut okm).expect("hkdf expand");
    okm
}

fn api_enc_keys_of(secret: &str, sid: &str) -> Result<([u8; 32], [u8; 32]), String> {
    let ikm = hex::decode(secret).map_err(|_| "签名会话密钥格式异常".to_string())?;
    if ikm.len() != 32 {
        return Err("签名会话密钥格式异常".to_string());
    }
    Ok((hkdf32(&ikm, sid.as_bytes(), "kunclient-enc-v1/c2s"), hkdf32(&ikm, sid.as_bytes(), "kunclient-enc-v1/s2c")))
}

fn aes_gcm_seal(key: &[u8; 32], plaintext: &[u8]) -> serde_json::Value {
    use aes_gcm::aead::{Aead, KeyInit, Payload};
    use aes_gcm::{Aes256Gcm, Nonce};
    let cipher = Aes256Gcm::new_from_slice(key).expect("aes key");
    let iv: [u8; 12] = rand::random();
    let nonce = Nonce::from_slice(&iv);
    let ct = cipher
        .encrypt(nonce, Payload { msg: plaintext, aad: API_ENC_AAD })
        .expect("aes-gcm seal");
    serde_json::json!({
        "enc": API_ENC_ALG,
        "v": API_ENC_VERSION,
        "iv": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, iv),
        "data": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, ct),
    })
}

fn aes_gcm_open(key: &[u8; 32], envelope: &serde_json::Value) -> Result<Vec<u8>, String> {
    use aes_gcm::aead::{Aead, KeyInit, Payload};
    use aes_gcm::{Aes256Gcm, Nonce};
    if envelope.get("enc").and_then(|v| v.as_str()) != Some(API_ENC_ALG)
        || envelope.get("v").and_then(|v| v.as_i64()) != Some(API_ENC_VERSION)
    {
        return Err("unsupported envelope".into());
    }
    let iv_b64 = envelope.get("iv").and_then(|v| v.as_str()).unwrap_or("");
    let data_b64 = envelope.get("data").and_then(|v| v.as_str()).unwrap_or("");
    let iv = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, iv_b64.as_bytes())
        .map_err(|_| "bad envelope".to_string())?;
    let data = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data_b64.as_bytes())
        .map_err(|_| "bad envelope".to_string())?;
    if iv.len() != 12 || data.len() < 16 {
        return Err("bad envelope".into());
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| "bad key".to_string())?;
    let nonce = Nonce::from_slice(&iv);
    cipher
        .decrypt(nonce, Payload { msg: &data, aad: API_ENC_AAD })
        .map_err(|_| "decrypt failed".to_string())
}

/// 报文体加密中间件：sigGuard 之后。解密请求体 → 业务用明文；响应统一进 GCM 信封。
pub async fn api_enc_guard_mw(State(state): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    if req.extensions().get::<V1Rewritten>().is_some() {
        return next.run(req).await;
    }
    if !path.starts_with("/api/v2/") {
        return next.run(req).await;
    }
    let mode = state.config.enc.mode.clone();
    if mode == "off" {
        return next.run(req).await;
    }
    if path == "/api/v2/client/handshake" {
        return next.run(req).await;
    }
    let x_enc = req.headers().get("x-enc").and_then(|v| v.to_str().ok()).unwrap_or("").to_uppercase();
    let wants_enc = x_enc == API_ENC_ALG;
    if !wants_enc {
        if mode == "enforce" && !api_enc_exempt(&path) {
            return respond::json_status(
                StatusCode::from_u16(426).unwrap(),
                json!({
                    "success": false,
                    "code": "ENC_REQUIRED",
                    "message": "客户端版本过旧，请升级到支持加密的最新版本",
                }),
            );
        }
        return next.run(req).await;
    }

    // 带 X-Enc 的请求必须来自已验签会话
    let sid = req.headers().get("x-sig-sid").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let session = state.sig_sessions.lock().unwrap().get(&sid).map(|s| (s.secret.clone(), s.expire_at_ms));
    let signed = req.extensions().get::<V2Signed>().is_some();
    let session = match (signed, session) {
        (true, Some((secret, exp))) if exp > now_ms() => Some((secret, exp)),
        _ => None,
    };
    let Some((secret, _)) = session else {
        return respond::json_status(
            StatusCode::UNAUTHORIZED,
            json!({ "success": false, "code": "ENC_SESSION", "message": "加密会话无效，请重新握手" }),
        );
    };
    let (c2s, s2c) = match api_enc_keys_of(&secret, &sid) {
        Ok(k) => k,
        Err(_) => {
            return respond::json_status(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "success": false, "code": "ENC_SERVER", "message": "服务器加密会话异常" }),
            );
        }
    };

    let mut req = req;
    req.extensions_mut().insert(EncSession { s2c });
    // 请求头 X-Enc 透传给客户端
    let method = req.method().clone();
    if method == axum::http::Method::GET || method == axum::http::Method::HEAD {
        let mut resp = next.run(req).await;
        resp.headers_mut().insert(
            axum::http::header::HeaderName::from_static("x-enc"),
            API_ENC_ALG.parse().unwrap(),
        );
        return encrypt_response(resp, &s2c).await;
    }

    // 解密请求体
    let raw = req.extensions().get::<RawBody>().map(|r| r.0.clone()).unwrap_or_default();
    if raw.is_empty() {
        return respond::json_status(
            StatusCode::BAD_REQUEST,
            json!({ "success": false, "code": "ENC_INVALID", "message": "加密请求体格式无效" }),
        );
    }
    let envelope: serde_json::Value = match serde_json::from_slice(&raw) {
        Ok(v) => v,
        Err(_) => {
            return respond::json_status(
                StatusCode::BAD_REQUEST,
                json!({ "success": false, "code": "ENC_INVALID", "message": "加密请求体格式无效" }),
            );
        }
    };
    let plain = match aes_gcm_open(&c2s, &envelope) {
        Ok(p) => p,
        Err(_) => {
            return respond::json_status(
                StatusCode::BAD_REQUEST,
                json!({ "success": false, "code": "ENC_INVALID", "message": "请求体解密失败，请重新握手后重试" }),
            );
        }
    };
    // 替换 req body 与 RawBody 为明文
    let plain_bytes = Bytes::from(plain.clone());
    let (parts, _body) = req.into_parts();
    let mut req = Request::from_parts(parts, Body::from(plain_bytes.clone()));
    req.extensions_mut().insert(RawBody(plain_bytes));
    req.extensions_mut().insert(EncSession { s2c });
    let mut resp = next.run(req).await;
    resp.headers_mut().insert(
        axum::http::header::HeaderName::from_static("x-enc"),
        API_ENC_ALG.parse().unwrap(),
    );
    encrypt_response(resp, &s2c).await
}

/// 把响应 JSON 统一进 GCM 信封（仅 encActive 请求走这里）
async fn encrypt_response(resp: Response, s2c: &[u8; 32]) -> Response {
    let is_json = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.starts_with("application/json"))
        .unwrap_or(false);
    if !is_json {
        return resp;
    }
    let (parts, body) = resp.into_parts();
    let collected = match Body::from(body).collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return respond::json_status(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "success": false, "code": "ENC_SERVER", "message": "服务器加密响应失败" }),
            );
        }
    };
    if collected.is_empty() {
        return Response::from_parts(parts, Body::empty());
    }
    let envelope = aes_gcm_seal(s2c, collected.as_ref());
    let mut out = respond::json_status(StatusCode::OK, envelope);
    out.headers_mut().insert(
        axum::http::header::HeaderName::from_static("x-enc"),
        API_ENC_ALG.parse().unwrap(),
    );
    // 保留原响应的状态码
    *out.status_mut() = parts.status;
    out
}
