//! Auth 路由（/api/v2/login、register、key-login、send-code、reset-password、
//! code-login、code-register、bind-email、verify、2FA 系列、generate-key 系列）。

use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::auth::{self, RequireAdmin, RequireAuth, RequireDeveloper, RequireStaff};
use crate::mail::{self, AccountMailInfo};
use crate::respond::{self, login_rate_limited, rate_limited};
use crate::routes::*;
use crate::state::AppState;
use crate::util::*;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v2/login", post(login))
        .route("/api/v2/register", post(register))
        .route("/api/v2/auth/key-login", post(key_login))
        .route("/api/v2/auth/generate-key", post(admin_generate_key))
        .route("/api/v2/user/generate-key", post(user_generate_key))
        .route("/api/v2/auth/send-code", post(send_code))
        .route("/api/v2/auth/reset-password", post(reset_password))
        .route("/api/v2/auth/code-login", post(code_login))
        .route("/api/v2/auth/code-register", post(code_register))
        .route("/api/v2/user/bind-email", post(bind_email))
        .route("/api/v2/user/send-bind-code", post(send_bind_code))
        .route("/api/v2/verify", post(verify))
        .route("/api/v2/auth/2fa/resend", post(two_fa_resend))
        .route("/api/v2/auth/2fa/verify", post(two_fa_verify))
        .route("/api/v2/auth/2fa/send-code", post(two_fa_send_code))
        .route("/api/v2/user/2fa", post(user_two_fa))
}

// ─────────────────────────── 登录通知邮件 ───────────────────────────

pub async fn send_login_notification(
    state: &Arc<AppState>,
    user: &Value,
    ip: &str,
    via: &str,
    app: &str,
) {
    if !state.mail.enabled() {
        eprintln!("[LoginMail] 跳过：邮件服务未启用");
        return;
    }
    let username = user.get("username").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let email = user.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if email.is_empty() {
        eprintln!("[LoginMail] 跳过：{} 未绑定邮箱", username);
        return;
    }
    if crate::db::get_setting(&state.db, "login_mail_notify", "1") != "1" {
        eprintln!("[LoginMail] 跳过：全局开关 login_mail_notify 已关闭");
        return;
    }
    if user.get("login_notify_enabled").and_then(|v| v.as_i64()) == Some(0) {
        eprintln!("[LoginMail] 跳过：{} 个人关闭了登录通知", username);
        return;
    }
    // 只在「异地 / 新设备」时发：查该用户最近成功登录的 IP，
    // 本次 IP 已出现过就跳过（同网络重复登录不打扰）。
    let user_id = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let seen_before = state
        .db
        .query_all(
            "SELECT ip_address FROM login_logs WHERE user_id = ? AND status = 'success' \
             AND ip_address = ? \
             AND id < (SELECT MAX(id) FROM login_logs WHERE user_id = ?) \
             AND login_time > datetime('now', '-90 days') LIMIT 1",
            vec![user_id.into(), ip.into(), user_id.into()],
        )
        .unwrap_or_default()
        .first()
        .is_some();
    if seen_before {
        eprintln!("[LoginMail] 跳过：{} 来自已知 IP {}（非异地）", username, crate::util::mask_ip(ip));
        return;
    }
    eprintln!("[LoginMail] {} 来自新 IP {}，发送异地登录通知", username, crate::util::mask_ip(ip));
    let time = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let loc = if ip.is_empty() { String::new() } else { mail::ip_location(ip) };
    let html = mail::mail_document(
        &state.config.public_url,
        "登录通知",
        "你的账号刚刚登录",
        "下面是这次登录的匹配信息，花两秒核对一下。",
        &format!(
            "{}<div style=\"margin:2px 0 0\">{}</div><div style=\"margin-top:4px;font-size:12.5px;line-height:1.8;color:#4b5a71\">如果这确实是你本人，不用做任何事。</div>",
            mail::mail_info_table(&[
                ("账号", html_escape(&username)),
                ("应用", html_escape(app)),
                ("时间", html_escape(&time)),
                ("地点", html_escape(&loc)),
                ("IP", html_escape(&crate::util::mask_ip(ip))),
                ("方式", html_escape(via)),
            ]),
            mail::mail_button(&format!("{}/console/", state.config.public_url.trim_end_matches('/')), "去控制台改密码", "ghost"),
        ),
        "如非本人操作，请立即修改密码并检查账号安全。",
    );
    let _ = state
        .mail
        .send(mail::MailOptions {
            to: email,
            subject: format!("账号登录通知 - {}", username),
            html: Some(html),
            text: None,
            reply_to: None,
            from: None,
        })
        .await
        .map_err(|e| eprintln!("[Email] 登录通知发送失败: {}", e.message()));
}

/// 通用：登录接口成功后的统一收尾
fn login_success_response(state: &AppState, user: &Value, via_note: &str, _app: &str) -> Response {
    let token = auth::sign_token(state, user.get("id").and_then(|v| v.as_i64()).unwrap_or(0), user.get("username").and_then(|v| v.as_str()).unwrap_or(""), user.get("role").and_then(|v| v.as_str()).unwrap_or("user"));
    let entitlement = crate::subscription::entitlement_of(state, user);
    let _ = via_note;
    respond::json_ok(json!({
        "success": true,
        "message": "登录成功",
        "data": {
            "token": token,
            "username": user.get("username").cloned().unwrap_or(Value::Null),
            "role": user.get("role").cloned().unwrap_or(Value::Null),
            "signature": user.get("signature").cloned().unwrap_or(json!("")),
            "expiresIn": 86400,
            "entitlement": entitlement,
        }
    }))
}

// ─────────────────────────── POST /api/v2/login ───────────────────────────

async fn login(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    let username = body.get("username").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let password = body.get("password").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if username.is_empty() || password.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请输入用户名和密码");
    }
    // 防撞库：IP + (IP+账号) 双维度
    if !state.limiters.login_ip.hit(&ip) {
        return login_rate_limited();
    }
    let login_user_key = format!("{}|{}", ip, username);
    if !state.limiters.login_user.hit(&login_user_key) {
        state.limiters.login_ip.refund(&ip);
        return login_rate_limited();
    }

    let row = state
        .db
        .query_one("SELECT * FROM users WHERE username = ?", vec![username.clone().into()])
        .ok()
        .flatten();
    let Some(user) = row else {
        return respond::err(StatusCode::UNAUTHORIZED, "用户名或密码错误");
    };

    if let Some(ban) = auth::active_ban_of(&user) {
        let ap = auth::appeal_of(&state.db, user.get("id").and_then(|v| v.as_i64()).unwrap_or(0));
        return auth::ban_response(&ban, ap.as_ref());
    }
    let ok = user
        .get("password")
        .and_then(|v| v.as_str())
        .map(|h| verify_password(&password, h))
        .unwrap_or(false);
    if !ok {
        let uid = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        insert_login_log(&state, Some(uid), &username, "failed", &ip, login_app_name(&body));
        crate::db::save_db();
        return respond::err(StatusCode::UNAUTHORIZED, "用户名或密码错误");
    }

    // E5：登录成功退额度
    state.limiters.login_ip.refund(&ip);
    state.limiters.login_user.refund(&login_user_key);

    // 双重验证（密码登录必须第二因子）
    if user.get("two_factor_enabled").and_then(|v| v.as_i64()) == Some(1) {
        let via = "密码";
        match issue_two_factor_challenge(&state, &user, body.get("app").and_then(|v| v.as_str()), via, None).await {
            TwoFactorChallenge::Ok { ticket, masked_email } => {
                return respond::json_status(
                    StatusCode::FORBIDDEN,
                    json!({
                        "success": false,
                        "code": "2FA_REQUIRED",
                        "message": format!("账号已开启登录双重验证，验证码已发送至 {}", masked_email),
                        "data": { "ticket": ticket, "maskedEmail": masked_email },
                    }),
                );
            }
            TwoFactorChallenge::Err { status, message } => {
                return respond::err(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), message);
            }
        }
    }

    let uid = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let _ = state.db.run("UPDATE users SET last_login = datetime('now') WHERE id = ?", vec![uid.into()]);
    insert_login_log(&state, Some(uid), &username, "success", &ip, login_app_name(&body));
    crate::db::save_db();

    // 登录通知（fire-and-forget）
    {
        let state2 = Arc::clone(&state);
        let user2 = user.clone();
        let ip2 = ip.clone();
        let app = login_app_name(&body).to_string();
        tokio::spawn(async move {
            send_login_notification(&state2, &user2, &ip2, "密码", &app).await;
        });
    }
    login_success_response(&state, &user, "密码", &login_app_name(&body))
}

fn login_app_name(body: &Value) -> &'static str {
    auth::login_app_name_from_raw(body.get("app").and_then(|v| v.as_str()))
}

// ─────────────────────────── POST /api/v2/register ───────────────────────────

async fn register(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    if !state.limiters.register.hit(&ip) {
        return rate_limited(60);
    }
    let username = body.get("username").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let password = body.get("password").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if username.is_empty() || password.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请输入用户名和密码");
    }
    // 法务合规：必须先同意条款
    if body.get("agree").is_some() || body.get("termsAccepted").is_some() {
        let agree = truthy(body.get("agree"))
            || truthy(body.get("termsAccepted"))
            || body.get("termsAccepted") == Some(&Value::Bool(true));
        if !agree {
            return respond::err(StatusCode::BAD_REQUEST, format!("请先阅读并同意{}", LEGAL_DOCS));
        }
    }
    if let Some(msg) = username_error(&username) {
        return respond::err(StatusCode::BAD_REQUEST, msg);
    }
    if password.len() < 6 {
        return respond::err(StatusCode::BAD_REQUEST, "密码至少6个字符");
    }
    let agree_truthy = truthy(body.get("agree"))
        || truthy(body.get("termsAccepted"))
        || body.get("termsAccepted") == Some(&Value::Bool(true));
    let cb = body.get("crossBorderConsent");
    let cb_truthy = truthy(cb);
    let insert = state.db.run(
        "INSERT INTO users (username, password, terms_accepted_at, legal_version, cross_border_consent_at) VALUES (?, ?, ?, ?, ?)",
        vec![
            username.clone().into(),
            hash_password(&password).into(),
            if agree_truthy { Value::String(now_iso()) } else { Value::Null }.into(),
            LEGAL_VERSION.into(),
            if cb_truthy { Value::String(now_iso()) } else { Value::Null }.into(),
        ],
    );
    if let Err(e) = insert {
        let msg = e.to_string();
        if msg.contains("UNIQUE") {
            return respond::err(StatusCode::BAD_REQUEST, "用户名已存在");
        }
        eprintln!("[register] 插入失败: {}", msg);
        return respond::err(StatusCode::INTERNAL_SERVER_ERROR, "注册失败");
    }
    crate::db::save_db();
    let user = state
        .db
        .query_one("SELECT * FROM users WHERE username = ?", vec![username.clone().into()])
        .ok()
        .flatten()
        .unwrap_or_else(|| json!({ "id": state.db.last_insert_rowid(), "username": username, "role": "user" }));
    crate::catalog::apply_trial_days(&state, &user);
    let fresh = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![user.get("id").and_then(|v| v.as_i64()).unwrap_or(0).into()])
        .ok()
        .flatten()
        .unwrap_or_else(|| user.clone());
    let token = auth::sign_token(&state, user.get("id").and_then(|v| v.as_i64()).unwrap_or(0), &username, user.get("role").and_then(|v| v.as_str()).unwrap_or("user"));
    let entitlement = crate::catalog::entitlement_of(&state, &fresh);
    respond::json_ok(json!({
        "success": true,
        "message": "注册成功",
        "data": {
            "token": token,
            "username": username,
            "role": user.get("role").cloned().unwrap_or(json!("user")),
            "expiresIn": 86400,
            "entitlement": entitlement,
        }
    }))
}

// ─────────────────────────── POST /api/v2/auth/key-login ───────────────────────────

/// 卡密核销后的统一收尾：授予会员等级（只升不降）
fn apply_key_entitlement(state: &AppState, user_id: i64, key_row: &Value, grant_days: i64) {
    let user = state
        .db
        .query_one("SELECT id, vip_level, vip_expire_at, agent_id FROM users WHERE id = ?", vec![user_id.into()])
        .ok()
        .flatten();
    let Some(user) = user else { return };
    if grant_days > 0 {
        let granted = normalize_vip_level(key_row.get("grant_level").and_then(|v| v.as_str()).unwrap_or("vip"));
        let cur = normalize_vip_level(user.get("vip_level").and_then(|v| v.as_str()).unwrap_or("normal"));
        if vip_level_rank(granted) > vip_level_rank(cur) {
            let _ = state.db.run("UPDATE users SET vip_level = ? WHERE id = ?", vec![granted.to_string().into(), user_id.into()]);
        }
    }
    // 代理角色已删除：agent_id 不再写入
}

async fn key_login(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    if !state.limiters.key_login.hit(&ip) {
        return login_rate_limited();
    }
    let key = body.get("key").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if key.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请输入密钥");
    }
    let normalized = key.trim().to_uppercase();
    let key_row = state
        .db
        .query_one("SELECT * FROM license_keys WHERE key_code = ?", vec![normalized.clone().into()])
        .ok()
        .flatten();
    // v2 安全口径：无效/已用/禁用/过期 一律同一句 401
    let invalid = || {
        respond::json_status(
            StatusCode::UNAUTHORIZED,
            json!({ "success": false, "code": "KEY_INVALID", "message": "密钥无效或已失效" }),
        )
    };
    let Some(key_row) = key_row else { return invalid() };
    let status = key_row.get("status").and_then(|v| v.as_str()).unwrap_or("");
    if status != "active" {
        return invalid();
    }
    if let Some(exp) = key_row.get("expires_at").and_then(|v| v.as_str()) {
        if !exp.is_empty() && to_date(exp).map(|d| d < chrono::Utc::now()).unwrap_or(false) {
            return invalid();
        }
    }

    let mut user = key_row
        .get("user_id")
        .and_then(|v| v.as_i64())
        .and_then(|uid| state.db.query_one("SELECT * FROM users WHERE id = ?", vec![uid.into()]).ok().flatten());

    if user.is_none() {
        // 自动创建用户（卡密即账号）
        let suffix: String = normalized.chars().rev().take(8).collect::<String>().chars().rev().collect::<String>().to_lowercase();
        let auto_username = format!("user_{}", suffix);
        let auto_password = random_hex(8);
        let insert = state.db.run(
            "INSERT INTO users (username, password) VALUES (?, ?)",
            vec![auto_username.clone().into(), hash_password(&auto_password).into()],
        );
        match insert {
            Ok(_) => {
                user = state.db.query_one("SELECT * FROM users WHERE username = ?", vec![auto_username.clone().into()]).ok().flatten();
                if let Some(u) = &user {
                    let _ = state.db.run(
                        "UPDATE license_keys SET user_id = ? WHERE id = ?",
                        vec![u.get("id").cloned().unwrap_or(json!(0)).into(), key_row.get("id").cloned().unwrap_or(json!(0)).into()],
                    );
                }
            }
            Err(_) => {
                user = state.db.query_one("SELECT * FROM users WHERE username = ?", vec![auto_username.clone().into()]).ok().flatten();
                if let Some(u) = &user {
                    let _ = state.db.run(
                        "UPDATE license_keys SET user_id = ? WHERE id = ?",
                        vec![u.get("id").cloned().unwrap_or(json!(0)).into(), key_row.get("id").cloned().unwrap_or(json!(0)).into()],
                    );
                }
            }
        }
    }
    let Some(user) = user else {
        return respond::err(StatusCode::INTERNAL_SERVER_ERROR, "密钥登录失败");
    };
    let uid = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);

    if let Some(ban) = auth::active_ban_of(&user) {
        let ap = auth::appeal_of(&state.db, uid);
        return auth::ban_response(&ban, ap.as_ref());
    }

    // 2FA：消费推迟到二次校验通过
    if user.get("two_factor_enabled").and_then(|v| v.as_i64()) == Some(1) {
        let key_id = key_row.get("id").and_then(|v| v.as_i64());
        match issue_two_factor_challenge(&state, &user, body.get("app").and_then(|v| v.as_str()), "卡密", key_id).await {
            TwoFactorChallenge::Ok { ticket, masked_email } => {
                return respond::json_status(
                    StatusCode::FORBIDDEN,
                    json!({
                        "success": false,
                        "code": "2FA_REQUIRED",
                        "message": format!("账号已开启登录双重验证，验证码已发送至 {}", masked_email),
                        "data": { "ticket": ticket, "maskedEmail": masked_email },
                    }),
                );
            }
            TwoFactorChallenge::Err { status, message } => {
                return respond::err(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), message);
            }
        }
    }

    // 消费卡密
    let grant_days = key_row.get("days").and_then(|v| v.as_i64()).unwrap_or(0);
    let _ = state.db.run(
        "UPDATE license_keys SET status = 'used', user_id = ? WHERE id = ?",
        vec![uid.into(), key_row.get("id").cloned().unwrap_or(json!(0)).into()],
    );
    if grant_days > 0 {
        crate::subscription::activate(
            &state,
            uid,
            &crate::subscription::ActivateOpts {
                days: grant_days,
                plan_code: Some("key".into()),
                source: Some("key".into()),
                source_id: key_row.get("id").and_then(|v| v.as_i64()),
                event_kind: Some("key_activate".into()),
                note: Some(format!("卡密 {} 激活 {} 天", normalized, grant_days)),
                ..Default::default()
            },
        );
    }
    apply_key_entitlement(&state, uid, &key_row, grant_days);
    let _ = state.db.run("UPDATE users SET last_login = datetime('now') WHERE id = ?", vec![uid.into()]);
    insert_login_log(&state, Some(uid), user.get("username").and_then(|v| v.as_str()).unwrap_or(""), "success", &ip, login_app_name(&body));
    crate::db::save_db();

    {
        let state2 = Arc::clone(&state);
        let user2 = user.clone();
        let ip2 = ip.clone();
        let app = login_app_name(&body).to_string();
        tokio::spawn(async move {
            send_login_notification(&state2, &user2, &ip2, "卡密", &app).await;
        });
    }
    let fresh = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![uid.into()])
        .ok()
        .flatten()
        .unwrap_or_else(|| user.clone());
    let token = auth::sign_token(&state, uid, fresh.get("username").and_then(|v| v.as_str()).unwrap_or(""), fresh.get("role").and_then(|v| v.as_str()).unwrap_or("user"));
    let grant_msg = if grant_days > 0 { format!("，已自动开通 {} 天会员", grant_days) } else { String::new() };
    let entitlement = crate::catalog::entitlement_of(&state, &fresh);
    respond::json_ok(json!({
        "success": true,
        "message": format!("密钥登录成功{}", grant_msg),
        "data": {
            "token": token,
            "username": fresh.get("username").cloned().unwrap_or(Value::Null),
            "role": fresh.get("role").cloned().unwrap_or(Value::Null),
            "signature": fresh.get("signature").cloned().unwrap_or(json!("")),
            "expiresIn": 86400,
            "grantedDays": grant_days,
            "entitlement": entitlement,
        }
    }))
}

// ─────────────────────────── generate-key ───────────────────────────

async fn admin_generate_key(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let key = generate_key();
    match state.db.run("INSERT INTO license_keys (key_code, status) VALUES (?, 'active')", vec![key.clone().into()]) {
        Ok(_) => {
            crate::db::save_db();
            respond::json_ok(json!({ "success": true, "data": { "key": key } }))
        }
        Err(e) => respond::err(StatusCode::INTERNAL_SERVER_ERROR, format!("生成密钥失败: {}", e)),
    }
}

async fn user_generate_key(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let _ = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    const MAX_ACTIVE_KEYS: i64 = 20;
    let active_n = state.db.count(
        "SELECT COUNT(*) AS n FROM license_keys WHERE user_id = ? AND status = 'active'",
        vec![auth.id().into()],
    );
    if active_n >= MAX_ACTIVE_KEYS {
        return respond::json_status(
            StatusCode::TOO_MANY_REQUESTS,
            json!({
                "success": false,
                "message": format!("有效密钥已达上限（{} 个），请先停用或删除不用的密钥再生成", MAX_ACTIVE_KEYS),
            }),
        );
    }
    let key = generate_key();
    match state.db.run(
        "INSERT INTO license_keys (key_code, status, user_id) VALUES (?, 'active', ?)",
        vec![key.clone().into(), auth.id().into()],
    ) {
        Ok(_) => {
            crate::db::save_db();
            respond::json_ok(json!({ "success": true, "data": { "key": key } }))
        }
        Err(e) => respond::err(StatusCode::INTERNAL_SERVER_ERROR, format!("生成密钥失败: {}", e)),
    }
}

// ─────────────────────────── POST /api/v2/auth/send-code ───────────────────────────

async fn send_code(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    if !state.limiters.code.hit(&ip) {
        return rate_limited(60);
    }
    let email = body.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let raw_type = body
        .get("type")
        .or_else(|| body.get("scene"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let type_ = if ["login", "register", "reset"].contains(&raw_type.as_str()) { raw_type } else { "register".to_string() };

    if !is_valid_email_address(&email) {
        return respond::err(StatusCode::BAD_REQUEST, "请输入有效的邮箱地址");
    }
    if code_recently_sent(&state, &email, None) {
        return respond::err(StatusCode::TOO_MANY_REQUESTS, "请60秒后再试");
    }
    if code_hourly_cap_reached(&state, &email) {
        return respond::err(StatusCode::TOO_MANY_REQUESTS, "该邮箱验证码发送过于频繁，请1小时后再试");
    }
    let exists = state
        .db
        .query_one("SELECT id FROM users WHERE email = ?", vec![email.clone().into()])
        .ok()
        .flatten()
        .is_some();
    if type_ == "register" && exists {
        return respond::err(StatusCode::BAD_REQUEST, "该邮箱已注册");
    }
    if (type_ == "login" || type_ == "reset") && !exists {
        return respond::err(StatusCode::BAD_REQUEST, "该邮箱未注册");
    }
    if type_ == "login" && exists {
        let enabled = state
            .db
            .query_one("SELECT email_login_enabled FROM users WHERE email = ?", vec![email.clone().into()])
            .ok()
            .flatten()
            .and_then(|r| r.get("email_login_enabled").and_then(|v| v.as_i64()));
        if enabled == Some(0) {
            return respond::err(StatusCode::FORBIDDEN, "该用户已关闭邮箱登录");
        }
    }

    let code = generate_code();
    let expires_at = new_code_expires_at();
    let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = ?", vec![email.clone().into(), type_.clone().into()]);
    let _ = state.db.run(
        "INSERT INTO verification_codes (email, code, type, expires_at) VALUES (?, ?, ?, ?)",
        vec![email.clone().into(), code.clone().into(), type_.clone().into(), expires_at.into()],
    );
    crate::db::save_db();

    if !state.mail.enabled() {
        let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = ?", vec![email.clone().into(), type_.clone().into()]);
        crate::db::save_db();
        return respond::json_status(
            StatusCode::from_u16(503).unwrap(),
            json!({
                "success": false,
                "message": "本站邮件服务未启用，无法发送验证码（请在服务端 config.local.json 中开启 mail.enabled 并填写 SMTP 账号）",
            }),
        );
    }
    match mail::send_code_email(&state, &email, &code, 10).await {
        Ok(_) => respond::json_ok(json!({
            "success": true,
            "message": "验证码已发送，若未收到请检查垃圾邮件",
            "data": { "expiresIn": 600 },
        })),
        Err(e) => {
            let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = ?", vec![email.clone().into(), type_.clone().into()]);
            crate::db::save_db();
            eprintln!("[Email] 发送失败: {}", e.message());
            respond::json_status(
                StatusCode::BAD_GATEWAY,
                json!({ "success": false, "message": "验证码发送失败，请稍后重试或联系管理员" }),
            )
        }
    }
}

// ─────────────────────────── POST /api/v2/auth/reset-password ───────────────────────────

async fn reset_password(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    let email = body.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let code = body.get("code").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let new_password = body.get("newPassword").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if email.is_empty() || code.is_empty() || new_password.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请填写邮箱、验证码和新密码");
    }
    if new_password.len() < 6 {
        return respond::err(StatusCode::BAD_REQUEST, "密码至少 6 个字符");
    }
    let user = state
        .db
        .query_one("SELECT * FROM users WHERE email = ?", vec![email.clone().into()])
        .ok()
        .flatten();
    let Some(user) = user else {
        return respond::err(StatusCode::NOT_FOUND, "该邮箱未注册");
    };
    if user.get("status").and_then(|v| v.as_str()) == Some("banned") {
        return respond::err(StatusCode::FORBIDDEN, "账号已被封禁");
    }
    match fetch_valid_code(&state, &email, "reset", &code) {
        CodeCheck::Locked => respond::json_status(StatusCode::TOO_MANY_REQUESTS, json!({ "success": false, "message": CODE_LOCKED_MSG })),
        CodeCheck::NotFound => respond::err(StatusCode::UNAUTHORIZED, "验证码无效或已过期"),
        CodeCheck::Row(_) => {
            code_fail_clear(&state, &email, "reset");
            let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'reset'", vec![email.clone().into()]);
            let epoch = std::cmp::max(
                auth::now_secs(),
                user.get("session_epoch").and_then(|v| v.as_i64()).unwrap_or(0) + 1,
            );
            let uid = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let _ = state.db.run(
                "UPDATE users SET password = ?, session_epoch = ? WHERE id = ?",
                vec![hash_password(&new_password).into(), epoch.into(), uid.into()],
            );
            crate::db::save_db();
            // 安全警报：改密通知账号主人
            let state2 = Arc::clone(&state);
            let user2 = user.clone();
            tokio::spawn(async move {
                let _ = mail::send_account_mail(&state2, "password_changed", Some(&user2), &AccountMailInfo::default()).await;
            });
            respond::json_ok(json!({ "success": true, "message": "密码已重置，请用新密码登录" }))
        }
    }
}

// ─────────────────────────── POST /api/v2/auth/code-login ───────────────────────────

async fn code_login(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    let email = body.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let code = body.get("code").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if email.is_empty() || code.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请输入邮箱和验证码");
    }
    match fetch_valid_code(&state, &email, "login", &code) {
        CodeCheck::Locked => respond::json_status(StatusCode::TOO_MANY_REQUESTS, json!({ "success": false, "message": CODE_LOCKED_MSG })),
        CodeCheck::NotFound => respond::err(StatusCode::UNAUTHORIZED, "验证码无效或已过期"),
        CodeCheck::Row(_) => {
            let user = state
                .db
                .query_one("SELECT * FROM users WHERE email = ?", vec![email.clone().into()])
                .ok()
                .flatten();
            let Some(user) = user else {
                return respond::err(StatusCode::UNAUTHORIZED, "用户不存在");
            };
            if let Some(ban) = auth::active_ban_of(&user) {
                let ap = auth::appeal_of(&state.db, user.get("id").and_then(|v| v.as_i64()).unwrap_or(0));
                return auth::ban_response(&ban, ap.as_ref());
            }
            if user.get("email_login_enabled").and_then(|v| v.as_i64()) == Some(0) {
                return respond::err(StatusCode::FORBIDDEN, "该用户已关闭邮箱登录");
            }
            code_fail_clear(&state, &email, "login");
            let uid = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'login'", vec![email.clone().into()]);
            let _ = state.db.run("UPDATE users SET last_login = datetime('now') WHERE id = ?", vec![uid.into()]);
            insert_login_log(&state, Some(uid), user.get("username").and_then(|v| v.as_str()).unwrap_or(""), "success", &ip, login_app_name(&body));
            crate::db::save_db();
            {
                let state2 = Arc::clone(&state);
                let user2 = user.clone();
                let ip2 = ip.clone();
                let app = login_app_name(&body).to_string();
                tokio::spawn(async move {
                    send_login_notification(&state2, &user2, &ip2, "邮箱验证码", &app).await;
                });
            }
            login_success_response(&state, &user, "邮箱验证码", &login_app_name(&body))
        }
    }
}

// ─────────────────────────── POST /api/v2/auth/code-register ───────────────────────────

async fn code_register(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    let email = body.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let code = body.get("code").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let username = body.get("username").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let password = body.get("password").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if email.is_empty() || code.is_empty() || username.is_empty() || password.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请填写完整信息");
    }
    let agree = truthy(body.get("agree"))
        || truthy(body.get("termsAccepted"))
        || body.get("termsAccepted") == Some(&Value::Bool(true));
    if !agree {
        return respond::err(StatusCode::BAD_REQUEST, format!("请先阅读并同意{}", LEGAL_DOCS));
    }
    let ascii_re = regex::Regex::new(r"^[a-zA-Z0-9_]{3,20}$").unwrap();
    if !ascii_re.is_match(&username) {
        return respond::err(StatusCode::BAD_REQUEST, "用户名需3-20个字符");
    }
    if is_all_digits_username(&username) {
        return respond::err(StatusCode::BAD_REQUEST, USERNAME_ALL_DIGITS_MSG);
    }
    if password.len() < 6 {
        return respond::err(StatusCode::BAD_REQUEST, "密码至少6个字符");
    }
    match fetch_valid_code(&state, &email, "register", &code) {
        CodeCheck::Locked => respond::json_status(StatusCode::TOO_MANY_REQUESTS, json!({ "success": false, "message": CODE_LOCKED_MSG })),
        CodeCheck::NotFound => respond::err(StatusCode::UNAUTHORIZED, "验证码无效或已过期"),
        CodeCheck::Row(_) => {
            // 跨境单独同意：显式 false 直接拒；不传记 NULL
            let cb_raw = body.get("crossBorderConsent");
            if cb_raw == Some(&Value::Bool(false))
                || cb_raw == Some(&Value::String("false".into()))
                || cb_raw == Some(&json!(0))
            {
                return respond::err(StatusCode::BAD_REQUEST, "需单独同意个人信息出境后才能注册");
            }
            let cross_border_at = if truthy(cb_raw) { Value::String(now_iso()) } else { Value::Null };
            let legal_version = body
                .get("legalVersion")
                .and_then(|v| v.as_i64())
                .filter(|&n| n > 0)
                .unwrap_or(LEGAL_VERSION);
            let insert = state.db.run(
                "INSERT INTO users (username, password, email, terms_accepted_at, legal_version, cross_border_consent_at) VALUES (?, ?, ?, ?, ?, ?)",
                vec![
                    username.clone().into(),
                    hash_password(&password).into(),
                    email.clone().into(),
                    now_iso().into(),
                    legal_version.into(),
                    cross_border_at.into(),
                ],
            );
            if let Err(e) = insert {
                let msg = e.to_string();
                if msg.contains("UNIQUE") {
                    return respond::err(StatusCode::BAD_REQUEST, "用户名已存在");
                }
                return respond::err(StatusCode::INTERNAL_SERVER_ERROR, "注册失败");
            }
            code_fail_clear(&state, &email, "register");
            let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'register'", vec![email.into()]);
            crate::db::save_db();
            let user = state
                .db
                .query_one("SELECT * FROM users WHERE username = ?", vec![username.clone().into()])
                .ok()
                .flatten()
                .unwrap_or_else(|| json!({ "id": state.db.last_insert_rowid(), "username": username, "role": "user" }));
            let token = auth::sign_token(&state, user.get("id").and_then(|v| v.as_i64()).unwrap_or(0), &username, user.get("role").and_then(|v| v.as_str()).unwrap_or("user"));
            let entitlement = crate::catalog::entitlement_of(&state, &user);
            respond::json_ok(json!({
                "success": true,
                "message": "注册成功",
                "data": {
                    "token": token,
                    "username": username,
                    "role": user.get("role").cloned().unwrap_or(json!("user")),
                    "signature": "",
                    "expiresIn": 86400,
                    "entitlement": entitlement,
                }
            }))
        }
    }
}

// ─────────────────────────── POST /api/v2/user/bind-email ───────────────────────────

async fn bind_email(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let email = body.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let code = body.get("code").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if email.is_empty() || code.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请输入邮箱和验证码");
    }
    match fetch_valid_code(&state, &email, "bind", &code) {
        CodeCheck::Locked => respond::json_status(StatusCode::TOO_MANY_REQUESTS, json!({ "success": false, "message": CODE_LOCKED_MSG })),
        CodeCheck::NotFound => respond::err(StatusCode::UNAUTHORIZED, "验证码无效或已过期"),
        CodeCheck::Row(_) => {
            let exists = state
                .db
                .query_one("SELECT id FROM users WHERE email = ? AND id != ?", vec![email.clone().into(), auth.id().into()])
                .ok()
                .flatten()
                .is_some();
            if exists {
                return respond::err(StatusCode::BAD_REQUEST, "该邮箱已被其他账号绑定");
            }
            let _ = state.db.run("UPDATE users SET email = ? WHERE id = ?", vec![email.clone().into(), auth.id().into()]);
            code_fail_clear(&state, &email, "bind");
            let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'bind'", vec![email.clone().into()]);
            crate::db::save_db();
            let state2 = Arc::clone(&state);
            let uid = auth.id();
            let uname = auth.username();
            let email2 = email.clone();
            tokio::spawn(async move {
                let user = json!({ "id": uid, "username": uname, "email": email2.clone() });
                let _ = mail::send_account_mail(&state2, "email_bound", Some(&user), &AccountMailInfo { new_email: email2, ..Default::default() }).await;
            });
            respond::json_ok(json!({ "success": true, "message": "邮箱绑定成功" }))
        }
    }
}

async fn send_bind_code(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    if !state.limiters.code.hit(&ip) {
        return rate_limited(60);
    }
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let email = body.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if !is_valid_email_address(&email) {
        return respond::err(StatusCode::BAD_REQUEST, "请输入有效的邮箱地址");
    }
    if code_recently_sent(&state, &email, Some("bind")) {
        return respond::err(StatusCode::TOO_MANY_REQUESTS, "请60秒后再试");
    }
    if code_hourly_cap_reached(&state, &email) {
        return respond::err(StatusCode::TOO_MANY_REQUESTS, "该邮箱验证码发送过于频繁，请1小时后再试");
    }
    let exists = state
        .db
        .query_one("SELECT id FROM users WHERE email = ? AND id != ?", vec![email.clone().into(), auth.id().into()])
        .ok()
        .flatten()
        .is_some();
    if exists {
        return respond::err(StatusCode::BAD_REQUEST, "该邮箱已被其他账号绑定");
    }
    let code = generate_code();
    let expires_at = new_code_expires_at();
    let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'bind'", vec![email.clone().into()]);
    let _ = state.db.run(
        "INSERT INTO verification_codes (email, code, type, expires_at) VALUES (?, ?, 'bind', ?)",
        vec![email.clone().into(), code.clone().into(), expires_at.into()],
    );
    crate::db::save_db();
    if !state.mail.enabled() {
        let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'bind'", vec![email.clone().into()]);
        crate::db::save_db();
        return respond::json_status(StatusCode::from_u16(503).unwrap(), json!({ "success": false, "message": "本站邮件服务未启用，无法发送验证码" }));
    }
    match mail::send_code_email(&state, &email, &code, 10).await {
        Ok(_) => respond::json_ok(json!({ "success": true, "message": "验证码已发送" })),
        Err(e) => {
            let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'bind'", vec![email.clone().into()]);
            crate::db::save_db();
            eprintln!("[send-bind-code] 发送失败: {}", e.message());
            respond::json_status(StatusCode::BAD_GATEWAY, json!({ "success": false, "message": "验证码发送失败，请稍后重试或联系管理员" }))
        }
    }
}

// ─────────────────────────── POST /api/v2/verify ───────────────────────────

async fn verify(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    let token = body.get("token").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if token.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请提供token");
    }
    let claims = match auth::verify_jwt(&state, &token) {
        Some(c) => c,
        None => return respond::err(StatusCode::UNAUTHORIZED, "Token无效"),
    };
    let user = state
        .db
        .query_one("SELECT id, username, email, role, signature FROM users WHERE id = ?", vec![claims.user_id.into()])
        .ok()
        .flatten();
    respond::json_ok(json!({
        "success": true,
        "data": {
            "userId": claims.user_id,
            "username": claims.username,
            "role": claims.role,
            "signature": user.and_then(|u| u.get("signature").cloned()).unwrap_or(json!("")),
        }
    }))
}

// ─────────────────────────── 2FA 内部 ───────────────────────────

pub enum TwoFactorChallenge {
    Ok { ticket: String, masked_email: String },
    Err { status: u16, message: String },
}

/// 2FA 验证码发送（频控与 send-code 对齐）
pub async fn send_two_factor_code(state: &AppState, email: &str) -> Result<String, (u16, String)> {
    if code_recently_sent(state, email, None) {
        return Err((429, "请60秒后再试".to_string()));
    }
    if code_hourly_cap_reached(state, email) {
        return Err((429, "该邮箱验证码发送过于频繁，请1小时后再试".to_string()));
    }
    let code = generate_code();
    let expires_at = new_code_expires_at();
    let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'two_factor'", vec![email.into()]);
    let _ = state.db.run(
        "INSERT INTO verification_codes (email, code, type, expires_at) VALUES (?, ?, 'two_factor', ?)",
        vec![email.into(), code.clone().into(), expires_at.into()],
    );
    crate::db::save_db();
    if !state.mail.enabled() {
        let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'two_factor'", vec![email.into()]);
        crate::db::save_db();
        return Err((503, "本站邮件服务未启用，无法发送验证码".to_string()));
    }
    match mail::send_code_email(state, email, &code, 10).await {
        Ok(_) => Ok(mask_email(email)),
        Err(e) => {
            let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'two_factor'", vec![email.into()]);
            crate::db::save_db();
            eprintln!("[2FA] 发送失败: {}", e.message());
            Err((502, "验证码发送失败，请稍后重试".to_string()))
        }
    }
}

pub async fn issue_two_factor_challenge(
    state: &Arc<AppState>,
    user: &Value,
    app_raw: Option<&str>,
    via: &str,
    extra_key_id: Option<i64>,
) -> TwoFactorChallenge {
    let email = user.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if email.is_empty() {
        return TwoFactorChallenge::Err {
            status: 500,
            message: "账号安全设置异常（未绑定邮箱却开启了双重验证），请联系管理员".to_string(),
        };
    }
    match send_two_factor_code(state, &email).await {
        Ok(masked_email) => {
            let uid = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let username = user.get("username").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let _ = state.db.run(
                "INSERT INTO login_logs (user_id, username, status, ip_address, login_app) VALUES (?, ?, '2fa_pending', ?, ?)",
                vec![uid.into(), username.clone().into(), "".into(), auth::login_app_name_from_raw(app_raw).into()],
            );
            crate::db::save_db();
            let ticket = auth::sign_2fa_ticket(state, uid, &username, app_raw.unwrap_or(""), via, extra_key_id);
            TwoFactorChallenge::Ok { ticket, masked_email }
        }
        Err((status, message)) => TwoFactorChallenge::Err { status, message },
    }
}

/// 2FA 二次校验的账号复核；Err((status, code, message, until, permanent, appeal))
fn two_factor_actor_of(state: &AppState, claims: &auth::Claims) -> Result<Value, Response> {
    let user = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![claims.user_id.into()])
        .ok()
        .flatten();
    let Some(user) = user else {
        return Err(respond::json_status(
            StatusCode::UNAUTHORIZED,
            json!({ "success": false, "code": "ACCOUNT_GONE", "message": "账号不存在或已被删除" }),
        ));
    };
    if let Some(ban) = auth::active_ban_of(&user) {
        let ap = auth::appeal_of(&state.db, claims.user_id);
        return Err(respond::json_status(
            StatusCode::FORBIDDEN,
            json!({
                "success": false,
                "code": "BANNED",
                "message": auth::ban_message_of(&ban, ap.as_ref()),
                "until": ban.until,
                "permanent": ban.permanent,
                "appeal": ap,
            }),
        ));
    }
    if let Some(s) = user.get("status").and_then(|v| v.as_str()) {
        if !s.is_empty() && s != "active" {
            return Err(respond::json_status(
                StatusCode::FORBIDDEN,
                json!({ "success": false, "message": "账号已被停用" }),
            ));
        }
    }
    if user.get("two_factor_enabled").and_then(|v| v.as_i64()) != Some(1) {
        return Err(respond::json_status(
            StatusCode::UNAUTHORIZED,
            json!({ "success": false, "code": "2FA_CHANGED", "message": "安全设置已变化，请重新登录" }),
        ));
    }
    Ok(user)
}

// ─────────────────────────── POST /api/v2/auth/2fa/resend ───────────────────────────

async fn two_fa_resend(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    let ticket = body.get("ticket").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let claims = match auth::verify_2fa_ticket(&state, &ticket) {
        Some(c) => c,
        None => {
            return respond::json_status(
                StatusCode::UNAUTHORIZED,
                json!({ "success": false, "code": "2FA_TICKET_INVALID", "message": "登录验证已过期，请重新登录" }),
            )
        }
    };
    let user = match two_factor_actor_of(&state, &claims) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let email = user.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    match send_two_factor_code(&state, &email).await {
        Ok(masked_email) => respond::json_ok(json!({
            "success": true,
            "message": "验证码已发送，若未收到请检查垃圾邮件",
            "data": { "maskedEmail": masked_email },
        })),
        Err((status, message)) => respond::err(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), message),
    }
}

// ─────────────────────────── POST /api/v2/auth/2fa/verify ───────────────────────────

async fn two_fa_verify(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    let ticket = body.get("ticket").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let claims = match auth::verify_2fa_ticket(&state, &ticket) {
        Some(c) => c,
        None => {
            return respond::json_status(
                StatusCode::UNAUTHORIZED,
                json!({ "success": false, "code": "2FA_TICKET_INVALID", "message": "登录验证已过期，请重新登录" }),
            )
        }
    };
    let user = match two_factor_actor_of(&state, &claims) {
        Ok(u) => u,
        Err(r) => return r,
    };
    let uid = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let email = user.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let code = body.get("code").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    match fetch_valid_code(&state, &email, "two_factor", &code) {
        CodeCheck::Locked => respond::json_status(StatusCode::TOO_MANY_REQUESTS, json!({ "success": false, "message": CODE_LOCKED_MSG })),
        CodeCheck::NotFound => respond::err(StatusCode::UNAUTHORIZED, "验证码错误"),
        CodeCheck::Row(_) => {
            code_fail_clear(&state, &email, "two_factor");
            let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'two_factor'", vec![email.into()]);
            let _ = state.db.run("UPDATE users SET last_login = datetime('now') WHERE id = ?", vec![uid.into()]);

            // 卡密登录的 2FA：到这里才真正消费卡密
            let mut grant_days: i64 = 0;
            if let Some(key_id) = claims.keyId {
                let key_row = state
                    .db
                    .query_one("SELECT * FROM license_keys WHERE id = ?", vec![key_id.into()])
                    .ok()
                    .flatten();
                let usable = key_row
                    .as_ref()
                    .map(|k| {
                        k.get("status").and_then(|v| v.as_str()) == Some("active")
                            && k.get("expires_at")
                                .and_then(|v| v.as_str())
                                .map(|e| e.is_empty() || to_date(e).map(|d| d >= chrono::Utc::now()).unwrap_or(false))
                                .unwrap_or(true)
                    })
                    .unwrap_or(false);
                if !usable {
                    return respond::json_status(
                        StatusCode::UNAUTHORIZED,
                        json!({ "success": false, "code": "KEY_INVALID", "message": "密钥无效或已失效，请重新登录" }),
                    );
                }
                let key_row = key_row.unwrap();
                grant_days = key_row.get("days").and_then(|v| v.as_i64()).unwrap_or(0);
                let _ = state.db.run(
                    "UPDATE license_keys SET status = 'used', user_id = ? WHERE id = ?",
                    vec![uid.into(), key_id.into()],
                );
                if grant_days > 0 {
                    crate::subscription::activate(
                        &state,
                        uid,
                        &crate::subscription::ActivateOpts {
                            days: grant_days,
                            plan_code: Some("key".into()),
                            source: Some("key".into()),
                            source_id: Some(key_id),
                            event_kind: Some("key_activate".into()),
                            note: Some(format!("卡密 {} 激活 {} 天（2FA 通过后消费）", key_row.get("key_code").and_then(|v| v.as_str()).unwrap_or(""), grant_days)),
                            ..Default::default()
                        },
                    );
                }
                apply_key_entitlement(&state, uid, &key_row, grant_days);
            }

            insert_login_log(&state, Some(uid), user.get("username").and_then(|v| v.as_str()).unwrap_or(""), "success", &ip, auth::login_app_name_from_raw(claims.app.as_deref()));
            crate::db::save_db();
            {
                let state2 = Arc::clone(&state);
                let user2 = user.clone();
                let ip2 = ip.clone();
                let via = claims.via.clone().unwrap_or_else(|| "密码".to_string());
                let app = auth::login_app_name_from_raw(claims.app.as_deref()).to_string();
                tokio::spawn(async move {
                    send_login_notification(&state2, &user2, &ip2, &via, &app).await;
                });
            }
            let fresh = state
                .db
                .query_one("SELECT * FROM users WHERE id = ?", vec![uid.into()])
                .ok()
                .flatten()
                .unwrap_or_else(|| user.clone());
            let token = auth::sign_token(&state, uid, fresh.get("username").and_then(|v| v.as_str()).unwrap_or(""), fresh.get("role").and_then(|v| v.as_str()).unwrap_or("user"));
            let grant_msg = if grant_days > 0 { format!("，已自动开通 {} 天会员", grant_days) } else { String::new() };
            let entitlement = crate::catalog::entitlement_of(&state, &fresh);
            respond::json_ok(json!({
                "success": true,
                "message": format!("登录成功{}", grant_msg),
                "data": {
                    "token": token,
                    "username": fresh.get("username").cloned().unwrap_or(Value::Null),
                    "role": fresh.get("role").cloned().unwrap_or(Value::Null),
                    "signature": fresh.get("signature").cloned().unwrap_or(json!("")),
                    "expiresIn": 86400,
                    "grantedDays": grant_days,
                    "entitlement": entitlement,
                }
            }))
        }
    }
}

// ─────────────────────────── POST /api/v2/auth/2fa/send-code ───────────────────────────

async fn two_fa_send_code(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    if !state.limiters.code.hit(&ip) {
        return rate_limited(60);
    }
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let user = state
        .db
        .query_one("SELECT email FROM users WHERE id = ?", vec![auth.id().into()])
        .ok()
        .flatten();
    let email = user
        .and_then(|u| u.get("email").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_default();
    if email.trim().is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请先绑定邮箱再管理双重验证");
    }
    match send_two_factor_code(&state, email.trim()).await {
        Ok(masked_email) => respond::json_ok(json!({
            "success": true,
            "message": "验证码已发送，若未收到请检查垃圾邮件",
            "data": { "maskedEmail": masked_email },
        })),
        Err((status, message)) => respond::err(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), message),
    }
}

// ─────────────────────────── POST /api/v2/user/2fa ───────────────────────────

async fn user_two_fa(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let enabled = truthy(body.get("enabled")) || body.get("enabled") == Some(&json!(1)) || body.get("enabled") == Some(&Value::Bool(true));
    let user = state
        .db
        .query_one("SELECT email FROM users WHERE id = ?", vec![auth.id().into()])
        .ok()
        .flatten();
    let email = user
        .and_then(|u| u.get("email").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_default();
    if email.trim().is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请先绑定邮箱再管理双重验证");
    }
    let code = body.get("code").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    match fetch_valid_code(&state, email.trim(), "two_factor", &code) {
        CodeCheck::Locked => respond::json_status(StatusCode::TOO_MANY_REQUESTS, json!({ "success": false, "message": CODE_LOCKED_MSG })),
        CodeCheck::NotFound => respond::err(StatusCode::UNAUTHORIZED, "验证码错误"),
        CodeCheck::Row(_) => {
            code_fail_clear(&state, email.trim(), "two_factor");
            let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'two_factor'", vec![email.trim().to_string().into()]);
            let _ = state.db.run("UPDATE users SET two_factor_enabled = ? WHERE id = ?", vec![if enabled { 1i64 } else { 0i64 }.into(), auth.id().into()]);
            crate::db::save_db();
            eprintln!("[2FA] 用户 #{} {} 双重验证已{}", auth.id(), auth.username(), if enabled { "开启" } else { "关闭" });
            let state2 = Arc::clone(&state);
            let uid = auth.id();
            let uname = auth.username();
            let email2 = email.trim().to_string();
            let enabled2 = enabled;
            tokio::spawn(async move {
                let user = json!({ "id": uid, "username": uname, "email": email2 });
                let _ = mail::send_account_mail(
                    &state2,
                    "twofa",
                    Some(&user),
                    &AccountMailInfo { enabled: enabled2, ..Default::default() },
                )
                .await;
            });
            respond::json_ok(json!({
                "success": true,
                "message": if enabled { "双重验证已开启" } else { "双重验证已关闭" },
                "data": { "twoFactorEnabled": enabled },
            }))
        }
    }
}
