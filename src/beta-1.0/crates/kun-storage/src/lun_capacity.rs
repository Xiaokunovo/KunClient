//! LunCapacity —— 移植自 `src/cpp/storage/LunCapacity.cpp`（QFIL 口径）。
//!
//! 两件事：
//!   ① 求值 rawprogram XML 的 `NUM_DISK_SECTORS±N` 起始扇区表达式；
//!   ② 从 `getstorageinfo` 的 `storage_info` JSON 提取**各 LUN 字节容量**。
//!
//! 🔴 fail-closed 铁则（与 C++ 一致）：容量未知（0 / 缺字段 / 溢出）时解析失败，
//! 绝不允许把 0 当真实容量继续算偏移 —— 那等于把镜像写到扇区 0，覆盖分区表。
//!
//! 三种形态按可信度排序：
//!   ① `lunN_size` / `lun_N_size` 带下标字段；
//!   ② `total_blocks` × `block_size`（标量，归属本次查询的 `query_lun`）；
//!   ③ `lun_size` 数组（按下标）或标量（归属 `query_lun`）。
//! `query_lun < 0` 时只收 ① 与 ③-数组，标量一律不归属。

use std::collections::BTreeMap;

/// `NUM_DISK_SECTORS[±N][.]` → 扇区数。`disk_sectors == 0`（容量未知）返回 None。
/// 尾点（`NUM_DISK_SECTORS-5.`）在求值前统一去掉。
pub fn resolve_sector_expression(expression: &str, disk_sectors: u64) -> Option<u64> {
    let mut text = expression.trim();
    while let Some(stripped) = text.strip_suffix('.') {
        text = stripped.trim_end();
    }
    const TOKEN: &str = "num_disk_sectors";
    // 用 get 而不是 `text[..len]`：非 ASCII 输入可能切在字符中间直接 panic。
    if !text
        .get(..TOKEN.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(TOKEN))
    {
        return None;
    }
    if disk_sectors == 0 {
        return None;
    }
    let remainder = text.get(TOKEN.len()..)?.trim();
    if remainder.is_empty() {
        return Some(disk_sectors);
    }
    // 按字符切运算符，非法多字节首字符不能 panic。
    let mut chars = remainder.chars();
    let op = chars.next()?;
    let rest = chars.as_str();
    let operand_text = rest.trim_end_matches('.').trim();
    let operand: u64 = operand_text.parse().ok()?;
    match op {
        '-' if operand <= disk_sectors => Some(disk_sectors - operand),
        '+' => disk_sectors.checked_add(operand),
        _ => None,
    }
}

/// storage_info 数值字段：接受 JSON 数字、带引号十进制 / `0x` 字符串；0 视为「未知」。
/// 拒绝 double > 2^53（与 C++ 一致）以及负数 / 溢出。
fn parse_storage_unsigned(value: &serde_json::Value) -> Option<u64> {
    match value {
        serde_json::Value::String(s) => {
            let mut text = s.trim();
            while let Some(stripped) = text.strip_suffix('.') {
                text = stripped;
            }
            if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
                u64::from_str_radix(hex, 16).ok()
            } else {
                text.parse::<u64>().ok()
            }
        }
        serde_json::Value::Number(n) => {
            if let Some(v) = n.as_u64() {
                return Some(v);
            }
            let raw = n.as_f64()?;
            if !(raw > 0.0) || raw > 9.0e15 || raw.fract() != 0.0 {
                return None;
            }
            Some(raw as u64)
        }
        _ => None,
    }
}

/// 从 `storage_info` JSON 对象提取各 LUN 字节容量。`query_lun < 0` 表示不知道在问哪个 LUN。
pub fn parse_lun_sizes(
    storage_info: &serde_json::Map<String, serde_json::Value>,
    query_lun: i64,
) -> BTreeMap<u32, u64> {
    let mut sizes = BTreeMap::new();

    // ① lunN_size / lun_N_size（大小写不敏感）
    let indexed = |key: &str| -> Option<u32> {
        let lower = key.to_ascii_lowercase();
        let rest = lower.strip_prefix("lun")?.strip_prefix('_').or(lower.strip_prefix("lun"))?;
        let (index_part, suffix) = rest.split_once('_')?;
        if suffix != "size" {
            return None;
        }
        index_part.parse::<u32>().ok()
    };
    for (key, value) in storage_info {
        let Some(lun) = indexed(key) else { continue };
        if let Some(bytes) = parse_storage_unsigned(value) {
            if bytes > 0 {
                sizes.insert(lun, bytes);
            }
        }
    }
    if !sizes.is_empty() {
        return sizes;
    }

    // ② total_blocks × block_size（仅在已知查询 LUN 时归属）
    if query_lun >= 0 {
        let total_blocks = storage_info.get("total_blocks").and_then(parse_storage_unsigned);
        let block_size = storage_info.get("block_size").and_then(parse_storage_unsigned);
        if let (Some(blocks), Some(bs)) = (total_blocks, block_size) {
            if blocks > 0 && bs > 0 {
                if let Some(bytes) = blocks.checked_mul(bs) {
                    sizes.insert(query_lun as u32, bytes);
                    return sizes;
                }
            }
        }
    }

    // ③ lun_size：数组按下标；标量归属查询 LUN
    if let Some(lun_size) = storage_info.get("lun_size") {
        match lun_size {
            serde_json::Value::Array(items) => {
                for (index, item) in items.iter().enumerate() {
                    if let Some(bytes) = parse_storage_unsigned(item) {
                        if bytes > 0 && index <= u32::MAX as usize {
                            sizes.insert(index as u32, bytes);
                        }
                    }
                }
            }
            scalar => {
                if query_lun >= 0 {
                    if let Some(bytes) = parse_storage_unsigned(scalar) {
                        if bytes > 0 {
                            sizes.insert(query_lun as u32, bytes);
                        }
                    }
                }
            }
        }
    }
    sizes
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn resolves_num_disk_sectors_expression() {
        assert_eq!(resolve_sector_expression("NUM_DISK_SECTORS", 1000), Some(1000));
        assert_eq!(resolve_sector_expression("NUM_DISK_SECTORS-5.", 1000), Some(995));
        assert_eq!(resolve_sector_expression("num_disk_sectors + 10", 1000), Some(1010));
        // fail-closed：容量未知必须失败
        assert_eq!(resolve_sector_expression("NUM_DISK_SECTORS-5", 0), None);
        // 超出范围
        assert_eq!(resolve_sector_expression("NUM_DISK_SECTORS-5000", 1000), None);
        assert_eq!(resolve_sector_expression("NUM_DISK_SECTORS*2", 1000), None);
    }

    #[test]
    fn non_ascii_expression_does_not_panic() {
        assert_eq!(resolve_sector_expression("中文中文中文中文中文中文", 1000), None);
        assert_eq!(resolve_sector_expression("NUM_DISK_SECTORS中", 1000), None);
        assert_eq!(resolve_sector_expression("NUM_DISK_SECTORS-1中", 1000), None);
    }

    #[test]
    fn indexed_lun_fields_win() {
        let info = obj(json!({
            "lun0_size": 285212672,
            "lun_1_size": "1073741824",
            "total_blocks": 65536,
            "block_size": 4096
        }));
        let sizes = parse_lun_sizes(&info, 0);
        assert_eq!(sizes.get(&0), Some(&285212672));
        assert_eq!(sizes.get(&1), Some(&1073741824));
        assert_eq!(sizes.len(), 2);
    }

    #[test]
    fn scalar_total_blocks_needs_query_lun() {
        let info = obj(json!({ "total_blocks": 131072, "block_size": 4096 }));
        assert!(parse_lun_sizes(&info, -1).is_empty());       // 不知道问哪个 LUN → 不归属
        assert_eq!(parse_lun_sizes(&info, 2).get(&2), Some(&(131072u64 * 4096)));
    }

    #[test]
    fn lun_size_array_and_scalar() {
        let info = obj(json!({ "lun_size": [285212672, 0, "1073741824"] }));
        let sizes = parse_lun_sizes(&info, -1);
        assert_eq!(sizes.get(&0), Some(&285212672));
        assert!(!sizes.contains_key(&1));                      // 0 视为未知
        assert_eq!(sizes.get(&2), Some(&1073741824));

        let scalar = obj(json!({ "lun_size": 285212672 }));
        assert_eq!(parse_lun_sizes(&scalar, 1).get(&1), Some(&285212672));
        assert!(parse_lun_sizes(&scalar, -1).is_empty());
    }

    #[test]
    fn rejects_overflow_and_fraction() {
        let info = obj(json!({ "total_blocks": 1.8e18, "block_size": 4096 }));
        assert!(parse_lun_sizes(&info, 0).is_empty());
        let info = obj(json!({ "total_blocks": 12.5, "block_size": 4096 }));
        assert!(parse_lun_sizes(&info, 0).is_empty());
    }
}
