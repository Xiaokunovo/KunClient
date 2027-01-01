//! 从 scatter 重建 GPT —— GPT 被清空/损坏时的救援路径。
//!
//! 移植自 `MTK9400-Pro/app/v2/gpt.py` 的 `build_from_scatter` 思路。原版是
//! Python + `uuid.uuid4()`；这里改成**确定性** GUID（由分区名哈希派生），
//! 同一个 scatter 重复生成的结果逐字节相同 —— 救砖场景下可复现比"随机"更有价值，
//! 而且能对拍。
//!
//! # 输出布局（512 字节扇区为例）
//!
//! ```text
//! LBA 0                     保护性 MBR（0xEE 类型，覆盖整盘）
//! LBA 1                     主 GPT 头
//! LBA 2 .. 2+E              主分区项表（E = 表占用的扇区数）
//! ...                       可用区
//! LBA N-1-E .. N-1          备份分区项表
//! LBA N-1                   备份 GPT 头
//! ```
//!
//! # 铁则
//!
//! · 分区必须落在可用区内，越界直接拒绝（不生成一张写着非法范围的表）；
//! · 名字截断到 36 个 UTF-16 码元（GPT 规范上限）；
//! · 分区项按 `first_lba` 升序，重叠直接报错 —— 重叠的 GPT 表比没有更危险。

use std::collections::HashSet;

use kun_core::{Error, Result};

/// GPT 头签名。
const GPT_SIGNATURE: &[u8; 8] = b"EFI PART";
/// 默认分区项数量。
pub const DEFAULT_ENTRY_COUNT: u32 = 128;
/// 默认单条分区项大小。
pub const DEFAULT_ENTRY_SIZE: u32 = 128;
/// GPT 修订版 1.0。
const GPT_REVISION: u32 = 0x0001_0000;
/// EFI System Partition 之外的通用数据分区类型 GUID（EFI Basic Data）。
const EFI_BASIC_DATA_GUID: [u8; 16] = [
    0xA2, 0xA0, 0xD0, 0xEB, 0xE5, 0xB9, 0x33, 0x44, 0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7,
];

/// 待写入 GPT 的一个分区。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GptPartitionSpec {
    pub name: String,
    pub first_lba: u64,
    pub last_lba: u64,
    pub attributes: u64,
}

impl GptPartitionSpec {
    pub fn sector_count(&self) -> u64 {
        self.last_lba.saturating_sub(self.first_lba) + 1
    }
}

/// 构建参数。
#[derive(Debug, Clone)]
pub struct GptBuildOptions {
    pub sector_size: u32,
    /// 整盘扇区数（GPT 头要写 backup_lba，必须知道）。
    pub total_sectors: u64,
    pub entry_count: u32,
    pub entry_size: u32,
}

impl Default for GptBuildOptions {
    fn default() -> Self {
        Self {
            sector_size: 512,
            total_sectors: 0,
            entry_count: DEFAULT_ENTRY_COUNT,
            entry_size: DEFAULT_ENTRY_SIZE,
        }
    }
}

impl GptBuildOptions {
    /// 分区项表占用多少扇区。
    pub fn table_sectors(&self) -> u64 {
        let bytes = self.entry_count as u64 * self.entry_size as u64;
        bytes.div_ceil(self.sector_size as u64)
    }

    fn validate(&self) -> Result<()> {
        if self.sector_size != 512 && self.sector_size != 4096 {
            return Err(Error::invalid_input(format!(
                "扇区大小只支持 512 / 4096，收到 {}",
                self.sector_size
            )));
        }
        if self.total_sectors < 64 {
            return Err(Error::invalid_input(format!(
                "整盘扇区数 {} 太小，容不下 GPT",
                self.total_sectors
            )));
        }
        if self.entry_count == 0 || self.entry_count > 4096 {
            return Err(Error::invalid_input("分区项数量必须在 1..=4096"));
        }
        if self.entry_size < 128 || self.entry_size > 4096 || self.entry_size % 8 != 0 {
            return Err(Error::invalid_input("分区项大小必须是 128..=4096 的 8 的倍数"));
        }
        // 主表 + 备份表 + 两个头 + MBR 必须放得下。
        let need = 2 + self.table_sectors() * 2 + 2;
        if self.total_sectors < need {
            return Err(Error::invalid_input(format!(
                "整盘扇区数 {} 不足以容纳 GPT（至少需要 {need}）",
                self.total_sectors
            )));
        }
        Ok(())
    }

    /// 首个可用 LBA。
    pub fn first_usable_lba(&self) -> u64 {
        2 + self.table_sectors()
    }

    /// 最后一个可用 LBA。
    pub fn last_usable_lba(&self) -> u64 {
        self.total_sectors - 2 - self.table_sectors()
    }
}

/// 一个完整构建结果：主/备两份镜像。
#[derive(Debug, Clone)]
pub struct GptImage {
    /// LBA0..（保护 MBR + 主头 + 主表）。
    pub primary: Vec<u8>,
    /// 备份表 + 备份头（要写到盘尾）。
    pub backup: Vec<u8>,
    /// 备份区起始 LBA（写盘时用）。
    pub backup_start_lba: u64,
    pub partitions: Vec<GptPartitionSpec>,
    pub disk_guid: [u8; 16],
    pub sector_size: u32,
}

impl GptImage {
    /// 主镜像覆盖的扇区数（MBR + 头 + 分区项表，按实际扇区大小换算）。
    pub fn primary_sectors(&self) -> u64 {
        (self.primary.len() as u64 / self.sector_size as u64).min(self.backup_start_lba)
    }
}

// ── GUID ──────────────────────────────────────────────────────────────────

/// 由名字派生的确定性 GUID（混合端序，可直接写进 GPT 表）。
///
/// 用 FNV-1a 128 位变体：同名字永远得到同一个 GUID，不同名字几乎不可能碰撞。
/// 设置版本位（v4）与变体位（RFC 4122），让它看起来像正常的随机 GUID。
fn deterministic_guid(seed: &str, salt: u8) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    // 四路 FNV-1a，每路不同偏移基数，凑够 128 位。
    for (lane, slot) in bytes.iter_mut().enumerate() {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325 ^ (lane as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        hash ^= salt as u64;
        for byte in seed.as_bytes() {
            hash ^= *byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
        }
        *slot = (hash >> 24) as u8;
    }
    // 版本 4、变体 RFC 4122
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    bytes
}

/// GUID 的「混合端序」：前三个字段小端，后两个字段原样。
fn guid_to_disk(guid: &[u8; 16]) -> [u8; 16] {
    let mut out = *guid;
    out[0..4].reverse();
    out[4..6].reverse();
    out[6..8].reverse();
    out
}

/// 把 GUID 格式化成人读串（RFC 4122 大写）。
pub fn format_guid(guid: &[u8; 16]) -> String {
    format!(
        "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        guid[0], guid[1], guid[2], guid[3], guid[4], guid[5], guid[6], guid[7],
        guid[8], guid[9], guid[10], guid[11], guid[12], guid[13], guid[14], guid[15]
    )
}

// ── 构建 ──────────────────────────────────────────────────────────────────

fn crc32(data: &[u8]) -> u32 {
    kun_core::crc32::crc32(data)
}

fn put_u32(buffer: &mut [u8], offset: usize, value: u32) {
    buffer[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(buffer: &mut [u8], offset: usize, value: u64) {
    buffer[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// 分区名按 GPT 上限截断到 36 个 UTF-16 码元（不拆代理对）。
fn truncate_gpt_name(name: &str) -> String {
    let mut units: Vec<u16> = name.encode_utf16().take(36).collect();
    if units.last().is_some_and(|u| (0xD800..=0xDBFF).contains(u)) {
        units.pop();
    }
    String::from_utf16_lossy(&units)
}

/// 分区名 → 72 字节 UTF-16LE（截断到 36 码元，NUL 填充）。
fn name_to_utf16(name: &str) -> [u8; 72] {
    let mut out = [0u8; 72];
    let mut written = 0usize;
    for unit in truncate_gpt_name(name).encode_utf16() {
        if written + 2 > 72 {
            break;
        }
        out[written..written + 2].copy_from_slice(&unit.to_le_bytes());
        written += 2;
    }
    out
}

/// 保护性 MBR：一个 0xEE 分区覆盖整盘。
fn build_protective_mbr(total_sectors: u64, sector_size: u32) -> Vec<u8> {
    let mut mbr = vec![0u8; sector_size as usize];
    // 0xEE 分区项在偏移 446。
    mbr[446] = 0x00; // 非启动
    mbr[447..450].copy_from_slice(&[0x00, 0x02, 0x00]); // CHS 起始（占位）
    mbr[450] = 0xEE; // 类型：GPT 保护
    mbr[451..454].copy_from_slice(&[0xFF, 0xFF, 0xFF]); // CHS 结束（占位）
    put_u32(&mut mbr, 454, 1); // 起始 LBA
    // 大小：整盘 - 1，封顶 u32::MAX（MBR 字段只有 32 位）。
    let sectors = total_sectors.saturating_sub(1).min(u32::MAX as u64) as u32;
    put_u32(&mut mbr, 458, sectors);
    mbr[510] = 0x55;
    mbr[511] = 0xAA;
    mbr
}

/// 生成一个 GPT 头（含 CRC32 自校验）。
#[allow(clippy::too_many_arguments)]
fn build_header(
    options: &GptBuildOptions,
    current_lba: u64,
    backup_lba: u64,
    entries_lba: u64,
    entries_crc: u32,
    disk_guid: &[u8; 16],
) -> Vec<u8> {
    let mut header = vec![0u8; options.sector_size as usize];
    header[0..8].copy_from_slice(GPT_SIGNATURE);
    put_u32(&mut header, 8, GPT_REVISION);
    put_u32(&mut header, 12, 92); // header size
    // 16..20 是 CRC32，最后算
    put_u32(&mut header, 20, 0); // reserved
    put_u64(&mut header, 24, current_lba);
    put_u64(&mut header, 32, backup_lba);
    put_u64(&mut header, 40, options.first_usable_lba());
    put_u64(&mut header, 48, options.last_usable_lba());
    let disk = guid_to_disk(disk_guid);
    header[56..72].copy_from_slice(&disk);
    put_u64(&mut header, 72, entries_lba);
    put_u32(&mut header, 80, options.entry_count);
    put_u32(&mut header, 84, options.entry_size);
    put_u32(&mut header, 88, entries_crc);
    let crc = crc32(&header[..92]);
    put_u32(&mut header, 16, crc);
    header
}

/// 生成分区项表（`entry_count × entry_size` 字节，按 first_lba 排好）。
fn build_entries(
    options: &GptBuildOptions,
    partitions: &[GptPartitionSpec],
) -> Vec<u8> {
    let mut table = vec![0u8; (options.entry_count * options.entry_size) as usize];
    let step = options.entry_size as usize;
    for (index, partition) in partitions.iter().enumerate() {
        let at = index * step;
        // EFI_BASIC_DATA_GUID 已经是 GPT 磁盘上的混合端序字节（与 gpt.rs 解析结果一致），
        // 不能再过一次 guid_to_disk（会把前三个字段反转成错误 GUID）。
        table[at..at + 16].copy_from_slice(&EFI_BASIC_DATA_GUID);
        let unique = guid_to_disk(&deterministic_guid(&partition.name, 1));
        table[at + 16..at + 32].copy_from_slice(&unique);
        put_u64(&mut table, at + 32, partition.first_lba);
        put_u64(&mut table, at + 40, partition.last_lba);
        put_u64(&mut table, at + 48, partition.attributes);
        let name = name_to_utf16(&partition.name);
        table[at + 56..at + 128].copy_from_slice(&name);
    }
    table
}

/// 规范化并校验分区列表：排序、查重名、查重叠、查边界。
fn normalize(
    options: &GptBuildOptions,
    partitions: Vec<GptPartitionSpec>,
) -> Result<Vec<GptPartitionSpec>> {
    if partitions.is_empty() {
        return Err(Error::invalid_input("没有可写入 GPT 的分区"));
    }
    if partitions.len() as u32 > options.entry_count {
        return Err(Error::invalid_input(format!(
            "分区数 {} 超过分区项上限 {}",
            partitions.len(),
            options.entry_count
        )));
    }

    let first_usable = options.first_usable_lba();
    let last_usable = options.last_usable_lba();
    let mut sorted = partitions;
    sorted.sort_by_key(|p| (p.first_lba, p.last_lba));

    let mut names: HashSet<String> = HashSet::new();
    let mut previous_end: Option<u64> = None;
    for partition in &sorted {
        if partition.name.trim().is_empty() {
            return Err(Error::invalid_input("存在无名分区"));
        }
        // 按写入 GPT 后的截断名查重：两个长名字截断后相同也会写出重名分区项。
        if !names.insert(truncate_gpt_name(&partition.name).to_lowercase()) {
            return Err(Error::invalid_input(format!(
                "分区名重复：{}",
                partition.name
            )));
        }
        if partition.last_lba < partition.first_lba {
            return Err(Error::invalid_input(format!(
                "分区 {} 的结束 LBA 小于起始 LBA",
                partition.name
            )));
        }
        if partition.first_lba < first_usable || partition.last_lba > last_usable {
            return Err(Error::invalid_input(format!(
                "分区 {} 的 [{}, {}] 超出可用区 [{first_usable}, {last_usable}]",
                partition.name, partition.first_lba, partition.last_lba
            )));
        }
        if let Some(end) = previous_end {
            if partition.first_lba <= end {
                return Err(Error::invalid_input(format!(
                    "分区 {} 与上一个分区重叠（上一个结束于 {end}）",
                    partition.name
                )));
            }
        }
        previous_end = Some(partition.last_lba);
    }
    Ok(sorted)
}

/// 按分区列表构建完整的 GPT（主 + 备）。
pub fn build(options: &GptBuildOptions, partitions: Vec<GptPartitionSpec>) -> Result<GptImage> {
    options.validate()?;
    let partitions = normalize(options, partitions)?;
    let disk_guid = deterministic_guid("kunclient-disk", 7);

    let table_sectors = options.table_sectors();
    let entries = build_entries(options, &partitions);
    let entries_crc = crc32(&entries);

    let primary_entries_lba = 2u64;
    let backup_entries_lba = options.total_sectors - 1 - table_sectors;
    let backup_header_lba = options.total_sectors - 1;

    // 主镜像：MBR + 头 + 表
    let mut primary = build_protective_mbr(options.total_sectors, options.sector_size);
    primary.extend_from_slice(&build_header(
        options,
        1,
        backup_header_lba,
        primary_entries_lba,
        entries_crc,
        &disk_guid,
    ));
    primary.extend_from_slice(&entries);
    primary.resize(
        (2 + table_sectors) as usize * options.sector_size as usize,
        0,
    );

    // 备份镜像：表 + 头（写到 backup_entries_lba）
    let mut backup = Vec::with_capacity((table_sectors + 1) as usize * options.sector_size as usize);
    backup.extend_from_slice(&entries);
    backup.extend_from_slice(&build_header(
        options,
        backup_header_lba,
        1,
        backup_entries_lba,
        entries_crc,
        &disk_guid,
    ));
    let expected = (table_sectors + 1) as usize * options.sector_size as usize;
    debug_assert_eq!(backup.len(), expected);

    Ok(GptImage {
        primary,
        backup,
        backup_start_lba: backup_entries_lba,
        partitions,
        disk_guid,
        sector_size: options.sector_size,
    })
}

/// 从 MTK scatter 的分区列表构建 GPT。
///
/// `entries` 是 `(名字, 起始字节偏移, 字节长度)`；按 `sector_size` 换算成 LBA。
/// 长度不足一个扇区的分区会被跳过（scatter 里偶有 0 长度占位项）。
pub fn build_from_layout(
    entries: &[(String, u64, u64)],
    options: &GptBuildOptions,
) -> Result<GptImage> {
    let sector = options.sector_size as u64;
    let mut specs = Vec::with_capacity(entries.len());
    let mut skipped = Vec::new();
    for (name, offset, length) in entries {
        if *length == 0 {
            skipped.push(name.clone());
            continue;
        }
        if offset % sector != 0 || length % sector != 0 {
            return Err(Error::invalid_input(format!(
                "分区 {name} 的偏移/长度不是扇区（{sector} 字节）的整数倍：offset={offset}, length={length}"
            )));
        }
        let first_lba = offset / sector;
        let last_lba = first_lba + length / sector - 1;
        specs.push(GptPartitionSpec {
            name: name.clone(),
            first_lba,
            last_lba,
            attributes: 0,
        });
    }
    if specs.is_empty() {
        return Err(Error::invalid_input("scatter 里没有长度非零的分区"));
    }
    build(options, specs)
}

/// 校验一份已存在的 GPT 镜像自洽性，供"写完回读"用。
///
/// · `image` 从 `base_lba` 这个绝对 LBA 开始；
/// · `header_offset` 是 GPT 头在 `image` 内的字节偏移。
///
/// 主镜像传 `(image, 512, 0, 0)`（MBR 起、头在 LBA1）；
/// 备份镜像传 `(backup, 512, 32*512, backup_start_lba)`（表在前、头在后）。
/// 返回分区项数量。头 CRC 或表 CRC 对不上就报错。
pub fn verify_image(
    image: &[u8],
    sector_size: u32,
    header_offset: usize,
    base_lba: u64,
) -> Result<usize> {
    let sector = sector_size as usize;
    let header = image
        .get(header_offset..)
        .ok_or_else(|| Error::invalid_input("GPT 头偏移超出镜像范围"))?;
    if header.len() < 92 {
        return Err(Error::invalid_input("GPT 头不足 92 字节"));
    }
    if header.get(..8) != Some(GPT_SIGNATURE) {
        return Err(Error::protocol("GPT 头签名不是 EFI PART"));
    }
    let header_size = kun_core::bytes::read_le_u32(header, 12)
        .ok_or_else(|| Error::protocol("GPT 头字段缺失"))?;
    if header_size < 92 || header_size as usize > sector {
        return Err(Error::protocol("GPT 头大小异常"));
    }
    let stored_crc = kun_core::bytes::read_le_u32(header, 16)
        .ok_or_else(|| Error::protocol("GPT 头 CRC 缺失"))?;
    let mut head = header[..header_size as usize].to_vec();
    head[16..20].copy_from_slice(&0u32.to_le_bytes());
    if crc32(&head) != stored_crc {
        return Err(Error::protocol("GPT 头 CRC32 不匹配"));
    }

    let entry_count = kun_core::bytes::read_le_u32(header, 80)
        .ok_or_else(|| Error::protocol("GPT 分区项数量缺失"))?;
    let entry_size = kun_core::bytes::read_le_u32(header, 84)
        .ok_or_else(|| Error::protocol("GPT 分区项大小缺失"))?;
    let entries_lba = kun_core::bytes::read_le_u64(header, 72)
        .ok_or_else(|| Error::protocol("GPT 分区项 LBA 缺失"))?;
    let stored_entries_crc = kun_core::bytes::read_le_u32(header, 88)
        .ok_or_else(|| Error::protocol("GPT 分区项 CRC 缺失"))?;

    if entries_lba < base_lba {
        return Err(Error::protocol(format!(
            "分区项表 LBA {entries_lba} 在镜像起点 {base_lba} 之前"
        )));
    }
    if sector == 0 || entry_count == 0 || entry_count > 4096 || entry_size < 128 || entry_size > 4096 {
        return Err(Error::protocol("GPT 分区项数量/大小异常"));
    }
    let table_bytes = (entry_count as u64)
        .checked_mul(entry_size as u64)
        .ok_or_else(|| Error::protocol("GPT 分区项表大小溢出"))?;
    let table_start = (entries_lba - base_lba)
        .checked_mul(sector as u64)
        .ok_or_else(|| Error::protocol("GPT 分区项偏移溢出"))?;
    let table_end = table_start
        .checked_add(table_bytes)
        .ok_or_else(|| Error::protocol("GPT 分区项偏移溢出"))?;
    if table_end > image.len() as u64 {
        return Err(Error::protocol("GPT 分区项表超出镜像范围"));
    }
    let table = &image[table_start as usize..table_end as usize];
    if crc32(table) != stored_entries_crc {
        return Err(Error::protocol("GPT 分区项表 CRC32 不匹配"));
    }
    Ok(entry_count as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> GptBuildOptions {
        GptBuildOptions {
            sector_size: 512,
            total_sectors: 20480,
            ..Default::default()
        }
    }

    fn spec(name: &str, first: u64, last: u64) -> GptPartitionSpec {
        GptPartitionSpec {
            name: name.to_string(),
            first_lba: first,
            last_lba: last,
            attributes: 0,
        }
    }

    #[test]
    fn builds_valid_primary_and_backup() {
        let image = build(&opts(), vec![spec("boot", 40, 1039), spec("system", 1040, 1400)])
            .expect("构建应成功");

        assert_eq!(image.partitions.len(), 2);
        // 主镜像 = MBR(1) + 头(1) + 表(32) = 34 扇区
        assert_eq!(image.primary.len(), 34 * 512);
        // 备份 = 表(32) + 头(1) = 33 扇区
        assert_eq!(image.backup.len(), 33 * 512);
        assert_eq!(image.backup_start_lba, 20480 - 1 - 32);

        // 主镜像：MBR(0) / 头(512) / 表(1024..)
        assert_eq!(verify_image(&image.primary, 512, 512, 0).unwrap(), 128);
        // 备份镜像：表在 0，头在 32*512
        assert_eq!(
            verify_image(&image.backup, 512, 32 * 512, image.backup_start_lba).unwrap(),
            128
        );
    }

    #[test]
    fn partition_type_guid_is_standard_efi_basic_data() {
        let image = build(&opts(), vec![spec("userdata", 40, 1039)]).unwrap();
        let entry = &image.primary[1024..1024 + 128];
        assert_eq!(
            &entry[..16],
            &EFI_BASIC_DATA_GUID,
            "分区类型 GUID 必须是混合端序的 EFI Basic Data（不能二次反转）"
        );
        // 按磁盘混合端序反解应得到标准 RFC 串
        let rfc = format_guid(&guid_to_disk(&entry[..16].try_into().unwrap()));
        assert_eq!(rfc, "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7");
    }

    #[test]
    fn rejects_names_colliding_after_truncation() {
        let a = format!("{}x", "a".repeat(36));
        let b = format!("{}y", "a".repeat(36));
        let err = build(&opts(), vec![spec(&a, 40, 100), spec(&b, 101, 200)]).unwrap_err();
        assert!(err.message.contains("重复"), "实际：{}", err.message);
    }

    #[test]
    fn primary_sectors_respects_sector_size() {
        let options = GptBuildOptions {
            sector_size: 4096,
            total_sectors: 4096,
            entry_count: 128,
            entry_size: 128,
        };
        let image = build(&options, vec![spec("boot", 40, 100)]).unwrap();
        // 4096 扇区：表 = ceil(128×128 / 4096) = 4 扇区，主镜像 = MBR(1)+头(1)+表(4) = 6 扇区
        assert_eq!(image.primary_sectors(), 6);
        assert_eq!(image.primary.len(), 6 * 4096);
    }

    #[test]
    fn entry_names_are_utf16_and_parse_back() {
        let image = build(&opts(), vec![spec("userdata", 40, 1039)]).unwrap();
        // 表在 LBA2 → 绝对偏移 1024
        let table = &image.primary[1024..];
        let entry = &table[..128];
        // 类型 GUID 非零
        assert_ne!(&entry[..16], &[0u8; 16]);
        // 名字 "userdata"
        let units: Vec<u16> = entry[56..128]
            .chunks(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(units.len(), 36);
        assert_eq!(units[0], b'u' as u16);
        assert_eq!(units[7], b'a' as u16);
        assert_eq!(units[8], 0, "名字之后应是 NUL 填充");
    }

    #[test]
    fn long_name_is_truncated_not_rejected() {
        let long = "a".repeat(80);
        let image = build(&opts(), vec![spec(&long, 40, 1039)]).unwrap();
        let table = &image.primary[1024..];
        let units: Vec<u16> = table[56..128]
            .chunks(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        // 36 码元上限
        assert_eq!(units[35], b'a' as u16);
        assert_eq!(units.len(), 36);
    }

    #[test]
    fn rejects_overlapping_partitions() {
        let err = build(&opts(), vec![spec("a", 40, 100), spec("b", 90, 200)]).unwrap_err();
        assert!(err.message.contains("重叠"), "实际：{}", err.message);
    }

    #[test]
    fn rejects_duplicate_names() {
        let err = build(&opts(), vec![spec("boot", 40, 100), spec("BOOT", 101, 200)]).unwrap_err();
        assert!(err.message.contains("重复"), "实际：{}", err.message);
    }

    #[test]
    fn rejects_out_of_range_partition() {
        let err = build(&opts(), vec![spec("huge", 40, 999_999)]).unwrap_err();
        assert!(err.message.contains("超出可用区"), "实际：{}", err.message);
    }

    #[test]
    fn rejects_partition_below_first_usable() {
        let err = build(&opts(), vec![spec("low", 1, 100)]).unwrap_err();
        assert!(err.message.contains("超出可用区"), "实际：{}", err.message);
    }

    #[test]
    fn rejects_too_many_partitions() {
        let mut list = Vec::new();
        for index in 0..200u64 {
            list.push(spec(&format!("p{index}"), 40 + index * 10, 45 + index * 10));
        }
        let err = build(&opts(), list).unwrap_err();
        assert!(err.message.contains("超过分区项上限"), "实际：{}", err.message);
    }

    #[test]
    fn rejects_bad_sector_size() {
        let mut bad = opts();
        bad.sector_size = 1024;
        assert!(build(&bad, vec![spec("a", 40, 100)]).is_err());
    }

    #[test]
    fn rejects_disk_too_small() {
        let mut bad = opts();
        bad.total_sectors = 30;
        assert!(build(&bad, vec![spec("a", 40, 100)]).is_err());
    }

    #[test]
    fn deterministic_guids_are_stable_and_unique() {
        let a = deterministic_guid("boot", 1);
        let b = deterministic_guid("boot", 1);
        let c = deterministic_guid("system", 1);
        assert_eq!(a, b, "同名应得到同一 GUID");
        assert_ne!(a, c, "不同名应不同");
        // 版本 4 + 变体 RFC 4122
        assert_eq!(a[6] & 0xF0, 0x40);
        assert_eq!(a[8] & 0xC0, 0x80);
    }

    #[test]
    fn format_guid_is_rfc4122_upper() {
        let guid = deterministic_guid("x", 0);
        let text = format_guid(&guid);
        assert_eq!(text.len(), 36);
        assert_eq!(text.as_bytes()[8], b'-');
        assert_eq!(text.as_bytes()[13], b'-');
        assert_eq!(text.as_bytes()[18], b'-');
        assert_eq!(text.as_bytes()[23], b'-');
        assert!(text.chars().all(|c| c == '-' || c.is_ascii_hexdigit()));
    }

    #[test]
    fn builds_from_byte_layout() {
        let entries = vec![
            ("boot".to_string(), 4096u64 * 8, 4096u64 * 100),
            ("system".to_string(), 4096u64 * 108, 4096u64 * 500),
        ];
        let options = GptBuildOptions {
            sector_size: 4096,
            total_sectors: 4096,
            ..Default::default()
        };
        let image = build_from_layout(&entries, &options).unwrap();
        assert_eq!(image.partitions.len(), 2);
        assert_eq!(image.partitions[0].name, "boot");
        assert_eq!(image.partitions[0].first_lba, 8);
        assert_eq!(image.partitions[0].last_lba, 107);
    }

    #[test]
    fn skips_zero_length_and_rejects_unaligned() {
        let entries = vec![
            ("boot".to_string(), 4096u64 * 8, 4096u64 * 10),
            ("empty".to_string(), 0, 0),
        ];
        let options = GptBuildOptions {
            sector_size: 4096,
            total_sectors: 4096,
            ..Default::default()
        };
        let image = build_from_layout(&entries, &options).unwrap();
        assert_eq!(image.partitions.len(), 1, "0 长度分区应被跳过");

        let bad = vec![("misaligned".to_string(), 100u64, 4096u64 * 4)];
        assert!(build_from_layout(&bad, &options).is_err());
    }

    #[test]
    fn verify_rejects_corrupted_crc() {
        let image = build(&opts(), vec![spec("boot", 40, 1039)]).unwrap();
        let mut gpt = image.primary.clone();
        // 破坏头里的 CRC（头在偏移 512）
        gpt[512 + 16] ^= 0xFF;
        assert!(verify_image(&gpt, 512, 512, 0).is_err());
    }

    #[test]
    fn verify_rejects_bad_signature() {
        let image = build(&opts(), vec![spec("boot", 40, 1039)]).unwrap();
        let mut gpt = image.primary.clone();
        gpt[512] = b'X';
        assert!(verify_image(&gpt, 512, 512, 0).is_err());
    }

    #[test]
    fn backup_header_points_back_to_primary() {
        let image = build(&opts(), vec![spec("boot", 40, 1039)]).unwrap();
        let backup_header = &image.backup[32 * 512..];
        let backup_lba = kun_core::bytes::read_le_u64(backup_header, 24).unwrap();
        let primary_lba = kun_core::bytes::read_le_u64(backup_header, 32).unwrap();
        assert_eq!(backup_lba, 20480 - 1, "备份头的 current_lba 应是盘尾");
        assert_eq!(primary_lba, 1, "备份头的 backup_lba 应指回主头");
    }
}
