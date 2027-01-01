//! Android boot 镜像解析（GKI 拆解用）。
//!
//! 覆盖到能做「从 boot.img 里把内核 / ramdisk / vmlinux 拆出来」为止：
//!   · **v0–v2**（老式 header，`ANDROID!` 魔数，page size 对齐）
//!   · **v3/v4**（GKI 起的 header，固定页 4096，vendor_boot 分家）
//!
//! 不做的事（明确不假装）：
//!   · 不反编译内核、不重新打包 boot（那要 mkbootimg + 完整 kernel 源码树）
//!   · 不解析 AVB / dm-verity 签名（那是另一套）
//!
//! 所有偏移都做边界检查：固件包里的镜像可能被截断，越界要报错，不能读出一片垃圾
//! 还当成内核。

use std::path::Path;

/// boot header 里的魔数（v0–v2 与 v3/v4 相同）。
pub const BOOT_MAGIC: &[u8; 8] = b"ANDROID!";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootHeaderKind {
    /// v0/v1/v2：带 page_size，内核/ramdisk 各自按 page 对齐
    Legacy(u32),
    /// v3/v4：固定 4096 页，头部 1584 字节
    V3,
    /// v4（多了 `boot_signature_size` 等字段，布局与 v3 相同）
    V4,
}

impl BootHeaderKind {
    pub fn label(self) -> String {
        match self {
            BootHeaderKind::Legacy(v) => format!("boot header v{v}"),
            BootHeaderKind::V3 => "boot header v3".to_string(),
            BootHeaderKind::V4 => "boot header v4".to_string(),
        }
    }
}

/// 解析出来的一个映像片段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub name: &'static str,
    pub offset: usize,
    pub size: usize,
}

impl Segment {
    /// 取出片段字节；越界时返回空切片而不是 panic（`parse` 已做边界校验，
    /// 这里兜底防止调用方拿过期/拼装的 Segment 直接切崩）。
    pub fn slice<'a>(&self, data: &'a [u8]) -> &'a [u8] {
        data.get(self.offset..self.offset.saturating_add(self.size))
            .unwrap_or(&[])
    }
}

/// 一次解析的结果。
#[derive(Debug, Clone)]
pub struct BootImage {
    pub kind: BootHeaderKind,
    /// 汇编出来的「页面大小」（v0–v2 来自 header，v3/v4 恒为 4096）
    pub page_size: u32,
    pub kernel: Segment,
    /// v0–v2：ramdisk 在 boot.img 里；v3/v4：ramdisk 在 init_boot / vendor_boot 里，
    /// 这里给的是本文件内的偏移（可能 size=0）。
    pub ramdisk: Segment,
    pub second: Option<Segment>,
    /// v3/v4 的 `vendor_boot` 版式标记
    pub is_gki: bool,
}

fn read_u32(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|s| {
        u32::from_le_bytes([s[0], s[1], s[2], s[3]])
    })
}

/// 判断这段字节像不像 boot 镜像（只查魔数）。
pub fn looks_like_boot(data: &[u8]) -> bool {
    data.len() >= 8 && &data[..8] == BOOT_MAGIC
}

fn align_up(value: usize, alignment: usize) -> usize {
    if alignment == 0 {
        return value;
    }
    value.div_ceil(alignment) * alignment
}

/// 解析 boot 镜像。
///
/// 失败情形（都返回 Err 而不是猜）：
///   · 魔数不对 / 文件太短
///   · page_size 不是 2 的幂或超出合理范围
///   · 任一段的 offset+size 超出文件长度
pub fn parse(data: &[u8]) -> Result<BootImage, String> {
    if !looks_like_boot(data) {
        return Err("不是 boot 镜像（魔数不是 ANDROID!）".to_string());
    }
    if data.len() < 48 {
        return Err("boot 镜像太短，头部都不完整".to_string());
    }

    let kernel_size = read_u32(data, 8).ok_or("读取 kernel_size 失败")? as usize;
    // header_version 在 v0 里这个位置是 unused，v1 起才有；v3/v4 在偏移 40
    let header_version = match read_u32(data, 40) {
        Some(v) if v <= 4 => v,
        _ => 0,
    };

    // v3/v4：固定 4096 页，布局与 v0–v2 / 字段偏移都不同：
    //   kernel_size @8, ramdisk_size @12, os_version @16（没有 second / page_size 字段）
    if header_version >= 3 {
        let page = 4096usize;
        let ramdisk_size = read_u32(data, 12).ok_or("读取 ramdisk_size 失败")? as usize;
        let kernel_offset = page;
        let ramdisk_offset = align_up(kernel_offset + kernel_size, page);
        let kind = if header_version == 4 { BootHeaderKind::V4 } else { BootHeaderKind::V3 };

        let kernel = Segment { name: "kernel", offset: kernel_offset, size: kernel_size };
        let ramdisk = Segment { name: "ramdisk", offset: ramdisk_offset, size: ramdisk_size };
        check_bounds(data, &kernel)?;
        check_bounds(data, &ramdisk)?;
        return Ok(BootImage {
            kind,
            page_size: page as u32,
            kernel,
            ramdisk,
            second: None,
            // v3/v4 + 没有 ramdisk = 典型的 GKI boot.img
            is_gki: ramdisk_size == 0,
        });
    }

    let kernel_addr = read_u32(data, 12).unwrap_or(0);
    let ramdisk_size = read_u32(data, 16).ok_or("读取 ramdisk_size 失败")? as usize;
    let _ramdisk_addr = read_u32(data, 20).unwrap_or(0);
    let second_size = read_u32(data, 24).unwrap_or(0) as usize;
    let _second_addr = read_u32(data, 28).unwrap_or(0);
    let _tags_addr = read_u32(data, 32).unwrap_or(0);
    let page_size_raw = read_u32(data, 36).unwrap_or(0);

    // v0–v2
    let page_size = if page_size_raw == 0 { 2048 } else { page_size_raw as usize };
    if !page_size.is_power_of_two() || !(512..=65536).contains(&page_size) {
        return Err(format!("page_size 异常：{page_size_raw}（应为 512..65536 的 2 的幂）"));
    }
    let kernel_offset = page_size;
    let ramdisk_offset = align_up(kernel_offset + kernel_size, page_size);
    let second_offset = align_up(ramdisk_offset + ramdisk_size, page_size);

    let kernel = Segment { name: "kernel", offset: kernel_offset, size: kernel_size };
    check_bounds(data, &kernel)?;
    let ramdisk = Segment { name: "ramdisk", offset: ramdisk_offset, size: ramdisk_size };
    check_bounds(data, &ramdisk)?;
    let second = if second_size > 0 {
        let seg = Segment { name: "second", offset: second_offset, size: second_size };
        check_bounds(data, &seg)?;
        Some(seg)
    } else {
        None
    };
    let _ = kernel_addr;

    Ok(BootImage {
        kind: BootHeaderKind::Legacy(header_version),
        page_size: page_size as u32,
        kernel,
        ramdisk,
        second,
        is_gki: header_version >= 2 && ramdisk_size == 0,
    })
}

fn check_bounds(data: &[u8], seg: &Segment) -> Result<(), String> {
    let end = seg
        .offset
        .checked_add(seg.size)
        .ok_or_else(|| format!("{} 偏移溢出", seg.name))?;
    if end > data.len() {
        return Err(format!(
            "{} 越界：需要读到 {} 字节，但文件只有 {} 字节（镜像被截断？）",
            seg.name,
            end,
            data.len()
        ));
    }
    Ok(())
}

/// 读文件并解析。
pub fn parse_file(path: &Path) -> Result<(BootImage, Vec<u8>), String> {
    let data = std::fs::read(path).map_err(|e| format!("读取 {} 失败：{e}", path.display()))?;
    let image = parse(&data)?;
    Ok((image, data))
}

/// 从内核映像里找 `Linux version` 字符串（做 GKI 时给个可核对的内核版本）。
pub fn kernel_version_string(kernel: &[u8]) -> Option<String> {
    // 内核镜像里 "Linux version " 后面跟着版本串，最多取 120 字节
    let needle = b"Linux version ";
    let pos = kernel.windows(needle.len()).position(|w| w == needle)?;
    let start = pos + needle.len();
    let tail = kernel.get(start..)?;
    let end = tail
        .iter()
        .position(|&b| b == b'\n' || b == 0)
        .unwrap_or(tail.len())
        .min(120);
    let text: String = tail[..end].iter().map(|&b| b as char).collect();
    let text = text.trim().to_string();
    if text.is_empty() { None } else { Some(text) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_v2(page: usize, kernel: &[u8], ramdisk: &[u8]) -> Vec<u8> {
        let mut header = vec![0u8; page];
        header[..8].copy_from_slice(BOOT_MAGIC);
        header[8..12].copy_from_slice(&(kernel.len() as u32).to_le_bytes());
        header[16..20].copy_from_slice(&(ramdisk.len() as u32).to_le_bytes());
        header[36..40].copy_from_slice(&(page as u32).to_le_bytes());
        header[40..44].copy_from_slice(&2u32.to_le_bytes());
        let mut out = header;
        out.extend_from_slice(kernel);
        out.resize(align_up(out.len(), page), 0);
        out.extend_from_slice(ramdisk);
        out.resize(align_up(out.len(), page), 0);
        out
    }

    #[test]
    fn parses_legacy_v2() {
        let kernel = b"kernel-bytes";
        let ramdisk = b"ramdisk-bytes";
        let img = build_v2(2048, kernel, ramdisk);
        let parsed = parse(&img).expect("应能解析");
        assert_eq!(parsed.kind, BootHeaderKind::Legacy(2));
        assert_eq!(parsed.page_size, 2048);
        assert_eq!(parsed.kernel.slice(&img), kernel);
        assert_eq!(parsed.ramdisk.slice(&img), ramdisk);
        assert!(!parsed.is_gki, "带 ramdisk 的不算 GKI");
    }

    #[test]
    fn v3_without_ramdisk_is_gki() {
        let page = 4096usize;
        let kernel = b"gki-kernel";
        let mut header = vec![0u8; page];
        header[..8].copy_from_slice(BOOT_MAGIC);
        header[8..12].copy_from_slice(&(kernel.len() as u32).to_le_bytes());
        header[16..20].copy_from_slice(&0u32.to_le_bytes());
        header[36..40].copy_from_slice(&0u32.to_le_bytes());
        header[40..44].copy_from_slice(&3u32.to_le_bytes());
        let mut img = header;
        img.extend_from_slice(kernel);
        img.resize(align_up(img.len(), page), 0);

        let parsed = parse(&img).expect("应能解析");
        assert_eq!(parsed.kind, BootHeaderKind::V3);
        assert_eq!(parsed.page_size, 4096);
        assert_eq!(parsed.kernel.slice(&img), kernel);
        assert!(parsed.is_gki);
    }

    #[test]
    fn parses_v3_with_ramdisk_at_offset_12() {
        // v3/v4 的 ramdisk_size 在偏移 12（不是 v0–v2 的 16）；偏移 16 是 os_version。
        let page = 4096usize;
        let kernel = b"gki-kernel";
        let ramdisk = b"init_boot-ramdisk";
        let mut header = vec![0u8; page];
        header[..8].copy_from_slice(BOOT_MAGIC);
        header[8..12].copy_from_slice(&(kernel.len() as u32).to_le_bytes());
        header[12..16].copy_from_slice(&(ramdisk.len() as u32).to_le_bytes());
        // os_version 通常是一个很大的数（如 0x0300_0000），不能被当成长度。
        header[16..20].copy_from_slice(&0x0300_0000u32.to_le_bytes());
        header[40..44].copy_from_slice(&3u32.to_le_bytes());
        let mut img = header;
        img.extend_from_slice(kernel);
        img.resize(align_up(img.len(), page), 0);
        img.extend_from_slice(ramdisk);
        img.resize(align_up(img.len(), page), 0);

        let parsed = parse(&img).expect("v3 应能解析");
        assert_eq!(parsed.kind, BootHeaderKind::V3);
        assert_eq!(parsed.kernel.slice(&img), kernel);
        assert_eq!(parsed.ramdisk.slice(&img), ramdisk);
        assert!(!parsed.is_gki);
        assert!(parsed.second.is_none());
    }

    #[test]
    fn zero_sized_ramdisk_still_checks_bounds() {
        // ramdisk_size=0 时若 ramdisk_offset 已超出文件长度，同样必须报错（否则 slice 会 panic）。
        let page = 4096usize;
        let mut header = vec![0u8; page];
        header[..8].copy_from_slice(BOOT_MAGIC);
        header[40..44].copy_from_slice(&3u32.to_le_bytes());
        // 文件只包含一个 page 的头，kernel 声称占满整页 → ramdisk_offset = 8192 越界。
        header[8..12].copy_from_slice(&(page as u32).to_le_bytes());
        assert!(parse(&header).is_err());
    }

    #[test]
    fn rejects_bad_magic_and_truncation() {
        assert!(parse(b"NOTABOOT").is_err());
        let img = build_v2(2048, b"kernel", b"ramdisk");
        // 砍掉尾巴 → 段越界
        let cut = &img[..img.len() - 4096];
        assert!(parse(cut).is_err(), "截断的镜像必须报错，不能静默返回垃圾");
    }

    #[test]
    fn rejects_absurd_page_size() {
        let mut header = vec![0u8; 512];
        header[..8].copy_from_slice(BOOT_MAGIC);
        header[36..40].copy_from_slice(&12345u32.to_le_bytes());
        assert!(parse(&header).is_err());
    }

    #[test]
    fn finds_kernel_version() {
        let kernel = b"....Linux version 5.15.94-android14 (builder@host)\n....";
        let v = kernel_version_string(kernel).expect("应找到版本串");
        assert!(v.starts_with("5.15.94-android14"));
    }
}
