//! 管理端（仅开发者 / 管理员）路由：封禁中心、申诉、环境设置、IP 封禁、
//! 客户端日志、系统设置、推送更新、测试邮件、环境上报列表。

use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use axum::Router;
use serde_json::{json, Value};

use crate::auth::{self, RequireAdmin, RequireDeveloper, RequireStaff};
use crate::fileserve::send_binary_file;
use crate::mail::{self, AccountMailInfo};
use crate::respond;
use crate::routes::*;
use crate::state::AppState;
use crate::util::*;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        // 仅开发者：环境上报 / 自动封禁
        .route("/api/v2/admin/env-reports", get(env_reports))
        .route("/api/v2/admin/env-bans", get(env_bans))
        .route("/api/v2/admin/bans/summary", get(bans_summary))
        .route("/api/v2/admin/bans/accounts", get(bans_accounts))
        .route("/api/v2/admin/bans/account", post(bans_account))
        .route("/api/v2/admin/bans/test-mail", post(bans_test_mail))
        // 仅开发者：客户端日志（全部）
        .route("/api/v2/admin/client-logs", get(client_logs_list))
        .route("/api/v2/admin/client-logs/batch-delete", post(client_logs_batch_delete))
        .route("/api/v2/admin/client-logs/{id}", get(client_logs_detail).delete(client_logs_delete))
        .route("/api/v2/admin/client-logs/{id}/download", get(client_logs_download))
        // 刷机操作记录：后台可按账号 / 设备 / 时间 / 成败回溯
        .route("/api/v2/admin/flash-records", get(flash_records_list))
        .route("/api/v2/admin/flash-records/stats", get(flash_records_stats))
        .route("/api/v2/admin/flash-records/{id}", delete(flash_records_delete))
        // 仅开发者：申诉
        .route("/api/v2/admin/appeals", get(appeals_list))
        .route("/api/v2/admin/appeals/{id}/resolve", post(appeals_resolve))
        .route("/api/v2/admin/appeals/{id}", delete(appeals_delete))
        // 仅开发者：环境检测设置
        .route("/api/v2/admin/env-settings", get(env_settings_get).put(env_settings_put))
        .route("/api/v2/admin/users/{id}/unban", post(unban_user))
        // 仅开发者：IP 封禁
        .route("/api/v2/admin/banned-ips", get(banned_ips_list).post(banned_ips_add))
        .route("/api/v2/admin/banned-ips/{ip}", delete(banned_ips_delete))
        // 管理员级：系统设置 / 推送
        .route("/api/v2/admin/settings", get(admin_settings_get).put(admin_settings_put))
        .route("/api/v2/admin/push-update", post(push_update))
        // 仅开发者：数据库维护（状态 / 立即整理 / 开关）
        .route("/api/v2/admin/maintenance", get(maintenance_status))
        .route("/api/v2/admin/maintenance/run", post(maintenance_run))
        .route("/api/v2/admin/maintenance/settings", put(maintenance_settings))
        // 仅开发者：测试邮件
        .route("/api/v2/test-email", get(test_email))
}

// ═══════════════════════════ 环境上报 / 自动封禁 ═══════════════════════════

async fn env_reports(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let limit = query_param(parts.uri.query(), "limit").map(|v| v.parse::<i64>().unwrap_or(100)).unwrap_or(100).clamp(1, 500);
    let rows = state
        .db
        .query_all(
            &format!("SELECT id, user_id, username, level, signal, detail, build, ip, created_at FROM env_reports ORDER BY id DESC LIMIT {}", limit),
            vec![],
        )
        .unwrap_or_default();
    respond::json_ok(json!({ "success": true, "data": rows, "autoBanEnabled": crate::envguard::env_auto_ban_enabled(&state) }))
}

async fn env_bans(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let limit = query_param(parts.uri.query(), "limit").map(|v| v.parse::<i64>().unwrap_or(100)).unwrap_or(100).clamp(1, 500);
    let rows = state
        .db
        .query_all(
            &format!("SELECT b.id, b.user_id, u.username, b.level, b.days, b.reason, b.created_at FROM env_bans b LEFT JOIN users u ON u.id = b.user_id ORDER BY b.id DESC LIMIT {}", limit),
            vec![],
        )
        .unwrap_or_default();
    let mut counts_90d = serde_json::Map::new();
    if let Ok(r) = state.db.query_all(
        "SELECT user_id, COUNT(*) AS c FROM env_bans WHERE datetime(created_at) > datetime('now', '-90 days') GROUP BY user_id",
        vec![],
    ) {
        for row in r {
            if let (Some(uid), Some(c)) = (row.get("user_id").and_then(|v| v.as_i64()), row.get("c").and_then(|v| v.as_i64())) {
                counts_90d.insert(uid.to_string(), json!(c));
            }
        }
    }
    respond::json_ok(json!({ "success": true, "data": rows, "counts90d": counts_90d }))
}

async fn bans_summary(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let one = |sql: &str| state.db.count(sql, vec![]);
    respond::json_ok(json!({
        "success": true,
        "data": {
            "timed": one("SELECT COUNT(*) FROM users WHERE banned_until IS NOT NULL AND datetime(banned_until) > datetime('now')"),
            "permanent": one("SELECT COUNT(*) FROM users WHERE status='banned'"),
            "ips": one("SELECT COUNT(*) FROM banned_ips WHERE expire_at IS NULL OR datetime(expire_at) > datetime('now')"),
            "auto7d": one("SELECT COUNT(*) FROM env_bans WHERE datetime(created_at) > datetime('now', '-7 days')"),
            "appeals": one("SELECT COUNT(*) FROM appeals WHERE status='pending'"),
            "mailEnabled": crate::db::get_setting(&state.db, "env_ban_mail_enabled", "1") == "1",
            "ipHours": crate::envguard::env_ban_ip_hours(&state),
            "autoBanEnabled": crate::envguard::env_auto_ban_enabled(&state),
        },
    }))
}

async fn bans_accounts(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let limit = query_param(parts.uri.query(), "limit").map(|v| v.parse::<i64>().unwrap_or(200)).unwrap_or(200).clamp(1, 500);
    let rows = state
        .db
        .query_all(
            &format!(
                "SELECT u.id, u.username, u.email, u.status, u.role, u.banned_until, u.ban_reason, u.ban_level, (SELECT COUNT(*) FROM env_bans b WHERE b.user_id = u.id AND datetime(b.created_at) > datetime('now', '-90 days')) AS auto90 FROM users u WHERE u.status='banned' OR (u.banned_until IS NOT NULL AND datetime(u.banned_until) > datetime('now')) ORDER BY (u.status='banned') DESC, u.banned_until ASC LIMIT {}",
                limit
            ),
            vec![],
        )
        .unwrap_or_default();
    respond::json_ok(json!({ "success": true, "data": rows }))
}

async fn bans_account(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let _ip = crate::auth::client_ip_from_request(&req);
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireDeveloper::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let key = body.get("user").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let days = body.get("days").and_then(|v| v.as_i64()).unwrap_or(0);
    if key.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请填账号名或用户 ID");
    }
    if !(1..=36500).contains(&days) {
        return respond::err(StatusCode::BAD_REQUEST, "天数需在 1~36500 之间（永久封禁请到「用户管理」里禁用）");
    }
    let all_digits = key.chars().all(|c| c.is_ascii_digit()) && !key.is_empty();
    let user = if all_digits {
        key.parse::<i64>().ok().and_then(|uid| auth::load_actor_by_id(&state.db, uid))
    } else {
        state.db.query_one("SELECT * FROM users WHERE username = ?", vec![key.clone().into()]).ok().flatten()
    };
    let Some(user) = user else {
        return respond::err(StatusCode::NOT_FOUND, "找不到该账号");
    };
    let uid = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    if uid == auth.auth().id() {
        return respond::err(StatusCode::FORBIDDEN, "不能封禁自己");
    }
    let role = user.get("role").and_then(|v| v.as_str()).unwrap_or("user");
    if role == "developer" || role == "admin" {
        return respond::err(StatusCode::FORBIDDEN, "工作人员账号不参与封禁，请先降权");
    }
    let reason = {
        let r = body.get("reason").and_then(|v| v.as_str()).unwrap_or("").trim();
        if r.is_empty() { "管理员手动封禁".to_string() } else { r.chars().take(200).collect() }
    };
    let until = crate::envguard::ban_until_iso(days);
    let reason_for_mail = reason.clone();
    let _ = state.db.run(
        "UPDATE users SET banned_until=?, ban_reason=?, ban_level='manual' WHERE id=?",
        vec![until.clone().into(), reason.into(), uid.into()],
    );
    let _ = state.db.run(
        "UPDATE users SET session_epoch = COALESCE(session_epoch, 0) + 1 WHERE id=?",
        vec![uid.into()],
    );
    crate::db::save_db();
    eprintln!("[BanCenter] {} 手动封禁 #{} {} {} 天", auth.auth().username(), uid, user.get("username").and_then(|v| v.as_str()).unwrap_or(""), days);
    let state2 = Arc::clone(&state);
    let user2 = user.clone();
    let until2 = until.clone();
    tokio::spawn(async move {
        // 本次传入的 reason 才是新封禁原因；user2 是更新前的快照，取不到本次填写的原因。
        let _ = mail::send_account_mail(&state2, "ban", Some(&user2), &AccountMailInfo {
            reason: reason_for_mail,
            until: until2,
            level: "manual".to_string(),
            days,
            ..Default::default()
        })
        .await;
    });
    respond::json_ok(json!({ "success": true, "message": format!("已封禁 {} {} 天", user.get("username").and_then(|v| v.as_str()).unwrap_or(""), days), "until": until }))
}

async fn bans_test_mail(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let to = {
        let v = crate::db::get_setting(&state.db, "dev_alert_email", "");
        if v.trim().is_empty() { mail::get_admin_email(&state) } else { v.trim().to_string() }
    };
    if to.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "未配置告警邮箱（dev_alert_email / admin_email）");
    }
    let kind = body.get("kind").and_then(|v| v.as_str()).unwrap_or("ban").to_string();
    const ALL_KINDS: [&str; 10] = [
        "ban", "unban", "appeal_ack", "appeal_ok", "appeal_reject",
        "password_changed", "password_reset_admin", "email_changed", "email_bound", "twofa",
    ];
    if !ALL_KINDS.contains(&kind.as_str()) {
        return respond::err(StatusCode::BAD_REQUEST, format!("kind 只能是 {}", ALL_KINDS.join(" / ")));
    }
    let user = json!({ "id": 0, "username": "模板自测", "email": to });
    let info = AccountMailInfo {
        reason: "intercept_tool: 这是一封模板自测邮件，可忽略".to_string(),
        until: crate::envguard::ban_until_iso(3),
        reply: "（这是测试用的处理回复，正式邮件里是人工填写的内容）".to_string(),
        force: true,
        ..Default::default()
    };
    match mail::send_account_mail(&state, &kind, Some(&user), &info).await {
        Ok(result) => respond::json_ok(json!({
            "success": true,
            "message": format!("已提交到 {}（受理号 {}…）。收不到先翻垃圾箱；仍没有就去邮件服务商投递日志里用这个受理号查", to, sanitize_msgid(&result.message_id)),
            "messageId": result.message_id,
        })),
        Err(e) => respond::json_status(
            if matches!(e, mail::MailError::Disabled) { StatusCode::from_u16(503).unwrap() } else { StatusCode::INTERNAL_SERVER_ERROR },
            json!({ "success": false, "message": format!("发送失败：{}", e.message()) }),
        ),
    }
}

fn sanitize_msgid(s: &str) -> String {
    s.chars().filter(|&c| c != '<' && c != '>').collect::<String>().chars().take(18).collect()
}

// ═══════════════════════════ 客户端日志（仅开发者） ═══════════════════════════

async fn client_logs_list(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let limit = query_param(parts.uri.query(), "limit").map(|v| v.parse::<i64>().unwrap_or(200)).unwrap_or(200).clamp(1, 500);
    let rows = state
        .db
        .query_all(
            &format!("SELECT id, user_id, username, build, note, size, status, ip, created_at FROM client_logs ORDER BY id DESC LIMIT {}", limit),
            vec![],
        )
        .unwrap_or_default();
    let retention_days = crate::db::get_setting(&state.db, "client_log_retention_days", "30")
        .trim()
        .parse::<i64>()
        .unwrap_or(30)
        .max(1);
    let new_count = rows.iter().filter(|r| r.get("status").and_then(|v| v.as_str()) == Some("new")).count();
    respond::json_ok(json!({ "success": true, "data": rows, "retentionDays": retention_days, "newCount": new_count }))
}

// ───────────────────── 刷机操作记录（后台回溯） ─────────────────────

/// 列出刷机记录。staff（管理员/开发者）可看全部，支持多维筛选。
///
/// 支持的查询参数：
///   `limit` / `offset` 分页；`username` 按账号；`device` 按设备（模糊）；
///   `success` = 0/1；`since` / `until` = `YYYY-MM-DD`；`operation` 模糊匹配。
///
/// 为什么用**动态拼条件**而不是固定 SQL：后台需要「这个用户的失败记录」这类
/// 组合查询，写死一个 SQL 就只能全表拉回来再在内存里筛，数据一多就卡。
/// 所有拼接都走 `?` 占位符，参数值不参与 SQL 文本。
async fn flash_records_list(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    // staff 即可查看（管理员 + 开发者）。
    if let Err(r) = RequireStaff::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let query = parts.uri.query().unwrap_or("");
    let limit = query_param(Some(query), "limit")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(100)
        .clamp(1, 500);
    let offset = query_param(Some(query), "offset")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0)
        .max(0);

    let mut where_parts: Vec<String> = Vec::new();
    let mut params: Vec<crate::db::Param> = Vec::new();

    if let Some(name) = query_param(Some(query), "username").filter(|v| !v.is_empty()) {
        where_parts.push("username = ?".to_string());
        params.push(name.to_string().into());
    }
    if let Some(dev) = query_param(Some(query), "device").filter(|v| !v.is_empty()) {
        // 设备号允许模糊匹配（客户端可能上报序列号或型号）
        where_parts.push("device LIKE ?".to_string());
        params.push(format!("%{dev}%").into());
    }
    if let Some(op) = query_param(Some(query), "operation").filter(|v| !v.is_empty()) {
        where_parts.push("operation LIKE ?".to_string());
        params.push(format!("%{op}%").into());
    }
    if let Some(ok) = query_param(Some(query), "success").filter(|v| !v.is_empty()) {
        if let Ok(n) = ok.parse::<i64>() {
            where_parts.push("success = ?".to_string());
            params.push(n.into());
        }
    }
    if let Some(since) = query_param(Some(query), "since").filter(|v| !v.is_empty()) {
        where_parts.push("datetime(created_at) >= datetime(?)".to_string());
        params.push(since.to_string().into());
    }
    if let Some(until) = query_param(Some(query), "until").filter(|v| !v.is_empty()) {
        where_parts.push("datetime(created_at) <= datetime(?)".to_string());
        params.push(until.to_string().into());
    }

    let where_sql = if where_parts.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", where_parts.join(" AND "))
    };

    // 分页参数接在条件参数后面，顺序必须与占位符出现顺序一致。
    let mut page_params = params.clone();
    page_params.push(limit.into());
    page_params.push(offset.into());

    let rows = state
        .db
        .query_all(
            &format!(
                "SELECT id, user_id, username, operation, device, package, partitions, \
                        success, message, duration_ms, client_time_ms, ip, app_version, created_at \
                 FROM flash_records{where_sql} ORDER BY id DESC LIMIT ? OFFSET ?"
            ),
            page_params,
        )
        .unwrap_or_default();

    let total = state.db.count(
        &format!("SELECT COUNT(*) FROM flash_records{where_sql}"),
        params,
    );
    respond::json_ok(json!({
        "success": true,
        "data": rows,
        "total": total,
        "limit": limit,
        "offset": offset
    }))
}

/// 刷机记录的统计摘要，用于后台首页/概览。
async fn flash_records_stats(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireStaff::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let total = state.db.count("SELECT COUNT(*) FROM flash_records", vec![]);
    let failed = state.db.count("SELECT COUNT(*) FROM flash_records WHERE success = 0", vec![]);
    let today = state.db.count(
        "SELECT COUNT(*) FROM flash_records WHERE datetime(created_at) >= date('now')",
        vec![],
    );
    let users = state.db.count(
        "SELECT COUNT(DISTINCT user_id) FROM flash_records WHERE user_id IS NOT NULL",
        vec![],
    );
    // 最近 7 天按天聚合，前端画趋势用
    let daily = state
        .db
        .query_all(
            "SELECT date(created_at) AS day, COUNT(*) AS total, \
                    SUM(CASE WHEN success = 0 THEN 1 ELSE 0 END) AS failed \
             FROM flash_records WHERE datetime(created_at) >= datetime('now', '-7 days') \
             GROUP BY day ORDER BY day",
            vec![],
        )
        .unwrap_or_default();
    respond::json_ok(json!({
        "success": true,
        "data": {
            "total": total,
            "failed": failed,
            "today": today,
            "users": users,
            "daily": daily
        }
    }))
}

/// 删除一条刷机记录（后台清理用）。
async fn flash_records_delete(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = extract_path_id(req.uri().path(), "/api/v2/admin/flash-records/", None);
    let (mut parts, _body) = req.into_parts();
    // 删除是破坏性操作，只给开发者。
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let _ = state
        .db
        .run("DELETE FROM flash_records WHERE id = ?", vec![id.into()]);
    crate::db::save_db();
    respond::json_ok(json!({ "success": true }))
}

fn client_log_file(state: &AppState, file: &str) -> std::path::PathBuf {
    let name = std::path::Path::new(file)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    state.config.client_log_dir.join(name)
}

async fn client_logs_detail(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = extract_path_id(req.uri().path(), "/api/v2/admin/client-logs/", None);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的日志编号") };
    let row = state
        .db
        .query_one("SELECT * FROM client_logs WHERE id = ?", vec![id.into()])
        .ok()
        .flatten();
    let Some(row) = row else {
        return respond::err(StatusCode::NOT_FOUND, "日志不存在或已删除");
    };
    let file = row.get("file").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if file.is_empty() {
        return respond::err(StatusCode::NOT_FOUND, "日志文件缺失（可能已被清理）");
    }
    let path = client_log_file(&state, &file);
    if !path.exists() {
        return respond::err(StatusCode::NOT_FOUND, "日志文件缺失（可能已被清理）");
    }
    let envelope: Option<serde_json::Value> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let Some(envelope) = envelope else {
        return respond::err(StatusCode::INTERNAL_SERVER_ERROR, "日志文件损坏，无法解析");
    };
    let files = envelope
        .get("files")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|f| {
            let name = f.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let mut size = f.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
            let content = f.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let mut text = String::new();
            let mut binary = false;
            match base64::Engine::decode(&base64::engine::general_purpose::STANDARD, content.as_bytes()) {
                Ok(buf) => {
                    // 2026-12-22：控制台要能直接看到完整日志 —— 文本类日志无论多大都回传全文，
                    // 只有解不出 UTF-8（出现替换符）才视为二进制。
                    if size <= 0 {
                        size = buf.len() as i64;
                    }
                    text = String::from_utf8_lossy(&buf).into_owned();
                    if text.contains('\u{FFFD}') {
                        binary = true;
                        text.clear();
                    }
                }
                Err(_) => binary = true,
            }
            json!({ "name": name, "size": size, "text": text, "binary": binary })
        })
        .collect::<Vec<_>>();

    if row.get("status").and_then(|v| v.as_str()) == Some("new") {
        let _ = state.db.run("UPDATE client_logs SET status = 'viewed' WHERE id = ?", vec![id.into()]);
        crate::db::save_db();
    }
    respond::json_ok(json!({
        "success": true,
        "data": {
            "id": row.get("id"),
            "username": row.get("username"),
            "build": row.get("build"),
            "note": row.get("note"),
            "ip": row.get("ip"),
            "size": row.get("size"),
            "createdAt": row.get("created_at"),
            "meta": envelope.get("meta").filter(|m| m.is_object()).cloned().unwrap_or(json!({})),
            "files": files,
        }
    }))
}

async fn client_logs_download(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = extract_path_id(req.uri().path(), "/api/v2/admin/client-logs/", Some("/download"));
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的日志编号") };
    let row = state
        .db
        .query_one("SELECT file FROM client_logs WHERE id = ?", vec![id.into()])
        .ok()
        .flatten();
    let Some(row) = row else {
        return respond::err(StatusCode::NOT_FOUND, "日志不存在或已删除");
    };
    let file = row.get("file").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if file.is_empty() {
        return respond::err(StatusCode::NOT_FOUND, "日志不存在或已删除");
    }
    let path = client_log_file(&state, &file);
    if !path.exists() {
        return respond::err(StatusCode::NOT_FOUND, "日志文件缺失（可能已被清理）");
    }
    send_binary_file(&parts.headers, &path, &format!("kunclient-log-{}.json", id))
}

async fn client_logs_delete(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = extract_path_id(req.uri().path(), "/api/v2/admin/client-logs/", None);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的日志编号") };
    let row = state
        .db
        .query_one("SELECT file FROM client_logs WHERE id = ?", vec![id.into()])
        .ok()
        .flatten();
    let Some(row) = row else {
        return respond::err(StatusCode::NOT_FOUND, "日志不存在或已删除");
    };
    if let Some(file) = row.get("file").and_then(|v| v.as_str()) {
        if !file.is_empty() {
            let _ = std::fs::remove_file(client_log_file(&state, file));
        }
    }
    let _ = state.db.run("DELETE FROM client_logs WHERE id = ?", vec![id.into()]);
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": "已删除" }))
}

/// 批量删除客户端上传日志（仅开发者）。
///
/// 与单条删除一致：同时清理磁盘文件与数据库记录；不存在的 id 作为 missing 返回，
/// 其余存在的照常删除。采用 POST + JSON `{ "ids": [1,2,...] }`，避免代理丢弃 DELETE body。
const CLIENT_LOG_BATCH_MAX: usize = 500;

async fn client_logs_batch_delete(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let Some(items) = body.get("ids").and_then(Value::as_array) else {
        return respond::err(StatusCode::BAD_REQUEST, "请先选择要删除的日志");
    };
    if items.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请先选择要删除的日志");
    }
    let mut ids: Vec<i64> = Vec::new();
    for item in items {
        let parsed = item
            .as_i64()
            .or_else(|| item.as_str().and_then(|s| s.trim().parse::<i64>().ok()));
        let Some(id) = parsed.filter(|id| *id > 0) else {
            return respond::err(StatusCode::BAD_REQUEST, "日志编号不合法");
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.len() > CLIENT_LOG_BATCH_MAX {
        return respond::err(
            StatusCode::BAD_REQUEST,
            format!("一次最多删除 {CLIENT_LOG_BATCH_MAX} 份日志"),
        );
    }

    let mut deleted_ids: Vec<i64> = Vec::new();
    let mut missing_ids: Vec<i64> = Vec::new();
    for id in ids {
        let row = state
            .db
            .query_one("SELECT file FROM client_logs WHERE id = ?", vec![id.into()])
            .ok()
            .flatten();
        let Some(row) = row else {
            missing_ids.push(id);
            continue;
        };
        if let Some(file) = row.get("file").and_then(|v| v.as_str()) {
            if !file.is_empty() {
                let _ = std::fs::remove_file(client_log_file(&state, file));
            }
        }
        let _ = state.db.run("DELETE FROM client_logs WHERE id = ?", vec![id.into()]);
        deleted_ids.push(id);
    }
    if !deleted_ids.is_empty() {
        crate::db::save_db();
    }
    let deleted_count = deleted_ids.len();
    let message = if deleted_count > 0 {
        format!(
            "已删除 {deleted_count} 份日志{}",
            if missing_ids.is_empty() {
                String::new()
            } else {
                format!("（{} 份已不存在，已跳过）", missing_ids.len())
            }
        )
    } else {
        "所选日志已不存在".to_string()
    };
    respond::json_ok(json!({
        "success": true,
        "message": message,
        "data": {
            "deletedIds": deleted_ids,
            "deletedCount": deleted_count,
            "missingIds": missing_ids,
        }
    }))
}

// ═══════════════════════════ 申诉（仅开发者） ═══════════════════════════

async fn appeals_list(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let rows = state
        .db
        .query_all(
            "SELECT id, user_id, username, ban_reason, content, contact, status, reply, ip, created_at, handled_at FROM appeals ORDER BY id DESC LIMIT 200",
            vec![],
        )
        .unwrap_or_default();
    let data: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|mut a| {
            a["pending"] = json!(a.get("status").and_then(|v| v.as_str()) == Some("pending"));
            a
        })
        .collect();
    let pending = data.iter().filter(|a| a.get("pending").and_then(|v| v.as_bool()) == Some(true)).count();
    respond::json_ok(json!({ "success": true, "data": data, "pendingCount": pending }))
}

async fn appeals_resolve(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let id = extract_path_id(req.uri().path(), "/api/v2/admin/appeals/", Some("/resolve"));
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireDeveloper::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的申诉编号") };
    let action = body.get("action").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let reply = body.get("reply").and_then(|v| v.as_str()).unwrap_or("").chars().take(500).collect::<String>();
    if !["approve", "reject"].contains(&action.as_str()) {
        return respond::err(StatusCode::BAD_REQUEST, "action 只能是 approve 或 reject");
    }
    let appeal = state
        .db
        .query_one("SELECT * FROM appeals WHERE id = ?", vec![id.into()])
        .ok()
        .flatten();
    let Some(appeal) = appeal else {
        return respond::err(StatusCode::NOT_FOUND, "申诉不存在");
    };
    let ap_user_id = appeal.get("user_id").and_then(|v| v.as_i64()).unwrap_or(0);
    let u = auth::load_actor_by_id(&state.db, ap_user_id);

    if action == "approve" {
        // 管理员手工的永久封禁不由申诉通道解封
        if let Some(u) = &u {
            if u.get("status").and_then(|v| v.as_str()) == Some("banned") {
                return respond::err(
                    StatusCode::FORBIDDEN,
                    "该账号为管理员手工永久封禁，申诉通道不处理，请直接由管理员在用户管理里改状态",
                );
            }
        }
        let _ = state.db.run(
            "UPDATE users SET banned_until=NULL, ban_reason='', ban_level='', mid_strike=0, mid_strike_day='' WHERE id=?",
            vec![ap_user_id.into()],
        );
    }
    let _ = state.db.run(
        "UPDATE appeals SET status=?, reply=?, handled_by=?, handled_at=? WHERE id=?",
        vec![
            (if action == "approve" { "approved" } else { "rejected" }).into(),
            reply.clone().into(),
            auth.auth().id().into(),
            now_iso().into(),
            id.into(),
        ],
    );
    crate::db::save_db();
    let msg = if action == "approve" { "已通过申诉并解除封禁" } else { "已驳回申诉" };
    eprintln!("[Appeal] #{} {}（处理人 {}）", id, msg, auth.auth().username());
    if let Some(u) = &u {
        let state2 = Arc::clone(&state);
        let u2 = u.clone();
        let kind = if action == "approve" { "appeal_ok" } else { "appeal_reject" };
        let reply2 = reply.clone();
        let reason = appeal.get("ban_reason").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let until = if action == "reject" {
            u.get("banned_until").and_then(|v| v.as_str()).unwrap_or("").to_string()
        } else {
            String::new()
        };
        tokio::spawn(async move {
            let _ = mail::send_account_mail(&state2, kind, Some(&u2), &AccountMailInfo {
                reply: reply2,
                reason,
                until,
                ..Default::default()
            })
            .await;
        });
    }
    respond::json_ok(json!({ "success": true, "message": msg }))
}

async fn appeals_delete(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = extract_path_id(req.uri().path(), "/api/v2/admin/appeals/", None);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "id 不合法") };
    let appeal = state
        .db
        .query_one("SELECT id, username, status FROM appeals WHERE id = ?", vec![id.into()])
        .ok()
        .flatten();
    let Some(appeal) = appeal else {
        return respond::err(StatusCode::NOT_FOUND, "申诉不存在");
    };
    let _ = state.db.run("DELETE FROM appeals WHERE id = ?", vec![id.into()]);
    crate::db::save_db();
    eprintln!(
        "[Appeal] #{} 申诉记录已删除（{}，原状态 {}）",
        id,
        appeal.get("username").and_then(|v| v.as_str()).unwrap_or("-"),
        appeal.get("status").and_then(|v| v.as_str()).unwrap_or("")
    );
    respond::json_ok(json!({ "success": true, "message": "已删除该申诉记录" }))
}

// ═══════════════════════════ 环境检测设置（仅开发者） ═══════════════════════════

const ENV_SETTING_KEYS: [&str; 7] = [
    "env_auto_ban_enabled",
    "env_ban_high_days",
    "env_ban_mid_days",
    "env_mid_strike_threshold",
    "env_multi_instance_threshold",
    "env_breaker_accounts",
    "env_ban_mail_enabled",
];
const ENV_SETTING_DEFAULT: [(&str, &str); 7] = [
    ("env_auto_ban_enabled", "1"),
    ("env_ban_high_days", "7"),
    ("env_ban_mid_days", "3"),
    ("env_mid_strike_threshold", "3"),
    ("env_multi_instance_threshold", "3"),
    ("env_breaker_accounts", "5"),
    ("env_ban_mail_enabled", "1"),
];

async fn env_settings_get(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let mut data = serde_json::Map::new();
    for (k, def) in ENV_SETTING_DEFAULT {
        data.insert(k.to_string(), json!(crate::db::get_setting(&state.db, k, def)));
    }
    let defaults: serde_json::Map<String, serde_json::Value> =
        ENV_SETTING_DEFAULT.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
    respond::json_ok(json!({ "success": true, "data": data, "defaults": defaults }))
}

async fn env_settings_put(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let mut n = 0i64;
    let mut bad: Option<String> = None;
    for k in ENV_SETTING_KEYS {
        let Some(v) = body.get(k) else { continue };
        let v = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
        if k == "env_auto_ban_enabled" || k == "env_ban_mail_enabled" {
            if !["0", "1"].contains(&v.as_str()) {
                bad = bad.or(Some(format!("{} 只能是 0 或 1", k)));
                continue;
            }
        } else {
            let num = v.parse::<i64>().unwrap_or(-1);
            let max = if k.contains("days") { 30 } else { 20 };
            if num < 1 || num > max {
                bad = bad.or(Some(format!("{} 需在 1~{} 之间", k, max)));
                continue;
            }
        }
        crate::db::set_setting(&state.db, k, &v);
        n += 1;
    }
    if let Some(b) = bad {
        return respond::err(StatusCode::BAD_REQUEST, b);
    }
    eprintln!("[EnvSettings] 修改了 {} 项环境检测设置", n);
    respond::json_ok(json!({ "success": true, "message": format!("已保存 {} 项设置", n) }))
}

async fn unban_user(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = extract_path_id(req.uri().path(), "/api/v2/admin/users/", Some("/unban"));
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的用户 ID") };
    let u = auth::load_actor_by_id(&state.db, id);
    let Some(u) = u else {
        return respond::err(StatusCode::NOT_FOUND, "用户不存在");
    };
    if u.get("status").and_then(|v| v.as_str()) == Some("banned") {
        return respond::err(StatusCode::FORBIDDEN, "该账号是管理员手工永久封禁，请到用户管理里改状态");
    }
    let until = u.get("banned_until").and_then(|v| v.as_str()).unwrap_or("");
    if until.is_empty() || !is_time_active(until) {
        return respond::err(StatusCode::BAD_REQUEST, "该账号当前没有生效的时限封禁");
    }
    let _ = state.db.run(
        "UPDATE users SET banned_until=NULL, ban_reason='', ban_level='', mid_strike=0, mid_strike_day='' WHERE id=?",
        vec![id.into()],
    );
    crate::db::save_db();
    let username = u.get("username").and_then(|v| v.as_str()).unwrap_or("").to_string();
    eprintln!("[Unban] 账号 #{} {} 的时限封禁已解除", id, username);
    let state2 = Arc::clone(&state);
    let u2 = u.clone();
    tokio::spawn(async move {
        let _ = mail::send_account_mail(&state2, "unban", Some(&u2), &AccountMailInfo::default()).await;
    });
    respond::json_ok(json!({ "success": true, "message": "已解除时限封禁" }))
}

// ═══════════════════════════ IP 封禁（仅开发者） ═══════════════════════════

async fn banned_ips_list(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let rows = state
        .db
        .query_all(
            "SELECT ip, reason, created_by, created_at, expire_at FROM banned_ips ORDER BY created_at DESC",
            vec![],
        )
        .unwrap_or_default();
    let data: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|r| {
            let expire = r.get("expire_at").and_then(|v| v.as_str()).unwrap_or("").to_string();
            json!({
                "ip": r.get("ip"),
                "reason": r.get("reason").and_then(|v| v.as_str()).unwrap_or(""),
                "createdBy": r.get("created_by"),
                "createdAt": r.get("created_at").and_then(|v| v.as_str()).unwrap_or(""),
                "expireAt": if expire.is_empty() { Value::Null } else { json!(expire) },
                "permanent": expire.is_empty(),
                "expired": !expire.is_empty() && !is_time_active(&expire),
            })
        })
        .collect();
    respond::json_ok(json!({ "success": true, "data": data, "selfIp": ip }))
}

async fn banned_ips_add(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let self_ip = crate::auth::client_ip_from_request(&req);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireDeveloper::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let raw_ip = body.get("ip").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let Some(ip) = canonical_ip(&raw_ip) else {
        return respond::err(StatusCode::BAD_REQUEST, "请输入合法的 IPv4 或 IPv6 地址（例如 1.2.3.4 或 240e:390:1:2::1）");
    };
    if ip == self_ip && body.get("force").and_then(|v| v.as_str()) != Some("1") {
        return respond::json_status(
            StatusCode::CONFLICT,
            json!({
                "success": false,
                "code": "SELF_BAN",
                "message": format!("这个 IP（{}）正是你当前访问控制台的来源，封禁后你会立刻失去对控制台的访问，且无法在此处解封。", ip),
            }),
        );
    }
    // 夹到合理范围：超大 days 会让 days * DAY_MS 溢出、Utc::now()+Duration 直接 panic。
    let days = body.get("days").and_then(|v| v.as_i64()).unwrap_or(0).clamp(0, 3650);
    let expire_at = if days > 0 {
        Some((chrono::Utc::now() + chrono::Duration::milliseconds(days * crate::util::DAY_MS)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
    } else {
        None // NULL = 永久
    };
    let reason = body.get("reason").and_then(|v| v.as_str()).unwrap_or("").chars().take(200).collect::<String>();
    // created_by 记操作人 id
    let _ = state.db.run(
        "INSERT OR REPLACE INTO banned_ips (ip, reason, created_by, created_at, expire_at) VALUES (?, ?, ?, ?, ?)",
        vec![
            ip.clone().into(),
            reason.into(),
            auth.auth().id().into(),
            now_iso().into(),
            expire_at.clone().into(),
        ],
    );
    crate::db::save_db();
    respond::json_ok(json!({
        "success": true,
        "message": format!("{} 已封禁{}", ip, match &expire_at {
            Some(e) => format!("（至 {}）", e.chars().take(10).collect::<String>()),
            None => "（永久）".to_string(),
        }),
        "data": { "ip": ip, "expireAt": expire_at },
    }))
}

async fn banned_ips_delete(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw_ip = req.uri().path().strip_prefix("/api/v2/admin/banned-ips/").unwrap_or("").to_string();
    let decoded = percent_decode_str(&raw_ip);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let Some(ip) = canonical_ip(decoded.trim()) else {
        return respond::err(StatusCode::BAD_REQUEST, "IP 不合法");
    };
    let _ = state.db.run("DELETE FROM banned_ips WHERE ip = ?", vec![ip.clone().into()]);
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": format!("{} 已解封", ip) }))
}

// ═══════════════════════════ 系统设置（管理员） ═══════════════════════════

const ADMIN_SETTING_KEYS: [&str; 34] = [
    "login_mail_notify", "version", "download_url", "build_date", "changelog", "force_update",
    "min_client_version", "env_auto_ban_enabled", "env_ban_high_days", "env_ban_mid_days",
    "env_mid_strike_threshold", "env_multi_instance_threshold", "env_breaker_accounts",
    "env_ban_ip_hours", "env_ban_mail_enabled", "dev_alert_email", "client_log_retention_days",
    "console_bg_color", "admin_email", "feedback_notify", "paid_mode", "vip_required",
    "vip_trial_days", "vip_price_note", "subscription_enforced", "subscription_trial_days",
    "subscription_trial_enabled", "site_stage", "site_download_enabled", "internal_stage",
    "cloud_update_enabled", "announcement", "tool_expire", "member_modules",
];

async fn admin_settings_get(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let mut data = serde_json::Map::new();
    for k in ADMIN_SETTING_KEYS {
        data.insert(k.to_string(), json!(crate::db::get_setting(&state.db, k, "")));
    }
    respond::json_ok(json!({ "success": true, "data": data }))
}

/// 只有开发者（rank≥3）才能通过通用设置接口改写的键：环境检测/云端更新/版本闸门等。
const DEVELOPER_ONLY_SETTING_KEYS: [&str; 12] = [
    "min_client_version", "env_auto_ban_enabled", "env_ban_high_days", "env_ban_mid_days",
    "env_mid_strike_threshold", "env_multi_instance_threshold", "env_breaker_accounts",
    "env_ban_ip_hours", "env_ban_mail_enabled", "cloud_update_enabled", "internal_stage",
    "member_modules",
];

async fn admin_settings_put(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    // 管理员（rank 2）不能改开发者专属配置：与 /admin/env-settings 的权限口径保持一致。
    if DEVELOPER_ONLY_SETTING_KEYS.iter().any(|k| body.get(*k).is_some()) {
        if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
            return r;
        }
    }
    if let Some(admin_email) = body.get("admin_email").and_then(|v| v.as_str()) {
        if !admin_email.is_empty() && !is_valid_email_address(admin_email) {
            return respond::err(StatusCode::BAD_REQUEST, "管理员邮箱格式不正确");
        }
    }
    // 环境检测数值项与专用接口同一套校验，避免经通用设置写入越界值（如 days*DAY_MS 溢出）。
    for k in [
        "env_auto_ban_enabled", "env_ban_high_days", "env_ban_mid_days",
        "env_mid_strike_threshold", "env_multi_instance_threshold",
        "env_breaker_accounts", "env_ban_ip_hours", "env_ban_mail_enabled",
    ] {
        let Some(raw_v) = body.get(k) else { continue };
        let text = raw_v.as_str().map(str::to_string).unwrap_or_else(|| raw_v.to_string());
        if k == "env_auto_ban_enabled" || k == "env_ban_mail_enabled" {
            if !["0", "1"].contains(&text.as_str()) {
                return respond::err(StatusCode::BAD_REQUEST, format!("{k} 只能是 0 或 1"));
            }
        } else {
            let num = text.parse::<i64>().unwrap_or(-1);
            let max = if k.contains("days") { 30 } else if k.contains("hours") { 24 } else { 20 };
            if num < 1 || num > max {
                return respond::err(StatusCode::BAD_REQUEST, format!("{k} 需在 1~{max} 之间"));
            }
        }
    }
    let mut n = 0i64;
    for k in ADMIN_SETTING_KEYS {
        if let Some(v) = body.get(k) {
            let v = v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
            crate::db::set_setting(&state.db, k, &v);
            n += 1;
        }
    }
    respond::json_ok(json!({ "success": true, "message": format!("已保存 {} 项设置", n) }))
}

// ═══════════════════════════ 数据库维护（仅开发者） ═══════════════════════════

/// GET /api/v2/admin/maintenance —— 库体积 / 空闲页 / 自动整理配置与上次执行时间
async fn maintenance_status(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let stats = crate::maintenance::db_stats(&state);
    let last = crate::db::get_setting(&state.db, "last_maintenance_at", "");
    respond::json_ok(json!({
        "success": true,
        "data": {
            "db": stats,
            "autoEnabled": crate::maintenance::auto_enabled(&state),
            "intervalHours": crate::maintenance::interval_hours(&state),
            "lastRunAt": if last.is_empty() { serde_json::Value::Null } else { json!(last) },
            "envReportRetentionDays": crate::db::get_setting(&state.db, "env_report_retention_days", "90"),
        }
    }))
}

/// POST /api/v2/admin/maintenance/run —— 立即整理（body: { compact?: bool }）
///
/// `compact=false` 只清数据、不 VACUUM（库小时两者都很快，默认带 VACUUM 才真正腾空间）。
async fn maintenance_run(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let want_compact = body
        .get("compact")
        .map(|v| truthy(Some(v)))
        .unwrap_or(true);

    let state2 = Arc::clone(&state);
    let started = std::time::Instant::now();
    // VACUUM 会阻塞：放到阻塞线程池，避免卡住 tokio worker
    let result = tokio::task::spawn_blocking(move || {
        if want_compact {
            crate::maintenance::run(&state2)
        } else {
            crate::maintenance::run_sweep_only(&state2)
        }
    })
    .await;

    match result {
        Ok(rep) => respond::json_ok(json!({
            "success": true,
            "message": format!(
                "整理完成：删除 {} 行，库 {} KB → {} KB",
                rep.deleted_rows(),
                rep.bytes_before / 1024,
                rep.bytes_after / 1024
            ),
            "data": {
                "report": rep.to_json(),
                "elapsedMs": started.elapsed().as_millis() as i64,
                "db": crate::maintenance::db_stats(&state),
            }
        })),
        Err(e) => respond::err(StatusCode::INTERNAL_SERVER_ERROR, format!("整理任务异常: {}", e)),
    }
}

/// PUT /api/v2/admin/maintenance/settings —— 自动整理开关 / 间隔 / 环境数据保留天数
async fn maintenance_settings(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let mut n = 0i64;
    if let Some(v) = body.get("enabled") {
        let on = truthy(Some(v));
        crate::db::set_setting(&state.db, "auto_maintenance_enabled", if on { "1" } else { "0" });
        n += 1;
    }
    if let Some(v) = body.get("intervalHours").and_then(|v| v.as_i64()) {
        let h = v.clamp(1, 24 * 30);
        crate::db::set_setting(&state.db, "maintenance_interval_hours", &h.to_string());
        n += 1;
    }
    if let Some(v) = body.get("envReportRetentionDays").and_then(|v| v.as_i64()) {
        let d = v.clamp(1, 3650);
        crate::db::set_setting(&state.db, "env_report_retention_days", &d.to_string());
        n += 1;
    }
    if n == 0 {
        return respond::err(StatusCode::BAD_REQUEST, "没有需要更新的设置");
    }
    respond::json_ok(json!({ "success": true, "message": format!("已保存 {} 项设置", n) }))
}

// ═══════════════════════════ 推送更新 / 测试邮件 ═══════════════════════════

async fn push_update(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let version = body.get("version").and_then(|v| v.as_str()).map(str::to_string).unwrap_or_else(|| crate::db::get_setting(&state.db, "version", "1.0.4"));
    let changelog = body.get("changelog").and_then(|v| v.as_str()).map(str::to_string).unwrap_or_else(|| crate::db::get_setting(&state.db, "changelog", ""));
    let download_url = body
        .get("downloadUrl")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| mail::resolve_download_url(&state));
    if !state.mail.enabled() {
        return respond::json_ok(json!({ "success": true, "message": "邮件服务未启用，未推送任何用户", "data": { "sent": 0, "failed": 0, "total": 0 } }));
    }
    match mail::push_update_email_to_all(&state, &version, &changelog, &download_url).await {
        Ok((sent, failed, total)) => {
            if total == 0 {
                return respond::json_ok(json!({ "success": true, "message": "没有可推送的用户（均未绑定邮箱）", "data": { "sent": 0, "failed": 0, "total": 0 } }));
            }
            respond::json_ok(json!({
                "success": true,
                "message": format!("推送完成：成功 {} 个，失败 {} 个", sent, failed),
                "data": { "sent": sent, "failed": failed, "total": total },
            }))
        }
        Err(e) => respond::err(StatusCode::INTERNAL_SERVER_ERROR, e.message().to_string()),
    }
}

async fn test_email(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let admin_email = mail::get_admin_email(&state);
    let result = mail::send_code_email(&state, &admin_email, "123456", 10).await;
    match result {
        Ok(_) => respond::json_ok(json!({ "success": true, "message": "邮件发送成功（收件人=管理员邮箱）" })),
        Err(e) => {
            let status = if matches!(e, mail::MailError::Disabled) { 503 } else { 502 };
            respond::json_status(
                StatusCode::from_u16(status).unwrap(),
                json!({ "success": false, "message": e.message() }),
            )
        }
    }
}

// ═══════════════════════════ 工具 ═══════════════════════════

fn query_param<'a>(query: Option<&'a str>, key: &str) -> Option<&'a str> {
    query?.split('&').find_map(|kv| {
        let mut it = kv.splitn(2, '=');
        (it.next() == Some(key)).then(|| it.next().unwrap_or(""))
    })
}

fn extract_path_id(path: &str, prefix: &str, suffix: Option<&str>) -> Option<i64> {
    crate::routes::extract_path_id(path, prefix, suffix)
}
