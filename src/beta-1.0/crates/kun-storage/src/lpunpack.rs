//! LpUnpack —— 从 `super.img` 里按名字提取动态分区（等价于 `lpunpack`）。
//!
//! 移植自 `MTK9400-Pro/app/v2/lptools.py` 的意图，但那个文件只是转调外部
//! `lpunpack.exe`；这里按 AOSP `liblp` 的磁盘格式自己实现，不依赖任何外部二进制。
//!
//! # super.img 磁盘布局
//!
//! ```text
//! [0, 4096)                  LP_PARTITION_RESERVED_BYTES（保留，全零）
//! [4096, 8192)               主 geometry（LpMetadataGeometry）
//! [8192, 12288)              备份 geometry
//! [12288, …)                 元数据 slot 区：主 slot×N，再备份 slot×N
//! ```
//!
//! 每个 metadata slot 以 `LpMetadataHeader` 开头，后接 tables（partitions / extents /
//! groups / block_devices 四张表，各自带 offset/count/entry_size 描述符）。
//!
//! extent 的 `target_data` 是**物理扇区号**（512 字节），相对 super 分区起始，
//! 所以物理字节偏移 = `target_data * 512`。
//!
//! # 与 Python 版的差异
//!
//! · Python 版调 `lpunpack.exe`，本实现纯 Rust；
//! · 支持 super.img 本身是 Android sparse 的情况 —— 通过 extent 映射按需读取，
//!   不把整个 8 GiB super 展开到临时文件；
//! · geometry / header / tables 三层校验全部保留（SHA-256，兼容老版本的 CRC32）。

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use kun_core::bytes::{read_le_u16, read_le_u32, read_le_u64};
use kun_core::{Error, Result};

use crate::sparse;

const GEOMETRY_MAGIC: u32 = 0x616c4467;
const METADATA_MAGIC: u32 = 0x414c5030;
/// LP 扇区大小（extent 的 `num_sectors` / `target_data` 都按这个单位）。
pub const LP_SECTOR_SIZE: u64 = 512;
/// super 起始保留区。
pub const LP_RESERVED_BYTES: u64 = 4096;
/// 单个 geometry 结构占用的字节数（主/备各一份）。
pub const LP_GEOMETRY_SIZE: u64 = 4096;
/// 第一个 metadata slot 的起始偏移。
pub const LP_METADATA_START: u64 = LP_RESERVED_BYTES + LP_GEOMETRY_SIZE * 2;

/// extent 的 target 类型。
pub const LP_TARGET_LINEAR: u32 = 0;
pub const LP_TARGET_ZERO: u32 = 1;

/// 单个分区最多允许的字节数（防止畸形表项把磁盘写满）。
pub const MAX_PARTITION_BYTES: u64 = 64 * 1024 * 1024 * 1024;
/// metadata_max_size 上限（正常值 64 KiB 级；防止畸形 geometry 诱导巨量分配）。
const MAX_METADATA_SIZE: u32 = 4 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct SuperGeometry {
    pub metadata_max_size: u32,
    pub metadata_slot_count: u32,
    pub logical_block_size: u32,
    /// 本次解析用的是主 geometry 还是备份（主损坏时回退）。
    pub used_backup: bool,
}

#[derive(Debug, Clone)]
pub struct SuperExtent {
    pub num_sectors: u64,
    pub target_type: u32,
    /// LINEAR：物理扇区号（相对 super 起始）；ZERO 无意义。
    pub target_data: u64,
    pub target_source: u32,
}

impl SuperExtent {
    pub fn byte_count(&self) -> u64 {
        self.num_sectors.saturating_mul(LP_SECTOR_SIZE)
    }

    /// 相对 super 起始的物理字节偏移（仅 LINEAR 有意义）。
    pub fn physical_offset(&self) -> u64 {
        self.target_data.saturating_mul(LP_SECTOR_SIZE)
    }
}

#[derive(Debug, Clone)]
pub struct LogicalPartition {
    pub name: String,
    pub attributes: u32,
    pub first_extent_index: u32,
    pub num_extents: u32,
    pub group_index: u32,
}

#[derive(Debug, Clone)]
pub struct SuperLayout {
    pub geometry: SuperGeometry,
    pub partitions: Vec<LogicalPartition>,
    pub extents: Vec<SuperExtent>,
    pub groups: Vec<String>,
    pub block_device_size: u64,
    /// super.img 本身是不是 sparse（影响读取路径）。
    pub source_sparse: bool,
}

impl SuperLayout {
    /// 按名字找分区（大小写不敏感，与 `lpunpack --partition` 习惯一致）。
    pub fn find(&self, name: &str) -> Option<&LogicalPartition> {
        let needle = name.to_lowercase();
        self.partitions
            .iter()
            .find(|p| p.name.to_lowercase() == needle)
    }

    /// 某分区占用的 extent 切片。
    pub fn extents_of(&self, partition: &LogicalPartition) -> Result<&[SuperExtent]> {
        let start = partition.first_extent_index as usize;
        let end = start
            .checked_add(partition.num_extents as usize)
            .ok_or_else(|| Error::protocol("extent 索引溢出"))?;
        self.extents
            .get(start..end)
            .ok_or_else(|| Error::protocol("分区 extent 索引越界"))
    }

    /// 分区的逻辑大小（各 extent 扇区数之和 × 512）。
    pub fn partition_size(&self, partition: &LogicalPartition) -> Result<u64> {
        let mut total = 0u64;
        for extent in self.extents_of(partition)? {
            total = total.saturating_add(extent.byte_count());
        }
        Ok(total)
    }

    /// 分区名 → 大小，按名字排序，供列表展示。
    pub fn summary(&self) -> Result<Vec<(String, u64)>> {
        let mut out = Vec::with_capacity(self.partitions.len());
        for partition in &self.partitions {
            out.push((partition.name.clone(), self.partition_size(partition)?));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }
}

// ── 物理读取层：raw 与 sparse 两种来源统一成 read_at ──────────────────────

/// sparse 映射项的数据来源。
#[derive(Debug, Clone, Copy)]
enum SparseBlockSource {
    /// RAW 块：直接从镜像文件对应偏移读取。
    Raw { file_offset: u64 },
    /// FILL 块：每 4 字节重复一个 32 位小端填充值。
    Fill { value: u32 },
}

/// 按物理偏移读 super 的设备抽象。raw 直接 seek；sparse 走 extent 映射。
enum PhysicalSource {
    Raw(File),
    /// 输出块号 → 数据来源，用于 sparse 镜像的随机读。
    Sparse {
        file: File,
        block_size: u64,
        /// 按 output_block 排序的 (起始块, 块数, 来源)；Skip 段不记录（读作全零）。
        map: Vec<(u64, u64, SparseBlockSource)>,
        total_bytes: u64,
    },
}

impl PhysicalSource {
    fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)
            .map_err(|e| Error::io(format!("打开 super 镜像失败：{e}")))?;
        if sparse::has_sparse_magic_reader(&mut file) {
            let info = sparse::inspect_reader(&mut file)?;
            let mut map = Vec::new();
            for extent in &info.extents {
                match extent.kind {
                    sparse::SparseExtentType::Raw => map.push((
                        extent.output_block,
                        extent.block_count,
                        SparseBlockSource::Raw {
                            file_offset: extent.file_offset,
                        },
                    )),
                    sparse::SparseExtentType::Fill => map.push((
                        extent.output_block,
                        extent.block_count,
                        SparseBlockSource::Fill {
                            value: extent.fill_value,
                        },
                    )),
                    sparse::SparseExtentType::Skip => {}
                }
            }
            map.sort_by_key(|entry| entry.0);
            let total_bytes = info.expanded_size();
            Ok(PhysicalSource::Sparse {
                file,
                block_size: info.block_size as u64,
                map,
                total_bytes,
            })
        } else {
            Ok(PhysicalSource::Raw(file))
        }
    }

    fn total_size(&self) -> Result<u64> {
        match self {
            PhysicalSource::Raw(file) => {
                let mut f = file;
                f.seek(SeekFrom::End(0))
                    .map_err(|e| Error::io(format!("读取 super 镜像长度失败：{e}")))
            }
            PhysicalSource::Sparse { total_bytes, .. } => Ok(*total_bytes),
        }
    }

    /// 从物理偏移读 `len` 字节。sparse 源超出映射的部分（Skip 段）补零。
    fn read_at(&mut self, offset: u64, len: usize) -> Result<Vec<u8>> {
        let mut out = vec![0u8; len];
        if len == 0 {
            return Ok(out);
        }
        let end = offset
            .checked_add(len as u64)
            .ok_or_else(|| Error::protocol("读取范围溢出"))?;

        match self {
            PhysicalSource::Raw(file) => {
                file.seek(SeekFrom::Start(offset))
                    .map_err(|e| Error::io(format!("super 镜像定位失败：{e}")))?;
                file.read_exact(&mut out)
                    .map_err(|e| Error::io(format!("super 镜像读取失败：{e}")))?;
            }
            PhysicalSource::Sparse {
                file,
                block_size,
                map,
                total_bytes,
            } => {
                if end > *total_bytes {
                    return Err(Error::invalid_input(format!(
                        "读取范围 {offset}..{end} 超出 sparse 展开长度 {total_bytes}"
                    )));
                }
                let block_size = *block_size;
                let mut cursor = offset;
                while cursor < end {
                    let block = cursor / block_size;
                    let in_block = cursor % block_size;
                    // 找覆盖这个块的映射项。
                    let hit = map
                        .binary_search_by(|entry| {
                            if entry.0 + entry.1 <= block {
                                std::cmp::Ordering::Less
                            } else if entry.0 > block {
                                std::cmp::Ordering::Greater
                            } else {
                                std::cmp::Ordering::Equal
                            }
                        })
                        .ok();
                    let chunk_end = ((block + 1) * block_size).min(end);
                    let want = (chunk_end - cursor) as usize;
                    if let Some(index) = hit {
                        let (start_block, _blocks, source) = map[index];
                        let at = (cursor - offset) as usize;
                        match source {
                            SparseBlockSource::Raw { file_offset } => {
                                let file_pos =
                                    file_offset + (block - start_block) * block_size + in_block;
                                file.seek(SeekFrom::Start(file_pos)).map_err(|e| {
                                    Error::io(format!("sparse super 定位失败：{e}"))
                                })?;
                                file.read_exact(&mut out[at..at + want]).map_err(|e| {
                                    Error::io(format!("sparse super 读取失败：{e}"))
                                })?;
                            }
                            SparseBlockSource::Fill { value } => {
                                // FILL 块：把 4 字节填充值按字节位置展开（不能当 Skip 留零）。
                                let pattern = value.to_le_bytes();
                                for (i, byte) in out[at..at + want].iter_mut().enumerate() {
                                    *byte = pattern[((cursor + i as u64) % 4) as usize];
                                }
                            }
                        }
                    }
                    // 未命中说明该块是 Skip：`out` 本来就是零，保持不动。
                    cursor = chunk_end;
                }
            }
        }
        Ok(out)
    }
}

// ── 校验 ────────────────────────────────────────────────────────────────────

/// geometry / header / tables 的校验和字段在 LP 里是 SHA-256（v10+）；
/// 更老的实现用 CRC32 放在前 4 字节。两种都接受。
fn verify_checksum(block: &[u8], checksum_offset: usize, span_len: usize) -> bool {
    if span_len == 0 || checksum_offset + 32 > block.len() || span_len > block.len() {
        return false;
    }
    let mut copy = block[..span_len].to_vec();
    if checksum_offset >= span_len {
        return false;
    }
    let stored: [u8; 32] = block[checksum_offset..checksum_offset + 32]
        .try_into()
        .expect("32 字节");
    for byte in &mut copy[checksum_offset..checksum_offset + 32] {
        *byte = 0;
    }

    // SHA-256
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(&copy);
    if digest.as_slice() == stored {
        return true;
    }
    // 老版本 CRC32：只比前 4 字节（小端）。
    let crc = kun_core::crc32::crc32(&copy[4..span_len]);
    crc.to_le_bytes() == stored[..4]
}

fn parse_geometry(bytes: &[u8], used_backup: bool) -> Result<SuperGeometry> {
    if bytes.len() < 52 {
        return Err(Error::protocol("geometry 数据不足 52 字节"));
    }
    let magic = read_le_u32(bytes, 0).unwrap_or(0);
    let struct_size = read_le_u32(bytes, 4).unwrap_or(0);
    if magic != GEOMETRY_MAGIC {
        return Err(Error::protocol("geometry 魔数错误"));
    }
    if struct_size < 52 || struct_size > 4096 {
        return Err(Error::protocol(format!("geometry 结构大小异常：{struct_size}")));
    }
    if !verify_checksum(bytes, 8, struct_size as usize) {
        return Err(Error::protocol("geometry 校验和错误"));
    }
    let metadata_max_size = read_le_u32(bytes, 40).unwrap_or(0);
    let metadata_slot_count = read_le_u32(bytes, 44).unwrap_or(0);
    let logical_block_size = read_le_u32(bytes, 48).unwrap_or(0);
    if metadata_max_size < 128
        || metadata_max_size % 512 != 0
        || metadata_max_size > MAX_METADATA_SIZE
        || metadata_slot_count == 0
        || metadata_slot_count > 16
        || logical_block_size == 0
    {
        return Err(Error::protocol("geometry 参数不合理"));
    }
    Ok(SuperGeometry {
        metadata_max_size,
        metadata_slot_count,
        logical_block_size,
        used_backup,
    })
}

/// 一张表的描述符。
#[derive(Debug, Clone, Copy)]
struct TableDescriptor {
    offset: u32,
    num_entries: u32,
    entry_size: u32,
}

impl TableDescriptor {
    fn read(bytes: &[u8], at: usize) -> Self {
        Self {
            offset: read_le_u32(bytes, at).unwrap_or(0),
            num_entries: read_le_u32(bytes, at + 4).unwrap_or(0),
            entry_size: read_le_u32(bytes, at + 8).unwrap_or(0),
        }
    }

    /// 表区间是否落在 tables 区内。
    fn within(&self, tables_size: u64, min_entry: u32) -> bool {
        if self.num_entries == 0 {
            return true;
        }
        if self.entry_size < min_entry {
            return false;
        }
        let span = self.num_entries as u64 * self.entry_size as u64;
        (self.offset as u64).checked_add(span).map(|e| e <= tables_size).unwrap_or(false)
    }
}

struct ParsedMetadata {
    partitions: Vec<LogicalPartition>,
    extents: Vec<SuperExtent>,
    groups: Vec<String>,
    block_device_size: u64,
}

fn parse_metadata_slot(bytes: &[u8]) -> Result<ParsedMetadata> {
    if bytes.len() < 128 {
        return Err(Error::protocol("metadata slot 过小"));
    }
    let magic = read_le_u32(bytes, 0).unwrap_or(0);
    let major = read_le_u16(bytes, 4).unwrap_or(0);
    let _minor = read_le_u16(bytes, 6).unwrap_or(0);
    let header_size = read_le_u32(bytes, 8).unwrap_or(0);
    if magic != METADATA_MAGIC {
        return Err(Error::protocol("metadata 魔数错误"));
    }
    if major != 10 {
        return Err(Error::protocol(format!("不支持的 LP 主版本：{major}")));
    }
    if header_size != 128 && header_size != 256 {
        return Err(Error::protocol(format!("metadata header 大小异常：{header_size}")));
    }
    if header_size as usize > bytes.len() {
        return Err(Error::protocol("metadata header 被截断"));
    }
    if !verify_checksum(bytes, 12, header_size as usize) {
        return Err(Error::protocol("metadata header 校验和错误"));
    }
    let tables_size = read_le_u32(bytes, 44).unwrap_or(0);
    let tables_start = header_size as usize;
    let tables_end = tables_start
        .checked_add(tables_size as usize)
        .ok_or_else(|| Error::protocol("tables 大小溢出"))?;
    if tables_end > bytes.len() {
        return Err(Error::protocol("tables 区被截断"));
    }
    let expected: [u8; 32] = bytes[48..80].try_into().expect("32 字节");
    use sha2::{Digest, Sha256};
    if Sha256::digest(&bytes[tables_start..tables_end]).as_slice() != expected {
        return Err(Error::protocol("metadata tables 校验和错误"));
    }

    let partitions_desc = TableDescriptor::read(bytes, 80);
    let extents_desc = TableDescriptor::read(bytes, 92);
    let groups_desc = TableDescriptor::read(bytes, 104);
    let block_devices_desc = TableDescriptor::read(bytes, 116);
    let tables_size64 = tables_size as u64;
    if !partitions_desc.within(tables_size64, 52)
        || !extents_desc.within(tables_size64, 24)
        || !groups_desc.within(tables_size64, 48)
        || !block_devices_desc.within(tables_size64, 64)
    {
        return Err(Error::protocol("metadata 表描述符越界"));
    }

    let table_at = |desc: TableDescriptor, index: usize| -> usize {
        tables_start + desc.offset as usize + index * desc.entry_size as usize
    };

    let mut extents = Vec::with_capacity(extents_desc.num_entries as usize);
    for index in 0..extents_desc.num_entries as usize {
        let at = table_at(extents_desc, index);
        extents.push(SuperExtent {
            num_sectors: read_le_u64(bytes, at).unwrap_or(0),
            target_type: read_le_u32(bytes, at + 8).unwrap_or(0),
            target_data: read_le_u64(bytes, at + 12).unwrap_or(0),
            target_source: read_le_u32(bytes, at + 20).unwrap_or(0),
        });
    }

    let mut groups = Vec::with_capacity(groups_desc.num_entries as usize);
    for index in 0..groups_desc.num_entries as usize {
        let at = table_at(groups_desc, index);
        groups.push(fixed_string(bytes, at, 36));
    }

    let mut partitions = Vec::with_capacity(partitions_desc.num_entries as usize);
    for index in 0..partitions_desc.num_entries as usize {
        let at = table_at(partitions_desc, index);
        let name = fixed_string(bytes, at, 36);
        let first_extent_index = read_le_u32(bytes, at + 40).unwrap_or(0);
        let num_extents = read_le_u32(bytes, at + 44).unwrap_or(0);
        if name.is_empty() {
            return Err(Error::protocol(format!("分区 #{index} 名字为空")));
        }
        if first_extent_index as u64 + num_extents as u64 > extents_desc.num_entries as u64 {
            return Err(Error::protocol(format!("分区 {name} 的 extent 索引越界")));
        }
        partitions.push(LogicalPartition {
            name,
            attributes: read_le_u32(bytes, at + 36).unwrap_or(0),
            first_extent_index,
            num_extents,
            group_index: read_le_u32(bytes, at + 48).unwrap_or(0),
        });
    }

    let block_device_size = if block_devices_desc.num_entries > 0 {
        read_le_u64(bytes, table_at(block_devices_desc, 0) + 16).unwrap_or(0)
    } else {
        0
    };

    Ok(ParsedMetadata {
        partitions,
        extents,
        groups,
        block_device_size,
    })
}

fn fixed_string(bytes: &[u8], offset: usize, length: usize) -> String {
    crate::util::fixed_string(bytes, offset, length)
}

/// 读 super.img 的完整逻辑布局。
///
/// 主 geometry 损坏时自动回退备份 geometry；主 slot 损坏时尝试后续 slot
/// （与 `lpunpack` 的容错行为一致，但每次都记录用的是哪一份）。
pub fn read_layout(path: impl AsRef<Path>) -> Result<SuperLayout> {
    let path = path.as_ref();
    let mut source = PhysicalSource::open(path)?;
    let total = source.total_size()?;
    let source_sparse = matches!(source, PhysicalSource::Sparse { .. });
    if total < LP_METADATA_START {
        return Err(Error::invalid_input(format!(
            "super 镜像太小（{total} 字节），不足 LP 元数据区"
        )));
    }

    // geometry：先主后备。
    let mut geometry = None;
    for (index, used_backup) in [(0u64, false), (LP_GEOMETRY_SIZE, true)] {
        let offset = LP_RESERVED_BYTES + index;
        let block = source.read_at(offset, LP_GEOMETRY_SIZE as usize)?;
        if let Ok(parsed) = parse_geometry(&block, used_backup) {
            geometry = Some(parsed);
            break;
        }
    }
    let geometry = geometry
        .ok_or_else(|| Error::protocol("主/备 geometry 均校验失败，super 元数据不可用"))?;

    // metadata slot：主 slot 依次尝试，再试备份 slot。
    let max = geometry.metadata_max_size as u64;
    let slots = geometry.metadata_slot_count as u64;
    let mut parsed = None;
    // 保留**第一个**错误：它来自主 slot，最能说明真实问题；
    // 后续 slot 多半只是空白区，报"魔数错误"会掩盖真正的损坏原因。
    let mut first_error: Option<Error> = None;
    for backup in [false, true] {
        for slot in 0..slots {
            let base = LP_METADATA_START
                .checked_add(if backup { slots } else { 0 }.saturating_mul(max))
                .and_then(|v| slot.checked_mul(max).and_then(|s| v.checked_add(s)));
            let Some(base) = base else { continue };
            let Some(end) = base.checked_add(max) else { continue };
            if end > total {
                continue;
            }
            let block = match source.read_at(base, max as usize) {
                Ok(b) => b,
                Err(e) => {
                    if first_error.is_none() {
                        first_error = Some(e);
                    }
                    continue;
                }
            };
            match parse_metadata_slot(&block) {
                Ok(value) => {
                    parsed = Some(value);
                    break;
                }
                Err(e) => {
                    if first_error.is_none() {
                        first_error = Some(e);
                    }
                }
            }
        }
        if parsed.is_some() {
            break;
        }
    }
    let parsed = parsed.ok_or_else(|| {
        first_error.unwrap_or_else(|| Error::protocol("所有 metadata slot 均校验失败"))
    })?;

    Ok(SuperLayout {
        geometry,
        partitions: parsed.partitions,
        extents: parsed.extents,
        groups: parsed.groups,
        block_device_size: parsed.block_device_size,
        source_sparse,
    })
}

/// 提取结果。
#[derive(Debug, Clone)]
pub struct UnpackedPartition {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
}

/// 把某个动态分区的内容写到 `writer`，返回写出字节数。
///
/// LINEAR extent 按物理偏移搬运；ZERO extent 写零。逐 extent 流式拷贝，
/// 不整体载入内存。
pub fn extract_partition_to<W: Write>(
    path: impl AsRef<Path>,
    partition_name: &str,
    writer: &mut W,
) -> Result<u64> {
    let layout = read_layout(path.as_ref())?;
    let mut source = PhysicalSource::open(path.as_ref())?;
    write_partition(&layout, &mut source, partition_name, writer)
}

fn write_partition<W: Write>(
    layout: &SuperLayout,
    source: &mut PhysicalSource,
    partition_name: &str,
    writer: &mut W,
) -> Result<u64> {
    let partition = layout
        .find(partition_name)
        .ok_or_else(|| Error::not_found(format!("super 里没有分区 {partition_name}")))?;
    let size = layout.partition_size(partition)?;
    if size > MAX_PARTITION_BYTES {
        return Err(Error::invalid_input(format!(
            "分区 {partition_name} 大小 {size} 超过 64 GiB 上限"
        )));
    }

    let mut written = 0u64;
    let buffer = vec![0u8; 1 << 20];
    let zeros = vec![0u8; 1 << 20];

    for extent in layout.extents_of(partition)? {
        let bytes = extent.byte_count();
        match extent.target_type {
            LP_TARGET_LINEAR => {
                let mut offset = extent.physical_offset();
                let mut remaining = bytes;
                while remaining > 0 {
                    let step = remaining.min(buffer.len() as u64) as usize;
                    let data = source.read_at(offset, step)?;
                    writer
                        .write_all(&data)
                        .map_err(|e| Error::io(format!("写出分区镜像失败：{e}")))?;
                    offset += step as u64;
                    remaining -= step as u64;
                }
            }
            LP_TARGET_ZERO => {
                let mut remaining = bytes;
                while remaining > 0 {
                    let step = remaining.min(zeros.len() as u64) as usize;
                    writer
                        .write_all(&zeros[..step])
                        .map_err(|e| Error::io(format!("写出分区镜像失败：{e}")))?;
                    remaining -= step as u64;
                }
            }
            other => {
                return Err(Error::unsupported(format!(
                    "分区 {partition_name} 含未知 extent 类型 {other}"
                )));
            }
        }
        written = written.saturating_add(bytes);
    }

    writer
        .flush()
        .map_err(|e| Error::io(format!("分区镜像落盘失败：{e}")))?;
    if written != size {
        return Err(Error::protocol(format!(
            "分区 {partition_name} 写出长度不一致：{written} / {size}"
        )));
    }
    Ok(written)
}

/// 提取单个分区到 `out_dir/<name>.img`。
pub fn extract_partition(
    super_path: impl AsRef<Path>,
    partition_name: &str,
    out_dir: impl AsRef<Path>,
) -> Result<UnpackedPartition> {
    let super_path = super_path.as_ref();
    let out_dir = out_dir.as_ref();
    std::fs::create_dir_all(out_dir)
        .map_err(|e| Error::io(format!("创建输出目录失败：{e}")))?;
    let safe = sanitize_component(partition_name)?;
    let target = out_dir.join(format!("{safe}.img"));
    let mut file = File::create(&target)
        .map_err(|e| Error::io(format!("创建 {} 失败：{e}", target.display())))?;
    let bytes = extract_partition_to(super_path, partition_name, &mut file)?;
    Ok(UnpackedPartition {
        name: partition_name.to_string(),
        path: target,
        bytes,
    })
}

/// 提取全部动态分区到 `out_dir`。单个分区失败不影响其他分区，失败项单独返回。
pub fn unpack_all(
    super_path: impl AsRef<Path>,
    out_dir: impl AsRef<Path>,
) -> Result<(Vec<UnpackedPartition>, Vec<(String, String)>)> {
    let super_path = super_path.as_ref();
    let out_dir = out_dir.as_ref();
    let layout = read_layout(super_path)?;
    let mut source = PhysicalSource::open(super_path)?;
    std::fs::create_dir_all(out_dir)
        .map_err(|e| Error::io(format!("创建输出目录失败：{e}")))?;

    let mut done = Vec::new();
    let mut failed = Vec::new();
    for partition in &layout.partitions {
        let safe = match sanitize_component(&partition.name) {
            Ok(name) => name,
            Err(e) => {
                failed.push((partition.name.clone(), e.message.clone()));
                continue;
            }
        };
        let target = out_dir.join(format!("{safe}.img"));
        let result = (|| -> Result<u64> {
            let mut file = File::create(&target)
                .map_err(|e| Error::io(format!("创建 {} 失败：{e}", target.display())))?;
            write_partition(&layout, &mut source, &partition.name, &mut file)
        })();
        match result {
            Ok(bytes) => done.push(UnpackedPartition {
                name: partition.name.clone(),
                path: target,
                bytes,
            }),
            Err(e) => failed.push((partition.name.clone(), e.message.clone())),
        }
    }
    Ok((done, failed))
}

/// 分区名要当文件名用：拒绝路径分隔符与 `..`，防目录穿越。
fn sanitize_component(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(Error::invalid_input("分区名为空"));
    }
    if trimmed == "." || trimmed == ".." {
        return Err(Error::invalid_input("分区名非法"));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains(':') {
        return Err(Error::invalid_input(format!("分区名含路径分隔符：{trimmed}")));
    }
    Ok(trimmed.to_string())
}

/// 分区名 → 大小，供 CLI / UI 列表使用。
pub fn list_partitions(super_path: impl AsRef<Path>) -> Result<Vec<(String, u64)>> {
    read_layout(super_path)?.summary()
}

/// groups 表（展示用；`lpdump` 也会打印这一段）。
pub fn list_groups(super_path: impl AsRef<Path>) -> Result<BTreeMap<String, usize>> {
    let layout = read_layout(super_path)?;
    let mut out = BTreeMap::new();
    for partition in &layout.partitions {
        let group = layout
            .groups
            .get(partition.group_index as usize)
            .cloned()
            .unwrap_or_else(|| "(unknown)".to_string());
        *out.entry(group).or_insert(0) += 1;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn dir_for(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kun-lpunpack-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 造一个最小可用 super.img：1 个分区、2 个 LINEAR extent。
    /// 数据区从 `data_start` 扇区开始，内容分别是 0xAA 和 0xBB。
    fn build_super() -> (Vec<u8>, u64) {
        const META_MAX: u32 = 4096;
        const SLOT_COUNT: u32 = 2;
        const SECTORS_PER_EXTENT: u64 = 8; // 8×512 = 4096 字节
        let data_start_sector: u64 = 1024; // 512 KiB 处
        let data_start = data_start_sector * LP_SECTOR_SIZE;

        let tables_size: u32 = 52 + 24 * 2 + 48; // 1 分区 + 2 extent + 1 group
        let header_size: u32 = 128;
        let slot_len = (header_size + tables_size) as u64;
        let total = data_start + SECTORS_PER_EXTENT * LP_SECTOR_SIZE * 2;
        let mut img = vec![0u8; total as usize];

        // ── geometry ──
        let mut geom = vec![0u8; LP_GEOMETRY_SIZE as usize];
        geom[0..4].copy_from_slice(&GEOMETRY_MAGIC.to_le_bytes());
        geom[4..8].copy_from_slice(&52u32.to_le_bytes());
        geom[40..44].copy_from_slice(&META_MAX.to_le_bytes());
        geom[44..48].copy_from_slice(&SLOT_COUNT.to_le_bytes());
        geom[48..52].copy_from_slice(&4096u32.to_le_bytes());
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(&geom[..52]);
        geom[8..40].copy_from_slice(&digest);
        // 主 geometry
        img[LP_RESERVED_BYTES as usize..(LP_RESERVED_BYTES + LP_GEOMETRY_SIZE) as usize]
            .copy_from_slice(&geom);
        // 备份 geometry
        img[(LP_RESERVED_BYTES + LP_GEOMETRY_SIZE) as usize
            ..(LP_RESERVED_BYTES + LP_GEOMETRY_SIZE * 2) as usize]
            .copy_from_slice(&geom);

        // ── metadata slot 0 ──
        let mut slot = vec![0u8; META_MAX as usize];
        slot[0..4].copy_from_slice(&METADATA_MAGIC.to_le_bytes());
        slot[4..6].copy_from_slice(&10u16.to_le_bytes());
        slot[6..8].copy_from_slice(&0u16.to_le_bytes());
        slot[8..12].copy_from_slice(&header_size.to_le_bytes());
        slot[44..48].copy_from_slice(&tables_size.to_le_bytes());

        let tables_start = header_size as usize;
        // partitions 表：offset 0, 1 项, 52 字节
        slot[80..84].copy_from_slice(&0u32.to_le_bytes());
        slot[84..88].copy_from_slice(&1u32.to_le_bytes());
        slot[88..92].copy_from_slice(&52u32.to_le_bytes());
        // extents 表：offset 52, 2 项, 24 字节
        slot[92..96].copy_from_slice(&52u32.to_le_bytes());
        slot[96..100].copy_from_slice(&2u32.to_le_bytes());
        slot[100..104].copy_from_slice(&24u32.to_le_bytes());
        // groups 表：offset 100, 1 项, 48 字节
        slot[104..108].copy_from_slice(&100u32.to_le_bytes());
        slot[108..112].copy_from_slice(&1u32.to_le_bytes());
        slot[112..116].copy_from_slice(&48u32.to_le_bytes());
        // block_devices：0 项
        slot[116..120].copy_from_slice(&148u32.to_le_bytes());
        slot[120..124].copy_from_slice(&0u32.to_le_bytes());
        slot[124..128].copy_from_slice(&64u32.to_le_bytes());

        // 分区项
        let p = tables_start;
        let name = b"system_a";
        slot[p..p + name.len()].copy_from_slice(name);
        slot[p + 36..p + 40].copy_from_slice(&0u32.to_le_bytes()); // attributes
        slot[p + 40..p + 44].copy_from_slice(&0u32.to_le_bytes()); // first extent
        slot[p + 44..p + 48].copy_from_slice(&2u32.to_le_bytes()); // num extents
        slot[p + 48..p + 52].copy_from_slice(&0u32.to_le_bytes()); // group

        // extent 0 → 物理扇区 data_start_sector
        let e0 = tables_start + 52;
        slot[e0..e0 + 8].copy_from_slice(&SECTORS_PER_EXTENT.to_le_bytes());
        slot[e0 + 8..e0 + 12].copy_from_slice(&LP_TARGET_LINEAR.to_le_bytes());
        slot[e0 + 12..e0 + 20].copy_from_slice(&data_start_sector.to_le_bytes());
        // extent 1 → 紧随其后
        let e1 = tables_start + 52 + 24;
        slot[e1..e1 + 8].copy_from_slice(&SECTORS_PER_EXTENT.to_le_bytes());
        slot[e1 + 8..e1 + 12].copy_from_slice(&LP_TARGET_LINEAR.to_le_bytes());
        slot[e1 + 12..e1 + 20]
            .copy_from_slice(&(data_start_sector + SECTORS_PER_EXTENT).to_le_bytes());

        // group 名
        let g = tables_start + 100;
        let gname = b"default";
        slot[g..g + gname.len()].copy_from_slice(gname);

        // header / tables 校验和
        let tables_bytes = slot[tables_start..tables_start + tables_size as usize].to_vec();
        let tables_hash = Sha256::digest(&tables_bytes);
        slot[48..80].copy_from_slice(&tables_hash);
        let header_hash = Sha256::digest(&slot[..header_size as usize]);
        slot[12..44].copy_from_slice(&header_hash);
        assert!(slot_len <= META_MAX as u64);

        let slot_at = LP_METADATA_START as usize;
        img[slot_at..slot_at + META_MAX as usize].copy_from_slice(&slot);

        // ── 数据区 ──
        let d0 = data_start as usize;
        let ext_bytes = (SECTORS_PER_EXTENT * LP_SECTOR_SIZE) as usize;
        for byte in &mut img[d0..d0 + ext_bytes] {
            *byte = 0xAA;
        }
        for byte in &mut img[d0 + ext_bytes..d0 + ext_bytes * 2] {
            *byte = 0xBB;
        }

        (img, ext_bytes as u64)
    }

    #[test]
    fn reads_layout_and_partition_size() {
        let dir = dir_for("layout");
        let path = dir.join("super.img");
        let (img, ext_bytes) = build_super();
        fs::write(&path, &img).unwrap();

        let layout = read_layout(&path).unwrap();
        assert_eq!(layout.partitions.len(), 1);
        assert_eq!(layout.partitions[0].name, "system_a");
        assert_eq!(layout.extents.len(), 2);
        assert_eq!(layout.geometry.metadata_max_size, 4096);
        assert_eq!(layout.geometry.metadata_slot_count, 2);
        assert!(!layout.geometry.used_backup);
        assert!(!layout.source_sparse);
        assert_eq!(layout.partition_size(&layout.partitions[0]).unwrap(), ext_bytes * 2);

        let summary = layout.summary().unwrap();
        assert_eq!(summary, vec![("system_a".to_string(), ext_bytes * 2)]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_partition_with_exact_content() {
        let dir = dir_for("extract");
        let path = dir.join("super.img");
        let (img, ext_bytes) = build_super();
        fs::write(&path, &img).unwrap();

        let out = dir.join("out");
        let result = extract_partition(&path, "system_a", &out).unwrap();
        assert_eq!(result.bytes, ext_bytes * 2);
        assert!(result.path.exists());

        let data = fs::read(&result.path).unwrap();
        assert_eq!(data.len() as u64, ext_bytes * 2);
        assert!(data[..ext_bytes as usize].iter().all(|&b| b == 0xAA));
        assert!(data[ext_bytes as usize..].iter().all(|&b| b == 0xBB));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unpack_all_reports_every_partition() {
        let dir = dir_for("all");
        let path = dir.join("super.img");
        let (img, ext_bytes) = build_super();
        fs::write(&path, &img).unwrap();

        let out = dir.join("out");
        let (done, failed) = unpack_all(&path, &out).unwrap();
        assert_eq!(done.len(), 1);
        assert!(failed.is_empty());
        assert_eq!(done[0].name, "system_a");
        assert_eq!(done[0].bytes, ext_bytes * 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn falls_back_to_backup_geometry_when_primary_corrupt() {
        let dir = dir_for("backup");
        let path = dir.join("super.img");
        let (mut img, _) = build_super();
        // 破坏主 geometry 的 magic
        img[LP_RESERVED_BYTES as usize] ^= 0xFF;
        fs::write(&path, &img).unwrap();

        let layout = read_layout(&path).unwrap();
        assert!(layout.geometry.used_backup, "应回退到备份 geometry");
        assert_eq!(layout.partitions.len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_corrupt_tables() {
        let dir = dir_for("corrupt");
        let path = dir.join("super.img");
        let (mut img, _) = build_super();
        // 改掉分区名的一个字节 → tables SHA-256 对不上
        let slot_at = LP_METADATA_START as usize;
        img[slot_at + 128] = b'X';
        fs::write(&path, &img).unwrap();

        let err = read_layout(&path).unwrap_err();
        assert!(
            err.message.contains("校验") || err.message.contains("失败"),
            "应报校验失败，实际：{}",
            err.message
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_unknown_partition_name() {
        let dir = dir_for("missing");
        let path = dir.join("super.img");
        let (img, _) = build_super();
        fs::write(&path, &img).unwrap();

        let err = extract_partition_to(&path, "nope", &mut Vec::new()).unwrap_err();
        assert_eq!(err.kind, kun_core::ErrorKind::NotFound);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_rejects_traversal() {
        assert!(sanitize_component("../etc").is_err());
        assert!(sanitize_component("a/b").is_err());
        assert!(sanitize_component("..").is_err());
        assert!(sanitize_component("").is_err());
        assert_eq!(sanitize_component(" system_a ").unwrap(), "system_a");
    }

    #[test]
    fn handles_sparse_super_image() {
        // 把 raw super 包成 sparse：单个 RAW chunk，块大小 4096。
        let dir = dir_for("sparse");
        let (img, ext_bytes) = build_super();
        assert_eq!(img.len() % 4096, 0, "构造的 super 应是 4096 对齐");
        let blocks = (img.len() / 4096) as u32;

        let mut sp = Vec::new();
        sp.extend_from_slice(&sparse::SPARSE_MAGIC.to_le_bytes());
        sp.extend_from_slice(&1u16.to_le_bytes());
        sp.extend_from_slice(&0u16.to_le_bytes());
        sp.extend_from_slice(&28u16.to_le_bytes());
        sp.extend_from_slice(&12u16.to_le_bytes());
        sp.extend_from_slice(&4096u32.to_le_bytes());
        sp.extend_from_slice(&blocks.to_le_bytes());
        sp.extend_from_slice(&1u32.to_le_bytes()); // 1 chunk
        sp.extend_from_slice(&0u32.to_le_bytes());
        sp.extend_from_slice(&0xCAC1u16.to_le_bytes());
        sp.extend_from_slice(&0u16.to_le_bytes());
        sp.extend_from_slice(&blocks.to_le_bytes());
        sp.extend_from_slice(&(12u32 + img.len() as u32).to_le_bytes());
        sp.extend_from_slice(&img);

        let path = dir.join("super_sparse.img");
        fs::write(&path, &sp).unwrap();

        let layout = read_layout(&path).unwrap();
        assert!(layout.source_sparse, "应识别为 sparse super");
        assert_eq!(layout.partitions.len(), 1);

        let out = dir.join("out");
        let result = extract_partition(&path, "system_a", &out).unwrap();
        assert_eq!(result.bytes, ext_bytes * 2);
        let data = fs::read(&result.path).unwrap();
        assert!(data[..ext_bytes as usize].iter().all(|&b| b == 0xAA));
        assert!(data[ext_bytes as usize..].iter().all(|&b| b == 0xBB));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sparse_super_fill_chunks_are_materialized_not_zero() {
        // sparse super：前 128 块（含元数据）用 RAW 原样存，数据区 2 块用 FILL(0x11223344)。
        let dir = dir_for("sparse_fill");
        let (img, ext_bytes) = build_super();
        assert_eq!(ext_bytes, 4096);
        assert_eq!(img.len(), 130 * 4096);
        let raw_blocks = 128u32;
        let fill_blocks = 2u32;

        let mut sp = Vec::new();
        sp.extend_from_slice(&sparse::SPARSE_MAGIC.to_le_bytes());
        sp.extend_from_slice(&1u16.to_le_bytes()); // major
        sp.extend_from_slice(&0u16.to_le_bytes()); // minor
        sp.extend_from_slice(&28u16.to_le_bytes()); // file header size
        sp.extend_from_slice(&12u16.to_le_bytes()); // chunk header size
        sp.extend_from_slice(&4096u32.to_le_bytes()); // block size
        sp.extend_from_slice(&(raw_blocks + fill_blocks).to_le_bytes()); // total blocks
        sp.extend_from_slice(&2u32.to_le_bytes()); // total chunks
        sp.extend_from_slice(&0u32.to_le_bytes()); // checksum

        // chunk 0: RAW
        sp.extend_from_slice(&0xCAC1u16.to_le_bytes());
        sp.extend_from_slice(&0u16.to_le_bytes());
        sp.extend_from_slice(&raw_blocks.to_le_bytes());
        let raw_payload = (raw_blocks as usize) * 4096;
        sp.extend_from_slice(&(12u32 + raw_payload as u32).to_le_bytes());
        sp.extend_from_slice(&img[..raw_payload]);

        // chunk 1: FILL
        sp.extend_from_slice(&0xCAC2u16.to_le_bytes());
        sp.extend_from_slice(&0u16.to_le_bytes());
        sp.extend_from_slice(&fill_blocks.to_le_bytes());
        sp.extend_from_slice(&(12u32 + 4).to_le_bytes());
        sp.extend_from_slice(&0x1122_3344u32.to_le_bytes());

        let path = dir.join("super_sparse_fill.img");
        fs::write(&path, &sp).unwrap();

        let out = dir.join("out");
        let result = extract_partition(&path, "system_a", &out).unwrap();
        let data = fs::read(&result.path).unwrap();
        assert_eq!(data.len() as u64, ext_bytes * 2);
        // FILL 值按小端 4 字节重复：44 33 22 11 …
        let pattern = [0x44u8, 0x33, 0x22, 0x11];
        for (i, &b) in data.iter().enumerate() {
            assert_eq!(b, pattern[i % 4], "偏移 {i} 应为 FILL 填充值而不是 0");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
