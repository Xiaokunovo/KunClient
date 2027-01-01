//! 二进制文件下载统一出口（Node sendBinaryFile 的移植）：
//! 原始字节流 + Range + ETag/Last-Modified 条件请求 + 显式缓存头。

use std::path::Path;

use axum::body::Body;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;

/// Content-Disposition 里文件名的百分号编码（encodeURIComponent 近似）
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

pub fn send_binary_file(headers: &HeaderMap, file_path: &Path, download_name: &str) -> Response {
    let Ok(st) = std::fs::metadata(file_path) else {
        return (StatusCode::NOT_FOUND, Json(serde_json::json!({ "success": false, "message": "Not found" }))).into_response();
    };
    let size = st.len() as i64;
    let mtime = st.modified().ok();
    let mtime_ms = mtime
        .as_ref()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let etag = format!("\"{:x}-{:x}\"", size, mtime_ms);
    let last_modified = mtime
        .as_ref()
        .map(|t| {
            chrono::DateTime::<chrono::Utc>::from(*t)
                .to_rfc2822()
                .replace("GMT", "GMT")
        })
        .unwrap_or_else(|| "Thu, 01 Jan 1970 00:00:00 GMT".to_string());

    let mut base = HeaderMap::new();
    base.insert(header::ACCEPT_RANGES, "bytes".parse().unwrap());
    base.insert(header::CACHE_CONTROL, "public, max-age=14400".parse().unwrap());
    base.insert(header::ETAG, etag.parse().unwrap());
    base.insert(header::LAST_MODIFIED, last_modified.parse().unwrap_or_else(|_| "Thu, 01 Jan 1970 00:00:00 GMT".parse().unwrap()));
    base.insert(header::CONTENT_TYPE, "application/octet-stream".parse().unwrap());
    base.insert(
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=\"{}\"", percent_encode(download_name)).parse().unwrap(),
    );

    // 条件请求：命中 ETag / If-Modified-Since → 304
    if let Some(if_none_match) = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()) {
        if if_none_match == etag {
            return (StatusCode::NOT_MODIFIED, base, Body::empty()).into_response();
        }
    }
    if let Some(ims) = headers.get(header::IF_MODIFIED_SINCE).and_then(|v| v.to_str().ok()) {
        if let Ok(parsed) = chrono::DateTime::parse_from_rfc2822(ims) {
            if parsed.timestamp_millis() >= (mtime_ms / 1000) * 1000 {
                return (StatusCode::NOT_MODIFIED, base, Body::empty()).into_response();
            }
        }
    }

    let read_range = |start: i64, end: i64| -> Vec<u8> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = match std::fs::File::open(file_path) {
            Ok(f) => f,
            Err(_) => return Vec::new(),
        };
        if f.seek(SeekFrom::Start(start as u64)).is_err() {
            return Vec::new();
        }
        let mut buf = vec![0u8; (end - start + 1) as usize];
        if f.read_exact(&mut buf).is_err() {
            return Vec::new();
        }
        buf
    };

    let range_header = headers.get(header::RANGE).and_then(|v| v.to_str().ok()).map(str::to_string);
    match range_header {
        None => {
            base.insert(header::CONTENT_LENGTH, size.to_string().parse().unwrap());
            let data = std::fs::read(file_path).unwrap_or_default();
            (StatusCode::OK, base, Body::from(data)).into_response()
        }
        Some(range) => {
            let re = regex::Regex::new(r"^bytes=(\d*)-(\d*)$").unwrap();
            let parsed = re.captures(range.trim()).and_then(|m| {
                let (a, b) = (m.get(1).map(|x| x.as_str()).unwrap_or(""), m.get(2).map(|x| x.as_str()).unwrap_or(""));
                if a.is_empty() && b.is_empty() {
                    return None;
                }
                if a.is_empty() {
                    let suffix: i64 = b.parse().ok()?;
                    Some(((size - suffix).max(0), size - 1))
                } else {
                    let start: i64 = a.parse().ok()?;
                    let end: i64 = if b.is_empty() { size - 1 } else { b.parse::<i64>().ok()?.min(size - 1) };
                    Some((start, end))
                }
            });
            let Some((start, end)) = parsed else {
                return range_not_satisfiable(base, size);
            };
            if start > end || start >= size || start < 0 {
                return range_not_satisfiable(base, size);
            }
            let data = read_range(start, end);
            base.insert(header::CONTENT_RANGE, format!("bytes {}-{}/{}", start, end, size).parse().unwrap());
            base.insert(header::CONTENT_LENGTH, data.len().to_string().parse().unwrap());
            (StatusCode::PARTIAL_CONTENT, base, Body::from(data)).into_response()
        }
    }
}

fn range_not_satisfiable(mut base: HeaderMap, size: i64) -> Response {
    base.insert(header::CONTENT_RANGE, format!("bytes */{}", size).parse().unwrap());
    (StatusCode::RANGE_NOT_SATISFIABLE, base, Body::empty()).into_response()
}
