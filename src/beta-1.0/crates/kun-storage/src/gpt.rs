//! GPT 解析 —— 移植自 `src/cpp/storage/GptParser.cpp`。
//!
//! 行为对齐说明：与 C++ 版一致，**不校验** 头 CRC32（C++ 接受哪些表，Rust 版同样接受；
//! 校验交给上层「写前备份」流程保证可恢复）。`kun-core::crc32` 已备好，后续可加可选严格模式。
//!
//! 输入：LBA0.. 的原始字节（至少含主 GPT 头 + 分区项表，通常读 33 扇区足够）。

use kun_core::bytes::{read_le_u16, read_le_u32, read_le_u64};
use kun_core::{Error, PartitionInfo, Result};

const GPT_HEADER_SIZE_MIN: u32 = 92;
const MAX_ENTRIES: u32 = 4096;
const MAX_ENTRY_SIZE: u32 = 4096;
const MIN_ENTRY_SIZE: u32 = 128;

/// 标准 GPT 分区项数组大小：128 个分区项 × 128 字节 = 16384 字节。
const GPT_ENTRY_ARRAY_BYTES: u64 = 128 * 128;

/// 读「主 GPT」（LBA 0 起的保护 MBR + GPT 头 + 分区项数组）需要读多少个扇区。
///
/// 与 C++ 正式版 `EdlWorker.cpp` 的 `gptSectors` 同口径：
///   · 512 字节扇区（eMMC）：2 + 32 = 34 扇区；
///   · 4096 字节扇区（UFS）：2 + 4 = 6 扇区。
///
/// 欧加 VIP 的 Digest 权限表只授权 `PrimaryGPT  start=0  num=6`（4K 扇区）。
/// 若按 512 字节扇区的习惯一律读 34 个扇区，`devprg_svip_check_permission`
/// 会以「请求范围超出条目范围」拒绝（设备原文 `not allowed on external network`）。
pub fn primary_gpt_sector_count(sector_size: u32) -> u64 {
    let sector = sector_size.max(512) as u64;
    2 + GPT_ENTRY_ARRAY_BYTES.div_ceil(sector)
}

/// 解析 GPT，返回分区列表。`lun` 仅作标记写入结果（不校验）。
pub fn parse_gpt(data: &[u8], sector_size: u32, lun: u32) -> Result<Vec<PartitionInfo>> {
    let sector: usize = sector_size as usize;
    if sector < 512 {
        return Err(Error::invalid_input("GPT 数据长度不足"));
    }
    if data.len() < sector * 2 {
        return Err(Error::invalid_input("GPT 数据长度不足（至少需要 2 扇区）"));
    }

    let header = sector;
    if data.get(header..header + 8) != Some(b"EFI PART") {
        return Err(Error::not_found("未找到 GPT 头签名"));
    }

    let header_size = read_le_u32(data, header + 12).ok_or_else(|| Error::protocol("GPT 头字段异常"))?;
    let entry_lba = read_le_u64(data, header + 72).ok_or_else(|| Error::protocol("GPT 头字段异常"))?;
    let entry_count = read_le_u32(data, header + 80).ok_or_else(|| Error::protocol("GPT 头字段异常"))?;
    let entry_size = read_le_u32(data, header + 84).ok_or_else(|| Error::protocol("GPT 头字段异常"))?;

    if header_size < GPT_HEADER_SIZE_MIN
        || header_size > sector_size
        || entry_size < MIN_ENTRY_SIZE
        || entry_size > MAX_ENTRY_SIZE
        || entry_count == 0
        || entry_count > MAX_ENTRIES
    {
        return Err(Error::protocol("GPT 头字段异常"));
    }

    let table_offset = entry_lba
        .checked_mul(sector as u64)
        .ok_or_else(|| Error::invalid_input("GPT 分区项起始地址溢出"))?;
    let table_bytes = entry_count as u64 * entry_size as u64;
    if table_offset > data.len() as u64 || table_bytes > data.len() as u64 - table_offset {
        return Err(Error::protocol("GPT 分区项超出已读取范围"));
    }

    let mut partitions = Vec::new();
    for index in 0..entry_count as u64 {
        let offset = (table_offset + index * entry_size as u64) as usize;
        let entry = &data[offset..offset + entry_size as usize];
        if entry[..16].iter().all(|&b| b == 0) {
            continue;
        }
        let first_lba = read_le_u64(entry, 32).expect("entry_size >= 128");
        let last_lba = read_le_u64(entry, 40).expect("entry_size >= 128");
        if last_lba < first_lba {
            continue;
        }
        partitions.push(PartitionInfo {
            name: utf16le_name(&entry[56..entry.len().min(56 + 72)]),
            type_guid: mixed_endian_guid(&entry[..16]),
            unique_guid: mixed_endian_guid(&entry[16..32]),
            lun,
            first_lba,
            last_lba,
            attributes: read_le_u64(entry, 48).expect("entry_size >= 128"),
            sector_size_bytes: 0,
            absolute_sector_range: false,
        });
    }

    if partitions.is_empty() {
        return Err(Error::not_found("GPT 中没有有效分区项"));
    }
    Ok(partitions)
}

/// GPT 的 GUID 是「前三个字段小端、后两个字段大端」的混合字节序。
/// 输出大写 RFC 4122 形式 `XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX`（无花括号，与 C++ QUuid::WithoutBraces 一致）。
pub fn mixed_endian_guid(bytes: &[u8]) -> String {
    assert_eq!(bytes.len(), 16);
    let d1 = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let d2 = u16::from_le_bytes([bytes[4], bytes[5]]);
    let d3 = u16::from_le_bytes([bytes[6], bytes[7]]);
    format!(
        "{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{}",
        bytes[8],
        bytes[9],
        bytes[10..16].iter().map(|b| format!("{b:02X}")).collect::<String>()
    )
}

fn utf16le_name(bytes: &[u8]) -> String {
    let mut name = String::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 2 <= bytes.len() {
        let unit = read_le_u16(bytes, i).unwrap_or(0);
        if unit == 0 {
            break;
        }
        match char::from_u32(unit as u32) {
            Some(ch) => name.push(ch),
            None => name.push('\u{FFFD}'),
        }
        i += 2;
    }
    name.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_gpt() -> Vec<u8> {
        let sector = 512usize;
        let mut data = vec![0u8; sector * 34];
        data[sector..sector + 8].copy_from_slice(b"EFI PART");
        data[sector + 12..sector + 16].copy_from_slice(&92u32.to_le_bytes()); // header size
        data[sector + 72..sector + 80].copy_from_slice(&2u64.to_le_bytes()); // entry LBA
        data[sector + 80..sector + 84].copy_from_slice(&128u32.to_le_bytes()); // entry count 128（行为对齐 C++：按声明值算表大小）
        data[sector + 84..sector + 88].copy_from_slice(&128u32.to_le_bytes()); // entry size 128
        // entry 0 @ LBA2：类型 = Microsoft basic data（混合端）
        let entry = sector * 2;
        let type_guid: [u8; 16] = [0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7];
        let unique_guid: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        data[entry..entry + 16].copy_from_slice(&type_guid);
        data[entry + 16..entry + 32].copy_from_slice(&unique_guid);
        data[entry + 32..entry + 40].copy_from_slice(&2048u64.to_le_bytes());
        data[entry + 40..entry + 48].copy_from_slice(&4095u64.to_le_bytes());
        data[entry + 48..entry + 56].copy_from_slice(&0u64.to_le_bytes());
        // name "boot" UTF-16LE
        for (i, unit) in [0x62u16, 0x6f, 0x6f, 0x74, 0].iter().enumerate() {
            data[entry + 56 + i * 2..entry + 58 + i * 2].copy_from_slice(&unit.to_le_bytes());
        }
        data
    }

    #[test]
    fn parses_entries_and_guid_endianness() {
        let data = build_gpt();
        let partitions = parse_gpt(&data, 512, 0).unwrap();
        assert_eq!(partitions.len(), 1);
        let p = &partitions[0];
        assert_eq!(p.name, "boot");
        assert_eq!(p.first_lba, 2048);
        assert_eq!(p.last_lba, 4095);
        assert_eq!(p.sector_count(), 2048);
        // 混合端：d1/d2/d3 小端反转，d4/d5 原样大写
        assert_eq!(p.type_guid, "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7");
        assert_eq!(p.unique_guid, "04030201-0605-0807-090A-0B0C0D0E0F10");
    }

    #[test]
    fn rejects_bad_signature() {
        let mut data = build_gpt();
        data[512] = b'X';
        let err = parse_gpt(&data, 512, 0).unwrap_err();
        assert!(matches!(err.kind, kun_core::ErrorKind::NotFound));
    }

    #[test]
    fn rejects_truncated_table() {
        let mut data = build_gpt();
        data.truncate(1100); // 头完整（512..1024），但声称的 128 项分区表远超已读范围
        let err = parse_gpt(&data, 512, 0).unwrap_err();
        assert!(matches!(err.kind, kun_core::ErrorKind::Protocol));
    }

    #[test]
    fn primary_gpt_sector_count_matches_sector_size() {
        // 512B（eMMC）：MBR 1 + 头 1 + 128 项×128B = 32 扇区 → 34
        assert_eq!(primary_gpt_sector_count(512), 34);
        // 4096B（UFS）：2 + 4 = 6，正好覆盖 4096..24576 的分区项数组
        assert_eq!(primary_gpt_sector_count(4096), 6);
        assert_eq!(primary_gpt_sector_count(4096) * 4096, 24576);
        // 欧加 VIP Digest 只授权 PrimaryGPT num=6（4K 扇区），不能多读
        assert!(primary_gpt_sector_count(4096) <= 6);
    }
}
