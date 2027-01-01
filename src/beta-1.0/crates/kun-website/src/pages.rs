//! 页面处理器：include_str! 片段 + {{TOKEN}} 常量替换，返回完整 HTML。

use axum::extract::Path;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};

use crate::releases::{self, ReleaseInfo};
use crate::site::{self, cache_control, escape_html, page_legal, page_standard};

const HOME: &str = include_str!("templates/home.html");
const DOWNLOAD: &str = include_str!("templates/download.html");
const CHANGELOG: &str = include_str!("templates/changelog.html");
const LEGAL_TERMS: &str = include_str!("templates/legal_terms.html");
const LEGAL_PRIVACY: &str = include_str!("templates/legal_privacy.html");
const LEGAL_DISCLAIMER: &str = include_str!("templates/legal_disclaimer.html");
const NOTFOUND: &str = include_str!("templates/notfound.html");

/* ──────────────────────── 通用 ──────────────────────── */

fn fill(template: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = template.to_string();
    for (token, value) in pairs {
        out = out.replace(token, value);
    }
    out
}

fn display_date(date: &str) -> &str {
    if date.is_empty() { "发布时间以官网为准" } else { date }
}

fn html_page(status: StatusCode, body: String) -> Response {
    (
        status,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, site::HTML_CACHE_CONTROL),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        body,
    )
        .into_response()
}

/* ──────────────────────── 首页 ──────────────────────── */

pub fn home_body() -> String {
    let latest = releases::latest();
    let version = escape_html(latest.version);
    let date = escape_html(display_date(latest.date));
    let update = escape_html(latest.update);
    fill(
        HOME,
        &[
            ("{{LATEST_VERSION}}", &version),
            ("{{BUILD_DATE}}", &date),
            ("{{CHANGELOG_LATEST}}", &update),
        ],
    )
}

pub async fn home() -> Response {
    let body = page_standard(
        "KunClient - 高通 / 联发科刷机工具",
        "KunClient 是面向高通与联发科设备的刷机工具，支持 ADB / Fastboot / EDL 9008 / MTK BROM，欧加与小米线刷、可视分区管理与投屏控制。",
        "/",
        &home_body(),
    );
    html_page(StatusCode::OK, body)
}

/* ──────────────────────── 下载页 ──────────────────────── */

fn recent_list() -> String {
    let mut out = String::from("<div class=\"recent-list\">\n");
    for e in releases::all().into_iter().take(5) {
        out.push_str(&format!(
            "  <div class=\"recent-item\"><a href=\"/changelog#v{v}\">v{v}</a><span>{d}</span></div>\n",
            v = escape_html(e.version),
            d = escape_html(display_date(e.date)),
        ));
    }
    out.push_str("</div>\n");
    out
}

pub fn download_body() -> String {
    let latest = releases::latest();
    let version = escape_html(latest.version);
    let date = escape_html(display_date(latest.date));
    let update = escape_html(latest.update);
    let release_count = releases::count().to_string();
    let recent = recent_list();
    fill(
        DOWNLOAD,
        &[
            ("{{LATEST_VERSION}}", &version),
            ("{{BUILD_DATE}}", &date),
            ("{{CHANGELOG_LATEST}}", &update),
            ("{{RELEASE_COUNT}}", &release_count),
            ("{{RECENT_LIST}}", &recent),
            ("{{DOWNLOAD_GROUP_NUMBER}}", site::DOWNLOAD_GROUP_NUMBER),
            ("{{GITEE_URL}}", site::GITEE_URL),
            ("{{GITHUB_URL}}", site::GITHUB_URL),
        ],
    )
}

pub async fn download() -> Response {
    let body = page_standard(
        "下载 - KunClient",
        "KunClient 的公开发布渠道，包括官方 QQ 群文件、GitHub 发行版和 Gitee 项目镜像。" ,
        "/download",
        &download_body(),
    );
    html_page(StatusCode::OK, body)
}

/* ──────────────────────── 更新日志 ──────────────────────── */

fn changelog_entry(e: &ReleaseInfo, is_latest: bool) -> String {
    let v = escape_html(e.version);
    let date = escape_html(display_date(e.date));
    let update = if e.update.is_empty() {
        "（本版本无弹窗更新文案）".to_string()
    } else {
        escape_html(e.update)
    };
    let mut out = String::new();
    out.push_str(&format!(
        "      <article class=\"ver-item{latest}\" id=\"v{v}\">\n\
        <div class=\"ver-item-head\">\n          <span class=\"ver-item-ver\">v{v}</span>\n          <span class=\"ver-item-date\">{date}</span>{badge}\n        </div>\n\
        <div class=\"ver-item-body\"><pre class=\"log\">{update}</pre></div>\n",
        latest = if is_latest { " latest" } else { "" },
        badge = if is_latest { "\n          <span class=\"ver-item-badge\">最新版本</span>" } else { "" },
    ));
    if let Some(md) = e.notes_md {
        out.push_str(&format!(
            "        <details class=\"ver-notes\">\n          <summary>完整发布说明（{v}.md）</summary>\n<pre class=\"log\">{}</pre>\n        </details>\n",
            escape_html(md.trim()),
        ));
    }
    out.push_str("      </article>\n");
    out
}

pub fn changelog_entries() -> String {
    let all = releases::all();
    let mut out = String::new();
    for (i, e) in all.iter().enumerate() {
        out.push_str(&changelog_entry(e, i == 0));
    }
    out
}

pub async fn changelog() -> Response {
    let latest = releases::latest();
    let body_fragment = fill(
        CHANGELOG,
        &[
            ("{{LATEST_VERSION}}", latest.version),
            ("{{LATEST_DATE}}", display_date(latest.date)),
            ("{{RELEASE_COUNT}}", &releases::count().to_string()),
            ("{{ENTRIES}}", &changelog_entries()),
        ],
    );
    let body = page_standard(
        "更新日志 - KunClient",
        "KunClient 版本发布记录：自 2.0.3 起的全部发版说明与更新弹窗文案，数据源 docs/releases/，构建期读取并渲染。",
        "/changelog",
        &body_fragment,
    );
    html_page(StatusCode::OK, body)
}

/* ──────────────────────── ROM 下载链接索引 ──────────────────────── */


/* ──────────────────────── 法务页 ──────────────────────── */

const LEGAL_UPDATED: &str = "2026-12-04";

pub async fn legal_terms() -> Response {
    let body = page_legal(
        "用户协议 - KunClient",
        "使用 KunClient 桌面刷机工具及配套账号服务的权利义务约定、使用禁区与法律责任。",
        "/legal/terms",
        LEGAL_UPDATED,
        LEGAL_TERMS,
    );
    html_page(StatusCode::OK, body)
}

pub async fn legal_privacy() -> Response {
    let body = page_legal(
        "隐私政策 - KunClient",
        "KunClient 如何收集、使用、存储和保护您的个人信息，以及您可以如何行使自己的权利。",
        "/legal/privacy",
        LEGAL_UPDATED,
        LEGAL_PRIVACY,
    );
    html_page(StatusCode::OK, body)
}

pub async fn legal_disclaimer() -> Response {
    let body = page_legal(
        "免责声明 - KunClient",
        "使用 KunClient 刷机工具的风险提示、合法使用范围、可能触犯的法律责任与刑事风险说明。",
        "/legal/disclaimer",
        LEGAL_UPDATED,
        LEGAL_DISCLAIMER,
    );
    html_page(StatusCode::OK, body)
}

/* ──────────────────────── 404 ──────────────────────── */

pub async fn not_found() -> Response {
    let body = page_standard(
        "404 · 页面不存在 - KunClient",
        "您访问的页面不存在。",
        "/404",
        NOTFOUND,
    );
    html_page(StatusCode::NOT_FOUND, body)
}

/* ──────────────────────── /health 与静态资产 ──────────────────────── */

pub async fn health() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, site::JSON_CACHE_CONTROL),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        r#"{"ok":true,"service":"kun-website","impl":"rust"}"#,
    )
        .into_response()
}

pub async fn asset(Path(path): Path<String>) -> Response {
    use axum::http::HeaderValue;
    match site::asset_lookup(&format!("assets/{path}")) {
        Some(asset) => {
            let headers = [
                (header::CONTENT_TYPE, HeaderValue::from_static(asset.content_type)),
                (
                    header::CONTENT_LENGTH,
                    HeaderValue::from_str(&asset.bytes.len().to_string()).expect("数字必为合法 header"),
                ),
                (header::CACHE_CONTROL, HeaderValue::from_static(cache_control(&asset))),
                (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
            ];
            (StatusCode::OK, headers, asset.bytes).into_response()
        }
        None => not_found().await,
    }
}

/// 旧法务路径（原静态站 trailing-slash 目录形态）→ 308 到新路径
pub async fn redirect_terms() -> axum::response::Redirect { axum::response::Redirect::permanent("/legal/terms") }
pub async fn redirect_privacy() -> axum::response::Redirect { axum::response::Redirect::permanent("/legal/privacy") }
pub async fn redirect_disclaimer() -> axum::response::Redirect { axum::response::Redirect::permanent("/legal/disclaimer") }

/// 带斜杠的规整重定向（/download/ → /download 等）
pub async fn slash_download() -> axum::response::Redirect { axum::response::Redirect::permanent("/download") }
pub async fn slash_changelog() -> axum::response::Redirect { axum::response::Redirect::permanent("/changelog") }
pub async fn slash_terms() -> axum::response::Redirect { axum::response::Redirect::permanent("/legal/terms") }
pub async fn slash_privacy() -> axum::response::Redirect { axum::response::Redirect::permanent("/legal/privacy") }
pub async fn slash_disclaimer() -> axum::response::Redirect { axum::response::Redirect::permanent("/legal/disclaimer") }
