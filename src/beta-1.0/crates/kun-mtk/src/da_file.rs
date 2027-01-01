//! `da_file` — MTK DA 文件（MTK_AllInOne_DA.bin / MTK_DA_*.bin）解析。
//!
//! 对应 C++ 的 `MtkDaFile.h/.cpp`。
//! 结构（来源：mtkclient DA/daconfig.py parse_da_loader + DA.__init__）：
//!   0x00 … 0x68  文件头（含 "MTK_DA_v6" 判定；"MTK_DOWNLOAD_AGENT" magic 在前）
//!   0x68 … 0x6C  u32 LE = DA 条目数
//!   0x6C …       DA 条目表，每条 0xDC（新式）或 0xD8（旧式）
//!   条目（全部 u16 LE）：
//!     [0x00] magic(0xDADA) [0x02] hw_code [0x04] hw_sub_code [0x06] hw_version
//!     [0x08] sw_version [0x0A] reserved        ← 仅新式有 sw_version 字段
//!     [..]   pagesize [..] reserved3 [..] entry_region_index [..] entry_region_count
//!     然后 entry_region_count × EntryRegion（5 × u32 LE）：
//!       buf(文件偏移) / len / start_addr(RAM 目标地址) / start_offset / sig_len
//!
//! region 下标语义（xflash_lib.upload_da1）：
//!   region[1] = DA1（SEND_DA 上传 + JUMP_DA 跳转）
//!   region[2] = DA2（DA 起来后 BOOT_TO 引导到 stage2）
//!   region[0] 是引导/占位区，不直接上传。
//!
//! 🔴 纯解析，无 IO 副作用以外的行为；测试用合成 DA 文件覆盖。

use std::path::Path;

use kun_core::{Error, ErrorKind, Result};

use crate::types::{
    K_DA_ENTRY_COUNT_OFFSET, K_DA_ENTRY_MAGIC, K_DA_ENTRY_SIZE, K_DA_ENTRY_SIZE_LEGACY,
    K_DA_ENTRY_TABLE_OFFSET, K_DA_FILE_HEADER_SIZE,
};

const DA_ENTRY_REGION_BYTES: u64 = 20; // 5 × u32

fn rd_u16(buf: &[u8], offset: usize) -> u16 {
    if offset.checked_add(2).is_none_or(|end| end > buf.len()) {
        return 0;
    }
    u16::from_le_bytes([buf[offset], buf[offset + 1]])
}

fn rd_u32(buf: &[u8], offset: usize) -> u32 {
    if offset.checked_add(4).is_none_or(|end| end > buf.len()) {
        return 0;
    }
    u32::from_le_bytes([buf[offset], buf[offset + 1], buf[offset + 2], buf[offset + 3]])
}

/// DA 条目里的一个 region 描述。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DaRegion {
    /// 在 DA 文件内的偏移。
    pub buf: u32,
    /// 字节长度（含尾部签名）。
    pub len: u32,
    /// 目标内存地址（JUMP_DA / BOOT_TO 用）。
    pub start_addr: u32,
    /// 备用起始偏移。
    pub start_offset: u32,
    /// 尾部签名字节数。
    pub sig_len: u32,
}

impl DaRegion {
    pub fn is_sane(&self, file_size: u64) -> bool {
        if self.len == 0 {
            return false;
        }
        if self.sig_len > self.len {
            return false;
        }
        // buf+len 在 u64 里不可能回绕（u32 最大值之和 < u64::MAX）
        (self.buf as u64) + (self.len as u64) <= file_size
    }
}

/// 一个 SoC 的 DA 条目。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DaEntry {
    pub magic: u16,
    pub hw_code: u16,
    pub hw_sub_code: u16,
    pub hw_version: u16,
    pub sw_version: u16,
    pub pagesize: u16,
    pub entry_region_index: u16,
    pub entry_region_count: u16,
    /// 文件里含 "MTK_DA_v6"（XML/DA2 体系）。
    pub v6: bool,
    /// 旧式条目（0xD8，无 sw_version 字段）。
    pub legacy: bool,
    pub regions: Vec<DaRegion>,
}

impl DaEntry {
    pub fn region_at(&self, index: usize) -> Option<&DaRegion> {
        self.regions.get(index)
    }

    /// region[1] = DA1（SEND_DA 上传 + JUMP_DA 跳转）。
    pub fn da1(&self) -> Option<&DaRegion> {
        self.region_at(1)
    }

    /// region[2] = DA2（BOOT_TO 引导到 stage2）。
    pub fn da2(&self) -> Option<&DaRegion> {
        self.region_at(2)
    }
}

/// 文件是否像 DA：读前 0x30 字节，看 "MTK_DOWNLOAD_AGENT" / "MTK_DA" 前缀。
pub fn looks_like_da_file(path: &Path) -> Result<bool> {
    use std::io::Read as _;

    let mut file = std::fs::File::open(path)
        .map_err(|e| Error::io(format!("无法打开 {}：{e}", path.display())))?;
    let mut head = [0u8; 0x30];
    let mut filled = 0usize;
    while filled < head.len() {
        match file.read(&mut head[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(Error::io(format!(
                    "读取 {} 文件头失败：{e}",
                    path.display()
                )));
            }
        }
    }
    let head = &head[..filled];
    if contains_subslice(head, b"MTK_DOWNLOAD_AGENT") || contains_subslice(head, b"MTK_DA") {
        return Ok(true);
    }
    Err(Error::new(
        ErrorKind::Protocol,
        format!(
            "{} 不像 DA 文件（头部没有 MTK_DOWNLOAD_AGENT / MTK_DA 标识）",
            path.file_name().unwrap_or_default().to_string_lossy()
        ),
    ))
}

/// 解析 DA 文件；返回全部条目（按文件顺序）。
/// 解析不出任何条目 → 返回 Err。
pub fn parse_da_file(path: &Path) -> Result<Vec<DaEntry>> {
    let file_size = std::fs::metadata(path)
        .map_err(|e| Error::io(format!("无法打开 {}：{e}", path.display())))?
        .len();
    if file_size < (K_DA_ENTRY_TABLE_OFFSET as u64) + (K_DA_ENTRY_SIZE as u64) {
        return Err(Error::protocol(format!(
            "{} 太小（{file_size} 字节），不像 DA 文件",
            path.file_name().unwrap_or_default().to_string_lossy()
        )));
    }

    let data = std::fs::read(path)
        .map_err(|e| Error::io(format!("无法打开 {}：{e}", path.display())))?;

    let head = &data[..K_DA_FILE_HEADER_SIZE as usize];
    let v6 = contains_subslice(head, b"MTK_DA_v6");

    let count_offset = K_DA_ENTRY_COUNT_OFFSET as usize;
    let count_da = rd_u32(&data, count_offset);
    if count_da == 0 || count_da > 256 {
        return Err(Error::protocol(format!("DA 条目数异常：{count_da}")));
    }

    // 官方 MTK_AllInOne_DA 的条目表是**定长槽位**：新式每槽 0xDC、旧式 0xD8，
    // region 表（entry_region_count × 20 字节）放在槽位内部，剩余空间是保留区。
    // 下一个条目固定从 0x6C + i×stride 开始，而不是从「上一条 region 表末尾」开始。
    // 上游 mtkclient `DAconfig.parse_da_loader()` 也是按固定 offset seek。
    //
    // Dimensity 1200 (MT6893) 的 AllInOne DA 里 0x6893 往往不在第一槽。以前按
    // `0x14 + region_count×20` 推进，只解析了第一条就撞到保留区的 0 字节而停止，
    // 于是报「现有：0xXXXX」却没有 0x6893 —— 不是解析器读不出条目，是步长错了。
    // 先按官方定长布局完整解析；同时探测 0xDC(new) / 0xD8(legacy) 两种槽长，
    // 取能解析出最多条目的那一种（单条旧式 DA 无法用「第二条 magic」判定）。
    let new_std = parse_fixed_entries(&data, count_da as usize, K_DA_ENTRY_SIZE as usize, false, v6);
    let old_std = parse_fixed_entries(&data, count_da as usize, K_DA_ENTRY_SIZE_LEGACY as usize, true, v6);
    let mut parsed = if old_std.len() > new_std.len() { old_std } else { new_std };

    // 非标准打包格式（条目紧密排列、不保留定长槽）作为兜底；只有它确实比官方
    // 定长布局解析出的条目更多时才采用，避免破坏真实 DA 的解析。
    if parsed.len() < count_da as usize {
        let legacy_probe = K_DA_ENTRY_TABLE_OFFSET as u64 + K_DA_ENTRY_SIZE_LEGACY as u64;
        let probed_legacy = legacy_probe + 2 <= file_size
            && data.get(legacy_probe as usize) == Some(&0xDA)
            && data.get(legacy_probe as usize + 1) == Some(&0xDA);
        let packed = parse_packed_entries(&data, count_da as usize, probed_legacy, v6);
        if packed.len() > parsed.len() {
            parsed = packed;
        }
    }

    if parsed.is_empty() {
        return Err(Error::new(
            ErrorKind::Protocol,
            format!(
                "{} 里没有可用的 DA 条目（不是 MTK_AllInOne_DA / DA_PL 文件，或文件已损坏）",
                path.file_name().unwrap_or_default().to_string_lossy()
            ),
        ));
    }
    Ok(parsed)
}

/// 解析一个 0xDADA 条目槽。`record` 可以是定长槽位，也可以是打包布局里的紧凑记录。
fn parse_one_da_entry(record: &[u8], legacy: bool, v6: bool) -> Option<DaEntry> {
    if record.len() < 0x14 {
        return None;
    }
    let magic = rd_u16(record, 0);
    if magic != K_DA_ENTRY_MAGIC {
        return None;
    }
    let mut pos = if legacy { 0x08usize } else { 0x0Cusize };
    let mut entry = DaEntry {
        legacy,
        v6,
        magic,
        hw_code: rd_u16(record, 0x02),
        hw_sub_code: rd_u16(record, 0x04),
        hw_version: rd_u16(record, 0x06),
        sw_version: if legacy { 0 } else { rd_u16(record, 0x08) },
        pagesize: rd_u16(record, pos),
        entry_region_index: 0,
        entry_region_count: 0,
        regions: Vec::new(),
    };
    pos += 2;
    pos += 2; // reserved3
    entry.entry_region_index = rd_u16(record, pos);
    pos += 2;
    entry.entry_region_count = rd_u16(record, pos);
    pos += 2;

    let region_count = entry.entry_region_count as usize;
    if region_count > (record.len() - pos) / DA_ENTRY_REGION_BYTES as usize {
        return None;
    }
    entry.regions.reserve(region_count);
    for r in 0..region_count {
        let base = pos + r * DA_ENTRY_REGION_BYTES as usize;
        entry.regions.push(DaRegion {
            buf: rd_u32(record, base),
            len: rd_u32(record, base + 0x04),
            start_addr: rd_u32(record, base + 0x08),
            start_offset: rd_u32(record, base + 0x0C),
            sig_len: rd_u32(record, base + 0x10),
        });
    }
    Some(entry)
}

/// 官方定长槽位布局：第 i 条固定位于 `0x6C + i × stride`。
fn parse_fixed_entries(data: &[u8], count: usize, stride: usize, legacy: bool, v6: bool) -> Vec<DaEntry> {
    let table = K_DA_ENTRY_TABLE_OFFSET as usize;
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let Some(offset) = table.checked_add(i.saturating_mul(stride)) else {
            break;
        };
        let Some(end) = offset.checked_add(stride) else {
            break;
        };
        if end > data.len() {
            break;
        }
        if let Some(entry) = parse_one_da_entry(&data[offset..end], legacy, v6) {
            entries.push(entry);
        }
    }
    entries
}

/// 非标准「紧密打包」布局：每条只占 `0x14 + region_count×20`。仅作兜底。
fn parse_packed_entries(data: &[u8], count: usize, legacy: bool, v6: bool) -> Vec<DaEntry> {
    let mut cursor = K_DA_ENTRY_TABLE_OFFSET as usize;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        if cursor + 0x14 > data.len() {
            break;
        }
        let head = &data[cursor..];
        if rd_u16(head, 0) != K_DA_ENTRY_MAGIC {
            break;
        }
        let count_pos = if legacy { 0x0E } else { 0x12 };
        let region_count = rd_u16(head, count_pos) as usize;
        if region_count > (data.len() - cursor - 0x14) / DA_ENTRY_REGION_BYTES as usize {
            break;
        }
        let entry_len = 0x14 + region_count * DA_ENTRY_REGION_BYTES as usize;
        let Some(end) = cursor.checked_add(entry_len) else {
            break;
        };
        if end > data.len() {
            break;
        }
        if let Some(entry) = parse_one_da_entry(&data[cursor..end], legacy, v6) {
            entries.push(entry);
        }
        cursor = end;
    }
    entries
}

/// 取某个 region 的原始字节（已按 buf/len 定位并做边界校验）。
pub fn read_region(path: &Path, region: &DaRegion) -> Result<Vec<u8>> {
    let file_size = std::fs::metadata(path)
        .map_err(|e| Error::io(format!("无法打开 {}：{e}", path.display())))?
        .len();
    if !region.is_sane(file_size) {
        return Err(Error::new(
            ErrorKind::Protocol,
            format!(
                "DA region 越界（offset=0x{:X} len=0x{:X} 文件=0x{:X}）",
                region.buf, region.len, file_size
            ),
        ));
    }
    let data = std::fs::read(path)
        .map_err(|e| Error::io(format!("无法打开 {}：{e}", path.display())))?;
    let start = region.buf as usize;
    let end = start + region.len as usize;
    if end > data.len() {
        return Err(Error::io(format!(
            "读取 DA region 不完整（文件 {file_size} 字节）"
        )));
    }
    Ok(data[start..end].to_vec())
}

/// 按 hw code 选条目：完全匹配优先，其次取 hw_version 最大者。
/// 找不到时返回 Err，message 里列出可选 hw codes（给 UI 直接展示）。
pub fn pick_for_hw_code(entries: &[DaEntry], hw_code: u16) -> Result<&DaEntry> {
    let mut best: Option<&DaEntry> = None;
    for entry in entries {
        if entry.hw_code != hw_code {
            continue;
        }
        if entry.da1().is_none() || entry.da2().is_none() {
            continue;
        }
        match best {
            None => best = Some(entry),
            Some(current) => {
                // 同 hw code 取 hw_version 最大、再取 sw_version 最大
                if entry.hw_version > current.hw_version
                    || (entry.hw_version == current.hw_version
                        && entry.sw_version > current.sw_version)
                {
                    best = Some(entry);
                }
            }
        }
    }
    if let Some(entry) = best {
        return Ok(entry);
    }

    let mut available: Vec<String> = entries.iter().map(|e| format!("0x{:04X}", e.hw_code)).collect();
    available.sort();
    available.dedup();
    Err(Error::not_found(format!(
        "DA 文件里没有 hw code 0x{hw_code:04X} 的条目（现有：{}）",
        if available.is_empty() { "无".to_string() } else { available.join(", ") }
    )))
}

/// 从 preloader 镜像里抠出 DRAM 参数（EMI）。
///   来源：mtkclient DA/daconfig.py m_extract_emi。两种形态：
///   ① 先找 `4D 4D 4D 01 38 00 00 00`，按 mlen/siglen 截断再取尾部 dramsize 段；
///   ② 找 "MTK_BLOADER_INFO_v"：在开头 → 整个 data 就是 EMI；否则取 "MTK_BIN"+0xC 之后。
///   抠不出来返回空 vec（调用方只警告，不判死 —— 部分平台不需要 EMI）。
pub fn extract_emi_from_preloader(preloader: &[u8]) -> Vec<u8> {
    let mut data: Vec<u8> = preloader.to_vec();

    const EMI_MAGIC: &[u8; 8] = b"\x4D\x4D\x4D\x01\x38\x00\x00\x00";
    if let Some(idx) = find_subslice(&data, EMI_MAGIC) {
        data = data[idx..].to_vec();
        if data.len() < 0x30 {
            return Vec::new();
        }
        let mlen = rd_u32(&data, 0x20);
        let siglen = rd_u32(&data, 0x2C);
        if mlen <= siglen || mlen as u64 > data.len() as u64 {
            return Vec::new();
        }
        data.truncate((mlen - siglen) as usize);

        if data.len() < 4 {
            return Vec::new();
        }
        let mut dramsize = rd_u32(&data, data.len() - 4);
        if dramsize == 0 {
            if data.len() <= 0x800 {
                return Vec::new();
            }
            data.truncate(data.len() - 0x800);
            dramsize = rd_u32(&data, data.len() - 4);
        }
        if dramsize == 0 {
            return Vec::new();
        }
        let start = data.len().checked_sub(dramsize as usize + 4);
        match start {
            Some(s) => data = data[s..s + dramsize as usize].to_vec(),
            None => return Vec::new(),
        }
    }

    const BLDR: &[u8] = b"MTK_BLOADER_INFO_v";
    let Some(bldr_idx) = find_subslice(&data, BLDR) else {
        return Vec::new();
    };

    // xflash 体系：bldr 串就在开头 → EMI 数据就是本身
    if bldr_idx == 0 {
        return data;
    }

    if let Some(bin_idx) = find_subslice(&data, b"MTK_BIN") {
        if bin_idx + 0xC < data.len() {
            return data[bin_idx + 0xC..].to_vec();
        }
    }
    Vec::new()
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    find_subslice(haystack, needle).is_some()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造一个最小 v6 DA 文件：
    ///   1 个条目，3 个 region（region[1]=DA1, region[2]=DA2），payload 放在条目表之后。
    /// 返回 (文件字节, da1(buf,len,start_addr), da2(...))。
    fn build_synthetic_da(hw_code: u16, hw_version: u16, sw_version: u16) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let da1_body = vec![0x11u8; 32];
        let da1_sig = vec![0x5Au8; 8];
        let mut da1 = da1_body.clone();
        da1.extend_from_slice(&da1_sig);
        let da2_body = vec![0x22u8; 48];
        let da2_sig = vec![0xA5u8; 4];
        let mut da2 = da2_body.clone();
        da2.extend_from_slice(&da2_sig);

        let entry_size = K_DA_ENTRY_SIZE as usize;
        let table_offset = K_DA_ENTRY_TABLE_OFFSET as usize;
        let mut file = vec![0u8; table_offset + entry_size];
        // 文件头：必须能被 looks_like_da_file 识别 + v6 判定命中
        file[..b"MTK_DA_v6 test".len()].copy_from_slice(b"MTK_DA_v6 test");
        file[0x10..0x10 + b"MTK_DOWNLOAD_AGENT".len()].copy_from_slice(b"MTK_DOWNLOAD_AGENT");
        // 条目数 = 1（LE u32 @ 0x68）
        file[0x68..0x6C].copy_from_slice(&1u32.to_le_bytes());

        let payload_base = file.len();
        let da1_buf = payload_base;
        let da2_buf = payload_base + da1.len();
        file.extend_from_slice(&da1);
        file.extend_from_slice(&da2);

        let mut entry = vec![0u8; entry_size];
        entry[0x00..0x02].copy_from_slice(&K_DA_ENTRY_MAGIC.to_le_bytes());
        entry[0x02..0x04].copy_from_slice(&hw_code.to_le_bytes());
        entry[0x04..0x06].copy_from_slice(&0x0000u16.to_le_bytes()); // hw_sub_code
        entry[0x06..0x08].copy_from_slice(&hw_version.to_le_bytes());
        entry[0x08..0x0A].copy_from_slice(&sw_version.to_le_bytes());
        entry[0x0C..0x0E].copy_from_slice(&0x0200u16.to_le_bytes()); // pagesize
        // 0x0E..0x10 reserved3（0）
        entry[0x10..0x12].copy_from_slice(&0x0000u16.to_le_bytes()); // entry_region_index
        entry[0x12..0x14].copy_from_slice(&0x0003u16.to_le_bytes()); // entry_region_count = 3

        let mut put_region = |index: usize, buf: u32, len: u32, addr: u32, start_offset: u32, sig: u32| {
            let base = 0x14 + index * 20;
            entry[base..base + 4].copy_from_slice(&buf.to_le_bytes());
            entry[base + 4..base + 8].copy_from_slice(&len.to_le_bytes());
            entry[base + 8..base + 12].copy_from_slice(&addr.to_le_bytes());
            entry[base + 12..base + 16].copy_from_slice(&start_offset.to_le_bytes());
            entry[base + 16..base + 20].copy_from_slice(&sig.to_le_bytes());
        };
        put_region(0, 0, 0, 0, 0, 0); // 引导/占位区（len=0 → is_sane=false，不参与上传）
        put_region(1, da1_buf as u32, da1.len() as u32, 0x00000000, 0, da1_sig.len() as u32);
        put_region(2, da2_buf as u32, da2.len() as u32, 0x10000000, 0, da2_sig.len() as u32);
        file[table_offset..table_offset + entry_size].copy_from_slice(&entry);
        (file, da1, da2)
    }

    fn write_temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("kun_mtk_da_test_{}_{}", std::process::id(), name));
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn parse_synthetic_v6_da() {
        let (file, da1, da2) = build_synthetic_da(0x6781, 0x8000, 0x0100);
        let path = write_temp("basic.bin", &file);
        let entries = parse_da_file(&path).unwrap();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert!(entry.v6);
        assert!(!entry.legacy);
        assert_eq!(entry.hw_code, 0x6781);
        assert_eq!(entry.hw_version, 0x8000);
        assert_eq!(entry.sw_version, 0x0100);
        let da1r = entry.da1().expect("DA1 region");
        assert_eq!(da1r.sig_len, 8);
        assert_eq!(da1r.start_addr, 0x00000000);
        let got = read_region(&path, da1r).unwrap();
        assert_eq!(got, da1);
        let da2r = entry.da2().expect("DA2 region");
        assert_eq!(da2r.start_addr, 0x10000000);
        assert_eq!(read_region(&path, da2r).unwrap(), da2);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn looks_like_da_file_detects_markers() {
        let (file, _, _) = build_synthetic_da(0x6781, 0x8000, 0);
        let path = write_temp("looks.bin", &file);
        assert!(looks_like_da_file(&path).unwrap());
        let junk = write_temp("junk.bin", b"not a da file at all, really");
        assert!(looks_like_da_file(&junk).is_err());
        let missing = std::path::Path::new("Z:\\definitely\\not\\exist.bin");
        assert!(looks_like_da_file(missing).is_err());
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(&junk).ok();
    }

    #[test]
    fn parse_rejects_too_small_file() {
        let path = write_temp("small.bin", &[0u8; 16]);
        let err = parse_da_file(&path).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn parse_rejects_bad_entry_count() {
        let (file, _, _) = build_synthetic_da(0x6781, 0x8000, 0);
        for bad in [0u32, 257u32] {
            let mut f = file.clone();
            f[0x68..0x6C].copy_from_slice(&bad.to_le_bytes());
            let path = write_temp(&format!("count{bad}.bin"), &f);
            let err = parse_da_file(&path).unwrap_err();
            assert_eq!(err.kind, ErrorKind::Protocol);
            std::fs::remove_file(&path).ok();
        }
    }

    #[test]
    fn parse_skips_entries_with_bad_magic() {
        let (mut file, _, _) = build_synthetic_da(0x6781, 0x8000, 0);
        // 抹掉唯一条目的 magic → 没有可用条目
        let table = K_DA_ENTRY_TABLE_OFFSET as usize;
        file[table..table + 2].fill(0x00);
        let path = write_temp("badmagic.bin", &file);
        let err = parse_da_file(&path).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
        assert!(err.message.contains("没有可用的 DA 条目"));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn read_region_rejects_out_of_bounds_region() {
        let (file, _, _) = build_synthetic_da(0x6781, 0x8000, 0);
        let path = write_temp("bounds.bin", &file);
        let insane = DaRegion { buf: 0x7FFF_FF00, len: 0x0000_0200, start_addr: 0, start_offset: 0, sig_len: 0 };
        assert!(!insane.is_sane(file.len() as u64));
        let err = read_region(&path, &insane).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn pick_for_hw_code_prefers_highest_hw_version() {
        let (file_a, _, _) = build_synthetic_da(0x6781, 0x5000, 0x0001);
        let (file_b, _, _) = build_synthetic_da(0x6781, 0x8000, 0x0000);
        // 手工拼一个两条目的 DA 文件太繁琐，直接测选择逻辑
        let path_a = write_temp("pick_a.bin", &file_a);
        let path_b = write_temp("pick_b.bin", &file_b);
        let entries_a = parse_da_file(&path_a).unwrap();
        let entries_b = parse_da_file(&path_b).unwrap();
        let joined: Vec<DaEntry> = entries_a.into_iter().chain(entries_b).collect();
        let picked = pick_for_hw_code(&joined, 0x6781).unwrap();
        assert_eq!(picked.hw_version, 0x8000);
        let err = pick_for_hw_code(&joined, 0x0000).unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound);
        assert!(err.message.contains("0x6781"));
        std::fs::remove_file(&path_a).ok();
        std::fs::remove_file(&path_b).ok();
    }

    #[test]
    fn region_zero_len_is_not_sane() {
        let r = DaRegion { buf: 0, len: 0, start_addr: 0, start_offset: 0, sig_len: 0 };
        assert!(!r.is_sane(1024));
        let r2 = DaRegion { buf: 100, len: 10, start_addr: 0, start_offset: 0, sig_len: 11 };
        assert!(!r2.is_sane(1024)); // sig_len > len
        let r3 = DaRegion { buf: u32::MAX, len: 2, start_addr: 0, start_offset: 0, sig_len: 0 };
        assert!(!r3.is_sane(1024)); // buf+len 溢出仍落在 u64 比较里
    }

    #[test]
    fn extract_emi_returns_empty_for_garbage() {
        assert!(extract_emi_from_preloader(b"no emi markers here").is_empty());
        assert!(extract_emi_from_preloader(&[]).is_empty());
    }

    #[test]
    fn extract_emi_bldr_at_start_returns_self() {
        let blob = b"MTK_BLOADER_INFO_v1 dram params";
        assert_eq!(extract_emi_from_preloader(blob), blob.to_vec());
    }

    #[test]
    fn legacy_entry_detection_by_second_entry_magic() {
        // 构造旧式文件：2 个 0xD8 条目，第二条目 magic 落在 0x6C+0xD8（legacy 探测点）
        let entry_size = K_DA_ENTRY_SIZE_LEGACY as usize;
        let table = K_DA_ENTRY_TABLE_OFFSET as usize;
        let payload = K_DA_ENTRY_TABLE_OFFSET as usize + 2 * entry_size;
        let mut file = vec![0u8; payload];
        file[..11].copy_from_slice(b"MTK_DA_v5 x");
        file[0x68..0x6C].copy_from_slice(&2u32.to_le_bytes());

        let build_entry = |hw_code: u16| -> Vec<u8> {
            let mut e = vec![0u8; entry_size];
            e[0x00..0x02].copy_from_slice(&K_DA_ENTRY_MAGIC.to_le_bytes());
            e[0x02..0x04].copy_from_slice(&hw_code.to_le_bytes());
            e[0x06..0x08].copy_from_slice(&0x1000u16.to_le_bytes()); // hw_version
            e[0x08..0x0A].copy_from_slice(&0x0200u16.to_le_bytes()); // pagesize @0x08 (legacy)
            // 0x0A..0x0C reserved3
            e[0x0C..0x0E].copy_from_slice(&0x0000u16.to_le_bytes()); // index @0x0C
            e[0x0E..0x10].copy_from_slice(&0x0001u16.to_le_bytes()); // count=1 @0x0E
            e[0x10..0x14].copy_from_slice(&0u32.to_le_bytes()); // buf
            e[0x14..0x18].copy_from_slice(&0u32.to_le_bytes()); // len (0 → skipped)
            e[0x18..0x1C].copy_from_slice(&0u32.to_le_bytes()); // addr
            e[0x1C..0x20].copy_from_slice(&0u32.to_le_bytes()); // start_offset
            e[0x20..0x24].copy_from_slice(&0u32.to_le_bytes()); // sig_len
            e
        };
        file[table..table + entry_size].copy_from_slice(&build_entry(0x6781));
        file[table + entry_size..payload].copy_from_slice(&build_entry(0x6782));
        let path = write_temp("legacy.bin", &file);
        let entries = parse_da_file(&path).unwrap();
        assert!(entries.iter().all(|e| e.legacy));
        assert_eq!(entries[0].hw_code, 0x6781);
        // region len==0 → da1() 仍然 Some（regions 数组有 1 项），只是 is_sane=false
        assert_eq!(entries[0].entry_region_count, 1);
        std::fs::remove_file(&path).ok();
    }

    /// 构造官方定长槽位（0xDC/条）的多条目 DA，槽内 region 数可以不同。
    fn build_multi_entry_da(hw_codes: &[(u16, u16)]) -> Vec<u8> {
        let table = K_DA_ENTRY_TABLE_OFFSET as usize;
        let stride = K_DA_ENTRY_SIZE as usize;
        let mut entries_blob = vec![0u8; hw_codes.len() * stride];
        let payload_base = table + entries_blob.len();
        let mut payload: Vec<u8> = Vec::new();

        for (i, (hw_code, hw_version)) in hw_codes.iter().enumerate() {
            let base = i * stride;
            let region_count = if i % 2 == 0 { 2usize } else { 4usize };
            let e = &mut entries_blob[base..base + stride];
            e[0x00..0x02].copy_from_slice(&K_DA_ENTRY_MAGIC.to_le_bytes());
            e[0x02..0x04].copy_from_slice(&hw_code.to_le_bytes());
            e[0x06..0x08].copy_from_slice(&hw_version.to_le_bytes());
            e[0x08..0x0A].copy_from_slice(&0x0100u16.to_le_bytes()); // sw_version
            e[0x0C..0x0E].copy_from_slice(&0x0200u16.to_le_bytes()); // pagesize
            e[0x12..0x14].copy_from_slice(&(region_count as u16).to_le_bytes());
            for r in 0..region_count {
                let rb = 0x14 + r * DA_ENTRY_REGION_BYTES as usize;
                // 每个 region 给一段独立 payload，方便断言 buf 偏移正确
                let body = vec![(i as u8).wrapping_add(r as u8); 16];
                let buf = (payload_base + payload.len()) as u32;
                payload.extend_from_slice(&body);
                e[rb..rb + 4].copy_from_slice(&buf.to_le_bytes());
                e[rb + 4..rb + 8].copy_from_slice(&(body.len() as u32).to_le_bytes());
                e[rb + 8..rb + 12].copy_from_slice(&0x1000u32.to_le_bytes());
            }
        }

        let mut file = vec![0u8; table];
        file[..b"MTK_DA_v6".len()].copy_from_slice(b"MTK_DA_v6");
        file[0x10..0x10 + b"MTK_DOWNLOAD_AGENT".len()].copy_from_slice(b"MTK_DOWNLOAD_AGENT");
        file[0x68..0x6C].copy_from_slice(&(hw_codes.len() as u32).to_le_bytes());
        file.extend_from_slice(&entries_blob);
        file.extend_from_slice(&payload);
        file
    }

    /// 非标准打包布局（测试兜底能力用）：每条只占头 + region 表，没有槽内保留区。
    fn build_packed_multi_entry_da(hw_codes: &[(u16, u16)]) -> Vec<u8> {
        let table = K_DA_ENTRY_TABLE_OFFSET as usize;
        let mut entries_blob: Vec<u8> = Vec::new();
        let mut offsets: Vec<usize> = Vec::new();
        for (i, _) in hw_codes.iter().enumerate() {
            offsets.push(entries_blob.len());
            let region_count = if i % 2 == 0 { 2usize } else { 4usize };
            let entry_len = 0x14 + region_count * DA_ENTRY_REGION_BYTES as usize;
            entries_blob.resize(offsets[i] + entry_len, 0);
        }
        let payload_base = table + entries_blob.len();
        let mut payload: Vec<u8> = Vec::new();
        for (i, (hw_code, hw_version)) in hw_codes.iter().enumerate() {
            let base = offsets[i];
            let region_count = if i % 2 == 0 { 2usize } else { 4usize };
            let e = &mut entries_blob[base..base + 0x14 + region_count * DA_ENTRY_REGION_BYTES as usize];
            e[0x00..0x02].copy_from_slice(&K_DA_ENTRY_MAGIC.to_le_bytes());
            e[0x02..0x04].copy_from_slice(&hw_code.to_le_bytes());
            e[0x06..0x08].copy_from_slice(&hw_version.to_le_bytes());
            e[0x08..0x0A].copy_from_slice(&0x0100u16.to_le_bytes());
            e[0x0C..0x0E].copy_from_slice(&0x0200u16.to_le_bytes());
            e[0x12..0x14].copy_from_slice(&(region_count as u16).to_le_bytes());
            for r in 0..region_count {
                let rb = 0x14 + r * DA_ENTRY_REGION_BYTES as usize;
                let body = vec![(i as u8).wrapping_add(r as u8); 16];
                let buf = (payload_base + payload.len()) as u32;
                payload.extend_from_slice(&body);
                e[rb..rb + 4].copy_from_slice(&buf.to_le_bytes());
                e[rb + 4..rb + 8].copy_from_slice(&(body.len() as u32).to_le_bytes());
                e[rb + 8..rb + 12].copy_from_slice(&0x1000u32.to_le_bytes());
            }
        }
        let mut file = vec![0u8; table];
        file[..b"MTK_DA_v6".len()].copy_from_slice(b"MTK_DA_v6");
        file[0x10..0x10 + b"MTK_DOWNLOAD_AGENT".len()].copy_from_slice(b"MTK_DOWNLOAD_AGENT");
        file[0x68..0x6C].copy_from_slice(&(hw_codes.len() as u32).to_le_bytes());
        file.extend_from_slice(&entries_blob);
        file.extend_from_slice(&payload);
        file
    }

    /// MT6893（Dimensity 1200）排在 AllInOne DA 的非首槽时也必须能被找到。
    /// 官方布局是定长 0xDC 槽位，前一条 region 少不代表下一条会前移。
    #[test]
    fn parses_multiple_entries_with_different_region_counts() {
        let codes = [(0x0950u16, 0x8A00u16), (0x6893, 0x8B00), (0x1234, 0x8C00)];
        let file = build_multi_entry_da(&codes);
        let path = write_temp("multi_entry.bin", &file);
        let entries = parse_da_file(&path).unwrap_or_else(|e| {
            panic!("多条目 DA 解析失败：{}", e.message)
        });

        assert_eq!(
            entries.len(),
            codes.len(),
            "只解析出 {} / {} 个条目 —— 说明又退回了固定步进。hw_codes={:?}",
            entries.len(),
            codes.len(),
            entries.iter().map(|e| format!("0x{:04X}", e.hw_code)).collect::<Vec<_>>()
        );
        for (i, (code, ver)) in codes.iter().enumerate() {
            assert_eq!(entries[i].hw_code, *code, "第 {i} 个条目 hw_code 错位");
            assert_eq!(entries[i].hw_version, *ver, "第 {i} 个条目 hw_version 错位");
        }

        // Dimensity 1200 在第二槽，不能被固定槽内保留区 0 字节提前截断。
        let picked = pick_for_hw_code(&entries, 0x6893).expect("应该能选到 0x6893 的条目");
        assert_eq!(picked.hw_code, 0x6893);

        std::fs::remove_file(&path).ok();
    }

    /// 定长槽位下 region 数不同也不能让后续条目错位。
    #[test]
    fn short_entry_does_not_desync_following_entries() {
        let codes = [(0x1111u16, 0x1u16), (0x2222, 0x2), (0x3333, 0x3)];
        let file = build_multi_entry_da(&codes);
        let path = write_temp("desync.bin", &file);
        let entries = parse_da_file(&path).unwrap();
        assert_eq!(entries.len(), 3, "条目数不对：{:?}",
            entries.iter().map(|e| format!("0x{:04X}", e.hw_code)).collect::<Vec<_>>());
        std::fs::remove_file(&path).ok();
    }

    /// 非标准紧密打包文件仍可解析（兜底不能破坏官方定长布局）。
    #[test]
    fn packed_nonstandard_layout_is_still_supported() {
        let codes = [(0x0950u16, 0x1u16), (0x6893, 0x2), (0x3333, 0x3)];
        let file = build_packed_multi_entry_da(&codes);
        let path = write_temp("packed.bin", &file);
        let entries = parse_da_file(&path).unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[1].hw_code, 0x6893);
        std::fs::remove_file(&path).ok();
    }

    /// 找不到 hw code 时，错误信息要列出**全部**可用条目（方便用户判断 DA 选错没）。
    #[test]
    fn missing_hw_code_lists_all_available() {
        let codes = [(0x6893u16, 0x1u16), (0x0950, 0x2), (0x7777, 0x3)];
        let file = build_multi_entry_da(&codes);
        let path = write_temp("missing.bin", &file);
        let entries = parse_da_file(&path).unwrap();
        let err = pick_for_hw_code(&entries, 0xABCD).unwrap_err();
        assert!(err.message.contains("0x6893"), "错误信息应列出 0x6893：{}", err.message);
        assert!(err.message.contains("0x0950"), "错误信息应列出 0x0950：{}", err.message);
        assert!(err.message.contains("0x7777"), "错误信息应列出 0x7777：{}", err.message);
        std::fs::remove_file(&path).ok();
    }
}
