//! 统一响应构造：Node 版 res.json({success:...}) 与 res.status(n).json 的移植。

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

pub fn json_ok(value: Value) -> Response {
    (StatusCode::OK, Json(value)).into_response()
}

pub fn json_status(status: StatusCode, value: Value) -> Response {
    (status, Json(value)).into_response()
}

/// { success:false, message }
pub fn err(status: StatusCode, message: impl Into<String>) -> Response {
    (StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), Json(json!({
        "success": false,
        "message": message.into(),
    })))
    .into_response()
}

/// { success:false, code, message }
pub fn err_code(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (status, Json(json!({
        "success": false,
        "code": code,
        "message": message.into(),
    })))
    .into_response()
}

/// E7：429 带 Retry-After（通用文案）
pub fn rate_limited(retry_after_sec: u64) -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(axum::http::header::RETRY_AFTER, retry_after_sec.to_string())],
        Json(json!({
            "success": false,
            "code": "RATE_LIMITED",
            "message": "操作过于频繁，请稍后再试",
        })),
    )
        .into_response()
}

/// 登录专属 429 文案
pub fn login_rate_limited() -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(axum::http::header::RETRY_AFTER, "600".to_string())],
        Json(json!({
            "success": false,
            "code": "RATE_LIMITED",
            "message": "登录尝试过于频繁：同一 IP 每 10 分钟最多 20 次、同一账号最多 8 次，请稍后再试",
        })),
    )
        .into_response()
}
