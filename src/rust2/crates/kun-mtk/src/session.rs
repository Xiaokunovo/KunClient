//! `session` — 已引导 DA 会话的统一门面（XFlash V5 / XML V6 共用同一组操作）。
//!
//! 流程参考 penumbra 1.1.0（`da/xflash/da_protocol.rs`、`da/xml/da_protocol.rs`）：
//!   BROM 握手 → 选 DA 条目（按 hw code）→ `SEND_DA(DA1)` + `JUMP_DA(DA1)`
//!   → 端口交给 XFlash / XML 协议层 → stage-1 初始化 → EMI → `BOOT_TO(DA2)`
//!   → stage-2 初始化 → SLA 检查 → 探测存储（eMMC / UFS）。
//!
//! 之后的所有操作（读分区表、读/写/擦、重启）都经 [`DaSession`] 分派到对应协议。

use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;

use kun_core::{Error, ErrorKind, Result};

use crate::connection::Connection;
use crate::da::{RebootMode, XFlash, XmlDa};
use crate::da_file::{parse_da_file, pick_for_hw_code, read_region};
use crate::devinfo::{DaInfo, DevicePartition, StorageInfo};
use crate::gpt::{physical_gpt_partitions, preloader_partitions, GptTable};
use crate::port::CancelToken;
use crate::types::DaTarget;

/// DA 协议层变体。
pub enum DaProto {
    XFlash(XFlash),
    Xml(XmlDa),
}

/// 引导 DA 的配置（worker / CLI / UI 都通过它）。
#[derive(Clone, Default)]
pub struct BootConfig {
    /// DA 文件（`MTK_DOWNLOAD_AGENT` 或 `MTK_DA_v6`）。
    pub da_path: String,
    /// preloader 镜像（BROM 下 `InitExtRam` 需要它的 EMI 段；preloader 模式可留空）。
    pub preloader_path: String,
    /// 可选认证/签名文件（DA SLA 用）。
    pub auth_path: String,
    /// 强制按 XML V6 协议走（否则由 DA 文件头 `MTK_DA_v6` 决定）。
    pub force_xml: bool,
    /// 详细日志（DA 侧 DEBUG 级）。
    pub verbose: bool,
    /// DA 日志经 USB 输出（默认 UART）。
    pub usb_log: bool,
    pub cancel: CancelToken,
    pub log: Option<Arc<dyn Fn(&str, &str)>>,
    pub progress: Option<Arc<dyn Fn(u64, u64)>>,
}

impl BootConfig {
    fn emit_log(&self, level: &str, msg: impl AsRef<str>) {
        if let Some(log) = &self.log {
            log(level, msg.as_ref());
        }
    }
}

impl std::fmt::Debug for BootConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BootConfig")
            .field("da_path", &self.da_path)
            .field("preloader_path", &self.preloader_path)
            .field("auth_path", &self.auth_path)
            .field("force_xml", &self.force_xml)
            .finish()
    }
}

/// 一个已引导的 DA 会话。
pub struct DaSession {
    proto: DaProto,
    info: DaInfo,
    partitions: Option<Vec<DevicePartition>>,
}

impl DaSession {
    /// 协议名："XFlash" 或 "XML"。
    pub fn protocol_name(&self) -> &'static str {
        match &self.proto {
            DaProto::XFlash(_) => "XFlash",
            DaProto::Xml(_) => "XML",
        }
    }

    pub fn info(&self) -> &DaInfo {
        &self.info
    }

    pub fn storage(&self) -> Option<&StorageInfo> {
        self.info.storage.as_ref()
    }

    pub fn is_healthy(&self) -> bool {
        match &self.proto {
            DaProto::XFlash(x) => x.is_healthy(),
            DaProto::Xml(x) => x.is_healthy(),
        }
    }

    pub fn port_name(&self) -> String {
        match &self.proto {
            DaProto::XFlash(x) => x.port_name(),
            DaProto::Xml(x) => x.port_name(),
        }
    }

    pub fn close(&mut self) {
        match &mut self.proto {
            DaProto::XFlash(x) => x.close(),
            DaProto::Xml(x) => x.close(),
        }
    }

    /// 设备分区表（带缓存）。来源：preloader 两个物理区 + 设备 GPT；GPT 读不到时只给默认布局。
    pub fn get_partitions(&mut self) -> Result<Vec<DevicePartition>> {
        if let Some(parts) = &self.partitions {
            return Ok(parts.clone());
        }
        let Some(storage) = self.info.storage.clone() else {
            return Err(Error::new(
                ErrorKind::Protocol,
                "未能探测到存储类型（eMMC/UFS），无法读取设备分区表",
            ));
        };
        let parts = match &mut self.proto {
            DaProto::XFlash(x) => build_partition_list(&storage, |name| {
                let mut buf = Vec::new();
                match x.upload_partition(name, &mut buf) {
                    Ok(_) if !buf.is_empty() => Some(buf),
                    _ => None,
                }
            }),
            DaProto::Xml(x) => build_partition_list(&storage, |name| {
                let mut buf = Vec::new();
                match x.read_partition(name, &mut buf) {
                    Ok(_) if !buf.is_empty() => Some(buf),
                    _ => None,
                }
            }),
        };
        if !self.is_healthy() {
            return Err(Error::new(
                ErrorKind::Protocol,
                "读取设备分区表后 DA 会话失效：请重新连接设备",
            ));
        }
        self.partitions = Some(parts.clone());
        Ok(parts)
    }

    pub fn invalidate_partitions(&mut self) {
        self.partitions = None;
    }

    /// 按名字找分区（精确优先，其次忽略大小写）。
    pub fn find_partition(&mut self, name: &str) -> Result<DevicePartition> {
        let parts = self.get_partitions()?;
        if let Some(p) = parts.iter().find(|p| p.name == name) {
            return Ok(p.clone());
        }
        let lower = name.to_ascii_lowercase();
        if let Some(p) = parts.iter().find(|p| p.name.to_ascii_lowercase() == lower) {
            return Ok(p.clone());
        }
        let names: Vec<&str> = parts.iter().take(24).map(|p| p.name.as_str()).collect();
        Err(Error::new(
            ErrorKind::NotFound,
            format!(
                "设备分区表里没有名为「{name}」的分区（现有：{}{}）",
                names.join(", "),
                if parts.len() > names.len() { " …" } else { "" }
            ),
        ))
    }

    // ── 读 ────────────────────────────────────────────────────────────────────

    /// 按物理地址/分区类型读 `size` 字节。
    pub fn read_flash(
        &mut self,
        addr: u64,
        size: u64,
        target: &DaTarget,
        writer: &mut dyn Write,
    ) -> Result<()> {
        match &mut self.proto {
            DaProto::XFlash(x) => x.read_flash(addr, size, target, writer),
            DaProto::Xml(x) => {
                let section = XFlash::section_name(target);
                x.read_flash(addr, size, &section, writer)
            }
        }
    }

    /// 按设备分区读（用分区几何：地址 + 大小 + 目标区）。
    pub fn read_partition(&mut self, part: &DevicePartition, writer: &mut dyn Write) -> Result<()> {
        self.read_flash(part.address, part.size, &part.target, writer)
    }

    /// 按分区名让 DA 自己定位并读（`Upload` / `READ-PARTITION`）。
    pub fn read_partition_by_name(&mut self, name: &str, writer: &mut dyn Write) -> Result<u64> {
        match &mut self.proto {
            DaProto::XFlash(x) => x.upload_partition(name, writer),
            DaProto::Xml(x) => x.read_partition(name, writer),
        }
    }

    // ── 写 ────────────────────────────────────────────────────────────────────

    /// 按物理地址/分区类型写 `size` 字节（`reader` 不足部分由协议层补 0）。
    pub fn write_flash(
        &mut self,
        addr: u64,
        size: u64,
        target: &DaTarget,
        reader: &mut dyn Read,
    ) -> Result<()> {
        match &mut self.proto {
            DaProto::XFlash(x) => x.write_flash(addr, size, target, reader),
            DaProto::Xml(x) => {
                let section = XFlash::section_name(target);
                let mut padded = PaddedReader::new(reader, size);
                x.write_flash(addr, size, &section, &mut padded)
            }
        }
    }

    /// 按分区名写整分区（`Download` / `WRITE-PARTITION`）。
    pub fn write_partition_by_name(
        &mut self,
        name: &str,
        size: u64,
        reader: &mut dyn Read,
    ) -> Result<()> {
        match &mut self.proto {
            DaProto::XFlash(x) => x.download_partition(name, size, reader),
            DaProto::Xml(x) => {
                let mut padded = PaddedReader::new(reader, size);
                x.download_partition(name, size, &mut padded)
            }
        }
    }

    // ── 擦 ────────────────────────────────────────────────────────────────────

    /// 按物理地址/分区类型擦除 `size` 字节。
    pub fn erase_flash(&mut self, addr: u64, size: u64, target: &DaTarget) -> Result<()> {
        match &mut self.proto {
            DaProto::XFlash(x) => x.erase_flash(addr, size, target),
            DaProto::Xml(x) => {
                let section = XFlash::section_name(target);
                x.erase_flash(addr, size, &section)
            }
        }
    }

    /// 按分区名格式化（`FormatPartition` / `ERASE-PARTITION`）。
    pub fn format_partition_by_name(&mut self, name: &str, part_size: u64) -> Result<()> {
        match &mut self.proto {
            DaProto::XFlash(x) => x.format_partition(name, part_size),
            DaProto::Xml(x) => x.format_partition(name),
        }
    }

    // ── 重启 / 关机 ────────────────────────────────────────────────────────────

    pub fn reboot(&mut self, mode: RebootMode) -> Result<()> {
        match &mut self.proto {
            DaProto::XFlash(x) => x.reboot_device(mode),
            DaProto::Xml(x) => x.reboot_device(mode),
        }
    }

    pub fn shutdown(&mut self) -> Result<()> {
        match &mut self.proto {
            DaProto::XFlash(x) => x.shutdown_device(),
            DaProto::Xml(x) => x.shutdown_device(),
        }
    }
}

/// 组装分区列表：preloader×2 + GPT（PGPT 优先，其次 SGPT，都失败用默认布局）。
pub fn build_partition_list(
    storage: &StorageInfo,
    mut upload: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Vec<DevicePartition> {
    let mut partitions = preloader_partitions(storage);
    let mut gpt_parts: Vec<DevicePartition> = Vec::new();
    for gpt_name in ["PGPT", "SGPT"] {
        if let Some(data) = upload(gpt_name) {
            if let Some(gpt) = GptTable::parse(&data) {
                let parsed = gpt.to_partitions(storage);
                if !parsed.is_empty() {
                    gpt_parts = parsed;
                    break;
                }
            }
        }
    }
    if gpt_parts.is_empty() {
        gpt_parts = physical_gpt_partitions(storage);
    }
    partitions.append(&mut gpt_parts);
    partitions
}

/// 恰好产出 `remaining` 字节的读取器：底层的 EOF 之后补 0（XML `DOWNLOAD-FILE` 要求
/// 字节数与协商值完全一致）。
pub struct PaddedReader<'a> {
    inner: &'a mut dyn Read,
    remaining: u64,
}

impl<'a> PaddedReader<'a> {
    pub fn new(inner: &'a mut dyn Read, size: u64) -> Self {
        Self { inner, remaining: size }
    }
}

impl Read for PaddedReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let want = (buf.len() as u64).min(self.remaining) as usize;
        let mut filled = 0usize;
        while filled < want {
            match self.inner.read(&mut buf[filled..want]) {
                Ok(0) => {
                    buf[filled..want].fill(0);
                    filled = want;
                }
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        self.remaining -= filled as u64;
        Ok(filled)
    }
}

fn format_agent(bytes: &[u8]) -> String {
    let s: String = bytes
        .iter()
        .copied()
        .take_while(|&b| b != 0)
        .map(|b| if (0x20..0x7F).contains(&b) { b as char } else { '.' })
        .collect();
    let trimmed = s.trim().to_string();
    if trimmed.is_empty() || trimmed.contains("...") {
        bytes.iter().take(8).map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    } else {
        trimmed
    }
}

fn format_da_version(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let printable = bytes
        .iter()
        .filter(|&&b| b != 0)
        .all(|&b| (0x20..0x7F).contains(&b));
    if printable {
        String::from_utf8_lossy(bytes).trim_matches('\0').to_string()
    } else {
        bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }
}

/// 引导 DA：BROM 阶段（`SEND_DA` + `JUMP_DA`）→ 协议层 stage-1/2 → 存储探测。
///
/// `info.hw_code` 必须已填（来自 BROM 握手后的 `GET_HW_CODE`）；其余字段会在这里补全。
pub fn boot_with_da(mut conn: Connection, cfg: &BootConfig, mut info: DaInfo) -> Result<DaSession> {
    if cfg.da_path.is_empty() {
        return Err(Error::new(ErrorKind::InvalidInput, "未指定 DA 文件，无法引导 DA"));
    }
    let da_path = Path::new(&cfg.da_path);
    let entries = parse_da_file(da_path)?;
    let entry = pick_for_hw_code(&entries, info.hw_code)?.clone();
    let da1 = entry.da1().ok_or_else(|| {
        Error::new(ErrorKind::Protocol, "DA 条目里缺少 DA1 region（region[1]）")
    })?;
    let da2 = entry.da2().ok_or_else(|| {
        Error::new(ErrorKind::Protocol, "DA 条目里缺少 DA2 region（region[2]）")
    })?;
    let da1_data = read_region(da_path, da1)?;
    let da2_full = read_region(da_path, da2)?;
    let da2_sig = da2.sig_len as usize;
    let da2_data = da2_full[..da2_full.len().saturating_sub(da2_sig)].to_vec();
    let auth: Option<Vec<u8>> = if cfg.auth_path.is_empty() {
        None
    } else {
        Some(
            std::fs::read(&cfg.auth_path)
                .map_err(|e| Error::io(format!("无法读取认证/签名文件 {}：{e}", cfg.auth_path)))?,
        )
    };
    let use_xml = cfg.force_xml || entry.v6;
    cfg.emit_log(
        "info",
        format!(
            "选中 DA 条目：hw_code=0x{:04X}，hw_version=0x{:04X}，sw_version=0x{:04X}，协议={}",
            entry.hw_code,
            entry.hw_version,
            entry.sw_version,
            if use_xml { "XML V6" } else { "XFlash V5" }
        ),
    );

    // ── BROM：发 DA1 并跳转 ──────────────────────────────────────────────────
    conn.send_da(da1.start_addr, &da1_data, da1.sig_len)
        .map_err(|e| Error::new(e.kind, format!("发送 DA1 失败：{}", e.message)))?;
    conn.jump_da(da1.start_addr)
        .map_err(|e| Error::new(e.kind, format!("跳转 DA1 失败：{}", e.message)))?;
    let conn_type = conn.connection_type();
    let port = conn.into_port();

    let preloader_data: Option<Vec<u8>> = if cfg.preloader_path.is_empty() {
        None
    } else {
        Some(
            std::fs::read(&cfg.preloader_path)
                .map_err(|e| Error::io(format!("无法读取 preloader {}：{e}", cfg.preloader_path)))?,
        )
    };

    let proto: DaProto = if !use_xml {
        // ── XFlash V5 ───────────────────────────────────────────────────────
        let mut x = XFlash::new(port);
        if let Some(c) = &cfg.cancel {
            x.set_cancel(std::sync::Arc::clone(c));
        }
        if let Some(log) = cfg.log.clone() {
            x.set_log(Box::new(move |level: &str, msg: &str| log(level, msg)));
        }
        if let Some(p) = cfg.progress.clone() {
            x.set_progress(Box::new(move |done: u64, total: u64| p(done, total)));
        }
        // BROM 下 DA 日志恒用 INFO（DEBUG 会让 DA 挂起）
        let log_debug = cfg.verbose && conn_type != crate::port::ConnectionType::Brom;
        x.stage1_sync(log_debug, cfg.usb_log)
            .map_err(|e| Error::new(e.kind, format!("DA1 同步失败：{}", e.message)))?;
        x.handle_emi(preloader_data.as_deref())?;
        x.get_packet_length()?;
        x.boot_to(da2.start_addr as u64, &da2_data)
            .map_err(|e| Error::new(e.kind, format!("引导 DA2 失败：{}", e.message)))?;
        x.handle_sla(auth.as_deref())?;
        // DA2 起来后重新查询包长（更快）
        let _ = x.get_packet_length();
        info.da_version = format_da_version(&x.da_version().unwrap_or_default());
        info.connection_agent = format_agent(&x.connection_agent().unwrap_or_default());
        info.storage = x.detect_storage();
        info.protocol = "XFlash".to_string();
        DaProto::XFlash(x)
    } else {
        // ── XML V6 ──────────────────────────────────────────────────────────
        let mut x = XmlDa::new(port);
        if let Some(c) = &cfg.cancel {
            x.set_cancel(std::sync::Arc::clone(c));
        }
        if let Some(log) = cfg.log.clone() {
            x.set_log(Box::new(move |level: &str, msg: &str| log(level, msg)));
        }
        if let Some(p) = cfg.progress.clone() {
            x.set_progress(Box::new(move |done: u64, total: u64| p(done, total)));
        }
        x.set_verbose(cfg.verbose);
        x.set_usb_log(cfg.usb_log);
        x.upload_stage1()
            .map_err(|e| Error::new(e.kind, format!("XML DA stage-1 初始化失败：{}", e.message)))?;
        x.boot_to(da2.start_addr as u64, &da2_data)
            .map_err(|e| Error::new(e.kind, format!("引导 XML DA2 失败：{}", e.message)))?;
        x.stage2_init()?;
        x.handle_sla(auth.as_deref())?;
        info.storage = match x.get_hw_info() {
            Ok(resp) => crate::da::xml::parse_xml_storage(&resp).map(StorageInfo::from),
            Err(_) => None,
        };
        info.da_version = "XML V6".to_string();
        info.connection_agent = "XML".to_string();
        info.protocol = "XML".to_string();
        DaProto::Xml(x)
    };

    cfg.emit_log(
        "success",
        format!(
            "DA 已启动：{}，存储={}，DA 版本={}，连接代理={}",
            info.protocol,
            info.storage.as_ref().map(|s| s.kind_name()).unwrap_or("未探测到"),
            if info.da_version.is_empty() { "(未知)" } else { info.da_version.as_str() },
            if info.connection_agent.is_empty() { "(未知)" } else { info.connection_agent.as_str() },
        ),
    );

    Ok(DaSession {
        proto,
        info,
        partitions: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devinfo::EmmcStorageInfo;
    use crate::gpt::GPT_SIZE;

    fn emmc() -> StorageInfo {
        StorageInfo::Emmc(EmmcStorageInfo {
            block_size: 512,
            boot1_size: 0x40_0000,
            boot2_size: 0x40_0000,
            rpmb_size: 0,
            gp_sizes: [0; 4],
            user_size: 0x100_0000,
            cid: vec![],
        })
    }

    fn pgpt_with_boot() -> Vec<u8> {
        let mut data = vec![0u8; GPT_SIZE as usize];
        let off = 512;
        data[off..off + 8].copy_from_slice(b"EFI PART");
        data[off + 72..off + 80].copy_from_slice(&2u64.to_le_bytes());
        data[off + 80..off + 84].copy_from_slice(&128u32.to_le_bytes());
        data[off + 84..off + 88].copy_from_slice(&128u32.to_le_bytes());
        let e = 2 * 512;
        data[e + 32..e + 40].copy_from_slice(&0x400u64.to_le_bytes());
        data[e + 40..e + 48].copy_from_slice(&0x7FFu64.to_le_bytes());
        for (j, unit) in "boot".encode_utf16().enumerate() {
            data[e + 56 + j * 2..e + 56 + j * 2 + 2].copy_from_slice(&unit.to_le_bytes());
        }
        data
    }

    /// 模拟真实 SGPT 布局：条目数组在开头，头在最后一个 4K 扇区（sector_size=4096）。
    fn sgpt_with_boot() -> Vec<u8> {
        let mut data = vec![0u8; GPT_SIZE as usize];
        let off = data.len() - 4096;
        data[off..off + 8].copy_from_slice(b"EFI PART");
        data[off + 80..off + 84].copy_from_slice(&128u32.to_le_bytes());
        data[off + 84..off + 88].copy_from_slice(&128u32.to_le_bytes());
        let e = 0usize;
        data[e + 32..e + 40].copy_from_slice(&4u64.to_le_bytes());
        data[e + 40..e + 48].copy_from_slice(&5u64.to_le_bytes());
        for (j, unit) in "boot".encode_utf16().enumerate() {
            data[e + 56 + j * 2..e + 56 + j * 2 + 2].copy_from_slice(&unit.to_le_bytes());
        }
        data
    }

    #[test]
    fn build_partition_list_prefers_pgpt_then_falls_back() {
        let s = emmc();
        let parts = build_partition_list(&s, |name| {
            (name == "PGPT").then(pgpt_with_boot)
        });
        let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["preloader", "preloader_backup", "boot"]);

        // PGPT 读不到但 SGPT 可读
        let parts = build_partition_list(&s, |name| (name == "SGPT").then(sgpt_with_boot));
        assert!(parts.iter().any(|p| p.name == "boot" && p.source == "SGPT"));

        // 都读不到 → 默认布局
        let parts = build_partition_list(&s, |_| None);
        let names: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["preloader", "preloader_backup", "PGPT", "SGPT"]);
        assert!(parts.last().unwrap().address == 0x100_0000 - GPT_SIZE);
    }

    #[test]
    fn padded_reader_pads_eof_with_zeros_and_exact_length() {
        let mut src: &[u8] = b"abc";
        let mut r = PaddedReader::new(&mut src, 8);
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"abc\0\0\0\0\0");
        // 再次 read 返回 0
        let mut one = [0u8; 1];
        assert_eq!(r.read(&mut one).unwrap(), 0);
    }

    #[test]
    fn padded_reader_truncates_oversized_source() {
        let mut src: &[u8] = b"0123456789";
        let mut r = PaddedReader::new(&mut src, 4);
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"0123");
    }

    #[test]
    fn format_helpers() {
        assert_eq!(format_agent(b"preloader\0"), "preloader");
        assert_eq!(format_agent(b"DA"), "DA");
        assert_eq!(format_da_version(b"5.0\0"), "5.0");
        assert_eq!(format_da_version(&[4, 1, 0, 0]), "04 01 00 00");
        assert_eq!(format_da_version(&[]), "");
    }
}