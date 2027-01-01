//! 「小米字库牌子」—— MiUfsProbe（酷安@皓皓的小月，「FDL · 9008 UFS 查询」）的逐字符同口径移植。
//!
//! 与 `chip::parse_storage_vendor_line` 的区别：那份是给 Firehose 观测用的宽松解析；
//! 本模块是**字库牌子功能**用的 MiUfsProbe 原版口径（2026-12-31 起对齐）：
//!   · `StorageProbeResult.FromText`：
//!       - 带厂商：`INFO:\s*(ufs|emmc)\s*:\s*([^"<\r\n]+)`（忽略大小写）
//!         → `storage_type` **小写**（`ToLowerInvariant`）；`vendor` **只 Trim**（不转大写、不去标点）
//!       - 只有类型：`INFO:\s*(ufs|emmc)(?=["<\r\n])`（lookahead **不含** `$`：结尾无终止符不算）
//!       - 序列号：`Chip serial num \(([^)]+)\)`（单空格、紧跟左括号）
//!   · `FirehoseProbe.Probe`：没有 INFO 行时 `raw_line` = 压缩后的回包（空白折叠、
//!     trim、超过 180 字符截断加 `...`）
//!   · `ProgramHost`：固件目录里挑引导文件（ProgrammerPattern → lite/devprg/其它 排序 → 名称序）
//!   · `MainForm.GetPortDevices`：9008 端口判据（名字含 9008 / QDLoader / Qualcomm HS-USB，
//!     或 PNPDeviceID 含 `VID_05C6&PID_9008`）+ 端口号自然序
//!
//! 厂牌中文/英文名表沿用 C++ `StorageBrandProbe` 的 kBrands（原版只显示厂商原串，
//! 中文名是 KunClient 的展示增强；包含匹配、忽略大小写）。

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// 一次字库探测的解析结果（与 MiUfsProbe `StorageProbeResult` 字段一一对应）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageBrandResult {
    /// `"ufs"` / `"emmc"`（原版 `ToLowerInvariant`，**小写**）。
    pub storage_type: String,
    /// 厂商原串，只做 Trim（保留原始大小写与标点，如 `SAMSUNG` / `Micron B34AME1`）。
    pub vendor: Option<String>,
    /// `Chip serial num (…)` 里括号内的内容，Trim 后原样保留。
    pub chip_serial: Option<String>,
    /// 命中的 `INFO:` 原文（trim）；没有 INFO 行时为压缩后的整包回包（≤180 字符 + `...`）。
    pub raw_line: String,
}

impl StorageBrandResult {
    pub fn is_empty(&self) -> bool {
        self.storage_type.is_empty() && self.vendor.is_none() && self.chip_serial.is_none()
    }
}

fn is_regex_ws(c: char) -> bool {
    // .NET `\s` 在 ASCII 文本上的等价集合（此处只用于设备回包，够用）
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c')
}

/// FirehoseProbe.Compact：空白折叠成单空格、trim；超过 180 字符截断并加 "..."。
pub fn compact(text: &str) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    let mut collapsed = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if is_regex_ws(ch) {
            if !in_space {
                collapsed.push(' ');
                in_space = true;
            }
        } else {
            collapsed.push(ch);
            in_space = false;
        }
    }
    let collapsed = collapsed.trim();
    if collapsed.chars().count() > 180 {
        let head: String = collapsed.chars().take(180).collect();
        format!("{head}...")
    } else {
        collapsed.to_string()
    }
}

/// 查 `INFO:` 后在指定位置起跳过 `\s*`，返回跳过后字节下标。
fn skip_ws(text: &str, mut at: usize) -> usize {
    for (offset, ch) in text[at..].char_indices() {
        if !is_regex_ws(ch) {
            return at + offset;
        }
        at += 0;
        let _ = offset;
    }
    text.len()
}

fn match_kind_ci(rest: &str) -> Option<(usize, &'static str)> {
    let lower_prefix: String = rest.chars().take(4).collect::<String>().to_ascii_lowercase();
    if lower_prefix.starts_with("emmc") {
        return Some((4, "emmc"));
    }
    if lower_prefix.starts_with("ufs") {
        return Some((3, "ufs"));
    }
    None
}

/// `StorageProbeResult.FromText` + `FirehoseProbe.Probe` 的 rawLine 兜底。
pub fn parse_storage_brand(text: &str) -> StorageBrandResult {
    let mut result = StorageBrandResult::default();
    if text.is_empty() {
        return result;
    }
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let lower_bytes = lower.as_bytes();

    // ── 带厂商：INFO:\s*(ufs|emmc)\s*:\s*([^"<\r\n]+) ──────────────────────
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find("info:") {
        let match_start = search_from + rel;
        let after_info = match_start + "info:".len();
        let kind_at = skip_ws(text, after_info);
        let Some((kind_len, kind)) = match_kind_ci(&text[kind_at..]) else {
            search_from = after_info;
            continue;
        };
        let after_kind = kind_at + kind_len;
        let colon_at = skip_ws(text, after_kind);
        if bytes.get(colon_at) == Some(&b':') {
            let value_at = skip_ws(text, colon_at + 1);
            let mut value_end = value_at;
            while value_end < text.len() {
                let ch = text[value_end..].chars().next().unwrap();
                if matches!(ch, '"' | '<' | '\r' | '\n') {
                    break;
                }
                value_end += ch.len_utf8();
            }
            if value_end > value_at {
                let value = &text[value_at..value_end];
                result.storage_type = kind.to_string();
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    result.vendor = Some(trimmed.to_string());
                }
                result.raw_line = text[match_start..value_end].trim().to_string();
                break;
            }
        }
        search_from = after_info;
    }
    let _ = lower_bytes;

    // ── 只有类型：INFO:\s*(ufs|emmc)(?=["<\r\n]) ──────────────────────────
    if result.storage_type.is_empty() {
        let mut search_from = 0usize;
        while let Some(rel) = lower[search_from..].find("info:") {
            let match_start = search_from + rel;
            let after_info = match_start + "info:".len();
            let kind_at = skip_ws(text, after_info);
            if let Some((kind_len, kind)) = match_kind_ci(&text[kind_at..]) {
                let after_kind = kind_at + kind_len;
                let next = text[after_kind..].chars().next();
                if matches!(next, Some('"' | '<' | '\r' | '\n')) {
                    result.storage_type = kind.to_string();
                    result.raw_line = text[match_start..after_kind].trim().to_string();
                    break;
                }
            }
            search_from = after_info;
        }
    }

    // ── 序列号：Chip serial num \(([^)]+)\)（单空格、忽略大小写）──────────
    if let Some(rel) = lower.find("chip serial num (") {
        let start = rel + "chip serial num (".len();
        if let Some(end_rel) = text[start..].find(')') {
            if end_rel > 0 {
                let serial = text[start..start + end_rel].trim();
                if !serial.is_empty() {
                    result.chip_serial = Some(serial.to_string());
                }
            }
        }
    }

    // ── 整包没有 INFO 行：rawLine = 压缩回包（FirehoseProbe.Probe 同款）───
    if result.raw_line.is_empty() {
        result.raw_line = compact(text);
    }
    result
}

// ── 厂牌中文 / 英文名（KunClient 展示增强；包含匹配、忽略大小写）──────────

struct BrandEntry {
    key: &'static str,
    zh: &'static str,
    en: &'static str,
}

const BRANDS: &[BrandEntry] = &[
    BrandEntry { key: "SAMSUNG", zh: "三星", en: "Samsung" },
    BrandEntry { key: "MICRON", zh: "美光", en: "Micron" },
    BrandEntry { key: "HYNIX", zh: "SK 海力士", en: "SK hynix" },
    BrandEntry { key: "KIOXIA", zh: "铠侠", en: "Kioxia" },
    BrandEntry { key: "TOSHIBA", zh: "铠侠", en: "Kioxia" },
    BrandEntry { key: "SANDISK", zh: "闪迪", en: "SanDisk" },
    BrandEntry { key: "WESTERN", zh: "西部数据", en: "Western Digital" },
    BrandEntry { key: "WDC", zh: "西部数据", en: "Western Digital" },
    BrandEntry { key: "YMTC", zh: "长江存储", en: "YMTC" },
    BrandEntry { key: "YANGTZE", zh: "长江存储", en: "YMTC" },
    BrandEntry { key: "LONGSYS", zh: "江波龙", en: "Longsys" },
    BrandEntry { key: "FORESEE", zh: "江波龙", en: "Longsys" },
    BrandEntry { key: "BIWIN", zh: "佰维", en: "BIWIN" },
    BrandEntry { key: "KINGSTON", zh: "金士顿", en: "Kingston" },
    BrandEntry { key: "NANYA", zh: "南亚", en: "Nanya" },
    BrandEntry { key: "WINBOND", zh: "华邦", en: "Winbond" },
    BrandEntry { key: "MACRONIX", zh: "旺宏", en: "Macronix" },
    BrandEntry { key: "ADATA", zh: "威刚", en: "ADATA" },
    BrandEntry { key: "PHISON", zh: "群联", en: "Phison" },
    BrandEntry { key: "SILICON MOTION", zh: "慧荣", en: "Silicon Motion" },
    BrandEntry { key: "SILICONMOTION", zh: "慧荣", en: "Silicon Motion" },
];

fn find_brand(vendor: &str) -> Option<&'static BrandEntry> {
    if vendor.trim().is_empty() {
        return None;
    }
    let upper = vendor.to_uppercase();
    BRANDS.iter().find(|entry| upper.contains(entry.key))
}

pub fn brand_chinese_name(vendor: &str) -> Option<&'static str> {
    find_brand(vendor).map(|entry| entry.zh)
}

pub fn brand_english_name(vendor: &str) -> Option<&'static str> {
    find_brand(vendor).map(|entry| entry.en)
}

/// 结果标题：中文名 + 英文名（"三星 Samsung"）；未知厂商回落原始串；空厂商返回空串。
pub fn storage_brand_title(result: &StorageBrandResult) -> String {
    let Some(vendor) = result.vendor.as_deref() else {
        return String::new();
    };
    match (brand_chinese_name(vendor), brand_english_name(vendor)) {
        (Some(zh), Some(en)) => format!("{zh} {en}"),
        (Some(zh), None) => zh.to_string(),
        _ => vendor.to_string(),
    }
}

// ── 引导文件挑选（MiUfsProbe ProgramHost 同口径）───────────────────────────

/// MiUfsProbe 的 ProgrammerPattern：
/// `^(prog_.*_firehose_.*|prog_.*firehose_.*|prog_firehose_.*\.elf|xbl_.*devprg_.*)$`（忽略大小写）。
pub fn matches_programmer_pattern(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let starts = |prefix: &str| lower.starts_with(prefix);
    if starts("prog_") && lower["prog_".len()..].contains("firehose_") {
        // 覆盖 prog_.*_firehose_.* 与 prog_.*firehose_.* 两条分支
        return true;
    }
    if starts("prog_firehose_") && lower.ends_with(".elf") {
        return true;
    }
    if starts("xbl_") && lower["xbl_".len()..].contains("devprg_") {
        return true;
    }
    false
}

/// 引导优先级：`prog_firehose_lite.elf` → 0；名字带 `devprg` → 1；其它 → 2。
pub fn programmer_rank(name: &str) -> i32 {
    let lower = name.to_ascii_lowercase();
    if lower == "prog_firehose_lite.elf" {
        0
    } else if lower.contains("devprg") {
        1
    } else {
        2
    }
}

/// 在固件目录里按 MiUfsProbe 的规则挑引导文件：
/// 1. `dir` 下一级子目录里第一个名字带 `images`（忽略大小写）的目录，没有就留在本层；
/// 2. 该目录下匹配 ProgrammerPattern 的文件，按 rank 再按文件名（忽略大小写）排序取第一个。
pub fn find_programmer_in_directory(dir: &Path) -> Option<PathBuf> {
    if dir.as_os_str().is_empty() || !dir.exists() {
        return None;
    }
    let mut image_dir = dir.to_path_buf();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if name.contains("images") {
                    image_dir = path;
                    break;
                }
            }
        }
    }
    let mut candidates: Vec<(i32, String, PathBuf)> = Vec::new();
    let entries = std::fs::read_dir(&image_dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !matches_programmer_pattern(&name) {
            continue;
        }
        candidates.push((programmer_rank(&name), name.to_ascii_lowercase(), path));
    }
    candidates.sort_by(|a, b| match a.0.cmp(&b.0) {
        Ordering::Equal => a.1.cmp(&b.1),
        other => other,
    });
    candidates.into_iter().next().map(|(_, _, path)| path)
}

// ── 9008 端口判据（MiUfsProbe MainForm.GetPortDevices 同口径）───────────────

/// 是否 Qualcomm 9008：`(vid, pid) == (0x05C6, 0x9008)`（对应原版 PNPDeviceID 的
/// `VID_05C6&PID_9008`），或设备名含 `9008` / `QDLoader` / `Qualcomm HS-USB`（忽略大小写）。
pub fn is_qualcomm_edl_port(vid_pid: Option<(u16, u16)>, device_text: &str) -> bool {
    if matches!(vid_pid, Some((0x05c6, 0x9008))) {
        return true;
    }
    let lower = device_text.to_ascii_lowercase();
    lower.contains("9008") || lower.contains("qdloader") || lower.contains("qualcomm hs-usb")
}

/// 端口自然序：取第一段数字；解析不出（或溢出 i32）排最后（原版 int.MaxValue）。
pub fn natural_port_key(port: &str) -> i32 {
    let digits: String = port.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return i32::MAX;
    }
    digits.parse::<i32>().unwrap_or(i32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_miufsprobe_from_text_exactly() {
        // 带厂商：storage_type 小写、vendor 只 Trim（保留原大小写）
        let r = parse_storage_brand("<response value=\"ACK\">INFO: ufs: SAMSUNG\n");
        assert_eq!(r.storage_type, "ufs");
        assert_eq!(r.vendor.as_deref(), Some("SAMSUNG"));
        assert_eq!(r.raw_line, "INFO: ufs: SAMSUNG");

        let r = parse_storage_brand("INFO: emmc: micron ");
        assert_eq!(r.storage_type, "emmc");
        assert_eq!(r.vendor.as_deref(), Some("micron"), "MiUfsProbe 只 Trim 不转大写");

        // 只有类型：类型后必须是 " < \r \n 之一；结尾无终止符不算
        let r = parse_storage_brand("<data><log value=\"INFO: emmc\"/>");
        assert_eq!(r.storage_type, "emmc");
        assert!(r.vendor.is_none());
        let r = parse_storage_brand("INFO: emmc");
        assert!(r.storage_type.is_empty(), "原版 lookahead 没有 $，结尾裸 INFO: emmc 不命中");
        assert_eq!(r.raw_line, "INFO: emmc", "无命中时 rawLine = 压缩回包");

        // 序列号：单空格 + 紧跟左括号；多空格不命中
        let r = parse_storage_brand("INFO: ufs: SK HYNIX\nChip serial num (0x1a2b3c4d)");
        assert_eq!(r.vendor.as_deref(), Some("SK HYNIX"));
        assert_eq!(r.chip_serial.as_deref(), Some("0x1a2b3c4d"));
        let r = parse_storage_brand("INFO: ufs: SAMSUNG\nChip  serial  num  (0xdead)");
        assert!(r.chip_serial.is_none(), "多空格不是 MiUfsProbe 口径");

        // 原版不 stripping 行尾标点
        let r = parse_storage_brand("INFO: ufs: TOSHIBA.");
        assert_eq!(r.vendor.as_deref(), Some("TOSHIBA."));
        assert_eq!(brand_chinese_name(r.vendor.as_deref().unwrap()), Some("铠侠"));

        // 不把 > 当厂商终止符（原版字符类是 ["<\r\n]）
        let r = parse_storage_brand("INFO: ufs: SAMSUNG>tail");
        assert_eq!(r.vendor.as_deref(), Some("SAMSUNG>tail"));
    }

    #[test]
    fn compacts_raw_reply_when_no_info_line() {
        let r = parse_storage_brand("  LOADER   READY\nWAITING  FOR  XML  ");
        assert!(r.is_empty());
        assert_eq!(r.raw_line, "LOADER READY WAITING FOR XML");
        let long: String = "ABCDEFGH".repeat(40); // 320 chars
        let r = parse_storage_brand(&long);
        assert_eq!(r.raw_line.chars().count(), 180 + 3);
        assert!(r.raw_line.ends_with("..."));
        assert_eq!(parse_storage_brand("").raw_line, "");
    }

    #[test]
    fn brand_titles() {
        let mut r = StorageBrandResult::default();
        r.vendor = Some("SAMSUNG".into());
        assert_eq!(storage_brand_title(&r), "三星 Samsung");
        r.vendor = Some("SAMSUNG ELECTRONICS".into());
        assert_eq!(storage_brand_title(&r), "三星 Samsung");
        r.vendor = Some("Micron B34AME1".into());
        assert_eq!(storage_brand_title(&r), "美光 Micron");
        r.vendor = Some("ACME".into());
        assert_eq!(storage_brand_title(&r), "ACME");
        r.vendor = None;
        assert_eq!(storage_brand_title(&r), "");
    }

    #[test]
    fn programmer_pattern_and_ranking() {
        assert!(matches_programmer_pattern("prog_firehose_lite.elf"));
        assert!(matches_programmer_pattern("prog_emmc_firehose_8953_ddr.mbn"));
        assert!(matches_programmer_pattern("prog_firehose_ddr.elf"));
        assert!(matches_programmer_pattern("xbl_s_devprg_ns.melf"));
        assert!(!matches_programmer_pattern("boot.img"));
        assert!(!matches_programmer_pattern("prog_ddr.elf"));

        assert_eq!(programmer_rank("prog_firehose_lite.elf"), 0);
        assert_eq!(programmer_rank("XBL_S_DEVPRG_NS.MELF"), 1);
        assert_eq!(programmer_rank("prog_firehose_ddr.elf"), 2);
    }

    #[test]
    fn finds_programmer_through_images_dir_and_ranks() {
        let root = std::env::temp_dir().join(format!("kun_brand_prog_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let images = root.join("miui_images_OS2");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("xbl_s_devprg_ns.melf"), b"x").unwrap();
        std::fs::write(images.join("boot.img"), b"x").unwrap();
        let picked = find_programmer_in_directory(&root).unwrap();
        assert!(picked.ends_with("xbl_s_devprg_ns.melf"), "从 ROM 根下钻到 images 子目录");

        // lite 优先于 devprg
        std::fs::write(images.join("prog_firehose_lite.elf"), b"x").unwrap();
        let picked = find_programmer_in_directory(&root).unwrap();
        assert!(picked.ends_with("prog_firehose_lite.elf"));
        let picked2 = find_programmer_in_directory(&images).unwrap();
        assert!(picked2.ends_with("prog_firehose_lite.elf"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn edl_port_criterion_and_natural_order() {
        assert!(is_qualcomm_edl_port(Some((0x05c6, 0x9008)), ""));
        assert!(is_qualcomm_edl_port(None, "Qualcomm HS-USB QDLoader 9008 (COM5)"));
        assert!(is_qualcomm_edl_port(None, "QUSB_BULK_CID:xxxx 9008"));
        assert!(!is_qualcomm_edl_port(None, "QUSB_BULK_CID:xxxx_SN:yyy"), "原版不认 QUSB_BULK 提示词");
        assert!(!is_qualcomm_edl_port(Some((0x0403, 0x6001)), "USB Serial Port (COM3)"));
        assert_eq!(natural_port_key("COM12"), 12);
        assert_eq!(natural_port_key("COM3"), 3);
        assert_eq!(natural_port_key("LPT1"), 1);
        assert_eq!(natural_port_key("no-digits"), i32::MAX);
    }
}
