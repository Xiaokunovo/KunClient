//! 阻塞式 HTTP 客户端 + 报文签名/信封加密（移植自 `kc/net/ApiClient.cpp`）。
//!
//! 与 Qt 版的差异（行为不变）：回调模型 → 同步调用（刷写链路本来就是串行状态机；
//! UI 线程的异步 dispatch 由 UI 层负责）。下载（`download`）保留全量文件语义并带
//! 进度回调；**分块断点续传（ChunkedDownloader）尚未移植**，见 PORTING.md。
//!
//! 签名串（与 server.js `sigGuard` 逐字对应，改一处两边一起改）：
//!   `ts\nnonce\nMETHOD\npath\nsha256Hex(body)`，以 `secret` 为 key 做 HMAC-SHA256；
//!   头部为 `X-Sig-Sid/Ts/Nonce` + `X-Sig`（base64 HMAC-SHA256）。
//! 时钟偏差：握手响应带 serverTime，之后签名都按 `now + skew` 发送（"SIG_EXPIRED" 主因）。

use kun_core::{Error, Result};
use serde_json::Value;

use crate::crypto::{aes_gcm_decrypt, aes_gcm_encrypt, hkdf_sha256, sha256_hex};

const KUNCLIENT_USER_AGENT: &str = concat!("KunClient/", env!("CARGO_PKG_VERSION"));
const MAX_RESPONSE_BYTES: u64 = 64 * 1024 * 1024;
/// 服务端没下发 `expiresIn` 时的握手会话有效期兜底（与 server.js `SIG_SESSION_TTL` 一致：24 h）。
const DEFAULT_SESSION_TTL_SECONDS: i64 = 24 * 60 * 60;

#[derive(Debug, Clone, Default)]
pub struct ApiResult {
    pub ok: bool,
    pub status: u16,
    pub body: Vec<u8>,
    pub error: String,
    /// 服务端 `code` 字段（SIG_EXPIRED / BANNED 等），给 UI 做针对性处理用。
    pub error_code: String,
}

impl ApiResult {
    pub fn body_json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }
    fn failure(status: u16, body: &[u8], error: String) -> Self {
        let code = serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v.get("code").and_then(|c| c.as_str()).map(str::to_string))
            .unwrap_or_default();
        Self { ok: false, status, body: body.to_vec(), error, error_code: code }
    }
}

/// 缓存下来的握手会话（sid/secret/派生密钥/时钟偏差），可跨 `ApiClient` 实例复用。
#[derive(Debug, Clone)]
struct CachedSession {
    base: String,
    sid: String,
    secret: Vec<u8>,
    enc_available: bool,
    enc_key_c2s: Option<[u8; 32]>,
    enc_key_s2c: Option<[u8; 32]>,
    server_skew_ms: i64,
    expires_at_ms: i64,
}

impl CachedSession {
    /// 同一服务器、sid/secret 齐全、且剩余有效期 ≥ 60 s 才算可用
    ///（避免临界过期时请求正好撞上 `SIG_SESSION_EXPIRED`）。
    fn is_fresh(&self, base: &str) -> bool {
        self.base == base
            && !self.sid.is_empty()
            && !self.secret.is_empty()
            && self.expires_at_ms - 60_000 > unix_now_ms() as i64
    }
}

struct SessionCache {
    session: Option<CachedSession>,
    /// 是否已有线程正在握手（预热或首次 `ensure_session`）。
    warming: bool,
}

fn session_cache() -> &'static (std::sync::Mutex<SessionCache>, std::sync::Condvar) {
    static CACHE: std::sync::OnceLock<(std::sync::Mutex<SessionCache>, std::sync::Condvar)> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        (
            std::sync::Mutex::new(SessionCache { session: None, warming: false }),
            std::sync::Condvar::new(),
        )
    })
}

/// 兜底：`ensure_session` 在复位 `warming = false` 并 `notify_all` 之前提前返回/恐慌时，
/// 离开作用域自动复位并唤醒等待者（否则它们要干等 40 s）。
struct WarmingReset {
    armed: bool,
}

impl Drop for WarmingReset {
    fn drop(&mut self) {
        if self.armed {
            let (lock, cv) = session_cache();
            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
            g.warming = false;
            drop(g);
            cv.notify_all();
        }
    }
}

pub struct ApiClient {
    base: String,
    sid: String,
    secret: Vec<u8>,
    auth_token: String, // 整串（含 "Bearer "）
    enc_enabled: bool,
    enc_available: bool,
    enc_key_c2s: Option<[u8; 32]>,
    enc_key_s2c: Option<[u8; 32]>,
    server_skew_ms: i64,
    secret_expires_at_ms: i64,
}

impl ApiClient {
    pub fn new(base_url: &str) -> Self {
        Self {
            base: base_url.trim_end_matches('/').to_string(),
            sid: String::new(),
            secret: Vec::new(),
            auth_token: String::new(),
            enc_enabled: true,
            enc_available: false,
            enc_key_c2s: None,
            enc_key_s2c: None,
            server_skew_ms: 0,
            secret_expires_at_ms: 0,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base
    }

    pub fn set_auth_token(&mut self, authorization_header_value: &str) {
        self.auth_token = authorization_header_value.trim().to_string();
    }

    pub fn auth_token(&self) -> &str {
        &self.auth_token
    }

    pub fn signed_in(&self) -> bool {
        !self.sid.is_empty() && !self.secret.is_empty()
    }

    pub fn handshake(&mut self) -> Result<()> {
        if self.base.is_empty() {
            return Err(Error::invalid_input("服务器地址为空"));
        }
        let local_sent_ms = unix_now_ms() as i64;
        let response = self.post_raw("/api/v2/client/handshake", b"{}", false, false)?;
        if !response.ok {
            let why = if response.status == 429 {
                "请求太频繁，请稍后再试".to_string()
            } else if response.error.is_empty() {
                format!("握手失败（HTTP {}）", response.status)
            } else {
                response.error.clone()
            };
            return Err(Error::transport(why));
        }
        let document: Value = serde_json::from_slice(&response.body)
            .map_err(|_| Error::protocol("服务器返回格式异常"))?;
        if !document.get("success").and_then(Value::as_bool).unwrap_or(false) {
            let message = document
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("握手失败")
                .to_string();
            return Err(Error::protocol(message));
        }
        let data = document.get("data").cloned().unwrap_or(Value::Null);
        self.sid = data.get("sid").and_then(Value::as_str).unwrap_or("").to_string();
        self.secret = data
            .get("secret")
            .and_then(Value::as_str)
            .unwrap_or("")
            .as_bytes()
            .to_vec();

        // 报文加密能力协商 + 子密钥派生（口径与 server.js apiEncKeysOf 一致）
        self.enc_available = false;
        self.enc_key_c2s = None;
        self.enc_key_s2c = None;
        let enc = data.get("enc").cloned().unwrap_or(Value::Null);
        if enc.get("alg").and_then(Value::as_str) == Some("A256GCM") {
            let ikm = hex_decode(&String::from_utf8_lossy(&self.secret));
            if let Some(ikm) = ikm {
                if ikm.len() == 32 {
                    let c2s = hkdf_sha256(&ikm, self.sid.as_bytes(), b"kunclient-enc-v1/c2s", 32);
                    let s2c = hkdf_sha256(&ikm, self.sid.as_bytes(), b"kunclient-enc-v1/s2c", 32);
                    if let (Ok(c2s), Ok(s2c)) = (<[u8; 32]>::try_from(c2s.as_slice()), <[u8; 32]>::try_from(s2c.as_slice())) {
                        self.enc_key_c2s = Some(c2s);
                        self.enc_key_s2c = Some(s2c);
                        self.enc_available = true;
                    }
                }
            }
            if !self.enc_available {
                return Err(Error::protocol("服务器加密会话初始化失败"));
            }
        }

        let expires_in = data.get("expiresIn").and_then(Value::as_f64).unwrap_or(0.0) as i64;
        // 线上 handshake 响应实测**没有** `expiresIn` 字段（服务端读错键，值为 undefined）→
        // 旧代码算出的过期时间就是「现在」，任何会话缓存都会被判过期、永远不命中。
        // 服务端真实 TTL 是 SIG_SESSION_TTL = 24 h；字段缺失/非正数时按 24 h 兜底。
        // 服务端重启导致会话失效时会回 SIG_SESSION_EXPIRED / ENC_SESSION，调用方丢弃缓存重握即可。
        let expires_in = if expires_in > 0 { expires_in } else { DEFAULT_SESSION_TTL_SECONDS };
        let server_time = data.get("serverTime").and_then(Value::as_f64).unwrap_or(0.0) as i64;
        if server_time > 0 {
            self.server_skew_ms = server_time - local_sent_ms;
        }
        self.secret_expires_at_ms = unix_now_ms() as i64 + self.server_skew_ms + expires_in * 1000;

        if self.sid.is_empty() || self.secret.is_empty() {
            return Err(Error::protocol("服务器未下发签名会话"));
        }
        Ok(())
    }

    /// 确保手里有一份可用的握手会话：优先复用全局缓存（服务端 TTL 24 h），
    /// 没有/快过期才真的发一次 `POST /api/v2/client/handshake`。
    ///
    /// 2026-12-19 提速：海外链路冷握手实测 1.4–4.5 s（DNS + TCP + TLS + 握手 POST）。
    /// 旧流程每次 `ApiClient::new` 都重新握手：登录 1 次、登录后 profile / 订阅×3 /
    /// 更新检查各 1 次……一次登录要串行付 5 次以上握手。现在全程只握手一次；
    /// 配合 [`ApiClient::prewarm_session`]，这一次也能藏进用户输入账号密码的时间里。
    ///
    /// 若另一个线程（通常是启动预热线程）正在握手，这里等它结束并直接复用它的结果，
    /// 不会重复发握手请求。会话被服务端判定失效（`SIG_*`）时调用方应
    /// [`ApiClient::invalidate_cached_session`] 后再调本方法重新握手。
    pub fn ensure_session(&mut self) -> Result<()> {
        if self.base.is_empty() {
            return Err(Error::invalid_input("服务器地址为空"));
        }
        let (lock, cv) = session_cache();
        {
            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(cached) = g.session.as_ref().filter(|s| s.is_fresh(&self.base)) {
                    self.apply_cached_session(cached);
                    return Ok(());
                }
                if !g.warming {
                    g.warming = true;
                    break;
                }
                // 等预热线程（或并发调用方）把握手做完；`handshake()` 自身有 30 s 超时，
                // 40 s 还没回来就自己再握一次（预热线程返回后只会覆盖缓存，不会出错）。
                let (next, wait) = cv
                    .wait_timeout(g, std::time::Duration::from_secs(40))
                    .unwrap_or_else(|e| e.into_inner());
                g = next;
                if wait.timed_out() {
                    break;
                }
            }
        }
        // 离开作用域时若还没走到「复位 warming」，兜底复位并唤醒等待者。
        let mut reset = WarmingReset { armed: true };
        let result = self.handshake();
        {
            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
            g.warming = false;
            if result.is_ok() {
                g.session = Some(self.to_cached_session());
            }
        }
        cv.notify_all();
        reset.armed = false;
        result
    }

    /// 丢弃全局缓存的握手会话（收到 `SIG_*` 或登录重试前调用）。
    /// 下一次 [`ApiClient::ensure_session`] 会重新握手。
    pub fn invalidate_cached_session(&mut self) {
        let (lock, _cv) = session_cache();
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        g.session = None;
    }

    /// 后台预热一份握手会话（登录窗展示期间调用）：把 DNS / TLS / 握手 POST 的
    /// 1–4 s 提前到用户输入账号密码的时候付掉。失败静默 —— 真登录时 `ensure_session`
    /// 会自己再握一次并给出正常报错。
    pub fn prewarm_session(base_url: &str) {
        if base_url.trim().is_empty() {
            return;
        }
        let mut client = ApiClient::new(base_url);
        let _ = client.ensure_session();
    }

    fn apply_cached_session(&mut self, cached: &CachedSession) {
        self.sid = cached.sid.clone();
        self.secret = cached.secret.clone();
        self.enc_available = cached.enc_available;
        self.enc_key_c2s = cached.enc_key_c2s;
        self.enc_key_s2c = cached.enc_key_s2c;
        self.server_skew_ms = cached.server_skew_ms;
        self.secret_expires_at_ms = cached.expires_at_ms;
    }

    fn to_cached_session(&self) -> CachedSession {
        CachedSession {
            base: self.base.clone(),
            sid: self.sid.clone(),
            secret: self.secret.clone(),
            enc_available: self.enc_available,
            enc_key_c2s: self.enc_key_c2s,
            enc_key_s2c: self.enc_key_s2c,
            server_skew_ms: self.server_skew_ms,
            expires_at_ms: self.secret_expires_at_ms,
        }
    }

    pub fn get(&mut self, path: &str) -> ApiResult {
        self.request("GET", path, None, true)
    }

    pub fn post_json(&mut self, path: &str, json_body: &[u8]) -> ApiResult {
        self.request("POST", path, Some(json_body), true)
    }

    fn request(&mut self, method: &str, path: &str, body: Option<&[u8]>, sign: bool) -> ApiResult {
        let body_bytes = body.unwrap_or(&[]);
        let wire_body = match body {
            Some(payload) if self.enc_available() && sign => match seal(&self.enc_key_c2s.unwrap(), payload) {
                Ok(sealed) => sealed,
                Err(err) => {
                    return ApiResult {
                        ok: false,
                        status: 0,
                        body: Vec::new(),
                        error: err.to_string(),
                        error_code: String::new(),
                    }
                }
            },
            _ => body_bytes.to_vec(),
        };
        self.request_raw(method, path, &wire_body, sign, body.map(|_| self.enc_available()).unwrap_or(false))
    }

    fn request_raw(&mut self, method: &str, path: &str, wire_body: &[u8], sign: bool, encrypted: bool) -> ApiResult {
        let result = self.send(method, path, wire_body, sign, encrypted);
        match result {
            Ok((status, body)) => {
                // 响应信封：明文 JSON / HTML / 二进制原样返回；只有服务端明确回 GCM 信封才解密
                let plaintext = if self.enc_available() {
                    match open_envelope(&self.enc_key_s2c.unwrap(), &body) {
                        Ok(plain) => plain,
                        Err(err) => {
                            return ApiResult {
                                ok: false,
                                status,
                                body: Vec::new(),
                                error: err.to_string(),
                                error_code: String::new(),
                            }
                        }
                    }
                } else {
                    body
                };
                if (200..300).contains(&status) {
                    ApiResult {
                        ok: true,
                        status,
                        body: plaintext,
                        error: String::new(),
                        error_code: String::new(),
                    }
                } else {
                    let error = friendly_http_error(status, &plaintext);
                    ApiResult::failure(status, &plaintext, error)
                }
            }
            Err(err) => ApiResult {
                ok: false,
                status: 0,
                body: Vec::new(),
                error: err.to_string(),
                error_code: String::new(),
            },
        }
    }

    fn post_raw(&mut self, path: &str, body: &[u8], sign: bool, encrypted: bool) -> Result<ApiResult> {
        match self.send("POST", path, body, sign, encrypted) {
            Ok((status, body)) => Ok(ApiResult {
                ok: (200..300).contains(&status),
                status,
                body,
                error: String::new(),
                error_code: String::new(),
            }),
            Err(err) => Err(err),
        }
    }

    fn send(&mut self, method: &str, path: &str, body: &[u8], sign: bool, encrypted: bool) -> Result<(u16, Vec<u8>)> {
        let url = format!("{}{}", self.base, path);
        let mut headers: Vec<(String, String)> = vec![
            ("User-Agent".to_string(), KUNCLIENT_USER_AGENT.to_string()),
            ("Accept".to_string(), "application/json".to_string()),
        ];
        if method == "POST" {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
        }
        if encrypted {
            headers.push(("X-Enc".to_string(), "A256GCM".to_string()));
        }
        if sign {
            self.sign_headers(&mut headers, method, path, body)?;
        }
        if !self.auth_token.is_empty() {
            headers.push(("Authorization".to_string(), self.auth_token.clone()));
        }
        let response = match method {
            "GET" => crate::route::with_agent(crate::route::AgentKind::Api, |agent| {
                let mut request = agent.get(&url);
                for (name, value) in &headers {
                    request = request.header(name, value);
                }
                request.call()
            })
            .map_err(friendly_transport_error)?,
            "POST" => crate::route::with_agent(crate::route::AgentKind::Api, |agent| {
                let mut request = agent.post(&url);
                for (name, value) in &headers {
                    request = request.header(name, value);
                }
                request.send(body)
            })
            .map_err(friendly_transport_error)?,
            other => return Err(Error::invalid_input(format!("不支持的 HTTP 方法：{other}"))),
        };
        let status = response.status().as_u16();
        let mut bytes = Vec::with_capacity(4096);
        use std::io::Read as _;
        response
            .into_body()
            .into_reader()
            .take(MAX_RESPONSE_BYTES)
            .read_to_end(&mut bytes)
            .map_err(|e| Error::transport(format!("读取服务器响应失败：{e}")))?;
        Ok((status, bytes))
    }

    fn sign_headers(
        &self,
        headers: &mut Vec<(String, String)>,
        method: &str,
        path: &str,
        body: &[u8],
    ) -> Result<()> {
        if !self.signed_in() {
            return Ok(());
        }
        let ts = (unix_now_ms() as i64 + self.server_skew_ms).max(0).to_string();
        let nonce = make_nonce()?;
        let to_sign = format!("{ts}\n{nonce}\n{method}\n{path}\n{}", sha256_hex(body));
        let mac = crate::crypto::hmac_sha256(&self.secret, to_sign.as_bytes());
        use base64::Engine as _;
        let mac_b64 = base64::engine::general_purpose::STANDARD.encode(mac);
        headers.push(("X-Sig-Sid".to_string(), self.sid.clone()));
        headers.push(("X-Sig-Ts".to_string(), ts));
        headers.push(("X-Sig-Nonce".to_string(), nonce));
        headers.push(("X-Sig".to_string(), mac_b64));
        Ok(())
    }

    fn enc_available(&self) -> bool {
        self.enc_enabled && self.enc_available
    }

    /// 下载到文件（全量语义 + 进度回调；分块断点续传未移植，见 PORTING.md）。
    pub fn download(
        &mut self,
        url: &str,
        local_path: &std::path::Path,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<ApiResult> {
        let response = crate::route::with_agent(crate::route::AgentKind::Download, |agent| {
            agent
                .get(url)
                .header("User-Agent", KUNCLIENT_USER_AGENT)
                .call()
        })
        .map_err(friendly_transport_error)?;
        let status = response.status().as_u16();
        let total = response
            .headers()
            .get("Content-Length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        if !(200..300).contains(&status) {
            return Ok(ApiResult::failure(status, &[], format!("下载失败（HTTP {status}）")));
        }
        let tmp_path = local_path.with_extension("part");
        let download_result = (|| -> Result<u64> {
            let mut file = std::fs::File::create(&tmp_path)
                .map_err(|e| Error::io(format!("创建下载文件失败：{e}")))?;
            use std::io::{Read as _, Write as _};
            // take(MAX + 1)：多读 1 字节用来识别「超过上限」，而不是静默截断后报成功。
            let mut reader = response
                .into_body()
                .into_reader()
                .take(MAX_RESPONSE_BYTES + 1);
            let mut buffer = [0u8; 256 * 1024];
            let mut received = 0u64;
            loop {
                let n = reader
                    .read(&mut buffer)
                    .map_err(|e| Error::transport(format!("下载中断：{e}")))?;
                if n == 0 {
                    break;
                }
                received += n as u64;
                if received > MAX_RESPONSE_BYTES {
                    return Err(Error::transport(format!(
                        "下载内容超过大小上限（{} MiB）",
                        MAX_RESPONSE_BYTES / (1024 * 1024)
                    )));
                }
                file.write_all(&buffer[..n])
                    .map_err(|e| Error::io(format!("写入下载文件失败：{e}")))?;
                progress(received, total);
            }
            file.sync_all()
                .map_err(|e| Error::io(format!("下载文件落盘失败：{e}")))?;
            if total > 0 && received != total {
                return Err(Error::transport(format!(
                    "下载不完整：服务器声明 {total} 字节，实际收到 {received} 字节"
                )));
            }
            Ok(received)
        })();
        let _received = match download_result {
            Ok(value) => value,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(e);
            }
        };
        // 临时文件写完后原子改名（避免半截文件冒充下载完成）。
        if let Err(rename_err) = std::fs::rename(&tmp_path, local_path) {
            if local_path.exists() {
                let _ = std::fs::remove_file(local_path);
            }
            std::fs::rename(&tmp_path, local_path).map_err(|e| {
                let _ = std::fs::remove_file(&tmp_path);
                Error::io(format!("替换下载文件失败：{rename_err} / {e}"))
            })?;
        }
        Ok(ApiResult {
            ok: true,
            status,
            body: Vec::new(),
            error: String::new(),
            error_code: String::new(),
        })
    }
}

fn unix_now_ms() -> u64 {
    crate::time_util::unix_now_ms_u64()
}

fn make_nonce() -> Result<String> {
    let mut raw = [0u8; 16];
    // 随机数失败绝不能静默用全 0 nonce（会破坏防重放的唯一性）：直接失败。
    getrandom::fill(&mut raw)
        .map_err(|e| Error::transport(format!("生成随机 nonce 失败：{e}")))?;
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if text.len() % 2 != 0 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16))
        .collect::<std::result::Result<Vec<u8>, _>>()
        .ok()
}

fn seal(key: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>> {
    let mut iv = [0u8; 12];
    getrandom::fill(&mut iv).map_err(|e| Error::transport(format!("生成随机 IV 失败：{e}")))?;
    let sealed = aes_gcm_encrypt(key, &iv, plaintext);
    use base64::Engine as _;
    let envelope = serde_json::json!({
        "enc": "A256GCM",
        "v": 1,
        "iv": base64::engine::general_purpose::STANDARD.encode(iv),
        "data": base64::engine::general_purpose::STANDARD.encode(sealed),
    });
    Ok(serde_json::to_vec(&envelope).expect("序列化信封不会失败"))
}

/// 服务端 GCM 信封响应原文；不是信封（明文 JSON / HTML / 二进制 / 旧服务端）就原样返回。
/// 信封存在但解密失败 → Err（C++ 口径：「响应解密失败，请重新连接后重试」，不泄漏密文给上层）。
fn open_envelope(key: &[u8; 32], raw: &[u8]) -> Result<Vec<u8>> {
    let is_envelope = serde_json::from_slice::<Value>(raw)
        .ok()
        .and_then(|v| v.get("enc").and_then(|e| e.as_str().map(str::to_string)))
        .map(|enc| enc == "A256GCM")
        .unwrap_or(false);
    if !is_envelope {
        return Ok(raw.to_vec());
    }
    let document: Value = serde_json::from_slice(raw)
        .map_err(|_| Error::protocol("服务器响应格式异常，请重新连接后重试"))?;
    let envelope = document
        .as_object()
        .ok_or_else(|| Error::protocol("服务器响应格式异常，请重新连接后重试"))?;
    use base64::Engine as _;
    let iv_b64 = envelope.get("iv").and_then(Value::as_str).unwrap_or("");
    let data_b64 = envelope.get("data").and_then(Value::as_str).unwrap_or("");
    let iv = base64::engine::general_purpose::STANDARD.decode(iv_b64).map_err(|_| Error::protocol("服务器响应格式异常，请重新连接后重试"))?;
    let data = base64::engine::general_purpose::STANDARD.decode(data_b64).map_err(|_| Error::protocol("服务器响应格式异常，请重新连接后重试"))?;
    if iv.len() != 12 || data.len() < 16 {
        return Err(Error::protocol("服务器响应格式异常，请重新连接后重试"));
    }
    let iv: [u8; 12] = iv.try_into().map_err(|_| Error::protocol("服务器响应格式异常，请重新连接后重试"))?;
    aes_gcm_decrypt(key, &iv, &data)
}

fn friendly_http_error(status: u16, body: &[u8]) -> String {
    let message = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(str::to_string))
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| format!("HTTP {status}"));
    match status {
        401 => format!("{message}（登录已过期，请重新登录）"),
        403 => format!("{message}（没有权限，可能是订阅已过期）"),
        429 => "请求太频繁，请稍后再试".to_string(),
        503 | 502 | 500 => format!("{message}（服务器异常，请稍后再试）"),
        _ => message,
    }
}

fn friendly_transport_error(err: ureq::Error) -> Error {
    // ureq 3.x：错误统一为 UreqError；按类型文案兜底（保留「能读懂」的中文提示）
    let text = err.to_string();
    if text.contains("timed out") || text.contains("timeout") {
        return Error::timeout("连接服务器超时，请检查网络后重试");
    }
    if text.contains("dns") || text.contains("resolve") || text.contains("NotFound") {
        return Error::transport("域名解析失败，请检查网络");
    }
    if text.contains("refused") {
        return Error::transport("服务器拒绝连接");
    }
    if text.contains("tls") || text.contains("certificate") {
        return Error::transport("TLS 证书校验失败");
    }
    Error::transport(format!("网络请求失败：{text}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelope_roundtrip() {
        let key = [0x33u8; 32];
        let plaintext = br#"{"success":true,"data":{"ok":1}}"#;
        let sealed = seal(&key, plaintext).unwrap();
        // 信封对没有该 key 的第三方是密文
        assert!(!String::from_utf8_lossy(&sealed).contains("\"ok\":1"));
        let opened = open_envelope(&key, &sealed).unwrap();
        assert_eq!(opened, plaintext);
    }

    #[test]
    fn plain_json_passes_through() {
        let key = [0x33u8; 32];
        let plaintext = br#"{"hello":"world"}"#;
        let opened = open_envelope(&key, plaintext).unwrap();
        assert_eq!(opened, plaintext);
    }

    #[test]
    fn forged_envelope_fails_closed() {
        let key = [0x33u8; 32];
        use base64::Engine as _;
        let forged = serde_json::json!({
            "enc": "A256GCM",
            "iv": base64::engine::general_purpose::STANDARD.encode([0u8; 12]),
            "data": base64::engine::general_purpose::STANDARD.encode([0u8; 32]),
        });
        let err = open_envelope(&key, forged.to_string().as_bytes()).unwrap_err();
        assert!(err.to_string().contains("响应解密失败") || err.to_string().contains("格式异常"));
    }

    #[test]
    fn signed_in_requires_sid_and_secret() {
        let client = ApiClient::new("https://kunawa.cn");
        assert!(!client.signed_in());
        assert!(client.auth_token().is_empty());
        assert_eq!(client.base_url(), "https://kunawa.cn");
    }

    #[test]
    fn cached_session_freshness_checks_base_and_expiry() {
        let now = unix_now_ms() as i64;
        let mut cached = CachedSession {
            base: "https://kunawa.cn".to_string(),
            sid: "sid-1".to_string(),
            secret: b"secret-1".to_vec(),
            enc_available: true,
            enc_key_c2s: Some([1u8; 32]),
            enc_key_s2c: Some([2u8; 32]),
            server_skew_ms: 123,
            expires_at_ms: now + 120_000,
        };
        assert!(cached.is_fresh("https://kunawa.cn"));
        assert!(!cached.is_fresh("https://other.example"), "不同 base 不能复用");
        // 剩余不足 60 s 视为不新鲜，宁可重新握手也不冒 SIG_SESSION_EXPIRED 的险
        cached.expires_at_ms = now + 30_000;
        assert!(!cached.is_fresh("https://kunawa.cn"));
        cached.expires_at_ms = 0;
        assert!(!cached.is_fresh("https://kunawa.cn"));
        cached.expires_at_ms = now + 120_000;

        let mut client = ApiClient::new("https://kunawa.cn");
        client.apply_cached_session(&cached);
        assert!(client.signed_in());
        assert!(client.enc_available());
        assert_eq!(client.server_skew_ms, 123);
        assert_eq!(client.secret_expires_at_ms, cached.expires_at_ms);
        let back = client.to_cached_session();
        assert_eq!(back.sid, "sid-1");
        assert_eq!(back.secret, b"secret-1".to_vec());
        assert_eq!(back.enc_key_c2s, Some([1u8; 32]));
        assert_eq!(back.enc_key_s2c, Some([2u8; 32]));
        assert_eq!(back.base, "https://kunawa.cn");
    }
}
