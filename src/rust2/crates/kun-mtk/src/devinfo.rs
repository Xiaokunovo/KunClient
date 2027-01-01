//! `devinfo` — 设备读数与存储信息模型（对齐 penumbra 1.1.0 `core/devinfo.rs` + `storage/*` 口径）。
//!
//! 独立实现。分区类型/存储值沿用 [`crate::types`] 的 `DaStorage` / `EmmcPartitionType` /
//! `UfsPartitionType`（协议事实）。UFS 的 part_type 取「LU 序号 + 1」：LU0→1、LU1→2、
//! LU2→3（用户区）、LU3→4（RPMB）…；eMMC 取 `EmmcPartitionType`（USER=8、BOOT1=1…）。

use crate::storage::XmlStorageInfo;
use crate::types::{
    DaStorage, DaTarget, EmmcPartitionType, StorageType, UfsPartitionType,
};

// ── 存储信息 ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmmcStorageInfo {
    pub block_size: u32,
    pub boot1_size: u64,
    pub boot2_size: u64,
    pub rpmb_size: u64,
    pub gp_sizes: [u64; 4],
    pub user_size: u64,
    pub cid: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UfsStorageInfo {
    pub block_size: u32,
    /// LU0 / LU1 / LU2 的容量（字节）。
    pub lu_sizes: [u64; 3],
    pub cid: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageInfo {
    Emmc(EmmcStorageInfo),
    Ufs(UfsStorageInfo),
}

impl StorageInfo {
    pub fn storage_type(&self) -> StorageType {
        match self {
            StorageInfo::Emmc(_) => StorageType::Emmc,
            StorageInfo::Ufs(_) => StorageType::Ufs,
        }
    }

    pub fn da_storage(&self) -> DaStorage {
        match self {
            StorageInfo::Emmc(_) => DaStorage::Emmc,
            StorageInfo::Ufs(_) => DaStorage::Ufs,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            StorageInfo::Emmc(_) => "eMMC",
            StorageInfo::Ufs(_) => "UFS",
        }
    }

    pub fn block_size(&self) -> u32 {
        match self {
            StorageInfo::Emmc(e) => e.block_size,
            StorageInfo::Ufs(u) => u.block_size,
        }
    }

    pub fn user_size(&self) -> u64 {
        match self {
            StorageInfo::Emmc(e) => e.user_size,
            StorageInfo::Ufs(u) => u.lu_sizes[2],
        }
    }

    pub fn pl1_size(&self) -> u64 {
        match self {
            StorageInfo::Emmc(e) => e.boot1_size,
            StorageInfo::Ufs(u) => u.lu_sizes[0],
        }
    }

    pub fn pl2_size(&self) -> u64 {
        match self {
            StorageInfo::Emmc(e) => e.boot2_size,
            StorageInfo::Ufs(u) => u.lu_sizes[1],
        }
    }

    pub fn rpmb_size(&self) -> u64 {
        match self {
            StorageInfo::Emmc(e) => e.rpmb_size,
            StorageInfo::Ufs(_) => 0,
        }
    }

    pub fn total_size(&self) -> u64 {
        match self {
            StorageInfo::Emmc(e) => {
                e.user_size + e.boot1_size + e.boot2_size + e.rpmb_size + e.gp_sizes.iter().sum::<u64>()
            }
            StorageInfo::Ufs(u) => u.lu_sizes.iter().sum(),
        }
    }

    pub fn cid(&self) -> &[u8] {
        match self {
            StorageInfo::Emmc(e) => &e.cid,
            StorageInfo::Ufs(u) => &u.cid,
        }
    }

    pub fn cid_hex(&self) -> String {
        self.cid().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// 用户区目标（eMMC USER / UFS LU2）。
    pub fn user_target(&self) -> DaTarget {
        match self {
            StorageInfo::Emmc(_) => DaTarget {
                storage: DaStorage::Emmc,
                part_type: EmmcPartitionType::User as u32,
                label: "EMMC-USER".to_string(),
            },
            StorageInfo::Ufs(_) => DaTarget {
                storage: DaStorage::Ufs,
                part_type: UfsPartitionType::User as u32,
                label: "UFS-LU2".to_string(),
            },
        }
    }

    pub fn pl1_target(&self) -> DaTarget {
        match self {
            StorageInfo::Emmc(_) => DaTarget {
                storage: DaStorage::Emmc,
                part_type: EmmcPartitionType::Boot1 as u32,
                label: "EMMC-BOOT1".to_string(),
            },
            StorageInfo::Ufs(_) => DaTarget {
                storage: DaStorage::Ufs,
                part_type: 1,
                label: "UFS-LU0".to_string(),
            },
        }
    }

    pub fn pl2_target(&self) -> DaTarget {
        match self {
            StorageInfo::Emmc(_) => DaTarget {
                storage: DaStorage::Emmc,
                part_type: EmmcPartitionType::Boot2 as u32,
                label: "EMMC-BOOT2".to_string(),
            },
            StorageInfo::Ufs(_) => DaTarget {
                storage: DaStorage::Ufs,
                part_type: 2,
                label: "UFS-LU1".to_string(),
            },
        }
    }
}

impl From<XmlStorageInfo> for StorageInfo {
    fn from(v: XmlStorageInfo) -> Self {
        match v {
            XmlStorageInfo::Emmc {
                block_size,
                boot1_size,
                boot2_size,
                rpmb_size,
                gp_sizes,
                user_size,
                cid,
            } => StorageInfo::Emmc(EmmcStorageInfo {
                block_size,
                boot1_size,
                boot2_size,
                rpmb_size,
                gp_sizes,
                user_size,
                cid: parse_hex(&cid),
            }),
            XmlStorageInfo::Ufs { block_size, lu_sizes, cid } => StorageInfo::Ufs(UfsStorageInfo {
                block_size,
                lu_sizes,
                cid: parse_hex(&cid),
            }),
        }
    }
}

fn parse_hex(s: &str) -> Vec<u8> {
    let t = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    if t.len() % 2 != 0 {
        return Vec::new();
    }
    (0..t.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(&t[i..i + 2], 16).ok())
        .collect()
}

/// 解析 XFlash `GetEmmcInfo` 应答（kind u32, block_size u32, boot1/boot2/rpmb/gp1..4/user 8×u64 LE）。
pub fn parse_emmc_info(data: &[u8]) -> Option<EmmcStorageInfo> {
    if data.len() < 72 || data.iter().all(|&b| b == 0) {
        return None;
    }
    let u32_at = |off: usize| u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
    let u64_at = |off: usize| {
        let mut b = [0u8; 8];
        b.copy_from_slice(&data[off..off + 8]);
        u64::from_le_bytes(b)
    };
    let block_size = u32_at(4);
    let boot1_size = u64_at(8);
    let boot2_size = u64_at(16);
    let rpmb_size = u64_at(24);
    let gp_sizes = [u64_at(32), u64_at(40), u64_at(48), u64_at(56)];
    let user_size = u64_at(64);
    if user_size == 0 {
        return None;
    }
    let cid = if data.len() >= 88 { data[72..88].to_vec() } else { Vec::new() };
    Some(EmmcStorageInfo {
        block_size: if block_size == 0 { 512 } else { block_size },
        boot1_size,
        boot2_size,
        rpmb_size,
        gp_sizes,
        user_size,
        cid,
    })
}

/// 解析 XFlash `GetUfsInfo` 应答（kind u32, block_size u32, lu0..lu2 3×u64 LE）。
pub fn parse_ufs_info(data: &[u8]) -> Option<UfsStorageInfo> {
    if data.len() < 32 || data.iter().all(|&b| b == 0) {
        return None;
    }
    let u32_at = |off: usize| u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
    let u64_at = |off: usize| {
        let mut b = [0u8; 8];
        b.copy_from_slice(&data[off..off + 8]);
        u64::from_le_bytes(b)
    };
    let block_size = u32_at(4);
    let lu_sizes = [u64_at(8), u64_at(16), u64_at(24)];
    if lu_sizes[2] == 0 && lu_sizes[0] == 0 && lu_sizes[1] == 0 {
        return None;
    }
    Some(UfsStorageInfo {
        block_size: if block_size == 0 { 4096 } else { block_size },
        lu_sizes,
        cid: Vec::new(),
    })
}

// ── 设备读数 / 分区模型 ──────────────────────────────────────────────────────

/// 设备信息（`info` / `partitions` 命令的读数）。
#[derive(Debug, Clone, Default)]
pub struct DaInfo {
    pub hw_code: u16,
    pub hw_sub_code: u16,
    pub hw_version: u16,
    pub sw_version: u16,
    pub soc_id: Vec<u8>,
    pub da_version: String,
    pub connection_agent: String,
    pub storage: Option<StorageInfo>,
    /// "XFlash" 或 "XML"。
    pub protocol: String,
}

impl DaInfo {
    pub fn hw_code_hex(&self) -> String {
        format!("0x{:04X}", self.hw_code)
    }

    pub fn soc_id_hex(&self) -> String {
        self.soc_id.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn storage_name(&self) -> String {
        self.storage
            .as_ref()
            .map(|s| s.kind_name().to_string())
            .unwrap_or_else(|| "Unknown".to_string())
    }
}

/// 设备分区（来自设备 GPT / 默认布局 / 存储模型）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevicePartition {
    pub name: String,
    pub size: u64,
    pub address: u64,
    pub target: DaTarget,
    /// 来源：`"PGPT"` / `"SGPT"` / `"default"` / `"storage"`。
    pub source: &'static str,
}

impl DevicePartition {
    pub fn new(name: &str, size: u64, address: u64, target: DaTarget, source: &'static str) -> Self {
        Self {
            name: name.to_string(),
            size,
            address,
            target,
            source,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_emmc_response() -> Vec<u8> {
        let mut d = vec![0u8; 104];
        d[0..4].copy_from_slice(&1u32.to_le_bytes()); // kind EMMC
        d[4..8].copy_from_slice(&512u32.to_le_bytes()); // block size
        d[8..16].copy_from_slice(&4_194_304u64.to_le_bytes()); // boot1
        d[16..24].copy_from_slice(&4_194_304u64.to_le_bytes()); // boot2
        d[24..32].copy_from_slice(&16_384u64.to_le_bytes()); // rpmb
        d[64..72].copy_from_slice(&64_000_000_000u64.to_le_bytes()); // user
        d[72] = 0xAB;
        d
    }

    #[test]
    fn parse_emmc_response_fields() {
        let e = parse_emmc_info(&make_emmc_response()).unwrap();
        assert_eq!(e.block_size, 512);
        assert_eq!(e.boot1_size, 4_194_304);
        assert_eq!(e.boot2_size, 4_194_304);
        assert_eq!(e.rpmb_size, 16_384);
        assert_eq!(e.user_size, 64_000_000_000);
        assert_eq!(e.cid[0], 0xAB);
        assert!(parse_emmc_info(&[0u8; 104]).is_none());
        assert!(parse_emmc_info(&[1u8; 10]).is_none());
    }

    #[test]
    fn parse_ufs_response_fields() {
        let mut d = vec![0u8; 128];
        d[0..4].copy_from_slice(&0x30u32.to_le_bytes());
        d[4..8].copy_from_slice(&4096u32.to_le_bytes());
        d[8..16].copy_from_slice(&4_000_000u64.to_le_bytes());
        d[16..24].copy_from_slice(&4_000_000u64.to_le_bytes());
        d[24..32].copy_from_slice(&128_000_000_000u64.to_le_bytes());
        let u = parse_ufs_info(&d).unwrap();
        assert_eq!(u.block_size, 4096);
        assert_eq!(u.lu_sizes, [4_000_000, 4_000_000, 128_000_000_000]);
    }

    #[test]
    fn storage_targets_follow_da_values() {
        let e = StorageInfo::Emmc(EmmcStorageInfo {
            block_size: 512,
            boot1_size: 1,
            boot2_size: 1,
            rpmb_size: 0,
            gp_sizes: [0; 4],
            user_size: 100,
            cid: vec![],
        });
        assert_eq!(e.user_target().storage, DaStorage::Emmc);
        assert_eq!(e.user_target().part_type, 8);
        assert_eq!(e.pl1_target().part_type, 1);
        assert_eq!(e.pl2_target().part_type, 2);

        let u = StorageInfo::Ufs(UfsStorageInfo { block_size: 4096, lu_sizes: [1, 2, 3], cid: vec![] });
        assert_eq!(u.user_target().storage, DaStorage::Ufs);
        assert_eq!(u.user_target().part_type, 3);
        assert_eq!(u.pl1_target().part_type, 1);
        assert_eq!(u.pl2_target().part_type, 2);
        assert_eq!(u.user_size(), 3);
    }

    #[test]
    fn xml_storage_converts_to_storage_info() {
        let x = XmlStorageInfo::Emmc {
            block_size: 512,
            boot1_size: 10,
            boot2_size: 20,
            rpmb_size: 30,
            gp_sizes: [0; 4],
            user_size: 1000,
            cid: "0a0b".to_string(),
        };
        let s: StorageInfo = x.into();
        assert_eq!(s.storage_type(), StorageType::Emmc);
        assert_eq!(s.cid(), &[0x0a, 0x0b]);
        assert_eq!(s.pl1_size(), 10);
    }
}