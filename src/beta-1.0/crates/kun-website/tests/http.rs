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
        "href=\"/download\" class=\"btn btn-primary btn-lg\"",
        "EDL",
        "FASTBOOT",
        "MTK BROM",
        "https://kunawa.cn",
        "Gitee",
        "GitHub",
        // 许可证：仓库 LICENSE 是 GPL-3.0-only，首页不许再写 MIT。
        "GPL-3.0",
        "免责声明",
        "仅限对本人合法拥有",
        &format!("v{}", latest_release_version()),
    ]);
    assert!(
        !body.contains("MIT"),
        "首页仍出现「MIT」—— 与实际许可证 GPL-3.0 不符"
    );
    // 免费模式：首页不许再宣传订阅/收费（与实际 subscription.enabled=false 冲突）。
    for banned in ["￥28", "￥128", "订阅方案", "需要订阅"] {
        assert!(
            !body.contains(banned),
            "首页仍出现「{banned}」—— 产品已改为全部功能免费"
        );
    }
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
        // 🔴 必须与仓库真实 remote 一致：旧断言写死了不存在的
        //    `KunClientV1.0.0`，于是「地址错了」这件事被测试固化了整整一段时间。
        "github.com/Xiaokunovo/KunClient",
        "官方 QQ 群文件",
        "1131208040",
        "href=\"https://github.com/Xiaokunovo/KunClient/releases\"",
        "href=\"#qq-download\"",
        "id=\"qq-download\"",
        // 🔴 许可证必须是 GPL-3.0（仓库 LICENSE 是 GPL-3.0-only）。
        //    旧断言写的是 "MIT"，同样是错值被测试固化。
        "GPL-3.0",
    ]);
    // 反向断言：页面里不许再出现错误的许可证与仓库名。
    for banned in ["MIT", "KunClientV1.0.0"] {
        assert!(
            !body.contains(banned),
            "下载页仍出现「{banned}」—— 与实际许可证/仓库地址不符"
        );
    }
    // 免费模式：下载页不许再宣传订阅制。
    for banned in ["订阅制", "￥28", "￥128"] {
        assert!(
            !body.contains(banned),
            "下载页仍出现「{banned}」—— 产品已改为全部功能免费"
        );
    }
    assert_eq!(cc, "no-cache");
}

#[tokio::test]
async fn download_mentions_recent_versions_and_count() {
    let (_s, _ct, _cc, b) = get("/download").await;
    let body = body_string(&b);
    assert!(body.contains("最近发布的版本"));
    assert!(body.contains("个版本"));
    assert!(body.contains(&format!("v{}", latest_release_version())));
}

#[tokio::test]
async fn changelog_ok() {
    let latest = latest_release_version();
    let (status, ct, body) = {
        let (s, c, _cc, b) = get("/changelog").await;
        (s, c, body_string(&b))
    };
    assert_html_ok(status, &ct, &body, &[
        "<title>更新日志 - KunClient</title>",
        "更新日志",
        "docs/releases/",
        &format!("v{latest}"),
        "2.0.3", // 最老的版本也在列表里
        &format!("id=\"v{latest}\""),
    ]);
}

/// 从 docs/releases 目录实算版本集合（与 build.rs 的口径一致）。
///
/// 测试里不写死最新版本号：每次发版都要改测试是噪声，而且会掩盖真正的回归
/// （`home_ok` 曾因写死 `v3.1.7` 在 3.1.8 发版后失败）。这里直接读目录。
fn releases_dir_versions() -> Vec<String> {
    use std::path::Path;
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
    let mut out: Vec<String> = versions.into_iter().collect();
    out.sort_by_key(|v| {
        let mut p = v.split('.').map(|s| s.parse::<u32>().unwrap_or(0));
        [p.next().unwrap_or(0), p.next().unwrap_or(0), p.next().unwrap_or(0)]
    });
    out
}

/// 最新版本（目录里最大的那个）
fn latest_release_version() -> String {
    releases_dir_versions().pop().expect("docs/releases 里应至少有一个版本")
}

fn releases_dir_unique_versions() -> usize {
    releases_dir_versions().len()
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
    // 抽查最老的一批固定版本 + 目录里的最新版本（最新版不写死，避免发版即挂）
    let mut expected = vec![
        "2.0.3".to_string(),
        "2.1.4".to_string(),
        "2.2.0".to_string(),
        "2.3.5".to_string(),
        "2.4.0".to_string(),
        "3.0.0".to_string(),
        "3.1.0".to_string(),
    ];
    expected.push(latest_release_version());
    for v in &expected {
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
        // 🔴 产品已改为全部功能免费（见 CHANGELOG「免费版」、服务端
        //    subscription.enabled=false）。旧断言写的是「订阅制」，那是错值。
        "全部功能免费开放",
        "/legal/privacy",
        "/legal/disclaimer",
        // 自助注销只在官网控制台提供，客户端不加入口
        "注销账号",
        "客户端不提供注销入口",
    ]);
    // 反向断言：协议里不许再出现**收费口径**。
    // 注意「不设会员等级」「不订阅」这类否定表述是合法的，不能一并禁掉，
    // 所以只禁具体价格与「需要订阅」这种正面承诺。
    for banned in ["订阅制", "￥28", "￥128", "需要订阅后才可使用"] {
        assert!(
            !body.contains(banned),
            "用户协议仍出现「{banned}」—— 与实际免费模式不符"
        );
    }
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
    for (from, to) in [
        ("/terms", "/legal/terms"),
        ("/terms/", "/legal/terms"),
        ("/privacy", "/legal/privacy"),
        ("/privacy/", "/legal/privacy"),
        ("/disclaimer", "/legal/disclaimer"),
        ("/disclaimer/", "/legal/disclaimer"),
    ] {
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
