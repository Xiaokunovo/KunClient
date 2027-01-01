//! kun-website — KunClient 官网（Rust 重写，axum SSR）。
//!
//! 页面清单与 `_archive/website/`（Next.js 静态导出）对应：
//!   /（首页）、/download、/changelog（驱动自 docs/releases/）
//!   /legal/terms、/legal/privacy、/legal/disclaimer、404
//! 说明见 README.md。

mod pages;
mod releases;
mod site;

use axum::routing::get;
use axum::Router;

/// 供 main.rs 与集成测试共用的路由器
pub fn app() -> Router {
    Router::new()
        .route("/", get(pages::home))
        .route("/download", get(pages::download))
        .route("/changelog", get(pages::changelog))
        .route("/legal/terms", get(pages::legal_terms))
        .route("/legal/privacy", get(pages::legal_privacy))
        .route("/legal/disclaimer", get(pages::legal_disclaimer))
        // 旧法务路径兼容（原静态站 /privacy/ 目录形态）
        .route("/terms", get(pages::redirect_terms))
        .route("/terms/", get(pages::redirect_terms))
        .route("/privacy", get(pages::redirect_privacy))
        .route("/privacy/", get(pages::redirect_privacy))
        .route("/disclaimer", get(pages::redirect_disclaimer))
        .route("/disclaimer/", get(pages::redirect_disclaimer))
        // 带尾斜杠的规整重定向
        .route("/download/", get(pages::slash_download))
        .route("/changelog/", get(pages::slash_changelog))
        .route("/legal/terms/", get(pages::slash_terms))
        .route("/legal/privacy/", get(pages::slash_privacy))
        .route("/legal/disclaimer/", get(pages::slash_disclaimer))
        .route("/health", get(pages::health))
        .route("/favicon.ico", get(favicon))
        .route("/assets/{*path}", get(pages::asset))
        .fallback(pages::not_found)
}

async fn favicon() -> axum::response::Response {
    pages::asset(axum::extract::Path("favicon.ico".to_string())).await
}
