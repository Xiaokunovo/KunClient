//! 集成测试：内联请求（tower::ServiceExt::oneshot）验证全部路由。

use std::collections::HashMap;

use axum::body::{to_bytes, Body};
use axum::http::{Request, StatusCode};
use tower::ServiceExt;

use kun_website::app;

/// GET 一个路径，返回 (status, content-type, cache-control, body 字节)
async fn get(path: &str) -> (StatusCode, String, String, Vec<u8>) {
    let req = Request::builder()
        .method("GET")
        .uri(path)
        .body(Body::empty())
        .expect("构造请求失败");
    let resp = app().oneshot(req).await.expect("路由处理失败");
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = to_bytes(resp.into_body(), 16 * 1024 * 1024)
        .await
        .expect("读取响应体失败")
        .to_vec();
    let ct = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let cc = headers
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    (status, ct, cc, bytes)
}

fn body_string(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).expect("响应体应为合法 UTF-8")
}

fn assert_html_ok(status: StatusCode, ct: &str, body: &str, must_contain: &[&str]) {
    assert_eq!(status, StatusCode::OK, "状态码应为 200");
    assert!(ct.starts_with("text/html"), "Content-Type 应为 text/html，实际：{ct}");
    assert!(ct.contains("charset=utf-8"), "HTML 必须带 charset=utf-8，实际：{ct}");
    for needle in must_contain {
        assert!(body.contains(needle), "页面缺少关键内容：{needle}");
    }
}

#[tokio::test]
async fn home_ok() {
    let (status, ct, body) = {
        let (s, c, _cc, b) = get("/").await;
        (s, c, body_string(&b))
    };
    assert_html_ok(status, &ct, &body, &[
        "<title>KunClient - 高通 / 联发科刷机工具</title>",
        "把设备",
        "EDL",
        "FASTBOOT",
        "MTK BROM",
        "https://kunawa.cn",
        "Gitee",
        "GitHub",
        "MIT",
        "免责声明",
        "仅限对本人合法拥有",
        "v3.1.7",
    ]);
}

#[tokio::test]
async fn download_ok() {
    let (status, ct, cc, b) = get("/download").await;
    let body = body_string(&b);
    assert_html_ok(status, &ct, &body, &[
        "<title>下载 - KunClient</title>",
        "下载 KunClient",
        "kunawa.cn",
        "gitee.com/Xiaokunovoawa/kun-client",
        "github.com/Xiaokunovo/KunClientV1.0.0",
        "KunClient-Setup-",
        "MIT",
    ]);
    assert_eq!(cc, "no-cache");
}

#[tokio::test]
async fn download_mentions_recent_versions_and_count() {
    let (_s, _ct, _cc, b) = get("/download").await;
    let body = body_string(&b);
    assert!(body.contains("最近发布的版本"));
    assert!(body.contains("个版本"));
    assert!(body.contains("v3.1.7"));
}

#[tokio::test]
async fn changelog_ok() {
    let (status, ct, body) = {
        let (s, c, _cc, b) = get("/changelog").await;
        (s, c, body_string(&b))
    };
    assert_html_ok(status, &ct, &body, &[
        "<title>更新日志 - KunClient</title>",
        "更新日志",
        "docs/releases/",
        "v3.1.7",
        "2.0.3", // 最老的版本也在列表里
        "id=\"v3.1.7\"",
    ]);
}

/// 从 docs/releases 目录实算唯一版本数（与 build.rs 的口径一致）
fn releases_dir_unique_versions() -> usize {    use std::path::Path;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../docs/releases");
    let rd = std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("读取 {} 失败: {e}", dir.display()));
    let mut versions = std::collections::HashSet::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        let ver = name
            .strip_suffix(".update.txt")
            .or_else(|| name.strip_suffix(".md"));
        if let Some(v) = ver {
            if v != "README" && v.split('.').all(|p| p.bytes().all(|b| b.is_ascii_digit())) {
                versions.insert(v.to_string());
            }
        }
    }
    versions.len()
}

#[tokio::test]
async fn changelog_matches_releases_dir() {
    let expected = releases_dir_unique_versions();
    assert!(expected > 0, "docs/releases 里应能数出版本");
    let (_s, _ct, _cc, b) = get("/changelog").await;
    let body = body_string(&b);
    assert!(
        body.contains(&format!("共 {expected} 个版本")),
        "changelog 未渲染目录实算出的版本数 {expected}"
    );
}

#[tokio::test]
async fn changelog_contains_every_release() {
    let (_s, _ct, _cc, b) = get("/changelog").await;
    let body = body_string(&b);
    for v in ["2.0.3", "2.1.4", "2.2.0", "2.3.5", "2.4.0", "3.0.0", "3.1.0", "3.1.7"] {
        assert!(body.contains(&format!("id=\"v{v}\"")), "缺少版本条目 v{v}");
    }
}

#[tokio::test]
async fn legal_terms_ok() {
    let (status, ct, body) = {
        let (s, c, _cc, b) = get("/legal/terms").await;
        (s, c, body_string(&b))
    };
    assert_html_ok(status, &ct, &body, &[
        "<title>用户协议 - KunClient</title>",
        "用户协议",
        "第二百八十五条",
        "订阅制",
        "/legal/privacy",
        "/legal/disclaimer",
        // 自助注销只在官网控制台提供，客户端不加入口
        "注销账号",
        "客户端不提供注销入口",
    ]);
}

#[tokio::test]
async fn legal_privacy_ok() {
    let (status, ct, body) = {
        let (s, c, _cc, b) = get("/legal/privacy").await;
        (s, c, body_string(&b))
    };
    assert_html_ok(status, &ct, &body, &[
        "<title>隐私政策 - KunClient</title>",
        "隐私政策",
        "个人信息",
        "2089449185@qq.com",
        // 注销方式与「真删」口径（与 /api/v2/user/account/delete 的实现在语义上对齐）
        "注销账号",
        "客户端不提供注销入口",
        "从数据库中删除",
    ]);
}

#[tokio::test]
async fn legal_disclaimer_ok() {
    let (status, ct, body) = {
        let (s, c, _cc, b) = get("/legal/disclaimer").await;
        (s, c, body_string(&b))
    };
    assert_html_ok(status, &ct, &body, &[
        "<title>免责声明 - KunClient</title>",
        "免责声明",
        "本人合法所有",
        "FRP",
        "/legal/terms",
    ]);
}

#[tokio::test]
async fn legacy_legal_paths_redirect() {
    for (from, to) in [("/terms", "/legal/terms"), ("/privacy", "/legal/privacy"), ("/disclaimer", "/legal/disclaimer")] {
        let req = Request::builder().method("GET").uri(from).body(Body::empty()).unwrap();
        let resp = app().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::PERMANENT_REDIRECT, "{from} 应 308");
        assert_eq!(resp.headers().get("location").and_then(|v| v.to_str().ok()), Some(to));
    }
}

#[tokio::test]
async fn not_found_404() {
    let (status, ct, body) = {
        let (s, c, _cc, b) = get("/nonexistent").await;
        (s, c, body_string(&b))
    };
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(ct.starts_with("text/html"));
    assert!(body.contains("404"));
    assert!(body.contains("页面不存在"));
}

#[tokio::test]
async fn health_returns_json_ok() {
    let (status, ct, cc, b) = get("/health").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ct, "application/json");
    assert_eq!(cc, "no-cache");
    let body: HashMap<String, String> = serde_json_lite_parse(&b);
    assert_eq!(body.get("ok").map(String::as_str), Some("true"));
}

/// 极简 JSON 解析（仅用于 {"ok":true,...} 这种扁平字符串/布尔对象），避免 dev-dependency
fn serde_json_lite_parse(bytes: &[u8]) -> HashMap<String, String> {
    let s = String::from_utf8(bytes.to_vec()).unwrap();
    let mut map = HashMap::new();
    let inner = s.trim().trim_start_matches('{').trim_end_matches('}');
    for part in inner.split(',') {
        let mut kv = part.splitn(2, ':');
        let key = kv.next().unwrap_or("").trim().trim_matches('"').to_string();
        let value = kv.next().unwrap_or("").trim().trim_matches('"').to_string();
        if !key.is_empty() {
            map.insert(key, value);
        }
    }
    map
}

#[tokio::test]
async fn css_asset_served_with_length_and_cache() {
    // 先从首页拿到指纹 CSS URL
    let (_s, _ct, _cc, b) = get("/").await;
    let html = body_string(&b);
    let marker = "/assets/site.";
    let start = html.find(marker).expect("首页应引用 /assets/site.<hash>.css");
    let end = html[start..].find(".css").map(|i| start + i + 4).expect("CSS URL 应以 .css 结尾");
    let css_url = &html[start..end];

    let (status, ct, cc, bytes) = get(css_url).await;
    assert_eq!(status, StatusCode::OK);
    assert!(ct.starts_with("text/css"));
    assert_eq!(cc, "public, max-age=31536000, immutable", "指纹 CSS 应 immutable");
    assert!(!bytes.is_empty());
    // Content-Length 由资产处理器显式设置，应等于实际字节数
    let req = Request::builder().method("GET").uri(css_url).body(Body::empty()).unwrap();
    let resp = app().oneshot(req).await.unwrap();
    let len = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).unwrap_or("").parse::<usize>().unwrap();
    assert_eq!(len, bytes.len(), "Content-Length 与响应体字节数不一致");
}

#[tokio::test]
async fn png_asset_served_with_length() {
    let (status, ct, cc, bytes) = get("/assets/shots/edl.png").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ct, "image/png");
    assert!(cc.starts_with("public, max-age="));
    assert_eq!(bytes.len(), 163_397, "edl.png 字节数应与源文件一致");

    let req = Request::builder().method("GET").uri("/assets/shots/edl.png").body(Body::empty()).unwrap();
    let resp = app().oneshot(req).await.unwrap();
    let len = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).unwrap_or("").parse::<usize>().unwrap();
    assert_eq!(len, bytes.len());
}

#[tokio::test]
async fn favicon_served() {
    let (status, ct, _cc, bytes) = get("/favicon.ico").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ct, "image/x-icon");
    assert!(!bytes.is_empty());
}

#[tokio::test]
async fn unknown_asset_is_404() {
    let (status, _ct, _cc, _b) = get("/assets/../Cargo.toml").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _ct, _cc, _b) = get("/assets/evil.png").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
