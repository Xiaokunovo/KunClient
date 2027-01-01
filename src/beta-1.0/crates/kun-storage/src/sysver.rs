//! SystemVersionReader —— 移植自 `src/cpp/storage/SystemVersionReader.cpp`。
//!
//! 从扇区读取回调读物理分区 / super 动态分区里的文件：
//!   · EXT4（含 extents / 64bit）直接遍历文件系统读 build.prop；
//!   · EROFS 支持 compact 索引与 inline-packing + LZ4 解压；
//!   · 都没识别出来时退化为全文扫描 `ro.build.version.release=` / `ro.product.brand=`
//!     （vendor 镜像里有整段明文属性块的情况）。
//!
//! 读回调：`&dyn Fn(offset: u64, length: u32) -> Result<Vec<u8>>`（字节流，不关心来源：
//! 本地镜像文件、Firehose 扇区读都行）。回调失败 → 按「读不到」处理并记住错误消息，
//! 最终以 `分区中未识别到 build.prop` 或回调返回的错误结束，不 panic。

use std::collections::BTreeMap;

use kun_core::bytes::{read_le_u16, read_le_u32, read_le_u64};
use kun_core::{Error, ErrorKind, Result};

/// 读回调：返回 offset/length 处的字节；失败返回 Err。
pub type PartitionByteReader<'a> = dyn Fn(u64, u32) -> Result<Vec<u8>> + 'a;

#[derive(Debug, Clone, Default)]
pub struct SystemVersionInfo {
    pub brand: String,
    pub market_name: String,
    pub model: String,
    pub device: String,
    pub project: String,
    pub platform: String,
    pub android_version: String,
    pub system_version: String,
    pub ota_version: String,
    pub security_patch: String,
    pub region: String,
    pub build_date: String,
    pub fingerprint: String,
    pub file_systems: Vec<String>,
    pub properties: BTreeMap<String, String>,
}

impl SystemVersionInfo {
    pub fn is_empty(&self) -> bool {
        self.properties.is_empty()
    }
}

// ── 带长度校验的 Reader ──────────────────────────────────────────────────────

struct Reader<'a> {
    callback: &'a PartitionByteReader<'a>,
    size: u64,
    error: Option<String>,
}

impl<'a> Reader<'a> {
    fn new(callback: &'a PartitionByteReader<'a>, size: u64) -> Self {
        Self { callback, size, error: None }
    }

    fn read(&mut self, offset: u64, length: u32) -> Vec<u8> {
        if length == 0 || offset > self.size || length as u64 > self.size - offset {
            return Vec::new();
        }
        match (self.callback)(offset, length) {
            Ok(bytes) if bytes.len() == length as usize => bytes,
            Ok(bytes) => {
                if self.error.is_none() {
                    self.error = Some(format!(
                        "读取长度不符（期望 {length}，实际 {}）",
                        bytes.len()
                    ));
                }
                Vec::new()
            }
            Err(e) => {
                self.error = Some(e.message);
                Vec::new()
            }
        }
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

fn fixed_text(data: &[u8], at: usize, count: usize) -> String {
    let Some(slice) = data.get(at..at + count) else {
        return String::new();
    };
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_string()
}

// ── EXT4 ────────────────────────────────────────────────────────────────────

struct Ext4Reader<'r, 'a> {
    reader: &'r mut Reader<'a>,
    block_size: u32,
    inode_size: u32,
    inodes_per_group: u32,
    desc_size: u32,
    extents: bool,
    is_64bit: bool,
    valid: bool,
}

impl<'r, 'a> Ext4Reader<'r, 'a> {
    fn new(reader: &'r mut Reader<'a>) -> Self {
        let mut ext4 = Self {
            reader,
            block_size: 0,
            inode_size: 0,
            inodes_per_group: 0,
            desc_size: 32,
            extents: false,
            is_64bit: false,
            valid: false,
        };
        let sb = ext4.reader.read(1024, 256);
        let magic = read_le_u16(&sb, 56).unwrap_or(0);
        let log_block = read_le_u32(&sb, 24).unwrap_or(0);
        let incompat = read_le_u32(&sb, 96).unwrap_or(0);
        let inodes_per_group = read_le_u32(&sb, 40).unwrap_or(0);
        let inode_size = read_le_u16(&sb, 88).unwrap_or(0) as u32;
        if magic != 0xef53 || log_block > 6 || sb.is_empty() {
            return ext4;
        }
        ext4.block_size = 1024u32 << log_block;
        ext4.inode_size = if inode_size != 0 { inode_size } else { 128 };
        ext4.inodes_per_group = inodes_per_group;
        ext4.extents = (incompat & 0x40) != 0;
        ext4.is_64bit = (incompat & 0x80) != 0;
        let desc_size = if ext4.is_64bit {
            read_le_u16(&sb, 254).unwrap_or(0) as u32
        } else {
            0
        };
        ext4.desc_size = desc_size.max(32);
        ext4.valid = ext4.inodes_per_group > 0 && ext4.inode_size >= 128;
        ext4
    }

    fn valid(&self) -> bool {
        self.valid
    }

    fn file(&mut self, path: &str) -> Option<Vec<u8>> {
        let mut inode: u32 = 2;
        for part in path.split('/').filter(|s| !s.is_empty()) {
            let directory = self.inode_data(inode)?;
            inode = find_entry(&directory, part)?;
        }
        self.inode_data(inode)
    }

    fn inode_bytes(&mut self, number: u32) -> Option<Vec<u8>> {
        if number == 0 {
            return None;
        }
        let group = (number - 1) / self.inodes_per_group;
        let index = (number - 1) % self.inodes_per_group;
        let desc_at = (if self.block_size == 1024 { 2 } else { 1 }) as u64 * self.block_size as u64
            + group as u64 * self.desc_size as u64;
        let desc = self.reader.read(desc_at, self.desc_size);
        let table_lo = read_le_u32(&desc, 8).unwrap_or(0) as u64;
        let table_hi = if self.is_64bit && self.desc_size >= 64 {
            read_le_u32(&desc, 40).unwrap_or(0) as u64
        } else {
            0
        };
        let table = table_lo | (table_hi << 32);
        Some(self.reader.read(
            table * self.block_size as u64 + index as u64 * self.inode_size as u64,
            self.inode_size,
        ))
    }

    fn inode_data(&mut self, number: u32) -> Option<Vec<u8>> {
        let inode = self.inode_bytes(number)?;
        let lo = read_le_u32(&inode, 4).unwrap_or(0) as u64;
        let hi = read_le_u32(&inode, 108).unwrap_or(0) as u64;
        let flags = read_le_u32(&inode, 32).unwrap_or(0);
        let size = lo | (hi << 32);
        if size > 64 * 1024 * 1024 {
            return None;
        }
        if size == 0 {
            return Some(Vec::new());
        }
        let blocks: &[u8] = inode.get(40..100)?;
        if self.extents && (flags & 0x80000) != 0 {
            return self.extent_data(blocks, size);
        }
        let mut result: Vec<u8> = Vec::with_capacity(size as usize);
        for index in 0..12 {
            if result.len() as u64 >= size {
                break;
            }
            let block = read_le_u32(blocks, index * 4).unwrap_or(0);
            if block == 0 {
                break;
            }
            let count = (self.block_size as u64).min(size - result.len() as u64) as u32;
            let data = self.reader.read(block as u64 * self.block_size as u64, count);
            if data.len() != count as usize {
                return None;
            }
            result.extend_from_slice(&data);
        }
        if result.len() as u64 == size {
            Some(result)
        } else {
            None
        }
    }

    fn extent_data(&mut self, root: &[u8], size: u64) -> Option<Vec<u8>> {
        let mut result: Vec<u8> = Vec::with_capacity(size as usize);
        if !self.append_extent_node(root, size, &mut result) {
            return None;
        }
        if result.len() as u64 == size {
            Some(result)
        } else {
            None
        }
    }

    fn append_extent_node(&mut self, node: &[u8], maximum: u64, out: &mut Vec<u8>) -> bool {
        self.append_extent_node_at(node, maximum, out, 0)
    }

    fn append_extent_node_at(
        &mut self,
        node: &[u8],
        maximum: u64,
        out: &mut Vec<u8>,
        level: u32,
    ) -> bool {
        // 限制递归深度：自引用/环形的 extent 索引节点不能让栈溢出。
        const MAX_EXTENT_DEPTH: u32 = 8;
        if level > MAX_EXTENT_DEPTH {
            return false;
        }
        let magic = read_le_u16(node, 0).unwrap_or(0);
        let entries = read_le_u16(node, 2).unwrap_or(0);
        let depth = read_le_u16(node, 6).unwrap_or(0);
        if magic != 0xf30a {
            return false;
        }
        if node.len() < 12 + entries as usize * 12 {
            return false;
        }
        for index in 0..entries {
            if out.len() as u64 >= maximum {
                break;
            }
            let at = 12 + index as usize * 12;
            if depth == 0 {
                let length = read_le_u16(node, at + 4).unwrap_or(0);
                let start_hi = read_le_u16(node, at + 6).unwrap_or(0) as u64;
                let start_lo = read_le_u32(node, at + 8).unwrap_or(0) as u64;
                let block = start_lo | (start_hi << 32);
                let blocks = if length > 0x8000 { length - 0x8000 } else { length } as u64;
                for b in 0..blocks {
                    if out.len() as u64 >= maximum {
                        break;
                    }
                    let count = (self.block_size as u64).min(maximum - out.len() as u64) as u32;
                    let Some(offset) = block
                        .checked_add(b)
                        .and_then(|v| v.checked_mul(self.block_size as u64))
                    else {
                        return false;
                    };
                    let data = self.reader.read(offset, count);
                    if data.len() != count as usize {
                        return false;
                    }
                    out.extend_from_slice(&data);
                }
            } else {
                let leaf_lo = read_le_u32(node, at + 4).unwrap_or(0) as u64;
                let leaf_hi = read_le_u16(node, at + 8).unwrap_or(0) as u64;
                let leaf = leaf_lo | (leaf_hi << 32);
                let Some(child_at) = leaf.checked_mul(self.block_size as u64) else {
                    return false;
                };
                let child = self.reader.read(child_at, self.block_size);
                if !self.append_extent_node_at(&child, maximum, out, level + 1) {
                    return false;
                }
            }
        }
        true
    }
}

fn find_entry(data: &[u8], name: &str) -> Option<u32> {
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let inode = read_le_u32(data, pos).unwrap_or(0);
        let rec_len = read_le_u16(data, pos + 4).unwrap_or(0) as usize;
        if rec_len < 8 || pos + rec_len > data.len() {
            break;
        }
        let name_len = *data.get(pos + 6)? as usize;
        if inode != 0
            && name_len > 0
            && pos + 8 + name_len <= data.len()
            && &data[pos + 8..pos + 8 + name_len] == name.as_bytes()
        {
            return Some(inode);
        }
        pos += rec_len;
    }
    None
}

// ── EROFS ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default)]
struct CompactEntry {
    /// -1 = 无效。
    e_type: i32,
    // 与 C++ 同口径保留：当前调用方只用 e_type / next_pack_offset，
    // 其余字段为 inline-packing 后续分析用途。
    #[allow(dead_code)]
    cluster_offset: i32,
    #[allow(dead_code)]
    physical_block: i64,
    next_pack_offset: u64,
}

fn decode_compact_bits(low_bits: i32, data: &[u8], bit_position: i32) -> (i32, i32) {
    let byte_offset = (bit_position / 8) as usize;
    let bit_offset = (bit_position & 7) as u32;
    let mut value: u32 = 0;
    for index in 0..4 {
        if byte_offset + index < data.len() {
            value |= (data[byte_offset + index] as u32) << (index * 8);
        }
    }
    value >>= bit_offset;
    let mask = if low_bits == 32 {
        u32::MAX
    } else {
        (1u32 << low_bits) - 1
    };
    ((value & mask) as i32, ((value >> low_bits) & 3) as i32)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn lz4_decompress(
    source: &[u8],
    source_at: usize,
    source_length: usize,
    target: &mut Vec<u8>,
    target_at: usize,
    target_length: usize,
) -> i64 {
    let mut s = source_at;
    let mut d = target_at;
    let s_end = source_at + source_length;
    let d_end = target_at + target_length;
    while s < s_end && d < d_end {
        let token = source[s];
        s += 1;
        let mut literal = (token >> 4) as usize;
        let mut match_len = (token & 15) as usize;
        if literal == 15 {
            while s < s_end {
                let v = source[s];
                s += 1;
                literal += v as usize;
                if v != 255 {
                    break;
                }
            }
        }
        if s + literal > s_end || d + literal > d_end {
            return (d - target_at) as i64;
        }
        target[d..d + literal].copy_from_slice(&source[s..s + literal]);
        s += literal;
        d += literal;
        if s + 2 > s_end {
            break;
        }
        let distance = (source[s] as usize) | ((source[s + 1] as usize) << 8);
        s += 2;
        if distance == 0 || (d as i64 - distance as i64) < target_at as i64 {
            return -1;
        }
        match_len += 4;
        if match_len == 19 {
            while s < s_end {
                let v = source[s];
                s += 1;
                match_len += v as usize;
                if v != 255 {
                    break;
                }
            }
        }
        let count = match_len.min(d_end - d);
        for i in 0..count {
            let from = d - distance + i;
            target[d + i] = target[from];
        }
        d += count;
    }
    (d - target_at) as i64
}

struct ErofsReader<'r, 'a> {
    reader: &'r mut Reader<'a>,
    block_size: u32,
    meta: u32,
    root: u16,
    bits: u32,
    zero_padding: bool,
    valid: bool,
}

impl<'r, 'a> ErofsReader<'r, 'a> {
    fn new(reader: &'r mut Reader<'a>) -> Self {
        let mut erofs = Self {
            reader,
            block_size: 0,
            meta: 0,
            root: 0,
            bits: 0,
            zero_padding: false,
            valid: false,
        };
        let sb = erofs.reader.read(1024, 128);
        let magic = read_le_u32(&sb, 0).unwrap_or(0);
        if magic != 0xe0f5e1e2 || sb.len() < 81 {
            return erofs;
        }
        erofs.bits = sb[12] as u32;
        if erofs.bits < 9 || erofs.bits > 16 {
            return erofs;
        }
        erofs.block_size = 1 << erofs.bits;
        erofs.root = read_le_u16(&sb, 14).unwrap_or(0);
        erofs.meta = read_le_u32(&sb, 40).unwrap_or(0);
        let incompat = read_le_u32(&sb, 80).unwrap_or(0);
        erofs.zero_padding = (incompat & 1) != 0;
        erofs.valid = true;
        erofs
    }

    fn valid(&self) -> bool {
        self.valid
    }

    fn file(&mut self, path: &str) -> Option<Vec<u8>> {
        let mut nid = self.root as u64;
        for part in path.split('/').filter(|s| !s.is_empty()) {
            let directory = self.nid_data(nid)?;
            nid = self.find_entry(&directory, part)?;
        }
        self.nid_data(nid)
    }

    fn nid_inode_at(&self, nid: u64) -> u64 {
        self.meta as u64 * self.block_size as u64 + nid * 32
    }

    fn nid_data(&mut self, nid: u64) -> Option<Vec<u8>> {
        let at = self.nid_inode_at(nid);
        let hdr = self.reader.read(at, 64);
        if hdr.len() != 64 {
            return None;
        }
        let format = read_le_u16(&hdr, 0)?;
        let xattrs = read_le_u16(&hdr, 2).unwrap_or(0);
        let raw_block = read_le_u32(&hdr, 16).unwrap_or(0) as u64;
        let extended = (format & 1) != 0;
        let layout = (format >> 1) & 7;
        let size = if extended {
            read_le_u64(&hdr, 8).unwrap_or(0)
        } else {
            read_le_u32(&hdr, 8).unwrap_or(0) as u64
        };
        if size > 64 * 1024 * 1024 {
            return None;
        }
        if size == 0 {
            return Some(Vec::new());
        }
        let inode_size = if extended { 64u64 } else { 32 };
        let xattr_size = if xattrs != 0 { 12 + (xattrs as u64 - 1) * 4 } else { 0 };
        let inline_at = at + inode_size + xattr_size;
        if layout == 0 || layout == 4 {
            let data = self.reader.read(raw_block * self.block_size as u64, size as u32);
            return Some(data);
        }
        if layout == 2 {
            let tail = (size % self.block_size as u64) as u32;
            let block_bytes = size - tail as u64;
            let mut result = if block_bytes > 0 {
                self.reader.read(raw_block * self.block_size as u64, block_bytes as u32)
            } else {
                Vec::new()
            };
            if tail > 0 {
                result.extend_from_slice(&self.reader.read(inline_at, tail));
            }
            return if result.len() as u64 == size { Some(result) } else { None };
        }
        if layout != 1 && layout != 3 {
            return None;
        }
        // Small build.prop files commonly use EROFS inline tail packing.
        let map = self.reader.read(inline_at, 8);
        let inline_size = read_le_u16(&map, 2).unwrap_or(0);
        let advise = read_le_u16(&map, 4).unwrap_or(0);
        if map.len() < 8 || inline_size == 0 {
            return None;
        }
        let cluster_bits = self.bits + (map[7] & 15) as u32;
        let indexes = (inline_at + 15) & !7;
        let total_indexes = ((size + (1u64 << cluster_bits) - 1) >> cluster_bits) as i32;
        let mut inline_data = indexes + total_indexes as u64 * 8;
        let mut tail_type: i32 = 1;
        if layout == 3 {
            let tail = self.compact_entry(
                indexes,
                (total_indexes - 1).max(0),
                total_indexes,
                cluster_bits,
                (advise & 1) != 0,
                (advise & 10) != 0,
            );
            if tail.e_type < 0 || tail.next_pack_offset == 0 {
                return None;
            }
            inline_data = tail.next_pack_offset;
            tail_type = tail.e_type;
        }
        let compressed = self.reader.read(inline_data, inline_size as u32);
        let mut output = vec![0u8; size as usize];
        let output_len = output.len();
        if tail_type == 0 && compressed.len() >= output_len {
            output.copy_from_slice(&compressed[..output_len]);
            return Some(output);
        }
        let mut source_offset = 0usize;
        if self.zero_padding {
            while source_offset < compressed.len() && compressed[source_offset] == 0 {
                source_offset += 1;
            }
        }
        if source_offset < compressed.len() {
            let written = lz4_decompress(
                &compressed,
                source_offset,
                compressed.len() - source_offset,
                &mut output,
                0,
                output_len,
            );
            if written >= output_len as i64 {
                return Some(output);
            }
        }
        // 解压失败/输出不足时绝不能把压缩字节当明文返回（会产生看似成功实则损坏的 build.prop）。
        None
    }

    fn compact_entry(
        &mut self,
        base: u64,
        logical_cluster: i32,
        total: i32,
        cluster_bits: u32,
        compacted2_byte: bool,
        big_cluster: bool,
    ) -> CompactEntry {
        let initial4_byte = (((32u64 - (base % 32)) / 4) & 7) as i32;
        let mut compacted2_byte_count = 0i32;
        if compacted2_byte && initial4_byte < total {
            compacted2_byte_count = (total - initial4_byte) / 16 * 16;
        }
        let mut position = base;
        let mut shift: u32 = 2;
        let mut adjusted = logical_cluster as i64;
        if adjusted >= initial4_byte as i64 {
            position += initial4_byte as u64 * 4;
            adjusted -= initial4_byte as i64;
            if adjusted < compacted2_byte_count as i64 {
                shift = 1;
            } else {
                position += compacted2_byte_count as u64 * 2;
                adjusted -= compacted2_byte_count as i64;
            }
        }
        position += adjusted as u64 * (1u64 << shift);
        let block_shift = shift;
        let count: i32 = if (1 << block_shift) == 4 && cluster_bits <= 14 {
            2
        } else if (1 << block_shift) == 2 && cluster_bits <= 12 {
            16
        } else {
            0
        };
        if count == 0 {
            return CompactEntry::default();
        }
        let pack_size = (count << block_shift) as i32;
        let bytes_in_pack = (position & (pack_size as u64 - 1)) as i32;
        let pack_start = position - bytes_in_pack as u64;
        let item = (bytes_in_pack as u32 >> block_shift) as i32;
        let pack = self.reader.read(pack_start, pack_size as u32);
        if pack.len() != pack_size as usize {
            return CompactEntry::default();
        }
        let low_bits = cluster_bits.max(12) as i32;
        let encoded_bits = (pack_size - 4) * 8 / count;
        let (low, entry_type) = decode_compact_bits(low_bits, &pack, encoded_bits * item);
        if entry_type == 2 {
            return CompactEntry {
                e_type: entry_type,
                cluster_offset: (1u32 << cluster_bits) as i32,
                physical_block: -1,
                next_pack_offset: pack_start + pack_size as u64,
            };
        }
        let mut blocks: i32 = if big_cluster { 0 } else { 1 };
        let mut cursor = item;
        while cursor > 0 {
            cursor -= 1;
            let (previous_low, previous_type) =
                decode_compact_bits(low_bits, &pack, encoded_bits * cursor);
            if previous_type == 2 {
                if big_cluster && (previous_low & 2048) != 0 {
                    cursor -= 1;
                    blocks += previous_low & !2048;
                } else if big_cluster {
                    if previous_low <= 1 {
                        break;
                    }
                    cursor -= previous_low - 2;
                } else if previous_low > 0 {
                    // 与 C++ 一致；补上非零保护，避免死循环。
                    cursor -= previous_low;
                }
            }
            // 两种编码对「一个 block」的判定不同：普通簇看游标是否还在包里，
            // big cluster 看前一个簇类型是不是 2。合并成一个条件，避免两段一样的分支。
            if (!big_cluster && cursor >= 0) || (big_cluster && previous_type != 2) {
                blocks += 1;
            }
        }
        let first_block = read_le_u32(&pack, pack_size as usize - 4).unwrap_or(0);
        CompactEntry {
            e_type: entry_type,
            cluster_offset: low,
            physical_block: first_block as i64 + blocks as i64,
            next_pack_offset: pack_start + pack_size as u64,
        }
    }

    fn find_entry(&self, data: &[u8], name: &str) -> Option<u64> {
        let block_size = self.block_size as usize;
        let mut pos = 0usize;
        while pos < data.len() {
            let start = pos / block_size * block_size;
            let end = (start + block_size).min(data.len());
            if start + 12 > end {
                break;
            }
            let first_name = read_le_u16(data, start + 8).unwrap_or(0) as usize;
            if first_name < 12 || start + first_name > end {
                pos = end;
                continue;
            }
            let count = first_name / 12;
            for i in 0..count {
                let dirent = start + i * 12;
                let nid = read_le_u64(data, dirent).unwrap_or(0);
                let name_at = read_le_u16(data, dirent + 8).unwrap_or(0) as usize;
                let next_at = if i + 1 < count {
                    read_le_u16(data, start + (i + 1) * 12 + 8).unwrap_or(0) as usize
                } else {
                    end - start
                };
                if name_at > next_at || start + next_at > end {
                    continue;
                }
                let mut entry_name = &data[start + name_at..start + next_at];
                while entry_name.last() == Some(&0) {
                    entry_name = &entry_name[..entry_name.len() - 1];
                }
                if entry_name == name.as_bytes() {
                    return Some(nid);
                }
            }
            pos = end;
        }
        None
    }
}

// ── 属性解析 ─────────────────────────────────────────────────────────────────

fn parse_props(bytes: &[u8]) -> BTreeMap<String, String> {
    let mut props = BTreeMap::new();
    for raw_line in bytes.split(|&b| b == b'\n') {
        // 与 Qt trimmed() 等价（ASCII 空白）。
        let trimmed = trim_ascii(raw_line);
        if trimmed.is_empty() || trimmed[0] == b'#' {
            continue;
        }
        let Some(equals) = trimmed.iter().position(|&b| b == b'=') else {
            continue;
        };
        if equals == 0 {
            continue;
        }
        let key = trim_ascii(&trimmed[..equals]);
        let value = trim_ascii(&trimmed[equals + 1..]);
        let key = String::from_utf8_lossy(key).trim().to_lowercase();
        let value = String::from_utf8_lossy(value).trim().to_string();
        props.insert(key, value);
    }
    props
}

fn trim_ascii(bytes: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = bytes.len();
    while start < end && matches!(bytes[start], b' ' | b'\t' | b'\r' | b'\n') {
        start += 1;
    }
    while end > start && matches!(bytes[end - 1], b' ' | b'\t' | b'\r' | b'\n') {
        end -= 1;
    }
    &bytes[start..end]
}

fn read_properties(
    reader: &mut Reader<'_>,
    file_system: &mut Option<String>,
) -> BTreeMap<String, String> {
    const PATHS: &[&str] = &[
        "build.prop",
        "etc/build.prop",
        "system/build.prop",
        "system/etc/build.prop",
    ];
    let ext_magic = reader.read(1080, 2);
    if read_le_u16(&ext_magic, 0) == Some(0xef53) {
        let mut ext4 = Ext4Reader::new(&mut *reader);
        if ext4.valid() {
            for path in PATHS {
                if let Some(data) = ext4.file(path) {
                    if !data.is_empty() {
                        *file_system = Some("EXT4".to_string());
                        return parse_props(&data);
                    }
                }
            }
        }
        // EXT4 识别失败则继续看 EROFS（与 C++ 一致）。
    }
    let ero_magic = reader.read(1024, 4);
    if read_le_u32(&ero_magic, 0) == Some(0xe0f5e1e2) {
        let mut erofs = ErofsReader::new(&mut *reader);
        if erofs.valid() {
            for path in PATHS {
                if let Some(data) = erofs.file(path) {
                    if !data.is_empty() {
                        *file_system = Some("EROFS".to_string());
                        return parse_props(&data);
                    }
                }
            }
        }
    }
    // Vendor images sometimes store a plain property block outside a mounted FS.
    // 一次读满前 4 MiB 再搜索，避免属性键恰好跨 1 MiB 分块边界时漏检。
    let scan_bytes = reader.size().min(4 * 1024 * 1024);
    if scan_bytes > 0 {
        let chunk = reader.read(0, scan_bytes as u32);
        if contains_subslice(&chunk, b"ro.build.version.release=")
            || contains_subslice(&chunk, b"ro.product.brand=")
        {
            *file_system = Some("RAW".to_string());
            return parse_props(&chunk);
        }
    }
    BTreeMap::new()
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn prop(props: &BTreeMap<String, String>, keys: &[&str]) -> String {
    for key in keys {
        if let Some(value) = props.get(*key) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

fn fill(out: &mut SystemVersionInfo) {
    let p = &out.properties;
    out.brand = prop(p, &["ro.product.brand", "ro.product.odm.brand", "ro.product.vendor.brand"]);
    out.market_name = prop(p, &[
        "ro.vendor.oplus.market.enname",
        "ro.vendor.oplus.market.name",
        "ro.config.marketing_name",
    ]);
    out.model = prop(p, &["ro.product.model", "ro.product.odm.model", "ro.product.vendor.model"]);
    out.device = prop(p, &[
        "ro.product.device",
        "ro.product.odm.device",
        "ro.vendor.product.device.oem",
    ]);
    out.project = prop(p, &["ro.separate.soft", "ro.vendor.product.oem"]);
    out.platform = prop(p, &["ro.board.platform", "ro.product.oplus.cpuinfo"]);
    out.android_version = prop(p, &[
        "ro.build.version.release",
        "ro.product.build.version.release",
        "ro.build.version.release_or_codename",
    ]);
    out.system_version = prop(p, &[
        "ro.build.display.id.show",
        "ro.build.display.id",
        "ro.build.version.oplusrom",
        "ro.build.version.oplusrom.display",
    ]);
    out.ota_version = prop(p, &["ro.build.version.ota", "ro.build.display.ota"]);
    out.security_patch = prop(p, &[
        "ro.build.version.security_patch",
        "ro.vendor.build.security_patch",
    ]);
    out.region = prop(p, &[
        "ro.vendor.oplus.regionmark",
        "ro.oplus.image.system_ext.area",
    ]);
    out.build_date = prop(p, &[
        "ro.build.date",
        "ro.product.build.date",
        "ro.system.build.date",
    ]);
    out.fingerprint = prop(p, &[
        "ro.build.fingerprint",
        "ro.product.build.fingerprint",
        "ro.system.build.fingerprint",
        "ro.vendor.build.fingerprint",
    ]);
}

// ── super（LP 元数据 + 动态分区逻辑咉射）────────────────────────────────────

#[derive(Debug, Clone, Copy, Default)]
struct LpExtent {
    sectors: u64,
    physical_sector: u64,
    extent_type: u32,
}

#[derive(Debug, Clone, Default)]
struct LpPart {
    name: String,
    extents: Vec<LpExtent>,
    sectors: u64,
}

fn parse_lp(super_reader: &mut Reader<'_>) -> Vec<LpPart> {
    let geometry = super_reader.read(4096, 4096);
    let gm = read_le_u32(&geometry, 0).unwrap_or(0);
    let max_meta = read_le_u32(&geometry, 40).unwrap_or(0);
    if gm != 0x616c4467
        || !(128..=4 * 1024 * 1024).contains(&max_meta)
    {
        return Vec::new();
    }
    let meta = super_reader.read(12288, max_meta);
    let mm = read_le_u32(&meta, 0).unwrap_or(0);
    let header = read_le_u32(&meta, 8).unwrap_or(0) as usize;
    if mm != 0x414c5030 || header < 128 || header > meta.len() {
        return Vec::new();
    }
    let po = read_le_u32(&meta, 80).unwrap_or(0) as usize;
    let pn = read_le_u32(&meta, 84).unwrap_or(0) as usize;
    let ps = read_le_u32(&meta, 88).unwrap_or(0) as usize;
    let eo = read_le_u32(&meta, 92).unwrap_or(0) as usize;
    let en = read_le_u32(&meta, 96).unwrap_or(0) as usize;
    let es = read_le_u32(&meta, 100).unwrap_or(0) as usize;
    if ps < 52 || es < 24 {
        return Vec::new();
    }
    // 先按表描述符校验范围（offset/count/entry_size 全部来自不可信磁盘数据）：
    // 不校验就 `Vec::with_capacity(en)` 会被伪造的 en=0xFFFFFFFF 直接打爆内存。
    let Some(extents_end) = en
        .checked_mul(es)
        .and_then(|v| v.checked_add(eo))
        .and_then(|v| v.checked_add(header))
    else {
        return Vec::new();
    };
    if extents_end > meta.len() {
        return Vec::new();
    }
    let Some(parts_end) = pn
        .checked_mul(ps)
        .and_then(|v| v.checked_add(po))
        .and_then(|v| v.checked_add(header))
    else {
        return Vec::new();
    };
    if parts_end > meta.len() {
        return Vec::new();
    }

    let mut all: Vec<LpExtent> = Vec::with_capacity(en);
    for i in 0..en {
        let at = header + eo + i * es;
        let sectors = read_le_u64(&meta, at).unwrap_or(0);
        let extent_type = read_le_u32(&meta, at + 8).unwrap_or(0);
        // target_data：扇区号（8 字节 @+12）；target_source 恒为 0，读出来仅跳过。
        let physical_sector = read_le_u64(&meta, at + 12).unwrap_or(0);
        let _ = read_le_u32(&meta, at + 20);
        all.push(LpExtent { sectors, physical_sector, extent_type });
    }

    let mut parts = Vec::new();
    for i in 0..pn {
        let at = header + po + i * ps;
        if at + 52 > meta.len() {
            return Vec::new();
        }
        let first = read_le_u32(&meta, at + 40).unwrap_or(0) as usize;
        let count = read_le_u32(&meta, at + 44).unwrap_or(0) as usize;
        if first.checked_add(count).is_none_or(|end| end > all.len()) {
            return Vec::new();
        }
        let mut part = LpPart {
            name: fixed_text(&meta, at, 36),
            ..LpPart::default()
        };
        for x in 0..count {
            part.extents.push(all[first + x]);
            part.sectors = part.sectors.saturating_add(all[first + x].sectors);
        }
        if part.sectors > 0 {
            parts.push(part);
        }
    }
    parts
}

fn base_name(name: &str) -> String {
    let lower = name.to_lowercase();
    lower
        .strip_suffix("_a")
        .or_else(|| lower.strip_suffix("_b"))
        .map(|s| s.to_string())
        .unwrap_or(lower)
}

fn merge_info(target: &mut SystemVersionInfo, one: SystemVersionInfo) {
    for (key, value) in one.properties {
        target.properties.entry(key).or_insert(value);
    }
    for fs in one.file_systems {
        if !target.file_systems.contains(&fs) {
            target.file_systems.push(fs);
        }
    }
}

/// 读物理分区（offset/length 字节流回调）。
pub fn read_physical(
    reader: &PartitionByteReader<'_>,
    partition_bytes: u64,
) -> Result<SystemVersionInfo> {
    let mut stream = Reader::new(reader, partition_bytes);
    let mut file_system = None;
    let props = read_properties(&mut stream, &mut file_system);
    if props.is_empty() {
        let message = stream
            .error()
            .map(|s| s.to_string())
            .unwrap_or_else(|| "分区中未识别到 build.prop".to_string());
        return Err(Error::not_found(message));
    }
    let mut result = SystemVersionInfo::default();
    merge_info(
        &mut result,
        SystemVersionInfo {
            file_systems: file_system.into_iter().collect(),
            properties: props,
            ..SystemVersionInfo::default()
        },
    );
    fill(&mut result);
    Ok(result)
}

/// 读 super 动态分区：先解析 LP 元数据，再按分区优先级逐个读 build.prop。
pub fn read_super(
    reader: &PartitionByteReader<'_>,
    super_bytes: u64,
    status: Option<&dyn Fn(&str)>,
) -> Result<SystemVersionInfo> {
    let mut super_reader = Reader::new(reader, super_bytes);
    let parts = parse_lp(&mut super_reader);
    if parts.is_empty() {
        return Err(Error::protocol("super 动态分区元数据解析失败"));
    }

    const PRIORITY: &[&str] = &[
        "my_manifest",
        "odm",
        "my_product",
        "vendor",
        "product",
        "system_ext",
        "system",
    ];
    let mut result = SystemVersionInfo::default();
    for wanted in PRIORITY {
        for part in &parts {
            if base_name(&part.name) != *wanted {
                continue;
            }
            if let Some(status) = status {
                status(&format!("解析 {} 版本信息…", part.name));
            }
            let Some(logical_size) = part.sectors.checked_mul(512) else {
                continue;
            };
            // 逻辑分区读回调：把 extent 映射到绝对扇区偏移。
            let logical = |offset: u64, length: u32| -> Result<Vec<u8>> {
                let mut out: Vec<u8> = Vec::with_capacity(length as usize);
                let mut logical_pos = 0u64;
                let mut current = offset;
                let mut remaining = length as u64;
                for extent in &part.extents {
                    let extent_bytes = extent
                        .sectors
                        .checked_mul(512)
                        .ok_or_else(|| Error::protocol("extent 扇区数溢出"))?;
                    let extent_end = logical_pos
                        .checked_add(extent_bytes)
                        .ok_or_else(|| Error::protocol("extent 逻辑偏移溢出"))?;
                    if current >= extent_end {
                        logical_pos = extent_end;
                        continue;
                    }
                    let within = current - logical_pos;
                    let take = remaining.min(extent_bytes - within) as u32;
                    if extent.extent_type == 1 {
                        out.extend(std::iter::repeat(0u8).take(take as usize));
                    } else if extent.extent_type == 0 {
                        let physical = extent
                            .physical_sector
                            .checked_mul(512)
                            .and_then(|v| v.checked_add(within))
                            .ok_or_else(|| Error::protocol("extent 物理偏移溢出"))?;
                        let data = reader(physical, take).map_err(|e| Error::io(e.message))?;
                        out.extend_from_slice(&data);
                    } else {
                        return Err(Error::protocol(format!(
                            "未知 extent 类型 {}",
                            extent.extent_type
                        )));
                    }
                    current += take as u64;
                    remaining -= take as u64;
                    logical_pos = extent_end;
                    if remaining == 0 {
                        break;
                    }
                }
                if remaining != 0 {
                    return Err(Error::not_found("动态分区映射不完整"));
                }
                Ok(out)
            };
            if let Ok(one) = read_physical(&logical, logical_size) {
                merge_info(&mut result, one);
            }
        }
    }
    if result.properties.is_empty() {
        return Err(Error::new(
            ErrorKind::NotFound,
            "动态分区中未读取到 build.prop",
        ));
    }
    fill(&mut result);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counter_callback<'a>(data: &'a [u8]) -> impl Fn(u64, u32) -> Result<Vec<u8>> + 'a {
        move |offset: u64, length: u32| {
            let start = offset as usize;
            let end = start + length as usize;
            if end > data.len() {
                return Err(Error::io("越界"));
            }
            Ok(data[start..end].to_vec())
        }
    }

    #[test]
    fn reads_props_from_raw_block() {
        let mut image = vec![0u8; 2 * 1024 * 1024];
        let props = b"ro.product.brand=acme\nro.build.version.release=14\nro.product.model=kuns1\n";
        // 前面补一个换行：真实 build.prop 按 \n 分行，属性行前必有行首。
        image[4095] = b'\n';
        image[4096..4096 + props.len()].copy_from_slice(props);

        let callback = counter_callback(&image);
        let info = read_physical(&callback, image.len() as u64).expect("应读到属性");
        assert_eq!(info.brand, "acme");
        assert_eq!(info.android_version, "14");
        assert_eq!(info.model, "kuns1");
        assert_eq!(info.file_systems, vec!["RAW".to_string()]);
        assert!(!info.is_empty());
    }

    #[test]
    fn physical_read_failure_surfaces_error() {
        let callback = |_offset: u64, _length: u32| -> Result<Vec<u8>> {
            Err(Error::io("设备读取失败"))
        };
        let err = read_physical(&callback, 1024 * 1024).unwrap_err();
        assert_eq!(err.message, "设备读取失败");
    }

    #[test]
    fn read_super_with_garbage_fails() {
        let image = vec![0u8; 16384];
        let callback = counter_callback(&image);
        let err = read_super(&callback, image.len() as u64, None).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
        assert_eq!(err.message, "super 动态分区元数据解析失败");
    }

    #[test]
    fn read_super_with_raw_partition_inside() {
        // 构造一个最小 LP 布局：super[12288..] = LP 元数据，
        // system extent → 一个含 build.prop 明文的 RAW 区域。
        // LP 元数据读取布局：geometry @4096；system 分区数据区在 super 镜像内。
        let mut super_image = vec![0u8; 256 * 1024];

        // geometry @4096：magic + max metadata size @40
        let mut geometry = vec![0u8; 4096];
        geometry[0..4].copy_from_slice(&0x616c4467u32.to_le_bytes());
        geometry[40..44].copy_from_slice(&512u32.to_le_bytes()); // lp_metadata_max_size
        super_image[4096..8192].copy_from_slice(&geometry);

        // LP header @12288
        let mut header = vec![0u8; 128];
        header[0..4].copy_from_slice(&0x414c5030u32.to_le_bytes());
        header[8..12].copy_from_slice(&128u32.to_le_bytes());
        header[80..84].copy_from_slice(&0u32.to_le_bytes()); // partitions offset
        header[84..88].copy_from_slice(&1u32.to_le_bytes()); // partitions count
        header[88..92].copy_from_slice(&52u32.to_le_bytes()); // partition entry size
        header[92..96].copy_from_slice(&52u32.to_le_bytes()); // extents offset
        header[96..100].copy_from_slice(&1u32.to_le_bytes()); // extents count
        header[100..104].copy_from_slice(&24u32.to_le_bytes()); // extent entry size
        super_image[12288..12288 + 128].copy_from_slice(&header);

        // tables @12288+128
        let tables_at = 12288 + 128;
        let name = b"system";
        super_image[tables_at..tables_at + name.len()].copy_from_slice(name);
        super_image[tables_at + 40..tables_at + 44].copy_from_slice(&0u32.to_le_bytes()); // first extent
        super_image[tables_at + 44..tables_at + 48].copy_from_slice(&1u32.to_le_bytes()); // extent count
        // extent @tables_at+52：sectors=16（8192 字节），type=0，target_data=64（=32768 字节）
        let extent_at = tables_at + 52;
        super_image[extent_at..extent_at + 8].copy_from_slice(&16u64.to_le_bytes());
        super_image[extent_at + 8..extent_at + 12].copy_from_slice(&0u32.to_le_bytes());
        super_image[extent_at + 12..extent_at + 20].copy_from_slice(&64u64.to_le_bytes());
        // super 镜像的 target_data 是扇区号：64 * 512 = 32768。
        let props = b"ro.product.brand=superbrand\nro.build.version.release=15\n";
        let data_at = 64 * 512usize;
        super_image[data_at..data_at + props.len()].copy_from_slice(props);

        let callback = counter_callback(&super_image);
        let info = read_super(&callback, super_image.len() as u64, None).expect("应读到 super 分区");
        assert_eq!(info.brand, "superbrand");
        assert_eq!(info.android_version, "15");
    }
}
