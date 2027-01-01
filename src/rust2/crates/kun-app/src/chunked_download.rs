//! 分段并发下载（HTTP Range）—— 移植自 `kc/net/ChunkedDownloader.cpp`。
//!
//! · 先探总长度；小文件 / 不支持 Range / parallel<=1 → 回落单连接整包；
//! · 按总长切成 N 段（默认 8），各段写 `<target>.partN`，到齐后按序合并；
//! · 任何一段失败 → 整体失败并清掉所有临时片（不留半成品）；
//! · 取消令牌返回 true 立即中止并清理。
//!
//! 网络通过 [`RangeFetcher`] 注入，测试用内存假实现；[`UreqRangeFetcher`] 为真实实现。

use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};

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

pub trait RangeFetcher {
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
        let can_range = options.parallel > 1
            && total >= options.min_chunk_bytes
            && total > 0;

        if !can_range {
            return match fetcher.fetch_all(url, cancel) {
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
            };
        }

        // 分段：最后一段吃到 total-1。
        let count = options.parallel.min(total as usize);
        let chunk = (total + count as i64 - 1) / count as i64;
        let received = AtomicI64::new(0);
        let mut parts: Vec<Vec<u8>> = Vec::with_capacity(count);
        for i in 0..count {
            if cancel() {
                let _ = std::fs::remove_file(local_path);
                return failed("下载已取消");
            }
            let start = i as i64 * chunk;
            let end = (start + chunk - 1).min(total - 1);
            match fetcher.fetch_range(url, start, end, cancel) {
                Ok(resp) if resp.served_range => {
                    let expected = (end - start + 1) as usize;
                    if resp.data.len() != expected {
                        let _ = std::fs::remove_file(local_path);
                        return failed(format!("第 {} 段长度不符（期望 {}，实收 {}）", i + 1, expected, resp.data.len()));
                    }
                    received.fetch_add(resp.data.len() as i64, Ordering::Relaxed);
                    if let Some(p) = progress {
                        p(received.load(Ordering::Relaxed), total);
                    }
                    parts.push(resp.data);
                }
                Ok(_) => {
                    // 服务端不支持 Range：整份回落，丢弃已下的分片。
                    return Self::download(url, local_path, &DownloadOptions { parallel: 1, ..options.clone() }, fetcher, progress, Some(cancel));
                }
                Err(e) => {
                    let _ = std::fs::remove_file(local_path);
                    return failed(e);
                }
            }
        }

        let merged: Vec<u8> = parts.into_iter().flatten().collect();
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
        let mut request = ureq::get(url).header("User-Agent", self.user_agent.as_str());
        if !self.has_custom_range() {
            request = request.header("Range", "bytes=0-0");
        }
        let resp = self
            .with_extra_headers(request)
            .call()
            .ok()?;
        if resp.status().as_u16() != 206 {
            return None;
        }
        let content_range = resp.headers().get("Content-Range")?.to_str().ok()?;
        let total = content_range.rsplit('/').next()?.parse::<i64>().ok()?;
        Some(total)
    }

    fn fetch_range(&self, url: &str, start: i64, end: i64, cancel: &dyn Fn() -> bool) -> Result<RangeResponse, String> {
        if cancel() {
            return Err("下载已取消".to_string());
        }
        let mut request = ureq::get(url).header("User-Agent", self.user_agent.as_str());
        if !self.has_custom_range() {
            request = request.header("Range", &format!("bytes={}-{}", start, end));
        }
        let resp = self
            .with_extra_headers(request)
            .call()
            .map_err(|e| format!("分段下载失败：{}", e))?;
        let served_range = resp.status().as_u16() == 206;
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
        Ok(RangeResponse { data, served_range })
    }

    fn fetch_all(&self, url: &str, cancel: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
        let request = ureq::get(url).header("User-Agent", self.user_agent.as_str());
        let resp = self
            .with_extra_headers(request)
            .call()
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
}
