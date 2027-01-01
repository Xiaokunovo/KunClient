//! OPPO VIP 协议辅助 —— 移植自 `src/cpp/protocol/Firehose.cpp` 匿名命名空间。
//!
//! 包含：Digest 签名文件解析（132 字节记录 + 4 点对齐投票）、`firehoseToken`、
//! `vipIdentityStrategies`（VIP READ/PROGRAM/ERASE 的身份回退链）、VIP 分区请求/结果行解析。
//! 全部纯函数，单测友好；网络/串口交互在 `firehose.rs`。

use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct VipIdentity {
    pub label: String,
    pub filename: String,
}

/// Digest 文件里 132 字节的分区记录：[0..32) 保留区，[32..64) label，[64..96) filename，
/// [96..116) 五个 u32 标志（每个必须 ≤ 1）。容器里的记录存在 0..132 对齐偏移 ——
/// 用稳定锚点（ssd/persist/misc/PrimaryGPT/BackupGPT）投票确定对齐，不硬编码。
const RECORD_SIZE: usize = 132;
const LABEL_OFFSET: usize = 32;
const FILENAME_OFFSET: usize = 64;
const FIELD_SIZE: usize = 32;
const FLAGS_OFFSET: usize = 96;
const FLAGS_END: usize = 116;
const ALIGNMENT_VOTE_MIN: u32 = 2;

/// 解析 Digest 文件 → `label(小写) → filename`。解析失败返回空表（与 C++ 一致，不报错）。
pub(crate) fn parse_vip_signed_filenames(path: &Path) -> BTreeMap<String, String> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(_) => return BTreeMap::new(),
    };
    if data.len() < RECORD_SIZE {
        return BTreeMap::new();
    }

    // 对齐投票：每个锚点出现位置 p ≥ 32 时，(p - 32) % 132 的票数 +1
    let anchors: [&[u8]; 5] = [b"ssd\0", b"persist\0", b"misc\0", b"PrimaryGPT\0", b"BackupGPT\0"];
    let mut votes: BTreeMap<usize, u32> = BTreeMap::new();
    for anchor in anchors {
        let mut position = 0;
        while let Some(index) = find_subslice(&data[position..], anchor) {
            position += index;
            if position >= LABEL_OFFSET {
                *votes.entry((position - LABEL_OFFSET) % RECORD_SIZE).or_default() += 1;
            }
            position += anchor.len();
        }
    }
    let alignment = votes
        .iter()
        .max_by_key(|(_, count)| *count)
        .filter(|(_, count)| **count >= ALIGNMENT_VOTE_MIN)
        .map(|(offset, _)| *offset);
    let Some(alignment) = alignment else {
        return BTreeMap::new();
    };

    let mut result = BTreeMap::new();
    let mut record = alignment;
    while record + RECORD_SIZE <= data.len() {
        let slice = &data[record..record + RECORD_SIZE];
        let label = fixed_ascii_field(&slice[LABEL_OFFSET..LABEL_OFFSET + FIELD_SIZE]);
        let filename = fixed_ascii_field(&slice[FILENAME_OFFSET..FILENAME_OFFSET + FIELD_SIZE]);
        let (Some(label), Some(filename)) = (label, filename) else {
            record += RECORD_SIZE;
            continue;
        };
        if label.is_empty() {
            record += RECORD_SIZE;
            continue;
        }
        // 标志字段必须全部是 0/1（其他值说明这条记录不是合法分区项）
        let mut flags_valid = true;
        let mut flag_offset = FLAGS_OFFSET;
        while flag_offset + 4 <= FLAGS_END {
            let flag = u32::from_le_bytes([
                slice[flag_offset],
                slice[flag_offset + 1],
                slice[flag_offset + 2],
                slice[flag_offset + 3],
            ]);
            if flag > 1 {
                flags_valid = false;
                break;
            }
            flag_offset += 4;
        }
        if !flags_valid {
            record += RECORD_SIZE;
            continue;
        }
        result.insert(label.to_lowercase(), filename);
        record += RECORD_SIZE;
    }
    result
}

fn fixed_ascii_field(field: &[u8]) -> Option<String> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    for &byte in &field[..end] {
        if !(0x20..=0x7e).contains(&byte) {
            return None;
        }
    }
    for &byte in &field[end..] {
        if byte != 0 {
            return None;
        }
    }
    Some(String::from_utf8_lossy(&field[..end]).trim().to_string())
}

/// 标签/文件名安全化：只取文件名部分，非法字符替换为 `_`，最长 96 字符。
pub(crate) fn firehose_token(value: &str, fallback: &str) -> String {
    let name = Path::new(value)
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .unwrap_or("");
    let sanitized: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(96)
        .collect();
    if sanitized.is_empty() {
        fallback.to_string()
    } else {
        sanitized
    }
}

pub(crate) fn append_vip_identity(identities: &mut Vec<VipIdentity>, label: &str, filename: &str) {
    let exists = identities.iter().any(|current| {
        current.label.eq_ignore_ascii_case(label) && current.filename.eq_ignore_ascii_case(filename)
    });
    if !exists {
        identities.push(VipIdentity {
            label: label.to_string(),
            filename: filename.to_string(),
        });
    }
}

/// VIP 身份回退策略：先主身份（GPT 场景派生 LUN 文件名），再 Digest 签名文件名，
/// 然后一串兼容回退，最后空身份。`direct_gpt_read` 只给 `PrimaryGPT/gpt_main{lun}.bin`。
pub(crate) fn vip_identity_strategies(
    signed_filenames: &BTreeMap<String, String>,
    label: &str,
    filename: &str,
    lun: u32,
    direct_gpt_read: bool,
) -> Vec<VipIdentity> {
    let mut result = Vec::new();
    if direct_gpt_read {
        result.push(VipIdentity {
            label: "PrimaryGPT".to_string(),
            filename: format!("gpt_main{lun}.bin"),
        });
        return result;
    }

    let safe_label = firehose_token(label, "buffer");
    // PrimaryGPT/BackupGPT 每 LUN 各一次，文件名必须按 LUN 派生，不能靠 label 哈希（会覆盖）
    if safe_label.eq_ignore_ascii_case("PrimaryGPT") {
        append_vip_identity(&mut result, "PrimaryGPT", &format!("gpt_main{lun}.bin"));
    } else if safe_label.eq_ignore_ascii_case("BackupGPT") {
        append_vip_identity(&mut result, "BackupGPT", &format!("gpt_backup{lun}.bin"));
    }

    // Digest 签名文件名（按 label 小写查表）
    if let Some(signed) = signed_filenames.get(label.trim().to_lowercase().as_str()) {
        if !signed.is_empty() {
            let fallback = firehose_token(signed, "buffer.bin");
            append_vip_identity(&mut result, &safe_label, &fallback);
        }
    }

    append_vip_identity(&mut result, "BackupGPT", &format!("gpt_backup{lun}.bin"));
    append_vip_identity(&mut result, &safe_label, "gpt_backup0.bin");
    append_vip_identity(
        &mut result,
        &safe_label,
        &firehose_token(filename, &format!("{safe_label}.bin")),
    );
    append_vip_identity(&mut result, &safe_label, &format!("{safe_label}.img"));
    append_vip_identity(&mut result, &safe_label, &format!("{safe_label}.bin"));
    append_vip_identity(&mut result, "ssd", "ssd");
    append_vip_identity(&mut result, "buffer", "buffer.bin");
    append_vip_identity(&mut result, "", "");
    result
}

/// `<read>/<program>/<erase>` 元素上的属性串：` filename="…" label="…"{suffix}`。
/// 空身份原样返回 `suffix`（C++ 行为：label 为空 → 不带属性）。
pub(crate) fn vip_attributes(identity: &VipIdentity, suffix: &str) -> String {
    if identity.label.is_empty() {
        return suffix.to_string();
    }
    if identity.filename.is_empty() {
        return format!(" label=\"{}\"{}", identity.label, suffix);
    }
    format!(
        " filename=\"{}\" label=\"{}\"{}",
        identity.filename, identity.label, suffix
    )
}

/// 从 VIP 启动日志里抠请求容量（「receiving the partition info of size N」，大小写不敏感）。
pub(crate) fn parse_vip_partition_request_capacity(messages: &[String]) -> Option<u64> {
    const KEY: &str = "receiving the partition info of size";
    for message in messages {
        let lower = message.to_lowercase();
        let Some(pos) = lower.find(KEY) else { continue };
        let digits: String = lower[pos + KEY.len()..]
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        if let Ok(value) = digits.parse::<u64>() {
            if value > 0 {
                return Some(value);
            }
        }
    }
    None
}

/// 从 VIP 结果日志里抠 `partition_num = N … partition_info_size = M`（num 必须先于 size）。
pub(crate) fn parse_vip_partition_result(messages: &[String]) -> Option<(u64, u64)> {
    for message in messages {
        let lower = message.to_lowercase();
        let Some(num_pos) = lower.find("partition_num") else { continue };
        let Some((num, after_num)) = take_key_value(&lower[num_pos..], "partition_num") else {
            continue;
        };
        let Some((size, _)) = take_key_value(&after_num, "partition_info_size") else {
            continue;
        };
        return Some((num, size));
    }
    None
}

/// 找 `key` 后面的 `=` 与数字，返回 (value, 剩余文本)。
fn take_key_value<'a>(text: &'a str, key: &str) -> Option<(u64, &'a str)> {
    let pos = text.find(key)? + key.len();
    let rest = text[pos..].trim_start();
    let rest = rest.strip_prefix('=')?;
    let rest = rest.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    let value = digits.parse().ok()?;
    Some((value, &rest[digits.len()..]))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// 供界面展示：把 digest 解析成「标签 → 文件名」的可读摘要。
///
/// ## 为什么要给用户看这个
///
/// VIP 认证失败时设备只回一句
/// `Only nop and sig tag can be recevied before authentication`，
/// 用户完全看不出是「digest 里没有我要刷的分区」还是「digest 和 sign 不配套」。
/// 把解析结果摊开在界面上，用户能自己核对：
///   · 标签列表里有没有 `boot` / `system` 这些要刷的分区；
///   · digest 和 sign 是不是同一个包里的（文件名对得上）。
///
/// 返回 `(条数, 摘要文本)`。解析失败时条数为 0、文本为空 ——
/// 界面据此区分「还没选」与「选了但解析不出来」。
pub fn summarize_digest(path: &Path) -> (usize, String) {
    let signed = parse_vip_signed_filenames(path);
    if signed.is_empty() {
        return (0, String::new());
    }
    let mut out = String::with_capacity(signed.len() * 48);
    for (label, filename) in &signed {
        out.push_str(label);
        // 对齐只是好看：最长标签按 16 算，超了就接一个空格
        let pad = 16usize.saturating_sub(label.chars().count());
        for _ in 0..pad {
            out.push(' ');
        }
        out.push_str("→ ");
        out.push_str(filename);
        out.push('\n');
    }
    (signed.len(), out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_digest() -> Vec<u8> {
        // 8 字节容器头 + 3 条记录（两条锚点 ssd/persist → 对齐投票 ≥ 2），alignment = 8
        let mut data = vec![0xEEu8; 8];
        for (label, filename) in [
            ("ssd", "ssd"),
            ("persist", "persist.img"),
            ("system", "system.img"),
        ] {
            let mut record = vec![0u8; RECORD_SIZE];
            record[..4].copy_from_slice(&0xDEAD_BEEFu32.to_le_bytes()); // 保留区非零 OK
            record[LABEL_OFFSET..LABEL_OFFSET + label.len()].copy_from_slice(label.as_bytes());
            record[FILENAME_OFFSET..FILENAME_OFFSET + filename.len()].copy_from_slice(filename.as_bytes());
            // flags 全 0（合法）
            data.extend_from_slice(&record);
        }
        data
    }

    #[test]
    fn parses_digest_records() {
        let dir = std::env::temp_dir().join(format!("kun_vip_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("digest.bin");
        std::fs::write(&path, synthetic_digest()).unwrap();
        let map = parse_vip_signed_filenames(&path);
        assert_eq!(map.get("system").map(String::as_str), Some("system.img"));
        assert_eq!(map.get("persist").map(String::as_str), Some("persist.img"));
        assert_eq!(map.get("ssd").map(String::as_str), Some("ssd"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_garbage_flags() {
        let mut data = synthetic_digest();
        // 第一条记录 flags 区写入非法值（>1）→ 该记录被丢弃
        let record0 = 8;
        data[record0 + FLAGS_OFFSET] = 0x0A;
        let dir = std::env::temp_dir().join(format!("kun_vip_test2_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("digest.bin");
        std::fs::write(&path, &data).unwrap();
        let map = parse_vip_signed_filenames(&path);
        assert!(!map.contains_key("ssd"));
        assert_eq!(map.get("persist").map(String::as_str), Some("persist.img"));
        assert_eq!(map.get("system").map(String::as_str), Some("system.img"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_returns_empty() {
        let map = parse_vip_signed_filenames(Path::new("Z:/nonexistent/digest.bin"));
        assert!(map.is_empty());
    }

    #[test]
    fn firehose_token_sanitizes() {
        assert_eq!(firehose_token("system.img!!", "buffer"), "system.img__");
        assert_eq!(firehose_token("", "buffer"), "buffer");
        assert_eq!(firehose_token("a/b/c.img", "x"), "c.img");
        let long = "x".repeat(200);
        assert_eq!(firehose_token(&long, "x").len(), 96);
    }

    #[test]
    fn vip_attributes_variants() {
        let empty = VipIdentity::default();
        assert_eq!(vip_attributes(&empty, " sparse=\"false\""), " sparse=\"false\"");
        let label_only = VipIdentity { label: "ssd".into(), filename: String::new() };
        assert_eq!(vip_attributes(&label_only, ""), " label=\"ssd\"");
        let full = VipIdentity { label: "system".into(), filename: "system.img".into() };
        assert_eq!(
            vip_attributes(&full, ""),
            " filename=\"system.img\" label=\"system\""
        );
    }

    #[test]
    fn strategies_direct_gpt() {
        let strategies = vip_identity_strategies(&BTreeMap::new(), "", "", 3, true);
        assert_eq!(strategies.len(), 1);
        assert_eq!(strategies[0].filename, "gpt_main3.bin");
    }

    #[test]
    fn strategies_include_lun_fallbacks() {
        let mut signed = BTreeMap::new();
        signed.insert("system".to_string(), "system.signed".to_string());
        let strategies = vip_identity_strategies(&signed, "system", "system.img", 0, false);
        let filenames: Vec<_> = strategies.iter().map(|s| s.filename.as_str()).collect();
        assert!(filenames.contains(&"system.signed"));
        assert!(filenames.contains(&"gpt_backup0.bin"));
        assert!(filenames.contains(&"system.img"));
        assert_eq!(strategies.last().map(|s| s.label.as_str()), Some(""));
    }

    #[test]
    fn parses_partition_request_capacity() {
        let messages = vec![
            "bootlog line".to_string(),
            "Receiving the partition info of size 36864 ...".to_string(),
        ];
        assert_eq!(parse_vip_partition_request_capacity(&messages), Some(36864));
        assert_eq!(parse_vip_partition_request_capacity(&["nothing".to_string()]), None);
    }

    #[test]
    fn parses_partition_result() {
        let messages = vec!["partition_num = 2, partition_info_size = 28500 — parsed".to_string()];
        assert_eq!(parse_vip_partition_result(&messages), Some((2, 28500)));
        // size 必须出现在 num 之后（与 C++ 正则 num…size 顺序一致）
        let swapped = vec!["partition_info_size = 1 partition_num = 2".to_string()];
        assert_eq!(parse_vip_partition_result(&swapped), None);
    }

    // ── summarize_digest：界面展示用 ──

    /// 摘要必须包含标签与文件名，且条数与解析结果一致。
    ///
    /// 这是签名弹窗「让用户核对」的全部数据来源 —— 少一个字段用户就没法判断
    /// digest 与 sign 是否配套（真机事故：只看到一句 authentication 报错，
    /// 完全不知道是选错了包）。
    #[test]
    fn summarize_digest_lists_labels_and_filenames() {
        let dir = std::env::temp_dir().join(format!("kun_vip_sum_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("digest.bin");
        std::fs::write(&path, synthetic_digest()).unwrap();

        let (count, text) = summarize_digest(&path);
        assert_eq!(count, 3, "三条记录都要计入");
        assert!(text.contains("system"), "摘要缺标签 system：{text}");
        assert!(text.contains("system.img"), "摘要缺文件名：{text}");
        assert!(text.contains("persist"), "摘要缺标签 persist：{text}");
        assert!(text.contains("→"), "摘要应含标签到文件名的箭头：{text}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 解析不出记录时返回 (0, 空) —— 界面据此区分「还没选」与「选了但无效」。
    ///
    /// 这两态必须能分开：前者是正常起步，后者说明**选错了文件**，
    /// 要让用户看到黄色警告而不是继续往下点。
    #[test]
    fn summarize_digest_reports_zero_for_invalid_file() {
        let dir = std::env::temp_dir().join(format!("kun_vip_bad_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("not-a-digest.bin");
        std::fs::write(&path, b"this is definitely not a digest file").unwrap();

        let (count, text) = summarize_digest(&path);
        assert_eq!(count, 0, "非法文件应返回 0 条");
        assert!(text.is_empty(), "非法文件摘要应为空");

        // 文件根本不存在也不能 panic
        let missing = dir.join("nope.bin");
        let (c2, t2) = summarize_digest(&missing);
        assert_eq!(c2, 0);
        assert!(t2.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
