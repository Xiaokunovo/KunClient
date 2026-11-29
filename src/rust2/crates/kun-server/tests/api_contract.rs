//! 服务端 HTTP 契约集成测试（进程内 axum Router，内存 SQLite）。
//! 覆盖：health、签名守卫、登录成败、JWT 保护路由、订阅未登录 401、
//! 发验证码 IP 限流、请求体体积上限、/api 404 形状。

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use kun_server::config::{
    AdminSeed, Config, DeveloperSeed, EncConfig, MailConfig, PaymentConfig, SubscriptionConfig,
};
use kun_server::db::Db;
use kun_server::mail::Mailer;
use kun_server::state::AppState;
use serde_json::{json, Value};
use tower::ServiceExt;

struct TestServer {
    app: axum::Router,
    #[allow(dead_code)]
    state: Arc<AppState>,
    _dir: tempfile::TempDir,
}

fn test_server() -> TestServer {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = Config {
        port: 0,
        host: "127.0.0.1".to_string(),
        jwt_secret: "test-jwt-secret-0123456789abcdef".to_string(),
        public_url: "http://localhost".to_string(),
        db_path: None,
        admin_email: String::new(),
        admin: AdminSeed {
            username: "admin".to_string(),
            password: "admin-test-pass".to_string(),
            sync: false,
        },
        developer: DeveloperSeed::default(),
        mail: MailConfig::default(), // enabled=false：send-code 返回 503，不触网
        subscription: SubscriptionConfig::default(),
        payment: PaymentConfig::default(),
        enc: EncConfig::default(),
        server_root: dir.path().to_path_buf(),
        assets_dir: dir.path().join("assets"),
        client_log_dir: dir.path().join("client-logs"),
    };
    let db = Arc::new(Db::open(&dir.path().join("test.sqlite")).expect("db"));
    let mail = Mailer::from_config(&config.mail);
    let state = AppState::new(config, db, mail);
    kun_server::bootstrap::bootstrap(&state).expect("bootstrap");
    let app = kun_server::build_router(state.clone());
    TestServer { app, state, _dir: dir }
}

async fn send(app: &axum::Router, req: Request<Body>) -> (StatusCode, Value, axum::http::HeaderMap) {
    let resp = app.clone().oneshot(req).await.expect("oneshot");
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.expect("body").to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value, headers)
}

struct Sig {
    sid: String,
    secret: String,
}

async fn handshake(app: &axum::Router) -> Sig {
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/client/handshake")
        .body(Body::empty())
        .unwrap();
    let (status, v, _) = send(app, req).await;
    assert_eq!(status, StatusCode::OK, "handshake: {v}");
    Sig {
        sid: v["data"]["sid"].as_str().expect("sid").to_string(),
        secret: v["data"]["secret"].as_str().expect("secret").to_string(),
    }
}

fn signed_request(sig: &Sig, method: &str, path: &str, body: Vec<u8>) -> Request<Body> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .to_string();
    let nonce = format!(
        "n{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let body_hash = kun_server::util::sha256_hex(&body);
    let msg = format!("{}\n{}\n{}\n{}\n{}", ts, nonce, method, path, body_hash);
    let signature = kun_server::util::hmac_sha256_base64(sig.secret.as_bytes(), &msg);
    Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-sig-sid", &sig.sid)
        .header("x-sig-ts", &ts)
        .header("x-sig-nonce", &nonce)
        .header("x-sig", &signature)
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
async fn v1_login_route_is_dispatched_not_404() {
    let s = test_server();
    let req = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"username":"x","password":"y"}"#))
        .unwrap();
    let resp = s.app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    assert_ne!(status, StatusCode::NOT_FOUND, "v1 路径不应 404: {v}");
    // v1Rewritten 让 sigGuard 放行，请求应到达登录业务处理器（401 或 200 都算通），
    // 而不是 SIG_REQUIRED / NOT_FOUND。
    assert_ne!(v["code"], "NOT_FOUND", "v1 路径不应落 404: {v}");
    assert_ne!(v["code"], "SIG_REQUIRED", "v1 重写请求应跳过签名守卫: {v}");
}

#[tokio::test]
async fn console_root_with_trailing_slash_is_served() {
    let s = test_server();
    let console_dir = s.state.config.server_root.join("console");
    std::fs::create_dir_all(&console_dir).unwrap();
    std::fs::write(console_dir.join("index.html"), "<html>console</html>").unwrap();
    for path in ["/console", "/console/"] {
        let req = Request::builder().uri(path).body(Body::empty()).unwrap();
        let resp = s.app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{}", path);
    }
}

#[tokio::test]
async fn health_ok() {
    let s = test_server();
    let req = Request::builder()
        .uri("/api/v2/health")
        .body(Body::empty())
        .unwrap();
    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(v["status"], "ok");
}

#[tokio::test]
async fn unknown_api_returns_json_404() {
    let s = test_server();
    let req = Request::builder()
        .uri("/api/v2/definitely-not-a-route")
        .body(Body::empty())
        .unwrap();
    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(v["success"], false);
    assert_eq!(v["code"], "NOT_FOUND");
}

#[tokio::test]
async fn login_requires_client_signature() {
    let s = test_server();
    let body = serde_json::to_vec(&json!({
        "username": "admin",
        "password": "admin-test-pass",
    }))
    .unwrap();
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap();
    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(v["code"], "SIG_REQUIRED");
}

#[tokio::test]
async fn login_wrong_password_is_401() {
    let s = test_server();
    let sig = handshake(&s.app).await;
    let body = serde_json::to_vec(&json!({
        "username": "admin",
        "password": "wrong-password",
    }))
    .unwrap();
    let req = signed_request(&sig, "POST", "/api/v2/login", body);
    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{v}");
    assert_eq!(v["success"], false);
}

#[tokio::test]
async fn login_success_then_profile_with_bearer() {
    let s = test_server();
    let sig = handshake(&s.app).await;
    let body = serde_json::to_vec(&json!({
        "username": "admin",
        "password": "admin-test-pass",
    }))
    .unwrap();
    let req = signed_request(&sig, "POST", "/api/v2/login", body);
    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::OK, "login: {v}");
    assert_eq!(v["success"], true);
    let token = v["data"]["token"].as_str().expect("token").to_string();
    assert!(!token.is_empty());
    assert_eq!(v["data"]["username"], "admin");

    // 无 token → 401 NO_TOKEN
    let req = Request::builder()
        .uri("/api/v2/profile")
        .body(Body::empty())
        .unwrap();
    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(v["code"], "NO_TOKEN");

    // 带 token → 200 + 账号信息
    let req = Request::builder()
        .uri("/api/v2/profile")
        .header(header::AUTHORIZATION, format!("Bearer {}", token))
        .body(Body::empty())
        .unwrap();
    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::OK, "profile: {v}");
    assert_eq!(v["success"], true);
    assert_eq!(v["data"]["username"], "admin");
    assert_eq!(v["data"]["role"], "admin");
}

#[tokio::test]
async fn subscription_me_without_token_is_401() {
    let s = test_server();
    let sig = handshake(&s.app).await;
    let req = signed_request(&sig, "GET", "/api/v2/subscription/me", Vec::new());
    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{v}");
    assert_eq!(v["code"], "NO_TOKEN");
}

#[tokio::test]
async fn send_code_is_rate_limited_per_ip() {
    let s = test_server();
    let mut last_status = None;
    for i in 0..9 {
        let body = serde_json::to_vec(&json!({
            "email": format!("rate-limit-{}@example.com", i),
            "type": "register",
        }))
        .unwrap();
        let req = Request::builder()
            .method("POST")
            .uri("/api/v2/auth/send-code")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .unwrap();
        let (status, v, _) = send(&s.app, req).await;
        if i < 8 {
            assert_ne!(status, StatusCode::TOO_MANY_REQUESTS, "request {i}: {v}");
        }
        last_status = Some((status, v));
    }
    let (status, v) = last_status.expect("last");
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{v}");
    assert_eq!(v["code"], "RATE_LIMITED");
}

#[tokio::test]
async fn global_body_limit_is_1mb() {
    let s = test_server();
    let big = vec![b'a'; 1024 * 1024 + 1];
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(big))
        .unwrap();
    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(v["code"], "PAYLOAD_TOO_LARGE");
}

#[tokio::test]
async fn client_logs_body_limit_is_8mb() {
    let s = test_server();
    let big = vec![b'a'; 8 * 1024 * 1024 + 1];
    let req = Request::builder()
        .method("POST")
        .uri("/api/v2/client/logs")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(big))
        .unwrap();
    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(v["code"], "PAYLOAD_TOO_LARGE");
}

// ─────────────────────────── 账号自助注销（仅官网控制台） ───────────────────────────

/// 直接用 SQL 插一个用户（测试用）：免掉验证码与签名环节。
fn seed_user(state: &Arc<AppState>, username: &str, password: &str, email: &str) -> i64 {
    state
        .db
        .run(
            "INSERT INTO users (username, password, email, role, status) VALUES (?, ?, ?, 'user', 'active')",
            vec![
                username.into(),
                kun_server::routes::hash_password(password).into(),
                email.into(),
            ],
        )
        .expect("insert user");
    state.db.last_insert_rowid()
}

/// 直接签发 token（同 sign_token 的 claim 口径），省掉登录与签名守卫。
fn token_of(state: &Arc<AppState>, id: i64, username: &str) -> String {
    kun_server::auth::sign_token(state.as_ref(), id, username, "user")
}

async fn authed(app: &axum::Router, method: &str, path: &str, token: &str, body: Option<Value>) -> (StatusCode, Value) {
    let mut b = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {}", token));
    let payload = match body {
        Some(v) => {
            b = b.header(header::CONTENT_TYPE, "application/json");
            serde_json::to_vec(&v).unwrap()
        }
        None => Vec::new(),
    };
    let (status, v, _) = send(app, b.body(Body::from(payload)).unwrap()).await;
    (status, v)
}

#[tokio::test]
async fn delete_account_preview_requires_auth() {
    let s = test_server();
    let req = Request::builder()
        .uri("/api/v2/user/account/delete-preview")
        .body(Body::empty())
        .unwrap();
    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{v}");
    assert_eq!(v["code"], "NO_TOKEN");
}

#[tokio::test]
async fn delete_account_by_password_removes_every_row() {
    let s = test_server();
    let uid = seed_user(&s.state, "bye_user", "bye-pass-123", "bye@example.com");
    // 造一些关联数据：密钥 / 登录日志 / 使用日志 / 环境上报 / 环境封禁 / 模块 / 申诉
    let _ = s.state.db.run(
        "INSERT INTO license_keys (key_code, user_id, status) VALUES ('KUN-BYE1-BYE2-BYE3', ?, 'active')",
        vec![uid.into()],
    );
    let _ = s.state.db.run(
        "INSERT INTO login_logs (user_id, username, status, ip_address, login_app) VALUES (?, 'bye_user', 'success', '1.2.3.4', 'KunClient')",
        vec![uid.into()],
    );
    let _ = s.state.db.run(
        "INSERT INTO usage_logs (user_id, username, feature, detail, ip_address) VALUES (?, 'bye_user', 'edl', 'x', '1.2.3.4')",
        vec![uid.into()],
    );
    let _ = s.state.db.run(
        "INSERT INTO env_reports (user_id, username, level, signal, detail) VALUES (?, 'bye_user', 'high', 'debugger', '')",
        vec![uid.into()],
    );
    let _ = s.state.db.run(
        "INSERT INTO env_bans (user_id, level, days, reason) VALUES (?, 'high', 7, 'debugger')",
        vec![uid.into()],
    );
    let _ = s.state.db.run(
        "INSERT INTO user_modules (user_id, module_id) VALUES (?, 'm3')",
        vec![uid.into()],
    );
    let _ = s.state.db.run(
        "INSERT INTO appeals (user_id, username, content) VALUES (?, 'bye_user', 'please')",
        vec![uid.into()],
    );
    let token = token_of(&s.state, uid, "bye_user");

    // 预览：可以注销，需要密码与验证码两条路
    let (status, v) = authed(&s.app, "GET", "/api/v2/user/account/delete-preview", &token, None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["data"]["canDelete"], true);
    assert_eq!(v["data"]["requirePassword"], true);
    assert_eq!(v["data"]["requireEmailCode"], true);
    assert_eq!(v["data"]["impact"]["activeKeys"], 1);

    // 用户名不对 → 400
    let (status, v) = authed(
        &s.app,
        "POST",
        "/api/v2/user/account/delete",
        &token,
        Some(json!({ "confirm": "not-me", "password": "bye-pass-123" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");

    // 密码错 → 403（不能用 401：控制台会把「带 token 的 401」当登录过期踢下线），账号还在
    let (status, v) = authed(
        &s.app,
        "POST",
        "/api/v2/user/account/delete",
        &token,
        Some(json!({ "confirm": "bye_user", "password": "wrong-pass" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{v}");
    assert!(s.state.db.query_one("SELECT id FROM users WHERE id = ?", vec![uid.into()]).unwrap().is_some());

    // 正确密码 → 200，账号已删
    let (status, v) = authed(
        &s.app,
        "POST",
        "/api/v2/user/account/delete",
        &token,
        Some(json!({ "confirm": "bye_user", "password": "bye-pass-123" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["success"], true);
    assert!(s.state.db.query_one("SELECT id FROM users WHERE id = ?", vec![uid.into()]).unwrap().is_none());

    // 直接删库：该账号在所有业务表里的行都没了
    let count = |sql: &str| s.state.db.count(sql, vec![]);
    assert_eq!(count("SELECT COUNT(*) FROM login_logs"), 0, "登录日志应整行删除");
    assert_eq!(count("SELECT COUNT(*) FROM usage_logs"), 0, "使用日志应整行删除");
    assert_eq!(count("SELECT COUNT(*) FROM feature_usage"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM user_modules"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM env_reports"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM env_bans"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM appeals"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM client_logs"), 0);
    assert_eq!(
        count("SELECT COUNT(*) FROM login_logs WHERE username LIKE '已注销账号%'"),
        0,
        "不应再留下匿名化占位行"
    );

    // 卡密停用且脱钩
    let key = s
        .state
        .db
        .query_one("SELECT status, user_id FROM license_keys WHERE key_code = 'KUN-BYE1-BYE2-BYE3'", vec![])
        .unwrap()
        .expect("key row");
    assert_eq!(key["status"], "disabled");
    assert_eq!(key["user_id"], Value::Null);

    // 注销后旧 token 立即失效（ACCOUNT_GONE）
    let (status, v) = authed(&s.app, "GET", "/api/v2/profile", &token, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{v}");
    assert_eq!(v["code"], "ACCOUNT_GONE");
}

#[tokio::test]
async fn delete_account_keeps_financial_rows_but_unlinks_user() {
    let s = test_server();
    let uid = seed_user(&s.state, "buyer", "buyer-pass-1", "buyer@example.com");
    // 一笔已支付订单 + 一条订阅 + 一条订阅事件：注销后行还在，但不再指向账号
    let _ = s.state.db.run(
        "INSERT INTO subscription_orders (order_no, user_id, plan_code, amount_cents, status, paid_at) \
         VALUES ('S-TEST-1', ?, 'monthly', 2800, 'paid', datetime('now'))",
        vec![uid.into()],
    );
    let _ = s.state.db.run(
        "INSERT INTO subscriptions (user_id, plan_code, status, period_end) VALUES (?, 'monthly', 'active', datetime('now', '+30 days'))",
        vec![uid.into()],
    );
    let _ = s.state.db.run(
        "INSERT INTO subscription_events (user_id, kind, detail) VALUES (?, 'order_paid', '{}')",
        vec![uid.into()],
    );
    let token = token_of(&s.state, uid, "buyer");

    let (status, v) = authed(
        &s.app,
        "POST",
        "/api/v2/user/account/delete",
        &token,
        Some(json!({ "confirm": "buyer", "password": "buyer-pass-1" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");

    // 订单：行保留、user_id 归零（0 不指向任何账号）、金额与状态不动（收入统计不受影响）
    let order = s
        .state
        .db
        .query_one(
            "SELECT user_id, amount_cents, status FROM subscription_orders WHERE order_no = 'S-TEST-1'",
            vec![],
        )
        .unwrap()
        .expect("order must survive deletion");
    assert_eq!(order["user_id"], 0, "订单应解绑用户");
    assert_eq!(order["amount_cents"], 2800);
    assert_eq!(order["status"], "paid");

    // 订阅：标记 canceled 并脱离账号
    let sub = s
        .state
        .db
        .query_one("SELECT user_id, status, note FROM subscriptions", vec![])
        .unwrap()
        .expect("subscription row");
    assert_eq!(sub["user_id"], 0);
    assert_eq!(sub["status"], "canceled");
    assert_eq!(sub["note"], "账号注销");

    // 订阅事件：user_id 归零（审计流水保留）
    let ev = s
        .state
        .db
        .query_one("SELECT user_id, kind FROM subscription_events", vec![])
        .unwrap()
        .expect("event row");
    assert_eq!(ev["user_id"], 0);
    assert_eq!(ev["kind"], "order_paid");

    // 收入统计仍算得到这笔钱
    let summary = kun_server::subscription::stats_summary(&s.state);
    assert_eq!(summary["subscriptionRevenueTotalCents"], 2800);
}

#[tokio::test]
async fn delete_account_rejects_staff() {
    let s = test_server();
    // 默认播种的 admin 是管理员，不允许自助注销
    let admin = s
        .state
        .db
        .query_one("SELECT id, username FROM users WHERE username = 'admin'", vec![])
        .unwrap()
        .expect("admin seeded");
    let uid = admin["id"].as_i64().unwrap();
    let token = kun_server::auth::sign_token(&s.state, uid, "admin", "admin");

    let (status, v) = authed(&s.app, "GET", "/api/v2/user/account/delete-preview", &token, None).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["data"]["canDelete"], false);

    let (status, v) = authed(
        &s.app,
        "POST",
        "/api/v2/user/account/delete",
        &token,
        Some(json!({ "confirm": "admin", "password": "admin-test-pass" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{v}");
    assert!(s.state.db.query_one("SELECT id FROM users WHERE id = ?", vec![uid.into()]).unwrap().is_some());
}

// ─────────────────────────── 数据库自动整理 ───────────────────────────

#[tokio::test]
async fn maintenance_sweep_removes_expired_and_orphan_rows() {
    let s = test_server();
    // 过期验证码 + 未过期验证码
    let _ = s.state.db.run(
        "INSERT INTO verification_codes (email, code, type, expires_at) VALUES ('old@example.com', '111111', 'register', datetime('now', '-1 day'))",
        vec![],
    );
    let _ = s.state.db.run(
        "INSERT INTO verification_codes (email, code, type, expires_at) VALUES ('live@example.com', '222222', 'register', datetime('now', '+10 minutes'))",
        vec![],
    );
    // 过期 IP 封禁 + 永久封禁（NULL 不能删）
    let _ = s.state.db.run(
        "INSERT INTO banned_ips (ip, reason, created_at, expire_at) VALUES ('1.1.1.1', 'test', datetime('now'), datetime('now', '-1 hour'))",
        vec![],
    );
    let _ = s.state.db.run(
        "INSERT INTO banned_ips (ip, reason, created_at, expire_at) VALUES ('2.2.2.2', 'perm', datetime('now'), NULL)",
        vec![],
    );
    // 孤儿日志（user_id 指向不存在的账号）+ 正常日志
    let uid = seed_user(&s.state, "keeper", "keeper-pass-1", "");
    let _ = s.state.db.run(
        "INSERT INTO login_logs (user_id, username, status) VALUES (999999, 'ghost', 'success')",
        vec![],
    );
    let _ = s.state.db.run(
        "INSERT INTO login_logs (user_id, username, status) VALUES (?, 'keeper', 'success')",
        vec![uid.into()],
    );
    let _ = s.state.db.run(
        "INSERT INTO usage_logs (user_id, username, feature) VALUES (999999, 'ghost', 'edl')",
        vec![],
    );
    // 超期环境上报
    let _ = s.state.db.run(
        "INSERT INTO env_reports (user_id, username, level, signal, created_at) VALUES (?, 'keeper', 'low', 'vm', datetime('now', '-200 days'))",
        vec![uid.into()],
    );
    let _ = s.state.db.run(
        "INSERT INTO env_reports (user_id, username, level, signal, created_at) VALUES (?, 'keeper', 'low', 'vm', datetime('now'))",
        vec![uid.into()],
    );

    let rep = kun_server::maintenance::run_sweep_only(&s.state);
    assert_eq!(rep.expired_codes, 1, "只删过期验证码");
    assert_eq!(rep.expired_ip_bans, 1, "只删过期 IP 封禁，NULL 永久封禁保留");
    assert_eq!(rep.orphan_login_logs, 1, "只删孤儿登录日志");
    assert_eq!(rep.orphan_usage_logs, 1);
    assert_eq!(rep.stale_env_reports, 1, "只删超期环境上报");

    let c = |sql: &str| s.state.db.count(sql, vec![]);
    assert_eq!(c("SELECT COUNT(*) FROM verification_codes"), 1, "未过期验证码要留");
    assert_eq!(c("SELECT COUNT(*) FROM banned_ips"), 1, "永久封禁要留");
    assert_eq!(c("SELECT COUNT(*) FROM login_logs"), 1, "正常账号的日志要留");
    assert_eq!(c("SELECT COUNT(*) FROM env_reports"), 1, "新环境上报要留");
}

#[tokio::test]
async fn maintenance_vacuum_shrinks_file_after_mass_delete() {
    let s = test_server();
    // 实际打开的库文件（不是 config 里的默认值）——维护程序也必须按这个路径读大小
    let db_path = s.state.db.path().expect("temp db has a file path").to_path_buf();

    // 灌一批数据再把它们删掉 —— 删行不还空间，VACUUM 才还
    for i in 0..800 {
        let _ = s.state.db.run(
            "INSERT INTO usage_logs (user_id, username, feature, detail) VALUES (1, 'bulk', 'f', ?)",
            vec![format!("padding-{}-{}", i, "x".repeat(300)).into()],
        );
    }
    let before = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
    assert!(before > 0, "库文件应已落盘: {}", db_path.display());

    let _ = s.state.db.run("DELETE FROM usage_logs", vec![]);
    assert_eq!(s.state.db.count("SELECT COUNT(*) FROM usage_logs", vec![]), 0);

    let bytes_before = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
    let stats = kun_server::maintenance::db_stats(&s.state);
    assert_eq!(stats["fileBytes"].as_i64().unwrap_or(0), bytes_before as i64, "db_stats 必须报真实文件大小");
    assert!(
        stats["freePages"].as_i64().unwrap_or(0) > 0,
        "删完应有空闲页: {stats}"
    );

    let mut rep = kun_server::maintenance::SweepReport::default();
    kun_server::maintenance::compact(&s.state, &mut rep);
    assert!(rep.vacuumed, "应执行了 VACUUM: {:?}", rep.notes);
    assert_eq!(rep.bytes_before, bytes_before as i64);

    let after = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
    assert!(
        after < bytes_before,
        "VACUUM 后库文件应变小（{} -> {}）",
        bytes_before,
        after
    );
}

#[tokio::test]
async fn maintenance_endpoints_require_developer() {
    let s = test_server();
    // 无 token → 401
    let (status, _v, _h) = send(
        &s.app,
        Request::builder()
            .uri("/api/v2/admin/maintenance")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 普通用户 → 403（仅开发者可用）
    let uid = seed_user(&s.state, "plain", "plain-pass-1", "");
    let token = token_of(&s.state, uid, "plain");
    let (status, _v) = authed(&s.app, "GET", "/api/v2/admin/maintenance", &token, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _v) = authed(&s.app, "POST", "/api/v2/admin/maintenance/run", &token, Some(json!({}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

// ─────────────────────────── 更新签名清单 / 带票据下载 URL ───────────────────────────

fn manifest_json() -> Value {
    json!({
        "version": "3.1.8",
        "file": "KunClient-3.1.8.exe",
        "sha256": "a".repeat(64),
        "sig": "ZHVtbXktc2lnbmF0dXJl", // base64("dummy-signature")
    })
}

fn write_manifest(s: &TestServer, content: &str) {
    std::fs::create_dir_all(&s.state.config.assets_dir).unwrap();
    std::fs::write(s.state.config.assets_dir.join("update-manifest.json"), content).unwrap();
}

#[tokio::test]
async fn update_manifest_returns_only_four_validated_fields() {
    let s = test_server();
    let manifest = manifest_json();
    write_manifest(&s, &manifest.to_string());

    for path in ["/api/v2/app/update-manifest", "/api/app/update-manifest"] {
        let req = Request::builder().uri(path).body(Body::empty()).unwrap();
        let (status, v, headers) = send(&s.app, req).await;
        assert_eq!(status, StatusCode::OK, "{path}: {v}");
        assert_eq!(v["success"], true, "{path}: {v}");
        assert_eq!(v["data"]["version"], "3.1.8");
        assert_eq!(v["data"]["file"], "KunClient-3.1.8.exe");
        assert_eq!(v["data"]["sha256"], "a".repeat(64));
        assert_eq!(v["data"]["sig"], "ZHVtbXktc2lnbmF0dXJl");
        assert_eq!(v["data"].as_object().expect("data object").len(), 4, "只透传四个字段: {v}");
        assert_eq!(
            headers.get(header::CACHE_CONTROL).and_then(|h| h.to_str().ok()),
            Some("no-store"),
            "{path} 必须带 no-store"
        );
    }
}

#[tokio::test]
async fn update_manifest_missing_file_is_404() {
    let s = test_server();
    let req = Request::builder()
        .uri("/api/v2/app/update-manifest")
        .body(Body::empty())
        .unwrap();
    let (status, v, headers) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{v}");
    assert_eq!(v["success"], false);
    assert_eq!(
        headers.get(header::CACHE_CONTROL).and_then(|h| h.to_str().ok()),
        Some("no-store")
    );
}

#[tokio::test]
async fn update_manifest_is_403_when_cloud_update_closed() {
    let s = test_server();
    write_manifest(&s, &manifest_json().to_string());

    // 内测阶段
    kun_server::db::set_setting(&s.state.db, "internal_stage", "1");
    let req = Request::builder()
        .uri("/api/v2/app/update-manifest")
        .body(Body::empty())
        .unwrap();
    let (status, v, headers) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "INTERNAL_STAGE");
    assert_eq!(
        headers.get(header::CACHE_CONTROL).and_then(|h| h.to_str().ok()),
        Some("no-store")
    );

    // 云端更新开关关闭
    kun_server::db::set_setting(&s.state.db, "internal_stage", "0");
    kun_server::db::set_setting(&s.state.db, "cloud_update_enabled", "0");
    let req = Request::builder()
        .uri("/api/v2/app/update-manifest")
        .body(Body::empty())
        .unwrap();
    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(v["code"], "CLOUD_UPDATE_DISABLED");
}

#[tokio::test]
async fn update_manifest_rejects_invalid_fields() {
    let s = test_server();
    let mut bad = manifest_json();
    bad["sha256"] = json!("not-hex");
    write_manifest(&s, &bad.to_string());
    let req = Request::builder()
        .uri("/api/v2/app/update-manifest")
        .body(Body::empty())
        .unwrap();
    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(v["success"], false);
    assert!(v["message"].as_str().unwrap_or("").contains("sha256"), "{v}");
}

#[tokio::test]
async fn app_version_exposes_update_manifest_url_and_ticketed_package_url() {
    let s = test_server();
    kun_server::db::set_setting(&s.state.db, "download_url", "https://example.com/KunClient-3.1.8.exe");
    let uid = seed_user(&s.state, "updater", "updater-pass-1", "updater@example.com");
    let token = token_of(&s.state, uid, "updater");
    let sig = handshake(&s.app).await;
    let mut req = signed_request(&sig, "GET", "/api/v2/app/version", Vec::new());
    req.headers_mut().insert(header::AUTHORIZATION, format!("Bearer {}", token).parse().unwrap());

    let (status, v, _) = send(&s.app, req).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["data"]["updateManifestUrl"], "/api/v2/app/update-manifest");
    assert_eq!(v["data"]["verified"], true, "签名 + 登录才签票据: {v}");
    let ticket = v["data"]["downloadTicket"].as_str().expect("downloadTicket");
    assert!(!ticket.is_empty(), "{v}");
    let package_url = v["data"]["packageUrl"].as_str().expect("packageUrl");
    assert_eq!(
        package_url,
        format!("/api/v2/app/download/KunClient-3.1.8.exe?t={}", ticket),
        "packageUrl 应带票据且文件名已编码: {v}"
    );
}

#[tokio::test]
async fn packages_meta_reports_sha256_and_missing_returns_404() {
    let s = test_server();
    let bytes = b"tools-e2e-payload";
    std::fs::create_dir_all(s.state.config.assets_dir.join("tools")).expect("mkdir");
    std::fs::write(s.state.config.assets_dir.join("tools.zip"), bytes).expect("write tools.zip");

    let (status, v, _) = send(
        &s.app,
        Request::builder().uri("/api/v2/packages/tools/meta").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    assert_eq!(v["data"]["file"], "tools.zip");
    assert_eq!(v["data"]["size"], bytes.len() as u64);
    assert_eq!(v["data"]["sha256"], kun_server::util::sha256_hex(bytes));

    let (status, _, _) = send(
        &s.app,
        Request::builder().uri("/api/v2/packages/scrcpy/meta").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "未部署 scrcpy.zip 时 meta 应为 404");
}
