//! 分段并发下载（HTTP Range）—— 移植自 `kc/net/ChunkedDownloader.cpp`。
//!
//! · 先探总长度；小文件 / 不支持 Range / parallel<=1 → 回落单连接整包；
//! · 按总长均分成 N 段（默认 8），**N 个线程同时**各拉一段，到齐后按序合并；
//! · 任何一段失败 → 置 abort 标志让其余分片尽快退出，清掉半成品返回失败；
//! · 服务端忽略 Range（回 200 而不是 206）→ 丢弃分片，整份回落单连接；
//! · 取消令牌返回 true 立即中止并清理。
//!
//! 2026-12-19 修「更新非常慢」：旧实现虽然把总长切成 8 段，却是在 for 循环里
//! **逐段串行** `fetch_range`，而且每个请求都用一次性 `ureq::get`（每次新 TCP+TLS）。
//! 20 MiB 的更新包 = 8 次排队握手（1.5–4 s/次）+ 8 段依次传输（~200 KB/s → 13 s/段）
//! ≈ 两分钟起步。现在分片真正并发 + 共享带连接池的全局 Agent。
//!
//! 网络通过 [`RangeFetcher`] 注入，测试用内存假实现；[`UreqRangeFetcher`] 为真实实现。

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct DownloadOptions {
    pub parallel: usize,
    pub min_chunk_bytes: i64,
    pub user_agent: String,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self { parallel: 8, min_chunk_bytes: 1024 * 1024, user_agent: String::new() }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DownloadResult {
    pub ok: bool,
    pub bytes: i64,
    pub segments: usize,
    pub used_range: bool,
    pub error: String,
}

#[derive(Debug, Clone)]
pub struct RangeResponse {
    pub data: Vec<u8>,
    /// 服务端真的按 206 返回了指定区间；false = 忽略了 Range（回落整包）。
    pub served_range: bool,
}

/// 分片抓取器。要求 `Sync`：各分片线程会同时通过 `&dyn RangeFetcher` 调 `fetch_range`。
pub trait RangeFetcher: Sync {
    /// 返回总字节数；未知返回 None。
    fn probe(&self, url: &str) -> Option<i64>;
    fn fetch_range(&self, url: &str, start: i64, end: i64, cancel: &dyn Fn() -> bool) -> Result<RangeResponse, String>;
    fn fetch_all(&self, url: &str, cancel: &dyn Fn() -> bool) -> Result<Vec<u8>, String>;
}

pub struct ChunkedDownloader;

impl ChunkedDownloader {
    pub fn download(
        url: &str,
        local_path: &Path,
        options: &DownloadOptions,
        fetcher: &dyn RangeFetcher,
        progress: Option<&dyn Fn(i64, i64)>,
        cancel: Option<&dyn Fn() -> bool>,
    ) -> DownloadResult {
        let no_cancel: &dyn Fn() -> bool = &|| false;
        let cancel = cancel.unwrap_or(no_cancel);
        if cancel() {
            return failed("下载已取消");
        }
        let total = fetcher.probe(url).unwrap_or(0);
        Self::download_with_total(url, local_path, options, fetcher, total, progress, Some(cancel))
    }

    /// 与 [`download`](Self::download) 相同，但总字节数由调用方给定（如云端引导索引里的
    /// `size`）→ 跳过 `Range: bytes=0-0` 探测请求，省一个 RTT（海外 + CDN 链路上 TTFB
    /// 实测 1–2.5 s）。`total <= 0`（大小未知）时按原语义回落单连接整包。
    pub fn download_with_total(
        url: &str,
        local_path: &Path,
        options: &DownloadOptions,
        fetcher: &dyn RangeFetcher,
        total: i64,
        progress: Option<&dyn Fn(i64, i64)>,
        cancel: Option<&dyn Fn() -> bool>,
    ) -> DownloadResult {
        let no_cancel: &dyn Fn() -> bool = &|| false;
        let cancel = cancel.unwrap_or(no_cancel);
        if cancel() {
            return failed("下载已取消");
        }
        let can_range = options.parallel > 1
            && total >= options.min_chunk_bytes
            && total > 0;

        if !can_range {
            return download_single(url, local_path, fetcher, progress, cancel, total);
        }

        // 分段：均分 total，最后一段吃到 total-1。
        let count = options.parallel.min(total as usize).max(1);
        let chunk = (total + count as i64 - 1) / count as i64;
        // 中止标志：取消 / 某段失败 / 服务端不支持 Range 时置位，各分片读循环尽快退出。
        let abort = AtomicBool::new(false);
        let (tx, rx) = mpsc::channel::<(usize, Result<RangeResponse, String>)>();
        let mut parts: Vec<Option<Vec<u8>>> = (0..count).map(|_| None).collect();
        let mut received: i64 = 0;
        let mut first_error: Option<String> = None;
        let mut saw_full_body = false;
        let mut cancelled = false;

        // `scope` 在闭包返回前 join 全部工作线程（abort 已置位时它们会很快退出）。
        // 进度 / 取消回调只在调用方线程里调，不要求它们是 Sync。
        std::thread::scope(|scope| {
            for i in 0..count {
                let tx_i = tx.clone();
                let abort_ref = &abort;
                scope.spawn(move || {
                    if abort_ref.load(Ordering::Relaxed) {
                        return;
                    }
                    let start = i as i64 * chunk;
                    let end = (start + chunk - 1).min(total - 1);
                    let stop = || abort_ref.load(Ordering::Relaxed);
                    let r = fetcher.fetch_range(url, start, end, &stop);
                    let _ = tx_i.send((i, r));
                });
            }
            drop(tx);
            let mut finished = 0usize;
            while finished < count {
                match rx.recv_timeout(Duration::from_millis(80)) {
                    Ok((i, r)) => {
                        finished += 1;
                        match r {
                            Ok(resp) if resp.served_range => {
                                if first_error.is_some() || cancelled || saw_full_body {
                                    continue;
                                }
                                let start = i as i64 * chunk;
                                let end = (start + chunk - 1).min(total - 1);
                                let expected = (end - start + 1) as usize;
                                if resp.data.len() != expected {
                                    first_error = Some(format!(
                                        "第 {} 段长度不符（期望 {}，实收 {}）",
                                        i + 1,
                                        expected,
                                        resp.data.len()
                                    ));
                                    abort.store(true, Ordering::Relaxed);
                                    continue;
                                }
                                received += resp.data.len() as i64;
                                parts[i] = Some(resp.data);
                                if let Some(p) = progress {
                                    p(received, total);
                                }
                            }
                            Ok(_) => {
                                // 服务端不支持 Range：不再拉其它分片，收尾后整份回落单连接。
                                saw_full_body = true;
                                abort.store(true, Ordering::Relaxed);
                            }
                            Err(e) => {
                                if first_error.is_none() && !cancelled && !saw_full_body {
                                    first_error = Some(e);
                                }
                                abort.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if !cancelled && !abort.load(Ordering::Relaxed) && cancel() {
                            cancelled = true;
                            abort.store(true, Ordering::Relaxed);
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });

        if cancelled {
            return failed("下载已取消");
        }
        if saw_full_body {
            // 服务端忽略 Range：丢弃已下的分片，退回单连接整包（与旧行为一致）。
            return download_single(url, local_path, fetcher, progress, cancel, 0);
        }
        if let Some(err) = first_error {
            let _ = std::fs::remove_file(local_path);
            return failed(err);
        }
        let missing = parts.iter().filter(|p| p.is_none()).count();
        if missing > 0 {
            return failed(format!("下载未完成（缺少 {} 段）", missing));
        }
        let merged: Vec<u8> = parts.into_iter().flatten().flatten().collect();
        if merged.len() as i64 != total {
            let _ = std::fs::remove_file(local_path);
            return failed(format!("合并后长度不符（期望 {}，实收 {}）", total, merged.len()));
        }
        if let Err(e) = write_file(local_path, &merged) {
            return failed(e);
        }
        DownloadResult { ok: true, bytes: merged.len() as i64, segments: count, used_range: true, error: String::new() }
    }
}

/// 单连接整包下载（小文件 / 服务端不支持 Range / 回落）。
fn download_single(
    url: &str,
    local_path: &Path,
    fetcher: &dyn RangeFetcher,
    progress: Option<&dyn Fn(i64, i64)>,
    cancel: &dyn Fn() -> bool,
    total: i64,
) -> DownloadResult {
    match fetcher.fetch_all(url, cancel) {
        Ok(data) => {
            if cancel() {
                return failed("下载已取消");
            }
            if let Err(e) = write_file(local_path, &data) {
                return failed(e);
            }
            if let Some(p) = progress {
                p(data.len() as i64, if total > 0 { total } else { -1 });
            }
            DownloadResult { ok: true, bytes: data.len() as i64, segments: 1, used_range: false, error: String::new() }
        }
        Err(e) => failed(e),
    }
}

fn failed(error: impl Into<String>) -> DownloadResult {
    DownloadResult { error: error.into(), ..Default::default() }
}

fn write_file(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建下载目录失败：{}", e))?;
    }
    let tmp = path.with_extension("part");
    std::fs::write(&tmp, data).map_err(|e| format!("写入下载文件失败：{}", e))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("重命名下载文件失败：{}", e))
}

// ───────────────────── ureq 真实实现 ─────────────────────

pub struct UreqRangeFetcher {
    pub user_agent: String,
    pub timeout_secs: u64,
    /// 附加到每个请求的头（Authorization / 下载票据等）。若其中自带 Range，
    /// 则不再添加内置 Range，避免同名字段冲突。
    pub headers: Vec<(String, String)>,
}

impl Default for UreqRangeFetcher {
    fn default() -> Self {
        Self { user_agent: concat!("KunClient/", env!("CARGO_PKG_VERSION")).to_string(), timeout_secs: 30, headers: Vec::new() }
    }
}

impl UreqRangeFetcher {
    fn has_custom_range(&self) -> bool {
        self.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("range"))
    }

    fn with_extra_headers<B>(&self, request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        let mut request = request;
        for (name, value) in &self.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        request
    }
}

impl RangeFetcher for UreqRangeFetcher {
    fn probe(&self, url: &str) -> Option<i64> {
        let resp = crate::route::with_agent(crate::route::AgentKind::Download, |agent| {
            let mut request = agent.get(url).header("User-Agent", self.user_agent.as_str());
            if !self.has_custom_range() {
                request = request.header("Range", "bytes=0-0");
            }
            self.with_extra_headers(request).call()
        })
        .ok()?;
        if resp.status().as_u16() != 206 {
            // 服务端忽略了 Range（返回 200 整包）：直接丢掉响应（连接随之关闭），
            // 不能读 body —— 那是整个 20 MiB 安装包。
            return None;
        }
        let content_range = resp.headers().get("Content-Range")?.to_str().ok()?.to_string();
        // 206 的 body 只有 1 字节：读掉它，连接才会归还连接池给后面的分片复用。
        let reader = resp.into_body().into_reader();
        use std::io::Read as _;
        let _ = std::io::copy(&mut reader.take(1024), &mut std::io::sink());
        let total = content_range.rsplit('/').next()?.trim().parse::<i64>().ok()?;
        Some(total)
    }

    fn fetch_range(&self, url: &str, start: i64, end: i64, cancel: &dyn Fn() -> bool) -> Result<RangeResponse, String> {
        if cancel() {
            return Err("下载已取消".to_string());
        }
        let resp = crate::route::with_agent(crate::route::AgentKind::Download, |agent| {
            let mut request = agent.get(url).header("User-Agent", self.user_agent.as_str());
            if !self.has_custom_range() {
                request = request.header("Range", &format!("bytes={}-{}", start, end));
            }
            self.with_extra_headers(request).call()
        })
        .map_err(|e| format!("分段下载失败：{}", e))?;
        let status = resp.status().as_u16();
        if status != 206 {
            // 不是 206（200 忽略 Range / 403 / 404 …）：不读 body，交上层回落或报错。
            return Ok(RangeResponse { data: Vec::new(), served_range: false });
        }
        let mut reader = resp.into_body().into_reader();
        let mut data = Vec::new();
        let mut buf = [0u8; 128 * 1024];
        loop {
            if cancel() {
                return Err("下载已取消".to_string());
            }
            let n = std::io::Read::read(&mut reader, &mut buf).map_err(|e| format!("下载中断：{}", e))?;
            if n == 0 {
                break;
            }
            data.extend_from_slice(&buf[..n]);
        }
        Ok(RangeResponse { data, served_range: true })
    }

    fn fetch_all(&self, url: &str, cancel: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
        let resp = crate::route::with_agent(crate::route::AgentKind::Download, |agent| {
            let request = agent.get(url).header("User-Agent", self.user_agent.as_str());
            self.with_extra_headers(request).call()
        })
        .map_err(|e| format!("下载失败：{}", e))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(format!("下载失败（HTTP {}）", status));
        }
        let mut reader = resp.into_body().into_reader();
        let mut data = Vec::new();
        let mut buf = [0u8; 128 * 1024];
        loop {
            if cancel() {
                return Err("下载已取消".to_string());
            }
            let n = std::io::Read::read(&mut reader, &mut buf).map_err(|e| format!("下载中断：{}", e))?;
            if n == 0 {
                break;
            }
            data.extend_from_slice(&buf[..n]);
        }
        Ok(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        data: Vec<u8>,
        support_range: bool,
        fail_second: bool,
        calls: std::sync::Mutex<usize>,
    }

    impl RangeFetcher for Fake {
        fn probe(&self, _url: &str) -> Option<i64> {
            Some(self.data.len() as i64)
        }
        fn fetch_range(&self, _url: &str, start: i64, end: i64, cancel: &dyn Fn() -> bool) -> Result<RangeResponse, String> {
            if cancel() {
                return Err("cancelled".to_string());
            }
            let n = self.calls.lock().unwrap();
            let failed = *n == 1 && self.fail_second;
            drop(n);
            *self.calls.lock().unwrap() += 1;
            if failed {
                return Err("segment failed".to_string());
            }
            Ok(RangeResponse {
                data: self.data[start as usize..=end as usize].to_vec(),
                served_range: self.support_range,
            })
        }
        fn fetch_all(&self, _url: &str, _cancel: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
            Ok(self.data.clone())
        }
    }

    #[test]
    fn small_file_uses_single_connection() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("small.bin");
        let fetcher = Fake { data: vec![1, 2, 3], support_range: true, fail_second: false, calls: Default::default() };
        let r = ChunkedDownloader::download("http://x", &path, &DownloadOptions::default(), &fetcher, None, None);
        assert!(r.ok, "{:?}", r);
        assert_eq!(r.segments, 1);
        assert!(!r.used_range);
        assert_eq!(std::fs::read(&path).unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn large_file_is_segmented_and_merged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large.bin");
        let data: Vec<u8> = (0..1024 * 1024 + 17).map(|i| (i % 251) as u8).collect();
        let fetcher = Fake { data: data.clone(), support_range: true, fail_second: false, calls: Default::default() };
        let opts = DownloadOptions { parallel: 4, min_chunk_bytes: 1024, ..Default::default() };
        let r = ChunkedDownloader::download("http://x", &path, &opts, &fetcher, None, None);
        assert!(r.ok, "{:?}", r);
        assert_eq!(r.segments, 4);
        assert!(r.used_range);
        assert_eq!(std::fs::read(&path).unwrap(), data);
    }

    #[test]
    fn segment_failure_removes_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.bin");
        let data = vec![7u8; 2048];
        let fetcher = Fake { data, support_range: true, fail_second: true, calls: Default::default() };
        let opts = DownloadOptions { parallel: 2, min_chunk_bytes: 128, ..Default::default() };
        let r = ChunkedDownloader::download("http://x", &path, &opts, &fetcher, None, None);
        assert!(!r.ok);
        assert!(!path.exists());
    }

    #[test]
    fn unsupported_range_falls_back_to_full() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fallback.bin");
        let data = vec![9u8; 4096];
        let fetcher = Fake { data: data.clone(), support_range: false, fail_second: false, calls: Default::default() };
        let opts = DownloadOptions { parallel: 4, min_chunk_bytes: 128, ..Default::default() };
        let r = ChunkedDownloader::download("http://x", &path, &opts, &fetcher, None, None);
        assert!(r.ok, "{:?}", r);
        assert!(!r.used_range);
        assert_eq!(std::fs::read(&path).unwrap(), data);
    }

    #[test]
    fn ureq_fetcher_extra_headers_are_configurable() {
        let fetcher = UreqRangeFetcher::default();
        assert!(fetcher.headers.is_empty());
        assert!(!fetcher.has_custom_range());
        let with_auth = UreqRangeFetcher {
            headers: vec![("Authorization".into(), "Bearer ticket".into())],
            ..Default::default()
        };
        assert!(!with_auth.has_custom_range());
        let with_range = UreqRangeFetcher {
            headers: vec![("rAnGe".into(), "bytes=0-9".into())],
            ..Default::default()
        };
        assert!(with_range.has_custom_range());
    }

    /// 2026-12-19：分片必须**同时**在飞，而不是 for 循环里逐段串行。
    /// 8 段 × 每段 120 ms：并发时总耗时应 ≈ 1 个 120 ms 量级，串行要 ≥ 960 ms。
    #[test]
    fn segments_download_concurrently_not_serially() {
        use std::sync::atomic::AtomicUsize;

        struct SlowFetcher {
            data: Vec<u8>,
            active: AtomicUsize,
            peak: AtomicUsize,
        }
        impl RangeFetcher for SlowFetcher {
            fn probe(&self, _url: &str) -> Option<i64> {
                Some(self.data.len() as i64)
            }
            fn fetch_range(&self, _url: &str, start: i64, end: i64, _cancel: &dyn Fn() -> bool) -> Result<RangeResponse, String> {
                let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.peak.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(120));
                self.active.fetch_sub(1, Ordering::SeqCst);
                Ok(RangeResponse { data: self.data[start as usize..=end as usize].to_vec(), served_range: true })
            }
            fn fetch_all(&self, _url: &str, _cancel: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
                unreachable!("支持 Range 时不应走整包回落")
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parallel.bin");
        let data: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
        let fetcher = SlowFetcher { data: data.clone(), active: AtomicUsize::new(0), peak: AtomicUsize::new(0) };
        let opts = DownloadOptions { parallel: 8, min_chunk_bytes: 512, ..Default::default() };
        let started = std::time::Instant::now();
        let r = ChunkedDownloader::download("http://x", &path, &opts, &fetcher, None, None);
        let elapsed = started.elapsed();
        assert!(r.ok, "{:?}", r);
        assert_eq!(r.segments, 8);
        assert!(r.used_range);
        assert_eq!(std::fs::read(&path).unwrap(), data);
        let peak = fetcher.peak.load(Ordering::SeqCst);
        assert!(peak >= 2, "分片应并发下载，实际峰值并发 {}", peak);
        assert!(elapsed < Duration::from_millis(8 * 120), "并发耗时应明显短于逐段串行（实际 {:?}）", elapsed);
    }

    /// 取消令牌在下载中途返回 true → 中止并返回「下载已取消」，不写半成品。
    #[test]
    fn cancel_mid_download_aborts_without_writing_file() {
        use std::sync::atomic::AtomicUsize;

        struct SlowFetcher {
            data: Vec<u8>,
            active: AtomicUsize,
        }
        impl RangeFetcher for SlowFetcher {
            fn probe(&self, _url: &str) -> Option<i64> {
                Some(self.data.len() as i64)
            }
            fn fetch_range(&self, _url: &str, start: i64, end: i64, cancel: &dyn Fn() -> bool) -> Result<RangeResponse, String> {
                self.active.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(300));
                if cancel() {
                    return Err("下载已取消".to_string());
                }
                Ok(RangeResponse { data: self.data[start as usize..=end as usize].to_vec(), served_range: true })
            }
            fn fetch_all(&self, _url: &str, _cancel: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
                unreachable!()
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cancel.bin");
        let data = vec![3u8; 4096];
        let fetcher = SlowFetcher { data, active: AtomicUsize::new(0) };
        let opts = DownloadOptions { parallel: 4, min_chunk_bytes: 512, ..Default::default() };
        let flag = std::sync::atomic::AtomicBool::new(false);
        let cancel = || flag.load(Ordering::SeqCst);
        // 150 ms 后取消：此时分片线程还在 sleep(300 ms) 里。
        let setter = &flag;
        let canceller = move || {
            std::thread::sleep(Duration::from_millis(150));
            setter.store(true, Ordering::SeqCst);
        };
        let _ = std::thread::scope(|scope| {
            scope.spawn(canceller);
            let r = ChunkedDownloader::download("http://x", &path, &opts, &fetcher, None, Some(&cancel));
            assert!(!r.ok);
            assert_eq!(r.error, "下载已取消");
        });
        assert!(!path.exists(), "取消后不应留下半成品");
    }

    /// 已知总长（如云端引导索引里的 `size`）→ 直接分段并发，不再发 `Range: bytes=0-0` 探测请求。
    #[test]
    fn download_with_total_skips_probe_request() {
        use std::sync::atomic::AtomicUsize;

        struct CountingFetcher {
            data: Vec<u8>,
            probes: AtomicUsize,
        }
        impl RangeFetcher for CountingFetcher {
            fn probe(&self, _url: &str) -> Option<i64> {
                self.probes.fetch_add(1, Ordering::SeqCst);
                Some(self.data.len() as i64)
            }
            fn fetch_range(&self, _url: &str, start: i64, end: i64, _cancel: &dyn Fn() -> bool) -> Result<RangeResponse, String> {
                Ok(RangeResponse { data: self.data[start as usize..=end as usize].to_vec(), served_range: true })
            }
            fn fetch_all(&self, _url: &str, _cancel: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
                Ok(self.data.clone())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known.bin");
        let data: Vec<u8> = (0..4096 + 9).map(|i| (i % 251) as u8).collect();
        let fetcher = CountingFetcher { data: data.clone(), probes: AtomicUsize::new(0) };
        let opts = DownloadOptions { parallel: 4, min_chunk_bytes: 1024, ..Default::default() };
        let known = data.len() as i64;
        let r = ChunkedDownloader::download_with_total("http://x", &path, &opts, &fetcher, known, None, None);
        assert!(r.ok, "{:?}", r);
        assert!(r.used_range);
        assert_eq!(r.segments, 4);
        assert_eq!(fetcher.probes.load(Ordering::SeqCst), 0, "已知总长不应再发 probe 探测");
        assert_eq!(std::fs::read(&path).unwrap(), data);
    }
}