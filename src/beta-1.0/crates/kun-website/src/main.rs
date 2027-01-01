//! kun-website — KunClient 官网（Rust 重写，axum SSR）。
//!
//! 页面清单与 `_archive/website/`（Next.js）对应（M4/M5 平移完成）：
//!   /（首页）、/download、/changelog（驱动自 docs/releases/）、
//!   /legal/terms、/legal/privacy、/legal/disclaimer、404、/health
//! 见 README.md。
//!
//! 配置：KUN_WEBSITE_LISTEN（默认 127.0.0.1:8790）

use std::net::SocketAddr;

#[tokio::main]
async fn main() {
    let listen = std::env::var("KUN_WEBSITE_LISTEN").unwrap_or_else(|_| "127.0.0.1:8790".to_string());
    let addr: SocketAddr = listen
        .parse()
        .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 8790)));

    let app = kun_website::app();

    println!("kun-website listening on {addr}");
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("绑定监听端口失败");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .expect("服务异常退出");
}

async fn shutdown_signal() {
    // Ctrl+C（Windows / Unix）即平滑退出；连接在收到信号后不再接收新请求
    let _ = tokio::signal::ctrl_c().await;
    println!("收到 Ctrl+C，正在平滑退出…");
}
