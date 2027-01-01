//! 环境检测（采集 + 匿名上报）—— 移植自 `kc/security/EnvReportService.cpp`（2026-11-02 版）。
//!
//! 本模块有两层：
//!   ① **契约层**（`EnvReport` / `EnvReportService` / `report_basic*`）：登录态
//!      `/api/v2/client/env/report` 的对外数据口径，只发 OS / 架构 / 版本号；
//!   ② **环境检测系统**（`collect_environment` / `report_anonymous`）：与 C++ 版
//!      逐条对齐的采集 + 匿名上报（`/env/challenge-anon` → `/env/anonymous`），
//!      采集项只有「进程名 / 系统代理注册表 / 根证书 Subject·Issuer」三类。
//!
//! 🔴 PIPL 口径（与 C++ 红线一致）：默认**不检测、不上报**。唯一的产品开关是
//!    设置页「诊断与日志 › 环境检测上报（需显式同意）」= `AppSettings.env_check_enabled`
//!    （默认 false，v4 迁移强制关闭）；`KUN_ENV_REPORT=1` 仅作开发/测试覆盖。
//!    未显式同意时：不读进程 / 注册表 / 证书库，不发任何请求。
//!    即使显式开启，也**不采集**路径、用户名、IP、文件内容、硬件指纹。
//!
//! 误封红线（2026-10-24 线上实测，与 C++ 注释同源）：
//!   · 「系统代理指向 127.0.0.1」**不等于**抓包 —— Clash / v2rayN / SS 都这么干。
//!     所以 `proxy_intercept` 必须**同时**命中抓包工具进程才报（VPN 用户不误伤）。
//!   · 进程名单**整名比较**，不做子串匹配（`ida` 会命中 AIDA64）。
//!   · 客户端只采集、只上报，**不处置**：不封号、不踢人、不改登录态、不影响刷机。
//!   · 环境干净（无信号）或只有弱信号时**不发请求**（匿名通道 10 次/10 分钟/IP）。
//!
//! 签名 / 盐值与服务端 `util.rs` 逐字一致：
//!   key = SHA256(order(seed_store))；sig = hex(HMAC_SHA256(key, nonce + "|" + payload))；
//!   answer = puzzle 运算结果拼 puzzle_salt()。
//!
//! 匿名 payload **手工拼串**（键序固定：build → signals → {signal, detail}），
//! 与服务端验签原文逐字节一致 —— 不要改用 `serde_json::json!` 重排键序。

use serde_json::{json, Value};

use crate::net::{ApiClient, ApiResult};

pub const ENV_REPORT_FLAG: &str = "KUN_ENV_REPORT";

pub fn enabled() -> bool {
    std::env::var(ENV_REPORT_FLAG).map(|v| v == "1").unwrap_or(false)
}

// ───────────────────── 服务端同款签名 / 盐值 ─────────────────────

pub const ENV_REPORT_SEED_STORE: [&str; 8] =
    ["t-En", "ort-", "KunC", "-Sig", "lien", "2027", "nKey", "vRep"];
pub const ENV_REPORT_SEED_ORDER: [usize; 8] = [2, 4, 0, 7, 1, 5, 3, 6];

pub fn env_report_key() -> [u8; 32] {
    let seed: String = ENV_REPORT_SEED_ORDER.iter().map(|&i| ENV_REPORT_SEED_STORE[i]).collect();
    crate::crypto::sha256(seed.as_bytes())
}

/// hex(HMAC_SHA256(key, nonce + "|" + payload))，与服务端 `util::env_sign` 一致。
pub fn env_sign(nonce: &str, body: &str) -> String {
    let data = format!("{}|{}", nonce, body);
    hex::encode(crate::crypto::hmac_sha256(&env_report_key(), data.as_bytes()))
}

pub const ENV_PUZZLE_SALT_STORE: [&str; 7] = ["-En", "reh", "Kun", "-Fi", "v20", "ose", "27"];
pub const ENV_PUZZLE_SALT_ORDER: [usize; 7] = [2, 3, 1, 5, 0, 4, 6];

pub fn puzzle_salt() -> String {
    ENV_PUZZLE_SALT_ORDER.iter().map(|&i| ENV_PUZZLE_SALT_STORE[i]).collect()
}

/// 解 `"a + b"` / `"a - b"` / `"a * b"`，返回服务端期望的 `结果 + puzzle_salt()`。
pub fn solve_puzzle(puzzle: &str) -> Option<String> {
    let parts: Vec<&str> = puzzle.split_whitespace().collect();
    if parts.len() != 3 {
        return None;
    }
    let a = parts[0].parse::<i64>().ok()?;
    let b = parts[2].parse::<i64>().ok()?;
    let result = match parts[1] {
        "+" => a.checked_add(b)?,
        "-" => a.checked_sub(b)?,
        "*" => a.checked_mul(b)?,
        _ => return None,
    };
    Some(format!("{}{}", result, puzzle_salt()))
}

// ═══════════════════ 环境检测系统：名单 / 采集 / 协议 ═══════════════════
//
// 与 kc/security/EnvReportService.cpp 逐段对齐（常量、判据、文案、边界）。
// 名单纪律（每一条都关系到会不会误封用户）：
//   1. 只放**具体进程名**，一律小写、整名比较（不做子串匹配）；
//   2. 抓包类绝不与逆向类重叠；
//   3. 宁缺毋滥：不确定的一律不加。

/// 抓包 / 中间人工具进程名（→ intercept_tool）。
///
/// 也是 proxy_intercept 的**前置条件**：只有命中这里的进程在跑，才允许报
/// 「系统代理指向本机」。
pub const INTERCEPT_TOOLS: [&str; 30] = [
    // HTTPS 抓包三巨头
    "fiddler.exe", "fiddlereverywhere.exe", "charles.exe", "charlesproxy.exe",
    "wireshark.exe", "tshark.exe", "dumpcap.exe",
    // 命令行 / 自建代理
    "mitmproxy.exe", "mitmdump.exe", "mitmweb.exe",
    "proxifier.exe", "proxyman.exe", "reqable.exe", "whistle.exe", "anyproxy.exe",
    // 安全测试
    "burpsuite.exe", "burp.exe", "tcpdump.exe", "ettercap.exe", "bettercap.exe",
    // Windows 抓包 / 嗅探
    "netmon.exe", "microsoftnetworkmonitor.exe", "httpdebugger.exe",
    "smartsniff.exe", "networkminer.exe", "packetmon.exe", "netsniffer.exe",
    "sniffpass.exe", "justniffer.exe", "intercepter-ng.exe",
];

/// 逆向 / 内存 / PE 分析工具进程名（→ known_tool，服务端单条只记录不计数）。
pub const KNOWN_TOOLS: [&str; 17] = [
    "x64dbg.exe", "x32dbg.exe", "x96dbg.exe",
    "ida.exe", "ida64.exe", "idaq.exe", "idaq64.exe", "idag.exe", "idag64.exe",
    "frida.exe", "frida-server.exe", "frida-helper.exe",
    "cheatengine.exe", "cheatengine-x86_64.exe", "cheatengine-i386.exe",
    "processhacker.exe", "systeminformer.exe",
];

/// 中间人根证书的特征词（小写，匹配证书 Subject / Issuer）。
pub const MITM_CA_MARKERS: [&str; 15] = [
    "mitmproxy", "charles", "fiddler", "do_not_trust", "do not trust",
    "portswigger", "burp", "httptoolkit", "http toolkit", "anyproxy",
    "whistle", "reqable", "proxyman", "opensslproxy", "caido",
];

/// 中间人工具常用端口。**只用于 detail 文案，不单独作为命中条件** ——
/// 8080 / 3128 同时也是公司代理的默认端口，单看端口必然误伤。
pub const MITM_PORTS: [i32; 11] = [8888, 8889, 8080, 8081, 9090, 3128, 8000, 1080, 9000, 888, 7777];

/// 信号名（与服务端 `envguard::signal_level` 的键逐字一致）。
pub const SIGNAL_INTERCEPT_TOOL: &str = "intercept_tool";
pub const SIGNAL_PROXY_INTERCEPT: &str = "proxy_intercept";
pub const SIGNAL_ROOT_CA_INJECTED: &str = "root_ca_injected";
pub const SIGNAL_KNOWN_TOOL: &str = "known_tool";

/// 一条环境信号。`signal` 必须与服务端 ENV_SIGNAL_LEVEL 的键逐字一致，
/// 否则服务端会当未知信号降级成 low（只记录）—— 这条检测就白做了。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvSignal {
    pub signal: String,
    pub detail: String,
}

impl EnvSignal {
    pub fn new(signal: impl Into<String>, detail: impl Into<String>) -> Self {
        Self { signal: signal.into(), detail: detail.into() }
    }
}

/// 一次上报的结果。**只用于展示 / 写日志**，任何分支都不影响刷机流程。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvReportResult {
    /// 上报动作本身是否完成（拿到服务端 200）。false 不代表有安全问题，
    /// 只代表「这次没报上去」—— 网络不通 / 环境干净 / 限流都是正常情况。
    pub reported: bool,
    /// 本次采集到的信号条数（0 = 环境干净，不会发请求）。
    pub signal_count: usize,
    /// 服务端明确拒收的原因（accepted=false 时的 reason，如 nonce_invalid）。
    pub reason: String,
    /// 没上报成功时的中文原因（给设置页 / 操作日志看，不弹窗、不打扰用户）。
    pub skip_reason: String,
}

impl EnvReportResult {
    pub fn ok(&self) -> bool {
        self.reported
    }
}

/// 显式同意总开关：设置项 `envCheckEnabled`（默认关，v4 迁移强制关）或
/// 开发/测试覆盖 `KUN_ENV_REPORT=1`。未同意时**不检测、不上报**。
pub fn consent(settings_flag: bool) -> bool {
    settings_flag || enabled()
}

/// 读持久化设置判定是否允许环境检测（启动驱动 / 手动上报入口用）。
pub fn detection_enabled() -> bool {
    consent(crate::config::settings::AppSettings::load().env_check_enabled)
}

/// 客户端认可的信号名白名单（与服务端 ENV_SIGNAL_LEVEL 的键同步）。
pub fn known_signals() -> [&'static str; 16] {
    [
        // 本模块会产生
        SIGNAL_INTERCEPT_TOOL,
        SIGNAL_PROXY_INTERCEPT,
        SIGNAL_ROOT_CA_INJECTED,
        SIGNAL_KNOWN_TOOL,
        // 服务端定义、本模块**刻意不产生**
        "integrity_fail",
        "inline_hook",
        "injected_module",
        "debug_bypassed",
        "debugger",
        "vm",
        "suspicious_module",
        "remote_session",
        "multi_instance",
        "challenge_fail",
        "nonce_invalid",
        "bad_hmac",
    ]
}

/// 是否值得上报：只数服务端分级为 mid/high 的那几条。
/// 环境干净 / 只有弱信号时**不发请求**（匿名通道 10 次/10 分钟/IP）。
pub fn has_reportable_signal(signals: &[EnvSignal]) -> bool {
    const REPORTABLE: [&str; 8] = [
        SIGNAL_INTERCEPT_TOOL,
        SIGNAL_PROXY_INTERCEPT,
        SIGNAL_ROOT_CA_INJECTED,
        SIGNAL_KNOWN_TOOL,
        "integrity_fail",
        "inline_hook",
        "injected_module",
        "debug_bypassed",
    ];
    signals.iter().any(|s| REPORTABLE.contains(&s.signal.as_str()))
}

// ───────────────────── 采集：进程名 ─────────────────────

/// 进程名快照（小写，仅 basename）。失败返回空表 —— 按「没查到」处理。
///
/// 只拿**名字**，不拿路径、不拿命令行：判据只需要「这个进程在不在」，
/// 拿路径属于扩大采集面（路径里可能带用户名）。
#[cfg(windows)]
pub fn running_process_names() -> Vec<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };

    let mut names = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return names;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
                if !name.is_empty() {
                    names.push(name);
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    names
}

/// 非 Windows 暂不采集进程名（返回空表，按「没查到」处理）。
#[cfg(not(windows))]
pub fn running_process_names() -> Vec<String> {
    Vec::new()
}

/// 名单里有没有进程在跑。返回命中的那个进程名（用于 detail），没有返回 None。
/// **整名比较**（不是 contains）：见名单纪律。
pub fn match_process(running: &[String], list: &[&str]) -> Option<String> {
    for needle in list {
        if running.iter().any(|name| name == needle) {
            return Some((*needle).to_string());
        }
    }
    None
}

// ───────────────────── 采集：系统代理 ─────────────────────

/// 解析后的代理端点。`raw` 保留原片段（trim 后），用于 detail 文案。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyEndpoint {
    pub raw: String,
    pub host: String,
    pub port: i32,
}

/// 从代理串里取 (host, port)。支持 "127.0.0.1:8888" 与
/// "http=127.0.0.1:8888;https=127.0.0.1:8888" 两种形态（按 `;` 分好的单段）。
pub fn parse_proxy_endpoint(raw: &str) -> Option<ProxyEndpoint> {
    let original = raw.trim();
    if original.is_empty() {
        return None;
    }
    let mut seg = original;
    if let Some(eq) = seg.find('=') {
        seg = seg[eq + 1..].trim(); // 丢掉 "http=" 这类协议前缀
    }
    if seg.is_empty() {
        return None;
    }
    if let Some(pos) = seg.find("//") {
        seg = &seg[pos + 2..]; // 去 "http://"
    }
    // 用 rfind：IPv6 字面量（[::1]:8888）里也带冒号。
    let colon = seg.rfind(':');
    let (host_raw, port) = match colon {
        Some(idx) if idx > 0 => {
            let port = seg[idx + 1..].trim().parse::<i32>().unwrap_or(0);
            (&seg[..idx], port)
        }
        _ => (seg, 0),
    };
    let host = host_raw
        .trim()
        .chars()
        .filter(|c| *c != '[' && *c != ']')
        .collect::<String>()
        .to_lowercase();
    if host.is_empty() {
        return None;
    }
    Some(ProxyEndpoint { raw: original.to_string(), host, port })
}

/// 是否「指向本机」。
pub fn is_loopback_host(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1" | "0.0.0.0")
}

/// 系统代理指向本机 → `proxy_intercept` 信号。
///
/// 🔴🔴 这是整个模块最重要的一条判据（红线）：
///    「系统代理指向 127.0.0.1」**不等于**抓包。Clash(7897) / v2rayN(10808) / SS
///    这类正常 VPN 客户端**全都这么干** —— 2026-10-24 线上实测 7 天里 4 个用户
///    被记 mid、1 个被自动封 3 天，全部是 VPN 用户。
///    所以：`intercept_hit`（抓包工具进程名）为 None 时**一律不报**。
///    端口落在 MITM_PORTS 只写进 detail 供人工复核，不参与命中判定。
pub fn proxy_intercept_signal(proxy_server: &str, intercept_hit: Option<&str>) -> Option<EnvSignal> {
    let hit = intercept_hit?;
    for part in proxy_server.split(';') {
        let Some(endpoint) = parse_proxy_endpoint(part) else {
            continue;
        };
        if !is_loopback_host(&endpoint.host) {
            continue;
        }
        let mut detail = format!(
            "系统代理指向本机（{}），且抓包工具 {} 正在运行",
            endpoint.raw, hit
        );
        if endpoint.port > 0 && MITM_PORTS.contains(&endpoint.port) {
            detail.push_str("（端口也是中间人常用端口）");
        }
        return Some(EnvSignal::new(SIGNAL_PROXY_INTERCEPT, detail));
    }
    None
}

/// 读注册表里的系统代理设置（WinINET）。返回 `None` = 没开代理 / 读不到。
/// 输出 `(ProxyEnable, ProxyServer 原串)`。
#[cfg(windows)]
fn read_proxy_setting() -> Option<(bool, String)> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE,
        REG_DWORD, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let subkey = wide(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    let mut key: HKEY = std::ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) != 0 {
            return None;
        }
        let mut enabled: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let mut value_type: REG_VALUE_TYPE = 0;
        let name_enable = wide("ProxyEnable");
        let read_enable = RegQueryValueExW(
            key,
            name_enable.as_ptr(),
            std::ptr::null(),
            &mut value_type,
            (&mut enabled as *mut u32).cast::<u8>(),
            &mut size,
        ) == 0
            && value_type == REG_DWORD;

        if !read_enable {
            RegCloseKey(key);
            return None;
        }

        let mut server = String::new();
        let mut buf = [0u16; 2048];
        let mut bytes = ((buf.len() - 1) * std::mem::size_of::<u16>()) as u32;
        let mut s_type: REG_VALUE_TYPE = 0;
        let name_server = wide("ProxyServer");
        let read_server = RegQueryValueExW(
            key,
            name_server.as_ptr(),
            std::ptr::null(),
            &mut s_type,
            buf.as_mut_ptr().cast::<u8>(),
            &mut bytes,
        ) == 0
            && (s_type == REG_SZ || s_type == REG_EXPAND_SZ);
        if read_server {
            let units = ((bytes as usize) / std::mem::size_of::<u16>()).min(buf.len());
            let end = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
            server = String::from_utf16_lossy(&buf[..end]).trim().to_string();
        }
        RegCloseKey(key);
        Some((enabled != 0, server))
    }
}

// ───────────────────── 采集：信任库里的中间人根证书 ─────────────────────

/// 证书 Subject / Issuer 命中中间人 CA 特征词 → detail 文案；没命中返回 None。
///
/// 🔴 这是整套中间人判据里**最硬**的一条：要解 HTTPS，必须把工具的 CA 装进
///    系统信任库。只读 Subject / Issuer 做子串匹配，**不读私钥、不做任何写入**。
pub fn ca_marker_detail(subject: &str, issuer: &str) -> Option<String> {
    let text = format!("{} {}", subject, issuer).to_lowercase();
    for marker in MITM_CA_MARKERS {
        if !text.contains(marker) {
            continue;
        }
        // 截断：服务端 detail 会截到 200，这里先收到 80 左右，
        // 免得把一长串 RDN 塞进 payload（payload 总量还有 4000 上限）。
        let mut shown = subject.trim().to_string();
        if shown.is_empty() {
            shown = issuer.trim().to_string();
        }
        if shown.chars().count() > 80 {
            shown = shown.chars().take(80).collect();
        }
        return Some(format!("信任库存在中间人根证书（{}）: {}", marker, shown));
    }
    None
}

/// 枚举 Root 证书存储（CurrentUser + LocalMachine），匹配中间人 CA 特征词。
/// 权限不足 / 存储不存在一律当「没查到」，绝不抛错。
#[cfg(windows)]
fn mitm_root_ca_hit() -> Option<String> {
    use windows_sys::Win32::Security::Cryptography::{
        CertCloseStore, CertEnumCertificatesInStore, CertFreeCertificateContext, CertGetNameStringW,
        CertOpenStore, CERT_CONTEXT, CERT_NAME_ISSUER_FLAG, CERT_NAME_SIMPLE_DISPLAY_TYPE,
        CERT_STORE_OPEN_EXISTING_FLAG, CERT_STORE_PROV_SYSTEM_W, CERT_STORE_READONLY_FLAG,
        CERT_SYSTEM_STORE_CURRENT_USER, CERT_SYSTEM_STORE_LOCAL_MACHINE, HCERTSTORE,
    };

    fn cert_name(ctx: *const CERT_CONTEXT, name_type: u32, flags: u32) -> String {
        unsafe {
            let needed = CertGetNameStringW(ctx, name_type, flags, std::ptr::null(), std::ptr::null_mut(), 0);
            if needed <= 1 {
                return String::new();
            }
            let mut buf = vec![0u16; needed as usize];
            let written = CertGetNameStringW(ctx, name_type, flags, std::ptr::null(), buf.as_mut_ptr(), needed);
            if written <= 1 {
                return String::new();
            }
            let units = (written as usize).min(buf.len());
            let end = buf[..units].iter().position(|&c| c == 0).unwrap_or(units);
            String::from_utf16_lossy(&buf[..end])
        }
    }

    let store_name: Vec<u16> = "ROOT".encode_utf16().chain(std::iter::once(0)).collect();
    let locations = [CERT_SYSTEM_STORE_CURRENT_USER, CERT_SYSTEM_STORE_LOCAL_MACHINE];
    for location in locations {
        let store: HCERTSTORE = unsafe {
            CertOpenStore(
                CERT_STORE_PROV_SYSTEM_W,
                0,
                0,
                location | CERT_STORE_READONLY_FLAG | CERT_STORE_OPEN_EXISTING_FLAG,
                store_name.as_ptr().cast(),
            )
        };
        if store.is_null() {
            continue; // 权限不足 / 存储不存在 —— 跳过，不是错误
        }
        let mut ctx: *const CERT_CONTEXT = std::ptr::null();
        loop {
            ctx = unsafe { CertEnumCertificatesInStore(store, ctx) };
            if ctx.is_null() {
                break;
            }
            let subject = cert_name(ctx, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0);
            let issuer = cert_name(ctx, CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_NAME_ISSUER_FLAG);
            if let Some(detail) = ca_marker_detail(&subject, &issuer) {
                unsafe {
                    CertFreeCertificateContext(ctx);
                    CertCloseStore(store, 0);
                }
                return Some(detail);
            }
        }
        unsafe { CertCloseStore(store, 0) };
    }
    None
}

// ───────────────────── 采集入口 ─────────────────────

/// 采集当前环境信号（纯本地，不联网，不抛错；每步失败都降级为「没查到」）。
///
/// 只读进程名 / 注册表代理项 / 证书 Subject·Issuer，**不读文件内容、不读密码、
/// 不读浏览记录、不传用户名**。返回的 signal 全部在 [`known_signals`] 白名单里。
pub fn collect_environment() -> Vec<EnvSignal> {
    let mut list = Vec::new();

    // 进程快照只取一次，两个名单共用。
    let running = running_process_names();

    // ── MID：抓包 / 中间人工具进程 ──
    let intercept_hit = match_process(&running, &INTERCEPT_TOOLS);
    if let Some(hit) = &intercept_hit {
        list.push(EnvSignal::new(
            SIGNAL_INTERCEPT_TOOL,
            format!("抓包/中间人工具进程: {}", hit),
        ));
    }

    // ── MID：系统代理被指向本机（前置条件：抓包工具进程在跑） ──
    #[cfg(windows)]
    if let Some((enabled, server)) = read_proxy_setting() {
        if enabled && !server.is_empty() {
            if let Some(sig) = proxy_intercept_signal(&server, intercept_hit.as_deref()) {
                list.push(sig);
            }
        }
    }

    // ── MID：信任库里的中间人根证书（不依赖其它信号） ──
    #[cfg(windows)]
    if let Some(detail) = mitm_root_ca_hit() {
        list.push(EnvSignal::new(SIGNAL_ROOT_CA_INJECTED, detail));
    }

    // ── MID：逆向 / 内存分析工具进程（服务端单条只记录） ──
    if let Some(hit) = match_process(&running, &KNOWN_TOOLS) {
        list.push(EnvSignal::new(SIGNAL_KNOWN_TOOL, format!("进程: {}", hit)));
    }

    list
}

/// 把信号列表转成给人看的多行文本（设置页「环境检测」输出）。
pub fn describe_signals(signals: &[EnvSignal]) -> String {
    if signals.is_empty() {
        return "未发现风险信号（环境正常）".to_string();
    }
    signals
        .iter()
        .map(|s| format!("· {}：{}", s.signal, s.detail))
        .collect::<Vec<_>>()
        .join("\n")
}

/// 与 C++ `EnvCheckDriver::resultSummary` 同口径的一行摘要（写操作日志用）。
pub fn summary_line(why: &str, signal_count: usize, result: &EnvReportResult) -> String {
    if result.reported {
        return format!("环境检测（{}）：信号 {} 条，已上报", why, signal_count);
    }
    if result.skip_reason.contains("环境正常") {
        return format!("环境检测（{}）：未发现风险信号，未上报", why);
    }
    let detail = if result.reason.is_empty() { &result.skip_reason } else { &result.reason };
    format!("环境检测（{}）：上报未完成（{}）", why, detail)
}

// ───────────────────── 协议层：匿名 payload / 签名 ─────────────────────

/// JSON 字符串转义（与 C++ `EnvReportService::buildPayload` 的 escape 逐条一致）。
fn escape_payload_field(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\r' => {}
            '\n' | '\t' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

/// 拼匿名 payload **原文**（键序固定：build → signals；项内固定 signal → detail）。
///
/// 🔴 服务端拿这串**原文**验签（不是重新 stringify 再验），所以不能改用
///    `serde_json` 序列化（哈希表键序不保证）。
pub fn build_payload(build: &str, signals: &[EnvSignal]) -> String {
    let mut json = format!("{{\"build\":\"{}\",\"signals\":[", escape_payload_field(build));
    for (i, sig) in signals.iter().enumerate() {
        if i > 0 {
            json.push(',');
        }
        json.push_str("{\"signal\":\"");
        json.push_str(&escape_payload_field(&sig.signal));
        json.push_str("\",\"detail\":\"");
        json.push_str(&escape_payload_field(&sig.detail));
        json.push_str("\"}");
    }
    json.push_str("]}");
    json
}

/// sig = hex(HMAC-SHA256(key, nonce + "|" + payload))。返回空串表示失败
/// （调用方据此**放弃上报**，绝不发半成品 sig —— 服务端会判 bad_hmac）。
pub fn sign_payload(nonce: &str, payload: &str) -> String {
    let sig = env_sign(nonce, payload);
    if sig.len() == 64 { sig } else { String::new() }
}

// ───────────────────── 匿名上报 ─────────────────────

/// 匿名上报一次（免登录，先握手拿签名会话）。只报 mid/high 级信号：
/// 环境干净或只有弱信号时**不发请求**；失败一律静默（只写 skip_reason），
/// 不重试、不弹窗；处置权完全在服务端，本函数不做任何本地处置。
///
/// 调用方必须先确认显式同意（[`detection_enabled`] / [`consent`]）。
pub fn report_anonymous(signals: &[EnvSignal]) -> EnvReportResult {
    report_anonymous_with(
        signals,
        env!("CARGO_PKG_VERSION"),
        &crate::config::client_config::server_url(),
    )
}

/// 可注入 build / base_url 的版本（单测用）。
pub fn report_anonymous_with(signals: &[EnvSignal], build: &str, base_url: &str) -> EnvReportResult {
    let mut result = EnvReportResult { signal_count: signals.len(), ..Default::default() };

    if signals.is_empty() {
        result.skip_reason = "环境正常，无需上报".to_string();
        return result;
    }
    if !has_reportable_signal(signals) {
        result.skip_reason = "只有弱信号，按约定不上报".to_string();
        return result;
    }

    // ⓪ 匿名端点也在 SIG_REQUIRED_PATHS 里（「匿名」= 不需要登录，不是不需要签名），
    //    必须先握手拿 sid/secret。
    let mut api = ApiClient::new(base_url);
    if !api.signed_in() && api.handshake().is_err() {
        result.skip_reason = "握手失败，本次跳过".to_string();
        return result;
    }

    // ① 取一次性 nonce + 防伪题（按 IP 绑定）
    let challenge = api.post_json("/api/v2/client/env/challenge-anon", b"{}");
    if !challenge.ok {
        result.skip_reason = if challenge.status == 429 {
            "服务端限流，本次跳过".to_string()
        } else {
            "取校验题失败，本次跳过".to_string()
        };
        return result;
    }
    let doc = challenge.body_json().unwrap_or(Value::Null);
    let data = doc.get("data").cloned().unwrap_or(Value::Null);
    let nonce = data.get("nonce").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let puzzle = data.get("puzzle").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if nonce.is_empty() {
        result.skip_reason = "服务端未下发 nonce".to_string();
        return result;
    }

    // ② 解防伪题：算不出来就不带 answer 字段（服务端对空 answer 不判 challenge_fail；
    //    匿名路径下答错是 high → 封 IP，宁可不答也绝不乱答）。
    let answer = solve_puzzle(&puzzle);

    // ③ 拼 payload + 签名
    let payload = build_payload(build, signals);
    if payload.len() > 4000 {
        result.skip_reason = "上报内容过长，本次跳过".to_string();
        return result;
    }
    let sig = sign_payload(&nonce, &payload);
    if sig.is_empty() {
        result.skip_reason = "本地签名失败，本次跳过".to_string();
        return result;
    }

    // ④ 发送
    let mut body = json!({ "nonce": nonce, "payload": payload, "sig": sig });
    if let Some(answer) = answer {
        if answer.is_empty() {
            // 与「老客户端不发 answer」同一口径
        } else if let Some(obj) = body.as_object_mut() {
            obj.insert("answer".to_string(), Value::String(answer));
        }
    }
    let body_bytes = serde_json::to_vec(&body).unwrap_or_default();
    let res = api.post_json("/api/v2/client/env/anonymous", &body_bytes);
    if !res.ok {
        result.skip_reason = if res.status == 429 {
            "服务端限流，本次跳过".to_string()
        } else {
            "上报未成功，本次跳过".to_string()
        };
        return result;
    }
    let doc = res.body_json().unwrap_or(Value::Null);
    let data = doc.get("data").cloned().unwrap_or(Value::Null);
    result.reported = true;
    // accepted=false 时 reason 只有 nonce_invalid 一种（重放/过期）。只记录原因，不做处置。
    if !data.get("accepted").and_then(Value::as_bool).unwrap_or(false) {
        result.reason = data.get("reason").and_then(Value::as_str).unwrap_or("").to_string();
    }
    result
}

// ───────────────────── 上报数据结构 ─────────────────────

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvReport {
    /// 挑战 nonce（来自 /api/v2/client/env/challenge）；保留字段供调用方显式指定。
    pub nonce: String,
    /// 等级：info / warn / high（C++ level 口径）
    pub level: String,
    /// 信号名（如 multi_instance / debugger / emulator）
    pub signal: String,
    /// 人类可读详情（调用方提供；不得塞入密码/令牌/身份证等敏感信息）
    pub detail: String,
    /// 客户端构建号
    pub build: String,
}

impl EnvReport {
    /// 组包（旧口径，含 nonce）：字段白名单，绝不自动补 IP / 用户名 / 路径等敏感字段。
    pub fn to_json(&self) -> Value {
        json!({
            "nonce": self.nonce,
            "level": self.level,
            "signal": self.signal,
            "detail": self.detail.chars().take(2000).collect::<String>(),
            "build": self.build,
            "v": 1,
        })
    }

    /// 上报 payload：与服务端白名单一致，不含 nonce（nonce 单独放在外层并参与签名）。
    pub fn to_json_without_nonce(&self) -> Value {
        json!({
            "level": self.level,
            "signal": self.signal,
            "detail": self.detail.chars().take(2000).collect::<String>(),
            "build": self.build,
            "v": 1,
        })
    }

    pub fn valid(&self) -> bool {
        !self.nonce.is_empty() && !self.signal.is_empty() && !self.level.is_empty()
    }
}

/// 传输抽象：默认不提供挑战获取能力，保持旧实现可编译；真实实现见 [`ApiEnvReportTransport`]。
pub trait EnvReportTransport {
    fn post(&mut self, path: &str, body: &Value) -> ApiResult;

    /// 返回 `(nonce, puzzle)`；默认 None = 无法获取挑战时不上报（失败关闭）。
    fn fetch_challenge(&mut self, anonymous: bool) -> Option<(String, String)> {
        let _ = anonymous;
        None
    }
}

/// 显式开启后允许采集的**非敏感**环境信息（不采集路径、用户名、IP、进程/硬件指纹）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BasicEnvironment {
    pub os: String,
    pub arch: String,
    pub app_version: String,
}

impl BasicEnvironment {
    pub fn to_detail(&self) -> String {
        format!("os={} arch={} app={}", self.os, self.arch, self.app_version)
    }
}

/// 只在显式调用时执行；本函数自身不检查开关（由调用方按 enabled() 决策）。
pub fn collect_basic_environment(app_version: &str) -> BasicEnvironment {
    BasicEnvironment {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        app_version: app_version.to_string(),
    }
}

pub struct EnvReportService<T: EnvReportTransport> {
    transport: T,
}

impl<T: EnvReportTransport> EnvReportService<T> {
    pub fn new(transport: T) -> Self {
        Self { transport }
    }

    /// 显式上报：开关关闭 / 字段不全 / 取不到挑战 → 返回 false 且**不发包**。
    pub fn report(&mut self, report: &EnvReport) -> bool {
        if !enabled() || !report_complete(report) {
            return false;
        }
        let Some((nonce, puzzle)) = self.transport.fetch_challenge(false) else {
            return false;
        };
        self.report_with_challenge(report, &nonce, &puzzle)
    }

    /// 已持有挑战时直接上报（供 `report_basic` 复用同一次挑战）。
    pub fn report_with_challenge(&mut self, report: &EnvReport, nonce: &str, puzzle: &str) -> bool {
        if !enabled() || !report_complete(report) || nonce.is_empty() {
            return false;
        }
        let payload = serde_json::to_string(&report.to_json_without_nonce()).unwrap_or_default();
        if payload.is_empty() {
            return false;
        }
        let body = json!({
            "nonce": nonce,
            "payload": payload,
            "sig": env_sign(nonce, &payload),
            "answer": solve_puzzle(puzzle).unwrap_or_default(),
        });
        self.transport.post("/api/v2/client/env/report", &body).ok
    }

    /// 匿名挑战应答（不携带登录态）。nonce 为空时不发包。
    pub fn answer_anonymous_challenge(&mut self, nonce: &str, answer: &str) -> bool {
        if !enabled() || nonce.is_empty() || answer.is_empty() {
            return false;
        }
        let res = self.transport.post(
            "/api/v2/client/env/anonymous",
            &json!({ "nonce": nonce, "answer": answer }),
        );
        res.ok
    }
}

fn report_complete(report: &EnvReport) -> bool {
    !report.level.is_empty()
        && !report.signal.is_empty()
        && !report.detail.is_empty()
        && !report.build.is_empty()
}

/// 真实 HTTP 传输：包装 [`ApiClient`]，复用握手签名 / 登录态。
pub struct ApiEnvReportTransport {
    client: ApiClient,
}

impl ApiEnvReportTransport {
    pub fn new(base_url: &str) -> Self {
        Self { client: ApiClient::new(base_url) }
    }

    pub fn with_client(client: ApiClient) -> Self {
        Self { client }
    }

    /// `token` 可以是裸 token，也可以是完整的 `Bearer ...` 值。
    pub fn set_auth_token(&mut self, token: &str) {
        let token = token.trim();
        if token.is_empty() {
            return;
        }
        if token.get(..7).map(|p| p.eq_ignore_ascii_case("Bearer ")).unwrap_or(false) {
            self.client.set_auth_token(token);
        } else {
            self.client.set_auth_token(&format!("Bearer {}", token));
        }
    }

    pub fn client(&self) -> &ApiClient {
        &self.client
    }

    pub fn client_mut(&mut self) -> &mut ApiClient {
        &mut self.client
    }
}

impl EnvReportTransport for ApiEnvReportTransport {
    fn post(&mut self, path: &str, body: &Value) -> ApiResult {
        // env/challenge、env/report 都在服务端 SIG_REQUIRED_PATHS 中，必须先握手拿 sid/secret。
        if !self.client.signed_in() {
            if let Err(e) = self.client.handshake() {
                return ApiResult { error: e.to_string(), ..Default::default() };
            }
        }
        let bytes = serde_json::to_vec(body).unwrap_or_default();
        self.client.post_json(path, &bytes)
    }

    fn fetch_challenge(&mut self, anonymous: bool) -> Option<(String, String)> {
        if !self.client.signed_in() && self.client.handshake().is_err() {
            return None;
        }
        let path = if anonymous {
            "/api/v2/client/env/challenge-anon"
        } else {
            "/api/v2/client/env/challenge"
        };
        let result = self.client.post_json(path, b"{}");
        if !result.ok {
            return None;
        }
        let doc = result.body_json()?;
        let data = doc.get("data")?;
        let nonce = data.get("nonce")?.as_str()?.trim().to_string();
        let puzzle = data.get("puzzle")?.as_str()?.trim().to_string();
        if nonce.is_empty() || puzzle.is_empty() {
            return None;
        }
        Some((nonce, puzzle))
    }
}

/// 显式开启后的最小上报：只发 OS / 架构 / 版本号，不采集路径、用户、IP、进程或硬件指纹。
pub fn report_basic(app_version: &str) -> bool {
    report_basic_with_token(app_version, None)
}

/// 带登录态的版本：env/challenge 与 env/report 在服务端都要求 JWT，
/// 未登录时会走匿名挑战（不同接口），这里由调用方决定是否传入 token。
pub fn report_basic_with_token(app_version: &str, auth_token: Option<&str>) -> bool {
    if !enabled() {
        return false;
    }
    let mut transport = ApiEnvReportTransport::new(&crate::config::client_config::server_url());
    if let Some(token) = auth_token {
        transport.set_auth_token(token);
    }
    let Some((nonce, puzzle)) = transport.fetch_challenge(false) else {
        return false;
    };
    let detail = collect_basic_environment(app_version).to_detail();
    let report = EnvReport {
        nonce: nonce.clone(),
        level: "info".to_string(),
        signal: "client_environment".to_string(),
        detail,
        build: app_version.to_string(),
    };
    let mut service = EnvReportService::new(transport);
    service.report_with_challenge(&report, &nonce, &puzzle)
}

#[cfg(test)]
mod tests {
    use super::*;

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct EnvGuard(Option<String>);

    impl EnvGuard {
        fn new() -> Self {
            let guard = Self(std::env::var(ENV_REPORT_FLAG).ok());
            unsafe { std::env::remove_var(ENV_REPORT_FLAG) }
            guard
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.0 {
                    Some(v) => std::env::set_var(ENV_REPORT_FLAG, v),
                    None => std::env::remove_var(ENV_REPORT_FLAG),
                }
            }
        }
    }

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[derive(Default)]
    struct Fake {
        calls: Vec<(String, Value)>,
        challenges: usize,
        challenge: Option<(String, String)>,
        ok: bool,
    }

    impl EnvReportTransport for Fake {
        fn post(&mut self, path: &str, body: &Value) -> ApiResult {
            self.calls.push((path.to_string(), body.clone()));
            ApiResult { ok: self.ok, status: if self.ok { 200 } else { 500 }, ..Default::default() }
        }

        fn fetch_challenge(&mut self, _anonymous: bool) -> Option<(String, String)> {
            self.challenges += 1;
            self.challenge.clone()
        }
    }

    fn report() -> EnvReport {
        EnvReport {
            nonce: "n".into(),
            level: "info".into(),
            signal: "test".into(),
            detail: "x".into(),
            build: "3.1.7".into(),
        }
    }

    #[test]
    fn report_is_noop_when_disabled() {
        let _lock = env_lock();
        let _guard = EnvGuard::new();
        assert!(!enabled());
        let mut svc = EnvReportService::new(Fake { ok: true, ..Default::default() });
        assert!(!svc.report(&report()));
        assert!(!svc.answer_anonymous_challenge("n", "a"));
        let transport = Fake { ok: true, ..Default::default() };
        assert!(!report_basic("3.1.7"));
        assert!(transport.calls.is_empty() && transport.challenges == 0);
    }

    #[test]
    fn basic_environment_is_minimal() {
        let env = collect_basic_environment("3.1.7");
        assert_eq!(env.app_version, "3.1.7");
        assert!(!env.os.is_empty() && !env.arch.is_empty());
        let detail = env.to_detail();
        assert!(detail.contains("app=3.1.7"));
        assert!(!detail.contains("USERPROFILE") && !detail.contains("C:\\"));
    }

    #[test]
    fn report_json_allowlist() {
        let report = report();
        let v = report.to_json();
        assert_eq!(v["nonce"], "n");
        assert_eq!(v["v"], 1);
        assert_eq!(v.as_object().unwrap().len(), 6);
        let payload = report.to_json_without_nonce();
        assert!(payload.get("nonce").is_none());
        assert_eq!(payload.as_object().unwrap().len(), 5);
        assert!(report.valid());
        assert!(!EnvReport::default().valid());
    }

    #[test]
    fn solve_puzzle_handles_add_sub_mul() {
        let salt = puzzle_salt();
        assert_eq!(salt, "Kun-Firehose-Env2027");
        assert_eq!(solve_puzzle("3 + 4").as_deref(), Some(format!("7{}", salt).as_str()));
        assert_eq!(solve_puzzle("9 - 2").as_deref(), Some(format!("7{}", salt).as_str()));
        assert_eq!(solve_puzzle("3 * 4").as_deref(), Some(format!("12{}", salt).as_str()));
        assert!(solve_puzzle("3 / 4").is_none());
        assert!(solve_puzzle("garbage").is_none());
    }

    #[test]
    fn env_sign_matches_server_vector() {
        assert_eq!(hex::encode(env_report_key()).len(), 64);
        assert_eq!(
            env_sign("nonce-1", "{\"level\":\"info\"}"),
            "a20e22e6a270961950df0e76f9843aadc33a4b7afdbcc092a9897f44cc1f5efc"
        );
    }

    #[test]
    fn report_sends_signed_payload_with_challenge() {
        let _lock = env_lock();
        let _guard = EnvGuard::new();
        unsafe { std::env::set_var(ENV_REPORT_FLAG, "1") }
        assert!(enabled());

        let mut svc = EnvReportService::new(Fake {
            challenge: Some(("abc123".into(), "2 * 6".into())),
            ok: true,
            ..Default::default()
        });
        assert!(svc.report(&report()));
        assert_eq!(svc.transport.challenges, 1);
        assert_eq!(svc.transport.calls.len(), 1);
        let (path, body) = &svc.transport.calls[0];
        assert_eq!(path, "/api/v2/client/env/report");
        assert_eq!(body["nonce"], "abc123");
        assert_eq!(body["answer"], format!("12{}", puzzle_salt()));
        let payload = body["payload"].as_str().unwrap();
        assert!(!payload.contains("nonce"));
        assert_eq!(body["sig"], env_sign("abc123", payload));
    }

    #[test]
    fn report_fails_closed_without_challenge() {
        let _lock = env_lock();
        let _guard = EnvGuard::new();
        unsafe { std::env::set_var(ENV_REPORT_FLAG, "1") }
        let mut svc = EnvReportService::new(Fake { ok: true, ..Default::default() });
        assert!(!svc.report(&report()));
        assert!(svc.transport.calls.is_empty());
    }

    // ───────────────────── 环境检测系统（采集 / 协议）测试 ─────────────────────

    fn sig(signal: &str, detail: &str) -> EnvSignal {
        EnvSignal::new(signal, detail)
    }

    #[test]
    fn consent_requires_settings_flag_or_env_override() {
        let _lock = env_lock();
        let _guard = EnvGuard::new();
        // 默认：设置关 + 无环境变量 → 不检测、不上报
        assert!(!consent(false));
        // 设置页显式同意 → 允许
        assert!(consent(true));
        // 开发覆盖 KUN_ENV_REPORT=1 也允许
        unsafe { std::env::set_var(ENV_REPORT_FLAG, "1") }
        assert!(consent(false));
    }

    #[test]
    fn known_signals_cover_every_signal_we_emit() {
        let whitelist = known_signals();
        for name in [
            SIGNAL_INTERCEPT_TOOL,
            SIGNAL_PROXY_INTERCEPT,
            SIGNAL_ROOT_CA_INJECTED,
            SIGNAL_KNOWN_TOOL,
        ] {
            assert!(whitelist.contains(&name), "{name} 必须在白名单里");
        }
        // 与 C++ 版同口径：白名单 = 服务端 ENV_SIGNAL_LEVEL 全集
        assert_eq!(whitelist.len(), 16);
        assert!(whitelist.contains(&"bad_hmac") && whitelist.contains(&"multi_instance"));
    }

    #[test]
    fn reportable_only_counts_mid_high_signals() {
        assert!(!has_reportable_signal(&[]));
        assert!(!has_reportable_signal(&[sig("vm", "虚拟机")]));
        assert!(!has_reportable_signal(&[sig("debugger", "调试器")]));
        for name in [
            SIGNAL_INTERCEPT_TOOL,
            SIGNAL_PROXY_INTERCEPT,
            SIGNAL_ROOT_CA_INJECTED,
            SIGNAL_KNOWN_TOOL,
        ] {
            assert!(has_reportable_signal(&[sig(name, "x")]), "{name} 应视为可上报");
        }
    }

    #[test]
    fn process_match_is_exact_full_name_only() {
        // 回归：C# 版曾用子串匹配，`ida` 命中 AIDA64（刷机用户常装的硬件检测工具）。
        let running = vec!["aida64.exe".to_string(), "explorer.exe".to_string()];
        assert_eq!(match_process(&running, &KNOWN_TOOLS), None);
        assert_eq!(match_process(&running, &INTERCEPT_TOOLS), None);

        let running = vec!["explorer.exe".to_string(), "x64dbg.exe".to_string()];
        assert_eq!(match_process(&running, &KNOWN_TOOLS).as_deref(), Some("x64dbg.exe"));

        let running = vec!["Fiddler.exe".to_string()]; // 快照里已统一小写
        assert_eq!(match_process(&running, &INTERCEPT_TOOLS), None);
        let running = vec!["fiddler.exe".to_string()];
        assert_eq!(match_process(&running, &INTERCEPT_TOOLS).as_deref(), Some("fiddler.exe"));
    }

    #[test]
    fn intercept_and_known_tool_lists_do_not_overlap() {
        // 两表重叠会让同一次采集丢一类证据（服务端按 COUNT(DISTINCT signal) 判组合）。
        for name in INTERCEPT_TOOLS {
            assert!(!KNOWN_TOOLS.contains(&name), "{name} 同时出现在两个名单里");
        }
        for name in INTERCEPT_TOOLS.iter().chain(KNOWN_TOOLS.iter()) {
            assert_eq!(*name, name.to_lowercase(), "名单必须小写：{name}");
        }
    }

    #[test]
    fn parse_proxy_endpoint_supports_host_port_and_proto_forms() {
        let ep = parse_proxy_endpoint("127.0.0.1:8888").unwrap();
        assert_eq!((ep.host.as_str(), ep.port), ("127.0.0.1", 8888));
        assert_eq!(ep.raw, "127.0.0.1:8888");

        let ep = parse_proxy_endpoint(" http=http://127.0.0.1:7897 ").unwrap();
        assert_eq!((ep.host.as_str(), ep.port), ("127.0.0.1", 7897));

        let ep = parse_proxy_endpoint("https=localhost:8080").unwrap();
        assert_eq!((ep.host.as_str(), ep.port), ("localhost", 8080));

        let ep = parse_proxy_endpoint("[::1]:8888").unwrap();
        assert_eq!((ep.host.as_str(), ep.port), ("::1", 8888));

        let ep = parse_proxy_endpoint("proxy.example.com").unwrap();
        assert_eq!((ep.host.as_str(), ep.port), ("proxy.example.com", 0));

        assert!(parse_proxy_endpoint("   ").is_none());
        assert!(parse_proxy_endpoint("http=").is_none());
    }

    #[test]
    fn proxy_intercept_requires_intercept_tool_process() {
        // 红线：VPN 客户端（Clash / v2rayN / SS）会把系统代理指向 127.0.0.1。
        // 没有抓包工具进程在跑时，绝不能报 proxy_intercept。
        assert_eq!(proxy_intercept_signal("127.0.0.1:7897", None), None);
        assert_eq!(proxy_intercept_signal("127.0.0.1:7897;https=127.0.0.1:7897", None), None);

        let hit = proxy_intercept_signal("127.0.0.1:7897", Some("mitmproxy.exe")).unwrap();
        assert_eq!(hit.signal, SIGNAL_PROXY_INTERCEPT);
        assert!(hit.detail.contains("系统代理指向本机（127.0.0.1:7897）"));
        assert!(hit.detail.contains("mitmproxy.exe"));
        assert!(!hit.detail.contains("端口也是中间人常用端口"), "7897 不是中间人常用端口");

        let hit = proxy_intercept_signal("http=127.0.0.1:8888", Some("charles.exe")).unwrap();
        assert!(hit.detail.contains("端口也是中间人常用端口"));

        // 非本机代理（公司 / 学校网关）不命中
        assert_eq!(proxy_intercept_signal("10.0.0.8:8080", Some("fiddler.exe")), None);

        // 多段代理：跳过非本机段，命中本机段（一条就够）
        let hit = proxy_intercept_signal("http=10.0.0.8:3128;https=127.0.0.1:8889", Some("fiddler.exe")).unwrap();
        assert!(hit.detail.contains("127.0.0.1:8889"));
    }

    #[test]
    fn ca_marker_matches_subject_or_issuer_and_truncates() {
        assert!(ca_marker_detail("Some Root CA", "mitmproxy").is_some());
        let detail = ca_marker_detail("do_not_trust mitmproxy CA", "mitmproxy").unwrap();
        assert!(detail.contains("信任库存在中间人根证书（mitmproxy）"));
        assert!(detail.contains("do_not_trust mitmproxy CA"));
        // 普通根证书不命中
        assert!(ca_marker_detail("DigiCert Global Root CA", "DigiCert Inc").is_none());
        assert!(ca_marker_detail("Microsoft Root Certificate Authority", "Microsoft").is_none());

        let long_subject = "X".repeat(200);
        let detail = ca_marker_detail(&long_subject, "Charles Proxy CA").unwrap();
        assert!(detail.contains("charles"));
        // 长 RDN 收在 80 字符以内（payload 总量有 4000 上限）
        assert!(!detail.contains(&"X".repeat(81)));
    }

    #[test]
    fn payload_key_order_is_fixed_and_escaped() {
        let payload = build_payload(
            "4.0.0",
            &[
                sig(SIGNAL_KNOWN_TOOL, "进程: x64dbg.exe"),
                sig(SIGNAL_INTERCEPT_TOOL, "含\"引号\"\\反斜杠\n换行"),
            ],
        );
        assert_eq!(
            payload,
            r#"{"build":"4.0.0","signals":[{"signal":"known_tool","detail":"进程: x64dbg.exe"},{"signal":"intercept_tool","detail":"含\"引号\"\\反斜杠 换行"}]}"#
        );
        // 手工拼串必须是合法 JSON
        let parsed: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(parsed["build"], "4.0.0");
        assert_eq!(parsed["signals"].as_array().unwrap().len(), 2);
        assert_eq!(parsed["signals"][0]["signal"], "known_tool");
        assert_eq!(parsed["signals"][1]["detail"], "含\"引号\"\\反斜杠 换行");
        // 空信号列表也要是合法 JSON
        let empty: Value = serde_json::from_str(&build_payload("4.0.0", &[])).unwrap();
        assert_eq!(empty["signals"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn sign_payload_is_64_hex_and_matches_env_sign() {
        let payload = build_payload("4.0.0", &[sig(SIGNAL_KNOWN_TOOL, "进程: ida64.exe")]);
        let signature = sign_payload("nonce-abc", &payload);
        assert_eq!(signature.len(), 64);
        assert!(signature.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(signature, env_sign("nonce-abc", &payload));
    }

    #[test]
    fn anonymous_report_skips_without_network_when_clean_or_weak() {
        // 用不可达地址：如果错误地发了请求，会返回「握手失败」而不是「环境正常」。
        let clean = report_anonymous_with(&[], "4.0.0", "http://127.0.0.1:1");
        assert!(!clean.reported);
        assert_eq!(clean.signal_count, 0);
        assert!(clean.skip_reason.contains("环境正常"));

        let weak = report_anonymous_with(&[sig("vm", "虚拟机")], "4.0.0", "http://127.0.0.1:1");
        assert!(!weak.reported);
        assert_eq!(weak.signal_count, 1);
        assert!(weak.skip_reason.contains("弱信号"));
    }

    #[test]
    fn anonymous_report_fails_soft_when_server_unreachable() {
        let result = report_anonymous_with(
            &[sig(SIGNAL_INTERCEPT_TOOL, "抓包/中间人工具进程: fiddler.exe")],
            "4.0.0",
            "http://127.0.0.1:1",
        );
        assert!(!result.reported);
        assert_eq!(result.signal_count, 1);
        assert!(result.skip_reason.contains("握手失败"));
        assert!(result.reason.is_empty());
    }

    #[test]
    fn summary_line_matches_driver_wording() {
        let clean = EnvReportResult { signal_count: 0, skip_reason: "环境正常，无需上报".into(), ..Default::default() };
        assert_eq!(summary_line("启动", 0, &clean), "环境检测（启动）：未发现风险信号，未上报");

        let reported = EnvReportResult { reported: true, signal_count: 1, ..Default::default() };
        assert_eq!(summary_line("复检", 1, &reported), "环境检测（复检）：信号 1 条，已上报");

        let failed = EnvReportResult { signal_count: 1, skip_reason: "握手失败，本次跳过".into(), ..Default::default() };
        assert_eq!(summary_line("复检", 1, &failed), "环境检测（复检）：上报未完成（握手失败，本次跳过）");
    }

    #[test]
    fn collect_environment_only_emits_whitelisted_signals() {
        // 真机采集（只读进程名 / 注册表 / 证书库）：任何环境下都必须只产出白名单信号。
        let signals = collect_environment();
        let whitelist = known_signals();
        for s in &signals {
            assert!(whitelist.contains(&s.signal.as_str()), "未知信号：{}", s.signal);
            assert!(!s.detail.is_empty());
            assert!(!s.detail.contains("\\\\"), "detail 不应包含路径转义");
        }
        // 干净的桌面环境通常为 0 条；即使有信号，describe 也必须可读。
        assert!(!describe_signals(&signals).is_empty());
        assert_eq!(describe_signals(&[]), "未发现风险信号（环境正常）");
    }
}
