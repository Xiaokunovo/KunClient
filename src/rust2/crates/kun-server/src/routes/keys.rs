//! 卡密路由（管理端 + 用户自助）。

use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::auth::{self, RequireAuth, RequireStaff};
use crate::db::Param;
use crate::respond;
use crate::routes::*;
use crate::state::AppState;
use crate::util::*;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/v2/keys", get(list_keys).post(create_keys))
        .route("/api/v2/keys/batch-delete", post(batch_delete_keys))
        .route("/api/v2/keys/{id}", put(update_key).delete(delete_key))
        .route("/api/v2/user/keys", get(my_keys))
        .route("/api/v2/user/keys/batch-delete", post(my_batch_delete_keys))
        .route("/api/v2/user/keys/{id}", put(my_update_key).delete(my_delete_key))
}

async fn list_keys(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireStaff::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let global = auth.auth().rank() >= 2;
    let base = "SELECT k.*, u.username as bound_username FROM license_keys k LEFT JOIN users u ON k.user_id = u.id ";
    let keys = if global {
        state.db.query_all(&format!("{}ORDER BY k.id DESC", base), vec![])
    } else {
        state
            .db
            .query_all(&format!("{}WHERE k.owner_id = ? ORDER BY k.id DESC", base), vec![auth.auth().id().into()])
    }
    .unwrap_or_default();
    respond::json_ok(json!({ "success": true, "data": keys, "scope": if global { "global" } else { "own" } }))
}

async fn create_keys(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireStaff::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let count = body.get("count").and_then(|v| v.as_i64()).unwrap_or(1).clamp(1, 100);
    let days = body.get("days").and_then(|v| v.as_i64()).unwrap_or(0).clamp(0, 36500);
    let expires_at = body.get("expires_at").and_then(|v| v.as_str()).map(str::to_string);
    let grant_level = normalize_vip_level(body.get("level").and_then(|v| v.as_str()).unwrap_or("vip")).to_string();
    // 卡密等级：管理员/开发者最高可签发 SVIP
    let can_svip = auth.auth().rank() >= 2;
    let requested_rank = vip_level_rank(&grant_level);
    let max_rank = if can_svip { 2 } else { 1 };
    if requested_rank > max_rank {
        return respond::err(
            StatusCode::FORBIDDEN,
            format!("权限不足：不能签发「{}」等级的卡密", vip_level_label(&grant_level)),
        );
    }
    let mut keys: Vec<String> = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let key_code = if days > 0 {
            let prefix = if grant_level == "svip" { "KUN-SVIP-" } else { "KUN-VIP-" };
            format!("{}{}-{}-{}", prefix, gen_segment(), gen_segment(), gen_segment())
        } else {
            generate_key()
        };
        let _ = state.db.run(
            "INSERT INTO license_keys (key_code, expires_at, days, owner_id, grant_level) VALUES (?, ?, ?, ?, ?)",
            vec![
                key_code.clone().into(),
                expires_at.clone().into(),
                days.into(),
                auth.auth().id().into(),
                grant_level.clone().into(),
            ],
        );
        keys.push(key_code);
    }
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": format!("生成 {} 个密钥", keys.len()), "data": keys }))
}

async fn update_key(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let id = crate::routes::users::extract_id(req.uri().path(), "/api/v2/keys/", None);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireStaff::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的卡密 ID") };
    let key = match crate::auth::guard_key(&state, auth.auth(), id) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let key_id = key.get("id").and_then(|v| v.as_i64()).unwrap_or(id);

    let mut sets: Vec<String> = Vec::new();
    let mut vals: Vec<Param> = Vec::new();
    if let Some(kc) = body.get("key_code").and_then(|v| v.as_str()) {
        let kc = kc.trim().to_uppercase();
        if !kc.is_empty() {
            let re = regex::Regex::new(r"^[A-Z0-9-]{6,64}$").unwrap();
            if !re.is_match(&kc) {
                return respond::err(StatusCode::BAD_REQUEST, "卡密格式不正确（字母/数字/连字符，6-64 位）");
            }
            let dup = state
                .db
                .query_one("SELECT id FROM license_keys WHERE key_code = ? AND id != ?", vec![kc.as_str().into(), key_id.into()])
                .ok()
                .flatten()
                .is_some();
            if dup {
                return respond::err(StatusCode::BAD_REQUEST, "卡密号已存在");
            }
            sets.push("key_code = ?".into());
            vals.push(kc.into());
        }
    }
    if let Some(status) = body.get("status").and_then(|v| v.as_str()) {
        if !["active", "disabled", "used"].contains(&status) {
            return respond::err(StatusCode::BAD_REQUEST, "状态不正确");
        }
        sets.push("status = ?".into());
        vals.push(status.into());
    }
    if let Some(exp) = body.get("expires_at") {
        match exp {
            Value::Null => sets.push("expires_at = NULL".into()),
            Value::String(s) if s.is_empty() => sets.push("expires_at = NULL".into()),
            Value::String(s) => {
                let Some(dt) = crate::util::to_date(s) else {
                    return respond::err(StatusCode::BAD_REQUEST, "过期时间格式不正确");
                };
                sets.push("expires_at = ?".into());
                vals.push(dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true).into());
            }
            _ => return respond::err(StatusCode::BAD_REQUEST, "过期时间格式不正确"),
        }
    }
    if let Some(md) = body.get("max_devices") {
        let md = md.as_i64().unwrap_or_else(|| md.as_str().and_then(|s| s.parse().ok()).unwrap_or(-1));
        if !(1..=999).contains(&md) {
            return respond::err(StatusCode::BAD_REQUEST, "设备数需为 1-999");
        }
        sets.push("max_devices = ?".into());
        vals.push(md.into());
    }
    if let Some(d) = body.get("days") {
        let d = d.as_i64().unwrap_or_else(|| d.as_str().and_then(|s| s.parse().ok()).unwrap_or(-1));
        if !(0..=36500).contains(&d) {
            return respond::err(StatusCode::BAD_REQUEST, "天数需为 0-36500");
        }
        sets.push("days = ?".into());
        vals.push(d.into());
    }
    if let Some(level) = body.get("level").and_then(|v| v.as_str()) {
        let lv = normalize_vip_level(level).to_string();
        let can_svip = auth.auth().rank() >= 2;
        if vip_level_rank(&lv) > if can_svip { 2 } else { 1 } {
            return respond::err(
                StatusCode::FORBIDDEN,
                format!("权限不足：不能把卡密设为「{}」", vip_level_label(&lv)),
            );
        }
        sets.push("grant_level = ?".into());
        vals.push(lv.into());
    }
    if let Some(uid) = body.get("user_id") {
        match uid {
            Value::Null => sets.push("user_id = NULL".into()),
            Value::String(s) if s.is_empty() => sets.push("user_id = NULL".into()),
            Value::Number(n) => {
                let Some(uid) = n.as_i64() else {
                    return respond::err(StatusCode::BAD_REQUEST, "绑定的用户不存在");
                };
                let exists = state
                    .db
                    .query_one("SELECT id FROM users WHERE id = ?", vec![uid.into()])
                    .ok()
                    .flatten()
                    .is_some();
                if !exists {
                    return respond::err(StatusCode::BAD_REQUEST, "绑定的用户不存在");
                }
                sets.push("user_id = ?".into());
                vals.push(uid.into());
            }
            _ => return respond::err(StatusCode::BAD_REQUEST, "绑定的用户不存在"),
        }
    }
    if sets.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "没有需要修改的内容");
    }
    vals.push(key_id.into());
    let sql = format!("UPDATE license_keys SET {} WHERE id = ?", sets.join(", "));
    let _ = state.db.run(&sql, vals);
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": "卡密已更新" }))
}

async fn delete_key(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = crate::routes::users::extract_id(req.uri().path(), "/api/v2/keys/", None);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireStaff::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的卡密 ID") };
    let key = match crate::auth::guard_key(&state, auth.auth(), id) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let _ = state.db.run("DELETE FROM license_keys WHERE id = ?", vec![key.get("id").cloned().unwrap_or(json!(0)).into()]);
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": "密钥删除成功" }))
}

async fn batch_delete_keys(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireStaff::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(ids) = parse_id_list(&body, "ids") else {
        return respond::err(StatusCode::BAD_REQUEST, "请选择要删除的密钥");
    };
    if ids.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请选择要删除的密钥");
    }
    let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    if auth.auth().rank() >= 2 {
        let _ = state.db.run(
            &format!("DELETE FROM license_keys WHERE id IN ({})", placeholders),
            ids.iter().map(|i| (*i).into()).collect(),
        );
    } else {
        // 员工只能删自己签发的卡密
        let mut params: Vec<Param> = vec![auth.auth().id().into()];
        params.extend(ids.iter().map(|i| (*i).into()));
        let _ = state.db.run(
            &format!("DELETE FROM license_keys WHERE owner_id = ? AND id IN ({})", placeholders),
            params,
        );
    }
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": format!("删除 {} 个密钥", ids.len()) }))
}

// ═══════════════════════════ 用户自助 ═══════════════════════════

async fn my_keys(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let keys = state
        .db
        .query_all(
            "SELECT id, key_code, status, max_devices, created_at, expires_at FROM license_keys WHERE user_id = ? ORDER BY id DESC",
            vec![auth.id().into()],
        )
        .unwrap_or_default();
    respond::json_ok(json!({ "success": true, "data": keys }))
}

fn parse_id_list(body: &Value, key: &str) -> Option<Vec<i64>> {
    let arr = body.get(key)?.as_array()?;
    Some(
        arr.iter()
            .filter_map(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .filter(|&i| i > 0)
            .collect(),
    )
}

async fn my_update_key(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let id = crate::routes::users::extract_id(req.uri().path(), "/api/v2/user/keys/", None);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的卡密 ID") };
    let status = body.get("status").and_then(|v| v.as_str()).unwrap_or("");
    if !["active", "disabled"].contains(&status) {
        return respond::err(StatusCode::BAD_REQUEST, "状态参数不正确");
    }
    let key = state
        .db
        .query_one("SELECT * FROM license_keys WHERE id = ? AND user_id = ?", vec![id.into(), auth.id().into()])
        .ok()
        .flatten();
    let Some(key) = key else {
        return respond::err(StatusCode::NOT_FOUND, "密钥不存在或不属于当前账号");
    };
    let _ = state.db.run("UPDATE license_keys SET status = ? WHERE id = ?", vec![status.into(), key.get("id").cloned().unwrap_or(json!(0)).into()]);
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": if status == "active" { "密钥已启用" } else { "密钥已停用" } }))
}

async fn my_delete_key(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = crate::routes::users::extract_id(req.uri().path(), "/api/v2/user/keys/", None);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的卡密 ID") };
    let key = state
        .db
        .query_one("SELECT * FROM license_keys WHERE id = ? AND user_id = ?", vec![id.into(), auth.id().into()])
        .ok()
        .flatten();
    let Some(key) = key else {
        return respond::err(StatusCode::NOT_FOUND, "密钥不存在或不属于当前账号");
    };
    let _ = state.db.run("DELETE FROM license_keys WHERE id = ?", vec![key.get("id").cloned().unwrap_or(json!(0)).into()]);
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": "密钥已删除" }))
}

async fn my_batch_delete_keys(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let ids = parse_id_list(&body, "ids").unwrap_or_default();
    if ids.is_empty() {
        return respond::err(StatusCode::BAD_REQUEST, "请先勾选要删除的密钥");
    }
    let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let owned = state
        .db
        .query_all(
            &format!("SELECT id FROM license_keys WHERE user_id = ? AND id IN ({})", placeholders),
            {
                let mut params: Vec<Param> = vec![auth.id().into()];
                params.extend(ids.iter().map(|i| (*i).into()));
                params
            },
        )
        .unwrap_or_default();
    if owned.is_empty() {
        return respond::err(StatusCode::NOT_FOUND, "没有可删除的密钥");
    }
    let _ = state.db.run(
        &format!("DELETE FROM license_keys WHERE user_id = ? AND id IN ({})", placeholders),
        {
            let mut params: Vec<Param> = vec![auth.id().into()];
            params.extend(ids.iter().map(|i| (*i).into()));
            params
        },
    );
    crate::db::save_db();
    respond::json_ok(json!({ "success": true, "message": format!("已删除 {} 个密钥", owned.len()) }))
}
