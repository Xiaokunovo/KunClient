//! 用户管理/个人中心相关路由。

use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::Router;
use serde_json::{json, Value};

use crate::auth::{self, RequireAdmin, RequireAuth, RequireStaff};
use crate::db::Param;
use crate::mail::{self, AccountMailInfo};
use crate::respond;
use crate::routes::*;
use crate::state::AppState;
use crate::util::*;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        // 管理端
        .route("/api/v2/users", get(list_users).post(create_user))
        // v1 兼容别名（控制台旧路径）
        .route("/api/users", get(list_users).post(create_user))
        .route("/api/v2/users/{id}", put(update_user).delete(delete_user))
        .route("/api/v2/users/{id}/change-id", put(change_user_id))
        .route("/api/v2/users/{id}/reset-password", post(admin_reset_password))
        .route("/api/v2/users/{id}/kick", post(kick_user))
        // 个人中心
        .route("/api/v2/profile", get(profile))
        .route("/api/v2/user/avatar", put(put_avatar))
        .route("/api/v2/user/settings", put(put_settings))
        .route("/api/v2/change-password", post(change_password))
        .route("/api/v2/user/change-username", put(change_username))
        .route("/api/v2/user/signature", put(put_signature))
        .route("/api/v2/user/full-profile", get(full_profile))
        .route("/api/v2/user/send-change-email-code", post(send_change_email_code))
        .route("/api/v2/user/change-email", post(change_email))
        // 账号自助注销（仅官网控制台提供；客户端不提供入口，也没有对应 UI）
        .route("/api/v2/user/account/delete-preview", get(delete_account_preview))
        .route("/api/v2/user/account/delete-code", post(delete_account_send_code))
        .route("/api/v2/user/account/delete", post(delete_account))
        // 登录日志 / 公告 / 使用日志
        .route("/api/v2/auth/login-logs", get(my_login_logs))
        .route("/api/v2/announcement", get(announcement))
        .route("/api/v2/usage/log", post(usage_log))
        .route("/api/v2/usage/logs", get(my_usage_logs))
        // 统计 / 日志（管理员）
        .route("/api/v2/stats", get(stats))
        .route("/api/v2/logs", get(logs))
}

// ═══════════════════════════ 管理端 ═══════════════════════════

async fn list_users(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireStaff::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let actor_role = auth.auth().role();

    let rows = state
        .db
        .query_all(
            "SELECT id, username, email, role, status, created_at, last_login, vip_expire_at, vip_level, agent_id, session_epoch, banned_until, ban_reason, ban_level, mid_strike FROM users",
            vec![],
        )
        .unwrap_or_default();

    // 模块名表 + 逐用户模块归并
    let mods = crate::catalog::get_modules(&state);
    let mut mod_names = std::collections::HashMap::new();
    if let Some(arr) = mods.get("modules").and_then(|m| m.as_array()) {
        for m in arr {
            if let (Some(id), Some(name)) = (m.get("id").and_then(|v| v.as_str()), m.get("name").and_then(|v| v.as_str())) {
                mod_names.insert(id.to_string(), name.to_string());
            }
        }
    }
    let mut mod_by_user: std::collections::HashMap<i64, Vec<String>> = std::collections::HashMap::new();
    for r in state.db.query_all("SELECT user_id, module_id, expire_at FROM user_modules", vec![]).unwrap_or_default() {
        if let Some(exp) = r.get("expire_at").and_then(|v| v.as_str()) {
            if !exp.is_empty() && !crate::util::is_time_active(exp) {
                continue;
            }
        }
        if let (Some(uid), Some(mid)) = (r.get("user_id").and_then(|v| v.as_i64()), r.get("module_id").and_then(|v| v.as_str())) {
            mod_by_user.entry(uid).or_default().push(mid.to_string());
        }
    }

    let is_developer = actor_role == "developer";
    // 订阅读数概要（仅 developer 下发）：一次查全表再内存归并
    let mut sub_by_user: std::collections::HashMap<i64, Value> = std::collections::HashMap::new();
    if is_developer {
        for r in state.db.query_all(
            "SELECT user_id, plan_code, status, period_end FROM subscriptions WHERE status IN ('active','trialing') ORDER BY datetime(period_end) DESC, id DESC",
            vec![],
        ).unwrap_or_default() {
            if let Some(uid) = r.get("user_id").and_then(|v| v.as_i64()) {
                sub_by_user.entry(uid).or_insert(r);
            }
        }
    }

    // 在线状态剪枝（1 小时没动静的顺手删）
    let now_instant = std::time::Instant::now();
    state.last_seen.lock().unwrap().retain(|_, ts| now_instant.duration_since(*ts) < std::time::Duration::from_secs(3600));

    let users: Vec<Value> = rows
        .into_iter()
        .map(|mut u| {
            let uid = u.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let vip_expire = u.get("vip_expire_at").and_then(|v| v.as_str()).map(str::to_string);
            let days_left = crate::util::days_left_of(vip_expire.as_deref());
            let eff_level = crate::util::effective_vip_level(
                u.get("vip_level").and_then(|v| v.as_str()),
                vip_expire.as_deref(),
            );
            u["vipDaysLeft"] = json!(days_left);
            u["vipLevel"] = json!(eff_level);
            u["vipLevelLabel"] = json!(crate::util::vip_level_label(eff_level));
            u["isVip"] = json!(eff_level != "normal");
            u["vipPermanent"] = json!(crate::util::is_vip_forever(vip_expire.as_deref()));
            let mids = mod_by_user.get(&uid).cloned().unwrap_or_default();
            u["modules"] = json!(mids);
            u["modulesLabel"] = json!(mids.iter().map(|id| mod_names.get(id).cloned().unwrap_or_else(|| id.clone())).collect::<Vec<_>>().join("、"));
            let role = u.get("role").and_then(|v| v.as_str()).unwrap_or("user").to_string();
            u["canManage"] = json!(crate::util::can_manage(&actor_role, &role));
            let seen = state.last_seen.lock().unwrap().get(&uid).map(|t| *t);
            let online = seen.map(|t| t.elapsed().as_millis() < (90 * 1000) as u128).unwrap_or(false);
            u["online"] = json!(online);
            u["lastSeenAt"] = seen
                .and_then(|t| chrono::Utc::now().checked_sub_signed(chrono::Duration::from_std(t.elapsed()).ok()?))
                .map(|d| json!(d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
                .unwrap_or(Value::Null);
            // 踢下线时刻（session_epoch unix 秒）
            let epoch = u.get("session_epoch").and_then(|v| v.as_i64()).unwrap_or(0);
            u["kickedAt"] = if epoch > 0 {
                json!(chrono::DateTime::from_timestamp(epoch, 0).map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)))
            } else {
                Value::Null
            };
            // 封禁态
            let ban = auth::active_ban_of(&u);
            u["banActive"] = json!(ban.is_some());
            u["banKind"] = ban.as_ref().map(|b| json!(b.level)).unwrap_or(json!(""));
            u["banUntil"] = ban.as_ref().and_then(|b| b.until.clone()).map(|v| json!(v)).unwrap_or(Value::Null);
            u["banPermanent"] = ban.as_ref().map(|b| json!(b.permanent)).unwrap_or(json!(false));
            u["banReason"] = ban.as_ref().map(|b| json!(b.reason)).unwrap_or(json!(""));
            // 订阅摘要（仅 developer）
            if is_developer {
                match sub_by_user.get(&uid) {
                    Some(s) => {
                        let raw = s.get("period_end").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        let d = crate::util::to_date(&raw);
                        let days_left = d.map(|d| ((d - chrono::Utc::now()).num_milliseconds() as f64 / crate::util::DAY_MS as f64).ceil().max(0.0) as i64).unwrap_or(0);
                        let permanent = d.map(|d| d >= chrono::DateTime::parse_from_rfc3339("9999-12-30T00:00:00.000Z").unwrap().with_timezone(&chrono::Utc)).unwrap_or(false);
                        u["subscription"] = json!({
                            "planCode": s.get("plan_code"),
                            "periodEnd": d.map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
                            "daysLeft": days_left,
                            "permanent": permanent,
                        });
                    }
                    None => u["subscription"] = Value::Null,
                }
            }
            u
        })
        .collect();

    respond::json_ok(json!({
        "success": true,
        "data": users,
        "actorRole": actor_role,
        "actorRank": crate::util::role_rank(&actor_role),
    }))
}

async fn create_user(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let username = body.get("username").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let password = body.get("password").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let role = body.get("role").and_then(|v| v.as_str()).unwrap_or("user").to_string();
    if username.is_empty() || password.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "用户名和密码不能为空");
    }
    // 与 /api/register 共用同一套用户名校验
    if let Some(msg) = username_error(&username) {
        return respond::err(StatusCode::BAD_REQUEST, msg);
    }
    if password.len() < 6 {
        return respond::err(StatusCode::BAD_REQUEST, "密码至少6个字符");
    }
    let new_role = normalize_role(&role).to_string();
    // 只能创建「等级严格低于自己」的账号
    if !can_assign_role(&auth.auth().role(), &new_role) {
        let label = match new_role.as_str() {
            "admin" => "管理员",
            "developer" => "开发者",
            _ => "普通用户",
        };
        return respond::err(StatusCode::FORBIDDEN, format!("权限不足：不能创建「{}」及更高等级的账号", label));
    }
    match state.db.run(
        "INSERT INTO users (username, password, role) VALUES (?, ?, ?)",
        vec![username.into(), hash_password(&password).into(), new_role.into()],
    ) {
        Ok(_) => {
            crate::db::save_db();
            respond::json_ok(json!({ "success": true, "message": "用户添加成功" }))
        }
        Err(e) => {
            if e.to_string().contains("UNIQUE") {
                return respond::err(StatusCode::BAD_REQUEST, "用户名已存在");
            }
            respond::err(StatusCode::INTERNAL_SERVER_ERROR, "添加用户失败")
        }
    }
}

async fn update_user(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let id = extract_id(req.uri().path(), "/api/v2/users/", None);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let actor_role = auth.auth().role();
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的用户 ID") };
    let target = match crate::auth::guard_target(&state, &actor_role, id) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let target_id = target.get("id").and_then(|v| v.as_i64()).unwrap_or(id);
    let target_role = target.get("role").and_then(|v| v.as_str()).unwrap_or("user").to_string();

    // 改角色：不能改自己（开发者除外）、不能给 >= 自己的角色
    if let Some(new_role_raw) = body.get("role").and_then(|v| v.as_str()) {
        if !new_role_raw.is_empty() && normalize_role(new_role_raw) != normalize_role(&target_role) {
            if target_id == auth.auth().id() && actor_role != "developer" {
                return respond::err(StatusCode::FORBIDDEN, "不能修改自己的角色");
            }
            if !can_assign_role(&actor_role, new_role_raw) {
                let label = match normalize_role(new_role_raw) {
                    "admin" => "管理员",
                    "developer" => "开发者",
                    _ => "普通用户",
                };
                return respond::err(StatusCode::FORBIDDEN, format!("权限不足：不能将账号设置为「{}」", label));
            }
        }
    }

    let mut sets: Vec<String> = Vec::new();
    let mut vals: Vec<Param> = Vec::new();
    if let Some(new_name) = body.get("username").and_then(|v| v.as_str()) {
        if !new_name.is_empty() {
            if let Some(msg) = username_error(new_name) {
                return respond::err(StatusCode::BAD_REQUEST, msg);
            }
            let exists = state
                .db
                .query_one("SELECT id FROM users WHERE username = ? AND id != ?", vec![new_name.into(), target_id.into()])
                .ok()
                .flatten()
                .is_some();
            if exists {
                return respond::err(StatusCode::BAD_REQUEST, "用户名已存在，请换一个");
            }
            sets.push("username = ?".into());
            vals.push(new_name.into());
        }
    }
    if let Some(role) = body.get("role").and_then(|v| v.as_str()) {
        if !role.is_empty() {
            sets.push("role = ?".into());
            vals.push(normalize_role(role).to_string().into());
        }
    }
    if let Some(status) = body.get("status").and_then(|v| v.as_str()) {
        if !["active", "banned"].contains(&status) {
            return respond::err(StatusCode::BAD_REQUEST, "状态参数不正确");
        }
        sets.push("status = ?".into());
        vals.push(status.into());
    }
    if let Some(email) = body.get("email").and_then(|v| v.as_str()) {
        if !email.is_empty() && !is_valid_email_address(email) {
            return respond::err(StatusCode::BAD_REQUEST, "邮箱格式不正确");
        }
        if !email.is_empty() {
            let mail_taken = state
                .db
                .query_one("SELECT id FROM users WHERE email = ? AND id != ?", vec![email.into(), target_id.into()])
                .ok()
                .flatten()
                .is_some();
            if mail_taken {
                return respond::err(StatusCode::BAD_REQUEST, "该邮箱已被其他账号绑定");
            }
        }
        sets.push("email = ?".into());
        vals.push(email.into());
    }
    if let Some(password) = body.get("password").and_then(|v| v.as_str()) {
        if password.len() < 6 {
            return respond::err(StatusCode::BAD_REQUEST, "密码至少 6 个字符");
        }
        sets.push("password = ?".into());
        vals.push(hash_password(password).into());
        // 改密码同时递增 session_epoch：把该账号所有旧会话踢下线（与 admin_reset_password 一致）。
        sets.push("session_epoch = COALESCE(session_epoch, 0) + 1".into());
    }
    if sets.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "没有需要更新的内容");
    }
    vals.push(target_id.into());
    let sql = format!("UPDATE users SET {} WHERE id = ?", sets.join(", "));
    match state.db.run(&sql, vals) {
        Ok(_) => {
            crate::db::save_db();
            respond::json_ok(json!({ "success": true, "message": "用户更新成功" }))
        }
        Err(e) => {
            if e.to_string().contains("UNIQUE") {
                return respond::err(StatusCode::BAD_REQUEST, "用户名或邮箱已被占用");
            }
            respond::err(StatusCode::INTERNAL_SERVER_ERROR, format!("更新失败: {}", e))
        }
    }
}

async fn change_user_id(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let id = extract_id(req.uri().path(), "/api/v2/users/", Some("/change-id"));
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(old_id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的用户 ID") };
    let Some(new_id) = body.get("newId").and_then(|v| v.as_i64()) else {
        return respond::err(StatusCode::BAD_REQUEST, "请输入有效的用户 ID（正整数）");
    };
    if new_id <= 0 {
        return respond::err(StatusCode::BAD_REQUEST, "请输入有效的用户 ID（正整数）");
    }
    if old_id == new_id {
        return respond::json_ok(json!({ "success": true, "message": "用户 ID 未变化" }));
    }
    let actor_role = auth.auth().role();
    let target = match crate::auth::guard_target(&state, &actor_role, old_id) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let target_username = target.get("username").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let taken = state
        .db
        .query_one("SELECT id, username FROM users WHERE id = ?", vec![new_id.into()])
        .ok()
        .flatten();
    if let Some(taken) = taken {
        return respond::err(
            StatusCode::BAD_REQUEST,
            format!("ID {} 已被用户 {} 占用", new_id, taken.get("username").and_then(|v| v.as_str()).unwrap_or("")),
        );
    }
    let result = state.db.with_tx(|conn| {
        let tid = old_id;
        let upd = |sql: &str| -> rusqlite::Result<usize> { conn.execute(sql, rusqlite::params![new_id, tid]) };
        upd("UPDATE license_keys SET user_id = ? WHERE user_id = ?")?;
        upd("UPDATE login_logs SET user_id = ? WHERE user_id = ?")?;
        upd("UPDATE usage_logs SET user_id = ? WHERE user_id = ?")?;
        upd("UPDATE feedback SET user_id = ? WHERE user_id = ?")?;
        upd("UPDATE feature_usage SET user_id = ? WHERE user_id = ?")?;
        upd("UPDATE user_modules SET user_id = ? WHERE user_id = ?")?;
        upd("UPDATE env_reports SET user_id = ? WHERE user_id = ?")?;
        upd("UPDATE env_bans SET user_id = ? WHERE user_id = ?")?;
        upd("UPDATE client_logs SET user_id = ? WHERE user_id = ?")?;
        upd("UPDATE flash_records SET user_id = ? WHERE user_id = ?")?;
        upd("UPDATE appeals SET user_id = ? WHERE user_id = ?")?;
        upd("UPDATE env_challenges SET user_id = ? WHERE user_id = ?")?;
        upd("UPDATE users SET agent_id = ? WHERE agent_id = ?")?;
        upd("UPDATE user_modules SET granted_by = ? WHERE granted_by = ?")?;
        upd("UPDATE appeals SET handled_by = ? WHERE handled_by = ?")?;
        conn.execute("UPDATE users SET id = ? WHERE id = ?", rusqlite::params![new_id, tid])?;
        Ok(())
    });
    match result {
        Ok(_) => {
            crate::db::save_db();
            respond::json_ok(json!({
                "success": true,
                "message": format!("用户 {} 的 ID 已由 {} 改为 {}（该用户需重新登录）", target_username, old_id, new_id),
            }))
        }
        Err(e) => respond::err(StatusCode::INTERNAL_SERVER_ERROR, format!("修改用户 ID 失败: {}", e)),
    }
}

async fn delete_user(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = extract_id(req.uri().path(), "/api/v2/users/", None);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的用户 ID") };
    let actor_role = auth.auth().role();
    let target = match crate::auth::guard_target(&state, &actor_role, id) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let target_id = target.get("id").and_then(|v| v.as_i64()).unwrap_or(id);
    if target_id == auth.auth().id() {
        return respond::err(StatusCode::BAD_REQUEST, "不能删除自己");
    }
    // 级联清理：功能数据必须跟着账号走（审计流水保留）
    let full = state
        .db
        .query_one("SELECT id, email FROM users WHERE id = ?", vec![target_id.into()])
        .ok()
        .flatten();
    let email = full.as_ref().and_then(|u| u.get("email")).and_then(|v| v.as_str()).map(str::to_string);
    let result = state.db.with_tx(|conn| {
        let tid = target_id;
        conn.execute("DELETE FROM feature_usage WHERE user_id = ?", rusqlite::params![tid])?;
        conn.execute("DELETE FROM user_modules WHERE user_id = ?", rusqlite::params![tid])?;
        conn.execute("DELETE FROM env_challenges WHERE user_id = ?", rusqlite::params![tid])?;
        conn.execute("DELETE FROM env_reports WHERE user_id = ?", rusqlite::params![tid])?;
        conn.execute("DELETE FROM appeals WHERE user_id = ?", rusqlite::params![tid])?;
        if let Some(e) = &email {
            conn.execute("DELETE FROM verification_codes WHERE email = ?", rusqlite::params![e])?;
        }
        // 名下用户解除挂靠（而不是跟着删：那些是独立账号）
        conn.execute("UPDATE users SET agent_id = NULL WHERE agent_id = ?", rusqlite::params![tid])?;
        // 名下有效卡密停用
        conn.execute("UPDATE license_keys SET status = 'disabled' WHERE user_id = ? AND status = 'active'", rusqlite::params![tid])?;
        conn.execute("DELETE FROM users WHERE id = ?", rusqlite::params![tid])?;
        Ok(())
    });
    match result {
        Ok(_) => {
            crate::db::save_db();
            respond::json_ok(json!({ "success": true, "message": "用户删除成功（名下挂靠已解除，有效卡密已停用，审计流水保留）" }))
        }
        Err(e) => respond::err(StatusCode::INTERNAL_SERVER_ERROR, format!("删除用户失败: {}", e)),
    }
}

async fn admin_reset_password(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let id = extract_id(req.uri().path(), "/api/v2/users/", Some("/reset-password"));
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let actor_role = auth.auth().role();
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的用户 ID") };
    let target = match crate::auth::guard_target(&state, &actor_role, id) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let target_id = target.get("id").and_then(|v| v.as_i64()).unwrap_or(id);
    let new_password = body.get("newPassword").and_then(|v| v.as_str()).unwrap_or("");
    if new_password.len() < 6 {
        return respond::err(StatusCode::BAD_REQUEST, "密码至少6个字符");
    }
    // 递增 session_epoch，把目标账号的现有会话全部踢下线
    let row = state
        .db
        .query_one("SELECT session_epoch FROM users WHERE id = ?", vec![target_id.into()])
        .ok()
        .flatten();
    let epoch = std::cmp::max(
        auth::now_secs(),
        row.as_ref().and_then(|r| r.get("session_epoch")).and_then(|v| v.as_i64()).unwrap_or(0) + 1,
    );
    let _ = state.db.run(
        "UPDATE users SET password = ?, session_epoch = ? WHERE id = ?",
        vec![hash_password(new_password).into(), epoch.into(), target_id.into()],
    );
    crate::db::save_db();
    state.last_seen.lock().unwrap().remove(&target_id);
    let state2 = Arc::clone(&state);
    let target2 = target.clone();
    tokio::spawn(async move {
        let _ = mail::send_account_mail(&state2, "password_reset_admin", Some(&target2), &AccountMailInfo::default()).await;
    });
    respond::json_ok(json!({ "success": true, "message": "密码重置成功，该账号已强制重新登录" }))
}

async fn kick_user(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = extract_id(req.uri().path(), "/api/v2/users/", Some("/kick"));
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let actor_role = auth.auth().role();
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的用户 ID") };
    let target = match crate::auth::guard_target(&state, &actor_role, id) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let target_id = target.get("id").and_then(|v| v.as_i64()).unwrap_or(id);
    let user = state
        .db
        .query_one("SELECT id, username, session_epoch FROM users WHERE id = ?", vec![target_id.into()])
        .ok()
        .flatten();
    let Some(user) = user else {
        return respond::err(StatusCode::NOT_FOUND, "账号不存在");
    };
    let epoch = std::cmp::max(
        auth::now_secs(),
        user.get("session_epoch").and_then(|v| v.as_i64()).unwrap_or(0) + 1,
    );
    let _ = state.db.run("UPDATE users SET session_epoch = ? WHERE id = ?", vec![epoch.into(), target_id.into()]);
    crate::db::save_db();
    state.last_seen.lock().unwrap().remove(&target_id);
    respond::json_ok(json!({
        "success": true,
        "message": format!("{} 已被强制下线；其客户端将在下次请求（约 30 秒内）退出登录", user.get("username").and_then(|v| v.as_str()).unwrap_or("")),
        "data": { "userId": target_id, "kickedAt": chrono::DateTime::from_timestamp(epoch, 0).map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)) },
    }))
}

// ═══════════════════════════ 个人中心 ═══════════════════════════

async fn profile(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let user = state
        .db
        .query_one(
            "SELECT id, username, email, role, status, signature, avatar, email_login_enabled, login_notify_enabled, two_factor_enabled, created_at, last_login, vip_expire_at, vip_level FROM users WHERE id = ?",
            vec![auth.id().into()],
        )
        .ok()
        .flatten();
    let Some(mut user) = user else {
        return respond::err(StatusCode::NOT_FOUND, "用户不存在");
    };
    let vip_expire = user.get("vip_expire_at").and_then(|v| v.as_str()).map(str::to_string);
    user["vipDaysLeft"] = json!(crate::util::days_left_of(vip_expire.as_deref()));
    user["isVip"] = json!(crate::util::is_vip_active(vip_expire.as_deref()));
    user["vipPermanent"] = json!(crate::util::is_vip_forever(vip_expire.as_deref()));
    user["vipPriceNote"] = json!(crate::db::get_setting(&state.db, "vip_price_note", ""));
    let eff_level = crate::util::effective_vip_level(user.get("vip_level").and_then(|v| v.as_str()), vip_expire.as_deref());
    user["role"] = json!(crate::util::normalize_role(user.get("role").and_then(|v| v.as_str()).unwrap_or("user")));
    user["vipLevel"] = json!(eff_level);
    user["vipLevelLabel"] = json!(crate::util::vip_level_label(eff_level));
    // 驼峰别名（旧客户端只认 vipExpireAt）
    user["vipExpireAt"] = user.get("vip_expire_at").cloned().unwrap_or(Value::Null);
    user["entitlement"] = crate::catalog::entitlement_of(&state, &user);
    respond::json_ok(json!({ "success": true, "data": user }))
}

async fn put_avatar(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let av = body.get("avatar").and_then(|v| v.as_str()).unwrap_or("");
    if av.is_empty() {
        let _ = state.db.run("UPDATE users SET avatar = '' WHERE id = ?", vec![auth.id().into()]);
        crate::db::save_db();
        return respond::json_ok(json!({ "success": true, "message": "头像已恢复默认" }));
    }
    let re = regex::Regex::new(r"^data:image/(png|jpe?g|webp|gif);base64,").unwrap();
    if !re.is_match(av) {
        return respond::err(StatusCode::BAD_REQUEST, "仅支持 png/jpg/webp/gif 图片");
    }
    if av.len() > 300 * 1024 {
        return respond::err(StatusCode::BAD_REQUEST, "图片过大，请小于 300KB");
    }
    let _ = state.db.run("UPDATE users SET avatar = ? WHERE id = ?", vec![av.into(), auth.id().into()]);
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": "头像已更新", "data": { "avatar": av } }))
}

async fn put_settings(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let mut n = 0i64;
    for key in ["email_login_enabled", "login_notify_enabled"] {
        if let Some(v) = body.get(key) {
            let val = if truthy(Some(v)) { 1i64 } else { 0i64 };
            let _ = state.db.run(&format!("UPDATE users SET {} = ? WHERE id = ?", key), vec![val.into(), auth.id().into()]);
            n += 1;
        }
    }
    if n > 0 {
        crate::db::save_db();
    }
    respond::json_ok(json!({ "success": true, "message": format!("已保存 {} 项设置", n) }))
}

async fn change_password(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let old_password = body.get("oldPassword").and_then(|v| v.as_str()).unwrap_or("");
    let new_password = body.get("newPassword").and_then(|v| v.as_str()).unwrap_or("");
    if old_password.is_empty() || new_password.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请填写完整信息");
    }
    if new_password.len() < 6 {
        return respond::err(StatusCode::BAD_REQUEST, "新密码至少6个字符");
    }
    let user = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![auth.id().into()])
        .ok()
        .flatten();
    let ok = user
        .as_ref()
        .and_then(|u| u.get("password").and_then(|v| v.as_str()).map(str::to_string))
        .map(|h| verify_password(old_password, &h))
        .unwrap_or(false);
    if !ok {
        return respond::err(StatusCode::UNAUTHORIZED, "原密码错误");
    }
    let row = user.unwrap();
    let epoch = std::cmp::max(
        auth::now_secs(),
        row.get("session_epoch").and_then(|v| v.as_i64()).unwrap_or(0) + 1,
    );
    let _ = state.db.run(
        "UPDATE users SET password = ?, session_epoch = ? WHERE id = ?",
        vec![hash_password(new_password).into(), epoch.into(), auth.id().into()],
    );
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": "密码修改成功，所有会话已下线，请重新登录" }))
}

async fn change_username(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let new_username = body.get("newUsername").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let password = body.get("password").and_then(|v| v.as_str()).unwrap_or("");
    if new_username.is_empty() || password.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请输入新用户名和密码");
    }
    if let Some(msg) = username_error(&new_username) {
        return respond::err(StatusCode::BAD_REQUEST, msg);
    }
    let user = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![auth.id().into()])
        .ok()
        .flatten();
    let ok = user
        .as_ref()
        .and_then(|u| u.get("password").and_then(|v| v.as_str()).map(str::to_string))
        .map(|h| verify_password(password, &h))
        .unwrap_or(false);
    if !ok {
        return respond::err(StatusCode::UNAUTHORIZED, "密码错误");
    }
    let exists = state
        .db
        .query_one("SELECT id FROM users WHERE username = ? AND id != ?", vec![new_username.clone().into(), auth.id().into()])
        .ok()
        .flatten()
        .is_some();
    if exists {
        return respond::err(StatusCode::BAD_REQUEST, "用户名已存在");
    }
    let _ = state.db.run("UPDATE users SET username = ? WHERE id = ?", vec![new_username.clone().into(), auth.id().into()]);
    crate::db::save_db();
    let token = auth::sign_token(&state, auth.id(), &new_username, &auth.role());
    respond::json_ok(json!({
        "success": true,
        "message": "用户名修改成功",
        "data": { "token": token, "username": new_username },
    }))
}

async fn put_signature(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    // signature 必须是字符串（null / 数字 / 对象统一成字符串后再判）
    let signature = body.get("signature").map(|v| match v {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    });
    let Some(Some(signature)) = signature else {
        return respond::err(StatusCode::BAD_REQUEST, "请输入个性签名");
    };
    if signature.chars().count() > 100 {
        return respond::err(StatusCode::BAD_REQUEST, "签名最多100个字符");
    }
    let _ = state.db.run("UPDATE users SET signature = ? WHERE id = ?", vec![signature.into(), auth.id().into()]);
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": "签名更新成功" }))
}

async fn full_profile(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let user = state
        .db
        .query_one(
            "SELECT id, username, email, role, status, signature, avatar, created_at, last_login FROM users WHERE id = ?",
            vec![auth.id().into()],
        )
        .ok()
        .flatten();
    let Some(user) = user else {
        return respond::err(StatusCode::NOT_FOUND, "用户不存在");
    };
    respond::json_ok(json!({ "success": true, "data": user }))
}

async fn send_change_email_code(State(state): State<Arc<AppState>>, req: Request) -> Response {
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
        return respond::err(StatusCode::BAD_REQUEST, "请先绑定邮箱");
    }
    let email = email.trim().to_string();
    if code_recently_sent(&state, &email, Some("change_email")) {
        return respond::err(StatusCode::TOO_MANY_REQUESTS, "请60秒后再试");
    }
    let code = generate_code();
    let expires_at = new_code_expires_at();
    let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'change_email'", vec![email.clone().into()]);
    let _ = state.db.run(
        "INSERT INTO verification_codes (email, code, type, expires_at) VALUES (?, ?, 'change_email', ?)",
        vec![email.clone().into(), code.clone().into(), expires_at.into()],
    );
    crate::db::save_db();
    if !state.mail.enabled() {
        let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'change_email'", vec![email.clone().into()]);
        crate::db::save_db();
        return respond::json_status(StatusCode::from_u16(503).unwrap(), json!({ "success": false, "message": "本站邮件服务未启用，无法发送验证码" }));
    }
    match crate::mail::send_code_email(&state, &email, &code, 10).await {
        Ok(_) => respond::json_ok(json!({ "success": true, "message": "验证码已发送到当前绑定邮箱" })),
        Err(e) => {
            let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'change_email'", vec![email.into()]);
            crate::db::save_db();
            eprintln!("[send-change-email-code] 发送失败: {}", e.message());
            respond::json_status(StatusCode::BAD_GATEWAY, json!({ "success": false, "message": "验证码发送失败，请稍后重试或联系管理员" }))
        }
    }
}

async fn change_email(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let old_code = body.get("oldCode").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let new_email = body.get("newEmail").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let new_code = body.get("newCode").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if old_code.is_empty() || new_email.is_empty() || new_code.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请填写完整信息");
    }
    if !is_valid_email_address(&new_email) {
        return respond::err(StatusCode::BAD_REQUEST, "请输入有效的邮箱地址");
    }
    let user = state
        .db
        .query_one("SELECT email FROM users WHERE id = ?", vec![auth.id().into()])
        .ok()
        .flatten();
    let old_email = user
        .and_then(|u| u.get("email").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_default();
    if old_email.trim().is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请先绑定邮箱");
    }
    let old_email = old_email.trim().to_string();
    match fetch_valid_code(&state, &old_email, "change_email", &old_code) {
        CodeCheck::Locked => return respond::json_status(StatusCode::TOO_MANY_REQUESTS, json!({ "success": false, "message": CODE_LOCKED_MSG })),
        CodeCheck::NotFound => return respond::err(StatusCode::UNAUTHORIZED, "旧邮箱验证码错误"),
        CodeCheck::Row(_) => {}
    }
    match fetch_valid_code(&state, &new_email, "bind", &new_code) {
        CodeCheck::Locked => return respond::json_status(StatusCode::TOO_MANY_REQUESTS, json!({ "success": false, "message": CODE_LOCKED_MSG })),
        CodeCheck::NotFound => return respond::err(StatusCode::UNAUTHORIZED, "新邮箱验证码错误"),
        CodeCheck::Row(_) => {}
    }
    let exists = state
        .db
        .query_one("SELECT id FROM users WHERE email = ? AND id != ?", vec![new_email.clone().into(), auth.id().into()])
        .ok()
        .flatten()
        .is_some();
    if exists {
        return respond::err(StatusCode::BAD_REQUEST, "该邮箱已被其他账号绑定");
    }
    let _ = state.db.run("UPDATE users SET email = ? WHERE id = ?", vec![new_email.clone().into(), auth.id().into()]);
    code_fail_clear(&state, &old_email, "change_email");
    code_fail_clear(&state, &new_email, "bind");
    let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'change_email'", vec![old_email.clone().into()]);
    let _ = state.db.run("DELETE FROM verification_codes WHERE email = ? AND type = 'bind'", vec![new_email.clone().into()]);
    crate::db::save_db();
    // 换绑通知发给旧邮箱（最后一道警报）
    let state2 = Arc::clone(&state);
    let uid = auth.id();
    let uname = auth.username();
    let new_email2 = new_email.clone();
    let old_email2 = old_email.clone();
    tokio::spawn(async move {
        let user = json!({ "id": uid, "username": uname, "email": old_email2.clone() });
        let _ = mail::send_account_mail(
            &state2,
            "email_changed",
            Some(&user),
            &AccountMailInfo { old_email: old_email2, new_email: new_email2, ..Default::default() },
        )
        .await;
    });
    respond::json_ok(json!({ "success": true, "message": "邮箱换绑成功" }))
}

// ═══════════════════════════ 账号自助注销（仅官网控制台） ═══════════════════════════
//
// 产品口径（2026-11）：注销入口**只在官网控制台**，客户端不加任何入口。
// 因此这三个接口只被 /console 调用，客户端 UI 与 CLI 都不引用；服务端这里不做「来源必须
// 是 console」的硬校验（同源 console 走 v1 别名 /api/user/account/*），但会拒绝管理员
// 与开发者账号自助注销 —— 那属于权限处置，要走开发者后台。
//
// 注销 = **直接删库**（2026-11 起）：
//   · 该账号在 users / 环境数据 / 模块授权 / 申诉 / 验证码 / 客户端日志包 /
//     登录日志 / 使用日志 / 反馈 里的行全部 DELETE —— 注销即从库里消失；
//   · 财务记录（subscription_orders / subscription_events）保留，只把 user_id 置空，
//     它们不含任何身份字段，收入统计照常；
//   · 订阅标记 canceled 并脱离账号，兑换码 used_by 解绑，名下卡密停用并脱钩；
//   · 删完之后，数据库的空闲页由 maintenance 模块的自动整理回收（VACUUM）。

/// 已废用的占位名前缀（真删后不再写「已注销账号」行；保留常量只为兼容历史注释与迁移）
#[allow(dead_code)]
const DELETED_USERNAME: &str = "已注销账号";

/// 旧版匿名化用的占位名（真删后不再使用，保留以免历史数据迁移脚本引用时编译失败）
#[allow(dead_code)]
fn deleted_username_of(id: i64) -> String {
    format!("{}#{}", DELETED_USERNAME, id)
}

/// GET /api/v2/user/account/delete-preview —— 注销前的影响范围与前置条件
async fn delete_account_preview(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let uid = auth.id();
    let user = state
        .db
        .query_one(
            "SELECT id, username, email, role, password FROM users WHERE id = ?",
            vec![uid.into()],
        )
        .ok()
        .flatten();
    let Some(user) = user else {
        return respond::err(StatusCode::NOT_FOUND, "用户不存在");
    };
    let email = user.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let password = user.get("password").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let role = auth.role();
    let staff = crate::util::is_staff(&role);

    // 自助注销的两个凭据：任一可用即可。都没有 = 无法自助（例：卡密自动建号的随机密码无人知晓）
    let has_email = !email.is_empty();
    let has_password = !password.is_empty();
    let can_delete = !staff && (has_email || has_password);

    // reason：为什么不能注销（仅 !canDelete 时非空，控制台据此整块替换成提示）
    // notice：能注销但要提醒的边界情况（例如没有邮箱，只能用密码）
    let (reason, notice) = if staff {
        ("管理员 / 开发者账号不能自助注销，请开发者账号在控制台「用户」里处理。".to_string(), String::new())
    } else if !can_delete {
        ("该账号没有绑定邮箱，也没有可用的登录密码，无法自助注销；请发邮件联系站长处理。".to_string(), String::new())
    } else if !has_email {
        (String::new(), "该账号未绑定邮箱，只能用登录密码确认身份；如果这是卡密自动创建的账号、你并不知道密码，请发邮件联系站长处理。".to_string())
    } else {
        (String::new(), String::new())
    };

    let cnt = |sql: &str| state.db.count(sql, vec![uid.into()]);
    let impact = json!({
        "keys": cnt("SELECT COUNT(*) FROM license_keys WHERE user_id = ?"),
        "activeKeys": cnt("SELECT COUNT(*) FROM license_keys WHERE user_id = ? AND status = 'active'"),
        "subscriptions": cnt("SELECT COUNT(*) FROM subscriptions WHERE user_id = ? AND status IN ('active','trialing')"),
        "orders": cnt("SELECT COUNT(*) FROM subscription_orders WHERE user_id = ?"),
        "paidOrders": cnt("SELECT COUNT(*) FROM subscription_orders WHERE user_id = ? AND status = 'paid'"),
        "feedback": cnt("SELECT COUNT(*) FROM feedback WHERE user_id = ?"),
        "clientLogs": cnt("SELECT COUNT(*) FROM client_logs WHERE user_id = ?"),
    });

    respond::json_ok(json!({
        "success": true,
        "data": {
            "userId": uid,
            "username": user.get("username").cloned().unwrap_or(Value::Null),
            "email": email,
            "role": role,
            "canDelete": can_delete,
            "reason": reason,
            "notice": notice,
            "requirePassword": has_password,
            "requireEmailCode": has_email,
            "impact": impact,
            // 二次确认要原样输入的用户名（前端比对用，服务端仍会再校验一次）
            "confirmText": user.get("username").cloned().unwrap_or(Value::Null),
        }
    }))
}

/// POST /api/v2/user/account/delete-code —— 向绑定邮箱发注销验证码
async fn delete_account_send_code(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    if auth.rank() >= 2 {
        return respond::err(StatusCode::FORBIDDEN, "管理员 / 开发者账号不能自助注销");
    }
    let user = state
        .db
        .query_one("SELECT email FROM users WHERE id = ?", vec![auth.id().into()])
        .ok()
        .flatten();
    let email = user
        .and_then(|u| u.get("email").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_default()
        .trim()
        .to_string();
    if email.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "该账号未绑定邮箱，无法发送验证码");
    }
    if code_recently_sent(&state, &email, Some("delete_account")) {
        return respond::err(StatusCode::TOO_MANY_REQUESTS, "请60秒后再试");
    }
    if code_hourly_cap_reached(&state, &email) {
        return respond::err(StatusCode::TOO_MANY_REQUESTS, "该邮箱验证码发送过于频繁，请1小时后再试");
    }
    let code = generate_code();
    let expires_at = new_code_expires_at();
    let _ = state.db.run(
        "DELETE FROM verification_codes WHERE email = ? AND type = 'delete_account'",
        vec![email.clone().into()],
    );
    let _ = state.db.run(
        "INSERT INTO verification_codes (email, code, type, expires_at) VALUES (?, ?, 'delete_account', ?)",
        vec![email.clone().into(), code.clone().into(), expires_at.into()],
    );
    crate::db::save_db();
    if !state.mail.enabled() {
        let _ = state.db.run(
            "DELETE FROM verification_codes WHERE email = ? AND type = 'delete_account'",
            vec![email.clone().into()],
        );
        crate::db::save_db();
        return respond::json_status(
            StatusCode::from_u16(503).unwrap(),
            json!({ "success": false, "message": "本站邮件服务未启用，无法发送验证码" }),
        );
    }
    match crate::mail::send_code_email(&state, &email, &code, 10).await {
        Ok(_) => respond::json_ok(json!({
            "success": true,
            "message": "注销验证码已发送到绑定邮箱，10 分钟内有效",
            "data": { "expiresIn": 600 },
        })),
        Err(e) => {
            let _ = state.db.run(
                "DELETE FROM verification_codes WHERE email = ? AND type = 'delete_account'",
                vec![email.into()],
            );
            crate::db::save_db();
            eprintln!("[AccountDelete] 验证码发送失败: {}", e.message());
            respond::json_status(
                StatusCode::BAD_GATEWAY,
                json!({ "success": false, "message": "验证码发送失败，请稍后重试或联系管理员" }),
            )
        }
    }
}

/// POST /api/v2/user/account/delete —— 执行注销
/// body: { password?, code?, confirm }
async fn delete_account(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let uid = auth.id();
    let role = auth.role();
    if crate::util::is_staff(&role) {
        return respond::err(StatusCode::FORBIDDEN, "管理员 / 开发者账号不能自助注销，请开发者账号在控制台「用户」里处理");
    }
    let confirm = body.get("confirm").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let password = body.get("password").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let code = body.get("code").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if confirm.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请输入用户名以确认注销");
    }

    // 密码尝试限流：防「拿到 token 后暴力试密码再删号」
    let rl_key = format!("{}", uid);
    if !state.limiters.account_delete.hit(&rl_key) {
        return respond::err(StatusCode::TOO_MANY_REQUESTS, "注销尝试过于频繁，请 10 分钟后再试");
    }

    let user = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![uid.into()])
        .ok()
        .flatten();
    let Some(user) = user else {
        return respond::err(StatusCode::NOT_FOUND, "用户不存在");
    };
    let username = user.get("username").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if confirm != username {
        return respond::err(StatusCode::BAD_REQUEST, "用户名不一致，请按提示重新输入");
    }
    let email = user.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let stored_password = user.get("password").and_then(|v| v.as_str()).unwrap_or("").to_string();

    // 凭据校验：密码 或 邮箱验证码，至少一个通过
    let password_ok = !password.is_empty() && verify_password(&password, &stored_password);
    let mut code_ok = false;
    if !password_ok && !code.is_empty() && !email.is_empty() {
        match fetch_valid_code(&state, &email, "delete_account", &code) {
            CodeCheck::Locked => {
                return respond::json_status(
                    StatusCode::TOO_MANY_REQUESTS,
                    json!({ "success": false, "message": CODE_LOCKED_MSG }),
                )
            }
            CodeCheck::NotFound => {}
            CodeCheck::Row(_) => code_ok = true,
        }
    }
    if !password_ok && !code_ok {
        let has_password = !stored_password.is_empty();
        let has_email = !email.is_empty();
        // 一个凭据都没填：不是「错了」，而是「没填」—— 单独给一句，别让用户以为密码打错了
        if password.is_empty() && code.is_empty() {
            return respond::err(StatusCode::BAD_REQUEST, "请输入当前密码或邮箱验证码");
        }
        let msg = match (has_password, has_email) {
            (true, true) => "密码错误，或邮箱验证码不正确",
            (true, false) => "密码错误",
            (false, true) => "邮箱验证码不正确",
            (false, false) => "该账号未绑定邮箱且没有可用密码，无法自助注销；请发邮件联系站长处理",
        };
        // 用 403 而不是 401：控制台的 api() 对「带 token 的 401」一律当登录过期处理
        // （清会话 + 回登录页）。注销时密码打错不该把人踢下线 —— 关掉弹窗重试即可。
        return respond::err(StatusCode::FORBIDDEN, msg);
    }

    // 客户端日志包：先把文件名取出来，事务提交后再删磁盘文件
    let client_log_files: Vec<String> = state
        .db
        .query_all("SELECT file FROM client_logs WHERE user_id = ?", vec![uid.into()])
        .unwrap_or_default()
        .into_iter()
        .filter_map(|r| r.get("file").and_then(|v| v.as_str()).map(str::to_string))
        .filter(|f| !f.is_empty())
        .collect();

    let result = state.db.with_tx(|conn| {
        let p = rusqlite::params![uid];
        // ── 直接删除：该账号在所有业务表里的行 ──
        // 登录 / 使用日志也一并删（不再只做匿名化）：注销即从库里消失，
        // 不给「已注销账号#162」这种残留标识留对账空间。
        conn.execute("DELETE FROM feature_usage WHERE user_id = ?", p)?;
        conn.execute("DELETE FROM user_modules WHERE user_id = ?", p)?;
        conn.execute("DELETE FROM env_challenges WHERE user_id = ?", p)?;
        conn.execute("DELETE FROM env_reports WHERE user_id = ?", p)?;
        conn.execute("DELETE FROM env_bans WHERE user_id = ?", p)?;
        conn.execute("DELETE FROM appeals WHERE user_id = ?", p)?;
        conn.execute("DELETE FROM client_logs WHERE user_id = ?", p)?;
        conn.execute("DELETE FROM login_logs WHERE user_id = ?", p)?;
        conn.execute("DELETE FROM usage_logs WHERE user_id = ?", p)?;
        conn.execute("DELETE FROM feedback WHERE user_id = ?", p)?;
        if !email.is_empty() {
            conn.execute("DELETE FROM verification_codes WHERE email = ?", rusqlite::params![email])?;
        }
        // ── 财务记录保留，只断开指向账号的外键（不含任何身份字段） ──
        // 订单 / 订阅事件的行要留着对账，但**两表的 user_id 都是 NOT NULL**（历史 schema），
        // 改 NOT NULL 得重建整表（SQLite 12 步迁移，线上风险高），所以统一写 0：
        // users.id 是 AUTOINCREMENT，从 1 起，0 永远不指向任何账号。
        // 后台列表走 `LEFT JOIN users ON u.id = o.user_id`，user_id=0 时用户名显示为空，
        // 收入统计只 SUM(amount_cents)，不受影响。
        conn.execute("UPDATE subscription_orders SET user_id = 0 WHERE user_id = ?", p)?;
        conn.execute("UPDATE subscription_events SET user_id = 0 WHERE user_id = ?", p)?;
        // 订阅本身随账号失效（同样保留行以便对账；user_id 是 NOT NULL，写 0 表示无主）
        conn.execute(
            "UPDATE subscriptions SET status = 'canceled', user_id = 0, note = '账号注销', updated_at = ? WHERE user_id = ?",
            rusqlite::params![crate::util::now_iso(), uid],
        )?;
        // 兑换码的「使用者」断开；卡密停用并脱离账号
        conn.execute("UPDATE redeem_codes SET used_by = NULL WHERE used_by = ?", p)?;
        conn.execute("DELETE FROM redeem_code_uses WHERE user_id = ?", p)?;
        conn.execute("UPDATE license_keys SET user_id = NULL, status = 'disabled' WHERE user_id = ? AND status = 'active'", p)?;
        conn.execute("UPDATE license_keys SET user_id = NULL WHERE user_id = ?", p)?;
        conn.execute("UPDATE license_keys SET owner_id = NULL WHERE owner_id = ?", p)?;
        // 名下挂靠解除（而不是跟着删：那些是独立账号）
        conn.execute("UPDATE users SET agent_id = NULL WHERE agent_id = ?", p)?;
        // ── 账号本体 ──
        conn.execute("DELETE FROM users WHERE id = ?", p)?;
        Ok(())
    });

    if let Err(e) = result {
        eprintln!("[AccountDelete] 账号 #{} 注销失败: {}", uid, e);
        return respond::err(StatusCode::INTERNAL_SERVER_ERROR, "注销失败，请稍后重试或联系站长");
    }
    crate::db::save_db();

    // 内存态清理（在线状态 / 环境实例），token 因账号行不存在而立即失效
    state.last_seen.lock().unwrap().remove(&uid);
    state.env_instances.lock().unwrap().remove(&uid);
    code_fail_clear(&state, &email, "delete_account");

    for file in &client_log_files {
        let name = std::path::Path::new(file)
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        if !name.is_empty() {
            let _ = std::fs::remove_file(state.config.client_log_dir.join(name));
        }
    }

    eprintln!("[AccountDelete] 用户 #{}（{}）已自助注销", uid, username);

    // 注销回执（发到原绑定邮箱，作为最后一道「如果不是你」的告警）
    if !email.is_empty() {
        let state2 = Arc::clone(&state);
        let user2 = json!({ "id": uid, "username": username.clone(), "email": email.clone() });
        let account = format!("{} #{}", username, uid);
        tokio::spawn(async move {
            let _ = mail::send_account_mail(
                &state2,
                "account_deleted",
                Some(&user2),
                &AccountMailInfo { account, force: true, ..Default::default() },
            )
            .await;
        });
    }

    respond::json_ok(json!({
        "success": true,
        "message": "账号已注销。该账号的数据已从数据库删除，绑定邮箱现在可以重新注册。",
        "data": { "username": username },
    }))
}

// ═══════════════════════════ 登录日志 / 公告 / 使用日志 ═══════════════════════════

async fn my_login_logs(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    // 登录 IP 仅开发者可见（按角色决定 SELECT 哪些列）
    let is_dev = auth.role() == "developer";
    let cols_str = if is_dev { "login_time, status, ip_address, login_app" } else { "login_time, status, login_app" };
    // 按 user_id 查而不是 username：改名后不丢日志，也不会在用户名被他人注册后看到旧日志。
    let rows = state
        .db
        .query_all(
            &format!("SELECT {} FROM login_logs WHERE user_id = ? ORDER BY login_time DESC, id DESC LIMIT 30", cols_str),
            vec![auth.id().into()],
        )
        .unwrap_or_default();
    respond::json_ok(json!({ "success": true, "data": rows }))
}

async fn announcement(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAuth::from_request_parts(&mut parts, &state).await {
        return r;
    }
    respond::json_ok(json!({
        "success": true,
        "data": { "content": crate::db::get_setting(&state.db, "announcement", "") },
    }))
}

async fn usage_log(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let feature = body.get("feature").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    if feature.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "feature必填");
    }
    let detail = body.get("detail").and_then(|v| v.as_str()).unwrap_or("");
    log_usage(&state, auth.id(), &auth.username(), &feature, detail);
    respond::json_ok(json!({ "success": true }))
}

async fn my_usage_logs(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (parts, _body) = req.into_parts();
    let limit = query_i64(parts.uri.query(), "limit", 100).clamp(1, 1000);
    let offset = query_i64(parts.uri.query(), "offset", 0).max(0);
    let mut parts = parts;
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let logs = state
        .db
        .query_all(
            "SELECT * FROM usage_logs WHERE user_id = ? ORDER BY created_at DESC LIMIT ? OFFSET ?",
            vec![auth.id().into(), limit.into(), offset.into()],
        )
        .unwrap_or_default();
    let total = state.db.count("SELECT COUNT(*) as cnt FROM usage_logs WHERE user_id = ?", vec![auth.id().into()]);
    respond::json_ok(json!({ "success": true, "data": { "logs": logs, "total": total } }))
}

// ═══════════════════════════ 统计 / 日志（管理员） ═══════════════════════════

async fn stats(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let cnt = |sql: &str| state.db.count(sql, vec![]);
    // 订阅制（2026-11）：控制台概览页直接读这几个字段
    let sub = crate::subscription::stats_summary(&state);
    respond::json_ok(json!({
        "success": true,
        "data": {
            "totalUsers": cnt("SELECT COUNT(*) FROM users"),
            "activeUsers": cnt("SELECT COUNT(*) FROM users WHERE status = 'active'"),
            "totalKeys": cnt("SELECT COUNT(*) FROM license_keys"),
            "activeKeys": cnt("SELECT COUNT(*) FROM license_keys WHERE status = 'active'"),
            "loginsToday": cnt("SELECT COUNT(*) FROM login_logs WHERE status = 'success' AND login_time > datetime('now', '-24 hours')"),
            "failedLogins": cnt("SELECT COUNT(*) FROM login_logs WHERE status = 'failed' AND login_time > datetime('now', '-24 hours')"),
            "totalUsage": cnt("SELECT COUNT(*) FROM usage_logs"),
            "activeSubscriptions": sub["activeSubscriptions"],
            "trialSubscriptions": sub["trialSubscriptions"],
            "subscriptionsExpiring7d": sub["subscriptionsExpiring7d"],
            "subscriptionRevenue30dCents": sub["subscriptionRevenue30dCents"],
            "subscriptionRevenueTotalCents": sub["subscriptionRevenueTotalCents"],
            "pendingSubscriptionOrders": sub["pendingSubscriptionOrders"],
        }
    }))
}

async fn logs(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (parts, _body) = req.into_parts();
    let limit = query_i64(parts.uri.query(), "limit", 100).clamp(1, 1000);
    let mut parts = parts;
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let is_dev = auth.auth().role() == "developer";
    let cols_str = if is_dev {
        "id, user_id, username, login_time, status, ip_address, login_app"
    } else {
        "id, user_id, username, login_time, status, login_app"
    };
    let rows = state
        .db
        .query_all(
            &format!("SELECT {} FROM login_logs ORDER BY login_time DESC, id DESC LIMIT ?", cols_str),
            vec![limit.into()],
        )
        .unwrap_or_default();
    respond::json_ok(json!({ "success": true, "data": rows }))
}

fn query_i64(query: Option<&str>, key: &str, default: i64) -> i64 {
    query
        .and_then(|q| q.split('&').find_map(|kv| {
            let mut it = kv.splitn(2, '=');
            (it.next() == Some(key)).then(|| it.next().unwrap_or("").parse().unwrap_or(default))
        }))
        .unwrap_or(default)
}

// ═══════════════════════════ 路由参数提取 ═══════════════════════════

/// 从路径提取 :id（/api/v2/users/<id>[/suffix]）
pub fn extract_id(path: &str, prefix: &str, suffix: Option<&str>) -> Option<i64> {
    let rest = path.strip_prefix(prefix)?;
    let rest = match suffix {
        Some(s) => rest.strip_suffix(s)?,
        None => rest,
    };
    rest.trim_matches('/').parse::<i64>().ok()
}
