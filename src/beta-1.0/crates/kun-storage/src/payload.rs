//! PayloadParser —— 移植自 `src/cpp/storage/PayloadParser.cpp`（Android OTA `payload.bin`，CrAU）。
//!
//! 文件布局：`[24 字节头][manifest(protobuf)][signature][操作数据区]`，
//! 头：`CrAU` + version u64 **大端** / manifest_size u64 BE / metadata_signature_size u32 BE。
//! manifest 里我们只解需要的字段（手写最小 protobuf 读取器，与 C++ 同口径）：
//!   DeltaArchiveManifest.partitions = 13；PartitionUpdate.partition_name = 1、
//!   new_partition_info = 7（PartitionInfo.size = 1）、operations = 8；
//!   InstallOperation.type = 1、data_offset = 2、data_length = 3、dst_extents = 6；
//!   Extent.start_block = 1、num_blocks = 2。
//!
//! 支持 REPLACE(0) / REPLACE_BZ(1) / REPLACE_XZ(8) / REPLACE_ZSTD(14) / ZERO(6) / DISCARD(7)；
//! 增量类操作报 `ErrorKind::Unsupported`，不做半吊子处理。
//!
//! 解压：bzip2 用 `MultiBzDecoder`（兼容拼接流，比单流 BzDecoder 宽松一点，语义等价）；
//! xz 用纯 Rust 的 `lzma-rust2::XzReader`；zstd 用 `zstd::stream::decode_all`。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use kun_core::{Error, Result};

/// 操作块大小（update_engine 固定 4096）。
pub const BLOCK_SIZE: u64 = 4096;

const MAX_MANIFEST_SIZE: u64 = 64 * 1024 * 1024;
const MAX_OPERATION_BYTES: u64 = 512 * 1024 * 1024;
/// 单个分区写入上限（防止畸形 manifest 诱使 set_len 创建超大稀疏文件）。
const MAX_PARTITION_BYTES: u64 = 64 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct PayloadPartitionInfo {
    pub name: String,
    /// new_partition_info.size；缺失时按 extent 推算。
    pub size: u64,
    /// 该分区所有 op 的 data_length 之和。
    pub data_bytes: u64,
    pub operation_count: u32,
}

#[derive(Debug, Clone, Default)]
pub struct PayloadInfo {
    pub file_size: u64,
    pub manifest_size: u64,
    /// 操作数据区起点。
    pub data_offset: u64,
    pub partitions: Vec<PayloadPartitionInfo>,
}

// ── 最小 protobuf 读取器（varint / length-delimited / skip）──────────────────

struct ProtoReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ProtoReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn at_end(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn read_varint(&mut self) -> Option<u64> {
        let mut result: u64 = 0;
        let mut shift = 0u32;
        while self.pos < self.data.len() && shift <= 63 {
            let byte = self.data[self.pos];
            self.pos += 1;
            result |= u64::from(byte & 0x7F) << shift;
            if byte & 0x80 == 0 {
                return Some(result);
            }
            shift += 7;
        }
        None
    }

    fn read_tag(&mut self) -> Option<(u32, u32)> {
        let tag = self.read_varint()?;
        Some(((tag >> 3) as u32, (tag & 0x7) as u32))
    }

    /// 读 length-delimited 字段，返回切片视图（不拷贝）。
    fn read_length_delimited(&mut self) -> Option<&'a [u8]> {
        let length = self.read_varint()? as usize;
        if length > self.data.len().saturating_sub(self.pos) {
            return None;
        }
        let slice = &self.data[self.pos..self.pos + length];
        self.pos += length;
        Some(slice)
    }

    fn skip(&mut self, wire: u32) -> Option<()> {
        match wire {
            0 => {
                self.read_varint()?;
                Some(())
            }
            1 => {
                if self.pos + 8 > self.data.len() {
                    return None;
                }
                self.pos += 8;
                Some(())
            }
            2 => {
                self.read_length_delimited()?;
                Some(())
            }
            5 => {
                if self.pos + 4 > self.data.len() {
                    return None;
                }
                self.pos += 4;
                Some(())
            }
            _ => None,
        }
    }
}

// ── manifest 结构 ────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct ParsedOp {
    type_: i32,
    data_offset: u64,
    data_length: u64,
    /// (start_block, num_blocks)
    extents: Vec<(u64, u64)>,
}

impl Default for ParsedOp {
    fn default() -> Self {
        Self {
            type_: -1,
            data_offset: 0,
            data_length: 0,
            extents: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct ParsedPartition {
    name: String,
    size: u64,
    ops: Vec<ParsedOp>,
}

fn parse_extent(data: &[u8]) -> Result<(u64, u64)> {
    let mut reader = ProtoReader::new(data);
    let mut start_block = 0u64;
    let mut num_blocks = 0u64;
    while !reader.at_end() {
        let (field, wire) = reader
            .read_tag()
            .ok_or_else(|| Error::protocol("payload manifest 里的区间结构损坏。"))?;
        if wire == 0 && field == 1 {
            start_block = reader
                .read_varint()
                .ok_or_else(|| Error::protocol("payload manifest 里的区间结构损坏。"))?;
        } else if wire == 0 && field == 2 {
            num_blocks = reader
                .read_varint()
                .ok_or_else(|| Error::protocol("payload manifest 里的区间结构损坏。"))?;
        } else if reader.skip(wire).is_none() {
            return Err(Error::protocol("payload manifest 里的区间结构损坏。"));
        }
    }
    Ok((start_block, num_blocks))
}

fn parse_operation(data: &[u8]) -> Result<ParsedOp> {
    let mut reader = ProtoReader::new(data);
    let mut op = ParsedOp::default();
    while !reader.at_end() {
        let (field, wire) = reader
            .read_tag()
            .ok_or_else(|| Error::protocol("payload manifest 里的操作结构损坏。"))?;
        if wire == 0 && field == 1 {
            op.type_ = reader
                .read_varint()
                .map(|v| v as i32)
                .ok_or_else(|| Error::protocol("payload manifest 里的操作结构损坏。"))?;
        } else if wire == 0 && field == 2 {
            op.data_offset = reader
                .read_varint()
                .ok_or_else(|| Error::protocol("payload manifest 里的操作结构损坏。"))?;
        } else if wire == 0 && field == 3 {
            op.data_length = reader
                .read_varint()
                .ok_or_else(|| Error::protocol("payload manifest 里的操作结构损坏。"))?;
        } else if wire == 2 && field == 6 {
            let extent_data = reader
                .read_length_delimited()
                .ok_or_else(|| Error::protocol("payload manifest 里的操作结构损坏。"))?;
            op.extents.push(parse_extent(extent_data)?);
        } else if reader.skip(wire).is_none() {
            return Err(Error::protocol("payload manifest 里的操作结构损坏。"));
        }
    }
    Ok(op)
}

fn parse_partition_info_size(data: &[u8]) -> u64 {
    let mut reader = ProtoReader::new(data);
    let mut partition_size = 0u64;
    while !reader.at_end() {
        let Some((field, wire)) = reader.read_tag() else {
            return partition_size;
        };
        if wire == 0 && field == 1 {
            if let Some(value) = reader.read_varint() {
                partition_size = value;
            }
        } else if reader.skip(wire).is_none() {
            return partition_size;
        }
    }
    partition_size
}

fn parse_partition(data: &[u8]) -> Result<ParsedPartition> {
    let mut reader = ProtoReader::new(data);
    let mut partition = ParsedPartition::default();
    while !reader.at_end() {
        let Some((field, wire)) = reader.read_tag() else {
            return Err(Error::protocol("payload manifest 里的分区结构损坏。"));
        };
        if wire == 2 && field == 1 {
            let name_data = reader
                .read_length_delimited()
                .ok_or_else(|| Error::protocol("payload manifest 里的分区结构损坏。"))?;
            partition.name = String::from_utf8_lossy(name_data).into_owned();
        } else if wire == 2 && field == 7 {
            let info_data = reader
                .read_length_delimited()
                .ok_or_else(|| Error::protocol("payload manifest 里的分区结构损坏。"))?;
            partition.size = parse_partition_info_size(info_data);
        } else if wire == 2 && field == 8 {
            let op_data = reader
                .read_length_delimited()
                .ok_or_else(|| Error::protocol("payload manifest 里的分区结构损坏。"))?;
            partition.ops.push(parse_operation(op_data)?);
        } else if reader.skip(wire).is_none() {
            return Err(Error::protocol(
                "payload manifest 字段无法解析（wire 类型异常）。",
            ));
        }
    }
    Ok(partition)
}

fn parse_manifest(manifest: &[u8]) -> Result<Vec<ParsedPartition>> {
    let mut reader = ProtoReader::new(manifest);
    let mut partitions = Vec::new();
    while !reader.at_end() {
        let Some((field, wire)) = reader.read_tag() else {
            return Err(Error::protocol("payload manifest 头部损坏。"));
        };
        if wire == 2 && field == 13 {
            let data = reader
                .read_length_delimited()
                .ok_or_else(|| Error::protocol("payload manifest 头部损坏。"))?;
            let partition = parse_partition(data)?;
            if !partition.name.is_empty() {
                partitions.push(partition);
            }
        } else if reader.skip(wire).is_none() {
            return Err(Error::protocol(
                "payload manifest 字段无法解析（wire 类型异常）。",
            ));
        }
    }
    Ok(partitions)
}

/// 读 CrAU 头 + manifest。成功返回 (manifest, data_offset)。
fn read_header_and_manifest(file: &mut File) -> Result<(Vec<u8>, u64)> {
    let file_size = file
        .metadata()
        .map_err(|e| Error::io(format!("无法读取 payload 文件大小：{e}")))?
        .len();
    if file_size < 24 {
        return Err(Error::protocol("文件太小，不是有效的 payload.bin。"));
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|e| Error::io(format!("payload 定位失败：{e}")))?;
    let mut header = [0u8; 24];
    file.read_exact(&mut header)
        .map_err(|_| Error::io("读取 payload 头失败。"))?;
    if &header[..4] != b"CrAU" {
        return Err(Error::protocol("不是 CrAU 格式的 payload.bin。"));
    }

    let version = u64::from_be_bytes(header[4..12].try_into().unwrap());
    let manifest_size = u64::from_be_bytes(header[12..20].try_into().unwrap());
    if version != 1 && version != 2 {
        return Err(Error::protocol(format!("不支持的 payload 版本: {version}")));
    }
    // v1 头只有 20 字节（CrAU + version u64 + manifest_size u64），manifest 紧跟其后；
    // v2 才有 4 字节 metadata_signature_size（头共 24 字节）。此前 v1 也按 24 偏移读，
    // 导致所有 v1 包整体错位 4 字节。
    let header_len: u64 = if version >= 2 { 24 } else { 20 };
    let mut signature_size = 0u64;
    if version >= 2 {
        signature_size = u32::from_be_bytes(header[20..24].try_into().unwrap()) as u64;
    }
    if manifest_size == 0
        || manifest_size > MAX_MANIFEST_SIZE
        || header_len + manifest_size > file_size
    {
        return Err(Error::protocol(format!(
            "payload manifest 长度异常: {manifest_size}"
        )));
    }

    file.seek(SeekFrom::Start(header_len))
        .map_err(|e| Error::io(format!("payload 定位失败：{e}")))?;
    let mut manifest = vec![0u8; manifest_size as usize];
    file.read_exact(&mut manifest)
        .map_err(|_| Error::io("payload manifest 读取不完整。"))?;
    let data_offset = header_len
        .checked_add(manifest_size)
        .and_then(|v| v.checked_add(signature_size))
        .ok_or_else(|| Error::protocol("payload 数据区偏移溢出"))?;
    if data_offset > file_size {
        return Err(Error::protocol("payload 数据区偏移超出文件大小"));
    }
    Ok((manifest, data_offset))
}

// ── 解压 ─────────────────────────────────────────────────────────────────────

/// 限长读取压缩流，并核对解压结果必须**恰好**等于 expected 字节（防压缩炸弹/截断）。
fn read_decompressed_bounded(
    reader: impl Read,
    expected: u64,
    codec: &str,
) -> Result<Vec<u8>> {
    if expected == 0 || expected > MAX_OPERATION_BYTES {
        return Err(Error::protocol(format!("{codec} 段长度异常: {expected}")));
    }
    let limit = expected
        .checked_add(1)
        .ok_or_else(|| Error::protocol(format!("{codec} 段长度溢出")))?;
    // 初始容量不按 expected 预分配 512MiB，交给读入过程按需增长。
    let mut output = Vec::new();
    reader
        .take(limit)
        .read_to_end(&mut output)
        .map_err(|e| Error::protocol(format!("{codec} 解压失败（{e}）")))?;
    if output.len() as u64 != expected {
        return Err(Error::protocol(format!(
            "{codec} 解压后长度不匹配：期望 {expected} 字节，实际 {} 字节",
            output.len()
        )));
    }
    Ok(output)
}

fn decompress_bz2(input: &[u8], expected: u64) -> Result<Vec<u8>> {
    // MultiBzDecoder：容忍拼接流。
    let decoder = bzip2::read::MultiBzDecoder::new(input);
    read_decompressed_bounded(decoder, expected, "bzip2")
}

fn decompress_xz(input: &[u8], expected: u64) -> Result<Vec<u8>> {
    // lzma-rust2：纯 Rust XZ 解码器；allow_multiple_streams=false 与 liblzma 默认口径一致。
    let decoder = lzma_rust2::XZReader::new(input, false);
    read_decompressed_bounded(decoder, expected, "xz")
}

fn decompress_zstd(input: &[u8], expected: u64) -> Result<Vec<u8>> {
    let decoder = zstd::stream::read::Decoder::new(input)
        .map_err(|e| Error::protocol(format!("zstd 解压初始化失败: {e}")))?;
    read_decompressed_bounded(decoder, expected, "zstd")
}

fn extents_bytes(extents: &[(u64, u64)]) -> Result<u64> {
    let mut total = 0u64;
    for &(_, blocks) in extents {
        let bytes = blocks
            .checked_mul(BLOCK_SIZE)
            .ok_or_else(|| Error::protocol("extent 块数溢出"))?;
        total = total
            .checked_add(bytes)
            .ok_or_else(|| Error::protocol("extent 总长度溢出"))?;
    }
    Ok(total)
}

fn write_across_extents(
    output: &mut File,
    extents: &[(u64, u64)],
    data: &[u8],
    partition: &str,
) -> Result<()> {
    let mut offset = 0usize;
    for &(start_block, num_blocks) in extents {
        let bytes_u64 = num_blocks
            .checked_mul(BLOCK_SIZE)
            .ok_or_else(|| Error::protocol(format!("{partition}: extent 块数溢出")))?;
        let bytes = usize::try_from(bytes_u64)
            .map_err(|_| Error::protocol(format!("{partition}: extent 长度超出平台上限")))?;
        let end = offset
            .checked_add(bytes)
            .ok_or_else(|| Error::protocol(format!("{partition}: extent 偏移溢出")))?;
        let slice = data.get(offset..end).ok_or_else(|| {
            Error::protocol(format!(
                "{partition}: 解出的数据比目标区间短（{} < {end}）",
                data.len()
            ))
        })?;
        let position = start_block
            .checked_mul(BLOCK_SIZE)
            .ok_or_else(|| Error::protocol(format!("{partition}: 起始块偏移溢出")))?;
        output
            .seek(SeekFrom::Start(position))
            .map_err(|_| Error::io(format!("{partition}: 输出文件定位失败。")))?;
        output
            .write_all(slice)
            .map_err(|e| Error::io(format!("{partition}: 写入失败 {e}")))?;
        offset = end;
    }
    if offset != data.len() {
        return Err(Error::protocol(format!(
            "{partition}: 解出的数据比目标区间多出 {} 字节（期望 {offset}，实际 {}）",
            data.len() - offset,
            data.len()
        )));
    }
    Ok(())
}

/// 类型名（日志用）。
pub fn operation_type_name(type_: i32) -> String {
    match type_ {
        0 => "REPLACE".to_string(),
        1 => "REPLACE_BZ".to_string(),
        2 => "MOVE".to_string(),
        3 => "BSDIFF".to_string(),
        4 => "SOURCE_COPY".to_string(),
        5 => "SOURCE_BSDIFF".to_string(),
        6 => "ZERO".to_string(),
        7 => "DISCARD".to_string(),
        8 => "REPLACE_XZ".to_string(),
        9 => "PUFFDIFF".to_string(),
        10 => "BROTLI_BSDIFF".to_string(),
        11 => "ZUCCHINI".to_string(),
        12 => "LZ4DIFF_BSDIFF".to_string(),
        13 => "LZ4DIFF_PUFFDIFF".to_string(),
        14 => "REPLACE_ZSTD".to_string(),
        other => format!("未知({other})"),
    }
}

/// 只看文件头 4 字节是否 "CrAU"（不读整包）。
pub fn is_crau(path: impl AsRef<Path>) -> bool {
    let Ok(mut file) = File::open(path.as_ref()) else {
        return false;
    };
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && &magic == b"CrAU"
}

/// 解析 manifest，列出分区（不提取）。
pub fn inspect(path: impl AsRef<Path>) -> Result<PayloadInfo> {
    let mut file = File::open(path.as_ref())
        .map_err(|e| Error::io(format!("无法打开 payload: {e}")))?;
    let (manifest, data_offset) = read_header_and_manifest(&mut file)?;
    let partitions = parse_manifest(&manifest)?;
    if partitions.is_empty() {
        return Err(Error::protocol("payload manifest 里没有任何分区。"));
    }
    let file_size = file
        .metadata()
        .map_err(|e| Error::io(format!("无法读取 payload 文件大小：{e}")))?
        .len();

    let mut info = PayloadInfo {
        file_size,
        manifest_size: manifest.len() as u64,
        data_offset,
        partitions: Vec::with_capacity(partitions.len()),
    };
    for partition in &partitions {
        let mut entry = PayloadPartitionInfo {
            name: partition.name.clone(),
            operation_count: partition.ops.len() as u32,
            ..PayloadPartitionInfo::default()
        };
        let mut extent_total = 0u64;
        for op in &partition.ops {
            entry.data_bytes = entry.data_bytes.saturating_add(op.data_length);
            if let Some(last) = op.extents.last() {
                if let Some(end) = last
                    .0
                    .checked_add(last.1)
                    .and_then(|blocks| blocks.checked_mul(BLOCK_SIZE))
                {
                    extent_total = extent_total.max(end);
                }
            }
        }
        entry.size = if partition.size > 0 { partition.size } else { extent_total };
        info.partitions.push(entry);
    }
    Ok(info)
}

/// 分区名 → 安全的单层文件名（拒绝路径分隔符/盘符/相对项/控制字符）。
fn sanitize_partition_filename(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err(Error::invalid_input(format!("payload 分区名非法：{name:?}")));
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
        || trimmed.chars().any(|c| c.is_control())
    {
        return Err(Error::invalid_input(format!(
            "payload 分区名含非法字符：{name:?}"
        )));
    }
    Ok(trimmed.to_string())
}

/// 提取分区到 `output_directory/<分区名>.img`。
/// partitions 为空 = 全部；返回实际写出的文件名（相对路径）。
pub fn extract(
    path: impl AsRef<Path>,
    output_directory: impl AsRef<Path>,
    partitions: &[String],
    progress: Option<&dyn Fn(u32, &str)>,
    cancel: Option<&dyn Fn() -> bool>,
) -> Result<Vec<String>> {
    let output_directory = output_directory.as_ref();
    if output_directory.as_os_str().is_empty() {
        return Err(Error::invalid_input("未指定输出目录。"));
    }
    std::fs::create_dir_all(output_directory).map_err(|e| {
        Error::io(format!(
            "无法创建输出目录: {}（{e}）",
            output_directory.display()
        ))
    })?;

    let mut file = File::open(path.as_ref())
        .map_err(|e| Error::io(format!("无法打开 payload: {e}")))?;
    let (manifest, data_offset) = read_header_and_manifest(&mut file)?;
    let all_partitions = parse_manifest(&manifest)?;

    // 先把「请求的分区是否存在」校验完，再挑目标 —— 报错能指名道姓。
    if !partitions.is_empty() {
        for requested in partitions {
            if !all_partitions.iter().any(|p| &p.name == requested) {
                return Err(Error::not_found(format!("payload 里没有分区: {requested}")));
            }
        }
    }
    let targets: Vec<&ParsedPartition> = all_partitions
        .iter()
        .filter(|p| partitions.is_empty() || partitions.iter().any(|q| q == &p.name))
        .collect();
    if targets.is_empty() {
        return Err(Error::not_found("没有匹配的分区可提取。"));
    }

    let total_ops: usize = targets.iter().map(|p| p.ops.len()).sum();
    let mut done_ops = 0usize;
    let mut extracted = Vec::with_capacity(targets.len());

    for partition in targets {
        // 分区名来自不可信 manifest：必须净化后才是单层文件名，防路径穿越写任意文件。
        let safe_name = sanitize_partition_filename(&partition.name)?;
        let output_path = output_directory.join(format!("{safe_name}.img"));
        let mut output = File::create(&output_path).map_err(|e| {
            Error::io(format!("无法创建 {}: {e}", output_path.display()))
        })?;

        let mut partition_size = partition.size;
        if partition_size == 0 {
            for op in &partition.ops {
                for &(start, blocks) in &op.extents {
                    let end = start
                        .checked_add(blocks)
                        .and_then(|v| v.checked_mul(BLOCK_SIZE))
                        .ok_or_else(|| {
                            Error::protocol(format!("{}: 分区大小计算溢出", partition.name))
                        })?;
                    partition_size = partition_size.max(end);
                }
            }
        }
        if partition_size > MAX_PARTITION_BYTES {
            return Err(Error::protocol(format!(
                "{}: 分区大小 {partition_size} 超过上限 {MAX_PARTITION_BYTES}",
                partition.name
            )));
        }
        if partition_size > 0 {
            output.set_len(partition_size).map_err(|e| {
                Error::io(format!("无法调整 {} 大小: {e}", output_path.display()))
            })?;
        }

        for op in &partition.ops {
            if let Some(cancel) = cancel {
                if cancel() {
                    return Err(Error::cancelled());
                }
            }

            let target_bytes = extents_bytes(&op.extents)?;
            if target_bytes > MAX_OPERATION_BYTES {
                return Err(Error::protocol(format!(
                    "{}: 单条操作目标区间 {target_bytes} 超过上限 {MAX_OPERATION_BYTES}",
                    partition.name
                )));
            }
            let label = format!("{} ({})", partition.name, operation_type_name(op.type_));

            match op.type_ {
                6 => {
                    // ZERO —— 显式写零：同一区间可能先被 REPLACE 写过。
                    let zeros = vec![0u8; 1 << 20];
                    for &(start_block, num_blocks) in &op.extents {
                        let position = start_block
                            .checked_mul(BLOCK_SIZE)
                            .ok_or_else(|| Error::protocol(format!("{}: 写零偏移溢出", partition.name)))?;
                        output.seek(SeekFrom::Start(position)).map_err(|_| {
                            Error::io(format!("{}: 输出文件定位失败。", partition.name))
                        })?;
                        let mut remaining = num_blocks
                            .checked_mul(BLOCK_SIZE)
                            .ok_or_else(|| Error::protocol(format!("{}: 写零长度溢出", partition.name)))?;
                        while remaining > 0 {
                            let chunk = remaining.min(zeros.len() as u64) as usize;
                            output.write_all(&zeros[..chunk]).map_err(|e| {
                                Error::io(format!("{}: 写零失败 {e}", partition.name))
                            })?;
                            remaining -= chunk as u64;
                        }
                    }
                }
                7 => {
                    // DISCARD —— 语义就是「可以丢弃」，留洞即可。
                }
                0 => {
                    // REPLACE
                    if op.data_length < target_bytes {
                        return Err(Error::protocol(format!(
                            "{}: 数据长度不足 {} < {}",
                            partition.name, op.data_length, target_bytes
                        )));
                    }
                    let data_offset_abs = data_offset.checked_add(op.data_offset).ok_or_else(|| {
                        Error::protocol(format!("{}: payload 数据偏移溢出", partition.name))
                    })?;
                    file.seek(SeekFrom::Start(data_offset_abs)).map_err(|_| {
                        Error::io(format!("{}: payload 定位失败。", partition.name))
                    })?;
                    let mut data = vec![0u8; target_bytes as usize];
                    file.read_exact(&mut data).map_err(|_| {
                        Error::io(format!("{}: 读取操作数据不完整。", partition.name))
                    })?;
                    write_across_extents(&mut output, &op.extents, &data, &partition.name)?;
                }
                1 | 8 | 14 => {
                    // REPLACE_BZ / REPLACE_XZ / REPLACE_ZSTD
                    if op.data_length == 0 || op.data_length > MAX_OPERATION_BYTES {
                        return Err(Error::protocol(format!(
                            "{}: 压缩段长度异常 {}",
                            partition.name, op.data_length
                        )));
                    }
                    let data_offset_abs = data_offset.checked_add(op.data_offset).ok_or_else(|| {
                        Error::protocol(format!("{}: payload 数据偏移溢出", partition.name))
                    })?;
                    file.seek(SeekFrom::Start(data_offset_abs)).map_err(|_| {
                        Error::io(format!("{}: payload 定位失败。", partition.name))
                    })?;
                    let mut compressed = vec![0u8; op.data_length as usize];
                    file.read_exact(&mut compressed).map_err(|_| {
                        Error::io(format!("{}: 读取压缩段不完整。", partition.name))
                    })?;
                    let data = match op.type_ {
                        1 => decompress_bz2(&compressed, target_bytes)?,
                        8 => decompress_xz(&compressed, target_bytes)?,
                        _ => decompress_zstd(&compressed, target_bytes)?,
                    };
                    if data.is_empty() {
                        return Err(Error::protocol(format!("{}: 解压结果为空。", partition.name)));
                    }
                    write_across_extents(&mut output, &op.extents, &data, &partition.name)?;
                }
                other => {
                    return Err(Error::unsupported(format!(
                        "{}: 该分区是增量包操作 {}，需要旧镜像参与，暂不支持。请使用完整 OTA（full payload）。",
                        partition.name,
                        operation_type_name(other)
                    )));
                }
            }

            done_ops += 1;
            if let Some(progress) = progress {
                progress(
                    if total_ops > 0 { done_ops as u32 * 100 / total_ops as u32 } else { 100 },
                    &format!("已写入 {label}"),
                );
            }
        }

        drop(output);
        extracted.push(format!("{}.img", partition.name));
    }

    if let Some(progress) = progress {
        progress(100, "全部完成");
    }
    Ok(extracted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kun_core::ErrorKind;

    fn push_varint(out: &mut Vec<u8>, mut value: u64) {
        while value >= 0x80 {
            out.push((value as u8 & 0x7F) | 0x80);
            value >>= 7;
        }
        out.push(value as u8);
    }

    fn push_tag(out: &mut Vec<u8>, field: u32, wire: u32) {
        push_varint(out, ((field as u64) << 3) | wire as u64);
    }

    fn push_length_delimited(out: &mut Vec<u8>, field: u32, payload: &[u8]) {
        push_tag(out, field, 2);
        push_varint(out, payload.len() as u64);
        out.extend_from_slice(payload);
    }

    fn extent_message(start_block: u64, num_blocks: u64) -> Vec<u8> {
        let mut out = Vec::new();
        push_tag(&mut out, 1, 0);
        push_varint(&mut out, start_block);
        push_tag(&mut out, 2, 0);
        push_varint(&mut out, num_blocks);
        out
    }

    fn operation_message(type_: u64, data_offset: u64, data_length: u64, extents: Vec<(u64, u64)>) -> Vec<u8> {
        let mut out = Vec::new();
        push_tag(&mut out, 1, 0);
        push_varint(&mut out, type_);
        push_tag(&mut out, 2, 0);
        push_varint(&mut out, data_offset);
        push_tag(&mut out, 3, 0);
        push_varint(&mut out, data_length);
        // 放一个未知字段，验证 skip 逻辑。
        push_length_delimited(&mut out, 9, b"unknown-field");
        for (start, blocks) in extents {
            push_length_delimited(&mut out, 6, &extent_message(start, blocks));
        }
        out
    }

    fn partition_message(name: &str, size: u64, ops: Vec<Vec<u8>>) -> Vec<u8> {
        let mut out = Vec::new();
        push_length_delimited(&mut out, 1, name.as_bytes());
        let mut info = Vec::new();
        push_tag(&mut info, 1, 0);
        push_varint(&mut info, size);
        push_length_delimited(&mut out, 7, &info);
        for op in ops {
            push_length_delimited(&mut out, 8, &op);
        }
        out
    }

    fn build_payload(manifest_partitions: Vec<Vec<u8>>, data: &[u8]) -> Vec<u8> {
        let mut manifest = Vec::new();
        for partition in &manifest_partitions {
            push_length_delimited(&mut manifest, 13, partition);
        }
        let mut payload = Vec::new();
        payload.extend_from_slice(b"CrAU");
        payload.extend_from_slice(&2u64.to_be_bytes()); // version
        payload.extend_from_slice(&(manifest.len() as u64).to_be_bytes());
        payload.extend_from_slice(&0u32.to_be_bytes()); // signature size
        payload.extend_from_slice(&manifest);
        payload.extend_from_slice(data);
        payload
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kun-storage-payload-test-{}-{}",
            std::process::id(),
            tag
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn inspect_minimal_payload_and_errors() {
        let dir = temp_dir("inspect");
        let payload_path = dir.join("payload.bin");

        // 一个分区 system：size=8192，一个 REPLACE op，1 个 extent (0, 2 块)。
        let op = operation_message(0, 0, 8192, vec![(0, 2)]);
        let partition = partition_message("system", 8192, vec![op]);
        let payload = build_payload(vec![partition], &vec![0xABu8; 8192]);
        std::fs::write(&payload_path, &payload).unwrap();

        assert!(is_crau(&payload_path));
        let info = inspect(&payload_path).expect("应解析出分区");
        assert_eq!(info.file_size, payload.len() as u64);
        assert_eq!(info.data_offset, 24 + info.manifest_size);
        assert_eq!(info.partitions.len(), 1);
        assert_eq!(info.partitions[0].name, "system");
        assert_eq!(info.partitions[0].size, 8192);
        assert_eq!(info.partitions[0].operation_count, 1);
        assert_eq!(info.partitions[0].data_bytes, 8192);

        // 错误路径：魔术不对。
        let bad_path = dir.join("bad.bin");
        std::fs::write(&bad_path, b"XXXXrest").unwrap();
        assert!(!is_crau(&bad_path));
        let err = inspect(&bad_path).unwrap_err();
        assert_eq!(err.message, "文件太小，不是有效的 payload.bin。");

        // 错误路径：不存在的文件。
        assert!(inspect(dir.join("missing.bin")).is_err());

        // 错误路径：manifest 非空但没有任何分区。
        let mut manifest = Vec::new();
        push_tag(&mut manifest, 1, 0); // 只放一个未知字段，没有分区
        push_varint(&mut manifest, 0);
        let mut no_partitions = Vec::new();
        no_partitions.extend_from_slice(b"CrAU");
        no_partitions.extend_from_slice(&2u64.to_be_bytes());
        no_partitions.extend_from_slice(&(manifest.len() as u64).to_be_bytes());
        no_partitions.extend_from_slice(&0u32.to_be_bytes());
        no_partitions.extend_from_slice(&manifest);
        let empty_path = dir.join("empty.bin");
        std::fs::write(&empty_path, no_partitions).unwrap();
        let err = inspect(&empty_path).unwrap_err();
        assert_eq!(err.message, "payload manifest 里没有任何分区。");

        // 错误路径：manifest 长度为 0。
        let zero_manifest = build_payload(vec![], &[]);
        let zero_path = dir.join("zero-manifest.bin");
        std::fs::write(&zero_path, zero_manifest).unwrap();
        let err = inspect(&zero_path).unwrap_err();
        assert_eq!(err.message, "payload manifest 长度异常: 0");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn extract_replace_partition_writes_image() {
        let dir = temp_dir("extract");
        let payload_path = dir.join("payload.bin");
        let raw = vec![0x5Au8; 8192];

        let op = operation_message(0, 0, 8192, vec![(0, 2)]);
        let partition = partition_message("system", 8192, vec![op]);
        let payload = build_payload(vec![partition], &raw);
        std::fs::write(&payload_path, &payload).unwrap();

        let out_dir = dir.join("out");
        let progress_calls = std::cell::Cell::new(0u32);
        let extracted = extract(
            &payload_path,
            &out_dir,
            &[],
            Some(&|_percent, _msg| progress_calls.set(progress_calls.get() + 1)),
            None,
        )
        .expect("提取应成功");
        // 每个 op 一次 + 结尾「全部完成」一次。
        assert_eq!(progress_calls.get(), 2);
        assert_eq!(extracted, vec!["system.img".to_string()]);
        let written = std::fs::read(out_dir.join("system.img")).unwrap();
        assert_eq!(written.len(), 8192);
        assert!(written.iter().all(|&b| b == 0x5A));

        // 请求不存在的分区 → NotFound。
        let err = extract(&payload_path, &out_dir, &["vendor".to_string()], None, None).unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn payload_v1_header_is_20_bytes() {
        let dir = temp_dir("v1");
        let payload_path = dir.join("payload.bin");
        let raw = vec![0x11u8; 4096];
        let op = operation_message(0, 0, 4096, vec![(0, 1)]);
        let partition = partition_message("boot", 4096, vec![op]);
        let mut manifest = Vec::new();
        push_length_delimited(&mut manifest, 13, &partition);
        let mut payload = Vec::new();
        payload.extend_from_slice(b"CrAU");
        payload.extend_from_slice(&1u64.to_be_bytes()); // v1：头只有 20 字节
        payload.extend_from_slice(&(manifest.len() as u64).to_be_bytes());
        payload.extend_from_slice(&manifest);
        payload.extend_from_slice(&raw);
        std::fs::write(&payload_path, &payload).unwrap();

        let info = inspect(&payload_path).expect("v1 包应能解析");
        assert_eq!(info.data_offset, 20 + info.manifest_size);
        assert_eq!(info.partitions.len(), 1);
        let out_dir = dir.join("out");
        let extracted = extract(&payload_path, &out_dir, &[], None, None).expect("v1 应能提取");
        assert_eq!(extracted, vec!["boot.img".to_string()]);
        assert_eq!(std::fs::read(out_dir.join("boot.img")).unwrap(), raw);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rejects_partition_names_with_path_traversal() {
        assert!(sanitize_partition_filename("../../etc/passwd").is_err());
        assert!(sanitize_partition_filename("a\\b").is_err());
        assert!(sanitize_partition_filename("C:evil").is_err());
        assert!(sanitize_partition_filename("..").is_err());
        assert_eq!(sanitize_partition_filename(" system_a ").unwrap(), "system_a");

        let dir = temp_dir("traversal");
        let payload_path = dir.join("payload.bin");
        let op = operation_message(0, 0, 4096, vec![(0, 1)]);
        let partition = partition_message("../escape", 4096, vec![op]);
        let payload = build_payload(vec![partition], &vec![0u8; 4096]);
        std::fs::write(&payload_path, &payload).unwrap();
        let err = extract(&payload_path, dir.join("out"), &[], None, None).unwrap_err();
        assert!(err.message.contains("非法"), "实际：{}", err.message);
        assert!(!dir.join("escape.img").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn decompression_length_mismatch_is_rejected() {
        // 压缩数据解出的字节数必须严格等于目标区间长度；多/少都要报错。
        let mut compressed = Vec::new();
        {
            use std::io::Write as _;
            let mut encoder =
                bzip2::write::BzEncoder::new(&mut compressed, bzip2::Compression::fast());
            encoder.write_all(&[0xAB; 8192]).unwrap();
            encoder.finish().unwrap();
        }
        let err = decompress_bz2(&compressed, 4096).unwrap_err();
        assert!(err.message.contains("长度不匹配"), "实际：{}", err.message);
        let ok = decompress_bz2(&compressed, 8192).unwrap();
        assert_eq!(ok, vec![0xAB; 8192]);
        // 目标 0 / 超上限也要拒绝
        assert!(decompress_bz2(&compressed, 0).is_err());
        assert!(decompress_bz2(&compressed, MAX_OPERATION_BYTES + 1).is_err());
    }

    #[test]
    fn unsupported_incremental_op_reports_unsupported() {
        let dir = temp_dir("unsupported");
        let payload_path = dir.join("payload.bin");
        let op = operation_message(5, 0, 4096, vec![(0, 1)]); // SOURCE_BSDIFF
        let partition = partition_message("vendor", 4096, vec![op]);
        let payload = build_payload(vec![partition], &vec![0u8; 4096]);
        std::fs::write(&payload_path, &payload).unwrap();

        let err = extract(&payload_path, dir.join("out"), &[], None, None).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);

        std::fs::remove_dir_all(&dir).ok();
    }
}
