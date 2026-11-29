//! 云端资源下载端到端：本地 HTTP 服务器下发 meta + zip，
//! 验证握手 → 元数据 → 分段下载 → SHA-256 → 安全解压 → 安装到缓存目录。

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;

use kun_app::resource_download::{download_and_install, status, ResourceKind};

fn make_zip(path: &std::path::Path) -> Vec<u8> {
    let file = std::fs::File::create(path).unwrap();
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("platform-tools/adb.exe", options).unwrap();
    zip.write_all(b"MZ-ADB-FAKE").unwrap();
    zip.start_file("platform-tools/fastboot.exe", options).unwrap();
    zip.write_all(b"MZ-FASTBOOT-FAKE").unwrap();
    let _bytes = zip.finish().unwrap();
    let mut out = Vec::new();
    std::fs::File::open(path).unwrap().read_to_end(&mut out).unwrap();
    out
}

fn serve_one(mut stream: std::net::TcpStream, zip: &[u8], hash: &str, stamp: u128, meta_enabled: bool) {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).ok();
    let mut reader = BufReader::new(&stream);
    let mut first = String::new();
    if reader.read_line(&mut first).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("").to_string();
    let mut range = String::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(v) = lower.strip_prefix("range:") {
            range = v.trim().to_string();
        }
        if let Some(v) = lower.strip_prefix("content-length:") {
            content_length = v.trim().parse().unwrap_or(0);
        }
    }
    if content_length > 0 {
        let mut sink = Vec::new();
        let _ = reader.take(content_length as u64).read_to_end(&mut sink);
    }

    let (status_line, content_range, body) = if path.starts_with("/api/v2/client/handshake") && method == "POST" {
        (
            "200 OK",
            None,
            serde_json::json!({
                "success": true,
                "data": {
                    "sid": "sid-test",
                    "secret": "11".repeat(32),
                    "expiresIn": 3600000,
                    "serverTime": stamp,
                }
            })
            .to_string()
            .into_bytes(),
        )
    } else if path.starts_with("/api/v2/packages/tools/meta") && !meta_enabled {
        ("404 Not Found", None, Vec::new())
    } else if path.starts_with("/api/v2/packages/tools/meta") {
        (
            "200 OK",
            None,
            serde_json::json!({
                "success": true,
                "data": { "schema": 1, "file": "tools-e2e.zip", "size": zip.len(), "sha256": hash }
            })
            .to_string()
            .into_bytes(),
        )
    } else if path.starts_with("/api/v2/packages/tools/file") {
        if let Some(spec) = range.strip_prefix("bytes=") {
            let mut it = spec.splitn(2, '-');
            let start: usize = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            let end: usize = it.next().and_then(|v| v.parse().ok()).unwrap_or_else(|| zip.len() - 1).min(zip.len() - 1);
            if start <= end && end < zip.len() {
                (
                    "206 Partial Content",
                    Some(format!("bytes {start}-{end}/{}", zip.len())),
                    zip[start..=end].to_vec(),
                )
            } else {
                ("416 Range Not Satisfiable", None, Vec::new())
            }
        } else {
            ("200 OK", None, zip.to_vec())
        }
    } else {
        ("404 Not Found", None, Vec::new())
    };

    let mut head = format!(
        "HTTP/1.1 {status_line}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(cr) = content_range {
        head.push_str(&format!("Content-Range: {cr}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn cloud_resource_download_installs_tools() {
    use sha2::{Digest, Sha256};

    let _guard = ENV_LOCK.lock().unwrap();
    let root = tempfile::tempdir().unwrap();
    unsafe { std::env::set_var("KUN_STATE_ROOT", root.path()); }

    let zip_path = root.path().join("tools-source.zip");
    let zip = make_zip(&zip_path);
    let hash = hex::encode(Sha256::digest(&zip));
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let zip = zip.clone();
            let hash = hash.clone();
            std::thread::spawn(move || serve_one(stream, &zip, &hash, stamp, true));
        }
    });

    let result = download_and_install(&base, ResourceKind::PlatformTools, &|_| {});
    assert!(result.is_ok(), "{:?}", result);
    let installed = status(ResourceKind::PlatformTools);
    assert!(installed.installed, "{installed:?}");
    let exe = installed.path.unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), b"MZ-ADB-FAKE");

    unsafe { std::env::remove_var("KUN_STATE_ROOT"); }
    drop(server);
}

/// 线上服务端尚未部署 meta 路由时，应回落到固定文件名直链下载并正常安装。
#[test]
fn cloud_resource_download_falls_back_without_meta() {
    use sha2::{Digest, Sha256};

    let _guard = ENV_LOCK.lock().unwrap();
    let root = tempfile::tempdir().unwrap();
    unsafe { std::env::set_var("KUN_STATE_ROOT", root.path()); }

    let zip_path = root.path().join("tools-source.zip");
    let zip = make_zip(&zip_path);
    let hash = hex::encode(Sha256::digest(&zip));
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let zip = zip.clone();
            let hash = hash.clone();
            std::thread::spawn(move || serve_one(stream, &zip, &hash, stamp, false));
        }
    });

    let result = download_and_install(&base, ResourceKind::PlatformTools, &|_| {});
    assert!(result.is_ok(), "{:?}", result);
    assert!(status(ResourceKind::PlatformTools).installed);

    unsafe { std::env::remove_var("KUN_STATE_ROOT"); }
    drop(server);
}
