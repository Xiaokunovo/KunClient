//! 站点公共件：HTML 骨架（head / nav / footer / legal 外壳）、转义、静态资产表。
//!
//! 不引入任何模板引擎：页面正文是 `include_str!` 进来的 HTML 片段，
//! 只用 `{{TOKEN}}` 占位符 + `fill()` 做常量替换。

use crate::releases::{count as release_count, latest};

/* ──────────────────────── 站点常量 ──────────────────────── */

/// GitHub 仓库（源码 + 发行版）
///
/// 🔴 必须与仓库真实 remote 一致，且与 LICENSE 的许可证一致：
/// 客户端是 **GPL-3.0-only**，不是 MIT。旧值 `KunClientV1.0.0` 既指向不存在的
/// 仓库、又写着 MIT，属于分发页的实质性错误（GPLv3 §6 要求提供可用的源码地址）。
pub const GITHUB_URL: &str = "https://github.com/Xiaokunovo/KunClient";
/// Gitee 镜像：GitHub 不可达时用户仍能取得源码（GPLv3 §6 的实质要求）。
pub const GITEE_URL: &str = "https://gitee.com/Xiaokunovoawa/kun-client";
/// 旧官网与控制台使用的官方 QQ 群号（用户可在 QQ 内搜索）。
pub const DOWNLOAD_GROUP_NUMBER: &str = "1131208040";
/// 控制台（与原站一致：同源相对路径；独立部署时由反向代理托管 /console/）
pub const CONSOLE_URL: &str = "/console/";
pub const ADMIN_URL: &str = "/admin/";
pub const ADMIN_EMAIL: &str = "2089449185@qq.com";

pub const SITE_YEAR: &str = env!("SITE_YEAR");
pub const CSS_URL: &str = concat!("/assets/site.", env!("CSS_HASH"), ".css");

/// 页脚「免费 + 免责」口径。
///
/// 🔴 2026-12-05：产品已改为全部功能免费（见仓库根 CHANGELOG「免费版」一节、
///    服务端 `subscription.enabled = false`、客户端闸门只校验登录态）。
///    旧文案写的是「采用订阅制模式，订阅后即可使用全部功能」，与实际相反 ——
///    对外宣称收费而实际免费虽不损害用户，但属于虚假陈述，且与已发布的
///    CHANGELOG 冲突，必须改。
const FOOTER_NOTE: &str = "本工具全部功能免费开放，只需注册并登录账号即可使用，仅限对本人合法拥有、\
或已获得所有者明确授权的设备使用，严禁用于来历不明、遗失或被盗的设备，严禁用于绕开设备的防盗与账号保护机制。\
刷机存在风险，可能导致数据丢失或设备无法开机，请在操作前备份重要数据并自行承担相应后果。";

/* ──────────────────────── 小工具 ──────────────────────── */

/// HTML 文本转义（页面动态插入的发布资料一律走这里）
pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/* ──────────────────────── 静态资产 ──────────────────────── */

pub struct Asset {
    pub bytes: &'static [u8],
    pub content_type: &'static str,
    /// 是否按「带内容指纹」处理（immutable 长缓存）
    pub fingerprinted: bool,
}

/// 全部静态资产在编译期嵌进二进制；白名单之外一律 404
pub fn asset_lookup(path: &str) -> Option<Asset> {
    match path {
        "assets/site.css" => Some(Asset {
            bytes: include_bytes!("../assets/site.css"),
            content_type: "text/css; charset=utf-8",
            fingerprinted: false, // 无指纹：回源/no-cache
        }),
        // 带内容指纹的样式表路由（CSS_URL 指向它；immutable 一年）
        p if p == format!("assets/site.{}.css", env!("CSS_HASH")) => Some(Asset {
            bytes: include_bytes!("../assets/site.css"),
            content_type: "text/css; charset=utf-8",
            fingerprinted: true,
        }),
        "assets/site.js" => Some(Asset {
            bytes: include_bytes!("../assets/site.js"),
            content_type: "text/javascript; charset=utf-8",
            fingerprinted: false,
        }),
        "assets/favicon.ico" => Some(Asset {
            bytes: include_bytes!("../assets/favicon.ico"),
            content_type: "image/x-icon",
            fingerprinted: false,
        }),
        "assets/logo.png" => Some(Asset {
            bytes: include_bytes!("../assets/logo.png"),
            content_type: "image/png",
            fingerprinted: false,
        }),
        "assets/logo-64.png" => Some(Asset {
            bytes: include_bytes!("../assets/logo-64.png"),
            content_type: "image/png",
            fingerprinted: false,
        }),
        "assets/shots/device-home.png" => shot(include_bytes!("../assets/shots/device-home.png")),
        "assets/shots/edl.png" => shot(include_bytes!("../assets/shots/edl.png")),
        "assets/shots/mtk.png" => shot(include_bytes!("../assets/shots/mtk.png")),
        "assets/shots/settings.png" => shot(include_bytes!("../assets/shots/settings.png")),
        "assets/shots/tools.png" => shot(include_bytes!("../assets/shots/tools.png")),
        _ => None,
    }
}

fn shot(bytes: &'static [u8]) -> Option<Asset> {
    Some(Asset { bytes, content_type: "image/png", fingerprinted: false })
}

/// Cache-Control 策略：
/// - 带内容指纹的资产 → immutable，一年
/// - 其余品牌/截图资产 → 1 天（它们不是内容寻址的，换版不换文件名）
/// - HTML / health → no-cache（每次回源校验）
pub fn cache_control(asset: &Asset) -> &'static str {
    if asset.fingerprinted {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=86400"
    }
}

pub const HTML_CACHE_CONTROL: &str = "no-cache";
pub const JSON_CACHE_CONTROL: &str = "no-cache";

/* ──────────────────────── head / nav / footer ──────────────────────── */

struct HeadParams<'a> {
    title: &'a str,
    description: &'a str,
    /// canonical 路径（站内绝对路径，会拼成站内绝对 URL）
    canonical: &'a str,
}

fn head(p: &HeadParams) -> String {
    let title = escape_html(p.title);
    let desc = escape_html(p.description);
    let absolute = format!("https://kunawa.cn{}", p.canonical);
    // Open Graph（与原站 og:* 对齐，补 site_name / locale / image / url）
    format!(
        r##"<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<meta name="description" content="{desc}">
<meta name="theme-color" content="#f6f7f9">
<link rel="icon" href="/favicon.ico">
<link rel="canonical" href="{absolute}">
<meta property="og:title" content="{title}">
<meta property="og:description" content="{desc}">
<meta property="og:type" content="website">
<meta property="og:site_name" content="KunClient">
<meta property="og:locale" content="zh_CN">
<meta property="og:url" content="{absolute}">
<meta property="og:image" content="https://kunawa.cn/assets/logo.png">
<link rel="stylesheet" href="{css}">
<script>document.documentElement.classList.add('js')</script>
"##,
        css = CSS_URL,
    )
}

fn nav_html() -> String {
    let version = latest().version;
    let count = release_count();
    format!(
        r##"<nav class="nav">
  <div class="wrap nav-inner">
    <a href="/" class="brand" aria-label="KunClient 首页">
      <img class="brand-mark" src="/assets/logo.png" alt="" width="26" height="26">
      <span class="brand-text">Kun<em>Client</em></span>
    </a>
    <div class="nav-links">
      <a href="/">首页</a>
      <a href="/#features">功能</a>
      <a href="/download">下载</a>
      <a href="/changelog">更新日志</a>
      <a href="/#faq">常见问题</a>
      <a href="/legal/terms">用户协议</a>
    </div>
    <div class="nav-right">
      <span class="nav-ver">v{version}</span>
      <a href="{console}" class="btn sm">控制台</a>
      <button type="button" class="nav-toggle" aria-label="菜单" aria-expanded="false">
        <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M4 7h16M4 12h16M4 17h16"/></svg>
      </button>
    </div>
  </div>
  <div class="mobile-menu">
    <div>
      <div class="wrap">
        <a href="/">首页</a>
        <a href="/#features">功能</a>
        <a href="/download">下载</a>
        <a href="/changelog">更新日志（{count} 个版本）</a>
        <a href="/#faq">常见问题</a>
        <a href="/legal/terms">用户协议</a>
        <a href="/legal/privacy">隐私政策</a>
        <a href="/legal/disclaimer">免责声明</a>
        <a href="{console}" class="mm-cta">进入控制台</a>
      </div>
    </div>
  </div>
</nav>
<div class="progress" aria-hidden="true"></div>
"##,
        console = CONSOLE_URL,
    )
}

fn footer_html() -> String {
    let version = latest().version;
    format!(
        r##"<footer class="footer">
  <div class="wrap">
    <div class="footer-top">
      <a href="/" class="brand" aria-label="KunClient 首页">
        <img class="brand-mark" src="/assets/logo.png" alt="" width="26" height="26">
        <span class="brand-text">Kun<em>Client</em></span>
      </a>
      <nav class="footer-links" aria-label="页脚导航">
        <a href="/">首页</a>
        <a href="/#features">功能</a>
        <a href="/download">下载</a>
        <a href="/changelog">更新日志</a>
        <a href="/#faq">常见问题</a>
        <a href="{console}">控制台</a>
        <a href="{admin}">管理后台</a>
        <a href="mailto:{email}">邮箱联系</a>
      </nav>
    </div>
    <div class="footer-top footer-legal-row">
      <span class="footer-legal-title">法律与合规</span>
      <nav class="footer-links" aria-label="法律条款">
        <a href="/legal/privacy">隐私政策</a>
        <a href="/legal/terms">用户协议</a>
        <a href="/legal/disclaimer">免责声明</a>
      </nav>
    </div>
    <div class="footer-bottom">
      <p class="footer-note">
        {note}
        详见<a href="/legal/disclaimer">《免责声明》</a>、<a href="/legal/terms">《用户协议》</a>与<a href="/legal/privacy">《隐私政策》</a>。
        KunClient 客户端源码以 <strong>GPL-3.0</strong> 协议开源（<a href="{github}" rel="noreferrer">GitHub</a> · <a href="{gitee}" rel="noreferrer">Gitee 镜像</a>）。
      </p>
      <p class="footer-copy">© {year} KunClient · v{version}</p>
    </div>
  </div>
</footer>
<a class="totop" href="#top" aria-label="回到顶部">
  <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M12 19V5m0 0l-5 5m5-5l5 5"/></svg>
</a>
"##,
        console = CONSOLE_URL,
        admin = ADMIN_URL,
        email = ADMIN_EMAIL,
        note = FOOTER_NOTE,
        github = GITHUB_URL,
        gitee = GITEE_URL,
        year = SITE_YEAR,
    )
}

/// 标准页面骨架（nav + footer + 站点脚本）
pub fn page_standard(title: &str, description: &str, canonical: &str, body: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"zh-CN\">\n<head>\n{}</head>\n<body>\n<a id=\"top\"></a>\n{}\n<main>\n{}\n</main>\n{}\n<script src=\"/assets/site.js\" defer></script>\n</body>\n</html>\n",
        head(&HeadParams { title, description, canonical }),
        nav_html(),
        body,
        footer_html(),
    )
}

/// 法务页骨架（法律顶栏 + 法务正文 + 页脚）
pub fn page_legal(title: &str, description: &str, canonical: &str, updated: &str, body: &str) -> String {
    let head_s = head(&HeadParams { title, description, canonical });
    let header = r##"<header class="legal-top">
  <div class="wrap legal-top-inner">
    <a href="/" class="brand" aria-label="KunClient 首页">
      <img class="brand-mark" src="/assets/logo.png" alt="" width="26" height="26">
      <span class="brand-text">Kun<em>Client</em></span>
    </a>
    <nav class="legal-top-links">
      <a href="/legal/privacy">隐私政策</a>
      <a href="/legal/terms">用户协议</a>
      <a href="/legal/disclaimer">免责声明</a>
      <a href="/">返回首页</a>
    </nav>
  </div>
</header>
"##
    .to_string();
    let main = format!(
        r##"<main class="legal-main">
  <div class="wrap">
    <div class="legal-head">
      <span class="eyebrow">法律条款</span>
      <h1 class="h-section">{}</h1>
      <p class="lede">最后更新：{}　·　生效日期：{}</p>
    </div>
    <article class="legal-body">
{}
    </article>
    <div class="legal-foot">
      <p>运营主体：个人开发者「小坤ovo」　·　联系方式：<a class="legal-mail" href="mailto:{email}">{email}</a></p>
      <p>
        <a href="/legal/privacy">隐私政策</a>　·　<a href="/legal/terms">用户协议</a>　·　<a href="/legal/disclaimer">免责声明</a>　·　<a href="/">返回首页</a>
      </p>
    </div>
  </div>
</main>
"##,
        escape_html(title.trim_end_matches(" - KunClient")),
        escape_html(updated),
        escape_html(updated),
        body,
        email = ADMIN_EMAIL,
    );
    format!(
        "<!doctype html>\n<html lang=\"zh-CN\">\n<head>\n{}</head>\n<body>\n{}\n{}\n{}\n<script src=\"/assets/site.js\" defer></script>\n</body>\n</html>\n",
        head_s,
        header,
        main,
        footer_html(),
    )
}
