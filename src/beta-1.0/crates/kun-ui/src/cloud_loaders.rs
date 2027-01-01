//! 云端引导库（`/api/v2/loaders/firehose/*`）：索引拉取 + 本机缓存 + 整套包下载。
//!
//! 服务端 `assets/loaders/firehose/<品牌>/…` 目录即清单，索引每条为：
//! `{ brand, model, name, size, files: [{ name, size }] }`
//!   · `name` —— 要填进「引导」框的主文件（Programmer 本体，或 qsahara 多镜像清单 XML）；
//!   · `files` —— 整套包（Programmer + Digest/Sign，或多镜像同级镜像），一次整套下载。
//!
//! 下载落盘到 `<state>/cache/loaders/firehose/<相对路径>`；已存在且大小一致的文件
//! 直接复用（断下载 / 重复选择不重下）。

use std::path::{Path, PathBuf};

use kun_app::chunked_download::{ChunkedDownloader, DownloadOptions, RangeFetcher, UreqRangeFetcher};
use kun_app::net::ApiClient;
use serde_json::Value;

/// 包内一个文件（`name` 是服务端相对路径，如 `欧加/7+Gen2/Firehose.melf`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudFile {
    pub name: String,
    pub size: u64,
}

/// 云端引导库一条（一个机型 / 芯片 = 一个整套包）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudLoader {
    pub brand: String,
    pub model: String,
    /// 主文件名（相对路径）
    pub name: String,
    pub size: u64,
    pub files: Vec<CloudFile>,
}

impl CloudLoader {
    /// 下拉里显示的型号名 —— 把「已熔断 / 未熔断」写清楚，避免选错引导变砖。
    ///
    /// 2026-12-20 用户确认的云端引导库命名规则（**仅欧加** 8Gen3 / 8E）：
    ///   · 带 `_NEW` 后缀 = **已熔断** 的机器用；
    ///   · 不带后缀      = **未熔断** 的机器用。
    /// 🔴 2026-12-20 晚用户纠正：这套「熔断」后缀**只属于欧加**。小米免授权引导的
    ///    8E / 8Gen2 不区分熔断（它们标题写的是「铠侠禁用」，由云端条目自己的名字给出），
    ///    之前按型号名全局匹配，把小米的 8E 也标成了「8E（未熔断）」——错的。
    ///    现在只有欧加品牌走熔断后缀，其它品牌一律原样显示。
    pub fn display_model(&self) -> String {
        if self.brand == "欧加" {
            if let Some(base) = self.model.strip_suffix("_NEW") {
                return format!("{base}（已熔断）");
            }
            match self.model.as_str() {
                "8Gen3" => return "8Gen3（未熔断）".to_string(),
                "8E" => return "8E（未熔断）".to_string(),
                _ => {}
            }
        }
        self.model.clone()
    }

    /// 下拉框 / 日志里的展示名：`品牌 · 型号（状态）`
    pub fn label(&self) -> String {
        format!("{} · {}", self.brand, self.display_model())
    }

    /// 主文件在本机的绝对路径（下载后）。
    pub fn main_local_path(&self) -> Option<PathBuf> {
        local_path_for(&self.name)
    }

    /// 整套包的总字节数。
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
}

/// 云端引导库本机缓存根：`<state>/cache/loaders/firehose`
pub fn local_root() -> PathBuf {
    kun_app::config::paths::cache("loaders").join("firehose")
}

fn index_cache_path() -> PathBuf {
    kun_app::config::paths::cache("loaders").join("index.json")
}

/// 服务端相对路径 → 本机安全路径（拒绝 `..` / 绝对路径 / 盘符 / 空段）。
/// 解析失败返回 `None`，调用方按无效条目处理。
pub fn local_path_for(rel: &str) -> Option<PathBuf> {
    let rel = rel.trim();
    if rel.is_empty() {
        return None;
    }
    let mut out = local_root();
    let mut count = 0usize;
    for part in rel.split(['/', '\\']) {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        if part.contains(':') || part.contains('\0') {
            return None;
        }
        out.push(part);
        count += 1;
    }
    if count == 0 {
        None
    } else {
        Some(out)
    }
}

fn parse_entries(data: &[Value]) -> Vec<CloudLoader> {
    let mut out = Vec::new();
    for item in data {
        let str_of = |key: &str| {
            item.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        };
        let brand = str_of("brand");
        let model = str_of("model");
        let name = str_of("name");
        if name.is_empty() || local_path_for(&name).is_none() {
            continue;
        }
        let size = item.get("size").and_then(Value::as_u64).unwrap_or(0);
        let mut files: Vec<CloudFile> = Vec::new();
        if let Some(arr) = item.get("files").and_then(Value::as_array) {
            for f in arr {
                let fname = f.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
                if fname.is_empty() || local_path_for(&fname).is_none() {
                    continue;
                }
                let fsize = f.get("size").and_then(Value::as_u64).unwrap_or(0);
                files.push(CloudFile { name: fname, size: fsize });
            }
        }
        // 兼容旧索引（只有主文件字段、没有 files 数组）
        if files.is_empty() {
            files.push(CloudFile { name: name.clone(), size });
        }
        // 主文件必须在 files 里；不在就补进去（防止服务端返回不完整的清单）
        if !files.iter().any(|f| f.name == name) {
            files.insert(0, CloudFile { name: name.clone(), size });
        }
        out.push(CloudLoader { brand, model, name, size, files });
    }
    out
}

/// 解析 `/api/v2/loaders/firehose/index` 的 JSON 文档。
pub fn parse_index(doc: &Value) -> Result<Vec<CloudLoader>, String> {
    if doc.get("success").and_then(Value::as_bool) == Some(false) {
        let msg = doc
            .get("message")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("服务器返回失败");
        return Err(msg.to_string());
    }
    let data = doc
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| "云端引导库响应格式异常（缺少 data）".to_string())?;
    Ok(parse_entries(data))
}

/// 匿名拉取云端引导库索引（握手 + GET，不走登录态）。
pub fn fetch_index(base: &str) -> Result<Vec<CloudLoader>, String> {
    let mut api = ApiClient::new(base);
    api.ensure_session().map_err(|e| e.to_string())?;
    let res = api.get("/api/v2/loaders/firehose/index");
    if !res.ok {
        return Err(if res.error.is_empty() {
            format!("云端引导库请求失败（HTTP {}）", res.status)
        } else {
            res.error
        });
    }
    let doc: Value = serde_json::from_slice(&res.body)
        .map_err(|_| "云端引导库响应不是有效 JSON".to_string())?;
    parse_index(&doc)
}

/// 读取本机缓存的索引（没有缓存 / 损坏都返回空表，不报错）。
pub fn load_cache() -> Vec<CloudLoader> {
    let Ok(text) = std::fs::read_to_string(index_cache_path()) else {
        return Vec::new();
    };
    let Ok(doc) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    parse_index(&doc).unwrap_or_default()
}

/// 把索引写入本机缓存（先写临时文件再改名，避免半截 JSON）。
pub fn save_cache(entries: &[CloudLoader]) {
    let data: Vec<Value> = entries
        .iter()
        .map(|e| {
            serde_json::json!({
                "brand": e.brand,
                "model": e.model,
                "name": e.name,
                "size": e.size,
                "files": e.files.iter().map(|f| serde_json::json!({
                    "name": f.name,
                    "size": f.size,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let doc = serde_json::json!({ "success": true, "data": data });
    let path = index_cache_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, doc.to_string()).is_ok() {
        // Windows 上 rename 覆盖已存在文件会失败：先删旧文件。
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::rename(&tmp, &path);
    }
}

/// URL query 值百分号编码（UTF-8；保留 RFC 3986 unreserved 字符）。
pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for b in input.bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{:02X}", b));
        }
    }
    out
}

/// 单文件 ≥ 该阈值时走多段并发 Range（小于它直接单连接整包，省一次探测往返）。
const PARALLEL_THRESHOLD_BYTES: u64 = 512 * 1024;
/// 大文件分片数（与驱动 / 资源下载器同口径）。
const PARALLEL_SEGMENTS: usize = 8;
/// 下载器 UA（与 ApiClient / 更新下载器一致）。
const DOWNLOAD_UA: &str = concat!("KunClient/", env!("CARGO_PKG_VERSION"));

/// 静态直链：`{base}/assets/loaders/firehose/<逐段 URL 编码的相对路径>`。
///
/// 服务端 `assets/loaders/firehose` 目录同时挂在 `/assets` 静态路由下：
///   · 带 `Cache-Control: public, max-age=14400`，Cloudflare 透传 `Range`（实测 206）；
///   · 而 `/api/v2/loaders/firehose/file` 之前是 `max-age=0`，经 CF 会被降级成 200 整包，
///     分段并发直接失效。所以优先走静态直链，API 直链只做兜底。
pub fn static_url(base: &str, rel: &str) -> String {
    let encoded = rel
        .trim()
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .map(url_encode)
        .collect::<Vec<_>>()
        .join("/");
    format!(
        "{}/assets/loaders/firehose/{}",
        base.trim_end_matches('/'),
        encoded
    )
}

/// API 直链（兜底：静态直链拿不到时再试一次）。
pub fn api_url(base: &str, rel: &str) -> String {
    format!(
        "{}/api/v2/loaders/firehose/file?name={}",
        base.trim_end_matches('/'),
        url_encode(rel)
    )
}

/// 一个待下载文件（路径 / 大小 / 两条直链）。
struct PendingFile {
    idx: usize,
    name: String,
    file_name: String,
    target: PathBuf,
    tmp: PathBuf,
    part_tmp: PathBuf,
    size: u64,
    static_url: String,
    api_url: String,
}

impl PendingFile {
    fn cleanup_tmp(&self) {
        let _ = std::fs::remove_file(&self.tmp);
        let _ = std::fs::remove_file(&self.part_tmp);
    }
}

/// 整套包下载的进度快照（字节级 + 文件级，供下拉框进度条显示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DownloadProgress {
    /// 已下载字节数（含已缓存命中的文件；总大小未知时为 0）
    pub bytes_done: u64,
    /// 整套包总字节数（索引给出的大小之和；索引没给大小时为 0）
    pub bytes_total: u64,
    /// 已就绪文件数（含已缓存命中的）
    pub files_done: usize,
    /// 整套文件数
    pub files_total: usize,
}

impl DownloadProgress {
    /// 0.0–1.0 的完成比例；字节总数未知时按文件数算。
    pub fn fraction(&self) -> f32 {
        if self.bytes_total > 0 {
            (self.bytes_done.min(self.bytes_total) as f64 / self.bytes_total as f64) as f32
        } else if self.files_total > 0 {
            self.files_done.min(self.files_total) as f32 / self.files_total as f32
        } else {
            0.0
        }
    }
}

/// 下载单个文件到 `job.target`：大文件 8 段并发 Range（共享带连接池的下载 Agent），
/// 小文件单连接整包；静态直链失败自动回落 API 直链；落盘前校验字节数。
/// `on_bytes` 在下载过程中上报该文件已收到的字节数（0 = 重新开始，如换兜底直链）。
fn download_one_file(
    job: &PendingFile,
    cancel: &dyn Fn() -> bool,
    on_bytes: &dyn Fn(u64),
) -> Result<(), String> {
    let fetcher = UreqRangeFetcher { user_agent: DOWNLOAD_UA.to_string(), ..Default::default() };
    let options = DownloadOptions {
        parallel: PARALLEL_SEGMENTS,
        min_chunk_bytes: PARALLEL_THRESHOLD_BYTES as i64,
        user_agent: DOWNLOAD_UA.to_string(),
    };
    let mut last_err = String::new();
    for url in [job.static_url.as_str(), job.api_url.as_str()] {
        if cancel() {
            return Err("下载已取消".to_string());
        }
        on_bytes(0);
        job.cleanup_tmp();
        // 大文件（或索引没给大小、无法判断）走分段并发下载器：索引里已知大小就跳过
        // 0-0 探测请求（省 1–2.5 s TTFB）；小文件直接单连接抓取。
        let result: Result<(), String> =
            if job.size == 0 || job.size >= PARALLEL_THRESHOLD_BYTES {
                let known = job.size.min(i64::MAX as u64) as i64;
                let progress: &dyn Fn(i64, i64) = &|done, _total| on_bytes(done.max(0) as u64);
                let r = ChunkedDownloader::download_with_total(
                    url, &job.tmp, &options, &fetcher, known, Some(progress), Some(cancel),
                );
                if r.ok {
                    Ok(())
                } else {
                    Err(r.error)
                }
            } else {
                match fetcher.fetch_all(url, cancel) {
                    Ok(data) => std::fs::write(&job.tmp, &data)
                        .map_err(|e| format!("写入引导缓存失败：{e}")),
                    Err(e) => Err(e),
                }
            };
        match result {
            Ok(()) => {
                let got = std::fs::metadata(&job.tmp).map(|m| m.len()).unwrap_or(0);
                if job.size > 0 && got != job.size {
                    job.cleanup_tmp();
                    last_err = format!(
                        "下载 {} 不完整（{got} / {} 字节）",
                        job.file_name, job.size
                    );
                    continue;
                }
                let _ = std::fs::remove_file(&job.target);
                std::fs::rename(&job.tmp, &job.target)
                    .map_err(|e| format!("写入引导缓存失败：{e}"))?;
                return Ok(());
            }
            Err(e) => {
                job.cleanup_tmp();
                last_err = format!("下载 {} 失败：{e}", job.file_name);
            }
        }
    }
    Err(last_err)
}

/// 下载整套包到本机缓存，返回主文件的本机绝对路径。
///
/// 整套包内**各文件并行下载**，大文件再按 8 段 Range 并发（2026-12-19 下载提速：
/// 旧实现 3 个文件串行、每文件单连接，1.6 MB 的欧加 8Gen3 包要 ~16 s）；
/// `on_file` 在**每个文件下载完成**时回调 `(已完成序号 0 起, 文件总数, 文件名)`；
/// 已缓存的同名同大小文件直接跳过（不回调）。
///
/// 不带进度回调的简版（进度条走 [`download_package_with_progress`]）。
#[allow(dead_code)]
pub fn download_package(
    base: &str,
    entry: &CloudLoader,
    on_file: impl FnMut(usize, usize, &str),
) -> Result<PathBuf, String> {
    download_package_with_progress(base, entry, on_file, |_| {})
}

/// 与 [`download_package`] 相同，另在下载过程中持续回调 [`DownloadProgress`]：
/// 并行下载线程把字节数写进各自的原子槽位，主线程按 ~120 ms 节拍汇总上报
/// （首次开始、每个文件完成、收尾各报一次），供下拉框进度条显示。
pub fn download_package_with_progress(
    base: &str,
    entry: &CloudLoader,
    mut on_file: impl FnMut(usize, usize, &str),
    mut on_progress: impl FnMut(DownloadProgress),
) -> Result<PathBuf, String> {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::RecvTimeoutError;
    use std::sync::Arc;

    let files = if entry.files.is_empty() {
        vec![CloudFile { name: entry.name.clone(), size: entry.size }]
    } else {
        entry.files.clone()
    };
    let total_files = files.len();
    let bytes_total: u64 = files.iter().map(|f| f.size).sum();

    let mut jobs: Vec<PendingFile> = Vec::new();
    let mut cached_files = 0usize;
    let mut cached_bytes = 0u64;
    for (idx, file) in files.iter().enumerate() {
        let target = local_path_for(&file.name)
            .ok_or_else(|| format!("引导文件名不合法：{}", file.name))?;
        if file.size > 0 {
            if let Ok(meta) = std::fs::metadata(&target) {
                if meta.is_file() && meta.len() == file.size {
                    cached_files += 1;
                    cached_bytes += file.size;
                    continue; // 已有缓存
                }
            }
        }
        let Some(parent) = target.parent() else {
            return Err(format!("引导文件路径异常：{}", file.name));
        };
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建引导缓存目录失败：{e}"))?;
        let file_name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("loader.bin")
            .to_string();
        // 临时名 `.dl`：ChunkedDownloader 内部还会用 `<path>.part` 作再一级临时文件，
        // 两级别名不同，避免 Windows 上 rename 到自己失败。
        let tmp = target.with_file_name(format!("{file_name}.dl"));
        let part_tmp = tmp.with_extension("part");
        jobs.push(PendingFile {
            idx,
            name: file.name.clone(),
            file_name,
            target,
            tmp,
            part_tmp,
            size: file.size,
            static_url: static_url(base, &file.name),
            api_url: api_url(base, &file.name),
        });
    }

    // 每个待下载文件一个「已收到字节数」槽位；主线程汇总所有槽位 + 缓存命中字节。
    let slots: Vec<Arc<AtomicU64>> = jobs
        .iter()
        .map(|_| Arc::new(AtomicU64::new(0)))
        .collect();
    let snapshot = |slots: &[Arc<AtomicU64>], files_done: usize| -> DownloadProgress {
        let partial: u64 = slots.iter().map(|s| s.load(Ordering::Relaxed)).sum();
        let bytes_done = if bytes_total > 0 {
            cached_bytes.saturating_add(partial).min(bytes_total)
        } else {
            0
        };
        DownloadProgress {
            bytes_done,
            bytes_total,
            files_done,
            files_total: total_files,
        }
    };
    on_progress(snapshot(&slots, cached_files));

    let total_done_files;
    if !jobs.is_empty() {
        let abort = AtomicBool::new(false);
        let (tx, rx) = std::sync::mpsc::channel::<(usize, String, Result<(), String>)>();
        let mut completed = 0usize;
        let mut files_done = cached_files;
        let mut first_err: Option<String> = None;
        std::thread::scope(|scope| {
            for (slot_idx, job) in jobs.iter().enumerate() {
                let tx = tx.clone();
                let abort_ref = &abort;
                let slot = Arc::clone(&slots[slot_idx]);
                scope.spawn(move || {
                    let cancel = || abort_ref.load(Ordering::Relaxed);
                    let on_bytes = |done: u64| {
                        slot.store(done, Ordering::Relaxed);
                    };
                    let r = download_one_file(job, &cancel, &on_bytes);
                    if r.is_ok() && job.size > 0 {
                        slot.store(job.size, Ordering::Relaxed);
                    }
                    let _ = tx.send((job.idx, job.name.clone(), r));
                });
            }
            drop(tx);
            loop {
                match rx.recv_timeout(std::time::Duration::from_millis(120)) {
                    Ok((_idx, name, r)) => match r {
                        Ok(()) => {
                            if first_err.is_none() {
                                on_file(completed, total_files, &name);
                                completed += 1;
                                files_done += 1;
                                on_progress(snapshot(&slots, files_done));
                            }
                        }
                        Err(e) => {
                            if first_err.is_none() {
                                first_err = Some(e);
                                abort.store(true, Ordering::Relaxed);
                            }
                        }
                    },
                    Err(RecvTimeoutError::Timeout) => {
                        if first_err.is_none() {
                            on_progress(snapshot(&slots, files_done));
                        }
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        if let Some(err) = first_err {
            return Err(err);
        }
        total_done_files = files_done;
    } else {
        total_done_files = cached_files;
    }
    on_progress(snapshot(&slots, total_done_files));

    let main = entry
        .main_local_path()
        .ok_or_else(|| "引导主文件路径不合法".to_string())?;
    if !main.is_file() {
        return Err(format!(
            "引导主文件未落盘：{}",
            main.file_name().and_then(|n| n.to_str()).unwrap_or(&entry.name)
        ));
    }
    Ok(main)
}

/// 主文件路径是否就是某条云端引导（启动恢复后回显下拉选中项用）。
pub fn match_entry_by_main_path<'a>(entries: &'a [CloudLoader], programmer: &Path) -> Option<&'a CloudLoader> {
    if programmer.as_os_str().is_empty() {
        return None;
    }
    let target = std::fs::canonicalize(programmer).unwrap_or_else(|_| programmer.to_path_buf());
    entries.iter().find(|e| {
        let Some(p) = e.main_local_path() else { return false; };
        let p = std::fs::canonicalize(&p).unwrap_or(p);
        p == target
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_index_and_falls_back_to_single_file() {
        let doc = json!({
            "success": true,
            "data": [
                { "brand": "欧加", "model": "7+Gen2", "name": "欧加/7+Gen2/Firehose.melf", "size": 100,
                  "files": [
                    { "name": "欧加/7+Gen2/Firehose.melf", "size": 100 },
                    { "name": "欧加/7+Gen2/Digest.bin", "size": 20 },
                    { "name": "欧加/7+Gen2/Sign.bin", "size": 4 }
                  ] },
                { "brand": "小米免授权引导", "model": "439", "name": "小米免授权引导/439.elf", "size": 50 },
                { "brand": "坏条目", "model": "..", "name": "../evil.exe", "size": 1 }
            ]
        });
        let list = parse_index(&doc).expect("应解析成功");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].label(), "欧加 · 7+Gen2");
        assert_eq!(list[0].files.len(), 3);
        assert_eq!(list[1].files.len(), 1);
        assert_eq!(list[1].files[0].name, "小米免授权引导/439.elf");
    }

    #[test]
    fn display_model_marks_fused_and_unfused_loaders() {
        let mk = |brand: &str, model: &str| CloudLoader {
            brand: brand.to_string(),
            model: model.to_string(),
            name: format!("{brand}/{model}/Firehose.melf"),
            size: 0,
            files: Vec::new(),
        };
        // 用户 2026-12-20 确认：_NEW = 已熔断，无后缀 = 未熔断
        assert_eq!(mk("欧加", "8Gen3_NEW").display_model(), "8Gen3（已熔断）");
        assert_eq!(mk("欧加", "8Gen3").display_model(), "8Gen3（未熔断）");
        assert_eq!(mk("欧加", "8E_NEW").display_model(), "8E（已熔断）");
        assert_eq!(mk("欧加", "8E").display_model(), "8E（未熔断）");
        assert_eq!(mk("欧加", "8Gen3_NEW").label(), "欧加 · 8Gen3（已熔断）");
        // 其它机型原样
        assert_eq!(mk("欧加", "7+Gen2").display_model(), "7+Gen2");
        assert_eq!(mk("欧加", "8Gen2").display_model(), "8Gen2");
        // 小米免授权引导：不套欧加的熔断后缀（8E 曾被打成「8E（未熔断）」，用户要求删掉）
        assert_eq!(mk("小米免授权引导", "8E").display_model(), "8E");
        assert_eq!(mk("小米免授权引导", "8Gen2").display_model(), "8Gen2");
        // 云端已把小米 8E / 8Gen2 改名成「铠侠禁用」，客户端原样显示
        assert_eq!(mk("小米免授权引导", "8E（铠侠禁用）").display_model(), "8E（铠侠禁用）");
        assert_eq!(
            mk("小米免授权引导", "8Gen2（铠侠禁用）").label(),
            "小米免授权引导 · 8Gen2（铠侠禁用）"
        );
    }

    #[test]
    fn rejects_traversal_in_local_path_for() {
        assert!(local_path_for("../evil.elf").is_none());
        assert!(local_path_for("a/../../b.elf").is_none());
        assert!(local_path_for("/abs/evil.elf").is_none());
        assert!(local_path_for("C:/evil.elf").is_none());
        assert!(local_path_for("").is_none());
        let p = local_path_for("欧加/7+Gen2/Firehose.melf").expect("合法相对路径");
        assert!(p.starts_with(local_root()));
        assert!(p.to_string_lossy().replace('\\', "/").ends_with("firehose/欧加/7+Gen2/Firehose.melf"));
    }

    #[test]
    fn url_encodes_chinese_and_plus() {
        assert_eq!(
            url_encode("欧加/7+Gen2/Firehose.melf"),
            "%E6%AC%A7%E5%8A%A0%2F7%2BGen2%2FFirehose.melf"
        );
        assert_eq!(url_encode("Y700 无极/multi_image.mbn"), "Y700%20%E6%97%A0%E6%9E%81%2Fmulti_image.mbn");
    }

    #[test]
    fn download_urls_encode_path_segments() {
        // 静态直链：保留 `/` 分隔、逐段编码（+ 要编成 %2B），供 Range 分片并发使用
        assert_eq!(
            static_url("https://kunawa.cn/", "欧加/8Gen3/Firehose.melf"),
            "https://kunawa.cn/assets/loaders/firehose/%E6%AC%A7%E5%8A%A0/8Gen3/Firehose.melf"
        );
        assert_eq!(
            static_url("https://kunawa.cn", "欧加/7+Gen2/Firehose.melf"),
            "https://kunawa.cn/assets/loaders/firehose/%E6%AC%A7%E5%8A%A0/7%2BGen2/Firehose.melf"
        );
        // API 兜底直链：整个 name 作为 query 值编码（/ 也编码）
        assert_eq!(
            api_url("https://kunawa.cn/", "欧加/8Gen3/Firehose.melf"),
            "https://kunawa.cn/api/v2/loaders/firehose/file?name=%E6%AC%A7%E5%8A%A0%2F8Gen3%2FFirehose.melf"
        );
    }

    #[test]
    fn error_document_surfaces_message() {
        let doc = json!({ "success": false, "message": "读取云端引导库失败：x" });
        let err = parse_index(&doc).unwrap_err();
        assert!(err.contains("读取云端引导库失败"));
    }

    #[test]
    fn download_progress_fraction_clamps_and_falls_back_to_files() {
        let p = DownloadProgress { bytes_done: 50, bytes_total: 200, files_done: 1, files_total: 4 };
        assert!((p.fraction() - 0.25).abs() < 1e-6);
        // 超出总大小（缓存命中/重复回调）也不会超过 1.0
        let p = DownloadProgress { bytes_done: 999, bytes_total: 200, files_done: 4, files_total: 4 };
        assert_eq!(p.fraction(), 1.0);
        // 索引没给大小 → 按文件数算
        let p = DownloadProgress { bytes_done: 0, bytes_total: 0, files_done: 2, files_total: 8 };
        assert!((p.fraction() - 0.25).abs() < 1e-6);
        assert_eq!(DownloadProgress::default().fraction(), 0.0);
    }

    /// 线上验收（需联网，默认忽略）：
    /// `KUN_LIVE_CLOUD_TEST=1 cargo test -p kun-ui --bin kun-ui live_cloud -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_cloud_index_and_vip_download() {
        if std::env::var("KUN_LIVE_CLOUD_TEST").ok().as_deref() != Some("1") {
            println!("skip: 未设置 KUN_LIVE_CLOUD_TEST=1");
            return;
        }
        assert!(
            std::env::var("KUN_STATE_ROOT").is_ok(),
            "线上验收会清掉本机引导缓存，必须同时设置隔离的 KUN_STATE_ROOT"
        );
        let _ = std::fs::remove_dir_all(local_root());
        let base = "https://kunawa.cn";
        let list = fetch_index(base).expect("云端引导库索引应可拉取");
        println!("live entries: {}", list.len());
        assert!(list.len() >= 100, "条目数量异常：{}", list.len());

        // 1) 欧加 VIP 包：整套下载（Firehose.melf + Digest.bin + Sign.bin）并自动识别三件套
        let oppo = list
            .iter()
            .find(|e| e.name == "欧加/8Gen2/Firehose.melf")
            .expect("索引里应有 欧加/8Gen2");
        let mut done = 0usize;
        let mut progress_reports: Vec<DownloadProgress> = Vec::new();
        let t0 = std::time::Instant::now();
        let main = download_package_with_progress(
            base,
            oppo,
            |_i, _t, _n| done += 1,
            |p| progress_reports.push(p),
        )
        .expect("下载 欧加/8Gen2 应成功");
        println!("downloaded main = {} (files={done}, elapsed={:?})", main.display(), t0.elapsed());
        assert!(main.is_file());
        assert_eq!(done, 3, "欧加/8Gen2 应下载 3 个文件");
        // 进度回调：首报为 0，末报到 100%，字节数单调不减
        assert!(progress_reports.len() >= 2, "应持续上报下载进度：{progress_reports:?}");
        assert_eq!(progress_reports.first().unwrap().bytes_done, 0);
        let last = progress_reports.last().unwrap();
        println!("progress reports = {}, last = {:?}", progress_reports.len(), last);
        assert_eq!(last.bytes_done, last.bytes_total, "末次进度应到总字节数");
        assert_eq!(last.files_done, 3, "末次进度应显示 3/3 文件");
        assert_eq!(last.fraction(), 1.0, "末次进度比例应为 100%");
        for pair in progress_reports.windows(2) {
            assert!(pair[1].bytes_done >= pair[0].bytes_done, "字节进度不应倒退：{pair:?}");
            assert!(pair[1].files_done >= pair[0].files_done, "文件进度不应倒退：{pair:?}");
        }
        let pkg = crate::vip_discover::detect_for_programmer(&main.to_string_lossy())
            .expect("应识别 OPPO VIP 三件套");
        assert!(
            pkg.digest.ends_with("Digest.bin") || pkg.digest.ends_with("Digest.elf"),
            "digest={}", pkg.digest
        );
        assert!(pkg.sign.ends_with("Sign.bin"), "sign={}", pkg.sign);

        // 2) 多镜像清单包（联想 Y700）：主文件是 qsahara_device_programmer.xml，应能加载清单
        let y700 = list
            .iter()
            .find(|e| e.name.ends_with("qsahara_device_programmer.xml"))
            .expect("索引里应有多镜像清单条目");
        let t1 = std::time::Instant::now();
        let main2 = download_package(base, y700, |_i, _t, _n| {}).expect("下载多镜像包应成功");
        println!("downloaded y700 main = {} (elapsed={:?})", main2.display(), t1.elapsed());
        let manifest = kun_app::sahara_programmer::load(&main2).expect("多镜像清单应能加载");
        println!("y700 manifest images = {}", manifest.images.len());
        assert!(manifest.images.len() >= 2);

        // 3) 已缓存文件再次下载不重复回调
        let mut again = 0usize;
        download_package(base, oppo, |_i, _t, _n| again += 1).expect("二次下载应复用缓存");
        assert_eq!(again, 0, "已缓存文件不应重复下载");
    }
}