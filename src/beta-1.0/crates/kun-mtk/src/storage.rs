//! MTK 存储层抽象：eMMC / UFS / GPT。
//!
//! ## 为什么需要这一层
//!
//! 此前 [`crate::types::StorageType`] 只是一个枚举，用来标识「这是 UFS 还是 eMMC」，
//! 但**分区怎么寻址**是散落在各处的：
//!
//!   · eMMC 的 boot 区（boot0/boot1）与 user 区是**两个独立地址空间**；
//!   · UFS 有 LU0..LU7，每个 LU 自己的容量要单独读；
//!   · GPT 在 eMMC 上可能落在 user 区，也可能落在 boot 区（`GPT_BOT` 区域）。
//!
//! 刷机最常见的「分区读到了但内容是 0」或「刷完变砖」，根因就是**按错了存储模型**。
//! 把寻址规则收进一层，各处只问「这个分区在哪、怎么读」，就不会各写各的。
//!
//! ## 与 penumbra 的关系
//!
//! 参考 <https://github.com/Shomy/penumbra> 的 `core/src/core/storage/{emmc,ufs,gpt}.rs`
//! 的**设计思路**（存储类型 → 分区模型 → 统一寻址接口），实现为独立代码。
//! penumbra 是 AGPL-3.0-or-later，与本项目 GPL-3.0-only 不兼容直接合并，
//! 因此这里**只参考思路、不复制代码**。详见仓库根
//! `src/rust2/THIRD_PARTY-NOTICES-COPIED-CODE.md`。
//!
//! ## 单位约定
//!
//! **一律用字节**。MTK 设备链路上出现过 KB/MB 混用导致分区偏移算错的事故，
//! 所以类型层面只留字节，换算在解析边界一次性做完。

use crate::{Error, Result};

/// 存储硬件类型。
///
/// 数值口径与 DA 的 `HW_StorageType_E` 一致，但**不复用**那个枚举 ——
/// DA 的值是 0/1/2/3/4/5，这里的值是协议层自己的，不要混用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StorageKind {
    Unknown,
    Emmc,
    Ufs,
}

/// eMMC 的 boot 分区号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmmcBoot {
    Boot0,
    Boot1,
    User,
}

/// UFS 的逻辑单元号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UfsLu(pub u8);

impl UfsLu {
    pub const LU0: UfsLu = UfsLu(0);

    pub fn index(self) -> u8 {
        self.0
    }
}

/// 一个分区的定位信息。
///
/// 这是本层的核心：**所有读写的入口都只认这个结构**，
/// 上层（scatter / xml_da / worker）不需要知道底层是 eMMC 还是 UFS。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    pub name: String,
    /// 容量（字节）。
    pub size: u64,
    /// 起始地址（字节）。eMMC boot 区用 boot 区的地址空间，user 区用 user 的。
    pub address: u64,
    pub kind: PartitionKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartitionKind {
    /// eMMC 的某个 boot 区或 user 区。
    Emmc { boot: EmmcBoot },
    /// UFS 的某个 LU。
    Ufs { lu: UfsLu },
    /// 未知存储（GPT 直读时用）。
    Unknown,
}

/// eMMC 硬件信息（容量等）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmmcInfo {
    /// boot0 / boot1 各自的容量（字节）。
    pub boot_size: u64,
    /// user 区容量（字节）。
    pub user_size: u64,
}

/// UFS 单个 LU 的容量（字节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UfsLuInfo {
    pub size: u64,
}

/// GPT 分区表项。
///
/// 只保留刷机需要的字段：名字、起止 LBA、类型 GUID。
/// GUID 全量存着占内存且用不上，但**类型要留着** ——
/// 判断「这是 userdata 还是 metadata」要用它。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GptEntry {
    pub name: String,
    pub first_lba: u64,
    pub last_lba: u64,
    /// 分区类型 GUID（16 字节）。
    pub type_guid: [u8; 16],
}

impl GptEntry {
    /// 容量（字节）。`sector_size` 是每 LBA 的字节数。
    pub fn size_bytes(&self, sector_size: u64) -> u64 {
        if self.last_lba < self.first_lba {
            return 0;
        }
        (self.last_lba - self.first_lba + 1) * sector_size
    }

    /// 起始偏移（字节）。
    pub fn offset_bytes(&self, sector_size: u64) -> u64 {
        self.first_lba * sector_size
    }

    /// 是否是 Linux metadata 分区（`metadata` 类型 GUID）。
    ///
    /// metadata 是**加密用户数据**的分区：未加密的设备上它是空的，
    /// 解密失败时刷写它会直接变砖。所以调用方要能先判断出来。
    pub fn is_linux_metadata(&self) -> bool {
        // FIDO Alliance / Linux Foundation 的 metadata 类型 GUID（LE 字节序）
        const LINUX_METADATA: [u8; 16] = [
            0xe8, 0x6c, 0x0d, 0x46, 0x59, 0x84, 0x64, 0x49, 0x7d, 0x1d, 0x43, 0x4d, 0x65, 0x5d,
            0xc0, 0xb5,
        ];
        self.type_guid == LINUX_METADATA
    }

    /// 是否是 Android `userdata` 分区。
    pub fn is_userdata(&self) -> bool {
        const ANDROID_USERDATA: [u8; 16] = [
            0x28, 0x7d, 0x22, 0x8c, 0x9a, 0x76, 0x4d, 0x41, 0xa1, 0x41, 0x11, 0x35, 0x56, 0x29,
            0x6d, 0x54,
        ];
        self.type_guid == ANDROID_USERDATA
    }
}

/// GPT 头（第一个扇区）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GptHeader {
    pub sector_size: u32,
    /// GPT 自身占用的扇区数（通常 2：头 + 数组）。
    pub header_sectors: u32,
    pub first_usable_lba: u64,
    pub last_usable_lba: u64,
    pub partition_entry_lba: u64,
    pub num_partition_entries: u32,
    pub partition_entry_size: u32,
    /// GPT 头在**原始数据**里的字节偏移。
    ///
    /// 0 = 文件开头就是头（只导出了头本身）；
    /// 4096 = 文件从 LBA 0 开始，头在第二个扇区（完整 dump）。
    ///
    /// 🔴 分区项数组的绝对位置 = `header_offset + partition_entry_lba * sector_size`。
    ///    少了这个偏移，从设备读出来的 dump 会读错位置（读到全零）。
    pub header_offset: usize,
}

impl Default for GptHeader {
    fn default() -> Self {
        Self {
            sector_size: 512,
            header_sectors: 2,
            first_usable_lba: 34,
            last_usable_lba: 0,
            partition_entry_lba: 2,
            num_partition_entries: 128,
            partition_entry_size: 128,
            header_offset: 0,
        }
    }
}

/// 找到 GPT 头在数据里的偏移。
///
/// ## 为什么需要这一步
///
/// GPT 的标准布局是：
///
/// ```text
/// LBA 0   保护 MBR
/// LBA 1   GPT 头
/// LBA 2.. 分区项数组
/// ```
///
/// 但用户手里的文件有**两种**来源：
///
///   · **整个 LBA 0 开始的 dump**（从设备读出来的原始扇区）——
///     GPT 头在偏移 `sector_size` 处；
///   · **只导出了 GPT 头本身**（某些工具的输出）——
///     GPT 头在偏移 0。
///
/// 两种都常见。写死按偏移 0 读，第二种能解析第一种不能；
/// 写死按 `sector_size` 读则相反。
///
/// 所以这里**两个位置都试**，先看签名在不在。
///
/// 返回 `(偏移, 该处的扇区大小)`。
pub fn locate_gpt_header(data: &[u8]) -> Option<(usize, u32)> {
    const SIGNATURE: &[u8] = b"EFI PART";
    // 候选 1：文件开头
    if data.len() >= 92 && &data[0..8] == SIGNATURE {
        return Some((0, 512));
    }
    // 候选 2：第一个扇区之后（保护 MBR + GPT 头）
    // 扇区大小未知，先试常见的 512 / 4096。
    for sector_size in [512u32, 4096u32] {
        let off = sector_size as usize;
        if data.len() >= off + 92 && &data[off..off + 8] == SIGNATURE {
            return Some((off, sector_size));
        }
    }
    None
}

/// 解析 GPT 头。
///
/// 只取刷机需要的字段，不做完整校验 —— 设备上的 GPT 偶尔有非标准字段，
/// 校验太严会把能用的分区表判成无效。
///
/// `sector_size` 用 0 表示「沿用 GPT 自报的值」；MTK 设备多为 4096。
pub fn parse_gpt_header(raw: &[u8]) -> Result<GptHeader> {
    if raw.len() < 92 {
        return Err(Error::invalid_input("GPT 头太短，读到的不是 GPT"));
    }
    // "EFI PART" 签名
    if &raw[0..8] != b"EFI PART" {
        return Err(Error::invalid_input("没有 EFI PART 签名，不是 GPT"));
    }
    let u32le = |off: usize| -> u32 {
        u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
    };
    let u64le = |off: usize| -> u64 {
        let mut b = [0u8; 8];
        b.copy_from_slice(&raw[off..off + 8]);
        u64::from_le_bytes(b)
    };

    let header = GptHeader {
        sector_size: u32le(12),
        // revision 在 8..12
        header_sectors: u32le(20),
        first_usable_lba: u64le(40),
        last_usable_lba: u64le(48),
        partition_entry_lba: u64le(72),
        num_partition_entries: u32le(80),
        partition_entry_size: u32le(84),
        header_offset: 0,
    };

    // GPT 自报的 sector_size 不可信（有些设备填 0 或 512 但实际是 4096）。
    // 上限保护：解析时不能拿它直接做乘法，否则一个坏值就能溢出。
    if header.sector_size == 0 || header.sector_size > 65536 {
        return Err(Error::invalid_input(format!(
            "GPT 头里的扇区大小异常：{}",
            header.sector_size
        )));
    }
    if header.num_partition_entries > 1024 {
        return Err(Error::invalid_input(format!(
            "GPT 分区项数量异常：{}",
            header.num_partition_entries
        )));
    }
    if header.partition_entry_size < 128 || header.partition_entry_size > 4096 {
        return Err(Error::invalid_input(format!(
            "GPT 分区项大小异常：{}",
            header.partition_entry_size
        )));
    }
    Ok(header)
}

/// 从原始数据里完整解析 GPT（定位头 → 读头 → 取分区项）。
///
/// 这是**给调用方用的高层入口** —— 免去自己算偏移、自己判断文件布局。
///
/// `data` 可以是：
///   · 从 LBA 0 开始的完整 dump（GPT 头在第二个扇区）；
///   · 只含 GPT 头的文件（GPT 头在开头）。
///
/// 返回 `(头, 分区项)`。
pub fn parse_gpt(data: &[u8]) -> Result<(GptHeader, Vec<GptEntry>)> {
    let Some((offset, detected_sector)) = locate_gpt_header(data) else {
        return Err(Error::invalid_input(
            "没找到 GPT 头（既不在文件开头，也不在第二个扇区）",
        ));
    };
    let mut header = parse_gpt_header(&data[offset..])?;
    header.header_offset = offset;

    // 🔴 分区项的位置 = 绝对 LBA × 扇区大小。
    //
    //    `partition_entry_lba` 是**绝对 LBA**（从磁盘 LBA 0 算起），
    //    不是相对 GPT 头的偏移 —— 两种坐标系不能相加。
    //    之前写成 `offset + lba * sector`，把头偏移加了两次，
    //    从设备读出来的 dump（头在 LBA 1）会读到全零、解析出 0 个分区。
    //
    //    实测：镜像头在 4096、entry_lba=2 → 数组应在 8192；
    //    错误算法算出 12288（2×4096 之后又加了一次 4096）。
    //
    //    扇区大小：GPT 头自报值不可信（它自己可能写 512 而实际是 4096，见
    //    parse_gpt_header 的注释）。头不在文件开头时，以 locate_gpt_header
    //    实际定位到的扇区大小为准；头就在开头（单独的头文件）才用头里声明值。
    let sector = if offset == 0 {
        header.sector_size as u64
    } else {
        detected_sector as u64
    };
    header.sector_size = sector as u32;
    let entry_off = header
        .partition_entry_lba
        .checked_mul(sector)
        .ok_or_else(|| Error::invalid_input("GPT 分区项偏移溢出"))?;
    let entry_bytes = (header.num_partition_entries as u64)
        .checked_mul(header.partition_entry_size as u64)
        .ok_or_else(|| Error::invalid_input("GPT 分区项表大小溢出"))?;
    let entry_off_usize =
        usize::try_from(entry_off).map_err(|_| Error::invalid_input("GPT 分区项偏移超出平台范围"))?;
    let Some(slice) = data.get(entry_off_usize..) else {
        return Err(Error::invalid_input(
            "GPT 分区项数组超出文件范围（文件可能被截断）",
        ));
    };
    if (slice.len() as u64) < entry_bytes {
        return Err(Error::invalid_input(
            "GPT 分区项数组不完整（文件可能被截断）",
        ));
    }
    let entries = parse_gpt_entries(&slice[..entry_bytes as usize], &header);
    Ok((header, entries))
}

/// 解析 GPT 分区项数组。
///
/// `raw` 是分区项数组的原始字节（长度 = num_entries × entry_size）。
/// 尾部未使用的项（全零）会被跳过。
pub fn parse_gpt_entries(raw: &[u8], header: &GptHeader) -> Vec<GptEntry> {
    let mut out = Vec::new();
    let entry_size = header.partition_entry_size as usize;
    // 条目至少要 128 字节（名字字段止于 56..128）；公开函数自身必须校验，
    // 不能依赖调用方先过 parse_gpt_header 的检查。
    if entry_size < 128 || header.num_partition_entries > 4096 {
        return out;
    }
    for i in 0..header.num_partition_entries as usize {
        let Some(start) = i.checked_mul(entry_size) else {
            break;
        };
        let Some(end) = start.checked_add(entry_size) else {
            break;
        };
        if end > raw.len() {
            break;
        }
        let item = &raw[start..start + entry_size];
        // 全零 = 未使用
        if item.iter().all(|b| *b == 0) {
            continue;
        }
        let mut type_guid = [0u8; 16];
        type_guid.copy_from_slice(&item[0..16]);
        let first_lba = u64::from_le_bytes(item[32..40].try_into().unwrap_or([0; 8]));
        let last_lba = u64::from_le_bytes(item[40..48].try_into().unwrap_or([0; 8]));
        // 名字是 UTF-16LE，56 字节（28 个码元），到第一个 NUL 结束
        let name = decode_utf16le_name(&item[56..120]);
        if name.is_empty() {
            continue;
        }
        out.push(GptEntry {
            name,
            first_lba,
            last_lba,
            type_guid,
        });
    }
    out
}

/// 解码 GPT 分区名（UTF-16LE）。
fn decode_utf16le_name(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let code = u16::from_le_bytes([chunk[0], chunk[1]]);
        if code == 0 {
            break;
        }
        units.push(code);
    }
    String::from_utf16_lossy(&units)
}

/// eMMC 的分区模型。
///
/// eMMC 的三个地址空间是**分开寻址**的：
///   · boot0 / boot1：各有一个自己的起始地址（通常 0 / boot_size）；
///   · user：从 user_size 之后的 user 区地址空间开始。
///
/// 所以同一个「boot」分区，在 boot0 和 boot1 上是两个不同的位置。
#[derive(Debug, Clone)]
pub struct EmmcStorage {
    pub info: EmmcInfo,
}

impl EmmcStorage {
    pub fn new(info: EmmcInfo) -> Self {
        Self { info }
    }

    /// 某个 boot 区的起始地址。
    pub fn boot_base(&self, boot: EmmcBoot) -> u64 {
        match boot {
            EmmcBoot::Boot0 => 0,
            EmmcBoot::Boot1 => self.info.boot_size,
            EmmcBoot::User => 0,
        }
    }

    /// 某个 boot 区的容量。
    pub fn boot_capacity(&self, boot: EmmcBoot) -> u64 {
        match boot {
            EmmcBoot::Boot0 | EmmcBoot::Boot1 => self.info.boot_size,
            EmmcBoot::User => self.info.user_size,
        }
    }

    /// 用户区分区的定位。
    ///
    /// `offset` 是**相对 user 区**的偏移（字节）。
    pub fn user_partition(&self, name: &str, offset: u64, size: u64) -> Partition {
        Partition {
            name: name.to_string(),
            size,
            // user 区地址空间通常从 0 开始（boot 区在另一个空间里）
            address: offset,
            kind: PartitionKind::Emmc { boot: EmmcBoot::User },
        }
    }

    /// boot 区分区的定位。
    ///
    /// `offset` 是**相对该 boot 区**的偏移（字节）。
    pub fn boot_partition(&self, name: &str, boot: EmmcBoot, offset: u64, size: u64) -> Partition {
        Partition {
            name: name.to_string(),
            size,
            address: self.boot_base(boot) + offset,
            kind: PartitionKind::Emmc { boot },
        }
    }
}

/// UFS 的分区模型。
#[derive(Debug, Clone)]
pub struct UfsStorage {
    /// 各 LU 的容量（按 LU 索引，缺失的补 0）。
    pub lus: Vec<UfsLuInfo>,
}

impl UfsStorage {
    pub fn new(lus: Vec<UfsLuInfo>) -> Self {
        Self { lus }
    }

    /// 某个 LU 的容量。
    pub fn lu_size(&self, lu: UfsLu) -> u64 {
        self.lus
            .get(lu.index() as usize)
            .map(|i| i.size)
            .unwrap_or(0)
    }

    /// 某个 LU 上的分区定位。
    ///
    /// UFS 每个 LU 的地址空间**独立**，所以同一个 LBA 在不同 LU 上是不同位置。
    pub fn lu_partition(&self, name: &str, lu: UfsLu, offset: u64, size: u64) -> Partition {
        Partition {
            name: name.to_string(),
            size,
            address: offset,
            kind: PartitionKind::Ufs { lu },
        }
    }
}

/// 把 GPT 分区项转成统一的分区定位。
///
/// `storage` 决定 GPT 落在哪个地址空间：
///   · eMMC：GPT 在 user 区（少数机型在 boot 区，用 `emmc.gpt_in_boot` 指定）。
///   · UFS：GPT 在 LU0。
///
/// `lba` 已是**绝对 LBA**（从 GPT 项读出来的就是）。
pub fn partition_from_gpt(
    storage: &StorageKind,
    entries: &[GptEntry],
    header: &GptHeader,
    emmc: Option<&EmmcStorage>,
    gpt_in_boot: bool,
) -> Vec<Partition> {
    let sector = header.sector_size as u64;
    let mut out = Vec::with_capacity(entries.len());
    for e in entries {
        let size = e.size_bytes(sector);
        let offset = e.offset_bytes(sector);
        let kind = match storage {
            StorageKind::Emmc => {
                let boot = if gpt_in_boot {
                    EmmcBoot::Boot0
                } else {
                    EmmcBoot::User
                };
                PartitionKind::Emmc { boot }
            }
            StorageKind::Ufs => PartitionKind::Ufs { lu: UfsLu::LU0 },
            StorageKind::Unknown => PartitionKind::Unknown,
        };
        let address = match (storage, emmc) {
            (StorageKind::Emmc, Some(s)) if gpt_in_boot => s.boot_base(EmmcBoot::Boot0) + offset,
            _ => offset,
        };
        out.push(Partition {
            name: e.name.clone(),
            size,
            address,
            kind,
        });
    }
    out
}

/// 按名字找分区。
pub fn find_partition<'a>(parts: &'a [Partition], name: &str) -> Option<&'a Partition> {
    parts
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
        .or_else(|| {
            // 常见的别名写法差异
            parts.iter().find(|p| {
                p.name
                    .replace(['_', '-'], "")
                    .eq_ignore_ascii_case(&name.replace(['_', '-'], ""))
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一个最小 GPT 头。
    fn make_header(sector_size: u32) -> Vec<u8> {
        let mut h = vec![0u8; 92];
        h[0..8].copy_from_slice(b"EFI PART");
        h[12..16].copy_from_slice(&sector_size.to_le_bytes());
        h[20..24].copy_from_slice(&2u32.to_le_bytes());
        h[40..48].copy_from_slice(&34u64.to_le_bytes());
        h[48..56].copy_from_slice(&(1000u64).to_le_bytes());
        h[72..80].copy_from_slice(&2u64.to_le_bytes());
        h[80..84].copy_from_slice(&128u32.to_le_bytes());
        h[84..88].copy_from_slice(&128u32.to_le_bytes());
        h
    }

    #[test]
    fn parses_valid_gpt_header() {
        let h = make_header(4096);
        let g = parse_gpt_header(&h).expect("应能解析");
        assert_eq!(g.sector_size, 4096);
        assert_eq!(g.num_partition_entries, 128);
        assert_eq!(g.partition_entry_size, 128);
        assert_eq!(g.first_usable_lba, 34);
    }

    /// 🔴 扇区大小是**乘数**，坏值能直接放大成天文数字。
    /// 必须挡住 0 和 absurd 值。
    #[test]
    fn rejects_absurd_sector_size() {
        let mut h = make_header(0);
        assert!(parse_gpt_header(&h).is_err(), "扇区大小为 0 必须拒绝");

        let mut h2 = make_header(u32::MAX);
        assert!(parse_gpt_header(&h2).is_err(), " absurd 扇区大小必须拒绝");
    }

    #[test]
    fn rejects_absurd_entry_counts() {
        let mut h = make_header(512);
        h[80..84].copy_from_slice(&100_000u32.to_le_bytes());
        assert!(parse_gpt_header(&h).is_err(), "分区项过多必须拒绝");
    }

    #[test]
    fn rejects_non_gpt_data() {
        assert!(parse_gpt_header(b"not a gpt at all").is_err());
        assert!(parse_gpt_header(&[0u8; 10]).is_err());
    }

    /// 造一个分区项。
    fn make_entry(name: &str, first: u64, last: u64, type_guid: [u8; 16]) -> Vec<u8> {
        let mut e = vec![0u8; 128];
        e[0..16].copy_from_slice(&type_guid);
        e[32..40].copy_from_slice(&first.to_le_bytes());
        e[40..48].copy_from_slice(&last.to_le_bytes());
        let units: Vec<u16> = name.encode_utf16().collect();
        for (i, u) in units.iter().enumerate() {
            e[56 + i * 2..58 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
        e
    }

    #[test]
    fn parses_partition_entries() {
        let header = GptHeader {
            sector_size: 4096,
            num_partition_entries: 4,
            partition_entry_size: 128,
            ..Default::default()
        };
        let mut raw = Vec::new();
        raw.extend_from_slice(&make_entry("system", 40, 2047, [1u8; 16]));
        raw.extend_from_slice(&make_entry("userdata", 2048, 4095, [2u8; 16]));
        // 剩下两个是空的（全零）

        let entries = parse_gpt_entries(&raw, &header);
        assert_eq!(entries.len(), 2, "空项应被跳过");
        assert_eq!(entries[0].name, "system");
        assert_eq!(entries[0].first_lba, 40);
        assert_eq!(entries[0].last_lba, 2047);
        assert_eq!(entries[1].name, "userdata");

        // 容量 = (2047-40+1) * 4096
        assert_eq!(entries[0].size_bytes(4096), (2047 - 40 + 1) * 4096);
        assert_eq!(entries[0].offset_bytes(4096), 40 * 4096);
    }

    #[test]
    fn identifies_metadata_and_userdata() {
        const LINUX_METADATA: [u8; 16] = [
            0xe8, 0x6c, 0x0d, 0x46, 0x59, 0x84, 0x64, 0x49, 0x7d, 0x1d, 0x43, 0x4d, 0x65, 0x5d,
            0xc0, 0xb5,
        ];
        const ANDROID_USERDATA: [u8; 16] = [
            0x28, 0x7d, 0x22, 0x8c, 0x9a, 0x76, 0x4d, 0x41, 0xa1, 0x41, 0x11, 0x35, 0x56, 0x29, 0x6d,
            0x54,
        ];
        let md = GptEntry {
            name: "metadata".into(),
            first_lba: 0,
            last_lba: 0,
            type_guid: LINUX_METADATA,
        };
        let ud = GptEntry {
            name: "userdata".into(),
            first_lba: 0,
            last_lba: 0,
            type_guid: ANDROID_USERDATA,
        };
        assert!(md.is_linux_metadata());
        assert!(!md.is_userdata());
        assert!(ud.is_userdata());
        assert!(!ud.is_linux_metadata());
    }

    /// 🔴 eMMC 的 boot 区与 user 区是**两个地址空间**，
    /// 同一个偏移在两边指的不是同一个位置。
    #[test]
    fn emmc_boot_and_user_are_separate_address_spaces() {
        let s = EmmcStorage::new(EmmcInfo {
            boot_size: 4 * 1024 * 1024,
            user_size: 64 * 1024 * 1024,
        });
        let boot0 = s.boot_partition("boot", EmmcBoot::Boot0, 0x1000, 0x2000);
        let boot1 = s.boot_partition("boot", EmmcBoot::Boot1, 0x1000, 0x2000);
        let user = s.user_partition("system", 0x3000, 0x4000);

        assert_eq!(boot0.address, 0x1000);
        // boot1 的基址是 boot_size
        assert_eq!(boot1.address, 4 * 1024 * 1024 + 0x1000);
        assert_ne!(boot0.address, boot1.address, "boot0 与 boot1 不是同一位置");
        assert_eq!(user.address, 0x3000);
    }

    /// UFS 各 LU 地址空间独立。
    #[test]
    fn ufs_lu_address_spaces_are_independent() {
        let s = UfsStorage::new(vec![
            UfsLuInfo { size: 128 * 1024 * 1024 },
            UfsLuInfo { size: 256 * 1024 * 1024 },
        ]);
        let lu0 = s.lu_partition("system", UfsLu::LU0, 0x1000, 0x2000);
        let lu1 = s.lu_partition("system", UfsLu(1), 0x1000, 0x2000);
        assert_eq!(lu0.address, lu1.address, "各 LU 内偏移相同");
        assert_ne!(lu0.kind, lu1.kind, "但归属的 LU 不同");
        assert_eq!(s.lu_size(UfsLu::LU0), 128 * 1024 * 1024);
        assert_eq!(s.lu_size(UfsLu(1)), 256 * 1024 * 1024);
        assert_eq!(s.lu_size(UfsLu(7)), 0, "不存在的 LU 容量为 0");
    }

    #[test]
    fn finds_partition_with_name_variants() {
        let parts = vec![
            Partition {
                name: "system".into(),
                size: 100,
                address: 0,
                kind: PartitionKind::Unknown,
            },
            Partition {
                name: "user_data".into(),
                size: 100,
                address: 0,
                kind: PartitionKind::Unknown,
            },
        ];
        assert!(find_partition(&parts, "system").is_some());
        // 下划线/连字符差异要能匹配
        assert!(find_partition(&parts, "user-data").is_some());
        assert!(find_partition(&parts, "SYSTEM").is_some());
        assert!(find_partition(&parts, "nope").is_none());
    }

    /// 容量计算不能溢出。
    #[test]
    fn gpt_entry_size_does_not_underflow() {
        let bad = GptEntry {
            name: "bad".into(),
            first_lba: 100,
            last_lba: 10, // 倒置
            type_guid: [0; 16],
        };
        assert_eq!(bad.size_bytes(512), 0, "倒置的 LBA 范围应返回 0 而不是下溢");
    }
}
