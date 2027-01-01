//! 邮件栈。 Node 版用 nodemailer：
//!   · mail.mode='smtp'（缺省）→ lettre（基础认证 user/pass，或 XOAUTH2）
//!   · mail.mode='graph'        → Microsoft Graph /me/sendMail（个人 Outlook 账号 SMTP 被拒时的通道）
//! Node 的 XOAUTH2 会用 refreshToken 自动换 accessToken（且必须覆盖 accessUrl）；
//! lettre 不会自动刷新，这里显式换取并缓存（默认 `https://login.microsoftonline.com/consumers/oauth2/v2.0/token`）。
//! mail.enabled=false 时不创建、不发信：send 返回 MailError::Disabled，调用方照原样回 503/502。
//! token / 密码只在内存里出现，绝不写日志。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lettre::message::{Mailbox, SinglePart};
use lettre::transport::smtp::authentication::Mechanism;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use serde_json::json;

use crate::config::MailConfig;
use crate::util::{fmt_bytes, html_escape, html_to_text};

// ─────────────────────────── 数据结构 ───────────────────────────

#[derive(Debug, Clone)]
pub struct MailOptions {
    pub to: String,
    pub subject: String,
    pub html: Option<String>,
    pub text: Option<String>,
    pub reply_to: Option<String>,
    pub from: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MailSendResult {
    pub message_id: String,
    pub accepted: usize,
    pub rejected: usize,
}

#[derive(Debug)]
pub enum MailError {
    /// mail.enabled=false：调用方应回 503（验证码场景）或静默跳过（通知场景）
    Disabled,
    /// 邮件服务可用但发送失败
    Failed(String),
}

impl MailError {
    pub fn message(&self) -> &str {
        match self {
            MailError::Disabled => "本站邮件服务未启用",
            MailError::Failed(m) => m,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CapturedMail {
    pub from: String,
    pub to: String,
    pub subject: String,
    pub html: Option<String>,
    pub text: Option<String>,
    pub reply_to: Option<String>,
}

pub enum MailerKind {
    Disabled,
    Smtp(MailConfig),
    Graph(MailConfig),
    /// 测试用：只记录不发送
    Capture(Mutex<Vec<CapturedMail>>),
}

pub struct Mailer {
    pub kind: MailerKind,
    /// XOAUTH2 access token 缓存（(token, 过期时间)）
    token_cache: Mutex<Option<(String, Instant)>>,
}

impl Mailer {
    pub fn from_config(cfg: &MailConfig) -> Arc<Self> {
        let kind = if !cfg.enabled {
            MailerKind::Disabled
        } else if cfg.mode.eq_ignore_ascii_case("graph") {
            MailerKind::Graph(cfg.clone())
        } else {
            MailerKind::Smtp(cfg.clone())
        };
        Arc::new(Self { kind, token_cache: Mutex::new(None) })
    }

    /// 测试构造：开启「假发信」并返回捕获器
    pub fn capture() -> Arc<Self> {
        Arc::new(Self {
            kind: MailerKind::Capture(Mutex::new(Vec::new())),
            token_cache: Mutex::new(None),
        })
    }

    pub fn captured(&self) -> Vec<CapturedMail> {
        match &self.kind {
            MailerKind::Capture(m) => m.lock().unwrap().clone(),
            _ => Vec::new(),
        }
    }

    pub fn enabled(&self) -> bool {
        !matches!(self.kind, MailerKind::Disabled)
    }

    fn from_addr(opts_from: &Option<String>, cfg_from: &str, cfg_user: &str) -> String {
        let pick = |s: &str| !s.trim().is_empty();
        if let Some(f) = opts_from.as_deref() {
            if pick(f) {
                return f.to_string();
            }
        }
        if pick(cfg_from) {
            return cfg_from.to_string();
        }
        cfg_user.to_string()
    }

    /// 发送入口（走重试；瞬时错误最多 3 次，永久错误直接放弃）
    pub async fn send(&self, opts: MailOptions) -> Result<MailSendResult, MailError> {
        if matches!(self.kind, MailerKind::Disabled) {
            return Err(MailError::Disabled);
        }
        // 没给纯文本就自动生成一份
        let opts = if opts.html.is_some() && opts.text.is_none() {
            let text = html_to_text(opts.html.as_deref().unwrap_or(""));
            MailOptions { text: Some(text), ..opts }
        } else {
            opts
        };

        const RETRY_TIMES: usize = 3;
        const RETRY_DELAY: Duration = Duration::from_millis(1500);
        let mut last_err: Option<MailError> = None;
        for attempt in 1..=RETRY_TIMES {
            match self.send_once(&opts).await {
                Ok(r) => return Ok(r),
                Err(e) => {
                    let msg = e.message().to_string();
                    if is_permanent_error(&msg) && !is_transient_error(&msg) {
                        return Err(MailError::Failed(msg));
                    }
                    if attempt >= RETRY_TIMES {
                        return Err(MailError::Failed(msg));
                    }
                    let wait = RETRY_DELAY * 2u32.saturating_pow((attempt - 1) as u32);
                    eprintln!("[Email] 第 {} 次发送失败（瞬时错误，{}ms 后重试）: {:.160}", attempt, wait.as_millis(), msg);
                    tokio::time::sleep(wait).await;
                    last_err = Some(MailError::Failed(msg));
                }
            }
        }
        Err(last_err.unwrap_or_else(|| MailError::Failed("未知错误".into())))
    }

    async fn send_once(&self, opts: &MailOptions) -> Result<MailSendResult, MailError> {
        match &self.kind {
            MailerKind::Disabled => Err(MailError::Disabled),
            MailerKind::Capture(store) => {
                let (from, cfg_user, cfg_from) = (String::new(), String::new(), String::new());
                let _ = (from, cfg_user, cfg_from);
                let from = Self::from_addr(&opts.from, "", "");
                store.lock().unwrap().push(CapturedMail {
                    from,
                    to: opts.to.clone(),
                    subject: opts.subject.clone(),
                    html: opts.html.clone(),
                    text: opts.text.clone(),
                    reply_to: opts.reply_to.clone(),
                });
                Ok(MailSendResult {
                    message_id: format!("capture-{}", std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)),
                    accepted: 1,
                    rejected: 0,
                })
            }
            MailerKind::Smtp(cfg) => self.send_via_smtp(cfg, opts).await,
            MailerKind::Graph(cfg) => self.send_via_graph(cfg, opts).await,
        }
    }

    async fn send_via_smtp(&self, cfg: &MailConfig, opts: &MailOptions) -> Result<MailSendResult, MailError> {
        let oauth2 = cfg.authType.eq_ignore_ascii_case("oauth2");
        let secret = if oauth2 {
            self.access_token(cfg).await?
        } else {
            cfg.pass.clone()
        };
        let from = Self::from_addr(&opts.from, &cfg.from, &cfg.user);
        let from_mbox: Mailbox = from
            .parse()
            .map_err(|e| MailError::Failed(format!("发件地址无法解析: {}", e)))?;
        let to_mbox: Mailbox = opts
            .to
            .parse()
            .map_err(|e| MailError::Failed(format!("收件地址无法解析: {}", e)))?;

        let mut builder = Message::builder().from(from_mbox).to(to_mbox).subject(opts.subject.clone());
        if let Some(rt) = &opts.reply_to {
            if let Ok(rt) = rt.parse::<Mailbox>() {
                builder = builder.reply_to(rt);
            }
        }
        let message = match (&opts.html, &opts.text) {
            (Some(_), Some(text)) => builder
                .multipart(lettre::message::MultiPart::alternative()
                    .singlepart(SinglePart::plain(text.clone()))
                    .singlepart(SinglePart::html(opts.html.clone().unwrap_or_default())))
                .map_err(|e| MailError::Failed(format!("邮件组装失败: {}", e)))?,
            (Some(html), None) => builder
                .header(lettre::message::header::ContentType::TEXT_HTML)
                .body(html.clone())
                .map_err(|e| MailError::Failed(format!("邮件组装失败: {}", e)))?,
            (None, Some(text)) => builder
                .header(lettre::message::header::ContentType::TEXT_PLAIN)
                .body(text.clone())
                .map_err(|e| MailError::Failed(format!("邮件组装失败: {}", e)))?,
            (None, None) => builder
                .body("".to_string())
                .map_err(|e| MailError::Failed(format!("邮件组装失败: {}", e)))?,
        };

        let creds = lettre::transport::smtp::authentication::Credentials::new(cfg.user.clone(), secret);
        let mut tbuilder = if cfg.secure {
            AsyncSmtpTransport::<Tokio1Executor>::relay(&cfg.host)
        } else {
            AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&cfg.host)
        }
        .map_err(|e| MailError::Failed(format!("SMTP transport 构建失败: {}", e)))?
        .port(cfg.port)
        .credentials(creds)
        .timeout(Some(Duration::from_secs(20)));
        if oauth2 {
            tbuilder = tbuilder.authentication(vec![Mechanism::Xoauth2]);
        }
        let transport = tbuilder.build();
        let response = transport
            .send(message)
            .await
            .map_err(|e| MailError::Failed(e.to_string()))?;
        Ok(MailSendResult {
            message_id: format!("{}", response.message().next().unwrap_or("")),
            accepted: 1,
            rejected: 0,
        })
    }

    /// XOAUTH2：用 refresh_token 换 access_token（含缓存，过期前 60s 刷新）
    async fn access_token(&self, cfg: &MailConfig) -> Result<String, MailError> {
        {
            let cache = self.token_cache.lock().unwrap();
            if let Some((token, exp)) = cache.as_ref() {
                if *exp > Instant::now() + Duration::from_secs(60) {
                    return Ok(token.clone());
                }
            }
        }
        let o = &cfg.oauth2;
        let tenant = if o.tenant.trim().is_empty() { "consumers".to_string() } else { o.tenant.trim().to_string() };
        let access_url = if o.accessUrl.trim().is_empty() {
            format!("https://login.microsoftonline.com/{}/oauth2/v2.0/token", tenant)
        } else {
            o.accessUrl.trim().to_string()
        };
        let mut params = vec![
            ("grant_type", "refresh_token".to_string()),
            ("client_id", o.clientId.clone()),
            ("refresh_token", o.refreshToken.clone()),
        ];
        if !o.clientSecret.trim().is_empty() {
            params.push(("client_secret", o.clientSecret.clone()));
        }
        // 同步 HTTP（ureq），在阻塞线程里做
        let url = access_url.clone();
        let body = params
            .iter()
            .map(|(k, v)| format!("{}={}", url_encode(k), url_encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let result = tokio::task::spawn_blocking(move || {
            ureq::post(&url)
                .set("Content-Type", "application/x-www-form-urlencoded")
                .send_string(&body)
                .map(|r| r.into_string().unwrap_or_default())
        })
        .await
        .map_err(|e| MailError::Failed(format!("token 请求线程异常: {}", e)))?;
        let body = result.map_err(|e| MailError::Failed(format!("access_token 获取失败: {}", e)))?;
        let data: serde_json::Value = serde_json::from_str(&body)
            .map_err(|_| MailError::Failed("access_token 响应不是合法 JSON".to_string()))?;
        let token = data
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                let desc = data
                    .get("error_description")
                    .and_then(|v| v.as_str())
                    .or_else(|| data.get("error").and_then(|v| v.as_str()))
                    .unwrap_or("");
                MailError::Failed(format!("access_token 获取失败: {:.200}", desc.trim()))
            })?
            .to_string();
        let ttl = data.get("expires_in").and_then(|v| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            .or_else(|| data.get("expires_in").and_then(|v| v.as_u64()))
            .unwrap_or(3600);
        *self.token_cache.lock().unwrap() = Some((token.clone(), Instant::now() + Duration::from_secs(ttl)));
        Ok(token)
    }

    async fn send_via_graph(&self, cfg: &MailConfig, opts: &MailOptions) -> Result<MailSendResult, MailError> {
        let token = self.access_token(cfg).await?;
        let from = Self::from_addr(&opts.from, &cfg.from, &cfg.user);
        let to_list: Vec<serde_json::Value> = vec![opts.to.clone()]
            .into_iter()
            .map(|t| json!({ "emailAddress": { "address": graph_addr(&t) } }))
            .collect();
        let mut message = json!({
            "subject": opts.subject,
            "body": {
                "contentType": if opts.html.is_some() { "HTML" } else { "Text" },
                "content": opts.html.clone().or_else(|| opts.text.clone()).unwrap_or_default(),
            },
            "toRecipients": to_list,
        });
        let from_addr = graph_addr(&from);
        if !from_addr.is_empty() {
            message["from"] = json!({ "emailAddress": { "address": from_addr } });
        }
        let payload = json!({ "message": message, "saveToSentItems": true }).to_string();
        let result = tokio::task::spawn_blocking(move || {
            ureq::post("https://graph.microsoft.com/v1.0/me/sendMail")
                .set("Authorization", &format!("Bearer {}", token))
                .set("Content-Type", "application/json")
                .send_string(&payload)
        })
        .await
        .map_err(|e| MailError::Failed(format!("Graph 请求线程异常: {}", e)))?;
        match result {
            Ok(resp) => {
                let status = resp.status();
                if (200..300).contains(&status) {
                    Ok(MailSendResult {
                        message_id: format!("graph-{}", std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)),
                        accepted: 1,
                        rejected: 0,
                    })
                } else {
                    Err(MailError::Failed(format!("Graph sendMail 失败 http={}", status)))
                }
            }
            Err(ureq::Error::Status(code, _)) => Err(MailError::Failed(format!("Graph sendMail 失败 http={}", code))),
            Err(e) => Err(MailError::Failed(format!("Graph sendMail 失败: {}", e))),
        }
    }
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// "Name <a@b.c>" / "a@b.c" → 提取地址
fn graph_addr(v: &str) -> String {
    let s = v.trim();
    if let Some(m) = regex::Regex::new(r"<([^>]+)>").unwrap().captures(s) {
        return m[1].trim().to_string();
    }
    s.to_string()
}

fn is_transient_error(msg: &str) -> bool {
    let re = regex::Regex::new(
        r"(?i)Connection closed unexpectedly|ETIMEDOUT|ENETUNREACH|ECONNRESET|ECONNREFUSED|ESOCKET|socket hang up|Greeting never received|Timeout|Temporary|421|450|451|452",
    )
    .unwrap();
    re.is_match(msg)
}

fn is_permanent_error(msg: &str) -> bool {
    let re = regex::Regex::new(
        r"(?i)[245]\d\d[ -]|not a valid RFC 5321|all recipients were rejected|recipient address rejected|non-existent account",
    )
    .unwrap();
    // 与 Node 一致：先看是否匹配 5xx/permanent 模式；注意 421/450/451/452 也算 \d\d\d[ -]，
    // 但那几类已被 transient 识别——两处都可能为真时由调用方按 transient 优先处理（Node 同款逻辑：
    // permanent && !transient → 放弃重试）
    re.is_match(msg)
}

// ─────────────────────────── ip-api.com 归属地查询（登录通知邮件用） ───────────────────────────

static GEO_CACHE: Mutex<Option<std::collections::HashMap<String, (String, Instant)>>> = Mutex::new(None);

pub fn ip_location(ip: &str) -> String {
    if crate::util::is_private_ip(ip) {
        return String::new();
    }
    let key = ip.trim().to_string();
    {
        let mut cache = GEO_CACHE.lock().unwrap();
        let map = cache.get_or_insert_with(std::collections::HashMap::new);
        if let Some((text, exp)) = map.get(&key) {
            if *exp > Instant::now() {
                return text.clone();
            }
        }
    }
    let result = (|| -> Option<String> {
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(3)).build();
        let url = format!(
            "http://ip-api.com/json/{}?lang=zh-CN&fields=status,country,regionName,city",
            url_encode(&key)
        );
        let resp = agent.get(&url).call().ok()?;
        let v: serde_json::Value = resp.into_json().ok()?;
        if v.get("status").and_then(|s| s.as_str()) != Some("success") {
            return Some(String::new());
        }
        let parts: Vec<&str> = [
            v.get("country").and_then(|x| x.as_str()).unwrap_or(""),
            v.get("regionName").and_then(|x| x.as_str()).unwrap_or(""),
            v.get("city").and_then(|x| x.as_str()).unwrap_or(""),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
        Some(parts.join(" "))
    })();
    let text = result.unwrap_or_default();
    {
        let mut cache = GEO_CACHE.lock().unwrap();
        cache
            .get_or_insert_with(std::collections::HashMap::new)
            .insert(key, (text.clone(), Instant::now() + Duration::from_secs(300)));
    }
    text
}

// ─────────────────────────── 邮件视觉原语（与 server.js MAIL_BRAND 一致） ───────────────────────────

pub const MAIL_BRAND: [(&str, &str); 16] = [
    ("accent", "#7ab8f3"),
    ("accentDeep", "#2f7fd0"),
    ("accentInk", "#10304f"),
    ("accentWash", "#eef5fe"),
    ("accentLine", "#a9cdf5"),
    ("accentWashLine", "#d8e8fb"),
    ("page", "#eef2f8"),
    ("card", "#ffffff"),
    ("ink", "#101828"),
    ("ink2", "#4b5a71"),
    ("ink3", "#8a97ab"),
    ("line", "#e3e9f2"),
    ("lineSoft", "#eff3f9"),
    ("danger", "#c0392b"),
    ("dangerWash", "#fdf0ee"),
    ("dangerLine", "#f0c4bd"),
];

fn brand(name: &str) -> &'static str {
    MAIL_BRAND.iter().find(|(k, _)| *k == name).map(|(_, v)| *v).unwrap_or("")
}

const MAIL_FONT: &str = "-apple-system,BlinkMacSystemFont,'Segoe UI','PingFang SC','Microsoft YaHei',sans-serif";
const MAIL_MONO: &str = "'SF Mono',SFMono-Regular,Consolas,'Cascadia Mono','Courier New',monospace";

/// 品牌行：logo + 字标 + 右侧 kicker
pub fn mail_brand_row(public_url: &str, kicker: &str) -> String {
    let logo_url = format!("{}/logo.png", public_url.trim_end_matches('/'));
    format!(
        r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0"><tr>
<td style="vertical-align:middle"><img src="{}" width="30" height="30" alt="KunClient" style="display:inline-block;vertical-align:middle;width:30px;height:30px;border:0;outline:none;text-decoration:none;border-radius:9px"><span style="display:inline-block;margin-left:10px;vertical-align:middle;font-size:15px;font-weight:700;letter-spacing:.2px;color:{}">KunClient</span></td>
<td align="right" style="vertical-align:middle;font-size:11.5px;color:{};letter-spacing:.4px;white-space:nowrap">{}</td>
</tr></table>"#,
        html_escape(&logo_url),
        brand("ink"),
        brand("ink3"),
        html_escape(kicker)
    )
}

/// mailDocument 骨架
pub fn mail_document(public_url: &str, kicker: &str, title: &str, subtitle: &str, body: &str, foot_note: &str) -> String {
    format!(
        r#"<div style="margin:0;padding:30px 12px;background:{page}"><div style="max-width:560px;margin:0 auto;background:{card};border:1px solid {line};border-radius:14px;overflow:hidden;color:{ink};font-family:{font}"><div style="height:4px;background:{accent};font-size:0;line-height:0">&nbsp;</div><div style="padding:22px 28px 0">{brandrow}</div><div style="padding:20px 28px 0"><div style="font-size:21px;font-weight:700;letter-spacing:-.2px;line-height:1.35">{title}</div>{subtitle}</div><div style="padding:18px 28px 26px;font-size:14px;line-height:1.75;color:{ink}">{body}</div><div style="padding:14px 28px 18px;border-top:1px solid {linesoft};font-size:11.5px;line-height:1.7;color:{ink3}">{foot}本邮件由 KunClient 系统自动发送，请勿直接回复。</div></div></div>"#,
        page = brand("page"),
        card = brand("card"),
        line = brand("line"),
        ink = brand("ink"),
        font = MAIL_FONT,
        accent = brand("accent"),
        brandrow = mail_brand_row(public_url, kicker),
        title = title,
        subtitle = if subtitle.is_empty() {
            String::new()
        } else {
            format!(r#"<div style="margin-top:7px;font-size:13px;line-height:1.7;color:{}">{}</div>"#, brand("ink2"), subtitle)
        },
        body = body,
        linesoft = brand("lineSoft"),
        ink3 = brand("ink3"),
        foot = if foot_note.is_empty() { String::new() } else { format!("{}<br>", foot_note) },
    )
}

/// 按钮（variant: solid / ghost）
pub fn mail_button(href: &str, label: &str, variant: &str) -> String {
    let solid = variant != "ghost";
    let bg = if solid { brand("accent") } else { brand("card") };
    let fg = if solid { brand("accentInk") } else { brand("accentDeep") };
    let border = if solid { brand("accent") } else { brand("accentLine") };
    format!(
        r#"<table role="presentation" cellpadding="0" cellspacing="0" border="0" style="display:inline-block;margin:0 8px 8px 0"><tr><td style="background:{bg};border:1px solid {border};border-radius:8px"><a href="{href}" style="display:inline-block;padding:11px 24px;font-size:13.5px;font-weight:700;color:{fg};text-decoration:none;border-radius:8px;font-family:{font};white-space:nowrap">{label}</a></td></tr></table>"#,
        bg = bg,
        border = border,
        href = html_escape(href),
        fg = fg,
        font = MAIL_FONT,
        label = html_escape(label),
    )
}

/// 浅底面板（tone: accent / danger）
pub fn mail_panel(inner: &str, tone: &str) -> String {
    let danger = tone == "danger";
    let bg = if danger { brand("dangerWash") } else { brand("accentWash") };
    let line = if danger { brand("dangerLine") } else { brand("accentLine") };
    format!(
        r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" style="margin:0 0 16px"><tr><td style="background:{bg};border:1px solid {line};border-radius:12px;padding:16px 18px">{inner}</td></tr></table>"#,
        bg = bg,
        line = line,
        inner = inner,
    )
}

/// 键值信息表（rows = [(标签, 值 HTML)]）
pub fn mail_info_table(rows: &[(&str, String)]) -> String {
    let mut body = String::new();
    for (i, (k, v)) in rows.iter().enumerate() {
        let border = if i > 0 { "border-top:1px solid #eff3f9;" } else { "" };
        body.push_str(&format!(
            r#"<tr><td style="padding:9px 14px 9px 0;vertical-align:top;width:84px;font-size:12.5px;color:{};white-space:nowrap;{}">{}</td><td style="padding:9px 0;vertical-align:top;font-size:13.5px;line-height:1.7;{}">{}</td></tr>"#,
            brand("ink3"),
            border,
            html_escape(k),
            border,
            v
        ));
    }
    format!(
        r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" style="border-collapse:collapse;margin:0 0 16px">{}</table>"#,
        body
    )
}

/// 版本元信息三行（空值省略）
pub fn mail_meta_rows(rows: &[(&str, String)]) -> String {
    let live: Vec<&(&str, String)> = rows.iter().filter(|(_, v)| !v.is_empty()).collect();
    if live.is_empty() {
        return String::new();
    }
    let mut body = String::new();
    for (i, (k, v)) in live.iter().enumerate() {
        let color = if i == 0 { format!("color:{};", brand("accentDeep")) } else { String::new() };
        body.push_str(&format!(
            r#"<tr><td style="padding:3px 16px 3px 0;font-size:12.5px;color:{};white-space:nowrap">{}</td><td style="padding:3px 0;font-size:12.5px;font-weight:700;{}">{}</td></tr>"#,
            brand("ink3"),
            html_escape(k),
            color,
            v
        ));
    }
    format!(
        r#"<table role="presentation" cellpadding="0" cellspacing="0" border="0" style="border-collapse:collapse;margin:0 0 18px">{}</table>"#,
        body
    )
}

/// 「本次更新」条目面板
pub fn mail_bullet_panel(items: &[String]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let lis: String = items
        .iter()
        .map(|t| {
            format!(
                r#"<div style="margin:3px 0;padding-left:14px;text-indent:-14px"><span style="color:{}">&#9642;</span>&nbsp;{}</div>"#,
                brand("accentDeep"),
                html_escape(t)
            )
        })
        .collect();
    format!(
        r#"<div style="font-size:12px;font-weight:700;letter-spacing:.4px;color:{};margin:0 0 8px">本次更新</div><div style="background:{};border:1px solid {};border-radius:12px;padding:14px 18px;margin:0 0 18px;font-size:13.5px;line-height:1.9">{}</div>"#,
        brand("ink3"),
        brand("accentWash"),
        brand("accentWashLine"),
        lis
    )
}

// ─────────────────────────── 验证码邮件（1:1 复刻 server.js sendEmail） ───────────────────────────

pub fn build_code_email_html(public_url: &str, to: &str, code: &str, expire_minutes: u32) -> String {
    let email = html_escape(to);
    let body = format!(
        r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0" style="margin:0 0 18px"><tr><td align="center" style="background:{wash};border:1px dashed {line};border-radius:12px;padding:22px 12px 18px"><div style="font-family:{mono};font-size:34px;font-weight:700;letter-spacing:9px;color:{ink};line-height:1.15;text-indent:9px">{code}</div><div style="margin-top:10px;font-size:11.5px;letter-spacing:.6px;color:{deep}">{exp} 分钟内有效</div></td></tr></table><div style="font-size:13px;line-height:1.8;color:{ink2}">请勿把验证码告诉任何人 —— KunClient 的客服不会向你索取它。<br>如果这不是你本人的操作，直接忽略本邮件即可，账号不会有任何变化。</div>"#,
        wash = brand("accentWash"),
        line = brand("accentLine"),
        mono = MAIL_MONO,
        ink = brand("accentInk"),
        deep = brand("accentDeep"),
        code = html_escape(code),
        exp = expire_minutes,
        ink2 = brand("ink2"),
    );
    mail_document(
        public_url,
        "安全验证",
        "你的验证码",
        "请把下面这串数字填回 KunClient，以完成本次身份验证。",
        &body,
        &format!("这封邮件发给了 {}。", email),
    )
}

/// 发验证码邮件；mail 未启用 → 返回 MailError::Disabled
pub async fn send_code_email(
    state: &crate::state::AppState,
    to: &str,
    code: &str,
    expire_minutes: u32,
) -> Result<MailSendResult, MailError> {
    let html = build_code_email_html(&state.config.public_url, to, code, expire_minutes);
    state
        .mail
        .send(MailOptions {
            to: to.to_string(),
            subject: format!("【KunClient】验证码: {}", code),
            html: Some(html),
            text: None,
            reply_to: None,
            from: None,
        })
        .await
}

// ─────────────────────────── 账号状态邮件（ban/unban/appeal/密码/邮箱/2FA） ───────────────────────────

pub const GATED_MAIL_KINDS: [&str; 5] = ["ban", "unban", "appeal_ack", "appeal_ok", "appeal_reject"];

pub struct AccountMailInfo {
    pub until: String,
    pub reason: String,
    pub reply: String,
    pub old_email: String,
    pub new_email: String,
    pub enabled: bool,
    pub force: bool,
    pub level: String,
    pub days: i64,
    /// 账号注销邮件用：被注销的账号标识（用户名 #ID）
    pub account: String,
}
impl Default for AccountMailInfo {
    fn default() -> Self {
        Self {
            until: String::new(),
            reason: String::new(),
            reply: String::new(),
            old_email: String::new(),
            new_email: String::new(),
            enabled: false,
            force: false,
            level: String::new(),
            days: 0,
            account: String::new(),
        }
    }
}

pub struct AccountMailParts {
    pub subject: String,
    pub title: String,
    pub subtitle: String,
    pub tone: &'static str,
    pub panel: String,
    pub body: String,
    pub text: Vec<String>,
}

pub fn build_account_mail(kind: &str, info: &AccountMailInfo) -> AccountMailParts {
    let until = info.until.chars().take(10).collect::<String>();
    let reason = if info.reason.is_empty() {
        "触发环境安全策略".to_string()
    } else {
        crate::util::friendly_ban_reason(&info.reason)
    };
    let reply = info.reply.trim().to_string();
    let when_text = if until.is_empty() {
        "待人工复核".to_string()
    } else {
        format!("{}（到期自动恢复，无需操作）", until)
    };
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();

    match kind {
        "unban" => AccountMailParts {
            subject: "【KunClient】账号限制已解除".into(),
            title: "账号限制已解除".into(),
            subtitle: "你账号上的临时限制已经解除，现在可以正常登录了。".into(),
            tone: "",
            panel: format!(
                r#"<div style="font-size:13px;line-height:1.95;color:#1f6f43"><b>状态：</b>已恢复正常<br><b>解除时间：</b>{}</div>"#,
                html_escape(&today)
            ),
            body: "如果这次限制是误判，给你添麻烦了，抱歉。<br>为了不再触发，启动客户端前建议先关掉抓包 / 逆向工具；使用 VPN 或系统代理本身不会被判定。".into(),
            text: vec![
                "你 KunClient 账号上的临时限制已经解除，现在可以正常登录了。".into(),
                String::new(),
                format!("解除时间：{}", today),
                String::new(),
                "如果这次限制是误判，给你添麻烦了，抱歉。".into(),
                "为了不再触发，启动客户端前建议先关掉抓包 / 逆向工具；使用 VPN 或系统代理本身不会被判定。".into(),
            ],
        },
        "appeal_ack" => AccountMailParts {
            subject: "【KunClient】申诉已收到".into(),
            title: "申诉已收到".into(),
            subtitle: "我们已收到你的申诉，会尽快人工复核。".into(),
            tone: "",
            panel: format!(
                r#"<div style="font-size:13px;line-height:1.95;color:#10304f"><b>提交时间：</b>{}<br><b>当前状态：</b>待处理</div>"#,
                html_escape(&today)
            ),
            body: r#"复核是人工做的，通常需要 1~2 个工作日。<b>处理结果会再发一封邮件到本邮箱</b>，你也可以随时在客户端登录页查看当前状态。<br>同一条封禁请不要重复提交申诉 —— 重复提交不会加快处理。"#.into(),
            text: vec![
                "我们已收到你的 KunClient 账号申诉，会尽快人工复核。".into(),
                String::new(),
                format!("提交时间：{}", today),
                "当前状态：待处理".into(),
                String::new(),
                "复核是人工做的，通常需要 1~2 个工作日。处理结果会再发一封邮件到本邮箱，".into(),
                "你也可以随时在客户端登录页查看当前状态。".into(),
                "同一条封禁请不要重复提交申诉 —— 重复提交不会加快处理。".into(),
            ],
        },
        "appeal_ok" => AccountMailParts {
            subject: "【KunClient】申诉已通过".into(),
            title: "申诉已通过".into(),
            subtitle: "经人工复核，我们已解除该账号的限制。".into(),
            tone: "",
            panel: format!(
                r#"<div style="font-size:13px;line-height:1.95;color:#1f6f43"><b>处理结果：</b>申诉通过，限制已解除<br><b>处理时间：</b>{}{}</div>"#,
                html_escape(&today),
                if reply.is_empty() { String::new() } else { format!("<br><b>处理回复：</b>{}", html_escape(&reply)) }
            ),
            body: "现在可以正常登录了。给你带来的不便，抱歉。".into(),
            text: {
                let mut t = vec![
                    "你的申诉已通过，账号限制已解除，现在可以正常登录了。".into(),
                    String::new(),
                    format!("处理时间：{}", today),
                ];
                if !reply.is_empty() {
                    t.push(format!("处理回复：{}", reply));
                }
                t.push(String::new());
                t.push("给你带来的不便，抱歉。".into());
                t
            },
        },
        "appeal_reject" => AccountMailParts {
            subject: "【KunClient】申诉未通过".into(),
            title: "申诉未通过".into(),
            subtitle: "经人工复核，本次处置维持原判。".into(),
            tone: "danger",
            panel: format!(
                r#"<div style="font-size:13px;line-height:1.95;color:#8a3b32"><b>处理结果：</b>申诉未通过，限制继续生效<br>{}<b>原因：</b>{}{}</div>"#,
                if until.is_empty() { String::new() } else { format!("<b>到期：</b>{}<br>", html_escape(&when_text)) },
                html_escape(&reason),
                if reply.is_empty() { String::new() } else { format!("<br><b>处理回复：</b>{}", html_escape(&reply)) }
            ),
            body: "如果你有新的证据（例如能说明当时确实在抓包 / 调试的截图），可以在 7 天后再次申诉。<br>到期后限制会自动解除，不需要任何操作。".into(),
            text: {
                let mut t = vec!["你的申诉经人工复核后未通过，账号限制继续生效。".to_string(), String::new()];
                if !until.is_empty() {
                    t.push(format!("到期：{}", when_text));
                }
                t.push(format!("原因：{}", reason));
                if !reply.is_empty() {
                    t.push(format!("处理回复：{}", reply));
                }
                t.push(String::new());
                t.push("如果你有新的证据，可以在 7 天后再次申诉。".into());
                t.push("到期后限制会自动解除，不需要任何操作。".into());
                t
            },
        },
        "password_changed" => AccountMailParts {
            subject: "【KunClient】密码已重置".into(),
            title: "密码已重置".into(),
            subtitle: "你的账号密码刚刚通过邮箱验证被重置了。".into(),
            tone: "",
            panel: format!(
                r#"<div style="font-size:13px;line-height:1.95;color:#10304f"><b>操作时间：</b>{}<br><b>方式：</b>邮箱验证码自助重置</div>"#,
                html_escape(&today)
            ),
            body: "这是你本人的操作的话，忽略本邮件即可。所有已登录的设备都已退出，请用新密码重新登录。<br><b>如果这不是你做的</b>，说明有人拿到了你的邮箱验证码 —— 请立即再次重置密码，并检查邮箱是否被盗用。".into(),
            text: vec![
                "你的 KunClient 账号密码刚刚通过邮箱验证被重置了。".into(),
                String::new(),
                format!("操作时间：{}", today),
                "方式：邮箱验证码自助重置".into(),
                String::new(),
                "这是你本人的操作的话，忽略本邮件即可。所有已登录的设备都已退出，请用新密码重新登录。".into(),
                "如果这不是你做的，说明有人拿到了你的邮箱验证码，请立即再次重置密码，并检查邮箱是否被盗用。".into(),
            ],
        },
        "password_reset_admin" => AccountMailParts {
            subject: "【KunClient】密码已被管理员重置".into(),
            title: "密码已被管理员重置".into(),
            subtitle: "管理员重置了你账号的密码，当前登录状态已全部失效。".into(),
            tone: "",
            panel: format!(
                r#"<div style="font-size:13px;line-height:1.95;color:#10304f"><b>操作时间：</b>{}<br><b>方式：</b>管理员后台重置</div>"#,
                html_escape(&today)
            ),
            body: "请向管理员索取新密码后重新登录，登录后建议立即在「设置 → 账号安全」里改成自己的密码。<br>如果你没有申请过重置，请在客户端「设置 → 问题反馈」里联系我们。".into(),
            text: vec![
                "管理员重置了你 KunClient 账号的密码，当前登录状态已全部失效。".into(),
                String::new(),
                format!("操作时间：{}", today),
                "方式：管理员后台重置".into(),
                String::new(),
                "请向管理员索取新密码后重新登录，登录后建议立即在「设置 → 账号安全」里改成自己的密码。".into(),
                "如果你没有申请过重置，请在客户端「设置 → 问题反馈」里联系我们。".into(),
            ],
        },
        "email_changed" => AccountMailParts {
            subject: "【KunClient】账号绑定邮箱已变更".into(),
            title: "账号绑定邮箱已变更".into(),
            subtitle: "你的账号刚刚把绑定邮箱换成了另一个地址。".into(),
            tone: "danger",
            panel: format!(
                r#"<div style="font-size:13px;line-height:1.95;color:#8a3b32"><b>原邮箱：</b>{}<br><b>新邮箱：</b>{}<br><b>变更时间：</b>{}</div>"#,
                html_escape(&info.old_email),
                html_escape(&info.new_email),
                html_escape(&today)
            ),
            body: "<b>如果这不是你本人操作</b>，说明有人已经拿到了你的账号 —— 请立即用本邮箱走「忘记密码」重置密码，并在客户端「设置 → 问题反馈」里联系我们冻结账号。<br>注意：换绑后，本邮箱将不再能用于该账号的登录验证与密码找回。".into(),
            text: vec![
                "你的 KunClient 账号刚刚把绑定邮箱换成了另一个地址。".into(),
                String::new(),
                format!("原邮箱：{}", info.old_email),
                format!("新邮箱：{}", info.new_email),
                format!("变更时间：{}", today),
                String::new(),
                "如果这不是你本人操作，说明有人已经拿到了你的账号，请立即用本邮箱走「忘记密码」重置密码，".into(),
                "并在客户端「设置 → 问题反馈」里联系我们冻结账号。".into(),
                "注意：换绑后，本邮箱将不再能用于该账号的登录验证与密码找回。".into(),
            ],
        },
        "email_bound" => AccountMailParts {
            subject: "【KunClient】邮箱绑定成功".into(),
            title: "邮箱绑定成功".into(),
            subtitle: "该邮箱已绑定到你的 KunClient 账号。".into(),
            tone: "",
            panel: format!(
                r#"<div style="font-size:13px;line-height:1.95;color:#10304f"><b>绑定邮箱：</b>{}<br><b>绑定时间：</b>{}</div>"#,
                html_escape(&info.new_email),
                html_escape(&today)
            ),
            body: "之后登录验证、密码找回、账号通知都会发到这个邮箱，请确保它能正常收信。<br><b>如果这不是你做的</b>，请立即在客户端里解绑并修改密码。".into(),
            text: vec![
                "该邮箱已绑定到你的 KunClient 账号。".into(),
                String::new(),
                format!("绑定邮箱：{}", info.new_email),
                format!("绑定时间：{}", today),
                String::new(),
                "之后登录验证、密码找回、账号通知都会发到这个邮箱，请确保它能正常收信。".into(),
                "如果这不是你做的，请立即在客户端里解绑并修改密码。".into(),
            ],
        },
        "twofa" => {
            let on = info.enabled;
            AccountMailParts {
                subject: format!("【KunClient】双重验证已{}", if on { "开启" } else { "关闭" }),
                title: format!("双重验证已{}", if on { "开启" } else { "关闭" }),
                subtitle: if on {
                    "之后每次登录都需要邮箱验证码。".into()
                } else {
                    "之后登录只需要密码，不再需要邮箱验证码。".into()
                },
                tone: if on { "" } else { "danger" },
                panel: format!(
                    r#"<div style="font-size:13px;line-height:1.95;color:{}"><b>当前状态：</b>{}<br><b>操作时间：</b>{}</div>"#,
                    if on { "#1f6f43" } else { "#8a3b32" },
                    if on { "已开启" } else { "已关闭" },
                    html_escape(&today)
                ),
                body: if on {
                    "开启后，即使密码泄露，别人也无法在没拿到你邮箱验证码的情况下登录。<br><b>如果这不是你做的</b>，请立即修改密码并重新开启双重验证。".into()
                } else {
                    "<b>关闭双重验证会明显降低账号安全性</b>：只要密码泄露，别人就能直接登录。<br><b>如果这不是你做的</b>，请立即修改密码并重新开启双重验证。".into()
                },
                text: vec![
                    format!("你的 KunClient 账号双重验证已{}。", if on { "开启" } else { "关闭" }),
                    String::new(),
                    format!("当前状态：{}", if on { "已开启" } else { "已关闭" }),
                    format!("操作时间：{}", today),
                    String::new(),
                    if on {
                        "开启后，即使密码泄露，别人也无法在没拿到你邮箱验证码的情况下登录。".to_string()
                    } else {
                        "关闭双重验证会明显降低账号安全性：只要密码泄露，别人就能直接登录。".to_string()
                    },
                    "如果这不是你做的，请立即修改密码并重新开启双重验证。".into(),
                ],
            }
        }
        "account_deleted" => AccountMailParts {
            subject: "【KunClient】账号已注销".into(),
            title: "账号已注销".into(),
            subtitle: "你的 KunClient 账号已按你的请求完成注销。".into(),
            tone: "danger",
            panel: format!(
                r#"<div style="font-size:13px;line-height:1.95;color:#8a3b32"><b>账号：</b>{}<br><b>注销时间：</b>{}</div>"#,
                html_escape(if info.account.is_empty() { &info.old_email } else { &info.account }),
                html_escape(&today)
            ),
            body: "账号与你相关的数据已从数据库删除：用户名、邮箱、头像、个性签名与偏好设置已清除，登录与使用记录已一并删除，订阅、密钥与反馈随账号一并失效。<br>这个邮箱现在可以重新注册新账号。<br><b>如果这不是你本人操作</b>，请立即发邮件联系我们，我们会尽力协助核查。".into(),
            text: vec![
                "你的 KunClient 账号已按你的请求完成注销。".into(),
                String::new(),
                format!("账号：{}", if info.account.is_empty() { info.old_email.clone() } else { info.account.clone() }),
                format!("注销时间：{}", today),
                String::new(),
                "账号与你相关的数据已从数据库删除：用户名、邮箱、头像、个性签名与偏好设置已清除，".into(),
                "登录与使用记录已一并删除，订阅、密钥与反馈随账号一并失效。".into(),
                "这个邮箱现在可以重新注册新账号。".into(),
                "如果这不是你本人操作，请立即发邮件联系我们，我们会尽力协助核查。".into(),
            ],
        },
        // 默认：ban
        _ => AccountMailParts {
            subject: format!("【KunClient】账号已被限制{}", if until.is_empty() { String::new() } else { format!("至 {}", until) }),
            title: "账号已被临时限制".into(),
            subtitle: "我们的环境安全检测在你的客户端上发现了异常，因此对该账号做了临时限制。".into(),
            tone: "danger",
            panel: format!(
                r#"<div style="font-size:13px;line-height:1.95;color:#8a3b32"><b>原因：</b>{}<br><b>到期：</b>{}</div>"#,
                html_escape(&reason),
                html_escape(&when_text)
            ),
            body: "限制期间无法登录客户端，<b>不会影响你的设备与数据</b>。<br>如果你认为这是误判（例如电脑上开着抓包 / 逆向工具、使用了 VPN 或系统代理、在虚拟机里操作），可以在客户端登录页点「去申诉」提交说明，我们会人工复核。".into(),
            text: vec![
                "你的 KunClient 账号已被临时限制。".into(),
                String::new(),
                format!("原因：{}", reason),
                format!("到期：{}", when_text),
                String::new(),
                "限制期间无法登录客户端，不会影响你的设备与数据。".into(),
                "如果你认为这是误判（例如电脑上开着抓包 / 逆向工具、使用了 VPN 或系统代理、在虚拟机里操作），".into(),
                "可以在客户端登录页点「去申诉」提交说明，我们会人工复核。".into(),
            ],
        },
    }
}

pub async fn send_account_mail(
    state: &crate::state::AppState,
    kind: &str,
    user: Option<&serde_json::Value>,
    info: &AccountMailInfo,
) -> Result<MailSendResult, MailError> {
    if !state.mail.enabled() {
        return Err(MailError::Disabled);
    }
    // 账号状态类（封禁/申诉）受 env_ban_mail_enabled 控制；安全类（密码/邮箱/2FA）永远发
    if !info.force && GATED_MAIL_KINDS.contains(&kind) {
        let v = crate::db::get_setting(&state.db, "env_ban_mail_enabled", "1");
        if v != "1" {
            return Err(MailError::Failed("账号状态邮件已被开关关闭".into()));
        }
    }
    let mut to = user
        .and_then(|u| u.get("email"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if to.is_empty() {
        if let Some(id) = user.and_then(|u| u.get("id")).and_then(|v| v.as_i64()) {
            if let Ok(Some(row)) = state.db.query_one("SELECT email FROM users WHERE id = ?", vec![id.into()]) {
                to = row.get("email").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            }
        }
    }
    if to.is_empty() {
        let uid = user.and_then(|u| u.get("id")).and_then(|v| v.as_i64()).unwrap_or(-1);
        eprintln!("[Mail:{}] 账号 #{} 没填邮箱，跳过通知", kind, uid);
        return Err(MailError::Failed("no recipient".into()));
    }
    let parts = build_account_mail(kind, info);
    let public_url = &state.config.public_url;
    let html = mail_document(
        public_url,
        "账号安全",
        &parts.title,
        &parts.subtitle,
        &format!("{}{}", mail_panel(&parts.panel, parts.tone), parts.body),
        "此邮件由系统自动发送，请勿直接回复。",
    );
    let mut text_lines = parts.text.clone();
    text_lines.push(String::new());
    text_lines.push("此邮件由系统自动发送，请勿直接回复。".into());
    let reply_to = {
        let v = crate::db::get_setting(&state.db, "admin_email", &state.config.admin_email);
        if v.trim().is_empty() {
            crate::db::get_setting(&state.db, "dev_alert_email", "").trim().to_string()
        } else {
            v.trim().to_string()
        }
    };
    let result = state
        .mail
        .send(MailOptions {
            to: to.clone(),
            subject: parts.subject,
            html: Some(html),
            text: Some(text_lines.join("\n")),
            reply_to: if reply_to.is_empty() { None } else { Some(reply_to) },
            from: None,
        })
        .await?;
    let uname = user.and_then(|u| u.get("username")).and_then(|v| v.as_str()).unwrap_or("-");
    eprintln!("[Mail:{}] {} <{}> msgId={} accepted={} rejected={}", kind, uname, to, result.message_id, result.accepted, result.rejected);
    Ok(result)
}

/// 开发者告警邮件（未登录客户端触发防护用）
pub async fn send_dev_alert(
    state: &crate::state::AppState,
    subject: &str,
    lines: &[String],
) -> Result<MailSendResult, MailError> {
    if !state.mail.enabled() {
        return Err(MailError::Disabled);
    }
    let dev_alert = crate::db::get_setting(&state.db, "dev_alert_email", "");
    let to = if !dev_alert.trim().is_empty() {
        dev_alert.trim().to_string()
    } else {
        crate::db::get_setting(&state.db, "admin_email", &state.config.admin_email).trim().to_string()
    };
    if to.is_empty() {
        eprintln!("[DevAlert] 未配置告警邮箱（dev_alert_email / admin_email 均为空），跳过");
        return Err(MailError::Failed("no recipient".into()));
    }
    let rows: String = lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let border = if i > 0 { "border-top:1px solid #eff3f9;" } else { "" };
            format!(
                r#"<tr><td style="padding:8px 0;font-size:13px;line-height:1.75;{}">{}</td></tr>"#,
                border,
                html_escape(l)
            )
        })
        .collect();
    let body = format!(
        "{}{}",
        mail_panel(
            r#"<div style="font-size:12.5px;line-height:1.75;color:#c0392b">这是<b>开发侧</b>的告警邮件，普通用户看不到。若要放行，到控制台「IP 封禁」里删掉对应条目即可。</div>"#,
            "danger"
        ),
        format!(r#"<table role="presentation" width="100%" cellpadding="0" cellspacing="0" border="0">{}</table>"#, rows)
    );
    let html = mail_document(
        &state.config.public_url,
        "环境告警",
        "未登录客户端触发了防护",
        "该请求已被拦截并按 IP 处置，以下是上报明细。",
        &body,
        "",
    );
    state
        .mail
        .send(MailOptions {
            to,
            subject: subject.to_string(),
            html: Some(html),
            text: None,
            reply_to: None,
            from: None,
        })
        .await
}

// ─────────────────────────── 反馈邮件 / 登录通知 / 更新推送 ───────────────────────────

pub const FEEDBACK_CATEGORIES: [(&str, &str); 4] =
    [("bug", "问题/缺陷"), ("suggestion", "功能建议"), ("account", "账号相关"), ("other", "其他")];

#[allow(clippy::too_many_arguments)]
pub async fn send_feedback_email(
    state: &crate::state::AppState,
    fb: &serde_json::Value,
) -> Result<MailSendResult, MailError> {
    let category_key = fb.get("category").and_then(|v| v.as_str()).unwrap_or("other");
    let category = FEEDBACK_CATEGORIES
        .iter()
        .find(|(k, _)| *k == category_key)
        .map(|(_, v)| *v)
        .unwrap_or(category_key);
    // Node 版这里引用了未定义的 FEEDBACK_CATEGORIES → ReferenceError，邮件静默失败；
    // 本移植补上映射表（见 PORTING.md「与 Node 行为差异」）。
    let esc = |s: &str| html_escape(s);
    let title = fb.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let username = fb.get("username").and_then(|v| v.as_str()).unwrap_or("");
    let email = fb.get("email").and_then(|v| v.as_str()).unwrap_or("");
    let contact = fb.get("contact").and_then(|v| v.as_str()).unwrap_or("");
    let content = fb.get("content").and_then(|v| v.as_str()).unwrap_or("");
    let user_id = fb.get("user_id").and_then(|v| v.as_i64()).unwrap_or(-1);
    let id = fb.get("id").and_then(|v| v.as_i64()).unwrap_or(0);

    let table = mail_info_table(&[
        ("类型", esc(category)),
        ("用户", format!("{} <span style=\"color:{}\">（ID {}）</span>", esc(username), brand("ink3"), user_id)),
        ("邮箱", if email.is_empty() { "-".into() } else { esc(email) }),
        ("联系方式", if contact.is_empty() { "-".into() } else { esc(contact) }),
    ]);
    let body = format!(
        "{}<div style=\"font-size:12px;font-weight:700;letter-spacing:.4px;color:{};margin:4px 0 8px\">反馈正文</div><div style=\"padding:14px 16px;background:{};border-radius:12px;font-size:13.5px;line-height:1.8;white-space:pre-wrap\">{}</div>",
        table,
        brand("ink3"),
        brand("lineSoft"),
        html_escape(content),
    );
    let html = mail_document(
        &state.config.public_url,
        "用户反馈",
        &format!("#{} {}", id, esc(title)),
        &format!("{} · {}", esc(category), chrono::Utc::now().format("%Y/%m/%d %H:%M:%S")),
        &body,
        if email.is_empty() {
            "该用户未绑定邮箱，无法直接回复。"
        } else {
            "直接回复本邮件即可与用户沟通（回复地址已设为用户绑定邮箱）。"
        },
    );
    let admin_email = get_admin_email(state);
    let mut opts = MailOptions {
        to: admin_email,
        subject: format!("【KunClient 反馈 #{}】{} · {}", id, esc(category), esc(title)),
        html: Some(html),
        text: None,
        reply_to: None,
        from: None,
    };
    if !email.is_empty() && crate::util::is_valid_email(email) {
        opts.reply_to = Some(email.to_string());
    }
    state.mail.send(opts).await
}

/// 管理员邮箱：优先 app_settings.admin_email，回落 config.admin_email
pub fn get_admin_email(state: &crate::state::AppState) -> String {
    let v = crate::db::get_setting(&state.db, "admin_email", &state.config.admin_email);
    if v.trim().is_empty() {
        state.config.admin_email.trim().to_string()
    } else {
        v.trim().to_string()
    }
}

/// 版本更新邮件（2026-10-12 版式）
pub async fn send_update_email(
    state: &crate::state::AppState,
    user_email: &str,
    username: &str,
    version: &str,
    changelog: &str,
    download_url: &str,
) -> Result<MailSendResult, MailError> {
    let exe_url = download_url.to_string();
    let zip_url = if regex::Regex::new(r"(?i)\.exe(\?|$)").unwrap().is_match(&exe_url) {
        regex::Regex::new(r"(?i)\.exe(\?|$)").unwrap().replace(&exe_url, ".7z$1").to_string()
    } else {
        String::new()
    };
    let build_date = crate::db::get_setting(&state.db, "build_date", "");
    // changelog 条目化：剥行首符号与编号
    let items: Vec<String> = changelog
        .lines()
        .map(|l| {
            let l = l.trim();
            let l = regex::Regex::new(r"^[·•\-*]\s*").unwrap().replace(l, "").to_string();
            regex::Regex::new(r"^\d+[.、)]\s*").unwrap().replace(&l, "").to_string()
        })
        .filter(|l| !l.is_empty() && !l.starts_with("本次更新"))
        .collect();
    let size_text = package_size_text(state, &exe_url);

    let mut meta_rows = vec![("版本", format!("v{}", version)), ("发布", build_date)];
    if !size_text.is_empty() {
        meta_rows.push(("体积", size_text));
    }
    let meta = mail_meta_rows(&meta_rows);
    let changes = mail_bullet_panel(&items);
    let btns = format!(
        "{}{}",
        mail_button(&exe_url, "下载安装版 (.exe)", "solid"),
        if zip_url.is_empty() { String::new() } else { mail_button(&zip_url, "免安装版 (.7z)", "ghost") }
    );
    let body = format!(
        "{}{}<div style=\"margin:2px 0 0\">{}</div><div style=\"margin-top:6px;font-size:12px;line-height:1.8;color:{}\">.exe 为安装版；.7z 为免安装绿色包，解压即用，适合没有安装权限或想随身携带的场景。两条链接任一可用即可。</div>",
        meta,
        changes,
        btns,
        brand("ink2")
    );
    let html = mail_document(
        &state.config.public_url,
        "版本更新",
        &format!("v{} 已发布", version),
        &format!("{}，您好 —— 建议更新到最新版本，以获得这一轮的改进与修复。", html_escape(username)),
        &body,
        "你收到这封邮件，是因为该邮箱绑定在 KunClient 账号上。",
    );
    state
        .mail
        .send(MailOptions {
            to: user_email.to_string(),
            subject: format!("【版本更新】KunClient v{} 已发布", version),
            html: Some(html),
            text: None,
            reply_to: None,
            from: None,
        })
        .await
}

/// 站内相对 URL → 磁盘 stat → 人读体积
pub fn package_size_text(state: &crate::state::AppState, url: &str) -> String {
    let rel = regex::Regex::new(r"(?i)^https?://[^/]+").unwrap().replace(url, "").to_string();
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() || rel.contains("..") || rel.contains('\\') || rel.contains(':') {
        return String::new();
    }
    // 规范化后必须仍在 server_root 内（防止 download_url 含 ../ 探测任意文件大小）。
    let Ok(root_canon) = state.config.server_root.canonicalize() else {
        return String::new();
    };
    let Ok(path_canon) = state.config.server_root.join(rel).canonicalize() else {
        return String::new();
    };
    if !path_canon.starts_with(&root_canon) {
        return String::new();
    }
    match std::fs::metadata(&path_canon) {
        Ok(m) if m.is_file() => fmt_bytes(m.len() as i64),
        _ => String::new(),
    }
}

/// 发版检测（app_settings.version > last_notified_version 且首次不补发）
pub async fn maybe_notify_new_version(state: &crate::state::AppState, reason: &str) {
    if !state.mail.enabled() {
        return;
    }
    let current = crate::db::get_setting(&state.db, "version", "").trim().to_string();
    if current.is_empty() {
        return;
    }
    let notified = crate::db::get_setting(&state.db, "last_notified_version", "").trim().to_string();
    if notified.is_empty() {
        crate::db::set_setting(&state.db, "last_notified_version", &current);
        eprintln!("[版本通知] 首次启用，标记当前版本为 {}（不补发历史版本）", current);
        return;
    }
    if !crate::util::is_newer_version(&current, &notified) {
        return;
    }
    let changelog = crate::db::get_setting(&state.db, "changelog", "");
    let download_url = resolve_download_url(state);
    eprintln!("[版本通知] 检测到发版 {} → {}（触发点：{}），开始群发更新邮件…", notified, current, reason);
    match push_update_email_to_all(state, &current, &changelog, &download_url).await {
        Ok((sent, failed, total)) => {
            crate::db::set_setting(&state.db, "last_notified_version", &current);
            crate::db::set_setting(
                &state.db,
                "last_notify_result",
                &format!(
                    "{} {}->{} 成功{}/失败{}/共{}",
                    chrono::Utc::now().to_rfc3339(),
                    notified,
                    current,
                    sent,
                    failed,
                    total
                ),
            );
            eprintln!("[版本通知] 群发完成：成功 {}，失败 {}，共 {}", sent, failed, total);
        }
        Err(e) => eprintln!("[版本通知] 群发异常: {}", e.message()),
    }
}

/// 给所有绑定邮箱且未封禁的用户群发更新邮件
pub async fn push_update_email_to_all(
    state: &crate::state::AppState,
    version: &str,
    changelog: &str,
    download_url: &str,
) -> Result<(usize, usize, usize), MailError> {
    let users = state
        .db
        .query_all(
            "SELECT id, username, email FROM users WHERE email IS NOT NULL AND email != '' AND status != 'banned'",
            vec![],
        )
        .unwrap_or_default();
    if users.is_empty() {
        return Ok((0, 0, 0));
    }
    let mut sent = 0usize;
    let mut failed = 0usize;
    for u in &users {
        let email = u.get("email").and_then(|v| v.as_str()).unwrap_or("");
        let username = u.get("username").and_then(|v| v.as_str()).unwrap_or("");
        match send_update_email(state, email, username, version, changelog, download_url).await {
            Ok(_) => sent += 1,
            Err(e) => {
                failed += 1;
                eprintln!("[Email] 版本推送失败 {}: {}", email, e.message());
            }
        }
    }
    Ok((sent, failed, users.len()))
}

/// app_settings.download_url → 绝对 URL（站内相对路径补 publicUrl）
pub fn resolve_download_url(state: &crate::state::AppState) -> String {
    let raw = crate::db::get_setting(&state.db, "download_url", "").trim().to_string();
    if regex::Regex::new(r"(?i)^https?://").unwrap().is_match(&raw) {
        return raw;
    }
    let rel = if raw.is_empty() { "/assets/KunClient.exe".to_string() } else { raw };
    let base = state.config.public_url.trim_end_matches('/');
    if rel.starts_with('/') {
        format!("{}{}", base, rel)
    } else {
        format!("{}/{}", base, rel)
    }
}
