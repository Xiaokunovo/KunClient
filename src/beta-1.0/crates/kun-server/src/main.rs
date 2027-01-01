//! kun-server —— KunClient 服务端独立二进制入口（axum）。
//! 配置：config.local.json（同二进制目录，CONFIG_PATH / KUN_SERVER_CONFIG 可覆盖）+ KUN_SERVER_* 环境变量。
//! 绑定 127.0.0.1（与 Node 版一致，仅回环、仅经反代对外）。

use std::net::SocketAddr;
use std::sync::Arc;

use kun_server::config;
use kun_server::db::Db;
use kun_server::mail::Mailer;
use kun_server::state::AppState;

#[tokio::main]
async fn main() {
    let config = config::load();
    let db_path = config.db_file();
    if let Some(dir) = db_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let db = match Db::open(&db_path) {
        Ok(d) => Arc::new(d),
        Err(e) => {
            eprintln!("[启动] 打开数据库失败（{}）: {}", db_path.display(), e);
            std::process::exit(1);
        }
    };
    let mail = Mailer::from_config(&config.mail);
    let state = AppState::new(config, db, mail);

    // 启动期自检 + 播种（建表/默认设置/管理员/开发者/订阅/合规清理/日志清理）
    if let Err(e) = kun_server::bootstrap::bootstrap(&state) {
        eprintln!("[启动] 初始化失败: {}", e);
        std::process::exit(1);
    }

    // 客户端日志每 6 小时清理一次
    {
        let state2 = Arc::clone(&state);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(6 * 3600));
            loop {
                interval.tick().await;
                kun_server::bootstrap::prune_client_logs(&state2, "定期");
            }
        });
    }

    // 数据库自动整理：启动后 90 秒首轮，之后按 maintenance_interval_hours 循环
    kun_server::maintenance::spawn_scheduler(state.clone());

    let addr: SocketAddr = match state.config.listen_addr().parse() {
        Ok(a) => a,
        Err(_) => SocketAddr::from(([127, 0, 0, 1], state.config.port)),
    };
    println!("[启动] KunClient Server 运行于 {}:{}（仅回环，仅经反代对外）", addr.ip(), addr.port());
    println!("[启动] 管理后台: http://{}:{}/admin  用户控制台: http://{}:{}/console", addr.ip(), addr.port(), addr.ip(), addr.port());
    println!("[启动] API 报文体加密: {}（AES-256-GCM；off/optional/enforce）", state.config.enc.mode);
    if state.config.mail.enabled {
        let auth_type = state.config.mail.authType.to_lowercase();
        println!(
            "[启动] 邮件: {}:{}（{}）  反馈/通知邮箱已配置",
            state.config.mail.host,
            state.config.mail.port,
            if auth_type == "oauth2" { "OAuth2" } else { "基础认证" }
        );
    } else {
        println!("[启动] 邮件: 已禁用(mail.enabled=false)");
    }

    let app = kun_server::build_router(state.clone());
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .unwrap_or_else(|e| {
            eprintln!("[启动] 绑定 {} 失败: {}", addr, e);
            std::process::exit(1);
        });

    // 发版邮件改为「默认关闭，仅手动触发」：
    // 不再在启动时自动群发；管理员通过 /api/v2/admin/push-update 主动推送。
    // （maybe_notify_new_version 保留供需要自动化的部署自行接线。）

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .unwrap_or_else(|e| {
        eprintln!("[启动] 服务异常退出: {}", e);
        std::process::exit(1);
    });
}
