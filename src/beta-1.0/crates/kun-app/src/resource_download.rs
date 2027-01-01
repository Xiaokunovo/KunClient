//! 运行时资源云端下载：platform-tools(adb/fastboot) 与 scrcpy。
//!
//! 流程固定为：服务端 meta(SHA-256/大小) → 8 段 Range 下载 → 哈希校验 →
//! 安全解压(路径穿越防护 + 去掉公共顶层目录) → 原子替换缓存目录。
//! 校验失败一律删除下载包；解压/安装失败保留原有安装，不把工具搞坏。

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::chunked_download::{ChunkedDownloader, DownloadOptions, UreqRangeFetcher};

const USER_AGENT: &str = concat!("KunClient/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    PlatformTools,
    Scrcpy,
}

impl ResourceKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tools" | "platform-tools" | "platform_tools" => Some(Self::PlatformTools),
            "scrcpy" | "mirror" => Some(Self::Scrcpy),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::PlatformTools => "platform-tools（adb / fastboot）",
            Self::Scrcpy => "scrcpy（投屏引擎）",
        }
    }

    fn meta_path(self) -> &'static str {
        match self {
            Self::PlatformTools => "/api/v2/packages/tools/meta",
            Self::Scrcpy => "/api/v2/packages/scrcpy/meta",
        }
    }

    fn file_path(self) -> &'static str {
        match self {
            Self::PlatformTools => "/api/v2/packages/tools/file",
            Self::Scrcpy => "/api/v2/packages/scrcpy/file",
        }
    }

    fn cache_dir(self) -> PathBuf {
        match self {
            Self::PlatformTools => crate::config::paths::cache("platform-tools"),
            Self::Scrcpy => crate::config::paths::cache("scrcpy"),
        }
    }

    fn expected_file(self) -> &'static str {
        match self {
            Self::PlatformTools => "adb.exe",
            Self::Scrcpy => "scrcpy.exe",
        }
    }

    /// 老服务端还没有 meta 路由时的固定文件名（与 /api/v2/packages/*/file 一致）。
    fn package_file(self) -> &'static str {
        match self {
            Self::PlatformTools => "tools.zip",
            Self::Scrcpy => "scrcpy.zip",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResourceStatus {
    pub installed: bool,
    pub path: Option<PathBuf>,
    pub note: String,
}

/// 是否已安装：兼容 scrcpy 的版本子目录布局。
pub fn status(kind: ResourceKind) -> ResourceStatus {
    let dir = kind.cache_dir();
    let expected = kind.expected_file();
    let direct = dir.join(expected);
    if direct.is_file() {
        return ResourceStatus { installed: true, path: Some(direct), note: "已安装".to_string() };
    }
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let nested = entry.path().join(expected);
            if nested.is_file() {
                return ResourceStatus {
                    installed: true,
                    path: Some(nested),
                    note: format!("已安装（{}）", entry.file_name().to_string_lossy()),
                };
            }
        }
    }
    ResourceStatus { installed: false, path: None, note: "未安装，可点「云端下载」".to_string() }
}

#[derive(Debug, Clone)]
struct ResourceMeta {
    file: String,
    size: u64,
    sha256: String,
}

/// 解析 meta 响应（纯函数，便于单测）。
fn parse_meta(bytes: &[u8]) -> Result<ResourceMeta, String> {
    let doc: Value = serde_json::from_slice(bytes).map_err(|e| format!("资源元数据 JSON 解析失败：{e}"))?;
    if doc.get("success").and_then(Value::as_bool) != Some(true) {
        let msg = doc.get("message").and_then(Value::as_str).unwrap_or("服务端未返回资源元数据");
        return Err(msg.to_string());
    }
    let data = doc.get("data").ok_or_else(|| "资源元数据缺少 data".to_string())?;
    let file = data.get("file").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let sha256 = data.get("sha256").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
    let size = data.get("size").and_then(Value::as_u64).unwrap_or(0);
    if file.is_empty() || Path::new(&file).file_name().and_then(|n| n.to_str()) != Some(file.as_str()) {
        return Err("资源文件名非法".to_string());
    }
    if sha256.len() != 64 || !sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("资源 SHA-256 非法".to_string());
    }
    if size == 0 {
        return Err("资源大小为 0".to_string());
    }
    Ok(ResourceMeta { file, size, sha256 })
}

/// 下载 + 校验 + 解压 + 安装。`log` 用于把进度写回 UI。
pub fn download_and_install(
    base_url: &str,
    kind: ResourceKind,
    log: &dyn Fn(&str),
) -> Result<String, String> {
    let base = base_url.trim();
    if base.is_empty() {
        return Err("服务器地址为空".to_string());
    }
    log(&format!("拉取 {} 元数据…", kind.name()));

    let mut api = crate::net::ApiClient::new(base);
    if api.ensure_session().is_err() {
        return Err("无法连接服务器（握手失败）".to_string());
    }
    let response = api.get(kind.meta_path());
    // 兼容尚未部署 meta 路由的服务端：404/空响应时回落到固定文件名直链下载。
    // 这时没有服务端校验和可比，只记录本地 SHA-256，不把缺失元数据伪装成校验通过。
    let meta = if response.ok {
        match parse_meta(&response.body) {
            Ok(m) => Some(m),
            Err(e) => return Err(e),
        }
    } else if response.status == 404 {
        log("服务端未提供资源元数据接口，回落固定文件名下载（无法校验服务端校验和）");
        None
    } else {
        return Err(format!("拉取资源元数据失败：{}", if response.error.is_empty() { format!("HTTP {}", response.status) } else { response.error.clone() }));
    };

    let file_name = meta.as_ref().map(|m| m.file.clone()).unwrap_or_else(|| kind.package_file().to_string());
    let size_hint = meta.as_ref().map(|m| m.size).unwrap_or(0);

    let cache = crate::config::paths::cache_root();
    let downloads = cache.join("downloads");
    std::fs::create_dir_all(&downloads).map_err(|e| format!("创建下载目录失败：{e}"))?;
    let zip_path = downloads.join(&file_name);
    let url = format!("{}/{}", base.trim_end_matches('/'), kind.file_path().trim_start_matches('/'));
    log(&format!("下载 {}（{}，8 段并发）…", file_name, if size_hint > 0 { format!("{size_hint} 字节") } else { "大小未知".to_string() }));

    let fetcher = UreqRangeFetcher { user_agent: USER_AGENT.to_string(), ..Default::default() };
    let options = DownloadOptions { parallel: 8, min_chunk_bytes: 1024 * 1024, user_agent: USER_AGENT.to_string() };
    let result = ChunkedDownloader::download(&url, &zip_path, &options, &fetcher, None, None);
    if !result.ok {
        let _ = std::fs::remove_file(&zip_path);
        return Err(format!("下载失败：{}", result.error));
    }

    let actual = crate::update::file_sha256(&zip_path);
    if let Some(expected) = meta.as_ref().map(|m| m.sha256.as_str()) {
        if actual != expected {
            let _ = std::fs::remove_file(&zip_path);
            return Err(format!("资源 SHA-256 校验失败（期望 {}，实得 {}），已删除下载包", expected, actual));
        }
        log("SHA-256 校验通过，开始解压安装…");
    } else {
        log(&format!("未配置服务端校验和，仅记录本地 SHA-256：{actual}"));
    }

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let staging = cache.join(format!(".{}-install-{}", kind_slug(kind), stamp));
    let _ = std::fs::remove_dir_all(&staging);
    let count = extract_package(&zip_path, &staging)?;
    if find_file(&staging, kind.expected_file()).is_none() {
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_file(&zip_path);
        return Err(format!("资源包内找不到 {}", kind.expected_file()));
    }

    let final_dir = kind.cache_dir();
    let old = cache.join(format!(".{}-old-{}", kind_slug(kind), stamp));
    let had_old = final_dir.exists();
    if had_old {
        std::fs::rename(&final_dir, &old).map_err(|e| format!("备份旧版本失败：{e}"))?;
    }
    if let Err(e) = std::fs::rename(&staging, &final_dir) {
        if had_old {
            let _ = std::fs::rename(&old, &final_dir);
        }
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("安装失败：{e}"));
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&old);
    }
    let _ = std::fs::remove_file(&zip_path);
    let installed = find_file(&final_dir, kind.expected_file()).unwrap_or_else(|| final_dir.join(kind.expected_file()));
    Ok(format!("已安装 {}（{count} 个文件）：{}", kind.name(), installed.display()))
}

/// 下载**单个**驱动安装包（`/assets/drivers/<名>`）到指定路径。
///
/// 与 `download_and_install` 的区别：驱动是散装文件（.exe / .zip / .inf），
/// 服务端 `/api/v2/packages/drivers` 只给清单和直链，没有 meta 里的 SHA-256，
/// 所以这里**不假装校验通过**：只做分段下载 + 落盘，并把本地 SHA-256 写进日志。
pub fn download_driver(
    url: &str,
    target: &Path,
    log: &dyn Fn(&str),
) -> Result<u64, String> {
    download_driver_with_progress(url, target, 0, None, None, log)
}

/// 与 [`download_driver`] 相同，但支持用服务端清单里的 `size` 跳过 Range 探测，
/// 并回调 `progress(done, total)` 给界面显示真实下载进度。
pub fn download_driver_with_progress(
    url: &str,
    target: &Path,
    size_hint: u64,
    progress: Option<&dyn Fn(i64, i64)>,
    cancel: Option<&dyn Fn() -> bool>,
    log: &dyn Fn(&str),
) -> Result<u64, String> {
    if url.trim().is_empty() {
        return Err("驱动下载地址为空".to_string());
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建驱动目录失败：{e}"))?;
    }
    let partial = target.with_extension(format!(
        "{}.part",
        target
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_else(|| "bin".into())
    ));
    log(&format!("下载 {}（8 段并发）…", target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));

    let fetcher = UreqRangeFetcher { user_agent: USER_AGENT.to_string(), ..Default::default() };
    let options = DownloadOptions { parallel: 8, min_chunk_bytes: 1024 * 1024, user_agent: USER_AGENT.to_string() };
    let result = if size_hint > 0 {
        ChunkedDownloader::download_with_total(
            url,
            &partial,
            &options,
            &fetcher,
            size_hint as i64,
            progress,
            cancel,
        )
    } else {
        ChunkedDownloader::download(url, &partial, &options, &fetcher, progress, cancel)
    };
    if !result.ok {
        let _ = std::fs::remove_file(&partial);
        return Err(format!("下载失败：{}", result.error));
    }
    let bytes = std::fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
    if bytes == 0 {
        let _ = std::fs::remove_file(&partial);
        return Err("下载结果为空文件（服务端可能返回了错误页）".to_string());
    }
    // 原子替换：先删旧再改名，避免半包留在正式文件名上。
    let _ = std::fs::remove_file(target);
    std::fs::rename(&partial, target).map_err(|e| {
        let _ = std::fs::remove_file(&partial);
        format!("保存驱动失败：{e}")
    })?;
    log(&format!("本地 SHA-256：{}", crate::update::file_sha256(target)));
    Ok(bytes)
}

fn kind_slug(kind: ResourceKind) -> &'static str {    match kind {
        ResourceKind::PlatformTools => "platform-tools",
        ResourceKind::Scrcpy => "scrcpy",
    }
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let direct = dir.join(name);
    if direct.is_file() {
        return Some(direct);
    }
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| find_file(&entry.path(), name))
        .next()
}

/// 安全解压：把 `\` 归一为 `/`，拒绝 `..`/绝对路径/盘符；
/// 若所有条目共享同一个顶层目录，则剥掉该层（platform-tools.zip / scrcpy zip 常见布局）。
fn extract_package(zip_path: &Path, target: &Path) -> Result<usize, String> {
    let file = std::fs::File::open(zip_path).map_err(|e| format!("打开资源包失败：{e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("解析资源包失败：{e}"))?;
    std::fs::create_dir_all(target).map_err(|e| format!("创建解压目录失败：{e}"))?;

    let mut normalized: Vec<(usize, String)> = Vec::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index).map_err(|e| format!("读取 ZIP 条目失败：{e}"))?;
        let name = crate::tools::sanitize_zip_entry_name(entry.name())?;
        normalized.push((index, name));
    }

    // 公共顶层目录：所有条目都有 '/' 且第一段相同。
    let first_segment = |name: &str| name.split('/').next().unwrap_or("").to_string();
    let prefix = normalized
        .first()
        .map(|(_, n)| first_segment(n))
        .filter(|first| !first.is_empty())
        .filter(|first| normalized.iter().all(|(_, n)| n.contains('/') && first_segment(n) == *first))
        .unwrap_or_default();

    let mut count = 0usize;
    for (index, name) in normalized {
        let relative = if prefix.is_empty() {
            name.clone()
        } else {
            name.strip_prefix(&format!("{prefix}/")).unwrap_or(&name).to_string()
        };
        if relative.is_empty() {
            continue;
        }
        let mut entry = archive.by_index(index).map_err(|e| format!("读取 ZIP 条目失败：{e}"))?;
        let out = target.join(&relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| format!("创建目录失败：{e}"))?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
        }
        let mut data = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut data).map_err(|e| format!("解压失败：{e}"))?;
        std::fs::write(&out, data).map_err(|e| format!("写入文件失败：{e}"))?;
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_resource_kind_and_meta() {
        assert_eq!(ResourceKind::parse("platform-tools"), Some(ResourceKind::PlatformTools));
        assert_eq!(ResourceKind::parse("SCRCPY"), Some(ResourceKind::Scrcpy));
        assert_eq!(ResourceKind::parse("bogus"), None);
        let doc = serde_json::json!({
            "success": true,
            "data": { "schema": 1, "file": "tools.zip", "size": 12, "sha256": "a".repeat(64) }
        });
        let meta = parse_meta(doc.to_string().as_bytes()).unwrap();
        assert_eq!(meta.file, "tools.zip");
        assert_eq!(meta.size, 12);
        assert_eq!(meta.sha256, "a".repeat(64));
        let bad = serde_json::json!({ "success": true, "data": { "file": "../x", "size": 1, "sha256": "b".repeat(64) } });
        assert!(parse_meta(bad.to_string().as_bytes()).is_err());
    }
}
