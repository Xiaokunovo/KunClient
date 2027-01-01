//! 统一软配置。优先级：`KUN_SERVER_*` 环境变量 > `config.local.json`（同二进制目录，
//! 可用 `CONFIG_PATH` 或 `KUN_SERVER_CONFIG` 覆盖路径）> 内置中性默认值。
//! 环境变量命名与 _archive/server 的 config.js 对齐（JWT_SECRET → KUN_SERVER_JWT_SECRET），
//! 字段名保持与 config.example.json 一致（snake_case + mail.authType 等）。
//! token / 密钥一律不写日志。

use std::path::{Path, PathBuf};

use serde::Deserialize;

pub const DEFAULT_PLANS: [(&str, &str, i64, i64, i64); 2] = [
    // code, name, price_cents, duration_days, sort
    ("monthly", "月度订阅", 2800, 30, 10),
    ("yearly", "年度订阅", 12800, 365, 20),
];

#[derive(Debug, Clone, Deserialize)]
pub struct PlanSeed {
    pub code: String,
    pub name: String,
    #[serde(default)]
    pub price_cents: i64,
    #[serde(default = "default_duration_days")]
    pub duration_days: i64,
    #[serde(default)]
    pub badge: String,
    #[serde(default = "default_sort")]
    pub sort: i64,
    #[serde(default)]
    pub active: Option<bool>,
}

fn default_duration_days() -> i64 {
    30
}
fn default_sort() -> i64 {
    10
}
fn default_plans() -> Vec<PlanSeed> {
    DEFAULT_PLANS
        .iter()
        .map(|(code, name, price_cents, duration_days, sort)| PlanSeed {
            code: (*code).to_string(),
            name: (*name).to_string(),
            price_cents: *price_cents,
            duration_days: *duration_days,
            badge: String::new(),
            sort: *sort,
            active: None,
        })
        .collect()
}

#[derive(Debug, Clone, Deserialize)]
pub struct AdminSeed {
    #[serde(default = "default_admin_username")]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub sync: bool,
}
impl Default for AdminSeed {
    fn default() -> Self {
        Self { username: default_admin_username(), password: String::new(), sync: false }
    }
}
fn default_admin_username() -> String {
    "admin".to_string()
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct DeveloperSeed {
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub sync: bool,
}

#[derive(Debug, Clone, Deserialize)]
// 字段名就是 config.local.json / Node 版的 JSON 键（camelCase），不能改成 snake_case。
#[allow(non_snake_case)]
pub struct MailOauth2 {
    #[serde(default)]
    pub clientId: String,
    #[serde(default)]
    pub clientSecret: String,
    #[serde(default)]
    pub refreshToken: String,
    #[serde(default)]
    pub accessToken: String,
    #[serde(default)]
    pub tenant: String,
    #[serde(default)]
    pub accessUrl: String,
}
impl Default for MailOauth2 {
    fn default() -> Self {
        Self {
            clientId: String::new(),
            clientSecret: String::new(),
            refreshToken: String::new(),
            accessToken: String::new(),
            tenant: String::new(),
            accessUrl: String::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
// 字段名同 config.local.json（camelCase），保留原样。
#[allow(non_snake_case)]
pub struct MailConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_mail_host")]
    pub host: String,
    #[serde(default = "default_mail_port")]
    pub port: u16,
    #[serde(default = "default_true")]
    pub secure: bool,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub pass: String,
    #[serde(default)]
    pub from: String,
    #[serde(default = "default_auth_type")]
    pub authType: String,
    #[serde(default = "default_mail_mode")]
    pub mode: String,
    #[serde(default)]
    pub oauth2: MailOauth2,
}
impl Default for MailConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: default_mail_host(),
            port: default_mail_port(),
            secure: true,
            user: String::new(),
            pass: String::new(),
            from: String::new(),
            authType: default_auth_type(),
            mode: default_mail_mode(),
            oauth2: MailOauth2::default(),
        }
    }
}
fn default_mail_host() -> String {
    "smtp.qq.com".to_string()
}
fn default_mail_port() -> u16 {
    465
}
fn default_true() -> bool {
    true
}
fn default_auth_type() -> String {
    "password".to_string()
}
fn default_mail_mode() -> String {
    "smtp".to_string()
}

// 免费版（2026-12）：订阅/试用默认关闭，登录账号即可使用全部功能。
#[derive(Debug, Clone, Deserialize)]
pub struct SubscriptionConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub enforced: bool,
    #[serde(default = "default_trial_days")]
    pub trial_days: i64,
    #[serde(default)]
    pub trial_enabled: bool,
    #[serde(default = "default_plans")]
    pub plans: Vec<PlanSeed>,
}
impl Default for SubscriptionConfig {
    fn default() -> Self {
        Self { enabled: false, enforced: false, trial_days: 7, trial_enabled: false, plans: default_plans() }
    }
}
fn default_trial_days() -> i64 {
    7
}

#[derive(Debug, Clone, Deserialize, Default)]
#[allow(non_snake_case)]
pub struct WechatConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub appId: String,
    #[serde(default)]
    pub mchId: String,
    #[serde(default)]
    pub notifyUrl: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[allow(non_snake_case)]
pub struct AlipayConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub appId: String,
    #[serde(default)]
    pub notifyUrl: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
#[allow(non_snake_case)]
pub struct AfdianConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub campaignId: String,
    #[serde(default)]
    pub campaignUrl: String,
    #[serde(default)]
    pub notifyUrl: String,
    #[serde(default)]
    pub webhookPublicKey: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PaymentConfig {
    #[serde(default = "default_true")]
    pub sandbox: bool,
    #[serde(default = "default_currency")]
    pub currency: String,
    #[serde(default = "default_ttl_minutes")]
    pub order_ttl_minutes: i64,
    #[serde(default)]
    pub wechat: WechatConfig,
    #[serde(default)]
    pub alipay: AlipayConfig,
    #[serde(default)]
    pub afdian: AfdianConfig,
}
impl Default for PaymentConfig {
    fn default() -> Self {
        Self {
            sandbox: true,
            currency: default_currency(),
            order_ttl_minutes: default_ttl_minutes(),
            wechat: WechatConfig::default(),
            alipay: AlipayConfig::default(),
            afdian: AfdianConfig::default(),
        }
    }
}
fn default_currency() -> String {
    "CNY".to_string()
}
fn default_ttl_minutes() -> i64 {
    15
}

#[derive(Debug, Clone, Deserialize)]
pub struct EncConfig {
    #[serde(default = "default_enc_mode")]
    pub mode: String,
}
impl Default for EncConfig {
    fn default() -> Self {
        Self { mode: default_enc_mode() }
    }
}
fn default_enc_mode() -> String {
    "optional".to_string()
}

/// 句柄：只读配置 + 已解析的 JWT 密钥（Never 打印）。
#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    pub host: String,
    pub jwt_secret: String,
    pub public_url: String,
    pub db_path: Option<String>,
    pub admin_email: String,
    pub admin: AdminSeed,
    pub developer: DeveloperSeed,
    pub mail: MailConfig,
    pub subscription: SubscriptionConfig,
    pub payment: PaymentConfig,
    pub enc: EncConfig,
    pub server_root: PathBuf,
    pub assets_dir: PathBuf,
    pub client_log_dir: PathBuf,
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct FileConfig {
    port: Option<u16>,
    listen: Option<String>,
    jwt_secret: Option<String>,
    public_url: Option<String>,
    db_path: Option<String>,
    admin_email: Option<String>,
    admin: AdminSeed,
    developer: DeveloperSeed,
    mail: MailConfig,
    subscription: SubscriptionConfig,
    payment: PaymentConfig,
    enc: EncConfig,
}

/// 默认配置文件路径：`<exe 目录>/config.local.json`
pub fn default_config_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("config.local.json")))
        .unwrap_or_else(|| PathBuf::from("config.local.json"))
}

fn env_truthy(v: &str) -> bool {
    !(v == "0" || v.eq_ignore_ascii_case("false"))
}

pub fn load() -> Config {
    let config_path = std::env::var_os("CONFIG_PATH")
        .or_else(|| std::env::var_os("KUN_SERVER_CONFIG"))
        .map(PathBuf::from)
        .unwrap_or_else(default_config_path);

    let mut file = read_config_file(&config_path);
    let env = std::env::vars().collect::<std::collections::HashMap<_, _>>();
    let get = |k: &str| env.get(k).cloned();

    // —— KUN_SERVER_* 覆盖（先文件，后环境变量）——
    if let Some(v) = get("KUN_SERVER_PORT") {
        if let Ok(n) = v.parse::<u16>() {
            file.port = Some(n);
        }
    }
    if let Some(v) = get("KUN_SERVER_LISTEN") {
        file.listen = Some(v);
    }
    if let Some(v) = get("KUN_SERVER_JWT_SECRET") {
        file.jwt_secret = Some(v);
    }
    if let Some(v) = get("KUN_SERVER_PUBLIC_URL") {
        file.public_url = Some(v);
    }
    if let Some(v) = get("KUN_SERVER_DB_PATH") {
        file.db_path = Some(v);
    }
    if let Some(v) = get("KUN_SERVER_ADMIN_EMAIL") {
        file.admin_email = Some(v);
    }
    if let Some(v) = get("KUN_SERVER_ADMIN_USER") {
        file.admin.username = v;
    }
    if let Some(v) = get("KUN_SERVER_ADMIN_PASS") {
        file.admin.password = v;
    }
    if let Some(v) = get("KUN_SERVER_ADMIN_SYNC") {
        file.admin.sync = env_truthy(&v);
    }
    if let Some(v) = get("KUN_SERVER_DEVELOPER_USER") {
        file.developer.username = v;
    }
    if let Some(v) = get("KUN_SERVER_DEVELOPER_PASS") {
        file.developer.password = v;
    }
    if let Some(v) = get("KUN_SERVER_DEVELOPER_SYNC") {
        file.developer.sync = env_truthy(&v);
    }
    if let Some(v) = get("KUN_SERVER_MAIL_HOST") {
        file.mail.host = v;
    }
    if let Some(v) = get("KUN_SERVER_MAIL_PORT") {
        if let Ok(n) = v.parse::<u16>() {
            file.mail.port = n;
        }
    }
    if let Some(v) = get("KUN_SERVER_MAIL_SECURE") {
        file.mail.secure = env_truthy(&v);
    }
    if let Some(v) = get("KUN_SERVER_MAIL_USER") {
        file.mail.user = v;
    }
    if let Some(v) = get("KUN_SERVER_MAIL_PASS") {
        file.mail.pass = v;
    }
    if let Some(v) = get("KUN_SERVER_MAIL_FROM") {
        file.mail.from = v;
    }
    if let Some(v) = get("KUN_SERVER_MAIL_DISABLE") {
        // KUN_SERVER_MAIL_DISABLE=1/true 才表示禁用（此前条件写反：=0 反而禁用，=1 不生效）。
        if env_truthy(&v) {
            file.mail.enabled = false;
        }
    }
    if let Some(v) = get("KUN_SERVER_MAIL_ENABLE") {
        file.mail.enabled = env_truthy(&v);
    }
    if let Some(v) = get("KUN_SERVER_MAIL_AUTH_TYPE") {
        file.mail.authType = v;
    }
    if let Some(v) = get("KUN_SERVER_MAIL_MODE") {
        file.mail.mode = v;
    }
    if let Some(v) = get("KUN_SERVER_MAIL_OAUTH_CLIENT_ID") {
        file.mail.oauth2.clientId = v;
    }
    if let Some(v) = get("KUN_SERVER_MAIL_OAUTH_CLIENT_SECRET") {
        file.mail.oauth2.clientSecret = v;
    }
    if let Some(v) = get("KUN_SERVER_MAIL_OAUTH_REFRESH_TOKEN") {
        file.mail.oauth2.refreshToken = v;
    }
    if let Some(v) = get("KUN_SERVER_MAIL_OAUTH_TENANT") {
        file.mail.oauth2.tenant = v;
    }
    if let Some(v) = get("KUN_SERVER_SUBSCRIPTION_ENABLED") {
        file.subscription.enabled = env_truthy(&v);
    }
    if let Some(v) = get("KUN_SERVER_SUBSCRIPTION_ENFORCED") {
        file.subscription.enforced = env_truthy(&v);
    }
    if let Some(v) = get("KUN_SERVER_SUBSCRIPTION_TRIAL_DAYS") {
        if let Ok(n) = v.parse::<i64>() {
            file.subscription.trial_days = n;
        }
    }
    if let Some(v) = get("KUN_SERVER_SUBSCRIPTION_TRIAL_ENABLED") {
        file.subscription.trial_enabled = env_truthy(&v);
    }
    if let Some(v) = get("KUN_SERVER_PAYMENT_SANDBOX") {
        file.payment.sandbox = env_truthy(&v);
    }
    if let Some(v) = get("KUN_SERVER_PAYMENT_AFDIAN_ENABLED") {
        file.payment.afdian.enabled = env_truthy(&v);
    }
    if let Some(v) = get("KUN_SERVER_PAYMENT_AFDIAN_CAMPAIGN_ID") {
        file.payment.afdian.campaignId = v;
    }
    if let Some(v) = get("KUN_SERVER_PAYMENT_AFDIAN_CAMPAIGN_URL") {
        file.payment.afdian.campaignUrl = v;
    }
    if let Some(v) = get("KUN_SERVER_PAYMENT_AFDIAN_WEBHOOK_PUBLIC_KEY") {
        file.payment.afdian.webhookPublicKey = v;
    }
    if let Some(v) = get("KUN_SERVER_API_ENC_MODE") {
        file.enc.mode = v.to_lowercase();
    }

    let server_root = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    let assets_dir = std::env::var_os("KUN_SERVER_ASSETS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| server_root.join("assets"));
    let client_log_dir = std::env::var_os("KUN_SERVER_CLIENT_LOG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| server_root.join("client-logs"));

    let (host, port) = resolve_listen(&file);
    let jwt_secret = resolve_jwt_secret(file.jwt_secret.as_deref(), &server_root);
    let public_url = file
        .public_url
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("http://localhost:{}", port));

    let enc_mode = {
        let m = file.enc.mode.trim().to_lowercase();
        if ["off", "optional", "enforce"].contains(&m.as_str()) { m } else { "optional".to_string() }
    };

    // mail 完整性检查（只告警，不泄露内容）
    if file.mail.enabled {
        let oauth = file.mail.authType.eq_ignore_ascii_case("oauth2");
        if oauth {
            if file.mail.user.is_empty() || file.mail.oauth2.clientId.is_empty() || file.mail.oauth2.refreshToken.is_empty() {
                eprintln!("[配置] mail.authType=oauth2 但 mail.user / oauth2.clientId / oauth2.refreshToken 未齐全，发信会失败");
            }
        } else if file.mail.user.is_empty() || file.mail.pass.is_empty() {
            eprintln!("[配置] mail.enabled=true 但 mail.user / mail.pass 未配置，发信会失败；可设 mail.enabled=false 或 KUN_SERVER_MAIL_DISABLE=1");
        }
    }
    if file.admin.password.trim().is_empty() {
        eprintln!("[配置] admin.password 未配置（config.local.json → admin.password 或环境变量 KUN_SERVER_ADMIN_PASS），将跳过管理员账号播种/同步");
    }

    Config {
        port,
        host,
        jwt_secret,
        public_url,
        db_path: file.db_path,
        admin_email: file.admin_email.unwrap_or_default(),
        admin: file.admin,
        developer: file.developer,
        mail: file.mail,
        subscription: file.subscription,
        payment: file.payment,
        enc: EncConfig { mode: enc_mode },
        server_root,
        assets_dir,
        client_log_dir,
    }
}

fn read_config_file(path: &Path) -> FileConfig {
    let Ok(text) = std::fs::read_to_string(path) else {
        return FileConfig::default(); // 文件不存在：走内置默认值
    };
    match serde_json::from_str::<FileConfig>(&text) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[配置] {} 解析失败，已忽略并使用默认配置: {}", path.display(), e);
            FileConfig::default()
        }
    }
}

fn resolve_listen(file: &FileConfig) -> (String, u16) {
    if let Some(listen) = &file.listen {
        if let Some((h, p)) = listen.rsplit_once(':') {
            if let Ok(port) = p.parse::<u16>() {
                return (h.trim_matches(['[', ']']).to_string(), port);
            }
        }
        if let Ok(port) = listen.trim().parse::<u16>() {
            return ("127.0.0.1".to_string(), port);
        }
        eprintln!("[配置] listen 值无法解析（期望 host:port 或端口号），已回落 127.0.0.1:3000");
        return ("127.0.0.1".to_string(), 3000);
    }
    ("127.0.0.1".to_string(), file.port.unwrap_or(3000))
}

/// jwt_secret 缺失时：复用 .runtime/jwt.secret，否则生成并落盘（权限 0600，Unix 生效）。
fn resolve_jwt_secret(file_secret: Option<&str>, server_root: &Path) -> String {
    if let Some(s) = file_secret.map(str::trim).filter(|s| !s.is_empty()) {
        return s.to_string();
    }
    let secret_file = server_root.join(".runtime").join("jwt.secret");
    if let Ok(saved) = std::fs::read_to_string(&secret_file) {
        let saved = saved.trim().to_string();
        if !saved.is_empty() {
            return saved;
        }
    }
    let generated = crate::util::random_hex(32);
    let dir = secret_file.parent().unwrap_or_else(|| Path::new("."));
    match std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&secret_file, &generated)) {
        Ok(()) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&secret_file, std::fs::Permissions::from_mode(0o600));
            }
            eprintln!("[配置] 未配置 jwt_secret，已自动生成并写入 {}（可用 KUN_SERVER_JWT_SECRET 或 config.local.json 覆盖）", secret_file.display());
        }
        Err(e) => {
            eprintln!("[配置] 未配置 jwt_secret 且自动落盘失败（{}），本次运行使用临时密钥（重启后登录态失效）", e);
        }
    }
    generated
}

impl Config {
    pub fn listen_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// 数据库文件路径（相对路径相对二进制目录解析）
    pub fn db_file(&self) -> PathBuf {
        match &self.db_path {
            Some(p) if !p.trim().is_empty() => {
                let p = PathBuf::from(p.trim());
                if p.is_absolute() { p } else { self.server_root.join(p) }
            }
            _ => self.server_root.join("database.sqlite"),
        }
    }
}
