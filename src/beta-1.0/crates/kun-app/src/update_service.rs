//! UpdateService —— 自动更新总控编排（移植自 `kc/update/UpdateService.cpp` 的职责边界）。
//!
//! 流程固定为：拉取签名清单 → **先验清单签名** → 版本比较 → 下载 → **SHA-256 + ECDSA 双层校验** → 生成安装脚本。
//! 校验失败一律删除已下载文件并返回失败（绝不执行未验签包）。[`UpdateService::run`] 只生成
//! 脚本不执行；调用方显式选择 [`UpdateService::run_and_apply`] 时才启动安装脚本。

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::chunked_download::{ChunkedDownloader, DownloadOptions, UreqRangeFetcher};
use crate::update::{
    build_apply_update_script, parse_manifest, verify_manifest, verify_package, PackageManifest,
    SignatureVerifier, VerifyResult,
};

const USER_AGENT: &str = concat!("KunClient/", env!("CARGO_PKG_VERSION"));
const DOWNLOAD_PATH: &str = "/api/v2/app/download/";

/// 将清单/包的地址限制在配置的更新源内，避免把登录令牌或下载票据带到另一来源。
/// 发布源必须走 TLS；仅本机回环地址允许 HTTP，供本地服务与回归测试使用。
fn resolve_update_url(base: &str, path: &str) -> Result<String, String> {
    let base_url = url::Url::parse(base.trim()).map_err(|_| "更新源地址无效".to_string())?;
    let loopback = base_url.host_str().is_some_and(|h| {
        h.eq_ignore_ascii_case("localhost")
            || h == "[::1]"
            || h.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
    });
    if !(base_url.scheme() == "https" || (loopback && base_url.scheme() == "http")) {
        return Err("更新源必须使用 HTTPS（本机回环调试除外）".to_string());
    }
    if !base_url.username().is_empty()
        || base_url.password().is_some()
        || base_url.query().is_some()
        || base_url.fragment().is_some()
    {
        return Err("更新源地址不能包含凭据、查询参数或片段".to_string());
    }
    let raw = if path.starts_with("http://") || path.starts_with("https://") {
        path.to_string()
    } else if path.starts_with('/') {
        format!("{}{}", base_url.as_str().trim_end_matches('/'), path)
    } else {
        format!("{}/{}", base_url.as_str().trim_end_matches('/'), path)
    };
    let target = url::Url::parse(&raw).map_err(|_| "更新文件地址无效".to_string())?;
    if target.origin() != base_url.origin() {
        return Err("拒绝跨来源的更新地址".to_string());
    }
    if target.fragment().is_some() {
        return Err("更新文件地址不能包含片段".to_string());
    }
    Ok(target.to_string())
}

/// 规范化 Authorization 头：允许调用方传裸 token 或已经带 "Bearer " 的整串。
fn authorization_value(token: &str) -> String {
    let token = token.trim();
    if token.is_empty() {
        String::new()
    } else if token.get(..7).map(|p| p.eq_ignore_ascii_case("Bearer ")).unwrap_or(false) {
        token.to_string()
    } else {
        format!("Bearer {}", token)
    }
}

/// 服务端把清单包在 `{success:true,data:{...}}` 里时拆出 `data`；
/// 裸清单 / 非法 JSON 原样返回（交给 `parse_manifest` 给出具体错误）。
pub fn unwrap_manifest_envelope(bytes: &[u8]) -> Vec<u8> {
    let Ok(doc) = serde_json::from_slice::<Value>(bytes) else {
        return bytes.to_vec();
    };
    if doc.get("success").and_then(Value::as_bool) == Some(true) {
        if let Some(data) = doc.get("data") {
            if data.is_object() {
                return serde_json::to_vec(data).unwrap_or_else(|_| bytes.to_vec());
            }
        }
    }
    bytes.to_vec()
}

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub version: String,
    pub file: String,
    pub sha256: String,
    /// 签名清单里的 sig；验签必须沿用服务端下发的原始值，不能重新构造时丢掉。
    pub signature_base64: String,
}

#[derive(Debug, Clone)]
pub enum UpdateOutcome {
    UpToDate { current: String },
    Downloaded { path: PathBuf, version: String, script: String, verify: VerifyResult },
    Failed { reason: String },
}

pub trait UpdateSource {
    fn fetch_manifest(&self) -> Result<PackageManifest, String> {
        let bytes = self.fetch_manifest_bytes()?;
        parse_manifest(&bytes)
    }
    fn fetch_manifest_bytes(&self) -> Result<Vec<u8>, String>;
    fn download_package(
        &self,
        file_name: &str,
        target: &Path,
        progress: &dyn Fn(u64, u64),
    ) -> Result<(), String>;
}

/// 真实 HTTP 更新源。`package_url` 由服务端 `/api/v2/app/version` 下发（带下载票据），
/// 未下发时回落到 `{base_url}/api/v2/app/download/{file}`。
#[derive(Debug, Clone)]
pub struct HttpUpdateSource {
    base_url: String,
    manifest_path: String,
    auth_token: Option<String>,
    package_url: Option<String>,
}

impl HttpUpdateSource {
    pub fn new(base_url: impl Into<String>, manifest_path: impl Into<String>) -> Self {
        Self { base_url: base_url.into(), manifest_path: manifest_path.into(), auth_token: None, package_url: None }
    }

    pub fn with_auth_token(mut self, token: impl Into<String>) -> Self {
        self.auth_token = Some(token.into());
        self
    }

    pub fn with_package_url(mut self, url: impl Into<String>) -> Self {
        self.package_url = Some(url.into());
        self
    }

    fn auth_header(&self) -> Option<String> {
        self.auth_token.as_deref().map(authorization_value).filter(|v| !v.is_empty())
    }
}

impl UpdateSource for HttpUpdateSource {
    fn fetch_manifest_bytes(&self) -> Result<Vec<u8>, String> {
        let url = resolve_update_url(&self.base_url, &self.manifest_path)?;
        // 走下载专用的共享 Agent（连接池 + 合理超时 + 智能线路）：
        // 旧实现每次 `ureq::get` 都是一次性连接，清单 / 探针 / 分片各握手一次。
        let auth = self.auth_header();
        let response = crate::route::with_agent(crate::route::AgentKind::Download, |agent| {
            let mut request = agent
                .get(&url)
                .header("User-Agent", USER_AGENT)
                .header("Accept", "application/json");
            if let Some(auth) = auth.as_deref() {
                request = request.header("Authorization", auth);
            }
            request.call()
        })
        .map_err(|e| format!("拉取更新清单失败：{}", e))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(format!("拉取更新清单失败（HTTP {}）", status));
        }
        let mut reader = response.into_body().into_reader();
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut bytes).map_err(|e| format!("读取更新清单失败：{}", e))?;
        Ok(unwrap_manifest_envelope(&bytes))
    }

    fn download_package(
        &self,
        file_name: &str,
        target: &Path,
        progress: &dyn Fn(u64, u64),
    ) -> Result<(), String> {
        let url = match self.package_url.as_deref() {
            Some(url) if !url.trim().is_empty() => resolve_update_url(&self.base_url, url.trim())?,
            _ => resolve_update_url(&self.base_url, &format!("{}{}", DOWNLOAD_PATH, file_name))?,
        };
        let mut headers = Vec::new();
        if let Some(auth) = self.auth_header() {
            headers.push(("Authorization".to_string(), auth));
        }
        let fetcher = UreqRangeFetcher { headers, ..Default::default() };
        let options = DownloadOptions {
            parallel: 8,
            min_chunk_bytes: 1024 * 1024,
            user_agent: USER_AGENT.to_string(),
        };
        let forward = |done: i64, total: i64| progress(done.max(0) as u64, total.max(0) as u64);
        let result = ChunkedDownloader::download(&url, target, &options, &fetcher, Some(&forward), None);
        if !result.ok {
            return Err(if result.error.is_empty() { "下载更新包失败".to_string() } else { result.error });
        }
        Ok(())
    }
}

/// 文件名只保留 basename，并拒绝 cmd 元字符与前导点，防安装脚本注入。
pub fn safe_update_file_name(raw: &str) -> Result<String, String> {
    let name = Path::new(raw)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "更新包文件名非法".to_string())?;
    if name.is_empty() || name.starts_with('.') {
        return Err("更新包文件名非法：不允许以点开头或为空".to_string());
    }
    if name.chars().any(|c| matches!(c, '"' | '\'' | '%' | '&' | '|' | '<' | '>' | '^' | '\r' | '\n')) {
        return Err("更新包文件名非法：包含脚本元字符".to_string());
    }
    Ok(name.to_string())
}

/// 仅 Windows：写临时 `.cmd` 并以 detached 方式启动，随后立即返回。
/// 脚本内容来自已验签的本地包，文件名另由 [`safe_update_file_name`] 收紧。
pub fn spawn_install_script(script: &str) -> Result<(), String> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = script;
        Err("仅 Windows 支持自动更新".to_string())
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;

        let normalized = script.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n");
        let name = format!("kunclient-update-{}-{}.cmd", std::process::id(), crate::diag_extra::unix_now_ms());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, normalized.as_bytes()).map_err(|e| format!("写入更新脚本失败：{}", e))?;
        let path_text = path.to_string_lossy().into_owned();
        if path_text.contains('"') || path_text.contains('\r') || path_text.contains('\n') {
            return Err("更新脚本路径非法".to_string());
        }
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        let mut command = std::process::Command::new("cmd");
        command
            .args(["/c", "start", "", path_text.as_str()])
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        command.spawn().map_err(|e| format!("启动更新脚本失败：{}", e))?;
        Ok(())
    }
}

pub struct UpdateService<S: UpdateSource, V: SignatureVerifier> {
    source: S,
    verifier: V,
    download_dir: PathBuf,
}

impl<S: UpdateSource, V: SignatureVerifier> UpdateService<S, V> {
    pub fn new(source: S, verifier: V, download_dir: impl Into<PathBuf>) -> Self {
        Self { source, verifier, download_dir: download_dir.into() }
    }

    pub fn check(&self, current_version: &str) -> Result<Option<ReleaseInfo>, String> {
        let manifest = self.source.fetch_manifest()?;
        verify_manifest(&manifest, &self.verifier)?;
        if !crate::update::version_newer(&manifest.version, current_version) {
            return Ok(None);
        }
        Ok(Some(ReleaseInfo {
            version: manifest.version,
            file: manifest.file,
            sha256: manifest.sha256,
            signature_base64: manifest.signature_base64,
        }))
    }

    /// 下载更新包并做 SHA-256 + ECDSA 双层校验；`progress(已下载字节, 总字节)`
    /// 由 `UpdateSource::download_package` 在下载过程中持续回调（供界面进度条使用）。
    pub fn download_and_verify_with_progress(
        &self,
        release: &ReleaseInfo,
        progress: &dyn Fn(u64, u64),
    ) -> Result<(PathBuf, VerifyResult), String> {
        std::fs::create_dir_all(&self.download_dir).map_err(|e| format!("创建下载目录失败: {}", e))?;
        // 文件名只允许 basename，且不含 cmd 元字符，防止路径穿越与脚本注入。
        let safe_name = safe_update_file_name(&release.file)?;
        let path = self.download_dir.join(&safe_name);
        self.source.download_package(&safe_name, &path, progress)?;
        let manifest = PackageManifest {
            version: release.version.clone(),
            file: safe_name.to_string(),
            sha256: release.sha256.clone(),
            signature_base64: release.signature_base64.clone(),
        };
        let verify = verify_package(&path, &manifest, &self.verifier);
        if !verify.ok {
            let _ = std::fs::remove_file(&path);
            return Err(verify.error);
        }
        Ok((path, verify))
    }

    pub fn download_and_verify(&self, release: &ReleaseInfo) -> Result<(PathBuf, VerifyResult), String> {
        self.download_and_verify_with_progress(release, &|_, _| {})
    }

    /// 端到端更新（只生成脚本、不执行）：UpToDate / Downloaded(含脚本) / Failed。
    /// 带进度回调版本：下载更新包过程中持续上报字节进度。
    pub fn run_with_progress(
        &self,
        current_version: &str,
        current_exe: &Path,
        progress: &dyn Fn(u64, u64),
    ) -> UpdateOutcome {
        let release = match self.check(current_version) {
            Ok(Some(r)) => r,
            Ok(None) => return UpdateOutcome::UpToDate { current: current_version.to_string() },
            Err(e) => return UpdateOutcome::Failed { reason: e },
        };
        match self.download_and_verify_with_progress(&release, progress) {
            Ok((path, verify)) => UpdateOutcome::Downloaded {
                script: build_apply_update_script(&current_exe.to_string_lossy(), &path.to_string_lossy()),
                path,
                version: release.version,
                verify,
            },
            Err(reason) => UpdateOutcome::Failed { reason },
        }
    }

    /// 端到端更新（只生成脚本、不执行）：UpToDate / Downloaded(含脚本) / Failed。
    pub fn run(&self, current_version: &str, current_exe: &Path) -> UpdateOutcome {
        self.run_with_progress(current_version, current_exe, &|_, _| {})
    }

    fn run_and_apply_inner<F>(
        &self,
        current_version: &str,
        current_exe: &Path,
        launch: F,
    ) -> UpdateOutcome
    where
        F: Fn(&str) -> Result<(), String>,
    {
        match self.run(current_version, current_exe) {
            UpdateOutcome::Downloaded { path, version, script, verify } => match launch(&script) {
                Ok(()) => UpdateOutcome::Downloaded { path, version, script, verify },
                Err(reason) => UpdateOutcome::Failed { reason },
            },
            other => other,
        }
    }

    /// 端到端更新并启动安装脚本。仅 `Downloaded` 分支执行脚本；启动失败返回 `Failed`。
    pub fn run_and_apply(&self, current_version: &str, current_exe: &Path) -> UpdateOutcome {
        self.run_and_apply_inner(current_version, current_exe, spawn_install_script)
    }

    /// 同 [`Self::run_and_apply`]，下载更新包时把字节进度传给 `progress`（界面进度条）。
    pub fn run_and_apply_with_progress(
        &self,
        current_version: &str,
        current_exe: &Path,
        progress: &dyn Fn(u64, u64),
    ) -> UpdateOutcome {
        match self.run_with_progress(current_version, current_exe, progress) {
            UpdateOutcome::Downloaded { path, version, script, verify } => match spawn_install_script(&script) {
                Ok(()) => UpdateOutcome::Downloaded { path, version, script, verify },
                Err(reason) => UpdateOutcome::Failed { reason },
            },
            other => other,
        }
    }
}

pub fn current_exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("KunClient.exe"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    struct FakeSource {
        manifest: Vec<u8>,
        payload: Vec<u8>,
        fail_download: bool,
    }
    impl UpdateSource for FakeSource {
        fn fetch_manifest_bytes(&self) -> Result<Vec<u8>, String> {
            Ok(self.manifest.clone())
        }
        fn download_package(&self, _file: &str, target: &Path, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
            if self.fail_download {
                return Err("network".to_string());
            }
            std::fs::write(target, &self.payload).map_err(|e| e.to_string())?;
            progress(self.payload.len() as u64, self.payload.len() as u64);
            Ok(())
        }
    }
    struct FakeVerifier(bool);
    impl SignatureVerifier for FakeVerifier {
        fn configured(&self) -> bool { self.0 }
        fn verify(&self, _payload: &[u8], _sig: &str) -> bool { self.0 }
    }

    fn source(version: &str, payload: &[u8]) -> FakeSource {
        let hash = hex::encode(Sha256::digest(payload));
        let manifest = serde_json::json!({
            "version": version,
            "file": "KunClient-test.exe",
            "sha256": hash,
            "sig": "c2ln"
        });
        FakeSource { manifest: manifest.to_string().into_bytes(), payload: payload.to_vec(), fail_download: false }
    }

    #[test]
    fn update_urls_stay_on_configured_origin_and_require_tls() {
        assert_eq!(
            resolve_update_url("https://kunawa.cn/", "/api/v2/app/update-manifest").unwrap(),
            "https://kunawa.cn/api/v2/app/update-manifest"
        );
        assert_eq!(
            resolve_update_url("https://kunawa.cn:443/base/", "download/ticket?id=1").unwrap(),
            "https://kunawa.cn/base/download/ticket?id=1"
        );
        assert!(resolve_update_url("https://kunawa.cn", "https://cdn.example/package.exe").is_err());
        assert!(resolve_update_url("https://kunawa.cn", "http://kunawa.cn/package.exe").is_err());
        assert!(resolve_update_url("http://kunawa.cn", "/api/v2/app/update-manifest").is_err());
        assert!(resolve_update_url("http://127.0.0.1:9000", "/api/v2/app/update-manifest").is_ok());
        assert!(resolve_update_url("https://user:pass@kunawa.cn", "/package.exe").is_err());
        assert!(resolve_update_url("https://kunawa.cn/?next=evil", "/package.exe").is_err());
        assert!(resolve_update_url("https://kunawa.cn", "/package.exe#fragment").is_err());
    }

    #[test]
    fn invalid_manifest_signature_blocks_download_before_io() {
        let dir = tempfile::tempdir().unwrap();
        let mut bad = source("9.9.9", b"MZ-untrusted");
        bad.fail_download = true;
        let svc = UpdateService::new(bad, FakeVerifier(false), dir.path());
        match svc.run("1.0.1", Path::new("C:/app/KunClient.exe")) {
            UpdateOutcome::Failed { reason } => {
                assert!(reason.contains("签名"), "must fail in manifest verification, not download: {reason}");
            }
            other => panic!("unexpected: {other:?}"),
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn up_to_date_when_manifest_not_newer() {
        let dir = tempfile::tempdir().unwrap();
        let svc = UpdateService::new(source("3.1.7", b"pkg"), FakeVerifier(true), dir.path());
        match svc.run("3.1.7", Path::new("C:/app/KunClient.exe")) {
            UpdateOutcome::UpToDate { current } => assert_eq!(current, "3.1.7"),
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[test]
    fn stable_client_receives_beta_update() {
        // 2026-12-16 用户要求「正式版能收到 beta 版本的更新」：
        // 正式版 3.1.7 的数字版本大于 beta 1.0.0-beta-20261212，但仍应提示并可更新。
        let dir = tempfile::tempdir().unwrap();
        let svc = UpdateService::new(source("1.0.0-beta-20261212", b"MZ-beta"), FakeVerifier(true), dir.path());
        match svc.run("3.1.7", Path::new("C:/app/KunClient.exe")) {
            UpdateOutcome::Downloaded { version, .. } => assert_eq!(version, "1.0.0-beta-20261212"),
            other => panic!("正式版应收到 beta 更新，实际：{:?}", other),
        }
        // 已经是同一个 beta：不重复提示
        let again = UpdateService::new(source("1.0.0-beta-20261212", b"MZ-beta"), FakeVerifier(true), dir.path());
        match again.run("1.0.0-beta-20261212", Path::new("C:/app/KunClient.exe")) {
            UpdateOutcome::UpToDate { .. } => {}
            other => panic!("同一 beta 不应重复更新：{:?}", other),
        }
    }

    #[test]
    fn download_verify_and_script() {
        let dir = tempfile::tempdir().unwrap();
        let svc = UpdateService::new(source("3.1.8", b"MZ-payload"), FakeVerifier(true), dir.path());
        match svc.run("3.1.7", Path::new("C:/app/KunClient.exe")) {
            UpdateOutcome::Downloaded { script, version, verify, path } => {
                assert_eq!(version, "3.1.8");
                assert!(verify.ok && verify.hash_ok && verify.sig_ok);
                assert!(path.exists());
                assert!(script.contains(":rollback"));
                assert!(!script.contains("C:/app/"));
            }
            other => panic!("unexpected: {:?}", other),
        }
    }

    #[test]
    fn run_with_progress_forwards_download_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let svc = UpdateService::new(source("3.1.8", b"MZ-payload"), FakeVerifier(true), dir.path());
        let seen = std::cell::RefCell::new(Vec::new());
        let outcome = svc.run_with_progress("3.1.7", Path::new("C:/app/KunClient.exe"), &|done, total| {
            seen.borrow_mut().push((done, total));
        });
        match outcome {
            UpdateOutcome::Downloaded { version, .. } => assert_eq!(version, "3.1.8"),
            other => panic!("unexpected: {:?}", other),
        }
        let seen = seen.into_inner();
        assert!(!seen.is_empty(), "下载过程应上报进度");
        assert_eq!(*seen.last().unwrap(), (b"MZ-payload".len() as u64, b"MZ-payload".len() as u64));
    }

    #[test]
    fn verify_failure_deletes_package() {
        let dir = tempfile::tempdir().unwrap();
        let svc = UpdateService::new(source("3.1.8", b"MZ-payload"), FakeVerifier(false), dir.path());
        match svc.run("3.1.7", Path::new("C:/app/KunClient.exe")) {
            UpdateOutcome::Failed { reason } => assert!(!reason.is_empty()),
            other => panic!("unexpected: {:?}", other),
        }
        assert!(!dir.path().join("KunClient-test.exe").exists());
    }

    #[test]
    fn manifest_envelope_unwraps_data_only() {
        let wrapped = serde_json::json!({
            "success": true,
            "data": { "version": "3.1.8", "file": "KunClient.exe", "sha256": "a", "sig": "b" }
        });
        let bytes = unwrap_manifest_envelope(wrapped.to_string().as_bytes());
        let doc: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(doc.get("success").is_none());
        assert_eq!(doc["version"], "3.1.8");

        let bare = br#"{"version":"3.1.8","file":"x","sha256":"a","sig":"b"}"#;
        assert_eq!(unwrap_manifest_envelope(bare), bare.to_vec());
        assert_eq!(unwrap_manifest_envelope(b"not json"), b"not json".to_vec());
    }

    #[test]
    fn update_file_name_rejects_injection() {
        assert_eq!(safe_update_file_name("C:/tmp/KunClient-3.1.8.exe").unwrap(), "KunClient-3.1.8.exe");
        // 路径穿越由 basename 提取消解，不视为非法文件名。
        assert_eq!(safe_update_file_name("..\\evil.exe").unwrap(), "evil.exe");
        for bad in [
            "a%b.exe",
            "a'b.exe",
            "a&b.exe",
            "a|b.exe",
            "a<b.exe",
            "a>b.exe",
            "a^b.exe",
            "a\"b.exe",
            "a\r\nb.exe",
            ".hidden",
        ] {
            assert!(safe_update_file_name(bad).is_err(), "should reject: {}", bad);
        }
    }

    #[test]
    fn apply_only_on_downloaded_branch() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let exe = Path::new("C:/app/KunClient.exe");

        let up_to_date = UpdateService::new(source("3.1.7", b"pkg"), FakeVerifier(true), dir.path());
        let launches = AtomicUsize::new(0);
        match up_to_date.run_and_apply_inner("3.1.7", exe, |_| {
            launches.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }) {
            UpdateOutcome::UpToDate { .. } => {}
            other => panic!("unexpected: {:?}", other),
        }
        assert_eq!(launches.load(Ordering::Relaxed), 0);

        let failed = UpdateService::new(source("3.1.8", b"pkg"), FakeVerifier(false), dir.path());
        match failed.run_and_apply_inner("3.1.7", exe, |_| {
            launches.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }) {
            UpdateOutcome::Failed { .. } => {}
            other => panic!("unexpected: {:?}", other),
        }
        assert_eq!(launches.load(Ordering::Relaxed), 0);

        let downloaded = UpdateService::new(source("3.1.8", b"pkg"), FakeVerifier(true), dir.path());
        match downloaded.run_and_apply_inner("3.1.7", exe, |script| {
            launches.fetch_add(1, Ordering::Relaxed);
            assert!(script.contains(":rollback"));
            Ok(())
        }) {
            UpdateOutcome::Downloaded { .. } => {}
            other => panic!("unexpected: {:?}", other),
        }
        assert_eq!(launches.load(Ordering::Relaxed), 1);

        let launch_failure = UpdateService::new(source("3.1.8", b"pkg"), FakeVerifier(true), dir.path());
        match launch_failure.run_and_apply_inner("3.1.7", exe, |_| Err("spawn failed".to_string())) {
            UpdateOutcome::Failed { reason } => assert_eq!(reason, "spawn failed"),
            other => panic!("unexpected: {:?}", other),
        }
    }
}
