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
                if !upper[i..].starts_with(prefix) {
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
        _ => "UNKNOWN_STATUS",
    }
}

/// 从 loader 日志消息里抠 `Chip serial num (0x…)` + `Chip ID (0x…)`。
/// 返回 (serial 小写hex, chip_id 小写hex)。
pub fn parse_chip_serial_and_id(message: &str) -> (Option<String>, Option<String>) {
    let serial = find_hex_value_after(message, "chip serial num (0x");
    let chip_id = find_hex_value_after(message, "chip id (0x");
    (serial, chip_id)
}

/// 只有 `Chip serial num (…)`、没有 Chip ID 时的兜底抽取（内容去掉 0x 前缀、小写）。
pub fn parse_serial_only(message: &str) -> Option<String> {
    let lower = message.to_lowercase();
    let start = lower.find("chip serial num (")? + "chip serial num (".len();
    let rest = &message[start..];
    let end = rest.find(')')?;
    let mut serial = rest[..end].trim().to_string();
    if serial.len() >= 2 && serial[..2].eq_ignore_ascii_case("0x") {
        serial = serial[2..].to_string();
    }
    let serial = serial.to_lowercase();
    if serial.is_empty() { None } else { Some(serial) }
}

fn find_hex_value_after(message: &str, marker: &str) -> Option<String> {
    let lower = message.to_lowercase();
    let start = lower.find(marker)? + marker.len();
    let rest = &message[start..];
    let end = rest.find(')')?;
    let candidate = rest[..end].trim();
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
    let lower = message.to_lowercase();
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find("info:") {
        let after_info = search_from + rel + "info:".len();
        let rest = &message[after_info..];
        let trimmed = rest.trim_start_matches([' ', '\t']);
        let lower_rest = trimmed.to_lowercase();
        let kind = if lower_rest.starts_with("ufs") {
            Some("UFS")
        } else if lower_rest.starts_with("emmc") {
            Some("EMMC")
        } else {
            None
        };
        if let Some(storage_type) = kind {
            let after_kind = trimmed[storage_type.len()..].trim_start_matches([' ', '\t']);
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
        }
        search_from = after_info;
    }
    None
}

/// `MSM_ID: SM8550` / `MSM ID=8550` 形态（冒号或等号，值为 [A-Za-z0-9_-]+）。
pub fn parse_msm_id(message: &str) -> Option<String> {
    let lower = message.to_lowercase();
    for marker in ["msm_id", "msm id"] {
        if let Some(pos) = lower.find(marker) {
            let rest = message[pos + marker.len()..].trim_start_matches([' ', '\t']);
            let rest = rest.strip_prefix(':').or_else(|| rest.strip_prefix('='))?;
            let rest = rest.trim_start_matches([' ', '\t']);
            let token: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if !token.is_empty() {
                return Some(token.to_uppercase());
            }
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
        if !upper[at..].starts_with(prefix) {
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
        assert_eq!(qualcomm_chip_display_name("SM8550"), "SM8550 (Snapdragon 8 Gen 2)");
        assert_eq!(qualcomm_chip_from_msm_id("0xdeadbeef"), None);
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
        assert_eq!(sahara_status_text(0xffff), "UNKNOWN_STATUS");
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
}
