//! 环境检测上报 —— 契约层移植自 `kc/security/EnvReportService.cpp` 的**对外数据口径**。
//!
//! 🔴 PIPL 口径（与 C++ 红线一致）：默认**不检测、不上报**。本模块不会自行读取
//!    系统信息、进程列表、硬件指纹或 IP；只提供「调用方显式传入数据 → 组包 → 发送」
//!    的通道。总开关只认精确值 `KUN_ENV_REPORT=1`；未开启时所有上报入口都是 no-op。
//!    即使显式开启，[`report_basic`] 也只采集 OS / 架构 / 版本号三类非敏感字段。
//!
//! 签名 / 盐值与服务端 `util.rs` 逐字一致：
//!   key = SHA256(order(seed_store))；sig = hex(HMAC_SHA256(key, nonce + "|" + payload))；
//!   answer = puzzle 运算结果拼 puzzle_salt()。

use serde_json::{json, Value};

use crate::net::{ApiClient, ApiResult};

pub const ENV_REPORT_FLAG: &str = "KUN_ENV_REPORT";

pub fn enabled() -> bool {
    std::env::var(ENV_REPORT_FLAG).map(|v| v == "1").unwrap_or(false)
}

// ───────────────────── 服务端同款签名 / 盐值 ─────────────────────

pub const ENV_REPORT_SEED_STORE: [&str; 8] =
    ["t-En", "ort-", "KunC", "-Sig", "lien", "2027", "nKey", "vRep"];
pub const ENV_REPORT_SEED_ORDER: [usize; 8] = [2, 4, 0, 7, 1, 5, 3, 6];

pub fn env_report_key() -> [u8; 32] {
    let seed: String = ENV_REPORT_SEED_ORDER.iter().map(|&i| ENV_REPORT_SEED_STORE[i]).collect();
    crate::crypto::sha256(seed.as_bytes())
}

/// hex(HMAC_SHA256(key, nonce + "|" + payload))，与服务端 `util::env_sign` 一致。
pub fn env_sign(nonce: &str, body: &str) -> String {
    let data = format!("{}|{}", nonce, body);
    hex::encode(crate::crypto::hmac_sha256(&env_report_key(), data.as_bytes()))
}

pub const ENV_PUZZLE_SALT_STORE: [&str; 7] = ["-En", "reh", "Kun", "-Fi", "v20", "ose", "27"];
pub const ENV_PUZZLE_SALT_ORDER: [usize; 7] = [2, 3, 1, 5, 0, 4, 6];

pub fn puzzle_salt() -> String {
    ENV_PUZZLE_SALT_ORDER.iter().map(|&i| ENV_PUZZLE_SALT_STORE[i]).collect()
}

/// 解 `"a + b"` / `"a - b"` / `"a * b"`，返回服务端期望的 `结果 + puzzle_salt()`。
pub fn solve_puzzle(puzzle: &str) -> Option<String> {
    let parts: Vec<&str> = puzzle.split_whitespace().collect();
    if parts.len() != 3 {
        return None;
    }
    let a = parts[0].parse::<i64>().ok()?;
    let b = parts[2].parse::<i64>().ok()?;
    let result = match parts[1] {
        "+" => a.checked_add(b)?,
        "-" => a.checked_sub(b)?,
        "*" => a.checked_mul(b)?,
        _ => return None,
    };
    Some(format!("{}{}", result, puzzle_salt()))
}

// ───────────────────── 上报数据结构 ─────────────────────

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvReport {
    /// 挑战 nonce（来自 /api/v2/client/env/challenge）；保留字段供调用方显式指定。
    pub nonce: String,
    /// 等级：info / warn / high（C++ level 口径）
    pub level: String,
    /// 信号名（如 multi_instance / debugger / emulator）
    pub signal: String,
    /// 人类可读详情（调用方提供；不得塞入密码/令牌/身份证等敏感信息）
    pub detail: String,
    /// 客户端构建号
    pub build: String,
}

impl EnvReport {
    /// 组包（旧口径，含 nonce）：字段白名单，绝不自动补 IP / 用户名 / 路径等敏感字段。
    pub fn to_json(&self) -> Value {
        json!({
            "nonce": self.nonce,
            "level": self.level,
            "signal": self.signal,
            "detail": self.detail.chars().take(2000).collect::<String>(),
            "build": self.build,
            "v": 1,
        })
    }

    /// 上报 payload：与服务端白名单一致，不含 nonce（nonce 单独放在外层并参与签名）。
    pub fn to_json_without_nonce(&self) -> Value {
        json!({
            "level": self.level,
            "signal": self.signal,
            "detail": self.detail.chars().take(2000).collect::<String>(),
            "build": self.build,
            "v": 1,
        })
    }

    pub fn valid(&self) -> bool {
        !self.nonce.is_empty() && !self.signal.is_empty() && !self.level.is_empty()
    }
}

/// 传输抽象：默认不提供挑战获取能力，保持旧实现可编译；真实实现见 [`ApiEnvReportTransport`]。
pub trait EnvReportTransport {
    fn post(&mut self, path: &str, body: &Value) -> ApiResult;

    /// 返回 `(nonce, puzzle)`；默认 None = 无法获取挑战时不上报（失败关闭）。
    fn fetch_challenge(&mut self, anonymous: bool) -> Option<(String, String)> {
        let _ = anonymous;
        None
    }
}

/// 显式开启后允许采集的**非敏感**环境信息（不采集路径、用户名、IP、进程/硬件指纹）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BasicEnvironment {
    pub os: String,
    pub arch: String,
    pub app_version: String,
}

impl BasicEnvironment {
    pub fn to_detail(&self) -> String {
        format!("os={} arch={} app={}", self.os, self.arch, self.app_version)
    }
}

/// 只在显式调用时执行；本函数自身不检查开关（由调用方按 enabled() 决策）。
pub fn collect_basic_environment(app_version: &str) -> BasicEnvironment {
    BasicEnvironment {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        app_version: app_version.to_string(),
    }
}

pub struct EnvReportService<T: EnvReportTransport> {
    transport: T,
}

impl<T: EnvReportTransport> EnvReportService<T> {
    pub fn new(transport: T) -> Self {
        Self { transport }
    }

    /// 显式上报：开关关闭 / 字段不全 / 取不到挑战 → 返回 false 且**不发包**。
    pub fn report(&mut self, report: &EnvReport) -> bool {
        if !enabled() || !report_complete(report) {
            return false;
        }
        let Some((nonce, puzzle)) = self.transport.fetch_challenge(false) else {
            return false;
        };
        self.report_with_challenge(report, &nonce, &puzzle)
    }

    /// 已持有挑战时直接上报（供 `report_basic` 复用同一次挑战）。
    pub fn report_with_challenge(&mut self, report: &EnvReport, nonce: &str, puzzle: &str) -> bool {
        if !enabled() || !report_complete(report) || nonce.is_empty() {
            return false;
        }
        let payload = serde_json::to_string(&report.to_json_without_nonce()).unwrap_or_default();
        if payload.is_empty() {
            return false;
        }
        let body = json!({
            "nonce": nonce,
            "payload": payload,
            "sig": env_sign(nonce, &payload),
            "answer": solve_puzzle(puzzle).unwrap_or_default(),
        });
        self.transport.post("/api/v2/client/env/report", &body).ok
    }

    /// 匿名挑战应答（不携带登录态）。nonce 为空时不发包。
    pub fn answer_anonymous_challenge(&mut self, nonce: &str, answer: &str) -> bool {
        if !enabled() || nonce.is_empty() || answer.is_empty() {
            return false;
        }
        let res = self.transport.post(
            "/api/v2/client/env/anonymous",
            &json!({ "nonce": nonce, "answer": answer }),
        );
        res.ok
    }
}

fn report_complete(report: &EnvReport) -> bool {
    !report.level.is_empty()
        && !report.signal.is_empty()
        && !report.detail.is_empty()
        && !report.build.is_empty()
}

/// 真实 HTTP 传输：包装 [`ApiClient`]，复用握手签名 / 登录态。
pub struct ApiEnvReportTransport {
    client: ApiClient,
}

impl ApiEnvReportTransport {
    pub fn new(base_url: &str) -> Self {
        Self { client: ApiClient::new(base_url) }
    }

    pub fn with_client(client: ApiClient) -> Self {
        Self { client }
    }

    /// `token` 可以是裸 token，也可以是完整的 `Bearer ...` 值。
    pub fn set_auth_token(&mut self, token: &str) {
        let token = token.trim();
        if token.is_empty() {
            return;
        }
        if token.get(..7).map(|p| p.eq_ignore_ascii_case("Bearer ")).unwrap_or(false) {
            self.client.set_auth_token(token);
        } else {
            self.client.set_auth_token(&format!("Bearer {}", token));
        }
    }

    pub fn client(&self) -> &ApiClient {
        &self.client
    }

    pub fn client_mut(&mut self) -> &mut ApiClient {
        &mut self.client
    }
}

impl EnvReportTransport for ApiEnvReportTransport {
    fn post(&mut self, path: &str, body: &Value) -> ApiResult {
        // env/challenge、env/report 都在服务端 SIG_REQUIRED_PATHS 中，必须先握手拿 sid/secret。
        if !self.client.signed_in() {
            if let Err(e) = self.client.ensure_session() {
                return ApiResult { error: e.to_string(), ..Default::default() };
            }
        }
        let bytes = serde_json::to_vec(body).unwrap_or_default();
        self.client.post_json(path, &bytes)
    }

    fn fetch_challenge(&mut self, anonymous: bool) -> Option<(String, String)> {
        if !self.client.signed_in() && self.client.ensure_session().is_err() {
            return None;
        }
        let path = if anonymous {
            "/api/v2/client/env/challenge-anon"
        } else {
            "/api/v2/client/env/challenge"
        };
        let result = self.client.post_json(path, b"{}");
        if !result.ok {
            return None;
        }
        let doc = result.body_json()?;
        let data = doc.get("data")?;
        let nonce = data.get("nonce")?.as_str()?.trim().to_string();
        let puzzle = data.get("puzzle")?.as_str()?.trim().to_string();
        if nonce.is_empty() || puzzle.is_empty() {
            return None;
        }
        Some((nonce, puzzle))
    }
}

/// 显式开启后的最小上报：只发 OS / 架构 / 版本号，不采集路径、用户、IP、进程或硬件指纹。
pub fn report_basic(app_version: &str) -> bool {
    report_basic_with_token(app_version, None)
}

/// 带登录态的版本：env/challenge 与 env/report 在服务端都要求 JWT，
/// 未登录时会走匿名挑战（不同接口），这里由调用方决定是否传入 token。
pub fn report_basic_with_token(app_version: &str, auth_token: Option<&str>) -> bool {
    if !enabled() {
        return false;
    }
    let mut transport = ApiEnvReportTransport::new(&crate::config::client_config::server_url());
    if let Some(token) = auth_token {
        transport.set_auth_token(token);
    }
    let Some((nonce, puzzle)) = transport.fetch_challenge(false) else {
        return false;
    };
    let detail = collect_basic_environment(app_version).to_detail();
    let report = EnvReport {
        nonce: nonce.clone(),
        level: "info".to_string(),
        signal: "client_environment".to_string(),
        detail,
        build: app_version.to_string(),
    };
    let mut service = EnvReportService::new(transport);
    service.report_with_challenge(&report, &nonce, &puzzle)
}

#[cfg(test)]
mod tests {
    use super::*;

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct EnvGuard(Option<String>);

    impl EnvGuard {
        fn new() -> Self {
            let guard = Self(std::env::var(ENV_REPORT_FLAG).ok());
            unsafe { std::env::remove_var(ENV_REPORT_FLAG) }
            guard
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.0 {
                    Some(v) => std::env::set_var(ENV_REPORT_FLAG, v),
                    None => std::env::remove_var(ENV_REPORT_FLAG),
                }
            }
        }
    }

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[derive(Default)]
    struct Fake {
        calls: Vec<(String, Value)>,
        challenges: usize,
        challenge: Option<(String, String)>,
        ok: bool,
    }

    impl EnvReportTransport for Fake {
        fn post(&mut self, path: &str, body: &Value) -> ApiResult {
            self.calls.push((path.to_string(), body.clone()));
            ApiResult { ok: self.ok, status: if self.ok { 200 } else { 500 }, ..Default::default() }
        }

        fn fetch_challenge(&mut self, _anonymous: bool) -> Option<(String, String)> {
            self.challenges += 1;
            self.challenge.clone()
        }
    }

    fn report() -> EnvReport {
        EnvReport {
            nonce: "n".into(),
            level: "info".into(),
            signal: "test".into(),
            detail: "x".into(),
            build: "3.1.7".into(),
        }
    }

    #[test]
    fn report_is_noop_when_disabled() {
        let _lock = env_lock();
        let _guard = EnvGuard::new();
        assert!(!enabled());
        let mut svc = EnvReportService::new(Fake { ok: true, ..Default::default() });
        assert!(!svc.report(&report()));
        assert!(!svc.answer_anonymous_challenge("n", "a"));
        let transport = Fake { ok: true, ..Default::default() };
        assert!(!report_basic("3.1.7"));
        assert!(transport.calls.is_empty() && transport.challenges == 0);
    }

    #[test]
    fn basic_environment_is_minimal() {
        let env = collect_basic_environment("3.1.7");
        assert_eq!(env.app_version, "3.1.7");
        assert!(!env.os.is_empty() && !env.arch.is_empty());
        let detail = env.to_detail();
        assert!(detail.contains("app=3.1.7"));
        assert!(!detail.contains("USERPROFILE") && !detail.contains("C:\\"));
    }

    #[test]
    fn report_json_allowlist() {
        let report = report();
        let v = report.to_json();
        assert_eq!(v["nonce"], "n");
        assert_eq!(v["v"], 1);
        assert_eq!(v.as_object().unwrap().len(), 6);
        let payload = report.to_json_without_nonce();
        assert!(payload.get("nonce").is_none());
        assert_eq!(payload.as_object().unwrap().len(), 5);
        assert!(report.valid());
        assert!(!EnvReport::default().valid());
    }

    #[test]
    fn solve_puzzle_handles_add_sub_mul() {
        let salt = puzzle_salt();
        assert_eq!(salt, "Kun-Firehose-Env2027");
        assert_eq!(solve_puzzle("3 + 4").as_deref(), Some(format!("7{}", salt).as_str()));
        assert_eq!(solve_puzzle("9 - 2").as_deref(), Some(format!("7{}", salt).as_str()));
        assert_eq!(solve_puzzle("3 * 4").as_deref(), Some(format!("12{}", salt).as_str()));
        assert!(solve_puzzle("3 / 4").is_none());
        assert!(solve_puzzle("garbage").is_none());
    }

    #[test]
    fn env_sign_matches_server_vector() {
        assert_eq!(hex::encode(env_report_key()).len(), 64);
        assert_eq!(
            env_sign("nonce-1", "{\"level\":\"info\"}"),
            "a20e22e6a270961950df0e76f9843aadc33a4b7afdbcc092a9897f44cc1f5efc"
        );
    }

    #[test]
    fn report_sends_signed_payload_with_challenge() {
        let _lock = env_lock();
        let _guard = EnvGuard::new();
        unsafe { std::env::set_var(ENV_REPORT_FLAG, "1") }
        assert!(enabled());

        let mut svc = EnvReportService::new(Fake {
            challenge: Some(("abc123".into(), "2 * 6".into())),
            ok: true,
            ..Default::default()
        });
        assert!(svc.report(&report()));
        assert_eq!(svc.transport.challenges, 1);
        assert_eq!(svc.transport.calls.len(), 1);
        let (path, body) = &svc.transport.calls[0];
        assert_eq!(path, "/api/v2/client/env/report");
        assert_eq!(body["nonce"], "abc123");
        assert_eq!(body["answer"], format!("12{}", puzzle_salt()));
        let payload = body["payload"].as_str().unwrap();
        assert!(!payload.contains("nonce"));
        assert_eq!(body["sig"], env_sign("abc123", payload));
    }

    #[test]
    fn report_fails_closed_without_challenge() {
        let _lock = env_lock();
        let _guard = EnvGuard::new();
        unsafe { std::env::set_var(ENV_REPORT_FLAG, "1") }
        let mut svc = EnvReportService::new(Fake { ok: true, ..Default::default() });
        assert!(!svc.report(&report()));
        assert!(svc.transport.calls.is_empty());
    }
}
