//! 问题反馈（用户提交 → 邮件通知管理员；管理端列表/处理/删除）。

use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, put};
use axum::Router;
use serde_json::json;

use crate::auth::{RequireAdmin, RequireAuth};
use crate::respond;
use crate::routes::*;
use crate::state::AppState;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v2/feedback", get(list_feedback).post(submit_feedback))
        .route("/api/v2/feedback/mine", get(my_feedback))
        .route("/api/v2/feedback/{id}", put(update_feedback).delete(delete_feedback))
}

async fn submit_feedback(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let category_raw = body.get("category").and_then(|v| v.as_str()).unwrap_or("bug");
    let category = if ["bug", "suggestion", "account", "other"].contains(&category_raw) { category_raw.to_string() } else { "bug".to_string() };
    let title = body.get("title").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let content = body.get("content").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let contact = body.get("contact").and_then(|v| v.as_str()).unwrap_or("").trim().chars().take(120).collect::<String>();

    if title.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请填写反馈标题");
    }
    if title.chars().count() > 60 {
        return respond::err(StatusCode::BAD_REQUEST, "标题最多 60 个字");
    }
    if content.chars().count() < 5 {
        return respond::err(StatusCode::BAD_REQUEST, "请把问题描述得再详细一点（至少 5 个字）");
    }
    if content.chars().count() > 2000 {
        return respond::err(StatusCode::BAD_REQUEST, "描述最多 2000 个字");
    }
    // 60 秒一条
    let recent = state.db.query_one(
        "SELECT id FROM feedback WHERE user_id = ? AND created_at > datetime('now', '-60 seconds') ORDER BY id DESC LIMIT 1",
        vec![auth.id().into()],
    ).ok().flatten();
    if recent.is_some() {
        return respond::err(StatusCode::TOO_MANY_REQUESTS, "提交太频繁了，请 60 秒后再试");
    }
    let user = state
        .db
        .query_one("SELECT username, email FROM users WHERE id = ?", vec![auth.id().into()])
        .ok()
        .flatten();
    let username = user.as_ref().and_then(|u| u.get("username").and_then(|v| v.as_str()).map(str::to_string)).unwrap_or_else(|| auth.username());
    let email = user.as_ref().and_then(|u| u.get("email")).and_then(|v| v.as_str()).map(str::to_string).unwrap_or_default();
    let insert = state.db.run_and_rowid(
        "INSERT INTO feedback (user_id, username, email, category, title, content, contact) VALUES (?, ?, ?, ?, ?, ?, ?)",
        vec![auth.id().into(), username.into(), email.into(), category.into(), title.clone().into(), content.into(), contact.into()],
    );
    let fb_id = match insert {
        Ok(id) => id,
        Err(e) => {
            eprintln!("[feedback] 插入失败: {}", e);
            return respond::err(StatusCode::INTERNAL_SERVER_ERROR, "服务器内部错误");
        }
    };
    let fb = state.db.query_one("SELECT * FROM feedback WHERE id = ?", vec![fb_id.into()]).ok().flatten().unwrap_or(json!({ "id": fb_id }));
    crate::db::save_db();
    log_usage(&state, auth.id(), &auth.username(), "问题反馈", &format!("#{} {}", fb_id, title));

    let mut mailed = false;
    if crate::db::get_setting(&state.db, "feedback_notify", "1") == "1" {
        if state.mail.enabled() {
            match crate::mail::send_feedback_email(&state, &fb).await {
                Ok(_) => mailed = true,
                Err(e) => eprintln!("[反馈邮件] 发送失败: {}", e.message()),
            }
        } else {
            eprintln!("[Email] 邮件已禁用(config.local.json mail.enabled=false)，跳过反馈通知");
        }
    }
    respond::json_ok(json!({
        "success": true,
        "message": if mailed {
            format!("反馈已提交（编号 #{}），已发送到管理员邮箱", fb_id)
        } else {
            format!("反馈已提交（编号 #{}），管理员可在控制台查看", fb_id)
        },
        "data": { "id": fb_id, "mailed": mailed, "adminEmail": crate::mail::get_admin_email(&state) },
    }))
}

async fn my_feedback(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let rows = state
        .db
        .query_all(
            "SELECT id, category, title, content, status, reply, created_at FROM feedback WHERE user_id = ? ORDER BY id DESC LIMIT 50",
            vec![auth.id().into()],
        )
        .unwrap_or_default();
    respond::json_ok(json!({ "success": true, "data": rows }))
}

async fn list_feedback(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (parts, _body) = req.into_parts();
    let mut limit: i64 = 100;
    let mut status: Option<String> = None;
    if let Some(q) = parts.uri.query() {
        for kv in q.split('&') {
            let mut it = kv.splitn(2, '=');
            let k = it.next().unwrap_or("");
            let v = it.next().unwrap_or("");
            match k {
                "limit" => limit = v.parse().unwrap_or(100).clamp(1, 300),
                "status" => {
                    if !v.is_empty() {
                        status = Some(url_decode(v))
                    }
                }
                _ => {}
            }
        }
    }
    let mut parts = parts;
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let limit = limit.clamp(1, 300);
    let data = match &status {
        Some(s) => state
            .db
            .query_all("SELECT * FROM feedback WHERE status = ? ORDER BY id DESC LIMIT ?", vec![s.clone().into(), limit.into()])
            .unwrap_or_default(),
        None => state
            .db
            .query_all("SELECT * FROM feedback ORDER BY id DESC LIMIT ?", vec![limit.into()])
            .unwrap_or_default(),
    };
    let open_count = state.db.count("SELECT COUNT(*) AS cnt FROM feedback WHERE status = 'open'", vec![]);
    respond::json_ok(json!({ "success": true, "data": data, "openCount": open_count }))
}

fn url_decode(s: &str) -> String {
    percent_decode(s.as_bytes())
}

fn percent_decode(bytes: &[u8]) -> String {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn update_feedback(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let id = crate::routes::users::extract_id(req.uri().path(), "/api/v2/feedback/", None);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的反馈 ID") };
    let mut sets: Vec<String> = Vec::new();
    let mut vals: Vec<crate::db::Param> = Vec::new();
    if let Some(status) = body.get("status") {
        if let Some(s) = status.as_str() {
            sets.push("status = ?".into());
            vals.push(s.into());
        }
    }
    if let Some(reply) = body.get("reply") {
        if let Some(s) = reply.as_str() {
            sets.push("reply = ?".into());
            vals.push(s.chars().take(2000).collect::<String>().into());
        }
    }
    if sets.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "没有需要更新的内容");
    }
    sets.push("updated_at = datetime('now')".into());
    vals.push(id.into());
    let _ = state.db.run(&format!("UPDATE feedback SET {} WHERE id = ?", sets.join(", ")), vals);
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": "反馈已更新" }))
}

async fn delete_feedback(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = crate::routes::users::extract_id(req.uri().path(), "/api/v2/feedback/", None);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的反馈 ID") };
    let _ = state.db.run("DELETE FROM feedback WHERE id = ?", vec![id.into()]);
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": "反馈已删除" }))
}
