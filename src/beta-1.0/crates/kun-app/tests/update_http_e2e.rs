//! 云端更新端到端（本地内存 HTTP 服务器）：
//! 签名清单 → HttpUpdateSource → 8 段 Range 下载 → SHA-256 + ECDSA P-256 双层校验。
//! 不连外网、不执行安装脚本。

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;

use kun_app::update::P256Verifier;
use kun_app::update_service::{HttpUpdateSource, UpdateOutcome, UpdateService};

const FILE: &str = "KunClient-test.exe";
const MANIFEST_PATH: &str = "/api/v2/app/update-manifest";

/// 一个只处理 GET 的最小 HTTP/1.1 服务器，支持 bytes=start-end。
fn spawn_server(package: Arc<Vec<u8>>, manifest: Arc<String>) -> (String, std::thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let package = package.clone();
            let manifest = manifest.clone();
            std::thread::spawn(move || serve_one(stream, package, manifest));
        }
    });
    (format!("http://{addr}"), handle)
}

fn serve_one(mut stream: std::net::TcpStream, package: Arc<Vec<u8>>, manifest: Arc<String>) {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10))).ok();
    stream.set_write_timeout(Some(std::time::Duration::from_secs(10))).ok();
    let mut reader = BufReader::new(&stream);
    let mut first = String::new();
    if reader.read_line(&mut first).unwrap_or(0) == 0 {
        return;
    }
    let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
    let mut range = String::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("range:") {
            range = v.trim().to_string();
        }
    }

    let (status, content_range, body) = if path == MANIFEST_PATH {
        ("200 OK", None, manifest.as_bytes().to_vec())
    } else if path.starts_with("/api/v2/app/download/") {
        if let Some(spec) = range.strip_prefix("bytes=") {
            let mut it = spec.splitn(2, '-');
            let start: usize = it.next().and_then(|v| v.parse().ok()).unwrap_or(0);
            let end: usize = it
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| package.len().saturating_sub(1))
                .min(package.len().saturating_sub(1));
            if start <= end && end < package.len() {
                (
                    "206 Partial Content",
                    Some(format!("bytes {}-{}/{}", start, end, package.len())),
                    package[start..=end].to_vec(),
                )
            } else {
                ("416 Range Not Satisfiable", None, Vec::new())
            }
        } else {
            ("200 OK", None, package.as_ref().clone())
        }
    } else {
        ("404 Not Found", None, Vec::new())
    };

    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n",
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

fn fixture() -> (Vec<u8>, String, String) {
    use base64::Engine as _;
    use p256::ecdsa::signature::Signer;
    use p256::ecdsa::{Signature, SigningKey};
    use p256::elliptic_curve::rand_core::OsRng;
    use sha2::{Digest, Sha256};

    // > 1 MiB，触发 8 段并发 Range 下载。
    let package: Vec<u8> = (0..1024 * 1024 + 777).map(|i| (i % 251) as u8).collect();
    let hash = hex::encode(Sha256::digest(&package));
    let key = SigningKey::random(&mut OsRng);
    let public_b64 = base64::engine::general_purpose::STANDARD.encode(
        key.verifying_key().to_encoded_point(false).as_bytes(),
    );
    let payload = format!("1.0.1\n{FILE}\n{hash}");
    let sig: Signature = key.sign(payload.as_bytes());
    let sig_b64 = base64::engine::general_purpose::STANDARD.encode(sig.to_der().as_bytes());
    let manifest = serde_json::json!({
        "success": true,
        "data": { "version": "1.0.1", "file": FILE, "sha256": hash, "sig": sig_b64 }
    })
    .to_string();
    (package, manifest, public_b64)
}

#[test]
fn full_cloud_update_chain() {
    // 包 < 2 MiB，服务端支持 Range；8 段并发后合并，哈希/签名都要通过。
    let (package, manifest, public_b64) = fixture();
    let (base, _server) = spawn_server(Arc::new(package.clone()), Arc::new(manifest));
    let dir = tempfile::tempdir().unwrap();
    let source = HttpUpdateSource::new(base.as_str(), MANIFEST_PATH);
    let service = UpdateService::new(source, P256Verifier::new(&public_b64), dir.path());

    match service.run("1.0.0", Path::new("C:/app/KunClient.exe")) {
        UpdateOutcome::Downloaded { version, path, verify, .. } => {
            assert_eq!(version, "1.0.1");
            assert!(verify.ok && verify.hash_ok && verify.sig_ok, "{verify:?}");
            assert_eq!(std::fs::read(&path).unwrap(), package);
        }
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn tampered_package_is_deleted_and_never_installed() {
    let (package, manifest, public_b64) = fixture();
    let mut tampered = package.clone();
    tampered[0] ^= 0xFF;
    let (base, _server) = spawn_server(Arc::new(tampered), Arc::new(manifest));
    let dir = tempfile::tempdir().unwrap();
    let source = HttpUpdateSource::new(base.as_str(), MANIFEST_PATH);
    let service = UpdateService::new(source, P256Verifier::new(&public_b64), dir.path());

    match service.run("1.0.0", Path::new("C:/app/KunClient.exe")) {
        UpdateOutcome::Failed { reason } => assert!(reason.contains("哈希") || reason.contains("校验"), "{reason}"),
        other => panic!("unexpected: {other:?}"),
    }
    assert!(!dir.path().join(FILE).exists(), "校验失败的包必须删除");
}

#[test]
fn tampered_manifest_signature_blocks_cloud_update() {
    let (package, manifest, public_b64) = fixture();
    let mut doc: serde_json::Value = serde_json::from_str(&manifest).unwrap();
    doc["data"]["sig"] = "AAAA".into();
    let (base, _server) = spawn_server(Arc::new(package), Arc::new(doc.to_string()));
    let dir = tempfile::tempdir().unwrap();
    let source = HttpUpdateSource::new(base.as_str(), MANIFEST_PATH);
    let service = UpdateService::new(source, P256Verifier::new(&public_b64), dir.path());

    match service.run("1.0.0", Path::new("C:/app/KunClient.exe")) {
        UpdateOutcome::Failed { reason } => assert!(reason.contains("清单签名"), "{reason}"),
        other => panic!("unexpected: {other:?}"),
    }
    assert!(!dir.path().join(FILE).exists(), "未通过清单验签的更新不得落盘");
}
