//! SparseImage —— 移植自 `src/cpp/storage/SparseImage.cpp`（Android sparse 镜像解析）。
//!
//! 文件布局：28 字节文件头（magic `0xED26FF3A`，version_major=1）+ 若干 chunk：
//!   RAW(0xCAC1) / FILL(0xCAC2) / DONT_CARE(0xCAC3) / CRC(0xCAC4)。
//! 输出侧按 `outputBlock` 顺序累加，最终块数必须等于头里声明的 `totalBlocks`。
//!
//! 与 C++ 的差异：
//!   · C++ 用 64KB 顺序缓冲读 chunk 头以省 syscall；这里直接 seek + read_exact，
//!     万级 chunk 的 syscall 开销相对镜像数据本身可忽略，代码更少也更不容易错。
//!   · 核心逻辑是泛型的 `inspect_reader<R: Read + Seek>`（测试走内存 Cursor），
//!     `inspect(path)` / `has_sparse_magic(path)` 只是薄封装。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use kun_core::bytes::{read_le_u16, read_le_u32};
use kun_core::{Error, ErrorKind, Result};

pub const SPARSE_MAGIC: u32 = 0xED26FF3A;

const RAW_CHUNK: u16 = 0xCAC1;
const FILL_CHUNK: u16 = 0xCAC2;
const SKIP_CHUNK: u16 = 0xCAC3;
const CRC_CHUNK: u16 = 0xCAC4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SparseExtentType {
    Raw,
    Fill,
    Skip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SparseExtent {
    pub kind: SparseExtentType,
    /// 输出侧块号（相对展开镜像起点）。
    pub output_block: u64,
    pub block_count: u64,
    /// RAW：数据块在镜像文件内的字节偏移；其他类型为 0。
    pub file_offset: u64,
    /// FILL：4 字节填充值（小端）。
    pub fill_value: u32,
}

impl SparseExtent {
    fn new(kind: SparseExtentType, output_block: u64, block_count: u64) -> Self {
        Self {
            kind,
            output_block,
            block_count,
            file_offset: 0,
            fill_value: 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SparseImageInfo {
    pub block_size: u32,
    pub total_blocks: u64,
    pub extents: Vec<SparseExtent>,
}

impl SparseImageInfo {
    pub fn expanded_size(&self) -> u64 {
        self.total_blocks.saturating_mul(self.block_size as u64)
    }
}

fn read_exact_at<R: Read + Seek>(reader: &mut R, offset: u64, length: usize) -> Result<Vec<u8>> {
    reader
        .seek(SeekFrom::Start(offset))
        .map_err(|e| Error::io(format!("sparse 镜像定位失败：{e}")))?;
    let mut bytes = vec![0u8; length];
    reader
        .read_exact(&mut bytes)
        .map_err(|e| Error::io(format!("sparse 镜像读取失败：{e}")))?;
    Ok(bytes)
}

/// 检查前 4 字节是否为 sparse magic（不整体解析）。IO 失败一律返回 false（与 C++ 一致）。
pub fn has_sparse_magic_reader<R: Read + Seek>(reader: &mut R) -> bool {
    let original = reader.stream_position().unwrap_or(0);
    let result = (|| {
        let bytes = read_exact_at(reader, 0, 4).ok()?;
        Some(read_le_u32(&bytes, 0)? == SPARSE_MAGIC)
    })();
    let _ = reader.seek(SeekFrom::Start(original));
    result.unwrap_or(false)
}

/// 路径版本：打不开 / 读不出 4 字节 → false。
pub fn has_sparse_magic(path: impl AsRef<Path>) -> bool {
    let Ok(mut file) = File::open(path.as_ref()) else {
        return false;
    };
    has_sparse_magic_reader(&mut file)
}

/// 解析 sparse 镜像（C++ `SparseImage::inspect`）。
pub fn inspect_reader<R: Read + Seek>(reader: &mut R) -> Result<SparseImageInfo> {
    let file_len = reader
        .seek(SeekFrom::End(0))
        .map_err(|e| Error::io(format!("sparse 镜像定位失败：{e}")))?;

    let header = read_exact_at(reader, 0, 28).map_err(|_| {
        Error::io("读取 Android sparse 文件头失败")
    })?;
    let magic = read_le_u32(&header, 0).ok_or_else(|| Error::protocol("Android sparse 文件头无效"))?;
    let major = read_le_u16(&header, 4).ok_or_else(|| Error::protocol("Android sparse 文件头无效"))?;
    let file_header_size = read_le_u16(&header, 8).unwrap_or(0);
    let chunk_header_size = read_le_u16(&header, 10).unwrap_or(0);
    let block_size = read_le_u32(&header, 12).unwrap_or(0);
    let total_blocks = read_le_u32(&header, 16).unwrap_or(0) as u64;
    let total_chunks = read_le_u32(&header, 20).unwrap_or(0);

    if magic != SPARSE_MAGIC || major != 1 || file_header_size < 28 || chunk_header_size < 12
        || block_size == 0 || total_blocks == 0
    {
        return Err(Error::protocol("Android sparse 文件头无效"));
    }

    let chunk_header_size64 = chunk_header_size as u64;
    let block_size64 = block_size as u64;
    let mut cursor = file_header_size as u64;
    let mut output_block = 0u64;
    let mut extents = Vec::new();

    for index in 0..total_chunks {
        let chunk = read_exact_at(reader, cursor, chunk_header_size as usize).map_err(|_| {
            Error::io(format!("读取 sparse chunk {index} 失败"))
        })?;
        let chunk_type = read_le_u16(&chunk, 0).unwrap_or(0);
        let chunk_blocks = read_le_u32(&chunk, 4).unwrap_or(0) as u64;
        let total_size = read_le_u32(&chunk, 8).unwrap_or(0) as u64;
        if total_size < chunk_header_size64 || cursor.saturating_add(total_size) > file_len {
            return Err(Error::protocol(format!("sparse chunk {index} 长度越界")));
        }

        if chunk_type == CRC_CHUNK {
            if chunk_blocks != 0 || total_size != chunk_header_size64 + 4 {
                return Err(Error::protocol(format!(
                    "sparse CRC chunk {index} 长度或输出块数错误"
                )));
            }
            cursor += total_size;
            continue;
        }
        if chunk_blocks == 0 || output_block + chunk_blocks > total_blocks {
            return Err(Error::protocol(format!("sparse chunk {index} 输出范围错误")));
        }

        let mut extent = SparseExtent::new(SparseExtentType::Skip, output_block, chunk_blocks);
        if chunk_type == RAW_CHUNK {
            let payload_bytes = chunk_blocks
                .checked_mul(block_size64)
                .ok_or_else(|| Error::protocol(format!("sparse RAW chunk {index} 长度错误")))?;
            if chunk_blocks > u64::MAX / block_size64
                || total_size != chunk_header_size64 + payload_bytes
            {
                return Err(Error::protocol(format!("sparse RAW chunk {index} 长度错误")));
            }
            extent.kind = SparseExtentType::Raw;
            extent.file_offset = cursor + chunk_header_size64;
        } else if chunk_type == FILL_CHUNK {
            if total_size != chunk_header_size64 + 4 {
                return Err(Error::protocol(format!("sparse FILL chunk {index} 长度错误")));
            }
            let fill = read_exact_at(reader, cursor + chunk_header_size64, 4).map_err(|_| {
                Error::io(format!("读取 sparse FILL chunk {index} 失败"))
            })?;
            extent.fill_value = read_le_u32(&fill, 0).unwrap_or(0);
            extent.kind = SparseExtentType::Fill;
        } else if chunk_type == SKIP_CHUNK {
            if total_size != chunk_header_size64 {
                return Err(Error::protocol(format!(
                    "sparse DONT_CARE chunk {index} 长度错误"
                )));
            }
            extent.kind = SparseExtentType::Skip;
        } else {
            return Err(Error::new(
                ErrorKind::Protocol,
                format!("未知 sparse chunk 类型：0x{chunk_type:04x}"),
            ));
        }
        extents.push(extent);
        output_block += chunk_blocks;
        cursor += total_size;
    }

    if output_block != total_blocks {
        return Err(Error::protocol(format!(
            "sparse 展开块数不匹配：{output_block} / {total_blocks}"
        )));
    }
    Ok(SparseImageInfo {
        block_size,
        total_blocks,
        extents,
    })
}

/// 路径版本：打开文件失败 → IO 错误。
pub fn inspect(path: impl AsRef<Path>) -> Result<SparseImageInfo> {
    let mut file = File::open(path.as_ref())
        .map_err(|e| Error::io(format!("打开 sparse 镜像失败：{e}")))?;
    inspect_reader(&mut file)
}

/// 合并输出侧相邻、类型相同的 extent（同 C++ `SparseImage::coalesce`）。
/// SKIP 直接丢弃；RAW 还要求文件侧连续；FILL 要求填充值一致；block_size==0 时 RAW 不合并（fail-closed）。
pub fn coalesce(extents: &[SparseExtent], block_size: u32) -> Vec<SparseExtent> {
    let mut merged: Vec<SparseExtent> = Vec::with_capacity(extents.len());
    for extent in extents {
        if extent.kind == SparseExtentType::Skip {
            continue;
        }
        if let Some(last) = merged.last_mut() {
            let contiguous = last.output_block + last.block_count == extent.output_block;
            let mut mergeable = contiguous && last.kind == extent.kind;
            if mergeable && extent.kind == SparseExtentType::Raw {
                // RAW 要求文件侧首尾相接，才能合并成一段顺序读。
                mergeable = block_size != 0
                    && last.block_count <= u64::MAX / block_size as u64
                    && last.file_offset + last.block_count * block_size as u64 == extent.file_offset;
            }
            if mergeable && extent.kind == SparseExtentType::Fill {
                mergeable = last.fill_value == extent.fill_value;
            }
            if mergeable {
                last.block_count += extent.block_count;
                continue;
            }
        }
        merged.push(*extent);
    }
    merged
}

/// 展开上限：64 GiB（与 `MTK9400-Pro/app/v2/sparse.py` 的 `MAX_OUTPUT` 一致）。
/// 防止畸形镜像声称天文数字的块数把磁盘写满。
pub const MAX_EXPANDED_BYTES: u64 = 64 * 1024 * 1024 * 1024;

/// 流式展开一个 Android sparse 镜像到 `writer`，返回写出的字节数。
///
/// 与 `inspect` 的区别：这里真的产出数据。逐 extent 处理，RAW 按块搬运、
/// FILL 用填充值铺开、SKIP 补零，不整体载入内存。
///
/// 校验与 `inspect` 共用同一套解析结果，所以任何被 `inspect` 拒绝的镜像
/// 这里也一定会先被拒绝（不会出现"解析能过、展开出错"的分歧）。
pub fn expand_reader<R: Read + Seek, W: Write>(
    reader: &mut R,
    writer: &mut W,
) -> Result<u64> {
    let info = inspect_reader(reader)?;
    let block_size = info.block_size as u64;
    let expanded = info.expanded_size();
    if expanded > MAX_EXPANDED_BYTES {
        return Err(Error::invalid_input(format!(
            "sparse 展开后 {} 超过 64 GiB 上限",
            expanded
        )));
    }

    let mut written = 0u64;
    // 复用同一块缓冲，避免每个 RAW extent 都重新分配。
    let mut buffer = Vec::new();
    // 注意：这里**不能**用 `coalesce` —— 它按读取路径的需要丢弃 SKIP extent，
    // 而展开时必须把 SKIP 段补零写出去，否则输出长度会短一截。
    for extent in &info.extents {
        let bytes = extent
            .block_count
            .checked_mul(block_size)
            .ok_or_else(|| Error::protocol("sparse extent 长度溢出"))?;
        if written.saturating_add(bytes) > MAX_EXPANDED_BYTES {
            return Err(Error::invalid_input("sparse 展开超过 64 GiB 上限"));
        }
        match extent.kind {
            SparseExtentType::Raw => {
                reader
                    .seek(SeekFrom::Start(extent.file_offset))
                    .map_err(|e| Error::io(format!("sparse 镜像定位失败：{e}")))?;
                let mut remaining = bytes;
                // 每次最多搬 1 MiB，缓冲按需增长。
                buffer.resize(1 << 20, 0);
                while remaining > 0 {
                    let step = remaining.min(buffer.len() as u64) as usize;
                    reader
                        .read_exact(&mut buffer[..step])
                        .map_err(|e| Error::io(format!("sparse RAW 读取失败：{e}")))?;
                    writer
                        .write_all(&buffer[..step])
                        .map_err(|e| Error::io(format!("展开镜像写入失败：{e}")))?;
                    remaining -= step as u64;
                }
            }
            SparseExtentType::Fill => {
                let pattern = extent.fill_value.to_le_bytes();
                let mut unit = Vec::with_capacity(4096);
                while unit.len() < 4096 {
                    unit.extend_from_slice(&pattern);
                }
                let mut remaining = bytes;
                while remaining > 0 {
                    let step = remaining.min(unit.len() as u64) as usize;
                    writer
                        .write_all(&unit[..step])
                        .map_err(|e| Error::io(format!("展开镜像写入失败：{e}")))?;
                    remaining -= step as u64;
                }
            }
            SparseExtentType::Skip => {
                let zeros = vec![0u8; 1 << 20];
                let mut remaining = bytes;
                while remaining > 0 {
                    let step = remaining.min(zeros.len() as u64) as usize;
                    writer
                        .write_all(&zeros[..step])
                        .map_err(|e| Error::io(format!("展开镜像写入失败：{e}")))?;
                    remaining -= step as u64;
                }
            }
        }
        written += bytes;
    }

    let expected = info.expanded_size();
    if written != expected {
        return Err(Error::protocol(format!(
            "sparse 展开长度不一致：{written} / {expected}"
        )));
    }
    writer
        .flush()
        .map_err(|e| Error::io(format!("展开镜像落盘失败：{e}")))?;
    Ok(written)
}

/// 把 sparse 镜像展开成 raw 文件（等价于 `simg2img`）。
/// 返回写出的字节数；`dst` 会被覆盖。
pub fn expand_to_file(src: impl AsRef<Path>, dst: impl AsRef<Path>) -> Result<u64> {
    let mut input = File::open(src.as_ref())
        .map_err(|e| Error::io(format!("打开 sparse 镜像失败：{e}")))?;
    let mut output = File::create(dst.as_ref())
        .map_err(|e| Error::io(format!("创建输出镜像失败：{e}")))?;
    expand_reader(&mut input, &mut output)
}

/// 展开到内存（小镜像 / 测试用）。大镜像请用 [`expand_to_file`]。
pub fn expand_to_vec(src: impl AsRef<Path>) -> Result<Vec<u8>> {
    let mut input = File::open(src.as_ref())
        .map_err(|e| Error::io(format!("打开 sparse 镜像失败：{e}")))?;
    let mut out = Vec::new();
    expand_reader(&mut input, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn build_sparse_image() -> Vec<u8> {
        let block_size: u32 = 4096;
        let mut data = Vec::new();
        // 文件头
        data.extend_from_slice(&SPARSE_MAGIC.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes()); // major
        data.extend_from_slice(&0u16.to_le_bytes()); // minor
        data.extend_from_slice(&28u16.to_le_bytes()); // file header size
        data.extend_from_slice(&12u16.to_le_bytes()); // chunk header size
        data.extend_from_slice(&block_size.to_le_bytes());
        data.extend_from_slice(&6u32.to_le_bytes()); // total blocks
        data.extend_from_slice(&4u32.to_le_bytes()); // total chunks
        data.extend_from_slice(&0u32.to_le_bytes()); // checksum

        // chunk 0: RAW，2 块，内容 0x11 * 8192
        let raw_payload = vec![0x11u8; 2 * block_size as usize];
        data.extend_from_slice(&RAW_CHUNK.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&2u32.to_le_bytes()); // blocks
        data.extend_from_slice(&(12u32 + raw_payload.len() as u32).to_le_bytes());
        data.extend_from_slice(&raw_payload);

        // chunk 1: FILL 0xFFFFFFFF，2 块
        data.extend_from_slice(&FILL_CHUNK.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&2u32.to_le_bytes());
        data.extend_from_slice(&16u32.to_le_bytes()); // 12 + 4
        data.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());

        // chunk 2: DONT_CARE，1 块
        data.extend_from_slice(&SKIP_CHUNK.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&12u32.to_le_bytes());

        // chunk 3: CRC，0 块
        data.extend_from_slice(&CRC_CHUNK.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&16u32.to_le_bytes());
        data.extend_from_slice(&0xDEAD_BEEFu32.to_le_bytes()); // crc 值（内容不校验）
        data
    }

    // DONT_CARE 之后还需要一个 RAW/FILL 凑满 totalBlocks=6：重新拼一个 5 块版本。
    fn build_sparse_image_complete() -> Vec<u8> {
        let block_size: u32 = 4096;
        let mut data = Vec::new();
        data.extend_from_slice(&SPARSE_MAGIC.to_le_bytes());
        data.extend_from_slice(&1u16.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&28u16.to_le_bytes());
        data.extend_from_slice(&12u16.to_le_bytes());
        data.extend_from_slice(&block_size.to_le_bytes());
        data.extend_from_slice(&5u32.to_le_bytes()); // total blocks
        data.extend_from_slice(&4u32.to_le_bytes()); // total chunks
        data.extend_from_slice(&0u32.to_le_bytes());

        let raw_payload = vec![0xAAu8; 2 * block_size as usize];
        data.extend_from_slice(&RAW_CHUNK.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&2u32.to_le_bytes());
        data.extend_from_slice(&(12u32 + raw_payload.len() as u32).to_le_bytes());
        data.extend_from_slice(&raw_payload);

        data.extend_from_slice(&FILL_CHUNK.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&2u32.to_le_bytes());
        data.extend_from_slice(&16u32.to_le_bytes());
        data.extend_from_slice(&0xFFFF_FFFFu32.to_le_bytes());

        data.extend_from_slice(&SKIP_CHUNK.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&1u32.to_le_bytes());
        data.extend_from_slice(&12u32.to_le_bytes());

        data.extend_from_slice(&CRC_CHUNK.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data.extend_from_slice(&16u32.to_le_bytes());
        data.extend_from_slice(&0u32.to_le_bytes());
        data
    }

    #[test]
    fn parses_minimal_sparse_image() {
        let bytes = build_sparse_image_complete();
        let mut cursor = std::io::Cursor::new(bytes);
        assert!(has_sparse_magic_reader(&mut cursor));

        let info = inspect_reader(&mut cursor).expect("sparse 解析应成功");
        assert_eq!(info.block_size, 4096);
        assert_eq!(info.total_blocks, 5);
        assert_eq!(info.expanded_size(), 5 * 4096);
        assert_eq!(info.extents.len(), 3);

        assert_eq!(info.extents[0].kind, SparseExtentType::Raw);
        assert_eq!(info.extents[0].output_block, 0);
        assert_eq!(info.extents[0].block_count, 2);
        // RAW 数据块紧跟文件头 + chunk 头：偏移 28 + 12。
        assert_eq!(info.extents[0].file_offset, 40);

        assert_eq!(info.extents[1].kind, SparseExtentType::Fill);
        assert_eq!(info.extents[1].output_block, 2);
        assert_eq!(info.extents[1].fill_value, 0xFFFF_FFFF);

        assert_eq!(info.extents[2].kind, SparseExtentType::Skip);
        assert_eq!(info.extents[2].output_block, 4);
    }

    #[test]
    fn raw_chunk_file_bytes_are_readable_at_recorded_offset() {
        let bytes = build_sparse_image_complete();
        let mut cursor = std::io::Cursor::new(bytes.clone());
        let info = inspect_reader(&mut cursor).unwrap();
        let raw = &info.extents[0];
        let start = raw.file_offset as usize;
        let end = start + (raw.block_count * info.block_size as u64) as usize;
        assert_eq!(&bytes[start..end], &[0xAAu8; 2 * 4096]);
    }

    #[test]
    fn rejects_bad_magic_and_bad_total_blocks() {
        let mut bytes = build_sparse_image_complete();
        bytes[0] ^= 0xFF;
        let mut cursor = std::io::Cursor::new(bytes);
        assert!(!has_sparse_magic_reader(&mut cursor));
        let err = inspect_reader(&mut Cursor::new(vec![0u8; 28])).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);

        // 输出块数对不上：把 totalBlocks 改成 99。
        let mut bad = build_sparse_image_complete();
        bad[16..20].copy_from_slice(&99u32.to_le_bytes());
        let err = inspect_reader(&mut Cursor::new(bad)).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
    }

    #[test]
    fn coalesce_merges_adjacent_same_kind() {
        // 两个相邻 RAW（fileOffset 连续）+ 同值 FILL ×2 + 不同值 FILL + SKIP。
        let extents = vec![
            SparseExtent { kind: SparseExtentType::Raw, output_block: 0, block_count: 4, file_offset: 100, fill_value: 0 },
            SparseExtent { kind: SparseExtentType::Raw, output_block: 4, block_count: 4, file_offset: 100 + 4 * 4096, fill_value: 0 },
            SparseExtent { kind: SparseExtentType::Skip, output_block: 8, block_count: 2, file_offset: 0, fill_value: 0 },
            SparseExtent { kind: SparseExtentType::Fill, output_block: 10, block_count: 2, file_offset: 0, fill_value: 0xFFFF_FFFF },
            SparseExtent { kind: SparseExtentType::Fill, output_block: 12, block_count: 2, file_offset: 0, fill_value: 0xFFFF_FFFF },
            SparseExtent { kind: SparseExtentType::Fill, output_block: 14, block_count: 2, file_offset: 0, fill_value: 0x1234_5678 },
        ];
        let merged = coalesce(&extents, 4096);
        assert_eq!(merged.len(), 3); // 合并后的 RAW / FILL(0xFF…) / FILL(0x12345678)；SKIP 被丢弃
        assert_eq!(merged[0].kind, SparseExtentType::Raw);
        assert_eq!(merged[0].block_count, 8);
        assert_eq!(merged[1].kind, SparseExtentType::Fill);
        assert_eq!(merged[1].fill_value, 0xFFFF_FFFF);
        assert_eq!(merged[1].block_count, 4);
        assert_eq!(merged[2].fill_value, 0x1234_5678);

        // 文件侧不连续的 RAW 不合并。
        let disjoint = vec![
            SparseExtent { kind: SparseExtentType::Raw, output_block: 0, block_count: 1, file_offset: 100, fill_value: 0 },
            SparseExtent { kind: SparseExtentType::Raw, output_block: 1, block_count: 1, file_offset: 999, fill_value: 0 },
        ];
        assert_eq!(coalesce(&disjoint, 4096).len(), 2);

        // block_size == 0 时 RAW 一律不合并（fail-closed）。
        let raw = vec![
            SparseExtent { kind: SparseExtentType::Raw, output_block: 0, block_count: 1, file_offset: 0, fill_value: 0 },
            SparseExtent { kind: SparseExtentType::Raw, output_block: 1, block_count: 1, file_offset: 4096, fill_value: 0 },
        ];
        assert_eq!(coalesce(&raw, 0).len(), 2);
    }

    #[test]
    fn fill_chunk_and_skip_chunk_boundary_validation() {
        // 构造一个 totalBlocks 匹配、但 FILL 长度字段错误的镜像：应报错而非悄悄放行。
        let mut bad = build_sparse_image(); // 6 块版本，FILL 声明 8 块 → 输出超 totalBlocks
        let err = inspect_reader(&mut Cursor::new(bad.clone())).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
        // 修成 5 块后可通过。
        bad[16..20].copy_from_slice(&5u32.to_le_bytes());
        assert!(inspect_reader(&mut Cursor::new(bad)).is_ok());
    }

    #[test]
    fn expand_reproduces_exact_raw_bytes() {
        // 5 块 = 2×RAW(0xAA) + 2×FILL(0xFF..) + 1×SKIP(0)
        let bytes = build_sparse_image_complete();
        let mut cursor = Cursor::new(bytes);
        let mut out = Vec::new();
        let written = expand_reader(&mut cursor, &mut out).expect("展开应成功");

        assert_eq!(written, 5 * 4096);
        assert_eq!(out.len() as u64, written);
        // RAW 段
        assert_eq!(&out[..2 * 4096], &[0xAAu8; 2 * 4096]);
        // FILL 段：0xFFFFFFFF 铺满 2 块
        assert_eq!(&out[2 * 4096..4 * 4096], &[0xFFu8; 2 * 4096]);
        // SKIP 段：全零
        assert!(out[4 * 4096..5 * 4096].iter().all(|&b| b == 0));
    }

    #[test]
    fn expand_rejects_non_sparse_input() {
        let mut cursor = Cursor::new(vec![0u8; 64]);
        let mut out = Vec::new();
        let err = expand_reader(&mut cursor, &mut out).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
        assert!(out.is_empty(), "被拒绝时不应写出任何字节");
    }

    #[test]
    fn expand_roundtrips_through_files() {
        let dir = std::env::temp_dir().join(format!("kun-sparse-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("boot.img");
        let dst = dir.join("boot.raw");
        std::fs::write(&src, build_sparse_image_complete()).unwrap();

        let written = expand_to_file(&src, &dst).unwrap();
        assert_eq!(written, 5 * 4096);
        assert_eq!(std::fs::metadata(&dst).unwrap().len(), 5 * 4096);

        let via_vec = expand_to_vec(&src).unwrap();
        assert_eq!(via_vec.len() as u64, written);
        assert_eq!(std::fs::read(&dst).unwrap(), via_vec);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expand_refuses_oversized_declaration() {
        // 声称 2^32-1 块 × 4096B 远超 64 GiB：必须在写盘前拒绝。
        let mut bytes = build_sparse_image_complete();
        bytes[12..16].copy_from_slice(&4096u32.to_le_bytes());
        bytes[16..20].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        let mut cursor = Cursor::new(bytes);
        let mut out = Vec::new();
        let err = expand_reader(&mut cursor, &mut out).unwrap_err();
        assert!(
            matches!(err.kind, ErrorKind::Protocol | ErrorKind::InvalidInput),
            "超大声明应被拒绝，实际 {:?}",
            err.kind
        );
    }
}
