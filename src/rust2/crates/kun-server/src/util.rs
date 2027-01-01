//! 共享工具函数（对应 server.js 顶部的各类 helper）。
//! 时间解析刻意兼容两种历史写法：`YYYY-MM-DD HH:MM:SS`（SQLite datetime）与 ISO（带 T/Z）。

use std::net::IpAddr;
use std::sync::OnceLock;

use chrono::{DateTime, Datelike, NaiveDateTime, Utc};
use hmac::{Hmac, Mac};
use regex::Regex;
use sha2::Sha256;

pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;
pub const PERMANENT_VIP_ISO: &str = "9999-12-31T00:00:00.000Z";
pub const PERMANENT_VIP_MIN_DAYS: i64 = 3650;
pub const FOREVER_DAYS: i64 = 36500;

// ─────────────────────────── 时间 ───────────────────────────

/// 当前 Unix 毫秒。取不到系统时间（几乎不可能）时返回 0，不 panic。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 常量时间字符串比较（签名/票据校验用，避免按字节提前返回泄漏长度以外的时间差）。
pub fn timing_safe_eq(a: &str, b: &str) -> bool {
    let ba = a.as_bytes();
    let bb = b.as_bytes();
    if ba.len() != bb.len() {
        return false;
    }
    let mut acc = 0u8;
    for i in 0..ba.len() {
        acc |= ba[i] ^ bb[i];
    }
    acc == 0
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn iso_from_ms(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

/// 兼容 `YYYY-MM-DD HH:MM:SS` 与 ISO 两种历史写法。
pub fn to_date(v: &str) -> Option<DateTime<Utc>> {
    let s = v.trim();
    if s.is_empty() {
        return None;
    }
    let normalized = if s.contains('T') || s.contains('Z') {
        s.to_string()
    } else {
        format!("{}Z", s.replacen(' ', "T", 1))
    };
    if let Ok(d) = DateTime::parse_from_rfc3339(&normalized) {
        return Some(d.with_timezone(&Utc));
    }
    // 兜底：去掉 Z 再按 naive 解析（如带毫秒的非常规写法）
    let naive = normalized.trim_end_matches('Z');
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(naive, fmt) {
            return Some(n.and_utc());
        }
    }
    None
}

pub fn iso_or_null(v: &str) -> Option<String> {
    to_date(v).map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

/// 到期时间是否在有效期内（与 Node isVipActive / isBanActive 同一语义）。
pub fn is_time_active(v: &str) -> bool {
    if v.trim().is_empty() {
        return false;
    }
    to_date(v).map(|d| d > Utc::now()).unwrap_or(false)
}

pub fn is_vip_active(v: Option<&str>) -> bool {
    v.map(is_time_active).unwrap_or(false)
}

/// 北京时间自然日（额度结算用）
pub fn quota_day_key() -> String {
    (Utc::now() + chrono::Duration::hours(8)).format("%Y-%m-%d").to_string()
}

/// 会员剩余天数（小于 1 天按 0 计；无到期时间返回 0）
pub fn days_left_of(vip_expire_at: Option<&str>) -> i64 {
    let Some(raw) = vip_expire_at else { return 0 };
    let Some(d) = to_date(raw) else { return 0 };
    let diff_ms = (d - Utc::now()).num_milliseconds();
    if diff_ms <= 0 {
        return 0;
    }
    (diff_ms as f64 / DAY_MS as f64).ceil() as i64
}

/// 把 DateTime 收成安全 ISO；超出可表示范围一律收敛回 PERMANENT_VIP_ISO
pub fn safe_expire_iso(d: DateTime<Utc>) -> Option<String> {
    if d.year() > 9999 {
        return Some(PERMANENT_VIP_ISO.to_string());
    }
    Some(d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

pub fn is_vip_forever(vip_expire_at: Option<&str>) -> bool {
    days_left_of(vip_expire_at) >= PERMANENT_VIP_MIN_DAYS
}

// ─────────────────────────── 版本号比较 ───────────────────────────

pub fn is_newer_version(a: &str, b: &str) -> bool {
    let pa: Vec<i64> = a.split('.').map(|x| x.parse::<i64>().unwrap_or(0)).collect();
    let pb: Vec<i64> = b.split('.').map(|x| x.parse::<i64>().unwrap_or(0)).collect();
    let n = pa.len().max(pb.len());
    for i in 0..n {
        let x = *pa.get(i).unwrap_or(&0);
        let y = *pb.get(i).unwrap_or(&0);
        if x != y {
            return x > y;
        }
    }
    false
}

// ─────────────────────────── 客户端 UA 版本 ───────────────────────────

pub fn client_version_of(user_agent: Option<&str>) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)\bKunClient/(\d+(?:\.\d+)*)").unwrap());
    match user_agent.and_then(|ua| re.captures(ua)) {
        Some(c) => c[1].to_string(),
        None => String::new(),
    }
}

// ─────────────────────────── IP 归一化 / 校验 ───────────────────────────

/// 展开 IPv6 为 8 组（Node expandIpv6 的移植）
fn expand_ipv6(s: &str) -> Option<[u16; 8]> {
    let mut head = s.to_string();
    let mut tail: Option<[u16; 2]> = None;
    // 尾部内嵌 IPv4
    let re = Regex::new(r"^(.*:)(\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3})$").unwrap();
    if let Some(m) = re.captures(s) {
        let q: Vec<&str> = m[2].split('.').collect();
        if q.len() != 4 {
            return None;
        }
        let nums: Result<Vec<u16>, _> = q.iter().map(|x| x.parse::<u16>()).collect();
        let nums = nums.ok()?;
        if nums.iter().any(|&n| n > 255) {
            return None;
        }
        tail = Some([(nums[0] << 8) | nums[1], (nums[2] << 8) | nums[3]]);
        head = m[1].to_string();
    }
    let parts: Vec<&str> = head.split("::").collect();
    if parts.len() > 2 {
        return None;
    }
    let seg = |a: &str| -> Vec<String> {
        if a.is_empty() {
            return Vec::new();
        }
        a.split(':').filter(|x| !x.is_empty()).map(|x| x.to_string()).collect()
    };
    let left = seg(parts[0]);
    let right = if parts.len() == 2 { Some(seg(parts[1])) } else { None };
    let tail_count = if tail.is_some() { 2 } else { 0 };
    let mut groups: Vec<u16> = Vec::with_capacity(8);
    match right {
        None => {
            if left.len() != 8 - tail_count {
                return None;
            }
            for g in &left {
                groups.push(u16::from_str_radix(g, 16).ok()?);
            }
        }
        Some(right) => {
            let fill = 8usize.checked_sub(left.len() + right.len() + tail_count)?;
            for g in &left {
                groups.push(u16::from_str_radix(g, 16).ok()?);
            }
            for _ in 0..fill {
                groups.push(0);
            }
            for g in &right {
                groups.push(u16::from_str_radix(g, 16).ok()?);
            }
        }
    }
    if let Some(t) = tail {
        groups.extend_from_slice(&t);
    }
    if groups.len() != 8 {
        return None;
    }
    // 校验每个组的十六进制形态（与 Node 一致：1~4 位）
    // （split 已经保证按冒号切分，from_str_radix 之前先做字符集校验）
    let mut out = [0u16; 8];
    out.copy_from_slice(&groups);
    Some(out)
}

fn compress_ipv6(groups: [u16; 8]) -> String {
    let hexv: Vec<String> = groups.iter().map(|n| format!("{:x}", n)).collect();
    let mut start: i32 = -1;
    let mut len: usize = 0;
    let mut i = 0;
    while i < 8 {
        if groups[i] != 0 {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < 8 && groups[j] == 0 {
            j += 1;
        }
        if j - i > len {
            start = i as i32;
            len = j - i;
        }
        i = j;
    }
    if len < 2 {
        return hexv.join(":");
    }
    let s = start as usize;
    format!("{}::{}", hexv[..s].join(":"), hexv[s + len..].join(":"))
}

/// 任意 IP 文本 → 规范形式；非法返回 None（Node canonicalIp 的移植，含 RFC 5952 / IPv4-mapped）
pub fn canonical_ip(raw: &str) -> Option<String> {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return None;
    }
    // [::1]:8080 / [::1] → ::1
    let br = Regex::new(r"^\[([^\]]+)\](?::\d+)?$").unwrap();
    if let Some(m) = br.captures(&s) {
        s = m[1].to_string();
    }
    // 去掉 zone id，统一小写
    s = s.split('%').next().unwrap_or("").to_lowercase();
    match s.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => Some(v4.to_string()), // 去前导零（Rust IpAddr 本身不接受前导零，Node isIP 也不认 01.2.3.4）
        Ok(IpAddr::V6(_)) => {
            let g = expand_ipv6(&s)?;
            // IPv4-mapped → 纯 IPv4
            if g[0] == 0 && g[1] == 0 && g[2] == 0 && g[3] == 0 && g[4] == 0 && g[5] == 0xffff {
                return Some(format!("{}.{}.{}.{}", g[6] >> 8, g[6] & 255, g[7] >> 8, g[7] & 255));
            }
            let c = compress_ipv6(g);
            // 回环归并到 127.0.0.1
            Some(if c == "::1" { "127.0.0.1".to_string() } else { c })
        }
        Err(_) => None,
    }
}

/// 从请求头取客户端 IP（Node clientIpOf：x-real-ip → x-forwarded-for 最左 → socket）
pub fn client_ip_from_parts(x_real_ip: Option<&str>, x_forwarded_for: Option<&str>, remote: Option<&str>) -> String {
    let xff_first = x_forwarded_for
        .map(|s| s.split(',').next().unwrap_or("").trim().to_string())
        .filter(|s| !s.is_empty());
    let raw = x_real_ip
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(xff_first)
        .or_else(|| remote.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
        .unwrap_or_default();
    // 解析不出来时原样返回（写登录日志时保留线索）
    canonical_ip(&raw).unwrap_or(raw)
}

/// 是否内网 / 非法 IP（ipLocation 用）
pub fn is_private_ip(ip: &str) -> bool {
    let s = ip.trim();
    if s.is_empty() {
        return true;
    }
    if s == "127.0.0.1" || s == "::1" || s == "localhost" {
        return true;
    }
    if s.starts_with("10.") || s.starts_with("192.168.") || s.starts_with("169.254.") {
        return true;
    }
    let re172 = Regex::new(r"^172\.(1[6-9]|2\d|3[01])\.").unwrap();
    if re172.is_match(s) {
        return true;
    }
    let lower = s.to_lowercase();
    if lower.starts_with("fc") || lower.starts_with("fd") {
        return true; // IPv6 ULA fc00::/7
    }
    let re_ip_chars = Regex::new(r"^[\da-fA-F:.]+$").unwrap();
    !re_ip_chars.is_match(s)
}

/// 邮件展示用打码 IP：IPv4 保留前两段；IPv6 保留前两组（含 :: 压缩写法，按第 2 个冒号截断）
pub fn mask_ip(ip: &str) -> String {
    let s = ip.trim();
    if s.is_empty() {
        return String::new();
    }
    let v4 = Regex::new(r"^(\d{1,3}\.\d{1,3})\.\d{1,3}\.\d{1,3}$").unwrap();
    if let Some(m) = v4.captures(s) {
        return format!("{}.*.*", &m[1]);
    }
    if s.contains(':') {
        if let Some(idx) = s.match_indices(':').nth(1).map(|(i, _)| i) {
            let head = &s[..idx];
            if !head.chars().any(|c| c.is_ascii_hexdigit()) {
                return "*".to_string();
            }
            return format!("{}:*", head);
        }
        return "*".to_string();
    }
    String::new()
}

// ─────────────────────────── 随机数 / 卡密 / 验证码 ───────────────────────────

/// 拒绝采样取均匀随机数
pub fn random_index(n: usize) -> usize {
    use rand::RngCore;
    let limit = (256usize / n) * n;
    loop {
        let mut b = [0u8; 1];
        rand::thread_rng().fill_bytes(&mut b);
        if (b[0] as usize) < limit {
            return b[0] as usize % n;
        }
    }
}

pub fn generate_code() -> String {
    use rand::RngCore;
    let v = (rand::thread_rng().next_u32() % 900_000) + 100_000;
    v.to_string()
}

const KEY_CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
const SEGMENT_CHARS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

pub fn gen_segment() -> String {
    let mut seg = String::with_capacity(4);
    for _ in 0..4 {
        seg.push(SEGMENT_CHARS[random_index(SEGMENT_CHARS.len())] as char);
    }
    seg
}

/// 登录卡密 KUN-XXXX-XXXX-XXXX
pub fn generate_key() -> String {
    let mut segs = vec!["KUN".to_string()];
    for _ in 0..3 {
        let mut seg = String::with_capacity(4);
        for _ in 0..4 {
            seg.push(KEY_CHARS[random_index(KEY_CHARS.len())] as char);
        }
        segs.push(seg);
    }
    segs.join("-")
}

pub fn random_hex(bytes: usize) -> String {
    use rand::RngCore;
    let mut b = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut b);
    hex::encode(b)
}

// ─────────────────────────── 用户名规则 ───────────────────────────

pub const USERNAME_RULE_MSG: &str = "用户名需 2-24 位，支持中文、字母、数字、下划线、中划线、点和 @";
pub const USERNAME_ALL_DIGITS_MSG: &str =
    "用户名不能是纯数字，请混入字母、中文或下划线（例如 kun123）";
pub const LEGAL_VERSION: i64 = 8; // 免费版条款，2026-12-04
pub const LEGAL_DOCS: &str = "《用户协议》《隐私政策》《免责声明》";

fn username_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\u{4e00}-\u{9fff}A-Za-z0-9_.\-@]{2,24}$").unwrap())
}

fn all_digits_username_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[\p{Nd}\p{Nl}\p{No}]+$").unwrap())
}

pub fn is_all_digits_username(v: &str) -> bool {
    let s = v.trim();
    !s.is_empty() && all_digits_username_re().is_match(s)
}

/// 返回 None = 通过；否则返回给前端展示的中文文案
pub fn username_error(v: &str) -> Option<String> {
    if is_all_digits_username(v) {
        return Some(USERNAME_ALL_DIGITS_MSG.to_string());
    }
    if !username_re().is_match(v) {
        return Some(USERNAME_RULE_MSG.to_string());
    }
    None
}

pub fn is_valid_email(v: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[^\s@]+@[^\s@]+\.[^\s@]+$").unwrap())
        .is_match(v)
}

// ─────────────────────────── 会员等级 ───────────────────────────

pub const VIP_LEVEL_RANK: [(&str, i64); 3] = [("normal", 0), ("vip", 1), ("svip", 2)];
pub const VIP_LEVEL_LABEL: [(&str, &str); 3] =
    [("normal", "普通用户"), ("vip", "高级会员"), ("svip", "特权会员")];

pub fn normalize_vip_level(v: &str) -> &'static str {
    match v.trim().to_lowercase().as_str() {
        "vip" => "vip",
        "svip" => "svip",
        _ => "normal",
    }
}

pub fn vip_level_rank(v: &str) -> i64 {
    match normalize_vip_level(v) {
        "vip" => 1,
        "svip" => 2,
        _ => 0,
    }
}

pub fn vip_level_label(v: &str) -> &'static str {
    match normalize_vip_level(v) {
        "vip" => "高级会员",
        "svip" => "特权会员",
        _ => "普通用户",
    }
}

/// 实际生效等级（已过期 → normal；无到期日的 normal 记 normal；兼容历史数据：
/// 只有 vip_expire_at、vip_level 仍是默认值的按 vip 计）
pub fn effective_vip_level(vip_level: Option<&str>, vip_expire_at: Option<&str>) -> &'static str {
    if !is_vip_active(vip_expire_at) {
        return "normal";
    }
    match normalize_vip_level(vip_level.unwrap_or("")) {
        "normal" => "vip",
        other => other,
    }
}

// ─────────────────────────── 角色 ───────────────────────────

pub fn normalize_role(r: &str) -> &'static str {
    match r.trim().to_lowercase().as_str() {
        "admin" => "admin",
        "developer" => "developer",
        _ => "user",
    }
}

pub fn role_rank(r: &str) -> i64 {
    match normalize_role(r) {
        "admin" => 2,
        "developer" => 3,
        _ => 0,
    }
}

pub fn is_staff(r: &str) -> bool {
    role_rank(r) >= 2
}

pub fn is_developer(r: &str) -> bool {
    normalize_role(r) == "developer"
}

/// 能否管理 target：默认必须严格高于对方等级；开发者不受限
pub fn can_manage(actor: &str, target: &str) -> bool {
    if is_developer(actor) {
        return true;
    }
    role_rank(actor) > role_rank(target)
}

/// 能否分配某角色：默认只能分配严格低于自己的角色；开发者可任意
pub fn can_assign_role(actor: &str, role: &str) -> bool {
    if is_developer(actor) {
        return true;
    }
    role_rank(actor) > role_rank(role)
}

// ─────────────────────────── 环境检测（签名 / 盐值，逐字照抄） ───────────────────────────

pub const ENV_REPORT_SEED_STORE: [&str; 8] =
    ["t-En", "ort-", "KunC", "-Sig", "lien", "2027", "nKey", "vRep"];
pub const ENV_REPORT_SEED_ORDER: [usize; 8] = [2, 4, 0, 7, 1, 5, 3, 6];

pub fn env_report_key() -> [u8; 32] {
    let seed: String = ENV_REPORT_SEED_ORDER.iter().map(|&i| ENV_REPORT_SEED_STORE[i]).collect();
    sha256_digest(seed.as_bytes())
}

pub fn env_sign(nonce: &str, body: &str) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&env_report_key()).expect("hmac key");
    mac.update(format!("{}|{}", nonce, body).as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

pub const ENV_PUZZLE_SALT_STORE: [&str; 7] =
    ["-En", "reh", "Kun", "-Fi", "v20", "ose", "27"];
pub const ENV_PUZZLE_SALT_ORDER: [usize; 7] = [2, 3, 1, 5, 0, 4, 6];

fn env_puzzle_salt() -> String {
    ENV_PUZZLE_SALT_ORDER.iter().map(|&i| ENV_PUZZLE_SALT_STORE[i]).collect()
}

pub static ENV_PUZZLE_SALT: OnceLock<String> = OnceLock::new();

pub fn puzzle_salt() -> &'static str {
    ENV_PUZZLE_SALT.get_or_init(env_puzzle_salt)
}

pub fn sha256_digest(data: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(sha256_digest(data))
}

pub fn hmac_sha256_base64(key: &[u8], msg: &str) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("hmac key");
    mac.update(msg.as_bytes());
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, mac.finalize().into_bytes())
}

pub fn hmac_sha256_hex(key: &[u8], msg: &str) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("hmac key");
    mac.update(msg.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

// ─────────────────────────── 文案 / 转义 ───────────────────────────

pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c as u32 <= 0x1f || c as u32 == 0x7f => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

pub fn html_to_text(html: &str) -> String {
    let mut s = html.to_string();
    let re_style = Regex::new(r"(?is)<style[\s\S]*?</style>").unwrap();
    let re_head = Regex::new(r"(?is)<head[\s\S]*?</head>").unwrap();
    let re_br = Regex::new(r"(?i)<br\s*/?>").unwrap();
    let re_close = Regex::new(r"(?i)</(p|div|tr|table|h1|h2|h3|li)>").unwrap();
    let re_tag = Regex::new(r"<[^>]+>").unwrap();
    let re_nl = Regex::new(r"\n{3,}").unwrap();
    let re_space = Regex::new(r"[ \t]+").unwrap();
    s = re_style.replace_all(&s, "").to_string();
    s = re_head.replace_all(&s, "").to_string();
    s = re_br.replace_all(&s, "\n").to_string();
    s = re_close.replace_all(&s, "\n").to_string();
    s = re_tag.replace_all(&s, "").to_string();
    s = s.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    s = re_space.replace_all(&s, " ").to_string();
    s = re_nl.replace_all(&s, "\n\n").to_string();
    s.trim().to_string()
}

/// 环境信号码 → 用户可读说法
pub fn friendly_ban_reason(reason: &str) -> String {
    static MAP: &[(&str, &str)] = &[
        ("challenge_fail", "客户端版本不对或已被修改"),
        ("nonce_invalid", "校验请求重复或已失效"),
        ("multi_instance", "同一账号在多台设备上同时使用"),
        ("bad_hmac", "请求签名不对"),
        ("integrity_fail", "客户端文件被改动"),
        ("debug_bypassed", "客户端正在被调试"),
        ("inline_hook", "客户端被人为篡改"),
        ("injected_module", "客户端被注入了第三方模块"),
        ("intercept_tool", "电脑上开着抓包工具"),
        ("proxy_intercept", "系统代理指向本机，且抓包工具正在运行"),
        ("root_ca_injected", "系统装了抓包证书"),
        ("known_tool", "电脑上开着逆向分析工具"),
        ("debugger", "有调试器附加"),
        ("vm", "在虚拟机里运行"),
        ("suspicious_module", "进程内有可疑模块"),
        ("remote_session", "远程桌面会话"),
    ];
    for (k, text) in MAP {
        if reason.starts_with(k) {
            return format!("环境异常：{}", text);
        }
    }
    reason.to_string()
}

pub fn mask_email(email: &str) -> String {
    let s = email;
    if s.is_empty() {
        return String::new();
    }
    match s.find('@') {
        Some(0) | None => "***".to_string(),
        Some(at) => format!("{}***{}", &s[..1], &s[at..]),
    }
}

pub fn fmt_bytes(n: i64) -> String {
    if n <= 0 {
        return String::new();
    }
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i >= 2 {
        format!("{:.1} {}", v, UNITS[i])
    } else {
        format!("{} {}", v.round() as i64, UNITS[i])
    }
}



#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_ip_v4() {
        assert_eq!(canonical_ip("1.2.3.4").as_deref(), Some("1.2.3.4"));
        assert_eq!(canonical_ip(""), None);
        assert_eq!(canonical_ip("999.1.2.3"), None);
    }

    #[test]
    fn canonical_ip_v6_rfc5952() {
        assert_eq!(canonical_ip("2001:DB8::1").as_deref(), Some("2001:db8::1"));
        assert_eq!(canonical_ip("::ffff:1.2.3.4").as_deref(), Some("1.2.3.4"));
        assert_eq!(canonical_ip("0:0:0:0:0:ffff:1.2.3.4").as_deref(), Some("1.2.3.4"));
        assert_eq!(canonical_ip("::1").as_deref(), Some("127.0.0.1"));
    }

    #[test]
    fn newer_version() {
        assert!(is_newer_version("1.0.10", "1.0.9"));
        assert!(!is_newer_version("1.0.9", "1.0.10"));
        assert!(!is_newer_version("2.0.0", "2.0.0"));
    }
}
