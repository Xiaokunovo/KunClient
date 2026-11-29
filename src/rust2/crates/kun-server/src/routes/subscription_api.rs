//! 订阅系统路由（用户端 / 支付页 / 管理端 / afdian webhook）。
//! 全部路由注册在 `/api` 404 之前；支付页 /pay/:token 是页面路由，公开访问。

use std::sync::Arc;

use axum::extract::{FromRequestParts, Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};

use crate::auth::{RequireAdmin, RequireAuth, RequireDeveloper};
use crate::respond;
use crate::routes::*;
use crate::state::AppState;
use crate::subscription::*;
use crate::util::{now_iso, to_date, DAY_MS, FOREVER_DAYS};

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        // 用户端
        .route("/api/v2/subscription/plans", get(plans_list))
        .route("/api/v2/subscription/me", get(subscription_me))
        .route("/api/v2/subscription/orders", get(subscription_orders).post(create_order))
        .route("/api/v2/subscription/orders/{id}", get(subscription_order_detail))
        .route("/api/v2/subscription/redeem", post(redeem))
        .route("/api/v2/subscription/trial", post(trial))
        // 支付页（公开；token 即凭证）
        .route("/pay/{token}", get(pay_page))
        .route("/api/v2/pay/{token}/sandbox", post(sandbox_confirm))
        // 管理端
        .route("/api/v2/admin/subscription/stats", get(admin_stats))
        .route("/api/v2/admin/subscription/orders", get(admin_orders))
        .route("/api/v2/admin/subscription/orders/batch-delete", post(admin_orders_batch_delete))
        .route("/api/v2/admin/subscription/orders/{id}", delete(admin_order_delete))
        .route("/api/v2/admin/subscription/orders/{id}/pay", post(admin_order_pay))
        .route("/api/v2/admin/subscription/grant", post(admin_grant))
        .route("/api/v2/admin/subscription/user", get(admin_user))
        .route("/api/v2/admin/subscription/set-period", post(admin_set_period))
        .route("/api/v2/admin/subscription/revoke", post(admin_revoke))
        .route("/api/v2/admin/subscription/plans", get(admin_plans).put(admin_plans_bulk_update))
        .route("/api/v2/admin/subscription/plans/{code}", get(admin_plan_detail).put(admin_plan_update))
        .route("/api/v2/admin/subscription/redeem-codes", get(admin_redeem_codes).post(admin_redeem_create))
        .route("/api/v2/admin/subscription/redeem-codes/batch-delete", post(admin_redeem_batch_delete))
        .route("/api/v2/admin/subscription/redeem-codes/{id}", put(admin_redeem_update).delete(admin_redeem_delete))
        // afdian
        .route("/api/v2/afdian/webhook", post(afdian_webhook))
}

// ═══════════════════════════ 用户端 ═══════════════════════════

async fn plans_list(State(state): State<Arc<AppState>>, _req: Request) -> Response {
    let plans = state
        .db
        .query_all("SELECT * FROM subscription_plans ORDER BY sort ASC, code ASC", vec![])
        .unwrap_or_default()
        .into_iter()
        .filter(plan_saleable)
        .map(|p| plan_public(&p))
        .filter(|p| p.get("durationDays").and_then(|v| v.as_i64()).unwrap_or(0) > 0)
        .collect::<Vec<_>>();
    respond::json_ok(json!({
        "success": true,
        "data": plans,
        "meta": { "sandbox": sandbox_allowed(&state), "paymentMethods": payment_methods(&state) },
    }))
}

async fn subscription_me(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let user = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![auth.id().into()])
        .ok()
        .flatten();
    let Some(user) = user else {
        return respond::err(StatusCode::NOT_FOUND, "用户不存在");
    };
    respond::json_ok(json!({ "success": true, "data": crate::subscription::entitlement_of(&state, &user) }))
}

async fn subscription_orders(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (parts, _body) = req.into_parts();
    let limit = query_param(parts.uri.query(), "limit")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(20)
        .clamp(1, 100);
    let mut parts = parts;
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    close_expired_orders(&state);
    let rows = state
        .db
        .query_all(
            "SELECT * FROM subscription_orders WHERE user_id = ? ORDER BY id DESC LIMIT ?",
            vec![auth.id().into(), limit.into()],
        )
        .unwrap_or_default();
    let data: Vec<Value> = rows.iter().map(|r| order_public(&state, r)).collect();
    respond::json_ok(json!({ "success": true, "data": data }))
}

async fn subscription_order_detail(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = extract_path_id(req.uri().path(), "/api/v2/subscription/orders/", None);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    close_expired_orders(&state);
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的订单编号") };
    let row = state
        .db
        .query_one("SELECT * FROM subscription_orders WHERE id = ? AND user_id = ?", vec![id.into(), auth.id().into()])
        .ok()
        .flatten();
    let Some(row) = row else {
        return respond::json_status(
            StatusCode::NOT_FOUND,
            json!({ "success": false, "code": "ORDER_NOT_FOUND", "message": "订单不存在" }),
        );
    };
    let mut out = order_public(&state, &row);
    if row.get("status").and_then(|v| v.as_str()) == Some("closed") {
        out["code"] = json!("ORDER_EXPIRED");
    }
    respond::json_ok(json!({ "success": true, "data": out }))
}

async fn create_order(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    if !state.limiters.order.hit(&ip) {
        return respond::rate_limited(600);
    }
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    if !subscription_enabled(&state) {
        return respond::json_status(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "success": false, "code": "PAYMENT_DISABLED", "message": "订阅系统当前未启用" }),
        );
    }
    let pm = payment_methods(&state);
    let real_enabled = pm["wechat"].as_bool().unwrap_or(false)
        || pm["alipay"].as_bool().unwrap_or(false)
        || pm["afdian"].as_bool().unwrap_or(false);
    if !pm["sandbox"].as_bool().unwrap_or(false) && !real_enabled {
        return respond::json_status(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "success": false, "code": "PAYMENT_DISABLED", "message": "支付通道暂未开放，请联系管理员线下开通" }),
        );
    }
    let provider_raw = body
        .get("provider")
        .or_else(|| body.get("payProvider"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let effective_provider = if provider_raw.is_empty() { default_provider(&state) } else { provider_raw };
    if !provider_usable(&state, &effective_provider) {
        return respond::json_status(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({ "success": false, "code": "PAYMENT_DISABLED", "message": "支付通道未启用（沙箱已关闭 / 所选渠道未开放）" }),
        );
    }
    let plan_code = body
        .get("planCode")
        .or_else(|| body.get("plan_code"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let plan = plan_row(&state, &plan_code);
    let Some(plan) = plan else {
        return respond::json_status(
            StatusCode::NOT_FOUND,
            json!({ "success": false, "code": "PLAN_NOT_FOUND", "message": "套餐不存在" }),
        );
    };
    if !plan_saleable(&plan) {
        return respond::json_status(
            StatusCode::NOT_FOUND,
            json!({ "success": false, "code": "PLAN_NOT_ON_SALE", "message": "该套餐暂不发售" }),
        );
    }
    close_expired_orders(&state);
    let ts = now_iso();
    let expires_at = (chrono::Utc::now() + chrono::Duration::minutes(order_ttl_minutes(&state)))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let pay_token = random_token(32);
    let order_no = new_order_no();
    let meta = json!({
        "planName": plan.get("name"),
        "durationDays": plan.get("duration_days").and_then(|v| v.as_i64()).unwrap_or(30),
        "priceCents": plan.get("price_cents").and_then(|v| v.as_i64()).unwrap_or(0),
        "custom_order_id": order_no,
    })
    .to_string();
    let _ = state.db.run(
        "INSERT INTO subscription_orders (order_no, user_id, plan_code, amount_cents, currency, status, provider, pay_token, pay_token_expires_at, created_at, meta) VALUES (?, ?, ?, ?, ?, 'pending', ?, ?, ?, ?, ?)",
        vec![
            order_no.clone().into(),
            auth.id().into(),
            plan_code.into(),
            plan.get("price_cents").and_then(|v| v.as_i64()).unwrap_or(0).into(),
            state.config.payment.currency.clone().into(),
            effective_provider.into(),
            pay_token.into(),
            expires_at.into(),
            ts.into(),
            meta.into(),
        ],
    );
    let row = state
        .db
        .query_one("SELECT * FROM subscription_orders WHERE order_no = ?", vec![order_no.into()])
        .ok()
        .flatten()
        .unwrap_or(json!({}));
    crate::db::save_db();
    let mut data = order_public(&state, &row);
    let pay_url = format!("{}/pay/{}", state.config.public_url.trim_end_matches('/'), row.get("pay_token").and_then(|v| v.as_str()).unwrap_or(""));
    data["payUrl"] = json!(pay_url);
    respond::json_ok(json!({ "success": true, "message": "订单已创建，请完成支付", "data": data }))
}

fn random_token(bytes: usize) -> String {
    crate::util::random_hex(bytes)
}

async fn redeem(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    if !state.limiters.redeem.hit(&format!("u:{}", auth.id())) {
        return respond::json_status(
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "success": false, "code": "RATE_LIMITED", "message": "兑换操作过于频繁，请稍后再试" }),
        );
    }
    let raw_code = body.get("code").and_then(|v| v.as_str()).unwrap_or("").trim().to_uppercase();
    if raw_code.is_empty() {
        return respond::json_status(
            StatusCode::BAD_REQUEST,
            json!({ "success": false, "code": "CODE_INVALID", "message": "请输入兑换码" }),
        );
    }
    let hash = {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(raw_code.as_bytes()))
    };
    let row = state
        .db
        .query_one("SELECT * FROM redeem_codes WHERE code_hash = ?", vec![hash.into()])
        .ok()
        .flatten();
    let Some(row) = row else {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "code": "CODE_INVALID", "message": "兑换码无效" }));
    };
    let status = row.get("status").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if status == "disabled" {
        return respond::json_status(StatusCode::FORBIDDEN, json!({ "success": false, "code": "CODE_DISABLED", "message": "兑换码已被停用" }));
    }
    let used_count = row.get("used_count").and_then(|v| v.as_i64()).unwrap_or(0);
    let max_uses = row.get("max_uses").and_then(|v| v.as_i64()).unwrap_or(1);
    if status == "used" || used_count >= max_uses {
        return respond::json_status(StatusCode::CONFLICT, json!({ "success": false, "code": "CODE_USED", "message": "兑换码已被使用" }));
    }
    if let Some(exp) = row.get("expires_at").and_then(|v| v.as_str()) {
        if !exp.is_empty() && to_date(exp).map(|d| d < chrono::Utc::now()).unwrap_or(false) {
            return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "CODE_INVALID", "message": "兑换码已过期" }));
        }
    }
    let row_id = row.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let plan_code = row.get("plan_code").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let plan = if plan_code.is_empty() { None } else { plan_row(&state, &plan_code) };
    let days = {
        let from_row = row.get("duration_days").and_then(|v| v.as_i64()).unwrap_or(0);
        let from_plan = plan.as_ref().and_then(|p| p.get("duration_days").and_then(|v| v.as_i64())).unwrap_or(0);
        clamp(if from_row > 0 { from_row } else { from_plan }, 1, 36500)
    };
    let next_uses = used_count + 1;
    let now_used = next_uses >= max_uses;
    let _ = state.db.run(
        "UPDATE redeem_codes SET used_count = ?, status = ?, used_by = ?, used_at = ? WHERE id = ? AND status = 'active' AND used_count = ?",
        vec![
            next_uses.into(),
            (if now_used { "used" } else { "active" }).into(),
            auth.id().into(),
            now_iso().into(),
            row_id.into(),
            used_count.into(),
        ],
    );
    // 条件更新失败（并发抢兑）→ 已被使用
    let check = state
        .db
        .query_one("SELECT used_count FROM redeem_codes WHERE id = ?", vec![row_id.into()])
        .ok()
        .flatten();
    if check.as_ref().and_then(|r| r.get("used_count").and_then(|v| v.as_i64())) != Some(next_uses) {
        return respond::json_status(StatusCode::CONFLICT, json!({ "success": false, "code": "CODE_USED", "message": "兑换码已被使用" }));
    }
    let prefix = row.get("code_prefix").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let (subscription, days_granted, _permanent) = activate(
        &state,
        auth.id(),
        &ActivateOpts {
            days,
            plan_code: Some(if plan_code.is_empty() { "redeem".to_string() } else { plan_code.clone() }),
            source: Some("redeem".to_string()),
            source_id: Some(row_id),
            event_kind: Some("redeem".to_string()),
            note: Some(format!("兑换码 {}", prefix)),
            ..Default::default()
        },
    );
    add_event(
        &state.db,
        auth.id(),
        None,
        "redeem",
        &json!({ "codeId": row_id, "codePrefix": prefix, "days": days }),
    );
    crate::db::save_db();
    let fresh = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![auth.id().into()])
        .ok()
        .flatten()
        .unwrap_or(json!({}));
    respond::json_ok(json!({
        "success": true,
        "message": format!("兑换成功，已增加 {} 天订阅", days),
        "data": {
            "days": days,
            "planCode": if plan_code.is_empty() { "redeem" } else { &plan_code },
            "subscription": subscription,
            "entitlement": crate::subscription::entitlement_of(&state, &fresh),
        },
    }))
}

async fn trial(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    if !state.limiters.trial.hit(&ip) {
        return respond::rate_limited(600);
    }
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAuth::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    if !trial_enabled(&state) {
        return respond::json_status(
            StatusCode::FORBIDDEN,
            json!({ "success": false, "code": "TRIAL_NOT_ELIGIBLE", "message": "当前暂不开放试用" }),
        );
    }
    let user = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![auth.id().into()])
        .ok()
        .flatten();
    let Some(user) = user else {
        return respond::err(StatusCode::NOT_FOUND, "用户不存在");
    };
    if user.get("trial_used_at").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false) {
        return respond::json_status(
            StatusCode::CONFLICT,
            json!({ "success": false, "code": "TRIAL_ALREADY_USED", "message": "试用已领取过，每个账号仅限一次" }),
        );
    }
    let days = trial_days(&state);
    if days <= 0 {
        return respond::json_status(
            StatusCode::FORBIDDEN,
            json!({ "success": false, "code": "TRIAL_NOT_ELIGIBLE", "message": "试用天数未配置" }),
        );
    }
    if active_sub_row(&state, auth.id()).is_some()
        || crate::util::is_vip_active(user.get("vip_expire_at").and_then(|v| v.as_str()))
        || ever_paid_subscription(&state, auth.id())
    {
        return respond::json_status(
            StatusCode::CONFLICT,
            json!({ "success": false, "code": "TRIAL_NOT_ELIGIBLE", "message": "已有过付费订阅，不能领取试用" }),
        );
    }
    let _ = state.db.run(
        "UPDATE users SET trial_used_at = ? WHERE id = ? AND trial_used_at IS NULL",
        vec![now_iso().into(), auth.id().into()],
    );
    let applied = state
        .db
        .query_one("SELECT trial_used_at FROM users WHERE id = ?", vec![auth.id().into()])
        .ok()
        .flatten();
    if applied.as_ref().and_then(|r| r.get("trial_used_at")).and_then(|v| v.as_str()).map(|s| s.is_empty()).unwrap_or(true) {
        return respond::json_status(
            StatusCode::CONFLICT,
            json!({ "success": false, "code": "TRIAL_ALREADY_USED", "message": "试用已领取过，每个账号仅限一次" }),
        );
    }
    let (subscription, days_granted, _permanent) = activate(
        &state,
        auth.id(),
        &ActivateOpts {
            days,
            plan_code: Some("trial".to_string()),
            source: Some("trial".to_string()),
            status: Some("trialing".to_string()),
            event_kind: Some("trial".to_string()),
            note: Some(format!("试用 {} 天", days)),
            ..Default::default()
        },
    );
    add_event(&state.db, auth.id(), None, "trial", &json!({ "days": days }));
    crate::db::save_db();
    let fresh = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![auth.id().into()])
        .ok()
        .flatten()
        .unwrap_or(json!({}));
    respond::json_ok(json!({
        "success": true,
        "message": format!("已开通 {} 天免费试用", days),
        "data": {
            "days": days,
            "subscription": subscription,
            "entitlement": crate::subscription::entitlement_of(&state, &fresh),
        },
    }))
}

// ═══════════════════════════ 支付页（公开） ═══════════════════════════

async fn pay_page(State(state): State<Arc<AppState>>, req: Request) -> Response {
    close_expired_orders(&state);
    let token = req.uri().path().strip_prefix("/pay/").unwrap_or("").to_string();
    let token = percent_decode_str(&token);
    let Some(row) = order_by_token(&state, &token) else {
        return html_response(
            StatusCode::NOT_FOUND,
            render_message_page("订单不存在", "支付链接无效或已失效，请回到控制台重新下单。"),
        );
    };
    html_response(StatusCode::OK, render_pay_page(&state, &row, sandbox_allowed(&state)))
}

async fn sandbox_confirm(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let ip = crate::auth::client_ip_from_request(&req);
    if !state.limiters.pay_confirm.hit(&ip) {
        return respond::rate_limited(600);
    }
    if !sandbox_allowed(&state) {
        return respond::json_status(
            StatusCode::FORBIDDEN,
            json!({ "success": false, "code": "PAYMENT_DISABLED", "message": "沙箱支付未启用" }),
        );
    }
    close_expired_orders(&state);
    let token = req.uri().path().strip_prefix("/api/v2/pay/").unwrap_or("").strip_suffix("/sandbox").unwrap_or("").to_string();
    let token = percent_decode_str(&token);
    let Some(row) = order_by_token(&state, &token) else {
        return respond::json_status(
            StatusCode::NOT_FOUND,
            json!({ "success": false, "code": "ORDER_NOT_FOUND", "message": "订单不存在" }),
        );
    };
    if row.get("status").and_then(|v| v.as_str()) == Some("paid") {
        return respond::json_status(
            StatusCode::CONFLICT,
            json!({ "success": false, "code": "ORDER_ALREADY_PAID", "message": "订单已支付，请勿重复提交" }),
        );
    }
    let pending = row.get("status").and_then(|v| v.as_str()) == Some("pending");
    let not_expired = row
        .get("pay_token_expires_at")
        .and_then(|v| v.as_str())
        .and_then(to_date)
        .map(|d| d > chrono::Utc::now())
        .unwrap_or(false);
    if !pending || !not_expired {
        if pending {
            let _ = state.db.run(
                "UPDATE subscription_orders SET status = 'closed', closed_at = ? WHERE id = ?",
                vec![now_iso().into(), row.get("id").cloned().unwrap_or(json!(0)).into()],
            );
            crate::db::save_db();
        }
        return respond::json_status(
            StatusCode::GONE,
            json!({ "success": false, "code": "ORDER_EXPIRED", "message": "订单已过期，请重新下单" }),
        );
    }
    if row.get("provider").and_then(|v| v.as_str()) != Some("sandbox") {
        return respond::json_status(
            StatusCode::FORBIDDEN,
            json!({ "success": false, "code": "PAYMENT_DISABLED", "message": "该订单不是沙箱订单" }),
        );
    }
    let txn = format!("SBOX{}", crate::util::random_hex(6).to_uppercase());
    let result = mark_order_paid(&state, &row, "sandbox", Some(&txn), None);
    let user = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![row.get("user_id").cloned().unwrap_or(json!(0)).into()])
        .ok()
        .flatten();
    let order_out = result.get("order").map(|o| order_public(&state, o)).unwrap_or_else(|| order_public(&state, &row));
    let subscription = result.get("activation").and_then(|a| a.get("subscription")).cloned().unwrap_or(Value::Null);
    let entitlement = user.as_ref().map(|u| crate::subscription::entitlement_of(&state, u));
    respond::json_ok(json!({
        "success": true,
        "message": "沙箱支付成功，订阅已开通",
        "data": {
            "order": order_out,
            "subscription": subscription,
            "entitlement": entitlement,
        },
    }))
}

fn html_response(status: StatusCode, html: String) -> Response {
    (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response()
}

fn escape_html(s: &str) -> String {
    crate::util::html_escape(s)
}

fn render_message_page(title: &str, desc: &str) -> String {
    format!(
        r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{} · KunClient</title>
<style>body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#0f1420;color:#e8ecf6;font:14px/1.7 system-ui,-apple-system,"Segoe UI",sans-serif}}
.card{{max-width:420px;padding:36px 32px;border-radius:18px;background:#171d2c;border:1px solid #263044;text-align:center}}
h1{{font-size:20px;margin:0 0 12px}}p{{color:#9aa6bd;margin:0}}a{{color:#5ab0ff;text-decoration:none}}</style>
</head><body><div class="card"><h1>{}</h1><p>{}</p>
<p style="margin-top:22px"><a href="/console">返回用户控制台</a></p></div></body></html>"#,
        escape_html(title),
        escape_html(title),
        escape_html(desc)
    )
}

fn render_pay_page(state: &AppState, row: &Value, sandbox: bool) -> String {
    let plan = plan_row(state, row.get("plan_code").and_then(|v| v.as_str()).unwrap_or(""));
    let plan_name = plan
        .as_ref()
        .and_then(|p| p.get("name").and_then(|v| v.as_str()))
        .map(str::to_string)
        .or_else(|| source_plan_name(row.get("plan_code").and_then(|v| v.as_str()).unwrap_or("")).map(str::to_string))
        .unwrap_or_else(|| row.get("plan_code").and_then(|v| v.as_str()).unwrap_or("").to_string());
    let amount = format!("{:.2}", row.get("amount_cents").and_then(|v| v.as_i64()).unwrap_or(0) as f64 / 100.0);
    let paid = row.get("status").and_then(|v| v.as_str()) == Some("paid");
    let closed = matches!(row.get("status").and_then(|v| v.as_str()), Some("closed") | Some("refunded"));
    let expire_at = row.get("pay_token_expires_at").and_then(|v| v.as_str()).map(iso_or_null_string).unwrap_or_else(now_iso);
    let can_sandbox = sandbox && row.get("status").and_then(|v| v.as_str()) == Some("pending") && row.get("provider").and_then(|v| v.as_str()) == Some("sandbox");
    let is_afdian = row.get("provider").and_then(|v| v.as_str()) == Some("afdian");
    let campaign = afdian_campaign_url(state);
    let order_no = row.get("order_no").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let afdian_href = format!(
        "{}{}",
        campaign,
        if order_no.is_empty() {
            String::new()
        } else {
            format!("?custom_order_id={}", percent_encode_str(&order_no))
        }
    );
    let currency = row.get("currency").and_then(|v| v.as_str()).unwrap_or("CNY");
    let token_json = serde_json::to_string(row.get("pay_token").and_then(|v| v.as_str()).unwrap_or("")).unwrap_or("\"\"".to_string());
    let expire_json = serde_json::to_string(&expire_at).unwrap_or("\"\"".to_string());
    let paid_at_row = if paid {
        row.get("paid_at").and_then(|v| v.as_str()).map(|s| s.replace('T', " ").chars().take(19).collect::<String>() + " UTC").map(|t| format!(r#"<div class="row"><span class="k">支付时间</span><span class="v">{}</span></div>"#, escape_html(&t))).unwrap_or_default()
    } else {
        String::new()
    };
    let badge = if paid {
        r#"<span class="badge">已支付</span>"#
    } else if closed {
        r#"<span class="badge closed">已关闭</span>"#
    } else {
        r#"<span class="badge">待支付</span>"#
    };
    let action_html = if can_sandbox {
        r#"<button id="payBtn">完成沙箱支付</button>
        <div class="note">当前为沙箱测试环境，点击按钮模拟支付成功，不会产生真实扣款。</div>"#.to_string()
    } else if is_afdian && row.get("status").and_then(|v| v.as_str()) == Some("pending") {
        format!(
            r#"<a id="payBtn" class="payAfdianBtn" href="{}" target="_blank" rel="noopener">前往爱发电（Afdian）项目完成支付</a>
            <div class="note">当前通过爱发电（Afdian）众筹支付：点击上方按钮前往项目页付款；付款成功后由管理员在后台对该订单确认支付，订阅将自动开通。</div>"#,
            escape_html(&afdian_href)
        )
    } else if paid {
        r#"<div class="ok">订阅已开通，可关闭本页回到控制台查看。</div>"#.to_string()
    } else {
        r#"<div class="note">该订单当前不可支付，请回到控制台重新下单。</div>"#.to_string()
    };
    let countdown_row = if !paid && !closed {
        r#"<div class="row"><span class="k">剩余时间</span><span class="v" id="countdown">--</span></div>"#.to_string()
    } else {
        String::new()
    };
    format!(
        r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>订阅支付 · KunClient</title>
<style>
  :root{{color-scheme:dark}}
  body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;padding:24px;box-sizing:border-box;
    background:radial-gradient(1200px 600px at 50% -10%,#1d2a44,#0f1420 60%);color:#e8ecf6;
    font:14px/1.7 system-ui,-apple-system,"Segoe UI","Microsoft YaHei",sans-serif}}
  .card{{width:100%;max-width:440px;padding:32px;border-radius:20px;background:#171d2c;border:1px solid #263044;
    box-shadow:0 24px 60px rgba(0,0,0,.35)}}
  .kicker{{font-size:12px;letter-spacing:.16em;color:#5ab0ff;text-transform:uppercase}}
  h1{{font-size:22px;margin:6px 0 18px}}
  .row{{display:flex;justify-content:space-between;gap:16px;padding:10px 0;border-bottom:1px dashed #263044}}
  .row:last-of-type{{border-bottom:0}}
  .k{{color:#9aa6bd}}.v{{font-weight:600;word-break:break-all;text-align:right}}
  .amount{{font-size:34px;font-weight:800;color:#fff;margin:14px 0 4px}}
  .amount small{{font-size:16px;font-weight:500;color:#9aa6bd}}
  .badge{{display:inline-block;padding:2px 10px;border-radius:999px;font-size:12px;background:#1e3a2b;color:#6ee7a8}}
  .badge.closed{{background:#3a2b1e;color:#f6b45b}}
  button{{width:100%;margin-top:22px;padding:13px;border:0;border-radius:12px;background:#2f81f7;color:#fff;
    font-size:15px;font-weight:700;cursor:pointer}}
  button:disabled{{opacity:.45;cursor:not-allowed}}
  a#payBtn, a.payAfdianBtn{{display:block;width:100%;margin-top:22px;padding:13px;border:0;border-radius:12px;background:#2f81f7;color:#fff;
    font-size:15px;font-weight:700;cursor:pointer;text-align:center;text-decoration:none;line-height:1.4}}
  .note{{margin-top:14px;font-size:12px;color:#7d8aa3;text-align:center}}
  .err{{margin-top:12px;color:#ff7b72;font-size:13px;text-align:center;min-height:18px}}
  .ok{{margin-top:12px;color:#6ee7a8;font-size:13px;text-align:center;min-height:18px}}
  a{{color:#5ab0ff}}
</style></head><body><div class="card">
  <div class="kicker">KunClient 订阅</div>
  <h1>{}</h1>
  <div class="amount">￥{} <small>{}</small></div>
  <div>{}</div>
  <div style="margin-top:18px">
    <div class="row"><span class="k">订单号</span><span class="v">{}</span></div>
    <div class="row"><span class="k">套餐</span><span class="v">{}</span></div>
    {}
    {}
  </div>
  {}
  <div class="err" id="err"></div>
  <div class="note"><a href="/console">返回控制台</a></div>
</div>
<script>
(function(){{
  var token = {};
  var expireMs = new Date({}).getTime();
  var cEl = document.getElementById('countdown');
  function tick(){{
    if(!cEl) return;
    var left = Math.max(0, expireMs - Date.now());
    var m = Math.floor(left/60000), s = Math.floor(left%60000/1000);
    cEl.textContent = left > 0 ? (m + ' 分 ' + (s<10?'0':'') + s + ' 秒') : '已过期';
  }}
  tick(); if(cEl) setInterval(tick, 1000);
  var btn = document.getElementById('payBtn');
  if(!btn) return;
  if (btn.tagName === 'A') {{ return; }}
  btn.addEventListener('click', async function(){{
    btn.disabled = true;
    var errEl = document.getElementById('err');
    errEl.textContent = '';
    try {{
      var res = await fetch('/api/v2/pay/' + encodeURIComponent(token) + '/sandbox', {{
        method: 'POST', headers: {{'Content-Type': 'application/json'}}, body: '{{}}'
      }});
      var j = await res.json().catch(function(){{ return {{}}; }});
      if (res.ok && j.success) {{ location.reload(); return; }}
      errEl.textContent = j.message || ('支付失败（' + res.status + '）');
    }} catch(e) {{ errEl.textContent = '网络异常，请稍后重试'; }}
    btn.disabled = false;
  }});
}})();
</script></body></html>"#,
        escape_html(&plan_name),
        amount,
        escape_html(currency),
        badge,
        escape_html(&order_no),
        escape_html(&plan_name),
        paid_at_row,
        countdown_row,
        action_html,
        token_json,
        expire_json,
    )
}

fn iso_or_null_string(s: &str) -> String {
    iso_or_null(s).unwrap_or_default()
}

fn percent_encode_str(s: &str) -> String {
    crate::fileserve::percent_encode(s)
}

fn percent_decode_str(s: &str) -> String {
    let mut out = Vec::with_capacity(s.len());
    let bytes = s.as_bytes();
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

fn query_param<'a>(query: Option<&'a str>, key: &str) -> Option<&'a str> {
    query?.split('&').find_map(|kv| {
        let mut it = kv.splitn(2, '=');
        (it.next() == Some(key)).then(|| it.next().unwrap_or(""))
    })
}

fn extract_path_id(path: &str, prefix: &str, suffix: Option<&str>) -> Option<i64> {
    let rest = path.strip_prefix(prefix)?;
    let rest = match suffix {
        Some(s) => rest.strip_suffix(s)?,
        None => rest,
    };
    rest.trim_matches('/').parse::<i64>().ok()
}

use crate::util::iso_or_null;

// ═══════════════════════════ 管理端：统计 / 订单 ═══════════════════════════

async fn admin_stats(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    respond::json_ok(json!({ "success": true, "data": stats_summary(&state) }))
}

async fn admin_orders(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (parts, _body) = req.into_parts();
    let status = query_param(parts.uri.query(), "status").unwrap_or("").trim().to_string();
    let query = query_param(parts.uri.query(), "query").unwrap_or("").trim().to_string();
    let limit = query_param(parts.uri.query(), "limit").and_then(|v| v.parse::<i64>().ok()).unwrap_or(20).clamp(1, 100);
    let page = query_param(parts.uri.query(), "page").and_then(|v| v.parse::<i64>().ok()).unwrap_or(1).max(1);
    let offset = (page - 1) * limit;
    let mut parts = parts;
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    close_expired_orders(&state);
    let mut where_sql: Vec<String> = Vec::new();
    let mut params: Vec<crate::db::Param> = Vec::new();
    if !status.is_empty() {
        where_sql.push("o.status = ?".into());
        params.push(status.into());
    }
    if !query.is_empty() {
        let like = format!("%{}%", query);
        where_sql.push("(o.order_no LIKE ? OR o.plan_code LIKE ? OR u.username LIKE ? OR CAST(o.user_id AS TEXT) = ?)".into());
        params.push(like.clone().into());
        params.push(like.clone().into());
        params.push(like.into());
        params.push(query.clone().into());
    }
    let sql_where = if where_sql.is_empty() { String::new() } else { format!(" WHERE {}", where_sql.join(" AND ")) };
    let total = state.db.count(
        &format!("SELECT COUNT(*) AS n FROM subscription_orders o LEFT JOIN users u ON u.id = o.user_id{}", sql_where),
        params.clone(),
    );
    let mut list_params = params;
    list_params.push(limit.into());
    list_params.push(offset.into());
    let rows = state
        .db
        .query_all(
            &format!(
                "SELECT o.*, u.username FROM subscription_orders o LEFT JOIN users u ON u.id = o.user_id{} ORDER BY o.id DESC LIMIT ? OFFSET ?",
                sql_where
            ),
            list_params,
        )
        .unwrap_or_default();
    let orders: Vec<Value> = rows
        .iter()
        .map(|r| {
            let mut out = order_public(&state, r);
            out["userId"] = r.get("user_id").cloned().unwrap_or(Value::Null);
            out["username"] = r.get("username").and_then(|v| v.as_str()).unwrap_or("").into();
            out
        })
        .collect();
    respond::json_ok(json!({
        "success": true,
        "data": { "orders": orders, "total": total, "page": page, "limit": limit },
    }))
}

fn parse_id_list_field(body: &Value, key: &str, max: usize) -> Vec<i64> {
    body.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .filter(|&i| i > 0)
                .take(max)
                .collect()
        })
        .unwrap_or_default()
}

async fn admin_orders_batch_delete(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let ids = parse_id_list_field(&body, "ids", 100);
    if ids.is_empty() {
        return respond::json_status(
            StatusCode::BAD_REQUEST,
            json!({ "success": false, "code": "INVALID_PARAM", "message": "请先选择要删除的订单" }),
        );
    }
    let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let params: Vec<crate::db::Param> = ids.iter().map(|i| (*i).into()).collect();
    let rows = state
        .db
        .query_all(
            &format!("SELECT id, order_no, status, user_id FROM subscription_orders WHERE id IN ({})", placeholders),
            params.clone(),
        )
        .unwrap_or_default();
    if rows.is_empty() {
        return respond::json_status(
            StatusCode::NOT_FOUND,
            json!({ "success": false, "code": "ORDER_NOT_FOUND", "message": "订单不存在" }),
        );
    }
    let _ = state.db.run(&format!("DELETE FROM subscription_orders WHERE id IN ({})", placeholders), params);
    for r in &rows {
        add_event(
            &state.db,
            r.get("user_id").and_then(|v| v.as_i64()).unwrap_or(0),
            Some(auth.auth().id()),
            "admin_order_delete",
            &json!({ "orderId": r.get("id"), "orderNo": r.get("order_no"), "status": r.get("status"), "batch": true }),
        );
    }
    crate::db::save_db();
    let deleted_ids: Vec<i64> = rows.iter().filter_map(|r| r.get("id").and_then(|v| v.as_i64())).collect();
    respond::json_ok(json!({
        "success": true,
        "message": format!("已删除 {} 条订单", rows.len()),
        "data": { "deleted": rows.len(), "ids": deleted_ids },
    }))
}

async fn admin_order_delete(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = extract_path_id(req.uri().path(), "/api/v2/admin/subscription/orders/", None);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的订单编号") };
    let row = state
        .db
        .query_one("SELECT * FROM subscription_orders WHERE id = ?", vec![id.into()])
        .ok()
        .flatten();
    let Some(row) = row else {
        return respond::json_status(
            StatusCode::NOT_FOUND,
            json!({ "success": false, "code": "ORDER_NOT_FOUND", "message": "订单不存在" }),
        );
    };
    let _ = state.db.run("DELETE FROM subscription_orders WHERE id = ?", vec![id.into()]);
    add_event(
        &state.db,
        row.get("user_id").and_then(|v| v.as_i64()).unwrap_or(0),
        Some(auth.auth().id()),
        "admin_order_delete",
        &json!({
            "orderId": id,
            "orderNo": row.get("order_no"),
            "status": row.get("status"),
            "amountCents": row.get("amount_cents").and_then(|v| v.as_i64()).unwrap_or(0),
            "planCode": row.get("plan_code"),
        }),
    );
    crate::db::save_db();
    respond::json_ok(json!({
        "success": true,
        "message": format!("已删除订单 {}", row.get("order_no").and_then(|v| v.as_str()).unwrap_or("")),
        "data": { "id": id, "orderNo": row.get("order_no"), "status": row.get("status"), "userId": row.get("user_id") },
    }))
}

async fn admin_order_pay(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let id = extract_path_id(req.uri().path(), "/api/v2/admin/subscription/orders/", Some("/pay"));
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的订单编号") };
    let row = state
        .db
        .query_one("SELECT * FROM subscription_orders WHERE id = ?", vec![id.into()])
        .ok()
        .flatten();
    let Some(row) = row else {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "code": "ORDER_NOT_FOUND", "message": "订单不存在" }));
    };
    if row.get("status").and_then(|v| v.as_str()) != Some("pending") {
        return respond::json_status(StatusCode::CONFLICT, json!({ "success": false, "code": "ORDER_ALREADY_PAID", "message": "订单已支付" }));
    }
    let row_provider = row.get("provider").and_then(|v| v.as_str()).unwrap_or("");
    let provider = if !row_provider.is_empty() && row_provider != "sandbox" { row_provider } else { "afdian" };
    let txn = body
        .get("providerTxn")
        .or_else(|| body.get("txn"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| format!("EXT-{}", row.get("order_no").and_then(|v| v.as_str()).unwrap_or(&id.to_string())));
    let result = mark_order_paid(&state, &row, provider, Some(&txn), Some(auth.auth().id()));
    if result.get("activation").map_or(true, |v| v.is_null()) {
        return respond::json_status(StatusCode::CONFLICT, json!({ "success": false, "code": "ORDER_ALREADY_PAID", "message": "订单状态已变化，无法确认支付" }));
    }
    let user = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![row.get("user_id").cloned().unwrap_or(json!(0)).into()])
        .ok()
        .flatten();
    let entitlement = user.as_ref().map(|u| crate::subscription::entitlement_of(&state, u));
    respond::json_ok(json!({
        "success": true,
        "message": format!("已确认订单 {}（{}）支付成功，订阅已开通", row.get("order_no").and_then(|v| v.as_str()).unwrap_or(""), provider),
        "data": {
            "order": result.get("order"),
            "subscription": result.get("activation").and_then(|a| a.get("subscription")).cloned().unwrap_or(Value::Null),
            "entitlement": entitlement,
        },
    }))
}

// ═══════════════════════════ 管理端：人工开通 / 撤销 / 到期时间 ═══════════════════════════

fn find_user_ref(state: &AppState, ref_: &str) -> Option<Value> {
    let r = ref_.trim();
    if r.is_empty() {
        return None;
    }
    if r.chars().all(|c| c.is_ascii_digit()) {
        return state.db.query_one("SELECT * FROM users WHERE id = ?", vec![r.parse::<i64>().ok()?.into()]).ok().flatten();
    }
    state.db.query_one("SELECT * FROM users WHERE username = ?", vec![r.into()]).ok().flatten()
}

async fn admin_grant(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let target_id = body.get("userId").and_then(|v| v.as_i64()).unwrap_or(0);
    let username = body.get("username").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let user = if target_id > 0 {
        state.db.query_one("SELECT * FROM users WHERE id = ?", vec![target_id.into()]).ok().flatten()
    } else if !username.is_empty() {
        state.db.query_one("SELECT * FROM users WHERE username = ?", vec![username.into()]).ok().flatten()
    } else {
        None
    };
    let Some(user) = user else {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "code": "USER_NOT_FOUND", "message": "用户不存在" }));
    };
    let user_id = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let plan_code = body
        .get("planCode")
        .or_else(|| body.get("plan_code"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let plan = if plan_code.is_empty() { None } else { plan_row(&state, &plan_code) };
    if !plan_code.is_empty() && plan.is_none() {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "code": "PLAN_NOT_FOUND", "message": "套餐不存在" }));
    }
    let wants_permanent = body
        .get("permanent")
        .map(|v| v == &Value::Bool(true) || v.as_str() == Some("true"))
        .unwrap_or(false)
        || plan.as_ref().map(is_permanent_plan).unwrap_or(false)
        || body.get("days").and_then(|v| v.as_i64()).unwrap_or(0) >= FOREVER_DAYS;
    let explicit_days = body.get("days").and_then(|v| v.as_i64()).unwrap_or(0);
    let days = if wants_permanent {
        FOREVER_DAYS
    } else {
        clamp(
            if explicit_days > 0 {
                explicit_days
            } else {
                plan.as_ref().and_then(|p| p.get("duration_days").and_then(|v| v.as_i64())).unwrap_or(0)
            },
            1,
            36500,
        )
    };
    if days <= 0 {
        return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "请指定套餐或开通天数" }));
    }
    let note = body.get("note").and_then(|v| v.as_str()).unwrap_or("").chars().take(200).collect::<String>();
    let ts = now_iso();
    let order_no = new_order_no();
    let plan_code_for_order = if wants_permanent { PERMANENT_PLAN_CODE.to_string() } else if plan_code.is_empty() { "admin".to_string() } else { plan_code.clone() };
    let _ = state.db.run(
        "INSERT INTO subscription_orders (order_no, user_id, plan_code, amount_cents, currency, status, provider, provider_txn, created_at, paid_at, meta) VALUES (?, ?, ?, 0, 'CNY', 'paid', 'admin', ?, ?, ?, ?)",
        vec![
            order_no.clone().into(),
            user_id.into(),
            plan_code_for_order.clone().into(),
            format!("ADMIN-{}", auth.auth().id()).into(),
            ts.clone().into(),
            ts.clone().into(),
            json!({ "note": note, "actorId": auth.auth().id(), "durationDays": days }).to_string().into(),
        ],
    );
    let order_row = state
        .db
        .query_one("SELECT * FROM subscription_orders WHERE order_no = ?", vec![order_no.clone().into()])
        .ok()
        .flatten();
    let order_id = order_row.as_ref().and_then(|r| r.get("id").and_then(|v| v.as_i64()));
    let (subscription, days_granted, _permanent) = activate(
        &state,
        user_id,
        &ActivateOpts {
            days,
            plan_code: Some(plan_code_for_order.clone()),
            permanent: wants_permanent,
            source: Some("admin".to_string()),
            source_id: order_id,
            actor_id: Some(auth.auth().id()),
            event_kind: Some("admin_grant".to_string()),
            note: Some(if note.is_empty() { format!("管理员 {} 人工开通", auth.auth().username()) } else { note.clone() }),
            ..Default::default()
        },
    );
    add_event(
        &state.db,
        user_id,
        Some(auth.auth().id()),
        "admin_grant",
        &json!({ "days": days, "planCode": plan_code_for_order, "note": note, "orderNo": order_no }),
    );
    crate::db::save_db();
    let fresh = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![user_id.into()])
        .ok()
        .flatten()
        .unwrap_or(json!({}));
    respond::json_ok(json!({
        "success": true,
        "message": if wants_permanent {
            format!("已为 {} 开通永久订阅", fresh.get("username").and_then(|v| v.as_str()).unwrap_or(""))
        } else {
            format!("已为 {} 开通 {} 天订阅", fresh.get("username").and_then(|v| v.as_str()).unwrap_or(""), days)
        },
        "data": {
            "user": { "id": user_id, "username": fresh.get("username").cloned().unwrap_or(Value::Null) },
            "days": days,
            "order": order_row.as_ref().map(|r| order_public(&state, r)),
            "subscription": subscription,
            "entitlement": crate::subscription::entitlement_of(&state, &fresh),
        },
    }))
}

async fn admin_user(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (parts, _body) = req.into_parts();
    let ref_ = query_param(parts.uri.query(), "ref").unwrap_or("").trim().to_string();
    let mut parts = parts;
    if let Err(r) = RequireDeveloper::from_request_parts(&mut parts, &state).await {
        return r;
    }
    if ref_.is_empty() {
        return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "请提供用户 ID 或用户名（ref）" }));
    }
    let Some(user) = find_user_ref(&state, &ref_) else {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "code": "USER_NOT_FOUND", "message": "用户不存在" }));
    };
    let ent = crate::subscription::entitlement_of(&state, &user);
    respond::json_ok(json!({
        "success": true,
        "data": {
            "user": { "id": user.get("id"), "username": user.get("username"), "role": user.get("role"), "status": user.get("status") },
            "isStaff": ent["isStaff"],
            "licensed": ent["licensed"],
            "enforced": ent["enforced"],
            "subscription": ent["subscription"].clone(),
            "trial": ent["trial"].clone(),
        },
    }))
}

async fn admin_set_period(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireDeveloper::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let ref_ = body
        .get("ref")
        .or_else(|| body.get("userId"))
        .or_else(|| body.get("username"))
        .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()))
        .unwrap_or_default()
        .trim()
        .to_string();
    if ref_.is_empty() {
        return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "请提供用户 ID 或用户名（ref）" }));
    }
    let Some(user) = find_user_ref(&state, &ref_) else {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "code": "USER_NOT_FOUND", "message": "用户不存在" }));
    };
    let user_id = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let note = body.get("note").and_then(|v| v.as_str()).unwrap_or("").chars().take(200).collect::<String>();
    let add_days = body.get("addDays").and_then(|v| v.as_i64()).unwrap_or(0);
    let set_days = body.get("setDays").and_then(|v| v.as_i64()).unwrap_or(0);
    let period_end_raw = body
        .get("periodEnd")
        .or_else(|| body.get("setPeriodEnd"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let permanent = body.get("permanent").map(|v| v == &Value::Bool(true) || v.as_str() == Some("true")).unwrap_or(false);
    let modes = [add_days > 0, set_days > 0, !period_end_raw.is_empty(), permanent]
        .iter()
        .filter(|&&x| x)
        .count();
    if modes != 1 {
        return respond::json_status(
            StatusCode::BAD_REQUEST,
            json!({ "success": false, "code": "INVALID_PARAM", "message": "请只选一种方式：增加天数 / 设为 N 天 / 设为指定到期日 / 永久" }),
        );
    }
    let current = active_sub_row(&state, user_id);
    let ts = now_iso();
    let (end_iso, mode): (String, &str) = if permanent {
        (FOREVER_END_ISO.to_string(), "permanent")
    } else if add_days > 0 {
        if add_days > FOREVER_DAYS {
            return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "天数超出上限" }));
        }
        let base = current.as_ref().and_then(|c| c.get("period_end").and_then(|v| v.as_str()).and_then(to_date));
        let start = base.filter(|d| d.timestamp_millis() > chrono::Utc::now().timestamp_millis()).unwrap_or_else(chrono::Utc::now);
        ((start + chrono::Duration::milliseconds(add_days * DAY_MS)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true), "addDays")
    } else if set_days > 0 {
        if set_days > FOREVER_DAYS {
            return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "天数超出上限" }));
        }
        ((chrono::Utc::now() + chrono::Duration::milliseconds(set_days * DAY_MS)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true), "setDays")
    } else {
        let d = to_date(&period_end_raw);
        let Some(d) = d else {
            return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "到期日无法解析（请用 ISO 或 YYYY-MM-DD）" }));
        };
        if d.timestamp_millis() <= chrono::Utc::now().timestamp_millis() {
            return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "到期日必须晚于现在（如需让它立刻过期，用「撤销」）" }));
        }
        (d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true), "periodEnd")
    };
    let plan_code = if permanent { PERMANENT_PLAN_CODE.to_string() } else { "admin".to_string() };
    if let Some(cur) = &current {
        let cur_id = cur.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
        let _ = state.db.run(
            "UPDATE subscriptions SET plan_code = ?, status = 'active', period_end = ?, source = 'admin', source_id = NULL, note = ?, updated_at = ? WHERE id = ?",
            vec![plan_code.clone().into(), end_iso.clone().into(), note.clone().into(), ts.clone().into(), cur_id.into()],
        );
    } else {
        let _ = state.db.run(
            "INSERT INTO subscriptions (user_id, plan_code, status, period_start, period_end, auto_renew, source, source_id, note, created_at, updated_at) VALUES (?, ?, 'active', ?, ?, 0, 'admin', NULL, ?, ?, ?)",
            vec![user_id.into(), plan_code.into(), ts.clone().into(), end_iso.clone().into(), note.clone().into(), ts.clone().into(), ts.clone().into()],
        );
    }
    // 开发者精确改到期日：无条件覆盖旧字段
    let _ = state.db.run(
        "UPDATE users SET vip_expire_at = ?, vip_level = (CASE WHEN vip_level = 'normal' OR vip_level IS NULL THEN 'vip' ELSE vip_level END) WHERE id = ?",
        vec![end_iso.clone().into(), user_id.into()],
    );
    add_event(
        &state.db,
        user_id,
        Some(auth.auth().id()),
        "dev_set_period",
        &json!({ "mode": mode, "periodEnd": end_iso, "note": note }),
    );
    crate::db::save_db();
    let fresh = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![user_id.into()])
        .ok()
        .flatten()
        .unwrap_or(json!({}));
    let ent = crate::subscription::entitlement_of(&state, &fresh);
    respond::json_ok(json!({
        "success": true,
        "message": if permanent {
            format!("已为 {} 设置永久订阅", fresh.get("username").and_then(|v| v.as_str()).unwrap_or(""))
        } else {
            format!("已将 {} 的订阅到期日改为 {}", fresh.get("username").and_then(|v| v.as_str()).unwrap_or(""), end_iso.chars().take(10).collect::<String>())
        },
        "data": {
            "user": { "id": fresh.get("id"), "username": fresh.get("username"), "role": fresh.get("role"), "status": fresh.get("status") },
            "isStaff": crate::util::is_staff(fresh.get("role").and_then(|v| v.as_str()).unwrap_or("user")),
            "licensed": true,
            "enforced": subscription_enforced(&state),
            "subscription": ent["subscription"].clone(),
        },
    }))
}

async fn admin_revoke(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let target_id = body.get("userId").and_then(|v| v.as_i64()).unwrap_or(0);
    let username = body.get("username").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let user = if target_id > 0 {
        state.db.query_one("SELECT * FROM users WHERE id = ?", vec![target_id.into()]).ok().flatten()
    } else if !username.is_empty() {
        state.db.query_one("SELECT * FROM users WHERE username = ?", vec![username.into()]).ok().flatten()
    } else {
        None
    };
    let Some(user) = user else {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "code": "USER_NOT_FOUND", "message": "用户不存在" }));
    };
    let user_id = user.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    let reason = body.get("reason").and_then(|v| v.as_str()).unwrap_or("").chars().take(200).collect::<String>();
    let reason = if reason.is_empty() { "管理员撤销".to_string() } else { reason };
    let Some(row) = revoke(&state, user_id, &reason, Some(auth.auth().id())) else {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "code": "ORDER_NOT_FOUND", "message": "该用户当前没有可撤销的订阅" }));
    };
    add_event(
        &state.db,
        user_id,
        Some(auth.auth().id()),
        "admin_revoke",
        &json!({ "reason": reason, "subscriptionId": row.get("id") }),
    );
    crate::db::save_db();
    let fresh = state
        .db
        .query_one("SELECT * FROM users WHERE id = ?", vec![user_id.into()])
        .ok()
        .flatten()
        .unwrap_or(json!({}));
    respond::json_ok(json!({
        "success": true,
        "message": format!("已撤销 {} 的订阅", fresh.get("username").and_then(|v| v.as_str()).unwrap_or("")),
        "data": {
            "user": { "id": user_id, "username": fresh.get("username") },
            "entitlement": crate::subscription::entitlement_of(&state, &fresh),
        },
    }))
}

// ═══════════════════════════ 管理端：套餐 ═══════════════════════════

async fn admin_plans(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let plans = state
        .db
        .query_all("SELECT * FROM subscription_plans ORDER BY sort ASC, code ASC", vec![])
        .unwrap_or_default()
        .iter()
        .map(plan_admin)
        .collect::<Vec<_>>();
    respond::json_ok(json!({ "success": true, "data": plans }))
}

async fn admin_plan_detail(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let code = req.uri().path().strip_prefix("/api/v2/admin/subscription/plans/").unwrap_or("").trim_matches('/').to_lowercase();
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    match plan_row(&state, &code) {
        Some(p) => respond::json_ok(json!({ "success": true, "data": plan_admin(&p) })),
        None => respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "code": "PLAN_NOT_FOUND", "message": "套餐不存在" })),
    }
}

fn apply_plan_update(state: &AppState, code: &str, body: &Value) -> Result<Value, (u16, String, String)> {
    let Some(p) = plan_row(state, code) else {
        return Err((404, "PLAN_NOT_FOUND".to_string(), "套餐不存在".to_string()));
    };
    let mut sets: Vec<String> = Vec::new();
    let mut vals: Vec<crate::db::Param> = Vec::new();
    if let Some(name) = body.get("name") {
        let name = name.as_str().unwrap_or("").trim().to_string();
        if name.is_empty() || name.chars().count() > 40 {
            return Err((400, "INVALID_PARAM".to_string(), "套餐名称需为 1-40 字".to_string()));
        }
        sets.push("name = ?".into());
        vals.push(name.into());
    }
    let price = body.get("priceCents").or_else(|| body.get("price_cents"));
    if let Some(price) = price {
        let n = price.as_i64().or_else(|| price.as_str().and_then(|s| s.parse().ok())).unwrap_or(-1);
        if n < 0 || n > 100_000_000 {
            return Err((400, "INVALID_PARAM".to_string(), "价格（分）不合法".to_string()));
        }
        sets.push("price_cents = ?".into());
        vals.push(n.into());
    }
    let duration = body.get("durationDays").or_else(|| body.get("duration_days"));
    if let Some(duration) = duration {
        let n = duration.as_i64().or_else(|| duration.as_str().and_then(|s| s.parse().ok())).unwrap_or(0);
        if n < 1 || n > 36500 {
            return Err((400, "INVALID_PARAM".to_string(), "时长（天）不合法".to_string()));
        }
        sets.push("duration_days = ?".into());
        vals.push(n.into());
    }
    if let Some(badge) = body.get("badge") {
        let b = badge.as_str().unwrap_or("").chars().take(16).collect::<String>();
        sets.push("badge = ?".into());
        vals.push(b.into());
    }
    if let Some(sort) = body.get("sort") {
        let n = sort.as_i64().or_else(|| sort.as_str().and_then(|s| s.parse().ok())).unwrap_or(0);
        sets.push("sort = ?".into());
        vals.push(n.into());
    }
    if let Some(active) = body.get("active") {
        let a = active == &Value::Bool(true)
            || active.as_i64() == Some(1)
            || active.as_str() == Some("1");
        sets.push("active = ?".into());
        vals.push(if a { 1i64 } else { 0i64 }.into());
    }
    if sets.is_empty() {
        return Err((400, "INVALID_PARAM".to_string(), "没有可更新的字段".to_string()));
    }
    vals.push(code.to_string().into());
    let _ = state.db.run(&format!("UPDATE subscription_plans SET {} WHERE code = ?", sets.join(", ")), vals);
    add_event(
        &state.db,
        0,
        None,
        "plan_update",
        &json!({ "code": code, "fields": sets.iter().map(|s| s.split(' ').next().unwrap_or("")).collect::<Vec<_>>() }),
    );
    crate::db::save_db();
    Ok(plan_row(state, code).unwrap_or(p))
}

async fn admin_plan_update(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let code = req.uri().path().strip_prefix("/api/v2/admin/subscription/plans/").unwrap_or("").trim_matches('/').to_lowercase();
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    match apply_plan_update(&state, &code, &body) {
        Ok(plan) => respond::json_ok(json!({ "success": true, "message": "套餐已更新", "data": plan_admin(&plan) })),
        Err((status, code, message)) => {
            respond::json_status(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST), json!({ "success": false, "code": code, "message": message }))
        }
    }
}

async fn admin_plans_bulk_update(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let list: Vec<Value> = if body.get("plans").and_then(|v| v.as_array()).is_some() {
        body["plans"].as_array().cloned().unwrap_or_default()
    } else if body.get("code").is_some() {
        vec![body.clone()]
    } else {
        return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "请提交套餐列表" }));
    };
    let mut updated = Vec::with_capacity(list.len());
    for item in &list {
        let code = item.get("code").and_then(|v| v.as_str()).unwrap_or("").trim().to_lowercase();
        if code.is_empty() {
            return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "缺少套餐 code" }));
        }
        match apply_plan_update(&state, &code, item) {
            Ok(plan) => updated.push(plan_admin(&plan)),
            Err((status, code, message)) => {
                return respond::json_status(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST), json!({ "success": false, "code": code, "message": message }));
            }
        }
    }
    respond::json_ok(json!({ "success": true, "message": format!("已更新 {} 个套餐", updated.len()), "data": updated }))
}

// ═══════════════════════════ 管理端：兑换码 ═══════════════════════════

const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const REDEEM_SELECT: &str = "SELECT r.*, u.username AS used_by_username FROM redeem_codes r LEFT JOIN users u ON u.id = r.used_by";

fn new_redeem_code() -> String {
    let seg = || {
        let mut s = String::with_capacity(4);
        for _ in 0..4 {
            s.push(CODE_ALPHABET[crate::util::random_index(CODE_ALPHABET.len())] as char);
        }
        s
    };
    format!("KS-{}-{}-{}-{}", seg(), seg(), seg(), seg())
}

fn redeem_hash(plain: &str) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(plain.trim().to_uppercase().as_bytes()))
}

fn redeem_admin(row: &Value) -> Value {
    json!({
        "id": row.get("id"),
        "codePrefix": row.get("code_prefix").and_then(|v| v.as_str()).unwrap_or(""),
        "planCode": row.get("plan_code").and_then(|v| v.as_str()).unwrap_or(""),
        "planName": row.get("plan_code").and_then(|v| v.as_str()).map(|c| plan_name_of_static(c)).unwrap_or_default(),
        "durationDays": row.get("duration_days").and_then(|v| v.as_i64()).unwrap_or(0),
        "status": row.get("status"),
        "maxUses": row.get("max_uses").and_then(|v| v.as_i64()).unwrap_or(1),
        "usedCount": row.get("used_count").and_then(|v| v.as_i64()).unwrap_or(0),
        "usedBy": row.get("used_by"),
        "usedByUsername": row.get("used_by_username").and_then(|v| v.as_str()).unwrap_or(""),
        "usedAt": iso_or_null(row.get("used_at").and_then(|v| v.as_str()).unwrap_or("")),
        "expiresAt": iso_or_null(row.get("expires_at").and_then(|v| v.as_str()).unwrap_or("")),
        "note": row.get("note").and_then(|v| v.as_str()).unwrap_or(""),
        "createdBy": row.get("created_by"),
        "createdAt": iso_or_null(row.get("created_at").and_then(|v| v.as_str()).unwrap_or("")),
    })
}

fn plan_name_of_static(code: &str) -> String {
    // 兑换码管理列表：不引 AppState 时按库查太重，直接回 code（与 Node 行为差异小，见 PORTING.md）
    source_plan_name(code).map(str::to_string).unwrap_or_else(|| code.to_string())
}

async fn admin_redeem_codes(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let (parts, _body) = req.into_parts();
    let status = query_param(parts.uri.query(), "status").unwrap_or("").trim().to_string();
    let query = query_param(parts.uri.query(), "query").unwrap_or("").trim().to_string();
    let limit = query_param(parts.uri.query(), "limit").and_then(|v| v.parse::<i64>().ok()).unwrap_or(20).clamp(1, 100);
    let page = query_param(parts.uri.query(), "page").and_then(|v| v.parse::<i64>().ok()).unwrap_or(1).max(1);
    let offset = (page - 1) * limit;
    let mut parts = parts;
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let mut where_sql: Vec<String> = Vec::new();
    let mut params: Vec<crate::db::Param> = Vec::new();
    if !status.is_empty() {
        where_sql.push("r.status = ?".into());
        params.push(status.into());
    }
    if !query.is_empty() {
        let like = format!("%{}%", query);
        where_sql.push("(r.code_prefix LIKE ? OR r.note LIKE ? OR r.plan_code LIKE ?)".into());
        params.push(like.clone().into());
        params.push(like.clone().into());
        params.push(like.into());
    }
    let sql_where = if where_sql.is_empty() { String::new() } else { format!(" WHERE {}", where_sql.join(" AND ")) };
    let total = state.db.count(&format!("SELECT COUNT(*) AS n FROM redeem_codes r{}", sql_where), params.clone());
    let mut list_params = params;
    list_params.push(limit.into());
    list_params.push(offset.into());
    let rows = state
        .db
        .query_all(&format!("{}{} ORDER BY r.id DESC LIMIT ? OFFSET ?", REDEEM_SELECT, sql_where), list_params)
        .unwrap_or_default();
    let codes: Vec<Value> = rows.iter().map(redeem_admin).collect();
    respond::json_ok(json!({
        "success": true,
        "data": { "codes": codes, "total": total, "page": page, "limit": limit },
    }))
}

async fn admin_redeem_create(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let count = clamp(body.get("count").and_then(|v| v.as_i64()).unwrap_or(1), 1, 100);
    let plan_code = body
        .get("planCode")
        .or_else(|| body.get("plan_code"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    let plan = if plan_code.is_empty() { None } else { plan_row(&state, &plan_code) };
    if !plan_code.is_empty() && plan.is_none() {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "code": "PLAN_NOT_FOUND", "message": "套餐不存在" }));
    }
    if let Some(p) = &plan {
        if is_permanent_plan(p) {
            return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "PLAN_NOT_ON_SALE", "message": "永久订阅只能人工开通，不生成兑换码" }));
        }
    }
    let explicit_days = body
        .get("durationDays")
        .or_else(|| body.get("duration_days"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let days = clamp(
        if explicit_days > 0 { explicit_days } else { plan.as_ref().and_then(|p| p.get("duration_days").and_then(|v| v.as_i64())).unwrap_or(0) },
        0,
        36500,
    );
    if days <= 0 {
        return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "请指定套餐或兑换天数" }));
    }
    let max_uses = clamp(
        body.get("maxUses").or_else(|| body.get("max_uses")).and_then(|v| v.as_i64()).unwrap_or(1),
        1,
        1000,
    );
    let mut expires_at: Option<String> = None;
    let exp_raw = body.get("expiresAt").or_else(|| body.get("expires_at"));
    if let Some(exp) = exp_raw {
        let s = exp.as_str().unwrap_or("");
        if !s.is_empty() {
            let Some(d) = to_date(s) else {
                return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "过期时间格式不正确" }));
            };
            expires_at = Some(d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
        }
    }
    let note = body.get("note").and_then(|v| v.as_str()).unwrap_or("").chars().take(200).collect::<String>();
    let ts = now_iso();
    let mut created: Vec<Value> = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let mut plain = new_redeem_code();
        let hash = redeem_hash(&plain);
        if state.db.query_one("SELECT id FROM redeem_codes WHERE code_hash = ?", vec![hash.into()]).ok().flatten().is_some() {
            plain = new_redeem_code();
        }
        let hash = redeem_hash(&plain);
        let prefix: String = plain.chars().take(11).collect();
        let _ = state.db.run(
            "INSERT INTO redeem_codes (code_hash, code_prefix, plan_code, duration_days, status, max_uses, used_count, expires_at, note, created_by, created_at) VALUES (?, ?, ?, ?, 'active', ?, 0, ?, ?, ?, ?)",
            vec![
                hash.clone().into(),
                prefix.into(),
                (if plan_code.is_empty() { Value::Null } else { json!(plan_code) }).into(),
                days.into(),
                max_uses.into(),
                expires_at.clone().into(),
                note.clone().into(),
                auth.auth().id().into(),
                ts.clone().into(),
            ],
        );
        let id = state
            .db
            .query_one("SELECT id FROM redeem_codes WHERE code_hash = ?", vec![hash.into()])
            .ok()
            .flatten()
            .and_then(|r| r.get("id").and_then(|v| v.as_i64()))
            .unwrap_or(0);
        created.push(json!({ "id": id, "code": plain, "planCode": plan_code, "durationDays": days }));
    }
    add_event(
        &state.db,
        0,
        Some(auth.auth().id()),
        "redeem_code_create",
        &json!({ "count": count, "planCode": plan_code, "days": days, "maxUses": max_uses }),
    );
    crate::db::save_db();
    respond::json_ok(json!({
        "success": true,
        "message": format!("已生成 {} 个兑换码（明文仅显示这一次，请立即保存）", created.len()),
        "data": { "codes": created, "count": created.len() },
    }))
}

async fn admin_redeem_update(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = extract_path_id(req.uri().path(), "/api/v2/admin/subscription/redeem-codes/", None);
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    if let Err(r) = RequireAdmin::from_request_parts(&mut parts, &state).await {
        return r;
    }
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的兑换码编号") };
    let row = state
        .db
        .query_one("SELECT * FROM redeem_codes WHERE id = ?", vec![id.into()])
        .ok()
        .flatten();
    let Some(row) = row else {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "code": "CODE_INVALID", "message": "兑换码不存在" }));
    };
    let mut sets: Vec<String> = Vec::new();
    let mut vals: Vec<crate::db::Param> = Vec::new();
    if let Some(status) = body.get("status") {
        let s = status.as_str().unwrap_or("");
        if !["active", "disabled"].contains(&s) {
            return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "状态只能是 active / disabled" }));
        }
        if s == "active" && row.get("status").and_then(|v| v.as_str()) == Some("used") {
            return respond::json_status(StatusCode::CONFLICT, json!({ "success": false, "code": "CODE_USED", "message": "已使用的兑换码不能重新启用" }));
        }
        sets.push("status = ?".into());
        vals.push(s.into());
    }
    if let Some(note) = body.get("note") {
        sets.push("note = ?".into());
        vals.push(note.as_str().unwrap_or("").chars().take(200).collect::<String>().into());
    }
    if sets.is_empty() {
        return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "没有可更新的字段" }));
    }
    vals.push(id.into());
    let _ = state.db.run(&format!("UPDATE redeem_codes SET {} WHERE id = ?", sets.join(", ")), vals);
    add_event(
        &state.db,
        row.get("used_by").and_then(|v| v.as_i64()).unwrap_or(0),
        None,
        "redeem_code_update",
        &json!({ "id": id, "status": body.get("status"), "note": body.get("note") }),
    );
    crate::db::save_db();
    let fresh = state
        .db
        .query_one(&format!("{} WHERE r.id = ?", REDEEM_SELECT), vec![id.into()])
        .ok()
        .flatten()
        .unwrap_or(row);
    respond::json_ok(json!({ "success": true, "message": "兑换码已更新", "data": redeem_admin(&fresh) }))
}

async fn admin_redeem_delete(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let id = extract_path_id(req.uri().path(), "/api/v2/admin/subscription/redeem-codes/", None);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(id) = id else { return respond::err(StatusCode::BAD_REQUEST, "无效的兑换码编号") };
    let row = state
        .db
        .query_one("SELECT * FROM redeem_codes WHERE id = ?", vec![id.into()])
        .ok()
        .flatten();
    let Some(row) = row else {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "code": "CODE_INVALID", "message": "兑换码不存在" }));
    };
    let _ = state.db.run("DELETE FROM redeem_codes WHERE id = ?", vec![id.into()]);
    add_event(
        &state.db,
        row.get("used_by").and_then(|v| v.as_i64()).unwrap_or(0),
        Some(auth.auth().id()),
        "redeem_code_delete",
        &json!({ "id": id, "prefix": row.get("code_prefix"), "status": row.get("status"), "planCode": row.get("plan_code"), "durationDays": row.get("duration_days") }),
    );
    crate::db::save_db();
    respond::json_ok(json!({
        "success": true,
        "message": format!("已删除兑换码 {}…", row.get("code_prefix").and_then(|v| v.as_str()).unwrap_or("")),
        "data": { "id": id, "prefix": row.get("code_prefix"), "status": row.get("status") },
    }))
}

async fn admin_redeem_batch_delete(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let raw = raw_body(&req).unwrap_or_default();
    let body = parse_body_json(&raw);
    let (mut parts, _body) = req.into_parts();
    let auth = match RequireAdmin::from_request_parts(&mut parts, &state).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let ids = parse_id_list_field(&body, "ids", 100);
    if ids.is_empty() {
        return respond::json_status(StatusCode::BAD_REQUEST, json!({ "success": false, "code": "INVALID_PARAM", "message": "请先选择要删除的兑换码" }));
    }
    let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let params: Vec<crate::db::Param> = ids.iter().map(|i| (*i).into()).collect();
    let rows = state
        .db
        .query_all(&format!("SELECT id, code_prefix, status, plan_code FROM redeem_codes WHERE id IN ({})", placeholders), params.clone())
        .unwrap_or_default();
    if rows.is_empty() {
        return respond::json_status(StatusCode::NOT_FOUND, json!({ "success": false, "code": "CODE_INVALID", "message": "兑换码不存在" }));
    }
    let _ = state.db.run(&format!("DELETE FROM redeem_codes WHERE id IN ({})", placeholders), params);
    for r in &rows {
        add_event(
            &state.db,
            0,
            Some(auth.auth().id()),
            "redeem_code_delete",
            &json!({ "id": r.get("id"), "prefix": r.get("code_prefix"), "status": r.get("status"), "planCode": r.get("plan_code"), "batch": true }),
        );
    }
    crate::db::save_db();
    let deleted_ids: Vec<i64> = rows.iter().filter_map(|r| r.get("id").and_then(|v| v.as_i64())).collect();
    respond::json_ok(json!({
        "success": true,
        "message": format!("已删除 {} 个兑换码", rows.len()),
        "data": { "deleted": rows.len(), "ids": deleted_ids },
    }))
}

// ═══════════════════════════ afdian webhook（公开） ═══════════════════════════

async fn afdian_webhook(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let body = parse_body_json(&raw_body(&req).unwrap_or_default());
    let result = afdian_handle_notify(&state, &body);
    (
        StatusCode::OK,
        Json(json!({ "ec": result.ec, "em": result.em })),
    )
        .into_response()
}

