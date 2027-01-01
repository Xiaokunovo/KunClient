//! 用 ADB 读取字库牌子（存储芯片厂商 / 型号）——「诊断日志」口径（2027-01-01）。
//!
//! 用户需求：「增加 adb 读取字库牌子就是诊断日志读取来查看；所有读取到字库牌子的
//! 最后牌子需要非常显眼出现在操作日志里」。
//!
//! 分两层：
//!   · 纯解析函数（便于单测）：从 Android 内核诊断日志（dmesg / logcat）、
//!     `/proc/scsi/scsi`、sysfs 节点、UFS debugfs 设备描述里解析 UFS / eMMC 的
//!     厂商与型号；厂牌标题复用 `kun_edl::storage_brand::storage_brand_title`，
//!     与 MiUfsProbe / EDL「字库牌子」的「三星 Samsung」完全同口径；
//!   · 设备侧探测：`adb shell` 依次读取 dmesg → logcat 内核缓冲区 → logcat 诊断日志
//!     → UFS debugfs 描述 → SCSI / sysfs 诊断节点，任一来源识别出厂商就收口。

use std::time::Duration;

use kun_app::external_tools as tools;
use kun_edl::storage_brand::{storage_brand_title, StorageBrandResult};

/// 一次解析 / 合并后的存储芯片身份。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageIdentity {
    /// `"ufs"` / `"emmc"`（小写，和 `kun_edl::storage_brand` 同口径）。
    pub storage_type: String,
    /// 厂商原串或规范名（如 `SAMSUNG` / `SK HYNIX` / `MICRON`）。
    pub vendor: Option<String>,
    /// 型号（如 `KLUFG8RHHD-B0G4` / `8GTF4R`）。
    pub model: Option<String>,
    /// 命中的诊断日志行（截断到 200 字符）。
    pub raw_line: String,
}

impl StorageIdentity {
    pub fn has_any(&self) -> bool {
        self.vendor.is_some() || self.model.is_some() || !self.storage_type.is_empty()
    }

    /// 与 EDL / MiUfsProbe 同口径的牌子标题，如「三星 Samsung」；无厂商时为空串。
    pub fn brand_title(&self) -> String {
        let Some(vendor) = self.vendor.as_deref().map(str::trim).filter(|v| !v.is_empty()) else {
            return String::new();
        };
        let result = StorageBrandResult {
            vendor: Some(vendor.to_string()),
            ..Default::default()
        };
        storage_brand_title(&result)
    }
}

/// 设备侧探测结果（`title` 非空即找到了字库牌子）。
#[derive(Debug, Clone, Default)]
pub struct ProbeReport {
    pub identity: StorageIdentity,
    pub title: String,
    pub source: String,
    pub error: Option<String>,
    pub detail: String,
}

impl ProbeReport {
    pub fn brand_found(&self) -> bool {
        !self.title.trim().is_empty()
    }
}

// ───────────────────────── 纯解析：诊断日志 ─────────────────────────

/// 已知存储厂商关键字（按长串优先，统一返回规范厂商名，交给 `storage_brand_title` 翻译）。
const BRAND_KEYWORDS: &[(&str, &str)] = &[
    ("western digital", "WESTERN DIGITAL"),
    ("silicon motion", "SILICON MOTION"),
    ("sk hynix", "SK HYNIX"),
    ("skhynix", "SK HYNIX"),
    ("hynix", "SK HYNIX"),
    ("samsung", "SAMSUNG"),
    ("micron", "MICRON"),
    ("kioxia", "KIOXIA"),
    ("toshiba", "TOSHIBA"),
    ("sandisk", "SANDISK"),
    ("kingston", "KINGSTON"),
    ("longsys", "LONGSYS"),
    ("foresee", "FORESEE"),
    ("winbond", "WINBOND"),
    ("macronix", "MACRONIX"),
    ("yangtze", "YANGTZE"),
    ("phison", "PHISON"),
    ("nanya", "NANYA"),
    ("biwin", "BIWIN"),
    ("adata", "ADATA"),
    ("ymtc", "YMTC"),
    ("wdc", "WDC"),
];

/// 明显不是存储芯片的子系统噪声（只用于关键字启发式那一步，结构化行不受影响）。
const NON_STORAGE_HINTS: &[&str] = &[
    "camera",
    "sensor",
    "panel",
    "display",
    "touchpanel",
    "touchscreen",
    "charger",
    "battery",
    "wlan",
    "wifi",
    "bluetooth",
    "alsa",
    "audio",
    "codec",
    "nfc",
    "fingerprint",
    "usb-storage",
    "dwc3",
    "thermal",
    "regulator",
    "backlight",
    "leds",
    "pmic",
    "adreno",
    "mali",
    "kgsl",
];

/// 过滤掉明显无效的厂商 token（USB / ATA 之类是外接盘或控制器字段，不是手机内置字库）。
fn invalid_vendor_token(v: &str) -> bool {
    let s = v.trim();
    if s.len() < 2 || s.len() > 32 {
        return true;
    }
    if !s.chars().any(|c| c.is_ascii_alphabetic()) {
        return true;
    }
    if !s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ')) {
        return true;
    }
    matches!(
        s.to_ascii_lowercase().as_str(),
        "usb" | "ata" | "linux" | "generic" | "sd" | "scsi" | "direct-access" | "vendor" | "model"
    )
}

fn plausible_model(v: &str) -> bool {
    let s = v.trim();
    if s.len() < 2 || s.len() > 48 {
        return false;
    }
    if !s.chars().any(|c| c.is_ascii_alphabetic()) || !s.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
}

fn clip_line(line: &str) -> String {
    line.trim().chars().take(200).collect()
}

/// ASCII 词边界匹配（`lower` 需已小写；只接受两侧不是 ASCII 字母数字的完整词）。
fn contains_word(hay: &str, needle: &str) -> bool {
    let mut from = 0usize;
    while let Some(rel) = hay[from..].find(needle) {
        let start = from + rel;
        let end = start + needle.len();
        let left_ok = start == 0 || !hay.as_bytes()[start - 1].is_ascii_alphanumeric();
        let right_ok = end == hay.len() || !hay.as_bytes()[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        from = end;
    }
    false
}

fn find_known_brand(lower: &str) -> Option<&'static str> {
    for (needle, canonical) in BRAND_KEYWORDS {
        if contains_word(lower, needle) {
            return Some(*canonical);
        }
    }
    None
}

fn storage_context(lower: &str) -> Option<&'static str> {
    if lower.contains("ufs") || lower.contains("scsi") {
        return Some("ufs");
    }
    if lower.contains("emmc")
        || lower.contains("mmcblk")
        || lower.contains("mmc0")
        || lower.contains("mmc1")
        || lower.contains("sdhci")
    {
        return Some("emmc");
    }
    None
}

fn non_storage_line(lower: &str) -> bool {
    NON_STORAGE_HINTS.iter().any(|hint| lower.contains(hint))
}

/// 解析内核 SCSI 扫描行：
/// `scsi 0:0:0:0: Direct-Access     SAMSUNG  KLUFG8RHHD-B0G4   0001 PQ: 0 ANSI: 6`
fn parse_scsi_direct_access_line(line: &str) -> Option<StorageIdentity> {
    let lower = line.to_ascii_lowercase();
    if !lower.contains("direct-access") {
        return None;
    }
    if lower.contains("usb-storage") || lower.contains("scsi_debug") {
        return None;
    }
    let pos = lower.find("direct-access")?;
    let rest = &line[pos + "direct-access".len()..];
    let tokens: Vec<&str> = rest.split_whitespace().collect();
    if tokens.len() < 2 {
        return None;
    }
    let vendor = tokens[0].trim();
    let model = tokens[1].trim();
    if invalid_vendor_token(vendor) || !plausible_model(model) {
        return None;
    }
    Some(StorageIdentity {
        storage_type: "ufs".to_string(),
        vendor: Some(vendor.to_string()),
        model: Some(model.to_string()),
        raw_line: clip_line(line),
    })
}

/// 解析 `/proc/scsi/scsi` 或内核日志里的 `Vendor: SAMSUNG  Model: KLUFG...  Rev: 0001`。
fn parse_vendor_model_line(line: &str) -> Option<StorageIdentity> {
    let lower = line.to_ascii_lowercase();
    let trimmed = lower.trim_start();
    if !(trimmed.starts_with("vendor:") || lower.contains("scsi") || lower.contains("ufs")) {
        return None;
    }
    let vpos = lower.find("vendor:")?;
    let vstart = vpos + "vendor:".len();
    let (vpart, mpart) = if let Some(rel) = lower[vpos..].find("model:") {
        let m_abs = vpos + rel;
        let mstart = m_abs + "model:".len();
        (&line[vstart..m_abs], Some(&line[mstart..]))
    } else {
        (&line[vstart..], None)
    };
    let vendor_raw = vpart.trim();
    if vendor_raw.is_empty() {
        return None;
    }
    let vendor = match find_known_brand(&vendor_raw.to_ascii_lowercase()) {
        Some(canonical) => canonical.to_string(),
        None => vendor_raw
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim()
            .to_string(),
    };
    if invalid_vendor_token(&vendor) {
        return None;
    }
    let model = mpart.and_then(|m| {
        let mlower = m.to_ascii_lowercase();
        let cut = ["rev:", "type:"]
            .iter()
            .filter_map(|k| mlower.find(k))
            .min()
            .unwrap_or(mlower.len());
        let val = m[..cut].trim();
        if plausible_model(val) { Some(val.to_string()) } else { None }
    });
    Some(StorageIdentity {
        storage_type: "ufs".to_string(),
        vendor: Some(vendor),
        model,
        raw_line: clip_line(line),
    })
}

/// 解析 eMMC 内核扫描行：`mmcblk0: mmc0:0001 8GTF4R 29.1 GiB`。
fn parse_mmcblk_line(line: &str) -> Option<StorageIdentity> {
    let lower = line.to_ascii_lowercase();
    let mut from = 0usize;
    while let Some(rel) = lower[from..].find("mmcblk0:") {
        let start = from + rel;
        let after = start + "mmcblk0:".len();
        let rest = &line[after..];
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        if tokens.len() >= 2 && tokens[0].starts_with("mmc") && tokens[0].contains(':') {
            let model = tokens[1]
                .trim()
                .trim_matches(|c: char| matches!(c, ',' | ')' | '(' | ';'));
            if plausible_model(model) {
                return Some(StorageIdentity {
                    storage_type: "emmc".to_string(),
                    vendor: None,
                    model: Some(model.to_string()),
                    raw_line: clip_line(line),
                });
            }
        }
        from = after;
    }
    None
}

/// 从一行里挑出最像「芯片型号」的 token（同时含字母+数字，排除驱动/芯片型号噪声）。
fn extract_model_token(line: &str) -> Option<String> {
    let cleaned: String = line
        .chars()
        .map(|c| {
            if matches!(c, '[' | ']' | '(' | ')' | ',' | ':' | ';' | '"' | '\'' | '=' | '{' | '}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    for tok in cleaned.split_whitespace() {
        let t = tok.trim_matches(|c: char| matches!(c, '.' | '-' | '+'));
        if t.len() < 4 || t.len() > 28 {
            continue;
        }
        if !t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            continue;
        }
        if !t.chars().any(|c| c.is_ascii_digit()) || !t.chars().any(|c| c.is_ascii_alphabetic()) {
            continue;
        }
        let lower = t.to_ascii_lowercase();
        if lower.starts_with("0x")
            || lower.starts_with("mmc")
            || lower.starts_with("ufs")
            || lower.starts_with("scsi")
            || lower.starts_with("sdhci")
            || lower.starts_with("lun")
            || lower.starts_with("pci")
            || lower.starts_with("soc")
            || lower.starts_with("msm")
            || (lower.starts_with("sm") && t.chars().any(|c| c.is_ascii_digit()))
        {
            continue;
        }
        // 纯十六进制地址 / 全 hex 的短 token 不像型号（型号通常含非 hex 字母）
        if t.chars().all(|c| c.is_ascii_hexdigit()) && t.len() <= 6 {
            continue;
        }
        return Some(t.to_string());
    }
    None
}

/// 解析一段 Android 诊断日志（dmesg / logcat / `/proc/scsi/scsi` 文本）。
pub fn parse_diagnostic_text(text: &str) -> StorageIdentity {
    if text.trim().is_empty() {
        return StorageIdentity::default();
    }
    // ① 结构化优先：SCSI Direct-Access 行、Vendor/Model 行（UFS 字库厂商最可靠来源）。
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(id) = parse_scsi_direct_access_line(t) {
            return id;
        }
        if let Some(id) = parse_vendor_model_line(t) {
            return id;
        }
    }
    // ② eMMC 扫描行 + 存储上下文里的厂牌关键字。
    let mut emmc = StorageIdentity::default();
    let mut found = StorageIdentity::default();
    let mut type_only: Option<&'static str> = None;
    for line in text.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Some(id) = parse_mmcblk_line(t) {
            if emmc.model.is_none() {
                emmc = id;
            }
        }
        let lower = t.to_ascii_lowercase();
        if let Some(ty) = storage_context(&lower) {
            if type_only.is_none() {
                type_only = Some(ty);
            }
            if non_storage_line(&lower) {
                continue;
            }
            if found.vendor.is_none() {
                if let Some(vendor) = find_known_brand(&lower) {
                    found.storage_type = ty.to_string();
                    found.vendor = Some(vendor.to_string());
                    found.model = extract_model_token(t);
                    found.raw_line = clip_line(t);
                }
            }
        }
    }
    let mut out = found;
    if out.storage_type.is_empty() {
        out.storage_type = emmc.storage_type.clone();
    }
    if out.model.is_none() {
        out.model = emmc.model.clone();
    }
    if out.storage_type.is_empty() {
        if let Some(ty) = type_only {
            out.storage_type = ty.to_string();
        }
    }
    if out.raw_line.is_empty() && !emmc.raw_line.is_empty() {
        out.raw_line = emmc.raw_line;
    }
    out
}

// ───────────────────────── 纯解析：sysfs / debugfs ─────────────────────────

fn parse_hex_u32(raw: &str) -> Option<u32> {
    let s = raw.trim();
    let s = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    let hex: String = s.chars().take_while(|c| c.is_ascii_hexdigit()).collect();
    if hex.is_empty() {
        None
    } else {
        u32::from_str_radix(&hex, 16).ok()
    }
}

fn parse_cid_mid(cid: &str) -> Option<u32> {
    let hex: String = cid.chars().filter(|c| c.is_ascii_hexdigit()).take(2).collect();
    if hex.len() != 2 {
        return None;
    }
    u32::from_str_radix(&hex, 16).ok()
}

/// eMMC `manfid`（JEDEC 厂商 ID）→ 规范厂商名。
pub fn manfid_vendor(mid: u32) -> Option<&'static str> {
    match mid & 0xFFFF {
        0x0002 | 0x0003 | 0x0045 => Some("SANDISK"),
        0x0011 => Some("TOSHIBA"),
        0x0013 | 0x00FE => Some("MICRON"),
        0x0015 => Some("SAMSUNG"),
        0x0070 => Some("KINGSTON"),
        0x0088 => Some("FORESEE"),
        0x0090 => Some("SK HYNIX"),
        0x009B => Some("YMTC"),
        _ => None,
    }
}

/// UFS `wManufactureID`（描述符里按小端打印成 `0xce01` 这类值）→ 规范厂商名。
/// 优先按小端交换后匹配；也兼容已经是大端值的输出。
pub fn ufs_manufacturer_vendor(raw: u16) -> Option<&'static str> {
    for candidate in [raw.swap_bytes(), raw] {
        match candidate {
            0x01AD => return Some("SK HYNIX"),
            0x01CE => return Some("SAMSUNG"),
            0x012C => return Some("MICRON"),
            0x0198 => return Some("KIOXIA"),
            0x0145 => return Some("WESTERN DIGITAL"),
            _ => {}
        }
    }
    None
}

/// 解析我们自己的 sysfs 采集脚本输出（`SCSI_VENDOR:` / `EMMC_NAME:` / `EMMC_MANFID:` 等），
/// 同时兼容直接贴进来的 `/proc/scsi/scsi` 原文。
pub fn parse_sysfs_dump(text: &str) -> StorageIdentity {
    let mut id = parse_diagnostic_text(text);
    let mut emmc_name: Option<String> = None;
    let mut emmc_manfid: Option<u32> = None;
    let mut emmc_cid: Option<String> = None;
    let mut emmc_is_mmc = false;

    for raw in text.lines() {
        let line = raw.trim();
        if let Some(v) = line.strip_prefix("SCSI_VENDOR:") {
            let v = v.trim();
            if id.vendor.is_none() && !invalid_vendor_token(v) {
                id.vendor = Some(v.to_string());
                id.storage_type = "ufs".to_string();
            }
        } else if let Some(v) = line.strip_prefix("SCSI_MODEL:") {
            let v = v.trim();
            if id.model.is_none() && plausible_model(v) {
                id.model = Some(v.to_string());
                if id.storage_type.is_empty() {
                    id.storage_type = "ufs".to_string();
                }
            }
        } else if let Some(v) = line.strip_prefix("EMMC_NAME:") {
            let v = v.trim();
            if !v.is_empty() {
                emmc_name = Some(v.to_string());
            }
        } else if let Some(v) = line.strip_prefix("EMMC_MANFID:") {
            emmc_manfid = parse_hex_u32(v);
        } else if let Some(v) = line.strip_prefix("EMMC_CID:") {
            let v = v.trim();
            if !v.is_empty() {
                emmc_cid = Some(v.to_string());
            }
        } else if let Some(v) = line.strip_prefix("EMMC_TYPE:") {
            if v.trim().eq_ignore_ascii_case("mmc") {
                emmc_is_mmc = true;
            }
        }
    }

    let has_emmc = emmc_name.is_some() || emmc_manfid.is_some() || emmc_cid.is_some() || emmc_is_mmc;
    if has_emmc {
        if id.vendor.is_none() {
            if id.storage_type.is_empty() || emmc_name.is_some() || emmc_is_mmc {
                id.storage_type = "emmc".to_string();
            }
            if id.model.is_none() {
                id.model = emmc_name.clone();
            }
            let mut vendor = emmc_manfid.and_then(manfid_vendor).map(str::to_string);
            if vendor.is_none() {
                if let Some(cid) = &emmc_cid {
                    if let Some(mid) = parse_cid_mid(cid) {
                        vendor = manfid_vendor(mid).map(str::to_string);
                    }
                }
            }
            id.vendor = vendor;
        } else if id.model.is_none() && id.storage_type == "emmc" {
            id.model = emmc_name;
        }
    }
    id
}

/// 解析 `dump_device_desc`（UFS 设备描述）：取 `wManufactureID`。
pub fn parse_ufs_device_desc(text: &str) -> StorageIdentity {
    let lower = text.to_ascii_lowercase();
    let mut id = StorageIdentity::default();
    if lower.contains("ufs")
        || lower.contains("wmanufactureid")
        || lower.contains("bnumberlu")
        || lower.contains("wspecversion")
    {
        id.storage_type = "ufs".to_string();
    }
    for line in text.lines() {
        let lower_line = line.to_ascii_lowercase();
        if let Some(pos) = lower_line.find("manufactureid") {
            let after = &line[pos..];
            let after_lower = after.to_ascii_lowercase();
            if let Some(hpos) = after_lower.find("0x") {
                let hex: String = after[hpos + 2..]
                    .chars()
                    .take_while(|c| c.is_ascii_hexdigit())
                    .collect();
                if let Ok(raw) = u16::from_str_radix(&hex, 16) {
                    if let Some(vendor) = ufs_manufacturer_vendor(raw) {
                        id.vendor = Some(vendor.to_string());
                        id.raw_line = clip_line(line);
                    }
                }
            }
        }
    }
    id
}

/// 解析 `dump_string_desc`（UFS 字符串描述）：厂商名 + 可辨认的型号串。
pub fn parse_ufs_string_desc(text: &str) -> StorageIdentity {
    if text.trim().is_empty() {
        return StorageIdentity::default();
    }
    let mut id = StorageIdentity::default();
    let lower = text.to_ascii_lowercase();
    if let Some(vendor) = find_known_brand(&lower) {
        id.vendor = Some(vendor.to_string());
        id.storage_type = "ufs".to_string();
    }
    // 字符串描述里常见 `"SAMSUNG"` / `"KLUFG8RHHD-B0G4"` 这样的整串；挑一个像型号的。
    for raw in text.lines() {
        let candidate = raw.trim().trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';'));
        if candidate.contains(' ') || candidate.len() < 4 {
            continue;
        }
        if plausible_model(candidate) && find_known_brand(&candidate.to_ascii_lowercase()).is_none() {
            id.model = Some(candidate.to_string());
            id.storage_type = "ufs".to_string();
            break;
        }
    }
    id
}

/// 解析我们的 UFS debugfs 合并脚本输出（`@DESC` 与 `@STR` 两段）。
pub fn parse_ufs_debugfs_dump(text: &str) -> StorageIdentity {
    let (desc, strings) = match text.split_once("@STR") {
        Some((a, b)) => (a, b),
        None => (text, ""),
    };
    let mut id = parse_ufs_device_desc(desc);
    let sid = parse_ufs_string_desc(strings);
    if id.vendor.is_none() {
        id.vendor = sid.vendor;
    }
    if id.model.is_none() {
        id.model = sid.model;
    }
    if id.storage_type.is_empty() && (id.vendor.is_some() || id.model.is_some()) {
        id.storage_type = "ufs".to_string();
    }
    id
}

// ───────────────────────── 合并 ─────────────────────────

fn merge_identity(dst: &mut StorageIdentity, src: &StorageIdentity) {
    if dst.storage_type.is_empty() && !src.storage_type.is_empty() {
        dst.storage_type = src.storage_type.clone();
    }
    if dst.vendor.is_none() && src.vendor.is_some() {
        dst.vendor = src.vendor.clone();
    }
    if dst.model.is_none() && src.model.is_some() {
        dst.model = src.model.clone();
    }
    if dst.raw_line.is_empty() && !src.raw_line.is_empty() {
        dst.raw_line = src.raw_line.clone();
    }
}

fn display_storage_type(storage_type: &str) -> String {
    match storage_type.trim().to_ascii_lowercase().as_str() {
        "ufs" => "UFS".to_string(),
        "emmc" => "eMMC".to_string(),
        "" => String::new(),
        other => other.to_ascii_uppercase(),
    }
}

// ───────────────────────── 设备侧探测 ─────────────────────────

fn shell_text(paths: &tools::ToolsPaths, serial: &str, script: &str, secs: u64) -> Result<String, String> {
    let out = tools::adb_shell_timeout(paths, serial, script, Duration::from_secs(secs))?;
    let text = out.combined();
    let lower = text.to_ascii_lowercase();
    let denied = lower.contains("permission denied")
        || lower.contains("operation not permitted")
        || lower.contains("klogctl")
        || lower.contains("access denied")
        || lower.contains("not permitted");
    if denied {
        return Err("权限被系统限制".to_string());
    }
    if !out.ok {
        let t = text.trim();
        if t.is_empty() {
            return Err(format!("命令退出码 {:?}", out.status));
        }
        if t.lines().count() <= 4 && t.len() < 240 {
            return Err(t.to_string());
        }
    }
    Ok(text)
}

fn non_empty_text(text: &str) -> bool {
    !text.trim().is_empty()
}

fn ufs_debugfs_meaningful(text: &str) -> bool {
    text.lines().any(|l| {
        let t = l.trim();
        !t.is_empty()
            && t != "@DESC"
            && t != "@STR"
            && !t.starts_with("cat:")
            && !t.starts_with("sh:")
            && !t.contains("No such file")
    })
}

fn sysfs_dump_meaningful(text: &str) -> bool {
    if text.lines().any(|l| l.trim().starts_with("Vendor:")) {
        return true;
    }
    for line in text.lines() {
        let t = line.trim();
        for prefix in [
            "SCSI_VENDOR:",
            "SCSI_MODEL:",
            "EMMC_NAME:",
            "EMMC_MANFID:",
            "EMMC_CID:",
            "EMMC_TYPE:",
        ] {
            if let Some(v) = t.strip_prefix(prefix) {
                if !v.trim().is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

fn try_sources(
    paths: &tools::ToolsPaths,
    serial: &str,
    commands: &[(&str, u64)],
    meaningful: fn(&str) -> bool,
) -> Result<String, String> {
    let mut last_err = String::from("没有读取到内容");
    for (script, secs) in commands {
        match shell_text(paths, serial, script, *secs) {
            Ok(text) if meaningful(&text) => return Ok(text),
            Ok(_) => last_err = "没有读取到内容".to_string(),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

fn finish_report(identity: StorageIdentity, sources: &[&'static str]) -> ProbeReport {
    let title = identity.brand_title();
    let source = sources.join(" + ");
    let mut detail = String::new();
    if !title.is_empty() {
        detail.push_str(&format!("字库牌子：{title}\n"));
        if let Some(vendor) = &identity.vendor {
            detail.push_str(&format!("厂商原文：{vendor}\n"));
        }
        let ty = display_storage_type(&identity.storage_type);
        if !ty.is_empty() {
            detail.push_str(&format!("类型：{ty}\n"));
        }
        if let Some(model) = &identity.model {
            detail.push_str(&format!("型号：{model}\n"));
        }
        if !source.is_empty() {
            detail.push_str(&format!("来源：{source}\n"));
        }
        if !identity.raw_line.is_empty() {
            detail.push_str(&format!("诊断日志：{}\n", identity.raw_line));
        }
    } else if identity.has_any() {
        let ty = display_storage_type(&identity.storage_type);
        if !ty.is_empty() {
            detail.push_str(&format!("类型：{ty}\n"));
        }
        if let Some(model) = &identity.model {
            detail.push_str(&format!("型号：{model}\n"));
        }
        if !source.is_empty() {
            detail.push_str(&format!("来源：{source}\n"));
        }
    }
    ProbeReport {
        identity,
        title,
        source,
        error: None,
        detail,
    }
}

fn absorb_into(
    id: &mut StorageIdentity,
    sources: &mut Vec<&'static str>,
    incoming: StorageIdentity,
    source: &'static str,
) -> bool {
    let before_vendor = id.vendor.is_some();
    let before_model = id.model.is_some();
    let before_type = !id.storage_type.is_empty();
    merge_identity(id, &incoming);
    let contributed = (!before_vendor && id.vendor.is_some())
        || (!before_model && id.model.is_some())
        || (!before_type && !id.storage_type.is_empty());
    if contributed && !sources.contains(&source) {
        sources.push(source);
    }
    contributed
}

fn probe_device(
    paths: &tools::ToolsPaths,
    serial: &str,
    emit: &mut dyn FnMut(&str, i32),
) -> ProbeReport {
    let mut id = StorageIdentity::default();
    let mut sources: Vec<&'static str> = Vec::new();

    // ① 内核诊断日志 dmesg（权限受限时尝试 su -c dmesg）
    emit("正在读取内核诊断日志（dmesg）…", 0);
    match try_sources(
        paths,
        serial,
        &[("dmesg", 6), ("su -c dmesg", 6)],
        non_empty_text,
    ) {
        Ok(text) => {
            let parsed = parse_diagnostic_text(&text);
            let lines = text.lines().count();
            let model_before = id.model.clone();
            absorb_into(&mut id, &mut sources, parsed, "内核诊断日志（dmesg）");
            if id.vendor.is_some() {
                emit(&format!("内核诊断日志 dmesg：读取 {lines} 行，已定位存储芯片信息"), 1);
                return finish_report(id, &sources);
            } else if let Some(model) = id
                .model
                .clone()
                .filter(|m| model_before.as_deref() != Some(m.as_str()))
            {
                emit(&format!("内核诊断日志 dmesg：读取 {lines} 行，识别到存储型号 {model}，继续查找厂商…"), 0);
            } else {
                emit(&format!("内核诊断日志 dmesg：读取 {lines} 行，未包含存储芯片厂商信息，继续查找…"), 0);
            }
        }
        Err(e) => {
            emit(&format!("内核诊断日志 dmesg 读取受限（{e}），改试其它诊断日志…"), 2);
        }
    }

    // ② logcat 内核日志缓冲区
    emit("正在读取内核日志缓冲区（logcat -b kernel）…", 0);
    match try_sources(
        paths,
        serial,
        &[("logcat -d -b kernel -t 20000", 8)],
        non_empty_text,
    ) {
        Ok(text) => {
            let parsed = parse_diagnostic_text(&text);
            let lines = text.lines().count();
            absorb_into(&mut id, &mut sources, parsed, "内核日志缓冲区（logcat）");
            if id.vendor.is_some() {
                emit(&format!("内核日志缓冲区 logcat：读取 {lines} 行，已定位存储芯片信息"), 1);
                return finish_report(id, &sources);
            }
            emit(&format!("内核日志缓冲区 logcat：读取 {lines} 行，未定位到字库厂商，继续查找…"), 0);
        }
        Err(e) => {
            emit(&format!("内核日志缓冲区 logcat 读取受限（{e}），改试系统诊断日志…"), 2);
        }
    }

    // ③ logcat 全缓冲区（部分 OEM 把启动期存储诊断写进 main/system 日志）
    if id.vendor.is_none() {
        emit("正在读取系统诊断日志（logcat）…", 0);
        match try_sources(
            paths,
            serial,
            &[("logcat -d -b all -t 20000", 10)],
            non_empty_text,
        ) {
            Ok(text) => {
                let parsed = parse_diagnostic_text(&text);
                let lines = text.lines().count();
                absorb_into(&mut id, &mut sources, parsed, "系统诊断日志（logcat）");
                if id.vendor.is_some() {
                    emit(&format!("系统诊断日志 logcat：读取 {lines} 行，已定位存储芯片信息"), 1);
                    return finish_report(id, &sources);
                }
                emit(&format!("系统诊断日志 logcat：读取 {lines} 行，未定位到字库厂商，继续查找…"), 0);
            }
            Err(e) => {
                emit(&format!("系统诊断日志 logcat 读取受限（{e}），改试 UFS 设备描述…"), 2);
            }
        }
    }

    // ④ UFS debugfs 设备描述（root 设备可读；普通设备跳过）
    if id.vendor.is_none() {
        emit("正在读取 UFS 设备描述（debugfs）…", 0);
        const PLAIN: &str = "echo @DESC; cat /sys/kernel/debug/ufs/dump_device_desc 2>/dev/null; echo @STR; cat /sys/kernel/debug/ufs/dump_string_desc 2>/dev/null";
        const SU: &str = "su -c 'echo @DESC; cat /sys/kernel/debug/ufs/dump_device_desc 2>/dev/null; echo @STR; cat /sys/kernel/debug/ufs/dump_string_desc 2>/dev/null'";
        match try_sources(
            paths,
            serial,
            &[(PLAIN, 5), (SU, 8)],
            ufs_debugfs_meaningful,
        ) {
            Ok(text) => {
                let parsed = parse_ufs_debugfs_dump(&text);
                absorb_into(&mut id, &mut sources, parsed, "UFS 设备描述（debugfs）");
                if id.vendor.is_some() {
                    emit("UFS 设备描述（debugfs）：已定位存储芯片信息", 1);
                    return finish_report(id, &sources);
                }
                emit("UFS 设备描述（debugfs）：未包含厂商信息，改试设备诊断节点…", 0);
            }
            Err(_) => {
                emit("UFS 设备描述不可读，改试设备诊断节点…", 0);
            }
        }
    }

    // ⑤ SCSI / sysfs 诊断节点兜底（eMMC manfid 等）
    if id.vendor.is_none() {
        emit("正在读取存储设备诊断节点（SCSI / sysfs）…", 0);
        const SYSFS: &str = "echo @SCSI; cat /proc/scsi/scsi 2>/dev/null; echo @UFS; for d in /sys/class/scsi_device/*/device /sys/block/sd*/device; do echo SCSI_VENDOR:$(cat $d/vendor 2>/dev/null); echo SCSI_MODEL:$(cat $d/model 2>/dev/null); done; echo @EMMC; echo EMMC_NAME:$(cat /sys/block/mmcblk0/device/name 2>/dev/null); echo EMMC_MANFID:$(cat /sys/block/mmcblk0/device/manfid 2>/dev/null); echo EMMC_CID:$(cat /sys/block/mmcblk0/device/cid 2>/dev/null); echo EMMC_TYPE:$(cat /sys/block/mmcblk0/device/type 2>/dev/null); echo @END";
        match try_sources(paths, serial, &[(SYSFS, 8)], sysfs_dump_meaningful) {
            Ok(text) => {
                let parsed = parse_sysfs_dump(&text);
                absorb_into(&mut id, &mut sources, parsed, "设备诊断节点（SCSI / sysfs）");
                if id.vendor.is_some() {
                    emit("设备诊断节点（SCSI / sysfs）：已定位存储芯片信息", 1);
                } else if id.has_any() {
                    emit("设备诊断节点（SCSI / sysfs）：读取到存储信息，但未匹配到厂商", 0);
                } else {
                    emit("设备诊断节点（SCSI / sysfs）：未读取到存储芯片信息", 0);
                }
            }
            Err(e) => {
                emit(&format!("存储设备诊断节点不可读（{e}）"), 2);
            }
        }
    }

    finish_report(id, &sources)
}

fn device_reason_from_states(states: &[(String, String)]) -> String {
    if states.iter().any(|(_, st)| st == "unauthorized") {
        return "设备未授权 USB 调试：请在手机上点「允许 USB 调试」后重试".to_string();
    }
    if states.iter().any(|(_, st)| st == "offline") {
        return "ADB 设备离线：请重新插拔数据线，确认手机已解锁亮屏后再试".to_string();
    }
    if states.iter().any(|(_, st)| st == "recovery") {
        return "设备当前在 Recovery 模式：请先重启进系统并打开 USB 调试".to_string();
    }
    if states.iter().any(|(_, st)| st == "sideload") {
        return "设备当前在 Sideload 模式：请先重启进系统并打开 USB 调试".to_string();
    }
    if states.iter().any(|(_, st)| st == "authorizing") {
        return "USB 调试正在授权中：请在手机上点「允许」后稍等几秒重试".to_string();
    }
    if !states.is_empty() {
        let desc = states
            .iter()
            .map(|(serial, st)| format!("{serial}（{st}）"))
            .collect::<Vec<_>>()
            .join("、");
        return format!("ADB 设备不在可用状态：{desc}");
    }
    "没有发现 ADB 设备：请连接手机并开启 USB 调试，在手机弹窗点「允许」后重试".to_string()
}

/// 自动选第一台 ADB 设备并读取字库牌子（诊断日志口径）。
pub fn probe_any_device(
    paths: &tools::ToolsPaths,
    emit: &mut dyn FnMut(&str, i32),
) -> ProbeReport {
    if !paths.adb_exists() {
        return ProbeReport {
            error: Some("缺少 adb.exe（随包工具未就绪），请重开客户端或使用完整安装包".to_string()),
            ..Default::default()
        };
    }
    let devices = match tools::adb_devices(paths) {
        Ok(list) => list,
        Err(e) => {
            return ProbeReport {
                error: Some(format!("读取 ADB 设备列表失败：{e}")),
                ..Default::default()
            };
        }
    };
    if devices.is_empty() {
        let states = tools::adb_device_states(paths);
        return ProbeReport {
            error: Some(device_reason_from_states(&states)),
            ..Default::default()
        };
    }
    let device = &devices[0];
    let name = if device.model.trim().is_empty() {
        device.product.trim().to_string()
    } else {
        device.model.trim().to_string()
    };
    if name.is_empty() {
        emit(&format!("已连接 ADB 设备：{}", device.serial), 0);
    } else {
        emit(&format!("已连接 ADB 设备：{name}（{}）", device.serial), 0);
    }
    probe_device(paths, &device.serial, emit)
}

/// 在界面操作日志里执行一次「用 ADB 读取字库牌子」：进度写普通日志，最终牌子用
/// level 4 的醒目结论行（`★ 字库牌子：三星 Samsung（UFS）`）收尾。
pub fn run_probe_to_sink(sink: &crate::edl_job::UiSink) -> (String, String) {
    sink.log("用 ADB 读取字库牌子：开始读取诊断日志…", 2);
    let paths = tools::ToolsPaths::detect();
    let mut emit = |text: &str, level: i32| sink.log(text, level);
    let report = probe_any_device(&paths, &mut emit);

    if let Some(err) = &report.error {
        sink.log(&format!("ADB 读取字库牌子失败：{err}"), 3);
        return ("ADB 读取字库牌子失败".to_string(), err.clone());
    }

    if report.brand_found() {
        let banner = crate::plain_text::brand_highlight_line(&report.title, &report.identity.storage_type);
        if !banner.is_empty() {
            sink.log(&banner, 4);
        }
        let title = report.title.clone();
        sink.set_info(move |app| {
            use slint::ComponentHandle as _;
            app.global::<crate::DeviceBridge>().set_storage_model(title.into());
        });
        let status = format!("字库牌子：{}", report.title);
        return (status, report.detail);
    }

    let mut why = String::from("诊断日志里没有找到存储芯片厂商信息");
    if let Some(model) = &report.identity.model {
        why.push_str(&format!("（识别到型号 {}，厂商未匹配）", model));
    }
    sink.log(&format!("没有识别到字库牌子：{why}"), 3);
    ("未识别到字库牌子".to_string(), report.detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ufs_scsi_direct_access_line_like_miufsprobe() {
        let log = "[    1.140001] scsi 0:0:0:0: Direct-Access     SAMSUNG  KLUFG8RHHD-B0G4   0001 PQ: 0 ANSI: 6\n";
        let id = parse_diagnostic_text(log);
        assert_eq!(id.storage_type, "ufs");
        assert_eq!(id.vendor.as_deref(), Some("SAMSUNG"));
        assert_eq!(id.model.as_deref(), Some("KLUFG8RHHD-B0G4"));
        assert_eq!(id.brand_title(), "三星 Samsung");
    }

    #[test]
    fn parses_scsi_proc_vendor_model_line() {
        let proc = "Attached devices:\nHost: scsi0 Channel: 00 Id: 00 Lun: 00\n  Vendor: SK Hynix  Model: H28U62301AMR   Rev: 0001\n  Type:   Direct-Access\n";
        let id = parse_diagnostic_text(proc);
        assert_eq!(id.storage_type, "ufs");
        assert_eq!(id.vendor.as_deref(), Some("SK HYNIX"));
        assert_eq!(id.model.as_deref(), Some("H28U62301AMR"));
        assert_eq!(id.brand_title(), "SK 海力士 SK hynix");
        let full = parse_diagnostic_text("ufs: SK Hynix H28U62301AMR controller ready\n");
        assert_eq!(full.vendor.as_deref(), Some("SK HYNIX"));
        assert_eq!(full.brand_title(), "SK 海力士 SK hynix");
    }

    #[test]
    fn heuristic_ufs_line_finds_micron() {
        let log = "[    1.200000] ufshcd-qcom 1d84000.ufshc: ufs: MICRON MT2561\n";
        let id = parse_diagnostic_text(log);
        assert_eq!(id.storage_type, "ufs");
        assert_eq!(id.vendor.as_deref(), Some("MICRON"));
        assert_eq!(id.model.as_deref(), Some("MT2561"));
        assert_eq!(id.brand_title(), "美光 Micron");
    }

    #[test]
    fn emmc_dmesg_model_merges_with_sysfs_manfid() {
        let log = "[    1.530] mmcblk0: mmc0:0001 8GTF4R 29.1 GiB\n";
        let from_log = parse_diagnostic_text(log);
        assert_eq!(from_log.storage_type, "emmc");
        assert_eq!(from_log.model.as_deref(), Some("8GTF4R"));
        assert!(from_log.vendor.is_none());

        let dump = "EMMC_NAME:8GTF4R\nEMMC_MANFID:0x000045\nEMMC_CID:4501004d\nEMMC_TYPE:MMC\n";
        let sysfs = parse_sysfs_dump(dump);
        assert_eq!(sysfs.vendor.as_deref(), Some("SANDISK"));
        assert_eq!(sysfs.model.as_deref(), Some("8GTF4R"));
        assert_eq!(sysfs.brand_title(), "闪迪 SanDisk");

        let mut merged = from_log;
        merge_identity(&mut merged, &sysfs);
        assert_eq!(merged.brand_title(), "闪迪 SanDisk");
    }

    #[test]
    fn sysfs_emmc_manfid_samsung_and_cid_fallback() {
        let samsung = parse_sysfs_dump("EMMC_MANFID:0x000015\nEMMC_TYPE:MMC\nEMMC_NAME:Q2J55L\n");
        assert_eq!(samsung.vendor.as_deref(), Some("SAMSUNG"));
        assert_eq!(samsung.brand_title(), "三星 Samsung");
        let by_cid = parse_sysfs_dump("EMMC_CID:90014a484147346132\nEMMC_TYPE:MMC\n");
        assert_eq!(by_cid.vendor.as_deref(), Some("SK HYNIX"));
        assert_eq!(by_cid.brand_title(), "SK 海力士 SK hynix");
    }

    #[test]
    fn ufs_debugfs_descriptor_reads_manufacture_id() {
        let text = "@DESC\nDevice Descriptor: wManufactureID = 0xce01\nwSpecVersion = 0x0300\n@STR\nSAMSUNG\nKLUFG8RHHD-B0G4\n";
        let id = parse_ufs_debugfs_dump(text);
        assert_eq!(id.storage_type, "ufs");
        assert_eq!(id.vendor.as_deref(), Some("SAMSUNG"));
        assert_eq!(id.brand_title(), "三星 Samsung");
        assert_eq!(parse_ufs_device_desc("wManufactureID = 0xad01").brand_title(), "SK 海力士 SK hynix");
        assert_eq!(parse_ufs_device_desc("wManufactureID = 0x2c01").brand_title(), "美光 Micron");
        assert_eq!(parse_ufs_device_desc("wManufactureID = 0x9801").brand_title(), "铠侠 Kioxia");
        assert_eq!(parse_ufs_device_desc("wManufactureID = 0x4501").brand_title(), "西部数据 Western Digital");
    }

    #[test]
    fn sysfs_ufs_vendor_and_model_lines() {
        let dump = "@SCSI\n@UFS\nSCSI_VENDOR:KIOXIA\nSCSI_MODEL:THGJFAT0T44BAIL\n@EMMC\n@END\n";
        let id = parse_sysfs_dump(dump);
        assert_eq!(id.storage_type, "ufs");
        assert_eq!(id.vendor.as_deref(), Some("KIOXIA"));
        assert_eq!(id.model.as_deref(), Some("THGJFAT0T44BAIL"));
        assert_eq!(id.brand_title(), "铠侠 Kioxia");
    }

    #[test]
    fn ignores_usb_drives_and_noise() {
        let log = "usb-storage 1-1:1.0: Direct-Access     USB      SanDisk 3.2Gen1\n\
                   [ 2.0] camera sensor samsung s5k3l8 registered\n\
                   [ 2.1] bq27z561 battery charger samsung\n";
        let id = parse_diagnostic_text(log);
        assert!(id.vendor.is_none(), "U 盘 / 相机 / 充电 IC 的 Samsung 不能当字库牌子");
        assert!(id.model.is_none());
    }

    #[test]
    fn type_only_when_log_has_storage_but_no_vendor() {
        let log = "[ 1.0] ufshcd-qcom 1d84000.ufshc: ufs device initialized\n";
        let id = parse_diagnostic_text(log);
        assert_eq!(id.storage_type, "ufs");
        assert!(id.vendor.is_none());
        assert!(id.brand_title().is_empty());
    }

    #[test]
    fn unknown_vendor_falls_back_to_raw_name() {
        let id = StorageIdentity {
            storage_type: "ufs".into(),
            vendor: Some("SPCC".into()),
            ..Default::default()
        };
        assert_eq!(id.brand_title(), "SPCC");
    }
}
