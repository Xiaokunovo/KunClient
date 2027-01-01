//! kun-server —— KunClient 服务端（Rust 重写，axum）的库入口。
//! `_archive/server`（Node.js）契约 1:1 平移：/api/* 路径、JSON 形状、状态码语义保持一致。
//! 请求管线顺序（与 Node 注册顺序一致）：
//!   安全响应头 → CORS → rawBody 捕获(/api 1MB 限额；/api/v2/client/logs 16MB) → /api 封禁
//!   → /api 全局限流 → v1→v2 重写 → 客户端版本闸门 → v2 签名守卫 → API 报文体加密 → 路由 → /api 404
//! 注：axum 中 `Router::layer` 后添加的先执行，所以下面按「内→外」书写。

use std::sync::Arc;

use axum::Router;
use serde_json::json;

pub mod auth;
pub mod bootstrap;
pub mod catalog;
pub mod config;
pub mod db;
pub mod envguard;
pub mod fileserve;
pub mod mail;
pub mod maintenance;
pub mod middleware;
pub mod ratelimit;
pub mod respond;
pub mod routes;
pub mod state;
pub mod subscription;
pub mod tickets;
pub mod util;

pub use state::AppState;

/// 构建完整路由（含静态资源、中间件、404）
pub fn build_router(state: Arc<AppState>) -> Router {
    routes::router(state.clone())
        .fallback(api_not_found)
        .with_state(state.clone())
        .layer(axum::middleware::from_fn_with_state(state.clone(), middleware::api_enc_guard_mw))
        .layer(axum::middleware::from_fn_with_state(state.clone(), middleware::sig_guard_mw))
        .layer(axum::middleware::from_fn_with_state(state.clone(), middleware::version_gate_mw))
        .layer(axum::middleware::from_fn_with_state(state.clone(), middleware::v1_rewrite_mw))
        .layer(axum::middleware::from_fn_with_state(state.clone(), middleware::api_limiter_mw))
        .layer(axum::middleware::from_fn_with_state(state.clone(), middleware::ip_ban_mw))
        .layer(axum::middleware::from_fn_with_state(state.clone(), middleware::raw_body_mw))
        .layer(axum::middleware::from_fn(middleware::cors_mw))
        .layer(axum::middleware::from_fn(middleware::security_headers_mw))
}

/// /api 未匹配统一 404（v1 重写后的旧路径也落这里）；非 /api 路径平原 404
async fn api_not_found(req: axum::extract::Request) -> axum::response::Response {
    let path = req.uri().path().to_string();
    if path.starts_with("/api") {
        eprintln!("[404] {} {}", req.method(), path);
        return respond::json_status(
            axum::http::StatusCode::NOT_FOUND,
            json!({
                "success": false,
                "code": "NOT_FOUND",
                "message": "接口不存在",
            }),
        );
    }
    axum::response::Response::builder()
        .status(axum::http::StatusCode::NOT_FOUND)
        .body(axum::body::Body::from("Not found"))
        .unwrap()
}
