//! `gpt` — GPT 分区表解析与「GPT → 设备分区表」映射。
//!
//! 协议行为参考 penumbra 1.1.0（`core/storage/gpt.rs` 的 `parse` / `to_partitions`，
//! 以及 `da/xflash/xflash_lib.rs` 的 `get_partitions`），独立实现，未拷贝其源码。
//!
//! 设备分区表的来源与顺序：
//!   1. `preloader` / `preloader_backup`（来自存储模型：eMMC BOOT1/BOOT2 或 UFS LU0/LU1）；
//!   2. `upload("PGPT")` 得到的 32KB GPT（头在偏移 `sector_size` 处）；
//!   3. 失败则 `upload("SGPT")`（条目数组在前、头在末尾一个扇区）；
//!   4. 都失败则只用默认布局（PGPT + SGPT 两个物理分区，不猜业务分区）。

use crate::devinfo::{DevicePartition, StorageInfo};
use crate::storage::GptEntry;

/// GPT 在设备上的固定大小（32KB）。
pub const GPT_SIZE: u64 = 32 * 1024;

/// 解析后的 GPT 表（供 `to_partitions` 使用）。
#[derive(Debug, Clone)]
pub struct GptTable {
    pub sector_size: usize,
    pub is_sgpt: bool,
    pub entries: Vec<GptPartitionEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GptPartitionEntry {
    pub name: String,
    pub start_lba: u64,
    pub end_lba: u64,
    pub type_guid: [u8; 16],
}

const EFI_PART_SIGNATURE: &[u8; 8] = b"EFI PART";
const SECTOR_CANDIDATES: [usize; 5] = [512, 1024, 2048, 4096, 8192];

fn rd_u32(data: &[u8], off: usize) -> Option<u32> {
    let b = data.get(off..off + 4)?;
    Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn rd_u64(data: &[u8], off: usize) -> Option<u64> {
    let b = data.get(off..off + 8)?;
    let mut a = [0u8; 8];
    a.copy_from_slice(b);
    Some(u64::from_le_bytes(a))
}

impl GptTable {
    /// 解析一块 GPT 数据（PGPT 或 SGPT）。
    ///
    /// 探测顺序与 penumbra 一致：先看末尾一个扇区是不是 `EFI PART`（SGPT），
    /// 再看 `sector_size..` 处（PGPT）。扇区大小在 512..8192 里探测。
    pub fn parse(data: &[u8]) -> Option<Self> {
        let end = data.len();
        let mut is_sgpt = false;
        let mut sector_size = 0usize;
        let mut header_offset = 0usize;

        let mut found = false;
        for &ss in &SECTOR_CANDIDATES {
            if end >= ss + 8 && &data[end - ss..end - ss + 8] == EFI_PART_SIGNATURE {
                is_sgpt = true;
                sector_size = ss;
                header_offset = end - ss;
                found = true;
                break;
            }
        }
        if !found {
            for &ss in &SECTOR_CANDIDATES {
                if data.len() >= ss + 8 && &data[ss..ss + 8] == EFI_PART_SIGNATURE {
                    is_sgpt = false;
                    sector_size = ss;
                    header_offset = ss;
                    found = true;
                    break;
                }
            }
        }
        if !found {
            return None;
        }
        let hdr = &data[header_offset..];
        // 头字段：signature(8) rev(4) size(4) crc(4) reserved(4) current(8) backup(8)
        //         first_usable(8) last_usable(8) disk_guid(16) part_entry_lba(8)
        //         num_entries(4) entry_size(4) part_array_crc(4)
        let part_entry_lba = rd_u64(hdr, 72)? as usize;
        let num_entries = rd_u32(hdr, 80)? as usize;
        let entry_size = rd_u32(hdr, 84)? as usize;
        if num_entries == 0 || entry_size < 128 || num_entries > 4096 {
            return None;
        }
        let array_len = num_entries.checked_mul(entry_size)?;
        let entries_data: &[u8] = if is_sgpt {
            data.get(0..array_len)?
        } else {
            let start = part_entry_lba.checked_mul(sector_size)?;
            data.get(start..start.checked_add(array_len)?)?
        };

        let mut entries = Vec::new();
        for i in 0..num_entries {
            let off = i * entry_size;
            let e = &entries_data[off..off + entry_size];
            let start_lba = rd_u64(e, 32)?;
            let end_lba = rd_u64(e, 40)?;
            if start_lba == 0 {
                break;
            }
            let mut guid = [0u8; 16];
            guid.copy_from_slice(&e[0..16]);
            let mut name_units = [0u16; 32];
            for (j, unit) in name_units.iter_mut().enumerate() {
                let o = 56 + j * 2;
                *unit = u16::from_le_bytes([e[o], e[o + 1]]);
            }
            let nul = name_units.iter().position(|&u| u == 0).unwrap_or(32);
            let name = String::from_utf16_lossy(&name_units[..nul]);
            entries.push(GptPartitionEntry {
                name,
                start_lba,
                end_lba,
                type_guid: guid,
            });
        }
        Some(Self {
            sector_size,
            is_sgpt,
            entries,
        })
    }

    /// 把 GPT 条目映射为设备分区（用户区地址空间：`LBA * sector_size`）。
    pub fn to_partitions(&self, storage: &StorageInfo) -> Vec<DevicePartition> {
        let target = storage.user_target();
        let source: &'static str = if self.is_sgpt { "SGPT" } else { "PGPT" };
        let mut out = Vec::new();
        for e in &self.entries {
            if e.end_lba < e.start_lba {
                continue;
            }
            let size = (e.end_lba - e.start_lba + 1) * self.sector_size as u64;
            let address = e.start_lba * self.sector_size as u64;
            out.push(DevicePartition::new(&e.name, size, address, target.clone(), source));
        }
        out
    }

    /// 转成 `storage.rs` 的离线 GPT 条目视图（供 UI / CLI 复用）。
    pub fn as_storage_entries(&self) -> Vec<GptEntry> {
        self.entries
            .iter()
            .map(|e| GptEntry {
                name: e.name.clone(),
                first_lba: e.start_lba,
                last_lba: e.end_lba,
                type_guid: e.type_guid,
            })
            .collect()
    }
}

/// 两个物理 GPT 分区（PGPT@0、SGPT@末尾 32KB），属于存储的用户区。
pub fn physical_gpt_partitions(storage: &StorageInfo) -> Vec<DevicePartition> {
    let target = storage.user_target();
    let user_size = storage.user_size();
    let mut out = vec![DevicePartition::new("PGPT", GPT_SIZE, 0, target.clone(), "default")];
    if user_size > GPT_SIZE {
        out.push(DevicePartition::new(
            "SGPT",
            GPT_SIZE,
            user_size - GPT_SIZE,
            target,
            "default",
        ));
    }
    out
}

/// `preloader` / `preloader_backup` 两个物理分区（来自存储模型的 PL1/PL2 区）。
pub fn preloader_partitions(storage: &StorageInfo) -> Vec<DevicePartition> {
    let mut out = Vec::new();
    let pl1 = storage.pl1_size();
    let pl2 = storage.pl2_size();
    if pl1 > 0 {
        out.push(DevicePartition::new("preloader", pl1, 0, storage.pl1_target(), "storage"));
    }
    if pl2 > 0 {
        out.push(DevicePartition::new(
            "preloader_backup",
            pl2,
            0,
            storage.pl2_target(),
            "storage",
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devinfo::{EmmcStorageInfo, StorageInfo};
    use crate::types::{DaStorage, EmmcPartitionType};

    fn storage() -> StorageInfo {
        StorageInfo::Emmc(EmmcStorageInfo {
            block_size: 512,
            boot1_size: 0x400000,
            boot2_size: 0x400000,
            rpmb_size: 0,
            gp_sizes: [0; 4],
            user_size: 0x100000,
            cid: vec![],
        })
    }

    fn build_pgpt(sector_size: usize, names: &[(&str, u64, u64)]) -> Vec<u8> {
        let mut data = vec![0u8; GPT_SIZE as usize];
        let hdr_off = sector_size;
        data[hdr_off..hdr_off + 8].copy_from_slice(EFI_PART_SIGNATURE);
        data[hdr_off + 72..hdr_off + 80].copy_from_slice(&2u64.to_le_bytes()); // part entry lba=2
        data[hdr_off + 80..hdr_off + 84].copy_from_slice(&128u32.to_le_bytes());
        data[hdr_off + 84..hdr_off + 88].copy_from_slice(&128u32.to_le_bytes());
        for (i, (name, start, end)) in names.iter().enumerate() {
            let off = 2 * sector_size + i * 128;
            data[off + 32..off + 40].copy_from_slice(&start.to_le_bytes());
            data[off + 40..off + 48].copy_from_slice(&end.to_le_bytes());
            for (j, unit) in name.encode_utf16().enumerate() {
                data[off + 56 + j * 2..off + 56 + j * 2 + 2].copy_from_slice(&unit.to_le_bytes());
            }
        }
        data
    }

    #[test]
    fn parses_pgpt_and_maps_partitions_to_user_space() {
        let data = build_pgpt(512, &[("boot", 0x400, 0x7FF), ("system", 0x800, 0xFFF)]);
        let gpt = GptTable::parse(&data).expect("应能解析 PGPT");
        assert_eq!(gpt.sector_size, 512);
        assert!(!gpt.is_sgpt);
        assert_eq!(gpt.entries.len(), 2);
        assert_eq!(gpt.entries[0].name, "boot");

        let parts = gpt.to_partitions(&storage());
        assert_eq!(parts[0].name, "boot");
        assert_eq!(parts[0].address, 0x400 * 512);
        assert_eq!(parts[0].size, 0x400 * 512);
        assert_eq!(parts[0].target.storage, DaStorage::Emmc);
        assert_eq!(parts[0].target.part_type, EmmcPartitionType::User as u32);
        assert_eq!(parts[0].source, "PGPT");
    }

    #[test]
    fn parses_sgpt_with_header_at_tail() {
        // SGPT 布局：条目数组在开头，头在最后一个扇区
        let mut data = vec![0u8; GPT_SIZE as usize];
        let hdr_off = data.len() - 4096;
        data[hdr_off..hdr_off + 8].copy_from_slice(EFI_PART_SIGNATURE);
        data[hdr_off + 80..hdr_off + 84].copy_from_slice(&128u32.to_le_bytes());
        data[hdr_off + 84..hdr_off + 88].copy_from_slice(&128u32.to_le_bytes());
        let off = 0usize;
        data[off + 32..off + 40].copy_from_slice(&4u64.to_le_bytes());
        data[off + 40..off + 48].copy_from_slice(&5u64.to_le_bytes());
        for (j, unit) in "vendor".encode_utf16().enumerate() {
            data[off + 56 + j * 2..off + 56 + j * 2 + 2].copy_from_slice(&unit.to_le_bytes());
        }
        let gpt = GptTable::parse(&data).expect("应能解析 SGPT");
        assert!(gpt.is_sgpt);
        assert_eq!(gpt.sector_size, 4096);
        assert_eq!(gpt.entries.len(), 1);
        assert_eq!(gpt.entries[0].name, "vendor");
        let parts = gpt.to_partitions(&storage());
        assert_eq!(parts[0].source, "SGPT");
        assert_eq!(parts[0].address, 4 * 4096);
    }

    #[test]
    fn invalid_data_returns_none() {
        assert!(GptTable::parse(&vec![0u8; GPT_SIZE as usize]).is_none());
        assert!(GptTable::parse(&[0u8; 16]).is_none());
    }

    #[test]
    fn default_layout_has_pgpt_and_sgpt_at_user_edges() {
        let parts = physical_gpt_partitions(&storage());
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].name, "PGPT");
        assert_eq!(parts[0].address, 0);
        assert_eq!(parts[0].size, GPT_SIZE);
        assert_eq!(parts[1].name, "SGPT");
        assert_eq!(parts[1].address, 0x100000 - GPT_SIZE);
    }

    #[test]
    fn preloader_partitions_come_from_storage_model() {
        let parts = preloader_partitions(&storage());
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].name, "preloader");
        assert_eq!(parts[0].size, 0x400000);
        assert_eq!(parts[0].target.part_type, EmmcPartitionType::Boot1 as u32);
        assert_eq!(parts[0].address, 0);
        assert_eq!(parts[1].name, "preloader_backup");
        assert_eq!(parts[1].target.part_type, EmmcPartitionType::Boot2 as u32);
        assert_eq!(parts[0].source, "storage");
    }
}