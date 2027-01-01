//! 静态文件路由（/、/admin、/console、/assets）。Node 版用 express.static；
//! 此处按相同口径实现：缓存头、内测阶段 403、下载防盗链（download_guard: off/ua/strict）。
//! 目录根 = 二进制同级目录（server_root），与 Node 的 __dirname 对齐。
//! 目录不存在时一律 404（Rust 侧部署形态是「二进制 + assets/website 同级」）。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::Router;
use serde_json::json;

use crate::respond;
use crate::state::AppState;

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/", get(root_index))
        .route("/admin", get(admin_root))
        .route("/admin/", get(admin_root))
        .route("/console", get(|| async { Redirect::permanent("/console/") }))
        .route("/console/", get(console_root))
        .route("/admin/{*path}", get(admin_file))
        .route("/console/{*path}", get(console_file))
        // Next.js 静态站点的资源与页面路由（缺失这些会导致官网无样式、法务页 404）
        .route("/_next/{*path}", get(next_file))
        .route("/terms", get(terms_page))
        .route("/terms/", get(terms_page))
        .route("/privacy", get(privacy_page))
        .route("/privacy/", get(privacy_page))
        .route("/disclaimer", get(disclaimer_page))
        .route("/disclaimer/", get(disclaimer_page))
        .route("/404", get(not_found_page))
        .route("/404/", get(not_found_page))
        .route("/shots/{*path}", get(shots_file))
        .route("/logo.png", get(logo_file))
        .route("/logo-64.png", get(logo_file))
        .route("/assets/logs/{*path}", get(assets_logs_404))
        .route("/assets/{*path}", get(assets_file))
        .route("/favicon.ico", get(favicon))
}

fn root_dir(state: &AppState, which: &str) -> PathBuf {
    state.config.server_root.join(which)
}

fn content_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "webp" => "image/webp",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "mbn" | "bin" | "sig" | "exe" | "7z" | "zip" | "dll" | "apk" => "application/octet-stream",
        "pdf" => "application/pdf",
        "webmanifest" => "application/manifest+json",
        "mp4" => "video/mp4",
        _ => "application/octet-stream",
    }
}

/// 路径穿越防护：解码 + 拒绝 .. / 反斜杠 / 非法字节；返回安全的相对路径
fn sanitize_rel(raw: &str) -> Option<PathBuf> {
    let decoded = percent_decode_bytes(raw.as_bytes());
    let s = String::from_utf8_lossy(&decoded).to_string();
    if s.contains('\\') || s.contains('\0') {
        return None;
    }
    let rel = s.trim_start_matches('/');
    let mut out = PathBuf::new();
    for part in rel.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            p if p.contains("..") => return None,
            // 盘符/ADS（`C:`、`file:...`）与 Windows 会忽略的尾随点/空格绕过一律拒绝。
            p if p.contains(':') => return None,
            p if p.trim_end_matches(['.', ' ']).is_empty() => return None,
            p => out.push(p),
        }
    }
    Some(out)
}

fn percent_decode_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    out
}

fn serve_file(path: &Path, cache_control: &str) -> Response {
    let Ok(data) = std::fs::read(path) else {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    };
    let mut resp = Response::new(Body::from(data));
    let h = resp.headers_mut();
    h.insert(header::CONTENT_TYPE, content_type(path).parse().unwrap());
    h.insert(header::CACHE_CONTROL, cache_control.parse().unwrap());
    if matches!(content_type(path), "text/html; charset=utf-8" | "application/octet-stream") {
        // text/html 保持可读；二进制按下载处理（与 express.static 一致的 Octet-Stream）
    }
    resp
}

fn try_file(dir: &Path, rel: &Path, cache_control: &str) -> Response {
    let not_found = || (StatusCode::NOT_FOUND, "Not found").into_response();
    let mut path = dir.join(rel);
    if path.is_dir() {
        path = path.join("index.html");
    }
    if !path.exists() || !path.is_file() {
        return not_found();
    }
    // 规范化后必须仍在静态根目录内：防符号链接/目录联接与任何路径规范化绕过。
    let Ok(root_canon) = dir.canonicalize() else { return not_found() };
    let Ok(path_canon) = path.canonicalize() else { return not_found() };
    if !path_canon.starts_with(&root_canon) {
        return not_found();
    }
    serve_file(&path_canon, cache_control)
}

async fn root_index(State(state): State<Arc<AppState>>, _req: Request) -> Response {
    try_file(&root_dir(&state, "website"), Path::new("index.html"), "no-cache")
}

async fn admin_root(State(state): State<Arc<AppState>>, _req: Request) -> Response {
    try_file(&root_dir(&state, "admin"), Path::new("index.html"), "no-store, no-cache, must-revalidate")
}

async fn console_root(State(state): State<Arc<AppState>>, _req: Request) -> Response {
    try_file(&root_dir(&state, "console"), Path::new("index.html"), "no-store, no-cache, must-revalidate")
}

async fn admin_file(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let rel = req.uri().path().strip_prefix("/admin/").unwrap_or("");
    match sanitize_rel(rel) {
        Some(rel) => try_file(&root_dir(&state, "admin"), &rel, "no-store, no-cache, must-revalidate"),
        None => (StatusCode::FORBIDDEN, "Forbidden").into_response(),
    }
}

async fn console_file(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let rel = req.uri().path().strip_prefix("/console/").unwrap_or("");
    match sanitize_rel(rel) {
        Some(rel) => try_file(&root_dir(&state, "console"), &rel, "no-store, no-cache, must-revalidate"),
        None => (StatusCode::FORBIDDEN, "Forbidden").into_response(),
    }
}

async fn assets_logs_404(_req: Request) -> Response {
    StatusCode::NOT_FOUND.into_response()
}

async fn favicon(State(state): State<Arc<AppState>>, _req: Request) -> Response {
    let path = root_dir(&state, "website").join("favicon.ico");
    if path.exists() {
        return serve_file(&path, "public, max-age=14400");
    }
    StatusCode::NOT_FOUND.into_response()
}

// ── Next.js 静态站点资源与页面 ─────────────────────────────────────────────

/// `/_next/static/*`：内容带指纹，可长缓存 immutable（与官网构建产物一致）。
async fn next_file(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let rel = req.uri().path().strip_prefix("/_next/").unwrap_or("");
    match sanitize_rel(rel) {
        Some(rel) => try_file(&root_dir(&state, "website").join("_next"), &rel, "public, max-age=31536000, immutable"),
        None => (StatusCode::FORBIDDEN, "Forbidden").into_response(),
    }
}

fn site_page(state: &AppState, dir: &str) -> Response {
    let rel = Path::new(dir).join("index.html");
    try_file(&root_dir(state, "website"), &rel, "no-cache")
}
async fn terms_page(State(state): State<Arc<AppState>>, _req: Request) -> Response { site_page(&state, "terms") }
async fn privacy_page(State(state): State<Arc<AppState>>, _req: Request) -> Response { site_page(&state, "privacy") }
async fn disclaimer_page(State(state): State<Arc<AppState>>, _req: Request) -> Response { site_page(&state, "disclaimer") }
async fn not_found_page(State(state): State<Arc<AppState>>, _req: Request) -> Response { site_page(&state, "404") }

async fn shots_file(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let rel = req.uri().path().strip_prefix("/shots/").unwrap_or("");
    match sanitize_rel(rel) {
        Some(rel) => try_file(&root_dir(&state, "website").join("shots"), &rel, "public, max-age=14400"),
        None => (StatusCode::FORBIDDEN, "Forbidden").into_response(),
    }
}

async fn logo_file(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let name = req.uri().path().trim_start_matches('/');
    try_file(&root_dir(&state, "website"), Path::new(name), "public, max-age=14400")
}

/// /assets：内测阶段客户端包 403 + 防盗链（off/ua/strict）+ 缓存策略
async fn assets_file(State(state): State<Arc<AppState>>, req: Request) -> Response {
    let rel = req.uri().path().strip_prefix("/assets/").unwrap_or("");
    let Some(rel_path) = sanitize_rel(rel) else {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    };
    let cache_control_for = |path: &Path| -> &'static str {
        let p = path.to_string_lossy().to_lowercase();
        if p.ends_with(".exe") || p.ends_with(".7z") || p.ends_with(".zip") || p.ends_with(".sig.json") {
            "no-cache, no-store, must-revalidate"
        } else {
            "public, max-age=14400"
        }
    };

    let rel_str = rel_path.to_string_lossy().replace('\\', "/");
    // 驱动是授权资源，不能从公开静态目录拿走绕过会话校验；下载走客户端的
    // /api/v2/packages/drivers/file/{name}?t=<短效票据>（支持 Range）。
    let is_driver_path = rel_path
        .components()
        .next()
        .is_some_and(|part| part.as_os_str().to_string_lossy().trim_end_matches(['.', ' ']).eq_ignore_ascii_case("drivers"));
    let assets_root = root_dir(&state, "assets");
    let is_driver_alias = match (assets_root.join("drivers").canonicalize(), assets_root.join(&rel_path).canonicalize()) {
        (Ok(dir), Ok(path)) => path.starts_with(dir),
        _ => false,
    };
    if is_driver_path || is_driver_alias {
        let mut resp = respond::json_status(
            StatusCode::FORBIDDEN,
            json!({ "success": false, "code": "DRIVER_AUTH_REQUIRED", "message": "请先登录客户端，再从驱动列表下载。" }),
        );
        resp.headers_mut().insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
        return resp;
    }
    // ① 内测阶段：客户端包一律 403（只挡 KunClient*.exe|.7z）
    let internal = crate::db::get_setting(&state.db, "internal_stage", "0") == "1";
    let is_client_pkg = rel_str
        .rsplit('/')
        .next()
        .map(|name| {
            let re = regex::Regex::new(r"(?i)^KunClient[^/]*\.(exe|7z)$").unwrap();
            re.is_match(name)
        })
        .unwrap_or(false);
    if internal && is_client_pkg {
        let mut resp = respond::json_status(
            StatusCode::FORBIDDEN,
            json!({
                "success": false,
                "code": "INTERNAL_STAGE",
                "message": "内测阶段暂不开放下载。",
            }),
        );
        resp.headers_mut().insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
        return resp;
    }
    // ② 防盗链：只管 exe/7z
    let is_guarded = rel_str.ends_with(".exe") || rel_str.ends_with(".7z");
    if is_guarded {
        let mode = crate::db::get_setting(&state.db, "download_guard", "off").to_lowercase();
        if mode != "off" {
            let allowlist = crate::tickets::download_allowlist(&state);
            let file = rel_str.clone();
            if allowlist.contains(&file) {
                let ticket = req
                    .uri()
                    .query()
                    .and_then(|q| q.split('&').find_map(|kv| {
                        let mut it = kv.splitn(2, '=');
                        (it.next() == Some("t")).then(|| it.next().unwrap_or("").to_string())
                    }))
                    .map(|t| percent_decode_str(&t))
                    .unwrap_or_default();
                let ticket_ok = crate::tickets::verify_download_ticket(&state, &ticket)
                    .map(|(f, _)| f == file)
                    .unwrap_or(false);
                if ticket_ok {
                    let path = root_dir(&state, "assets").join(&rel_path);
                    return try_file(&root_dir(&state, "assets"), &rel_path, cache_control_for(&path));
                }
                let ua = req.headers().get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
                if mode == "ua" && ua.to_lowercase().contains("kunclient/") {
                    let path = root_dir(&state, "assets").join(&rel_path);
                    return try_file(&root_dir(&state, "assets"), &rel_path, cache_control_for(&path));
                }
                return respond::json_status(
                    StatusCode::FORBIDDEN,
                    json!({
                        "success": false,
                        "code": "DL_FORBIDDEN",
                        "message": "请从官网或客户端内下载最新版本。",
                    }),
                );
            }
        }
    }
    let path = root_dir(&state, "assets").join(&rel_path);
    if !path.exists() {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    }
    let cc = cache_control_for(&path);
    try_file(&root_dir(&state, "assets"), &rel_path, cc)
}

fn percent_decode_str(s: &str) -> String {
    String::from_utf8_lossy(&percent_decode_bytes(s.as_bytes())).into_owned()
}
