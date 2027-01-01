//! 镜像文件系统浏览器：只读遍历 **EXT4 / EROFS** 镜像（如 system.img / vendor.img / super 里的分区）。
//!
//! 与 `sysver.rs`（只找 build.prop）不同，这里提供通用的：
//!   · [`ImageFs::list_dir`] —— 列出目录项（名字 / 是否目录 / 大小）；
//!   · [`ImageFs::read_file`] —— 读出任意文件内容；
//!   · [`ImageFs::kind`] —— 识别出的文件系统类型。
//!
//! 两种文件系统都支持到「日常能看」的程度：
//!   · EXT4：extents（含 1 级索引）与经典 12 直接块 + 单/双间接块；64bit、大 inode；
//!   · EROFS：flat-plain / flat-inline、compressed-full / compressed-compact（LZ4 + inline tail）。
//!
//! 只读、纯内存解析：`read_file` 对单文件设 256 MiB 上限，越界返回错误而不是 OOM。

use std::path::Path;

use crate::sysver::lz4_decompress;
use kun_core::bytes::{read_le_u16, read_le_u32, read_le_u64};

/// 单文件可读上限：避免对坏 inode 分配 GB 级内存。
const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsKind {
    Ext4,
    Erofs,
}

impl FsKind {
    pub fn as_str(self) -> &'static str {
        match self {
            FsKind::Ext4 => "ext4",
            FsKind::Erofs => "erofs",
        }
    }
}

/// 目录项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// 一个打开的镜像文件系统（读入内存；只读）。
pub struct ImageFs {
    data: Vec<u8>,
    kind: FsKind,
    ext4: Option<Ext4Fs>,
    erofs: Option<ErofsFs>,
}

impl ImageFs {
    /// 打开镜像文件并探测文件系统类型（EXT4 / EROFS，都不认识则报错）。
    pub fn open(path: &Path) -> Result<Self, String> {
        let data = std::fs::read(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
        Self::from_bytes(data)
    }

    pub fn from_bytes(data: Vec<u8>) -> Result<Self, String> {
        // EXT4 魔数在 1024+56（s_magic = 0xEF53）
        if data.len() >= 1082 && read_le_u16(&data, 1080) == Some(0xef53) {
            let fs = Ext4Fs::new(&data).ok_or_else(|| "EXT4 超级块无效（magic 对但字段异常）".to_string())?;
            return Ok(Self { data, kind: FsKind::Ext4, ext4: Some(fs), erofs: None });
        }
        // EROFS 魔数在 1024（0xE0F5E1E2）
        if data.len() >= 1024 + 128 && read_le_u32(&data, 1024) == Some(0xe0f5_e1e2) {
            let fs = ErofsFs::new(&data).ok_or_else(|| "EROFS 超级块无效（blkbits 越界）".to_string())?;
            return Ok(Self { data, kind: FsKind::Erofs, ext4: None, erofs: Some(fs) });
        }
        Err("不是 EXT4 / EROFS 镜像（两种魔数都没找到）".to_string())
    }

    pub fn kind(&self) -> FsKind {
        self.kind
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// 列出目录（路径为空或 "/" 表示根目录）。
    pub fn list_dir(&mut self, path: &str) -> Result<Vec<FsEntry>, String> {
        match self.kind {
            FsKind::Ext4 => self.ext4.as_ref().unwrap().list_dir(&self.data, path),
            FsKind::Erofs => self.erofs.as_ref().unwrap().list_dir(&self.data, path),
        }
    }

    /// 读文件内容。
    pub fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        match self.kind {
            FsKind::Ext4 => self.ext4.as_ref().unwrap().read_file(&self.data, path),
            FsKind::Erofs => self.erofs.as_ref().unwrap().read_file(&self.data, path),
        }
    }
}

fn normalize_parts(path: &str) -> Vec<&str> {
    path.split('/').filter(|s| !s.is_empty() && *s != ".").collect()
}

// ─────────────────────────────────────────────────────────────────────────────
// EXT4
// ─────────────────────────────────────────────────────────────────────────────

struct Ext4Fs {
    block_size: u32,
    inode_size: u32,
    inodes_per_group: u32,
    desc_size: u32,
    extents: bool,
    is_64bit: bool,
}

impl Ext4Fs {
    fn new(data: &[u8]) -> Option<Self> {
        let sb = data.get(1024..1024 + 128)?;
        let magic = read_le_u16(sb, 56)?;
        if magic != 0xef53 {
            return None;
        }
        let log_block = read_le_u32(sb, 24)?;
        if log_block > 6 {
            return None;
        }
        let incompat = read_le_u32(sb, 96)?;
        let inodes_per_group = read_le_u32(sb, 40)?;
        let inode_size = read_le_u16(sb, 88)? as u32;
        let is_64bit = (incompat & 0x80) != 0;
        let desc_size = if is_64bit { read_le_u16(sb, 254)? as u32 } else { 0 }.max(32);
        let inode_size = if inode_size != 0 { inode_size } else { 128 };
        if inodes_per_group == 0 || inode_size < 128 {
            return None;
        }
        Some(Self {
            block_size: 1024u32 << log_block,
            inode_size,
            inodes_per_group,
            desc_size,
            extents: (incompat & 0x40) != 0,
            is_64bit,
        })
    }

    fn read(&self, data: &[u8], offset: u64, length: usize) -> Option<Vec<u8>> {
        let start = usize::try_from(offset).ok()?;
        let end = start.checked_add(length)?;
        data.get(start..end).map(|s| s.to_vec())
    }

    fn inode_bytes(&self, data: &[u8], number: u32) -> Option<Vec<u8>> {
        if number == 0 {
            return None;
        }
        let group = (number - 1) / self.inodes_per_group;
        let index = (number - 1) % self.inodes_per_group;
        let desc_at = (if self.block_size == 1024 { 2u64 } else { 1u64 }) * self.block_size as u64
            + group as u64 * self.desc_size as u64;
        let desc = self.read(data, desc_at, self.desc_size as usize)?;
        let table_lo = read_le_u32(&desc, 8)? as u64;
        let table_hi = if self.is_64bit && self.desc_size >= 64 {
            read_le_u32(&desc, 40)? as u64
        } else {
            0
        };
        let table = table_lo | (table_hi << 32);
        self.read(
            data,
            table * self.block_size as u64 + index as u64 * self.inode_size as u64,
            self.inode_size as usize,
        )
    }

    fn inode_mode(inode: &[u8]) -> u32 {
        read_le_u16(inode, 0).unwrap_or(0) as u32
    }

    fn inode_is_dir(inode: &[u8]) -> bool {
        Self::inode_mode(inode) & 0xf000 == 0x4000
    }

    fn inode_size(inode: &[u8]) -> u64 {
        let lo = read_le_u32(inode, 4).unwrap_or(0) as u64;
        let hi = read_le_u32(inode, 108).unwrap_or(0) as u64;
        lo | (hi << 32)
    }

    fn inode_data(&self, data: &[u8], number: u32) -> Option<Vec<u8>> {
        let inode = self.inode_bytes(data, number)?;
        let size = Self::inode_size(&inode);
        if size > MAX_FILE_BYTES {
            return None;
        }
        if size == 0 {
            return Some(Vec::new());
        }
        let flags = read_le_u32(&inode, 32)?;
        let blocks = inode.get(40..100)?;
        if self.extents && (flags & 0x80000) != 0 {
            let mut out = Vec::with_capacity(size as usize);
            if self.append_extent_node(data, blocks, size, 0, &mut out) && out.len() as u64 == size {
                return Some(out);
            }
            return None;
        }
        // 经典块映射：12 直接 + 单间接 + 双间接
        let mut logical_blocks: Vec<u32> = Vec::new();
        let ptrs_per_block = (self.block_size / 4) as usize;
        for i in 0..12 {
            let b = read_le_u32(blocks, i * 4).unwrap_or(0);
            if b == 0 {
                break;
            }
            logical_blocks.push(b);
        }
        let needed = size.div_ceil(self.block_size as u64) as usize;
        if logical_blocks.len() < needed {
            let single = read_le_u32(blocks, 12 * 4).unwrap_or(0);
            if single != 0 {
                if let Some(tbl) = self.read(data, single as u64 * self.block_size as u64, ptrs_per_block * 4) {
                    for i in 0..ptrs_per_block {
                        if logical_blocks.len() >= needed {
                            break;
                        }
                        let b = read_le_u32(&tbl, i * 4).unwrap_or(0);
                        if b == 0 {
                            break;
                        }
                        logical_blocks.push(b);
                    }
                }
            }
        }
        if logical_blocks.len() < needed {
            let double = read_le_u32(blocks, 13 * 4).unwrap_or(0);
            if double != 0 {
                if let Some(l1) = self.read(data, double as u64 * self.block_size as u64, ptrs_per_block * 4) {
                    'outer: for i in 0..ptrs_per_block {
                        if logical_blocks.len() >= needed {
                            break;
                        }
                        let l2 = read_le_u32(&l1, i * 4).unwrap_or(0);
                        if l2 == 0 {
                            break;
                        }
                        let Some(tbl) = self.read(data, l2 as u64 * self.block_size as u64, ptrs_per_block * 4) else {
                            break;
                        };
                        for j in 0..ptrs_per_block {
                            if logical_blocks.len() >= needed {
                                break 'outer;
                            }
                            let b = read_le_u32(&tbl, j * 4).unwrap_or(0);
                            if b == 0 {
                                break 'outer;
                            }
                            logical_blocks.push(b);
                        }
                    }
                }
            }
        }
        if logical_blocks.len() < needed {
            return None;
        }
        let mut out = Vec::with_capacity(size as usize);
        for (index, block) in logical_blocks.iter().enumerate().take(needed) {
            let remaining = size - out.len() as u64;
            let count = remaining.min(self.block_size as u64) as usize;
            let chunk = self.read(data, *block as u64 * self.block_size as u64, count)?;
            debug_assert_eq!(chunk.len(), count, "block {index}");
            out.extend_from_slice(&chunk);
        }
        Some(out)
    }

    fn append_extent_node(&self, data: &[u8], node: &[u8], maximum: u64, depth_guard: u32, out: &mut Vec<u8>) -> bool {
        if depth_guard > 5 {
            return false;
        }
        let magic = read_le_u16(node, 0).unwrap_or(0);
        let entries = read_le_u16(node, 2).unwrap_or(0) as usize;
        let depth = read_le_u16(node, 6).unwrap_or(0);
        if magic != 0xf30a {
            return false;
        }
        for index in 0..entries {
            if out.len() as u64 >= maximum {
                break;
            }
            let at = 12 + index * 12;
            if depth == 0 {
                let length = read_le_u16(node, at + 4).unwrap_or(0);
                let start_hi = read_le_u16(node, at + 6).unwrap_or(0) as u64;
                let start_lo = read_le_u32(node, at + 8).unwrap_or(0) as u64;
                let block = start_lo | (start_hi << 32);
                // 内联 extent（length > 32768）按 32768 处理（不展开未初始化区）
                let blocks = if length > 0x8000 { length - 0x8000 } else { length } as u64;
                for b in 0..blocks {
                    if out.len() as u64 >= maximum {
                        break;
                    }
                    let count = (self.block_size as u64).min(maximum - out.len() as u64) as usize;
                    let Some(chunk) = self.read(data, (block + b) * self.block_size as u64, count) else {
                        return false;
                    };
                    out.extend_from_slice(&chunk);
                }
            } else {
                let leaf_lo = read_le_u32(node, at + 4).unwrap_or(0) as u64;
                let leaf_hi = read_le_u16(node, at + 8).unwrap_or(0) as u64;
                let leaf = leaf_lo | (leaf_hi << 32);
                let Some(child) = self.read(data, leaf * self.block_size as u64, self.block_size as usize) else {
                    return false;
                };
                if !self.append_extent_node(data, &child, maximum, depth_guard + 1, out) {
                    return false;
                }
            }
        }
        true
    }

    /// 解析目录数据块 → (inode 号, 名字, 文件类型原值)。
    fn parse_dir_entries(dir_data: &[u8], block_size: usize) -> Vec<(u32, String, u8)> {
        let mut out = Vec::new();
        let mut block_start = 0usize;
        while block_start + 8 <= dir_data.len() {
            let block_end = (block_start + block_size).min(dir_data.len());
            let mut pos = block_start;
            while pos + 8 <= block_end {
                let inode = read_le_u32(dir_data, pos).unwrap_or(0);
                let rec_len = read_le_u16(dir_data, pos + 4).unwrap_or(0) as usize;
                if rec_len < 8 || pos + rec_len > block_end {
                    break;
                }
                let name_len = dir_data[pos + 6] as usize;
                let file_type = dir_data[pos + 7];
                if inode != 0 && name_len > 0 && pos + 8 + name_len <= block_end {
                    let name = String::from_utf8_lossy(&dir_data[pos + 8..pos + 8 + name_len]).to_string();
                    out.push((inode, name, file_type));
                }
                pos += rec_len;
            }
            block_start += block_size;
        }
        out
    }

    fn walk_path(&self, data: &[u8], path: &str) -> Option<u32> {
        let parts = normalize_parts(path);
        let mut inode: u32 = 2;
        for part in parts {
            let dir = self.inode_data(data, inode)?;
            let entries = Self::parse_dir_entries(&dir, self.block_size as usize);
            let (next, _, _) = entries.into_iter().find(|(_, name, _)| name == part)?;
            inode = next;
        }
        Some(inode)
    }

    fn list_dir(&self, data: &[u8], path: &str) -> Result<Vec<FsEntry>, String> {
        let inode = self.walk_path(data, path).ok_or_else(|| format!("路径不存在：{path}"))?;
        let inode_raw = self.inode_bytes(data, inode).ok_or("读取目录 inode 失败")?;
        if !Self::inode_is_dir(&inode_raw) {
            return Err(format!("不是目录：{path}"));
        }
        let dir_data = self.inode_data(data, inode).ok_or("读取目录数据失败")?;
        let mut out = Vec::new();
        for (child_ino, name, file_type) in Self::parse_dir_entries(&dir_data, self.block_size as usize) {
            if name == "." || name == ".." {
                continue;
            }
            let inode_raw = self.inode_bytes(data, child_ino);
            let is_dir = match file_type {
                2 => true,
                1 | 7 => false,
                _ => inode_raw.as_deref().is_some_and(Self::inode_is_dir),
            };
            let size = inode_raw.as_deref().map(Self::inode_size).unwrap_or(0);
            out.push(FsEntry { name, is_dir, size });
        }
        Ok(out)
    }

    fn read_file(&self, data: &[u8], path: &str) -> Result<Vec<u8>, String> {
        let inode = self.walk_path(data, path).ok_or_else(|| format!("路径不存在：{path}"))?;
        let inode_raw = self.inode_bytes(data, inode).ok_or("读取文件 inode 失败")?;
        if Self::inode_is_dir(&inode_raw) {
            return Err(format!("是目录，不是文件：{path}"));
        }
        self.inode_data(data, inode).ok_or_else(|| format!("读取文件数据失败：{path}"))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// EROFS
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default)]
struct ErofsInode {
    size: u64,
    mode: u16,
    layout: u32,
    raw_block: u64,
    xattr_icount: u16,
    extended: bool,
}

struct ErofsFs {
    block_size: u32,
    meta: u32,
    root_nid: u16,
    zero_padding: bool,
}

impl ErofsFs {
    fn new(data: &[u8]) -> Option<Self> {
        let sb = data.get(1024..1024 + 128)?;
        if read_le_u32(sb, 0)? != 0xe0f5_e1e2 {
            return None;
        }
        let bits = sb[12] as u32;
        if !(9..=16).contains(&bits) {
            return None;
        }
        let incompat = read_le_u32(sb, 80)?;
        Some(Self {
            block_size: 1 << bits,
            meta: read_le_u32(sb, 40)?,
            root_nid: read_le_u16(sb, 14)?,
            zero_padding: (incompat & 1) != 0,
        })
    }

    fn read(&self, data: &[u8], offset: u64, length: usize) -> Option<Vec<u8>> {
        let start = usize::try_from(offset).ok()?;
        let end = start.checked_add(length)?;
        data.get(start..end).map(|s| s.to_vec())
    }

    fn inode_at(&self, data: &[u8], nid: u64) -> Option<ErofsInode> {
        let at = self.meta as u64 * self.block_size as u64 + nid * 32;
        let hdr = self.read(data, at, 64)?;
        if hdr.len() < 64 {
            return None;
        }
        let format = read_le_u16(&hdr, 0)?;
        let xattrs = read_le_u16(&hdr, 2)?;
        let mode = read_le_u16(&hdr, 4)?;
        let raw_block = read_le_u32(&hdr, 16)? as u64;
        let extended = (format & 1) != 0;
        let layout = ((format >> 1) & 7) as u32;
        let size = if extended {
            read_le_u64(&hdr, 8)?
        } else {
            read_le_u32(&hdr, 8)? as u64
        };
        Some(ErofsInode { size, mode, layout, raw_block, xattr_icount: xattrs, extended })
    }

    fn inode_data(&self, data: &[u8], nid: u64) -> Option<Vec<u8>> {
        let inode = self.inode_at(data, nid)?;
        if inode.size > MAX_FILE_BYTES {
            return None;
        }
        if inode.size == 0 {
            return Some(Vec::new());
        }
        let at = self.meta as u64 * self.block_size as u64 + nid * 32;
        let inode_size = if inode.extended { 64u64 } else { 32 };
        let xattr_size = if inode.xattr_icount != 0 {
            12u64 + (inode.xattr_icount as u64 - 1) * 4
        } else {
            0
        };
        let inline_at = at + inode_size + xattr_size;
        let size = inode.size;

        // flat-plain（0）/ chunk-based（4）：直接按 raw_blkaddr 读
        if inode.layout == 0 || inode.layout == 4 {
            return self.read(data, inode.raw_block * self.block_size as u64, size as usize);
        }
        // flat-inline（2）：整块 + 尾部内联
        if inode.layout == 2 {
            let tail = (size % self.block_size as u64) as usize;
            let block_bytes = size - tail as u64;
            let mut result = if block_bytes > 0 {
                self.read(data, inode.raw_block * self.block_size as u64, block_bytes as usize)?
            } else {
                Vec::new()
            };
            if tail > 0 {
                result.extend_from_slice(&self.read(data, inline_at, tail)?);
            }
            return if result.len() as usize == size as usize { Some(result) } else { None };
        }
        if inode.layout != 1 && inode.layout != 3 {
            return None;
        }
        // compressed full (1) / compact (3)：z_erofs_map_header 紧跟 inode
        let map = self.read(data, inline_at, 8)?;
        if map.len() < 8 {
            return None;
        }
        let inline_size = read_le_u16(&map, 2)?;
        let advise = read_le_u16(&map, 4)?;
        if inline_size == 0 {
            return None;
        }
        let cluster_bits = self.block_size.trailing_zeros() + (map[7] & 15) as u32;
        let indexes = (inline_at + 15) & !7;
        let total_indexes = ((size + (1u64 << cluster_bits) - 1) >> cluster_bits) as i32;
        let mut inline_data = indexes + total_indexes as u64 * 8;
        let mut tail_type: i32 = 1;
        if inode.layout == 3 {
            let tail = self.compact_entry(
                data,
                indexes,
                (total_indexes - 1).max(0),
                total_indexes,
                cluster_bits,
                (advise & 1) != 0,
                (advise & 10) != 0,
            )?;
            if tail.0 < 0 || tail.1 == 0 {
                return None;
            }
            inline_data = tail.1;
            tail_type = tail.0;
        }
        let compressed = self.read(data, inline_data, inline_size as usize)?;
        let output_len = size as usize;
        let mut output = vec![0u8; output_len];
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
        if compressed.len() >= output_len {
            output.copy_from_slice(&compressed[..output_len]);
            return Some(output);
        }
        None
    }

    /// compact 索引 → (e_type, next_pack_offset)。
    #[allow(clippy::too_many_arguments)]
    fn compact_entry(
        &self,
        data: &[u8],
        base: u64,
        logical_cluster: i32,
        total: i32,
        cluster_bits: u32,
        compacted2_byte: bool,
        big_cluster: bool,
    ) -> Option<(i32, u64)> {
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
        if adjusted < 0 {
            return None;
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
            return None;
        }
        let pack_size = (count << block_shift) as i32;
        let bytes_in_pack = (position & (pack_size as u64 - 1)) as i32;
        let pack_start = position - bytes_in_pack as u64;
        let item = (bytes_in_pack as u32 >> block_shift) as i32;
        let pack = self.read(data, pack_start, pack_size as usize)?;
        let low_bits = cluster_bits.max(12) as i32;
        let encoded_bits = (pack_size - 4) * 8 / count;
        let (low, entry_type) = decode_compact_bits(low_bits, &pack, encoded_bits * item)?;
        if entry_type == 2 {
            return Some((entry_type, pack_start + pack_size as u64));
        }
        let mut blocks: i32 = if big_cluster { 0 } else { 1 };
        let mut cursor = item;
        while cursor > 0 {
            cursor -= 1;
            let (previous_low, previous_type) = decode_compact_bits(low_bits, &pack, encoded_bits * cursor)?;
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
                    cursor -= previous_low;
                }
            }
            if (!big_cluster && cursor >= 0) || (big_cluster && previous_type != 2) {
                blocks += 1;
            }
        }
        let first_block = read_le_u32(&pack, pack.len() - 4)?;
        let _ = (low, first_block, blocks);
        Some((entry_type, pack_start + pack_size as u64))
    }

    /// 读目录 inode 的目录内容 → (nid, 名字, file_type)。
    fn dir_entries(&self, data: &[u8], nid: u64) -> Option<Vec<(u64, String, u8)>> {
        let dir_data = self.inode_data(data, nid)?;
        let block_size = self.block_size as usize;
        let mut out = Vec::new();
        let mut start = 0usize;
        while start < dir_data.len() {
            let end = (start + block_size).min(dir_data.len());
            if start + 12 > end {
                break;
            }
            let first_nameoff = read_le_u16(&dir_data, start + 8)? as usize;
            if first_nameoff < 12 || start + first_nameoff > end {
                start = end;
                continue;
            }
            let count = first_nameoff / 12;
            for i in 0..count {
                let dirent = start + i * 12;
                let entry_nid = read_le_u64(&dir_data, dirent)?;
                let name_at = read_le_u16(&dir_data, dirent + 8)? as usize;
                let file_type = dir_data[dirent + 10];
                let next_at = if i + 1 < count {
                    read_le_u16(&dir_data, start + (i + 1) * 12 + 8)? as usize
                } else {
                    end - start
                };
                if name_at > next_at || start + next_at > end {
                    continue;
                }
                let mut name = &dir_data[start + name_at..start + next_at];
                while name.last() == Some(&0) {
                    name = &name[..name.len() - 1];
                }
                out.push((entry_nid, String::from_utf8_lossy(name).to_string(), file_type));
            }
            start = end;
        }
        Some(out)
    }

    fn walk_path(&self, data: &[u8], path: &str) -> Option<u64> {
        let mut nid = self.root_nid as u64;
        for part in normalize_parts(path) {
            let entries = self.dir_entries(data, nid)?;
            nid = entries.into_iter().find(|(_, name, _)| name == part)?.0;
        }
        Some(nid)
    }

    fn list_dir(&self, data: &[u8], path: &str) -> Result<Vec<FsEntry>, String> {
        let nid = self.walk_path(data, path).ok_or_else(|| format!("路径不存在：{path}"))?;
        let inode = self.inode_at(data, nid).ok_or("读取目录 inode 失败")?;
        if inode.mode & 0xf000 != 0x4000 {
            return Err(format!("不是目录：{path}"));
        }
        let entries = self.dir_entries(data, nid).ok_or("读取目录数据失败")?;
        let mut out = Vec::new();
        for (child_nid, name, file_type) in entries {
            if name == "." || name == ".." {
                continue;
            }
            let child = self.inode_at(data, child_nid);
            // EROFS_FT_DIR = 2；file_type 为 UNKNOWN(0) 时回退到 inode mode
            let is_dir = match file_type {
                2 => true,
                1 => false,
                _ => child.map(|c| c.mode & 0xf000 == 0x4000).unwrap_or(false),
            };
            out.push(FsEntry { name, is_dir, size: child.map(|c| c.size).unwrap_or(0) });
        }
        Ok(out)
    }

    fn read_file(&self, data: &[u8], path: &str) -> Result<Vec<u8>, String> {
        let nid = self.walk_path(data, path).ok_or_else(|| format!("路径不存在：{path}"))?;
        let inode = self.inode_at(data, nid).ok_or("读取文件 inode 失败")?;
        if inode.mode & 0xf000 == 0x4000 {
            return Err(format!("是目录，不是文件：{path}"));
        }
        self.inode_data(data, nid).ok_or_else(|| format!("读取文件数据失败：{path}"))
    }
}

fn decode_compact_bits(low_bits: i32, data: &[u8], bit_position: i32) -> Option<(i32, i32)> {
    if bit_position < 0 {
        return None;
    }
    let byte_offset = (bit_position / 8) as usize;
    let bit_offset = (bit_position & 7) as u32;
    if byte_offset >= data.len() {
        return None;
    }
    let mut value: u32 = 0;
    for index in 0..4 {
        if byte_offset + index < data.len() {
            value |= (data[byte_offset + index] as u32) << (index * 8);
        }
    }
    value >>= bit_offset;
    let mask = if low_bits == 32 { u32::MAX } else { (1u32 << low_bits) - 1 };
    Some(((value & mask) as i32, ((value >> low_bits) & 3) as i32))
}


#[cfg(test)]
mod tests {
    use super::*;

    /// 造一个最小 EXT4 镜像（block 1024）：根目录 build.prop（内容 "hello world"）。
    fn build_ext4_image() -> Vec<u8> {
        let block = 1024usize;
        let mut img = vec![0u8; block * 16];
        // 超级块在 1024（block 1）
        let sb = 1024usize;
        img[sb + 56..sb + 58].copy_from_slice(&0xef53u16.to_le_bytes());
        img[sb + 24..sb + 28].copy_from_slice(&0u32.to_le_bytes()); // log block size 0 → 1024
        img[sb + 40..sb + 44].copy_from_slice(&16u32.to_le_bytes()); // inodes per group
        img[sb + 88..sb + 90].copy_from_slice(&256u16.to_le_bytes()); // inode size
        // 组描述符：块 2，inode table 在块 3
        let gd = 2 * block;
        img[gd + 8..gd + 12].copy_from_slice(&3u32.to_le_bytes());

        let inode_at = |n: u32| 3 * block + ((n - 1) as usize) * 256;
        // 根目录 inode #2：mode=dir，size=1024，直接块 0 → 块 10
        let root = inode_at(2);
        img[root..root + 2].copy_from_slice(&0o040755u16.to_le_bytes());
        img[root + 4..root + 8].copy_from_slice(&1024u32.to_le_bytes());
        img[root + 40..root + 44].copy_from_slice(&10u32.to_le_bytes());
        // build.prop inode #3：mode=file，size=11，直接块 0 → 块 11
        let file = inode_at(3);
        img[file..file + 2].copy_from_slice(&0o100644u16.to_le_bytes());
        img[file + 4..file + 8].copy_from_slice(&11u32.to_le_bytes());
        img[file + 40..file + 44].copy_from_slice(&11u32.to_le_bytes());
        // 根目录数据（块 10）：一个目录项 build.prop，rec_len=1024
        let dir = 10 * block;
        img[dir..dir + 4].copy_from_slice(&3u32.to_le_bytes());
        img[dir + 4..dir + 6].copy_from_slice(&1024u16.to_le_bytes());
        img[dir + 6] = 10; // name_len
        img[dir + 7] = 1; // regular file
        img[dir + 8..dir + 18].copy_from_slice(b"build.prop");
        // 文件数据（块 11）
        img[11 * block..11 * block + 11].copy_from_slice(b"hello world");
        img
    }

    /// 造一个最小 EROFS 镜像（4K 块）：根目录 nid 36，文件 nid 37（build.prop）。
    fn build_erofs_image() -> Vec<u8> {
        let block = 4096usize;
        let mut img = vec![0u8; block * 3];
        // 超级块在 1024
        let sb = 1024usize;
        img[sb..sb + 4].copy_from_slice(&0xe0f5_e1e2u32.to_le_bytes());
        img[sb + 12] = 12; // blkbits → 4096
        img[sb + 14..sb + 16].copy_from_slice(&36u16.to_le_bytes()); // root_nid
        img[sb + 40..sb + 44].copy_from_slice(&0u32.to_le_bytes()); // meta_blkaddr = 0

        // root inode 在 nid*32 = 1152
        let root = 36 * 32usize;
        let format: u16 = 0; // compact inode, layout 0 (flat plain)
        img[root..root + 2].copy_from_slice(&format.to_le_bytes());
        img[root + 4..root + 6].copy_from_slice(&0o040755u16.to_le_bytes());
        img[root + 8..root + 12].copy_from_slice(&22u32.to_le_bytes()); // size = 12 字节 dirent + 10 字节文件名
        img[root + 16..root + 20].copy_from_slice(&1u32.to_le_bytes()); // raw_blkaddr = 块 1

        let file = 37 * 32usize;
        img[file..file + 2].copy_from_slice(&0u16.to_le_bytes());
        img[file + 4..file + 6].copy_from_slice(&0o100644u16.to_le_bytes());
        img[file + 8..file + 12].copy_from_slice(&11u32.to_le_bytes());
        img[file + 16..file + 20].copy_from_slice(&2u32.to_le_bytes()); // raw_blkaddr = 块 2

        // 目录数据在块 1：一条 dirent（12 字节）：nid=37, nameoff=12, type=1, name 紧跟
        let dir = block;
        img[dir..dir + 8].copy_from_slice(&37u64.to_le_bytes());
        img[dir + 8..dir + 10].copy_from_slice(&12u16.to_le_bytes());
        img[dir + 10] = 1; // regular
        img[dir + 12..dir + 22].copy_from_slice(b"build.prop");
        img[2 * block..2 * block + 11].copy_from_slice(b"hello world");
        img
    }

    #[test]
    fn ext4_lists_and_reads_files() {
        let mut fs = ImageFs::from_bytes(build_ext4_image()).expect("识别 ext4");
        assert_eq!(fs.kind(), FsKind::Ext4);
        let entries = fs.list_dir("/").expect("列根目录");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "build.prop");
        assert!(!entries[0].is_dir);
        assert_eq!(entries[0].size, 11);
        assert_eq!(fs.read_file("/build.prop").unwrap(), b"hello world");
        assert!(fs.read_file("/missing").is_err());
        assert!(fs.list_dir("/build.prop").is_err(), "对文件调 list_dir 应报错");
        assert!(fs.read_file("/").is_err(), "对目录调 read_file 应报错");
    }

    #[test]
    fn erofs_lists_and_reads_files() {
        let mut fs = ImageFs::from_bytes(build_erofs_image()).expect("识别 erofs");
        assert_eq!(fs.kind(), FsKind::Erofs);
        let entries = fs.list_dir("/").expect("列根目录");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "build.prop");
        assert!(!entries[0].is_dir);
        assert_eq!(entries[0].size, 11);
        assert_eq!(fs.read_file("/build.prop").unwrap(), b"hello world");
        assert!(fs.read_file("/nope").is_err());
    }

    #[test]
    fn rejects_unknown_filesystem() {
        assert!(ImageFs::from_bytes(vec![0u8; 8192]).is_err());
    }
}
