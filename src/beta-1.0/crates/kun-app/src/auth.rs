//! 登录态与签名数据解析 —— 移植自 `kc/auth/{SignCodec,RememberedCredentials,AuthSession}.cpp`。
//!
//! 口径与 C++ 逐条对齐：
//!   · `clean_hex` / `try_parse_bytes` 只认十六进制与 Base64，不做「猜二进制」；
//!   · login.dat 为 `KC1.` + base64(fixed-key XOR(UTF-8 JSON))，**是混淆不是加密**；
//!   · 两套「是否登录」：has_token() 不看时间；is_logged_in() 还要本地到期时间未到，
//!     两者都不是授权依据（服务端 401 才权威）；
//!   · 登录失败必须分类（401/403/429/5xx/协议/网络），UI 不能靠文案猜；
//!   · in-flight 60s 自愈、login generation 丢弃迟到结果、SIG_* 最多重试一轮。
//!
//! 本模块不依赖 Qt：网络通过 [`AuthTransport`] 注入，测试用内存假传输。

use std::path::{Path, PathBuf};

use base64::Engine;
use kun_core::Result as KResult;
use serde_json::{json, Value};

use crate::net::ApiResult;

const FILE_MAGIC: &str = "KC1.";
const XOR_KEY: &[u8] = b"KunClient-login-state-obfuscation-key";
const LOGIN_IN_FLIGHT_TIMEOUT_MS: i64 = 60 * 1000;

pub fn unix_now_ms() -> i64 {
    crate::time_util::unix_now_ms()
}

// ─────────────────────────── SignCodec ───────────────────────────

/// 清掉十六进制里的空格/冒号/连字符/制表/换行/0x 前缀。
pub fn clean_hex(text: &str) -> String {
    let mut s: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ':' && *c != '-')
        .collect();
    if s.len() >= 2 && (s.starts_with("0x") || s.starts_with("0X")) {
        s.drain(..2);
    }
    s
}

/// 文本 → 字节：先按十六进制，再按 Base64；两者都不认识返回 None。
pub fn try_parse_bytes(text: &str) -> Option<Vec<u8>> {
    let hex = clean_hex(text);
    if !hex.is_empty() && hex.len() % 2 == 0 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let mut out = Vec::with_capacity(hex.len() / 2);
        let bytes = hex.as_bytes();
        for i in (0..bytes.len()).step_by(2) {
            let hi = (bytes[i] as char).to_digit(16)? as u8;
            let lo = (bytes[i + 1] as char).to_digit(16)? as u8;
            out.push((hi << 4) | lo);
        }
        return Some(out);
    }
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() >= 8 {
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(compact.as_bytes()) {
            if !bytes.is_empty() {
                return Some(bytes);
            }
        }
    }
    None
}

// ───────────────────── login.dat 混淆（不是加密） ─────────────────────

fn xor_in_place(data: &mut [u8]) {
    for (i, b) in data.iter_mut().enumerate() {
        *b ^= XOR_KEY[i % XOR_KEY.len()];
    }
}

pub fn obfuscate(plain: &[u8]) -> String {
    let mut bytes = plain.to_vec();
    xor_in_place(&mut bytes);
    format!("{}{}", FILE_MAGIC, base64::engine::general_purpose::STANDARD.encode(bytes))
}

pub fn deobfuscate(text: &str) -> Option<Vec<u8>> {
    let encoded = text.strip_prefix(FILE_MAGIC)?;
    let mut bytes = base64::engine::general_purpose::STANDARD.decode(encoded.as_bytes()).ok()?;
    xor_in_place(&mut bytes);
    Some(bytes)
}

// ───────────────────── 登录结果分类 ─────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LoginOutcome {
    Ok,
    #[default]
    Invalid,
    BadCredentials,
    Banned,
    TwoFactor,
    RateLimited,
    ServerBusy,
    Protocol,
    Network,
    Unknown,
}

#[derive(Debug, Clone, Default)]
pub struct LoginResult {
    pub outcome: LoginOutcome,
    pub message: String,
    pub code: String,
    pub username: String,
    pub role: String,
    // Banned
    pub banned_until: String,
    pub permanent: bool,
    pub appeal_status: String,
    // TwoFactor
    pub two_factor_ticket: String,
    pub masked_email: String,
}

impl LoginResult {
    pub fn ok(&self) -> bool {
        self.outcome == LoginOutcome::Ok
    }
    pub fn is_auth_rejection(&self) -> bool {
        matches!(self.outcome, LoginOutcome::BadCredentials | LoginOutcome::Banned | LoginOutcome::TwoFactor)
    }
    pub fn is_network_failure(&self) -> bool {
        self.outcome == LoginOutcome::Network
    }
    fn with(outcome: LoginOutcome, message: impl Into<String>) -> Self {
        Self { outcome, message: message.into(), ..Default::default() }
    }
}

fn str_field(v: &Value, key: &str) -> String {
    crate::json_util::str_field(v, key)
}

fn first_nonempty(a: String, b: String) -> String {
    crate::json_util::first_nonempty(a, b)
}

/// 把失败响应翻译成分类结果（对应 C++ `classifyFailure`）。
pub fn classify_failure(res: &ApiResult, body: &Value) -> LoginResult {
    let code = if !res.error_code.is_empty() {
        res.error_code.clone()
    } else {
        str_field(body, "code")
    };
    let message = if !res.error.is_empty() {
        res.error.clone()
    } else {
        let m = str_field(body, "message");
        if m.is_empty() {
            format!("登录失败（HTTP {}）", res.status)
        } else {
            m
        }
    };
    let mut result = LoginResult::with(LoginOutcome::Unknown, message);
    result.code = code.clone();

    if res.status == 0 || res.status >= 600 {
        result.outcome = if code.starts_with("SIG_") { LoginOutcome::Protocol } else { LoginOutcome::Network };
        return result;
    }
    if code.starts_with("SIG_") || code == "TOKEN_INVALID" || code == "DECRYPT_FAILED" {
        result.outcome = LoginOutcome::Protocol;
        return result;
    }
    result.outcome = match res.status {
        400 | 401 if code == "BANNED" => LoginOutcome::Banned,
        400 | 401 => LoginOutcome::BadCredentials,
        403 if code == "BANNED" => LoginOutcome::Banned,
        403 if code == "2FA_REQUIRED" => LoginOutcome::TwoFactor,
        403 => LoginOutcome::BadCredentials,
        429 => LoginOutcome::RateLimited,
        500..=599 => LoginOutcome::ServerBusy,
        _ => LoginOutcome::Unknown,
    };
    if result.outcome == LoginOutcome::Banned {
        result.banned_until = first_nonempty(str_field(body, "bannedUntil"), str_field(body, "until"));
        result.permanent = body.get("permanent").and_then(Value::as_bool).unwrap_or(false)
            || body.get("isPermanent").and_then(Value::as_bool).unwrap_or(false);
        if let Some(appeal) = body.get("appeal") {
            result.appeal_status = str_field(appeal, "status");
        } else {
            result.appeal_status = str_field(body, "appealStatus");
        }
    }
    if result.outcome == LoginOutcome::TwoFactor {
        result.two_factor_ticket = first_nonempty(str_field(body, "ticket"), str_field(body, "twoFactorTicket"));
        result.masked_email = first_nonempty(str_field(body, "maskedEmail"), str_field(body, "email"));
    }
    result
}

/// 解析成功响应。data 不完整 → Protocol。
pub fn parse_success_body(body: &[u8]) -> (LoginResult, Value) {
    let doc: Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => return (LoginResult::with(LoginOutcome::Protocol, "服务器返回格式异常"), Value::Null),
    };
    if !doc.get("success").and_then(Value::as_bool).unwrap_or(false) {
        return (
            classify_failure(&ApiResult { ok: false, status: 400, body: body.to_vec(), ..Default::default() }, &doc),
            Value::Null,
        );
    }
    let data = doc.get("data").cloned().unwrap_or(Value::Null);
    let token = str_field(&data, "token");
    let username = str_field(&data, "username");
    let role = str_field(&data, "role");
    if token.is_empty() || username.is_empty() {
        return (LoginResult::with(LoginOutcome::Protocol, "登录响应缺少必要字段"), Value::Null);
    }
    let mut result = LoginResult::with(LoginOutcome::Ok, str_field(&doc, "message"));
    if result.message.is_empty() {
        result.message = "登录成功".to_string();
    }
    result.username = username;
    result.role = role;
    (result, data)
}

// ───────────────────── 传输抽象（便于离线测试） ─────────────────────

pub trait AuthTransport {
    fn handshake(&mut self) -> KResult<()>;
    fn post(&mut self, path: &str, body: &Value) -> ApiResult;
    fn set_auth_token(&mut self, header: &str);
    /// 让已有的握手会话失效，下一次 `handshake` 必须重新握手。
    /// 登录失败重试（`SIG_*`）前调用；离线测试的假传输用默认空实现即可。
    fn reset_session(&mut self) {}
}

pub struct ApiClientTransport(pub crate::net::ApiClient);

impl AuthTransport for ApiClientTransport {
    fn handshake(&mut self) -> KResult<()> {
        // 复用全局握手会话（启动预热 / 上一次请求建立的），没有才真的握手。
        self.0.ensure_session()
    }
    fn post(&mut self, path: &str, body: &Value) -> ApiResult {
        let bytes = serde_json::to_vec(body).unwrap_or_default();
        self.0.post_json(path, &bytes)
    }
    fn set_auth_token(&mut self, header: &str) {
        self.0.set_auth_token(header);
    }
    fn reset_session(&mut self) {
        self.0.invalidate_cached_session();
    }
}

// ───────────────────── AuthSession ─────────────────────

pub struct AuthSession {
    username: String,
    token: String,
    role: String,
    signature: String,
    entitlement: Value,
    expires_at_ms: i64,
    in_flight: bool,
    in_flight_started_ms: i64,
    generation: u64,
    dir_override: Option<PathBuf>,
}

impl Default for AuthSession {
    fn default() -> Self {
        Self::new()
    }
}

impl AuthSession {
    pub fn new() -> Self {
        Self {
            username: String::new(),
            token: String::new(),
            role: String::new(),
            signature: String::new(),
            entitlement: Value::Null,
            expires_at_ms: 0,
            in_flight: false,
            in_flight_started_ms: 0,
            generation: 0,
            dir_override: None,
        }
    }

    /// 仅测试：把 login.dat 指到临时目录。
    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        Self { dir_override: Some(dir.into()), ..Self::new() }
    }

    pub fn storage_path(&self) -> PathBuf {
        match &self.dir_override {
            Some(d) => d.join("login.dat"),
            None => crate::config::paths::combine("login.dat"),
        }
    }

    pub fn has_token(&self) -> bool {
        !self.token.is_empty()
    }

    pub fn is_logged_in(&self) -> bool {
        self.has_token() && (self.expires_at_ms <= 0 || self.expires_at_ms > unix_now_ms())
    }

    pub fn current_token(&self) -> &str {
        &self.token
    }
    pub fn authorization_header(&self) -> String {
        if self.token.is_empty() { String::new() } else { format!("Bearer {}", self.token) }
    }
    pub fn username(&self) -> &str {
        &self.username
    }
    pub fn role(&self) -> &str {
        &self.role
    }
    pub fn signature(&self) -> &str {
        &self.signature
    }
    pub fn entitlement(&self) -> &Value {
        &self.entitlement
    }
    pub fn expires_at_ms(&self) -> i64 {
        self.expires_at_ms
    }

    /// 订阅服务刷新权益后回写；persist=true 时重写 login.dat。
    pub fn update_entitlement(&mut self, entitlement: Value, persist: bool) {
        self.entitlement = entitlement;
        if persist {
            let _ = self.save_to_disk();
        }
    }

    /// 一次登录（含最多一轮 SIG_*/网络重试）。同步语义；UI 的异步由调用方包线程。
    pub fn login(
        &mut self,
        transport: &mut dyn AuthTransport,
        path: &str,
        body: &Value,
        remember: bool,
    ) -> LoginResult {
        let username = str_field(body, "username");
        let password = str_field(body, "password");
        let key = str_field(body, "key");
        let email = str_field(body, "email");
        if path == "/api/v2/login" && (username.is_empty() || password.is_empty()) {
            return LoginResult::with(LoginOutcome::Invalid, "请输入用户名和密码");
        }
        if path == "/api/v2/auth/key-login" && key.is_empty() {
            return LoginResult::with(LoginOutcome::Invalid, "请输入密钥");
        }
        if path == "/api/v2/auth/code-login" && (email.is_empty() || str_field(body, "code").is_empty()) {
            return LoginResult::with(LoginOutcome::Invalid, "请输入邮箱和验证码");
        }
        let now = unix_now_ms();
        if self.in_flight && now - self.in_flight_started_ms < LOGIN_IN_FLIGHT_TIMEOUT_MS {
            return LoginResult::with(LoginOutcome::Invalid, "正在登录中，请勿重复提交");
        }
        self.in_flight = true;
        self.in_flight_started_ms = now;
        self.generation = self.generation.wrapping_add(1);
        let generation_id = self.generation;

        let mut result = self.send_auth_request(transport, path, body, generation_id, false);
        self.in_flight = false;
        if generation_id != self.generation {
            // 期间发生 logout/invalidate 或新登录：整份丢弃，不回调 UI。
            return LoginResult::with(LoginOutcome::Invalid, "登录已取消");
        }
        if result.ok() {
            self.finish_login(&result, remember);
            return result;
        }
        // 服务端明确拒绝（401/403）不重试；只重 handshake 失效与瞬时网络错误。
        let retriable = result.code.starts_with("SIG_") || result.outcome == LoginOutcome::Network;
        if retriable {
            self.generation = self.generation.wrapping_add(1);
            let generation_id2 = self.generation;
            let retry = self.send_auth_request(transport, path, body, generation_id2, true);
            if generation_id2 == self.generation {
                result = retry;
                if result.ok() {
                    self.finish_login(&result, remember);
                }
            }
        }
        result
    }

    fn send_auth_request(
        &mut self,
        transport: &mut dyn AuthTransport,
        path: &str,
        body: &Value,
        generation_id: u64,
        retried: bool,
    ) -> LoginResult {
        if generation_id != self.generation {
            return LoginResult::with(LoginOutcome::Invalid, "登录已取消");
        }
        if retried {
            // 重试必须换一份新的握手会话：上一轮失败大概率是 SIG_SESSION_EXPIRED /
            // SIG_EXPIRED（服务端重启或会话过期），复用旧缓存只会再失败一次。
            transport.reset_session();
        }
        if transport.handshake().is_err() {
            let mut r = LoginResult::with(LoginOutcome::Network, "无法连接服务器，请检查网络后重试");
            r.code = "NETWORK".to_string();
            return r;
        }
        let res = transport.post(path, body);
        if res.ok {
            let (result, data) = parse_success_body(&res.body);
            if result.ok() {
                self.apply_login(&result, &data);
                return result;
            }
            return result;
        }
        let doc = res.body_json().unwrap_or(Value::Null);
        let result = classify_failure(&res, &doc);
        // SIG_* / 网络错误只重试一轮，避免触发握手/登录限流把自己挡在门外。
        if retried && (result.code.starts_with("SIG_") || result.outcome == LoginOutcome::Network) {
            return LoginResult::with(LoginOutcome::Protocol, "重试后仍然失败，请稍后再试");
        }
        result
    }

    fn apply_login(&mut self, result: &LoginResult, data: &Value) {
        self.username = result.username.clone();
        self.role = result.role.clone();
        self.token = str_field(data, "token");
        self.signature = str_field(data, "signature");
        self.entitlement = data.get("entitlement").cloned().unwrap_or(Value::Null);
        let expires_in = data.get("expiresIn").and_then(Value::as_i64).unwrap_or(86400);
        self.expires_at_ms = unix_now_ms() + expires_in.max(0) * 1000;
    }

    /// 按 remember 参数落盘/清盘。登录成功后由 login() 自动调用；也可单独调用。
    pub fn finish_login(&mut self, result: &LoginResult, remember: bool) {
        if !result.ok() {
            return;
        }
        if remember {
            let _ = self.save_to_disk();
        } else {
            let _ = self.remove_all_files();
        }
    }

    /// 用户主动退出：清内存 + 删盘（服务端无登出接口，JWT 不可吊销）。
    pub fn logout(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.clear_memory();
        let _ = self.remove_all_files();
    }

    /// 服务端判定 token 已死：与 logout 行为一致，仅语义不同。
    pub fn invalidate(&mut self, _code: &str) {
        self.logout();
    }

    fn clear_memory(&mut self) {
        self.username.clear();
        self.token.clear();
        self.role.clear();
        self.signature.clear();
        self.entitlement = Value::Null;
        self.expires_at_ms = 0;
        self.in_flight = false;
    }

    /// 启动时恢复登录态。已有内存态直接返回 true，不覆盖。
    pub fn restore(&mut self) -> bool {
        if self.has_token() {
            return true;
        }
        let stored = std::fs::read_to_string(self.storage_path()).unwrap_or_default();
        let Some(plain) = deobfuscate(&stored) else {
            return false;
        };
        let doc: Value = match serde_json::from_slice(&plain) {
            Ok(v) => v,
            Err(_) => return false,
        };
        let token = str_field(&doc, "token");
        if token.is_empty() {
            return false;
        }
        self.username = str_field(&doc, "username");
        self.token = token;
        self.role = str_field(&doc, "role");
        self.signature = str_field(&doc, "signature");
        self.entitlement = doc.get("entitlement").cloned().unwrap_or(Value::Null);
        self.expires_at_ms = doc.get("expiresAtMs").and_then(Value::as_i64).unwrap_or(0);
        true
    }

    fn save_to_disk(&self) -> std::io::Result<()> {
        let path = self.storage_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let doc = json!({
            "username": self.username,
            "token": self.token,
            "role": self.role,
            "signature": self.signature,
            "entitlement": self.entitlement,
            "expiresAtMs": self.expires_at_ms,
        });
        let plain = serde_json::to_vec(&doc).unwrap_or_default();
        // 原子替换：写临时文件再 rename。
        let tmp = path.with_extension("dat.tmp");
        std::fs::write(&tmp, obfuscate(&plain).as_bytes())?;
        std::fs::rename(&tmp, &path)
    }

    fn remove_all_files(&self) -> std::io::Result<()> {
        let path = self.storage_path();
        let _ = std::fs::remove_file(&path);
        if let Some(parent) = path.parent() {
            for legacy in ["KunClient", "KunFlashTool"] {
                let _ = std::fs::remove_file(parent.join(legacy).join("login.dat"));
            }
        }
        Ok(())
    }

    pub fn storage_path_for_test(dir: &Path) -> PathBuf {
        dir.join("login.dat")
    }
}

// ───────────────────── 记住密码（DPAPI 数据封装，由平台层提供 cipher） ─────────────────────

/// 凭据文件格式：`KC2.` + base64(cipher(JSON{username,password}))。
pub const REMEMBERED_MAGIC: &str = "KC2.";

pub fn encode_credentials(username: &str, password: &str, cipher: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Option<String> {
    let plain = serde_json::to_vec(&json!({ "username": username, "password": password })).ok()?;
    let protected = cipher(&plain)?;
    Some(format!("{}{}", REMEMBERED_MAGIC, base64::engine::general_purpose::STANDARD.encode(protected)))
}

pub fn decode_credentials(text: &str, cipher: &dyn Fn(&[u8]) -> Option<Vec<u8>>) -> Option<(String, String)> {
    let encoded = text.strip_prefix(REMEMBERED_MAGIC)?;
    let protected = base64::engine::general_purpose::STANDARD.decode(encoded.as_bytes()).ok()?;
    let plain = cipher(&protected)?;
    let doc: Value = serde_json::from_slice(&plain).ok()?;
    let username = str_field(&doc, "username");
    let password = str_field(&doc, "password");
    if username.is_empty() {
        return None;
    }
    Some((username, password))
}

/// 读回 C++ `credentials.dat`（`KC2.` + DPAPI）。用户名/密码原样返回，不打印。
pub fn load_remembered_credentials(path: &std::path::Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(path).ok()?;
    decode_credentials(text.trim(), &crate::dpapi::unprotect)
}

/// 记住凭据（DPAPI 加密后原子写盘）。
pub fn save_remembered_credentials(path: &std::path::Path, username: &str, password: &str) -> bool {
    if username.is_empty() {
        return false;
    }
    let Some(text) = encode_credentials(username, password, &crate::dpapi::protect) else {
        return false;
    };
    let tmp = path.with_extension("dat.tmp");
    if std::fs::write(&tmp, text.as_bytes()).is_err() {
        return false;
    }
    std::fs::rename(&tmp, path).is_ok()
}

pub fn clear_remembered_credentials(path: &std::path::Path) {
    let _ = std::fs::remove_file(path);
}

/// 记住密钥（卡密）：复用同一份 DPAPI 凭据封装，用户名位固定为标记。
pub fn save_remembered_key(path: &std::path::Path, key: &str) -> bool {
    if key.trim().is_empty() {
        return false;
    }
    save_remembered_credentials(path, "__key__", key.trim())
}

pub fn load_remembered_key(path: &std::path::Path) -> Option<String> {
    let (tag, key) = load_remembered_credentials(path)?;
    if tag == "__key__" && !key.is_empty() {
        Some(key)
    } else {
        None
    }
}

pub fn clear_remembered_key(path: &std::path::Path) {
    clear_remembered_credentials(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_codec_hex_forms() {
        assert_eq!(try_parse_bytes("DE AD-BE EF").unwrap(), vec![0xde, 0xad, 0xbe, 0xef]);
        assert_eq!(try_parse_bytes("0x01:02\n03").unwrap(), vec![1, 2, 3]);
        assert_eq!(try_parse_bytes("48656c6c6f").unwrap(), b"Hello".to_vec());
        assert_eq!(try_parse_bytes("SGVsbG8gV29ybGQ=").unwrap(), b"Hello World".to_vec());
        assert_eq!(try_parse_bytes("not-hex!!"), None);
        assert_eq!(clean_hex(" 0x AA:BB \n CC "), "AABBCC");
    }

    #[test]
    fn login_dat_obfuscation_roundtrip() {
        let plain = br#"{"token":"abc","username":"u"}"#;
        let encoded = obfuscate(plain);
        assert!(encoded.starts_with("KC1."));
        assert_eq!(deobfuscate(&encoded).unwrap(), plain.to_vec());
        assert_eq!(deobfuscate("KC1.bad-base64"), None);
        assert_eq!(deobfuscate("XX1.AAAA"), None);
    }

    #[test]
    fn classify_failures() {
        let cases = [
            (401u16, "", "用户名或密码错误", LoginOutcome::BadCredentials),
            (403, "BANNED", "账号被封", LoginOutcome::Banned),
            (403, "2FA_REQUIRED", "需要二次验证", LoginOutcome::TwoFactor),
            (429, "RATE_LIMITED", "太频繁", LoginOutcome::RateLimited),
            (503, "", "服务不可用", LoginOutcome::ServerBusy),
            (401, "SIG_EXPIRED", "签名过期", LoginOutcome::Protocol),
            (0, "", "connect failed", LoginOutcome::Network),
        ];
        for (status, code, message, expected) in cases {
            let res = ApiResult { ok: false, status, error: message.into(), error_code: code.into(), ..Default::default() };
            let body = json!({ "code": code, "message": message });
            assert_eq!(classify_failure(&res, &body).outcome, expected, "status={status} code={code}");
        }
    }

    #[test]
    fn parse_success_validates_data() {
        let good = json!({ "success": true, "data": { "token": "t", "username": "u", "role": "user", "expiresIn": 3600 } });
        let (r, d) = parse_success_body(good.to_string().as_bytes());
        assert!(r.ok());
        assert_eq!(d["token"], "t");
        let bad = json!({ "success": true, "data": { "username": "u" } });
        let (r, _) = parse_success_body(bad.to_string().as_bytes());
        assert_eq!(r.outcome, LoginOutcome::Protocol);
    }

    struct FakeTransport {
        handshake_error: bool,
        responses: Vec<ApiResult>,
        calls: usize,
        handshakes: usize,
    }

    impl AuthTransport for FakeTransport {
        fn handshake(&mut self) -> KResult<()> {
            self.handshakes += 1;
            if self.handshake_error { Err(kun_core::Error::transport("no network")) } else { Ok(()) }
        }
        fn post(&mut self, _path: &str, _body: &Value) -> ApiResult {
            let i = self.calls.min(self.responses.len().saturating_sub(1));
            self.calls += 1;
            self.responses[i].clone()
        }
        fn set_auth_token(&mut self, _header: &str) {}
    }

    fn ok_response() -> ApiResult {
        let body = json!({ "success": true, "data": { "token": "tok", "username": "admin", "role": "admin", "expiresIn": 86400 } });
        ApiResult { ok: true, status: 200, body: body.to_string().into_bytes(), ..Default::default() }
    }

    #[test]
    fn login_persists_and_restores() {
        let dir = tempfile::tempdir().unwrap();
        let mut session = AuthSession::with_dir(dir.path());
        let mut t = FakeTransport { handshake_error: false, responses: vec![ok_response()], calls: 0, handshakes: 0 };
        let req = json!({ "username": "admin", "password": "pw" });
        let r = session.login(&mut t, "/api/v2/login", &req, true);
        assert!(r.ok(), "{:?}", r);
        assert!(session.storage_path().exists());
        assert!(session.is_logged_in());
        assert_eq!(session.authorization_header(), "Bearer tok");

        let mut restored = AuthSession::with_dir(dir.path());
        assert!(restored.restore());
        assert_eq!(restored.username(), "admin");
        assert_eq!(restored.current_token(), "tok");
        restored.logout();
        assert!(!restored.storage_path().exists());
    }

    #[test]
    fn login_retries_sig_failure_once_and_not_401() {
        let sig = ApiResult {
            ok: false,
            status: 401,
            error: "session expired".into(),
            error_code: "SIG_SESSION_EXPIRED".into(),
            ..Default::default()
        };
        let mut t = FakeTransport {
            handshake_error: false,
            responses: vec![sig, ok_response()],
            calls: 0,
            handshakes: 0,
        };
        let mut session = AuthSession::new();
        let r = session.login(&mut t, "/api/v2/login", &json!({ "username": "u", "password": "p" }), false);
        assert!(r.ok(), "{:?}", r);
        assert_eq!(t.handshakes, 2);
        assert_eq!(t.calls, 2);

        let bad = ApiResult { ok: false, status: 401, error: "bad".into(), error_code: "KEY_INVALID".into(), ..Default::default() };
        let mut t2 = FakeTransport { handshake_error: false, responses: vec![bad], calls: 0, handshakes: 0 };
        let r2 = AuthSession::new().login(&mut t2, "/api/v2/auth/key-login", &json!({ "key": "k" }), false);
        assert_eq!(r2.outcome, LoginOutcome::BadCredentials);
        assert_eq!(t2.handshakes, 1);
    }

    #[test]
    fn credentials_wrappers_roundtrip() {
        let cipher = |data: &[u8]| -> Option<Vec<u8>> { Some(data.iter().map(|b| b ^ 0x5a).collect()) };
        let text = encode_credentials("user", "pass", &cipher).unwrap();
        assert!(text.starts_with("KC2."));
        assert_eq!(decode_credentials(&text, &cipher), Some(("user".into(), "pass".into())));
        let wrong = |data: &[u8]| -> Option<Vec<u8>> { Some(data.iter().map(|b| b ^ 0xa5).collect()) };
        assert_eq!(decode_credentials(&text, &wrong), None);
    }

    #[test]
    fn key_persistence_uses_dpapi_wrapper() {
        // save/load 走 Windows DPAPI；非 Windows 或 DPAPI 不可用时返回 None/false，验证不崩即可。
        let dir = std::env::temp_dir().join(format!("kun-key-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("key.dat");
        let ok = save_remembered_key(&file, "KC-TEST-KEY");
        if ok {
            assert_eq!(load_remembered_key(&file).as_deref(), Some("KC-TEST-KEY"));
        }
        clear_remembered_key(&file);
        assert_eq!(load_remembered_key(&file), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
