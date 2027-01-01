//! 智能线路选择：优先直连源站（避开部分地区 Cloudflare 绕路 / 限速 / 抽风），
//! 源站不可用时自动回退系统 DNS（Cloudflare）。
//!
//! 背景：kunawa.cn 走 Cloudflare 代理。国内部分运营商到 Cloudflare 边缘节点绕路，
//! 登录（握手 + 登录 2 个往返）要 4–8 秒，下载被压到 100–400 KB/s；而直连源站 IP
//! 仍用同一张 `kunawa.cn` 证书（SNI 不变），同样的请求只要 0.3–1 秒、下载可达数 MB/s。
//!
//! 策略：
//! 1. 启动后在后台并发探测两条线路（GET /api/v2/site/info，2.2s 超时），选更快的；
//! 2. 所有 API / 下载都走选中的线路；失败时自动切到另一条线路并重试一次（本进程记住）；
//! 3. 非 kunawa.cn 的自定义服务器（本地联调 / 内网）不启用直连，行为与旧版一致。

use std::io::Read as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

/// 源站直连 IP。可用环境变量 `KUN_DIRECT_ORIGIN` 覆盖（源站迁移 / 排障用）。
pub const DEFAULT_ORIGIN_IP: &str = "206.187.217.24";

const ROUTE_UNKNOWN: u8 = 0;
const ROUTE_DIRECT: u8 = 1;
const ROUTE_CDN: u8 = 2;

const PROBE_TIMEOUT: Duration = Duration::from_millis(2200);
const PROBE_JOIN_TIMEOUT: Duration = Duration::from_millis(3000);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(4);

static ROUTE: AtomicU8 = AtomicU8::new(ROUTE_UNKNOWN);
static PROBE_SPAWN: OnceLock<()> = OnceLock::new();
static PROBE_GATE: OnceLock<(Mutex<bool>, Condvar)> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Direct,
    Cdn,
}

impl Route {
    fn id(self) -> u8 {
        match self {
            Route::Direct => ROUTE_DIRECT,
            Route::Cdn => ROUTE_CDN,
        }
    }

    fn from_id(id: u8) -> Option<Self> {
        match id {
            ROUTE_DIRECT => Some(Route::Direct),
            ROUTE_CDN => Some(Route::Cdn),
            _ => None,
        }
    }

    fn other(self) -> Self {
        match self {
            Route::Direct => Route::Cdn,
            Route::Cdn => Route::Direct,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Route::Direct => "直连源站",
            Route::Cdn => "Cloudflare 线路",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentKind {
    Api,
    Download,
}

fn gate() -> &'static (Mutex<bool>, Condvar) {
    PROBE_GATE.get_or_init(|| (Mutex::new(false), Condvar::new()))
}

fn finish_probe(route: Route) {
    ROUTE.store(route.id(), Ordering::Relaxed);
    let (lock, cv) = gate();
    if let Ok(mut done) = lock.lock() {
        *done = true;
    }
    cv.notify_all();
}

fn is_kunawa_host(host: &str) -> bool {
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    host == "kunawa.cn" || host == "www.kunawa.cn"
}

fn is_kunawa_base(base: &str) -> bool {
    url::Url::parse(base)
        .ok()
        .and_then(|u| u.host_str().map(is_kunawa_host))
        .unwrap_or(false)
}

fn origin_ip() -> Option<IpAddr> {
    static IP: OnceLock<Option<IpAddr>> = OnceLock::new();
    *IP.get_or_init(|| {
        if let Ok(raw) = std::env::var("KUN_DIRECT_ORIGIN") {
            let raw = raw.trim();
            if let Ok(ip) = raw.parse::<Ipv4Addr>() {
                return Some(IpAddr::V4(ip));
            }
        }
        DEFAULT_ORIGIN_IP.parse::<Ipv4Addr>().ok().map(IpAddr::V4)
    })
}

fn uri_port(uri: &Uri) -> u16 {
    if let Some(port) = uri.port_u16() {
        return port;
    }
    match uri.scheme_str() {
        Some("http") => 80,
        _ => 443,
    }
}

/// 直连线路的解析器：kunawa.cn / www.kunawa.cn 固定解析到源站 IP，其余域名照常走系统 DNS。
#[derive(Debug)]
struct RouteResolver {
    route: Route,
}

impl Resolver for RouteResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        if self.route == Route::Direct
            && uri.host().map(is_kunawa_host).unwrap_or(false)
        {
            if let Some(ip) = origin_ip() {
                let mut addrs = self.empty();
                addrs.push(SocketAddr::new(ip, uri_port(uri)));
                return Ok(addrs);
            }
        }
        DefaultResolver::default().resolve(uri, config, timeout)
    }
}

/// 1.0.26：HTTPS 改用 Windows 原生 TLS（Schannel / 系统证书库），
/// 去掉随包编译的 rustls + ring + webpki-roots，显著减小主程序体积；
/// 证书校验仍走平台验证器（Windows 系统根证书），安全性不降级。
fn tls_config() -> ureq::tls::TlsConfig {
    ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::NativeTls)
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .build()
}

fn build_agent(route: Route, kind: AgentKind) -> ureq::Agent {
    let config = match kind {
        AgentKind::Api => ureq::Agent::config_builder()
            .tls_config(tls_config())
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_global(Some(Duration::from_secs(30)))
            // 4xx/5xx 也返回 Response，交给上层读取 code/message 并分类。
            .http_status_as_error(false)
            .build(),
        AgentKind::Download => ureq::Agent::config_builder()
            .tls_config(tls_config())
            .http_status_as_error(false)
            .timeout_resolve(Some(Duration::from_secs(15)))
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .timeout_recv_body(Some(Duration::from_secs(900)))
            .max_idle_connections_per_host(16)
            .build(),
    };
    ureq::Agent::with_parts(config, DefaultConnector::default(), RouteResolver { route })
}

/// 供其它自建 ureq Agent 的地方（如 miotaV3 查询）复用同一套原生 TLS 配置。
pub fn native_tls_config() -> ureq::tls::TlsConfig {
    tls_config()
}

fn api_agent_for(route: Route) -> &'static ureq::Agent {
    static DIRECT: OnceLock<ureq::Agent> = OnceLock::new();
    static CDN: OnceLock<ureq::Agent> = OnceLock::new();
    match route {
        Route::Direct => DIRECT.get_or_init(|| build_agent(Route::Direct, AgentKind::Api)),
        Route::Cdn => CDN.get_or_init(|| build_agent(Route::Cdn, AgentKind::Api)),
    }
}

fn download_agent_for(route: Route) -> &'static ureq::Agent {
    static DIRECT: OnceLock<ureq::Agent> = OnceLock::new();
    static CDN: OnceLock<ureq::Agent> = OnceLock::new();
    match route {
        Route::Direct => DIRECT.get_or_init(|| build_agent(Route::Direct, AgentKind::Download)),
        Route::Cdn => CDN.get_or_init(|| build_agent(Route::Cdn, AgentKind::Download)),
    }
}

fn agent_for(kind: AgentKind, route: Route) -> &'static ureq::Agent {
    match kind {
        AgentKind::Api => api_agent_for(route),
        AgentKind::Download => download_agent_for(route),
    }
}

/// 选路结果（纯函数，便于单测）：两条都可用选更快的那条，否则选可用的一条，都失败回退 CDN。
pub fn select_route(direct: Option<Duration>, cdn: Option<Duration>) -> Route {
    match (direct, cdn) {
        (Some(d), Some(c)) => {
            if d <= c {
                Route::Direct
            } else {
                Route::Cdn
            }
        }
        (Some(_), None) => Route::Direct,
        (None, Some(_)) => Route::Cdn,
        (None, None) => Route::Cdn,
    }
}

fn probe_one(route: Route, url: &str) -> Option<Duration> {
    let config = ureq::Agent::config_builder()
        .tls_config(tls_config())
        .timeout_connect(Some(PROBE_TIMEOUT))
        .timeout_global(Some(PROBE_TIMEOUT + Duration::from_millis(500)))
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::with_parts(config, DefaultConnector::default(), RouteResolver { route });
    let started = Instant::now();
    let response = agent
        .get(url)
        .header("User-Agent", "KunClient-route-probe")
        .call()
        .ok()?;
    let status = response.status().as_u16();
    let mut sink = Vec::new();
    let _ = response
        .into_body()
        .into_reader()
        .take(64 * 1024)
        .read_to_end(&mut sink);
    if status < 500 {
        Some(started.elapsed())
    } else {
        None
    }
}

fn probe_best(base: &str) -> Route {
    let url = format!("{}/api/v2/site/info", base.trim_end_matches('/'));
    std::thread::scope(|scope| {
        let direct = scope.spawn(|| probe_one(Route::Direct, &url));
        let cdn = scope.spawn(|| probe_one(Route::Cdn, &url));
        let (direct, cdn) = (
            direct.join().unwrap_or(None),
            cdn.join().unwrap_or(None),
        );
        if let Ok(log) = std::env::var("KUN_ROUTE_DEBUG") {
            if log == "1" {
                eprintln!("[route] probe direct={direct:?} cdn={cdn:?}");
            }
        }
        select_route(direct, cdn)
    })
}

/// 启动后台探测（非阻塞，重复调用只生效一次）。
pub fn start_probe() {
    let base = crate::config::client_config::server_url();
    let _ = PROBE_SPAWN.get_or_init(|| {
        if !is_kunawa_base(&base) {
            finish_probe(Route::Cdn);
            return;
        }
        std::thread::spawn(move || {
            let chosen = probe_best(&base);
            if std::env::var("KUN_ROUTE_DEBUG").map(|v| v == "1").unwrap_or(false) {
                eprintln!("[route] chosen={} ({})", chosen.label(), base);
            }
            finish_probe(chosen);
        });
    });
}

/// 等待探测完成（最多约 3 秒）并返回当前线路。
pub fn ensure_probed() -> Route {
    start_probe();
    if let Some(route) = Route::from_id(ROUTE.load(Ordering::Relaxed)) {
        return route;
    }
    let (lock, cv) = gate();
    if let Ok(done) = lock.lock() {
        if !*done {
            let (guard, _) = cv
                .wait_timeout(done, PROBE_JOIN_TIMEOUT)
                .unwrap_or_else(|e| e.into_inner());
            drop(guard);
        }
    }
    Route::from_id(ROUTE.load(Ordering::Relaxed)).unwrap_or(Route::Cdn)
}

/// 当前线路（未探测完会同步等一小会儿）。
pub fn current_route() -> Route {
    match Route::from_id(ROUTE.load(Ordering::Relaxed)) {
        Some(route) => route,
        None => ensure_probed(),
    }
}

/// 供非 ureq 场景（日志 / 诊断）读取线路描述。
pub fn current_route_label() -> &'static str {
    current_route().label()
}

/// 在一个请求上应用当前线路；传输层失败（连不上 / 超时 / 断流）自动换另一条线路重试一次。
///
/// 注意：闭包会被调用两次，必须可重复构造同一个请求（body 用切片 / 可克隆数据）。
pub fn with_agent<T>(
    kind: AgentKind,
    mut op: impl FnMut(&ureq::Agent) -> Result<T, ureq::Error>,
) -> Result<T, ureq::Error> {
    let first = current_route();
    match op(agent_for(kind, first)) {
        Ok(value) => Ok(value),
        Err(_first_err) => {
            let second = first.other();
            let _ = ROUTE.compare_exchange(
                first.id(),
                second.id(),
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
            op(agent_for(kind, second))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Option<Duration> {
        Some(Duration::from_millis(v))
    }

    #[test]
    fn picks_faster_route() {
        assert_eq!(select_route(ms(300), ms(900)), Route::Direct);
        assert_eq!(select_route(ms(900), ms(300)), Route::Cdn);
    }

    #[test]
    fn falls_back_when_one_side_fails() {
        assert_eq!(select_route(ms(500), None), Route::Direct);
        assert_eq!(select_route(None, ms(500)), Route::Cdn);
        assert_eq!(select_route(None, None), Route::Cdn);
    }

    #[test]
    fn origin_hosts_only() {
        assert!(is_kunawa_host("kunawa.cn"));
        assert!(is_kunawa_host("WWW.KUNAWA.CN"));
        assert!(!is_kunawa_host("kunawa.cn.evil.com"));
        assert!(!is_kunawa_host("example.com"));
        assert!(is_kunawa_base("https://kunawa.cn"));
        assert!(is_kunawa_base("https://www.kunawa.cn/"));
        assert!(!is_kunawa_base("http://127.0.0.1:3000"));
    }

    /// 真实网络探针（手动跑）：`cargo test -p kun-app live_route_probe -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_route_probe() {
        let url = "https://kunawa.cn/api/v2/site/info";
        let direct = probe_one(Route::Direct, url);
        let cdn = probe_one(Route::Cdn, url);
        println!("direct={direct:?} cdn={cdn:?} chosen={:?}", select_route(direct, cdn));
    }
}