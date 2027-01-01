//! 设备身份识别：Qualcomm 芯片名 ↔ msm_id 互查、厂商名、Programmer 芯片侦测。
//! 对应 C++ `core/DeviceIdentity.cpp` 与 Firehose `observeMessages` 里的正则群。
//! 正则全部改写为手写扫描（kun-edl 不引入 regex 依赖），语义与原实现对齐：
//!   · 芯片码：`(?:SM|MSM|SDM|APQ)[\s_-]?[0-9]{4,5}`，前后有单词边界；
//!   · `Chip serial num (0x…)` / `Chip ID (0x…)`（大小写不敏感）；
//!   · `INFO: ufs: SAMSUNG` / `INFO: emmc`（大小写不敏感，尾随引号/<或行尾均可）；
//!   · `MSM_ID: SM8550` 形态（冒号或等号）。

/// MSM_ID（低 24 位）→ 芯片代号（15d1 起按公开 bkerler/edl msmids 表）。
pub fn qualcomm_chip_from_msm_id(msm_id: &str) -> Option<&'static str> {
    let id = normalized_msm_id(msm_id)?;
    match id {
        0x08b0e1 => Some("SDM845"),
        0x0a50e1 | 0x0a60e1 => Some("SM8150"),
        0x0c30e1 | 0x0ce0e1 | 0x1560e1 => Some("SM8250"),
        0x11e0e1 | 0x1430e1 => Some("SM7250"),
        0x12a0e1 | 0x12b0e1 => Some("SM7125"),
        0x1350e1 | 0x1420e1 | 0x1520e1 | 0x19e0e1 => Some("SM8350"),
        0x28c0e1 => Some("SM8550"),
        // 联想 Y700-3（第三代骁龙 8 / SM8650，内部代号 Lanai）真机 Sahara
        // ChipIdV3 返回的 msm_id。以前表里没有，UI 只能显示原始 "002280E1"。
        0x2280e1 => Some("SM8650"),
        _ => None,
    }
}

/// `0x28c0e1` / `28C0E1` / `00ZX…` → 低 24 位数值。带 0x 与不带皆可；非法返回 None。
pub fn normalized_msm_id(text: &str) -> Option<u32> {
    let trimmed = text.trim();
    let body = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    let parsed = u64::from_str_radix(body, 16).ok()?;
    Some((parsed & 0x00ff_ffff) as u32)
}

/// 把任意的芯片线索（`SM8350`、`SM8350 (Snapdragon 888)`、`0x001350e1`）
/// 归一成芯片代号；识别不了（如新平台的未知 msm_id `001CA0E1`）返回 `None`。
pub fn resolve_chip_code(text: &str) -> Option<String> {
    normalize_qualcomm_chip_name(text)
        .or_else(|| qualcomm_chip_from_msm_id(text).map(str::to_string))
}

/// 从 Sahara `DeviceInfo` 的 `model` / `msm_id` 推导芯片代号。
///
/// 只认能明确识别的平台；未知硬件 ID 返回 `None`（调用方据此 fail-closed，
/// 不把未知新芯片当成老芯片去尝试内置签名）。
pub fn chip_code_from_device_info(model: &str, msm_id: &str) -> Option<String> {
    resolve_chip_code(model).or_else(|| resolve_chip_code(msm_id))
}

/// 芯片码（如 `SM8550`）→ 带括号的展示名。
pub fn qualcomm_chip_display_name(chip_name: &str) -> String {
    let Some(chip) = normalize_qualcomm_chip_name(chip_name) else {
        return chip_name.trim().to_string();
    };
    match chip.as_str() {
        "SDM845" => "SDM845 (Snapdragon 845)",
        "SM7125" => "SM7125 (Snapdragon 720G)",
        "SM7250" => "SM7250 (Snapdragon 765G)",
        "SM8150" => "SM8150 (Snapdragon 855)",
        "SM8250" => "SM8250 (Snapdragon 865)",
        "SM8350" => "SM8350 (Snapdragon 888)",
        "SM8450" => "SM8450 (Snapdragon 8 Gen 1)",
        "SM8475" => "SM8475 (Snapdragon 8+ Gen 1)",
        "SM8550" => "SM8550 (Snapdragon 8 Gen 2)",
        "SM8650" => "SM8650 (Snapdragon 8 Gen 3)",
        "SM8750" => "SM8750 (Snapdragon 8 Elite)",
        _ => return chip,
    }
    .to_string()
}

/// 从任意文本里抠出芯片码（`SM8550` / `sm_8550` / `MSM8916`…），
/// 没有则 None。边界要求：前一字符不是字母/数字，后一字符不是数字。
pub fn normalize_qualcomm_chip_name(text: &str) -> Option<String> {
    chip_code_from_text(text)
}

fn chip_code_from_text(text: &str) -> Option<String> {
    const PREFIXES: [&str; 4] = ["SM", "MSM", "SDM", "APQ"];
    let upper = text.to_uppercase();
    let bytes = upper.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let boundary_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if boundary_ok {
            for prefix in PREFIXES {
                // 用字节切片比较：i 逐字节推进，可能落在多字节字符中间，
                // 对 &str 做 `upper[i..]` 会直接 panic（日志里出现中文就会触发）。
                if !bytes[i..].starts_with(prefix.as_bytes()) {
                    continue;
                }
                let mut j = i + prefix.len();
                // 可选**单个**分隔符（与 C++ `[\s_-]?` 一致）
                if j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'_' | b'-') {
                    j += 1;
                }
                let digits_start = j;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                let digit_count = j - digits_start;
                let trailing_ok = j >= bytes.len() || !bytes[j].is_ascii_digit();
                if (4..=5).contains(&digit_count) && trailing_ok {
                    let raw = &upper[i..j];
                    let cleaned: String = raw.chars().filter(|c| !matches!(c, ' ' | '\t' | '_' | '-')).collect();
                    return Some(cleaned);
                }
            }
        }
        i += 1;
    }
    None
}

/// msm_id 显示名（Sahara 命令模式信息里 `cpuName()` 用）：已知表内→带括号名，否则原样大写。
pub fn cpu_name(msm_id: &str) -> String {
    qualcomm_chip_from_msm_id(msm_id)
        .map(qualcomm_chip_display_name)
        .unwrap_or_else(|| {
            if msm_id.is_empty() {
                "Qualcomm".to_string()
            } else {
                msm_id.to_uppercase()
            }
        })
}

/// OEM 厂商名（Sahara ChipIdV3Read / MsmHardwareIdRead 的 oem_id）。
pub fn vendor_name(oem_id: u32) -> String {
    match oem_id {
        0x0072 => "Xiaomi".to_string(),
        // OPPO/OnePlus/realme 共用 OPLUS 签名族
        0x0050 | 0x0051 | 0x0052 => "OPLUS".to_string(),
        0x0001 => "Qualcomm".to_string(),
        0x0017 => "Samsung".to_string(),
        0x0019 => "LG".to_string(),
        0x001a => "Motorola".to_string(),
        0x001b => "Lenovo".to_string(),
        0x001e => "Huawei".to_string(),
        0x0021 => "ZTE".to_string(),
        0x0022 => "Sony".to_string(),
        0x0023 => "ASUS".to_string(),
        0x0025 => "vivo".to_string(),
        0x0030 => "Nokia".to_string(),
        0x0031 => "Google".to_string(),
        other => format!("OEM 0x{other:04X}"),
    }
}

/// Sahara END_TRANSFER 状态码 → 人类可读说明（保留英文原文便于对照协议文档）。
pub fn sahara_status_text(status: u32) -> &'static str {
    match status {
        0x01 => "INVALID_CMD",
        0x02 => "PROTOCOL_MISMATCH",
        0x05 => "INVALID_PACKET_SIZE",
        0x06 => "UNEXPECTED_IMAGE_ID",
        0x07 => "INVALID_HEADER_SIZE",
        0x08 => "INVALID_DATA_SIZE",
        0x09 => "INVALID_IMAGE_TYPE",
        0x0c => "GENERAL_TX_RX_ERROR",
        0x14 => "INVALID_ELF_HEADER",
        0x16 => "TIMEOUT_RX",
        0x17 => "TIMEOUT_TX",
        0x21 => "HASH_TABLE_AUTH_FAILURE（Programmer 签名链与设备不匹配）",
        0x22 => "HASH_VERIFICATION_FAILURE（Programmer 数据校验失败）",
        0x23 => "HASH_TABLE_NOT_FOUND（Programmer 缺少哈希表）",
        0x24 => "TARGET_INIT_FAILURE（设备初始化失败）",
        0x25 => "IMAGE_AUTH_FAILURE（Programmer 镜像认证失败）",
        0x26 => "INVALID_IMG_HASH_TABLE_SIZE（Programmer 哈希表长度异常）",
        0x27 => "ENUMERATION_FAILURE（设备枚举失败）",
        0x28 => "HW_BULK_TRANSFER_ERROR（USB 批量传输错误）",
        // 高通公开的旧状态表只到 0x28；SM8650 等新 BootROM 会对不匹配/未签名
        // 的 Programmer 返回 0x29。名称未公开，不伪造官方名，只标明是设备 NAK。
        0x29 => "SAHARA_NAK_0x29（新版 BootROM 拒绝了这份引导文件）",
        _ => "UNKNOWN_STATUS",
    }
}

/// Sahara END_TRANSFER 失败时给用户的下一步建议（与状态码配合显示）。
pub fn sahara_status_hint(status: u32) -> &'static str {
    match status {
        0x21 | 0x22 | 0x23 | 0x25 | 0x26 | 0x29 => {
            "引导文件被设备拒绝：请核对所选引导是否与机型/芯片匹配（例如联想 Y700-3 用 Y700-3.melf，Y700 8e5 用对应的多镜像清单 XML），长按电源键重新进入 9008 后再试"
        }
        0x24 => "设备初始化 Programmer 失败：请确认电量充足、重新进入 9008；仍失败请换与机型匹配的引导",
        0x27 | 0x28 => "USB 传输异常：请换 USB 数据线/后置 USB 口，避免经过扩展坞后重试",
        _ => "请长按电源键重新进入 9008 后再试；若仍失败请核对引导文件是否与机型匹配",
    }
}

/// 从 Programmer 文件内容里识别它面向的芯片代号（仅用于「疑似不匹配」的提前提示）。
///
/// 不是权威校验：有些通用引导会同时带多个芯片标记，也有些引导完全不带字符串。
/// 只有「明确读到了标记，且设备芯片不在其中」时才提示，绝不凭此阻断传输。
pub fn programmer_chip_markers(bytes: &[u8]) -> Vec<&'static str> {
    const MARKERS: &[(&[u8], &str)] = &[
        (b"SM8650", "SM8650"),
        (b"8650_xml", "SM8650"),
        (b"SocLanai", "SM8650"),
        (b"SM8750", "SM8750"),
        (b"SM8850", "SM8850"),
        (b"SM8845", "SM8850"),
        (b"SM8847", "SM8850"),
        (b"SM6850", "SM8850"),
        (b"SM8550", "SM8550"),
        (b"SM8450", "SM8450"),
        (b"SM8350", "SM8350"),
        (b"SM8475", "SM8475"),
    ];
    let mut found: Vec<&'static str> = Vec::new();
    for (needle, chip) in MARKERS {
        if bytes.windows(needle.len()).any(|w| w == *needle) && !found.contains(chip) {
            found.push(chip);
        }
    }
    found
}

/// 从 loader 日志消息里抠 `Chip serial num (0x…)` + `Chip ID (0x…)`。
/// 返回 (serial 小写hex, chip_id 小写hex)。
pub fn parse_chip_serial_and_id(message: &str) -> (Option<String>, Option<String>) {
    let serial = find_hex_value_after(message, "chip serial num (0x");
    let chip_id = find_hex_value_after(message, "chip id (0x");
    (serial, chip_id)
}

/// 大小写不敏感地查找 ASCII needle，返回在 `haystack` 中的字节偏移
///（命中位置一定是字符边界）。不能用 `to_lowercase()` 后再回原串切片：
/// 某些 Unicode 字符（如 'İ'）小写后字节长度会变，偏移错位会 panic 或切错。
fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let needle_bytes = needle.as_bytes();
    let bytes = haystack.as_bytes();
    if needle_bytes.is_empty() {
        return Some(0);
    }
    if bytes.len() < needle_bytes.len() {
        return None;
    }
    (0..=bytes.len() - needle_bytes.len())
        .find(|&i| bytes[i..i + needle_bytes.len()].eq_ignore_ascii_case(needle_bytes))
}

fn starts_with_ascii_ci(text: &str, prefix: &str) -> bool {
    text.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// 只有 `Chip serial num (…)`、没有 Chip ID 时的兜底抽取（内容去掉 0x 前缀、小写）。
pub fn parse_serial_only(message: &str) -> Option<String> {
    const MARKER: &str = "chip serial num (";
    let start = find_ascii_case_insensitive(message, MARKER)? + MARKER.len();
    let rest = message.get(start..)?;
    let end = rest.find(')')?;
    let mut serial = rest.get(..end)?.trim().to_string();
    if let Some(stripped) = serial
        .strip_prefix("0x")
        .or_else(|| serial.strip_prefix("0X"))
    {
        serial = stripped.to_string();
    }
    let serial = serial.to_lowercase();
    if serial.is_empty() { None } else { Some(serial) }
}

fn find_hex_value_after(message: &str, marker: &str) -> Option<String> {
    let start = find_ascii_case_insensitive(message, marker)? + marker.len();
    let rest = message.get(start..)?;
    let end = rest.find(')')?;
    let candidate = rest.get(..end)?.trim();
    if candidate.is_empty() || !candidate.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(candidate.to_lowercase())
}

/// `INFO: ufs: SAMSUNG` / `INFO: emmc` 行解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageVendorLine {
    /// `ufs` / `emmc`（原文大小写归一为大写：`UFS` / `EMMC`）。
    pub storage_type: String,
    /// 厂商名（`SAMSUNG` 等，去掉空白、大写）；只有类型没有厂商时为 None。
    pub vendor: Option<String>,
}

/// 解析 `INFO: <ufs|emmc>[: VENDOR]` 行（大小写不敏感，值可被引号/</行尾截断）。
pub fn parse_storage_vendor_line(message: &str) -> Option<StorageVendorLine> {
    let mut search_from = 0usize;
    while let Some(rel) = find_ascii_case_insensitive(message.get(search_from..)?, "info:") {
        let after_info = search_from + rel + "info:".len();
        let rest = message.get(after_info..)?;
        let trimmed = rest.trim_start_matches([' ', '\t']);
        let (storage_type, kind_len) = if starts_with_ascii_ci(trimmed, "ufs") {
            ("UFS", 3)
        } else if starts_with_ascii_ci(trimmed, "emmc") {
            ("EMMC", 4)
        } else {
            search_from = after_info;
            continue;
        };
        let after_kind = trimmed
            .get(kind_len..)
            .unwrap_or("")
            .trim_start_matches([' ', '\t']);
        if let Some(after_colon) = after_kind.strip_prefix(':') {
            let vendor_raw = after_colon
                .split(['"', '<', '\r', '\n', '>'])
                .next()
                .unwrap_or("")
                .trim()
                .to_uppercase();
            return Some(StorageVendorLine {
                storage_type: storage_type.to_string(),
                vendor: if vendor_raw.is_empty() { None } else { Some(vendor_raw) },
            });
        }
        // 只有类型没有厂商：类型后必须是引号/</行尾（避免把 "INFO: ufsX" 当命中）
        if after_kind.is_empty()
            || matches!(after_kind.as_bytes()[0], b'"' | b'<' | b'\r' | b'\n' | b'>')
        {
            return Some(StorageVendorLine {
                storage_type: storage_type.to_string(),
                vendor: None,
            });
        }
        search_from = after_info;
    }
    None
}

/// `MSM_ID: SM8550` / `MSM ID=8550` 形态（冒号或等号，值为 [A-Za-z0-9_-]+）。
pub fn parse_msm_id(message: &str) -> Option<String> {
    for marker in ["msm_id", "msm id"] {
        let Some(pos) = find_ascii_case_insensitive(message, marker) else {
            continue;
        };
        let rest = message
            .get(pos + marker.len()..)
            .unwrap_or("")
            .trim_start_matches([' ', '\t']);
        // 第一种写法（msm_id）不带冒号时不放弃，继续尝试下一种写法（msm id）。
        let Some(rest) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('=')) else {
            continue;
        };
        let rest = rest.trim_start_matches([' ', '\t']);
        let token: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if !token.is_empty() {
            return Some(token.to_uppercase());
        }
    }
    None
}

/// Programmer 芯片侦测：先路径提示，再 Programmer 文件内容（前 8 MiB，出现最多者胜）。
/// C++ `detectProgrammerChip` 对应实现。
pub fn detect_programmer_chip(programmer_path: &std::path::Path, path_hints: &[String]) -> Option<String> {
    for hint in path_hints {
        if let Some(chip) = chip_code_from_text(hint) {
            return Some(chip);
        }
    }
    if let Some(chip) = programmer_path.file_name().and_then(|n| n.to_str()).and_then(chip_code_from_text) {
        return Some(chip);
    }
    let data = std::fs::read(programmer_path).ok()?;
    let limited = &data[..data.len().min(8 * 1024 * 1024)];
    let text = String::from_utf8_lossy(limited);
    // 统计各芯片码出现次数，最多者胜；并列时取首次出现者（与 C++ 一致）
    let upper = text.to_uppercase();
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut first: Option<String> = None;
    let bytes = upper.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some((chip, end)) = chip_code_from_text_at(&upper, i) {
            if first.is_none() {
                first = Some(chip.clone());
            }
            *counts.entry(chip).or_insert(0) += 1;
            i = end;
            continue;
        }
        i += 1;
    }
    let mut best = first?;
    let mut best_count = *counts.get(&best)?;
    for (chip, count) in &counts {
        if *count > best_count {
            best = chip.clone();
            best_count = *count;
        }
    }
    Some(best)
}

fn chip_code_from_text_at(upper: &str, at: usize) -> Option<(String, usize)> {
    const PREFIXES: [&str; 4] = ["SM", "MSM", "SDM", "APQ"];
    let bytes = upper.as_bytes();
    let boundary_ok = at == 0 || !bytes[at - 1].is_ascii_alphanumeric();
    if !boundary_ok {
        return None;
    }
    for prefix in PREFIXES {
        // 字节比较：`at` 逐字节推进，可能落在多字节字符中间（如 UTF-8 lossy 的 U+FFFD）。
        if !bytes[at..].starts_with(prefix.as_bytes()) {
            continue;
        }
        let mut j = at + prefix.len();
        if j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'_' | b'-') {
            j += 1;
        }
        let digits_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        let digit_count = j - digits_start;
        let trailing_ok = j >= bytes.len() || !bytes[j].is_ascii_digit();
        if (4..=5).contains(&digit_count) && trailing_ok {
            let raw = &upper[at..j];
            let cleaned: String = raw.chars().filter(|c| !matches!(c, ' ' | '\t' | '_' | '-')).collect();
            return Some((cleaned, j));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msm_id_low_24_bits() {
        assert_eq!(normalized_msm_id("0x28c0e1"), Some(0x28c0e1));
        assert_eq!(normalized_msm_id("28c0e1"), Some(0x28c0e1));
        assert_eq!(normalized_msm_id("0028c0e1"), Some(0x28c0e1));
        assert!(normalized_msm_id("zz").is_none());
    }

    #[test]
    fn chip_table_hit() {
        assert_eq!(qualcomm_chip_from_msm_id("0x28c0e1"), Some("SM8550"));
        // 联想 Y700-3 真机 Sahara 返回 002280E1 → SM8650（第三代骁龙 8）。
        assert_eq!(qualcomm_chip_from_msm_id("002280E1"), Some("SM8650"));
        assert_eq!(
            chip_code_from_device_info("002280E1", "002280e1").as_deref(),
            Some("SM8650")
        );
        assert_eq!(qualcomm_chip_display_name("SM8650"), "SM8650 (Snapdragon 8 Gen 3)");
        assert_eq!(qualcomm_chip_display_name("SM8550"), "SM8550 (Snapdragon 8 Gen 2)");
        assert_eq!(qualcomm_chip_from_msm_id("0xdeadbeef"), None);
    }

    #[test]
    fn resolves_chip_code_from_device_info() {
        assert_eq!(resolve_chip_code("SM8350").as_deref(), Some("SM8350"));
        assert_eq!(
            chip_code_from_device_info("SM8350 (Snapdragon 888)", "001350e1").as_deref(),
            Some("SM8350")
        );
        // model 只有十六进制 msm_id 时走映射表
        assert_eq!(resolve_chip_code("0x001350e1").as_deref(), Some("SM8350"));
        // 未知的新平台 ID（如真机日志里的 Xiaomi 001CA0E1）不能误判成老芯片
        assert_eq!(chip_code_from_device_info("001CA0E1", "001ca0e1"), None);
    }

    #[test]
    fn chip_code_scan() {
        assert_eq!(normalize_qualcomm_chip_name("hello SM8550 world"), Some("SM8550".to_string()));
        assert_eq!(normalize_qualcomm_chip_name("sm_8550"), Some("SM8550".to_string()));
        assert_eq!(normalize_qualcomm_chip_name("SM 8550"), Some("SM8550".to_string()));
        // 边界：前后字母/数字不算
        assert_eq!(normalize_qualcomm_chip_name("ASM85501"), None);
        assert_eq!(normalize_qualcomm_chip_name("MSM8916"), Some("MSM8916".to_string()));
    }

    #[test]
    fn sahara_status_table() {
        assert!(sahara_status_text(0x21).contains("HASH_TABLE_AUTH_FAILURE"));
        // 2026-12-26 真机：Y700-3 收到 0x29；不能再显示成 UNKNOWN_STATUS。
        assert!(sahara_status_text(0x29).contains("0x29"));
        assert!(sahara_status_hint(0x29).contains("引导文件"));
        assert!(sahara_status_hint(0x21).contains("引导文件"));
        assert_eq!(sahara_status_text(0xffff), "UNKNOWN_STATUS");
    }

    #[test]
    fn programmer_markers_distinguish_y700_3_and_8e5() {
        // 真实 Y700-3.melf 里的标记：8650_xml / SocLanaiLAA → SM8650
        let y700_3 = b"....8650_xml....IMAGE_VARIANT_STRING=SocLanaiLAA....";
        assert_eq!(programmer_chip_markers(y700_3), vec!["SM8650"]);
        // 真实 8e5 prog_firehose_ddr.elf 里的标记：SM8750 / SM8850 / SM8845 …
        let y700_8e5 = b"....SM8750....SM8850....SM8845....";
        let markers = programmer_chip_markers(y700_8e5);
        assert!(markers.contains(&"SM8750"));
        assert!(markers.contains(&"SM8850"));
        assert!(!markers.contains(&"SM8650"), "8e5 引导不应被当成 SM8650 的引导");
        assert!(programmer_chip_markers(b"generic loader without markers").is_empty());
    }

    #[test]
    fn storage_vendor_lines() {
        let line = parse_storage_vendor_line("INFO: ufs: SAMSUNG").unwrap();
        assert_eq!(line.storage_type, "UFS");
        assert_eq!(line.vendor.as_deref(), Some("SAMSUNG"));

        let line = parse_storage_vendor_line("INFO: emmc").unwrap();
        assert_eq!(line.storage_type, "EMMC");
        assert_eq!(line.vendor, None);

        let line = parse_storage_vendor_line(r#"INFO: ufs: Micron B34AME1"#).unwrap();
        assert_eq!(line.vendor.as_deref(), Some("MICRON B34AME1"));

        // 不是存储行
        assert!(parse_storage_vendor_line("INFO: something else").is_none());
    }

    #[test]
    fn chip_serial_and_id() {
        let (serial, chip) = parse_chip_serial_and_id(
            "Chip serial num (0x1234abcd) Chip ID (0x00028c0e1)",
        );
        assert_eq!(serial.as_deref(), Some("1234abcd"));
        assert_eq!(chip.as_deref(), Some("00028c0e1"));

        assert_eq!(parse_serial_only("Chip serial num (0xAABB)"), Some("aabb".to_string()));
    }

    #[test]
    fn msm_id_parse() {
        assert_eq!(parse_msm_id("MSM_ID: SM8550"), Some("SM8550".to_string()));
        assert_eq!(parse_msm_id("msm id = sm8250"), Some("SM8250".to_string()));
        assert_eq!(parse_msm_id("unrelated"), None);
    }

    #[test]
    fn programmer_chip_from_hints() {
        let none = std::path::Path::new("C:/nonexistent/prog.melf");
        let hints = vec!["SM8550_GDV_PRO_package".to_string()];
        assert_eq!(detect_programmer_chip(none, &hints), Some("SM8550".to_string()));
    }

    #[test]
    fn non_ascii_log_text_never_panics() {
        // Firehose 日志含中文/非 ASCII 时以前会在按字节切片处 panic。
        for text in [
            "中文日志 SM8550 正常",
            "设备信息：芯片型号未知",
            "İstanbul 测试",
            &"\u{FFFD}\u{FFFD}SM8550",
            "中中中中中中中中中中中中中中中中中中中",
        ] {
            let _ = normalize_qualcomm_chip_name(text);
            let _ = parse_serial_only(text);
            let _ = parse_chip_serial_and_id(text);
            let _ = parse_storage_vendor_line(text);
            let _ = parse_msm_id(text);
        }
        assert_eq!(
            normalize_qualcomm_chip_name("中文日志 SM8550 正常").as_deref(),
            Some("SM8550")
        );
        assert_eq!(
            parse_msm_id("中文 msm id = sm8250").as_deref(),
            Some("SM8250")
        );
        // 第一个 marker 没有冒号时必须继续尝试下一种写法
        assert_eq!(
            parse_msm_id("msm_id without colon; msm id = sm7325").as_deref(),
            Some("SM7325")
        );
    }
}
