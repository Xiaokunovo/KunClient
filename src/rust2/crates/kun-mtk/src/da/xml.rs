//! `da::xml` — XML V6（`MTK_DA_v6`）DA 协议。
//!
//! 协议行为参考 penumbra 1.1.0（`da/xml/{xml_lib,da_protocol,flash,cmds}.rs`），
//! 独立实现，未拷贝其源码。要点：
//!   · 命令是 `<da><version>…</version><command>CMD:XXX</command>…</da>\0` 文本，用
//!     12 字节 Flow 帧发出（与 XFlash 共用帧格式），**命令帧本身不回状态**；
//!   · 每条命令前后有生命周期帧：`CMD:START`（主机等设备发 → 回 `OK\0`）；
//!     结束时主机等 `CMD:END` → 回 `OK\0`；
//!   · 数据帧、进度帧都是 XML 文本，主机对每帧回 `OK\0` / `OK@<值>\0`。

use std::io::{Read, Write};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use kun_core::{Error, ErrorKind, Result};

use crate::da::xflash::{HEADER_SIZE, XFLASH_MAGIC};
use crate::da::RebootMode;
use crate::port::{check_cancel, CancelToken, Port};
use crate::types::{LogFn, ProgressFn};

pub const CMD_START: &[u8] = b"<command>CMD:START</command>";
pub const CMD_END: &[u8] = b"<command>CMD:END</command>";
pub const HOST_CMDS: &str =
    "CMD:DOWNLOAD-FILE^1@CMD:FILE-SYS-OPERATION^1@CMD:PROGRESS-REPORT^1@CMD:UPLOAD-FILE^1@";

const MAX_FRAME_LEN: u32 = 64 * 1024 * 1024;
const DATA_TIMEOUT_MS: u64 = 120_000;

/// `CMD:FILE-SYS-OPERATION` 的应答值。
#[derive(Debug, Clone, Copy)]
pub enum FileSystemOp {
    MkDir,
    Exists,
    FileSize(u64),
    RemoveAll,
}

impl FileSystemOp {
    pub fn value_text(&self) -> String {
        match self {
            FileSystemOp::MkDir => "MKDIR\u{0}".to_string(),
            FileSystemOp::Exists => "NOT-EXISTS\u{0}".to_string(),
            FileSystemOp::FileSize(size) => format!("{size:X}"),
            FileSystemOp::RemoveAll => "REMOVE-ALL\u{0}".to_string(),
        }
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// 拼 XML 命令（与 penumbra `create_cmd` 同构：`<arg>` 段在前，命名段在后）。
fn build_cmd(name: &str, version: &str, args: &[(&str, String)], sections: &[(&str, Vec<(&str, String)>)]) -> String {
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><da><version>{version}</version><command>CMD:{name}</command>"
    );
    if !args.is_empty() {
        xml.push_str("<arg>");
        for (tag, value) in args {
            xml.push_str(&format!("<{tag}>{}</{tag}>", xml_escape(value)));
        }
        xml.push_str("</arg>");
    }
    for (section, fields) in sections {
        xml.push_str(&format!("<{section}>"));
        for (tag, value) in fields {
            xml.push_str(&format!("<{tag}>{}</{tag}>", xml_escape(value)));
        }
        xml.push_str(&format!("</{section}>"));
    }
    xml.push_str("</da>\u{0}");
    xml
}

// ── 命令模板 ────────────────────────────────────────────────────────────────

pub fn cmd_set_runtime_parameter(initialize_dram: bool, log_debug: bool, usb_log: bool) -> String {
    let args = vec![
        ("checksum_level", "NONE".to_string()),
        ("battery_exist", "AUTO-DETECT".to_string()),
        ("da_log_level", if log_debug { "DEBUG" } else { "INFO" }.to_string()),
        ("log_channel", if usb_log { "USB" } else { "UART" }.to_string()),
        ("system_os", "LINUX".to_string()),
    ];
    let sections = vec![(
        "adv",
        vec![("initialize_dram", if initialize_dram { "YES" } else { "NO" }.to_string())],
    )];
    build_cmd("SET-RUNTIME-PARAMETER", "1.1", &args, &sections)
}

pub fn cmd_host_supported_commands() -> String {
    let args = vec![("host_capability", HOST_CMDS.to_string())];
    build_cmd("HOST-SUPPORTED-COMMANDS", "1.0", &args, &[])
}

pub fn cmd_notify_init_hw() -> String {
    build_cmd("NOTIFY-INIT-HW", "1.0", &[], &[])
}

pub fn cmd_set_host_info(info: &str) -> String {
    let args = vec![("info", info.to_string())];
    build_cmd("SET-HOST-INFO", "1.0", &args, &[])
}

pub fn cmd_get_sys_property(key: &str) -> String {
    let args = vec![
        ("key", key.to_string()),
        ("target_file", "MEM://0x0:0x200000".to_string()),
    ];
    build_cmd("GET-SYS-PROPERTY", "1.0", &args, &[])
}

pub fn cmd_get_hw_info() -> String {
    let args = vec![("target_file", "MEM://0x0:0x200000".to_string())];
    build_cmd("GET-HW-INFO", "1.0", &args, &[])
}

pub fn cmd_boot_to(addr: u64, len: u64) -> String {
    let args = vec![
        ("at_address", format!("0x{addr:x}")),
        ("jmp_address", format!("0x{addr:x}")),
        ("source_file", format!("MEM://0x0:0x{len:x}")),
    ];
    build_cmd("BOOT-TO", "1.0", &args, &[])
}

pub fn cmd_read_partition(part_name: &str) -> String {
    let args = vec![
        ("partition", part_name.to_string()),
        ("target_file", format!("{part_name}.bin")),
    ];
    build_cmd("READ-PARTITION", "1.0", &args, &[])
}

pub fn cmd_read_flash(section: &str, length: u64, offset: u64) -> String {
    let args = vec![
        ("partition", section.to_string()),
        ("target_file", section.to_string()),
        ("length", format!("0x{length:X}")),
        ("offset", format!("0x{offset:X}")),
    ];
    build_cmd("READ-FLASH", "1.0", &args, &[])
}

pub fn cmd_write_partition(part_name: &str) -> String {
    let args = vec![
        ("partition", part_name.to_string()),
        ("source_file", format!("{part_name}.bin")),
    ];
    build_cmd("WRITE-PARTITION", "1.0", &args, &[])
}

pub fn cmd_write_flash(section: &str, length: u64, offset: u64) -> String {
    let args = vec![
        ("partition", section.to_string()),
        ("source_file", format!("MEM:\\0x0:0x{length:X}")),
        ("offset", format!("0x{offset:X}")),
    ];
    build_cmd("WRITE-FLASH", "1.0", &args, &[])
}

pub fn cmd_erase_partition(part_name: &str) -> String {
    let args = vec![("partition", part_name.to_string())];
    build_cmd("ERASE-PARTITION", "1.0", &args, &[])
}

pub fn cmd_erase_flash(section: &str, length: u64, offset: u64) -> String {
    let args = vec![
        ("partition", section.to_string()),
        ("length", format!("0x{length:X}")),
        ("offset", format!("0x{offset:X}")),
    ];
    build_cmd("ERASE-FLASH", "1.0", &args, &[])
}

pub fn cmd_reboot(action: &str) -> String {
    let args = vec![("action", action.to_string())];
    build_cmd("REBOOT", "1.0", &args, &[])
}

pub fn cmd_set_boot_mode(mode: &str) -> String {
    let args = vec![
        ("mode", mode.to_string()),
        ("connect_type", "USB".to_string()),
        ("mobile_log", "ON".to_string()),
        ("adb", "ON".to_string()),
    ];
    build_cmd("SET-BOOT-MODE", "1.0", &args, &[])
}

pub fn cmd_security_set_flash_policy(source: &str) -> String {
    let args = vec![("source_file", source.to_string())];
    build_cmd("SECURITY-SET-FLASH-POLICY", "1.0", &args, &[])
}

// ── 简易 XML 取值 ───────────────────────────────────────────────────────────

/// 取 `<tag>…</tag>` 的文本（第一个匹配）。找不到返回 None。
pub fn tag_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let rest = &xml[start..];
    let end = rest.find(&close)?;
    Some(rest[..end].to_string())
}

pub fn tag_u64(xml: &str, tag: &str) -> Option<u64> {
    let text = tag_text(xml, tag)?;
    let t = text.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<u64>().ok()
    }
}

/// 取某个块（如 `<emmc>…</emmc>`）内部的文本，避免同名 tag 串台。
fn block_text<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let rest = &xml[start..];
    let end = rest.find(&close)?;
    Some(&rest[..end])
}

fn window_contains(data: &[u8], needle: &[u8]) -> bool {
    data.windows(needle.len()).any(|w| w == needle)
}

/// XML V6 会话。
pub struct XmlDa {
    port: Box<dyn Port>,
    write_packet_length: u32,
    timeout_ms: u64,
    cancel: CancelToken,
    log: Option<LogFn>,
    progress: Option<ProgressFn>,
    healthy: bool,
    closed: bool,
    verbose: bool,
    usb_log: bool,
}

impl XmlDa {
    pub fn new(port: Box<dyn Port>) -> Self {
        Self {
            port,
            write_packet_length: 0x8000,
            timeout_ms: 15_000,
            cancel: None,
            log: None,
            progress: None,
            healthy: true,
            closed: false,
            verbose: false,
            usb_log: false,
        }
    }

    pub fn set_cancel(&mut self, flag: Arc<AtomicBool>) {
        self.cancel = Some(flag);
    }

    pub fn set_log(&mut self, log: LogFn) {
        self.log = Some(log);
    }

    pub fn set_progress(&mut self, progress: ProgressFn) {
        self.progress = Some(progress);
    }

    pub fn set_timeout_ms(&mut self, ms: u64) {
        self.timeout_ms = ms.max(200);
    }

    pub fn set_verbose(&mut self, verbose: bool) {
        self.verbose = verbose;
    }

    pub fn set_usb_log(&mut self, usb_log: bool) {
        self.usb_log = usb_log;
    }

    pub fn port_name(&self) -> String {
        self.port.get_port_name()
    }

    pub fn is_healthy(&self) -> bool {
        self.healthy && !self.closed
    }

    pub fn ensure_healthy(&self) -> Result<()> {
        if !self.healthy {
            return Err(Error::new(
                ErrorKind::Protocol,
                "XML DA 会话已失效（之前的帧/应答异常，或已取消）：请重新连接设备",
            ));
        }
        if self.closed {
            return Err(Error::new(ErrorKind::Transport, "XML DA 会话已关闭"));
        }
        Ok(())
    }

    fn poison(&mut self, e: Error) -> Error {
        self.healthy = false;
        e
    }

    pub fn emit_log(&self, level: &str, msg: impl AsRef<str>) {
        if let Some(log) = &self.log {
            log(level, msg.as_ref());
        }
    }

    pub fn emit_progress(&self, done: u64, total: u64) {
        if let Some(p) = &self.progress {
            p(done, total);
        }
    }

    pub fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            self.port.close();
        }
    }

    // ── 帧读写 ────────────────────────────────────────────────────────────────

    fn send(&mut self, data: &[u8]) -> Result<()> {
        self.ensure_healthy()?;
        let mut hdr = [0u8; HEADER_SIZE];
        hdr[0..4].copy_from_slice(&XFLASH_MAGIC.to_le_bytes());
        hdr[4..8].copy_from_slice(&1u32.to_le_bytes()); // Flow
        hdr[8..12].copy_from_slice(&(data.len() as u32).to_le_bytes());
        if let Err(e) = self.port.write_all(&hdr) {
            return Err(self.poison(e));
        }
        let chunk = self.write_packet_length.max(0x400) as usize;
        let mut pos = 0usize;
        while pos < data.len() {
            let end = (pos + chunk).min(data.len());
            if let Err(e) = self.port.write_all(&data[pos..end]) {
                return Err(self.poison(e));
            }
            pos = end;
        }
        Ok(())
    }

    /// 读下一帧原始 `(datatype, payload)`。不 poison（由调用方决定超时是否可容忍）。
    fn read_frame_raw(&mut self, timeout_ms: u64) -> Result<(u32, Vec<u8>)> {
        check_cancel(&self.cancel)?;
        let _ = self.port.set_timeout(Some(Duration::from_millis(timeout_ms)));
        let mut hdr = [0u8; HEADER_SIZE];
        self.port.read_exact(&mut hdr)?;
        let magic = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let datatype = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let length = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
        if magic != XFLASH_MAGIC {
            return Err(Error::new(
                ErrorKind::Protocol,
                format!("XML DA 帧头魔数错误：0x{magic:08X}（期望 0x{XFLASH_MAGIC:08X}）"),
            ));
        }
        if length > MAX_FRAME_LEN {
            return Err(Error::new(ErrorKind::Protocol, format!("XML DA 帧长度异常：0x{length:X}")));
        }
        let mut payload = vec![0u8; length as usize];
        if length > 0 {
            self.port.read_exact(&mut payload)?;
        }
        Ok((datatype, payload))
    }

    /// 读一个 Flow 帧 payload；跳过并记录 Message（日志）帧。
    pub fn read_data(&mut self) -> Result<Vec<u8>> {
        self.read_data_timeout(self.timeout_ms)
    }

    fn read_data_timeout(&mut self, timeout_ms: u64) -> Result<Vec<u8>> {
        self.ensure_healthy()?;
        loop {
            let (datatype, payload) = match self.read_frame_raw(timeout_ms) {
                Ok(v) => v,
                Err(e) => {
                    if e.kind == ErrorKind::Timeout || e.kind == ErrorKind::Cancelled {
                        return Err(e);
                    }
                    return Err(self.poison(e));
                }
            };
            if datatype == 1 {
                return Ok(payload);
            }
            if datatype == 2 {
                let text = if payload.len() > 4 {
                    String::from_utf8_lossy(&payload[4..]).trim().to_string()
                } else {
                    String::new()
                };
                if !text.is_empty() {
                    self.emit_log("info", format!("[DA] {text}"));
                    continue;
                }
                continue;
            }
            return Err(self.poison(Error::new(
                ErrorKind::Protocol,
                format!("XML DA 帧 datatype 未知：{datatype}"),
            )));
        }
    }

    // ── 应答 / 生命周期 ────────────────────────────────────────────────────────

    /// 主机应答：`OK\0` 或 `OK@<值>\0`。
    pub fn ack(&mut self, value: Option<usize>) -> Result<()> {
        match value {
            Some(v) => self.send(format!("OK@{v}\0").as_bytes()),
            None => self.send(b"OK\0"),
        }
    }

    /// 读设备应答：接受 `OK\0` 与 `OK@0x0\0`；`ERR!…` 带原文报错。
    pub fn read_ack(&mut self) -> Result<()> {
        let resp = self.read_data()?;
        let text = String::from_utf8_lossy(&resp);
        let t = text.trim_end_matches('\0').trim();
        if t == "OK" || t == "OK@0x0" {
            return Ok(());
        }
        if let Some(reason) = t.strip_prefix("ERR!") {
            // 命令级拒绝：设备完整回了一帧，流仍然同步，不毒化会话。
            return Err(Error::new(ErrorKind::Protocol, format!("XML DA 报错：ERR!{reason}")));
        }
        Err(self.poison(Error::new(
            ErrorKind::Protocol,
            format!("XML DA 应答无法识别：{}", t.chars().take(120).collect::<String>()),
        )))
    }

    /// 等生命周期帧（`CMD:START` / `CMD:END`）。超时视为设备没发（宽容）；
    /// 收到 `<result>ERR</result>` → 回 ACK 后判失败。
    fn check_lifetime(&mut self, pattern: &[u8]) -> Result<bool> {
        self.ensure_healthy()?;
        let data = match self.read_data_timeout(self.timeout_ms.min(3000)) {
            Ok(d) => d,
            Err(e) if e.kind == ErrorKind::Timeout => return Ok(true),
            Err(e) => return Err(e),
        };
        if window_contains(&data, b"<result>ERR</result>") {
            self.ack(None)?;
            return Ok(false);
        }
        Ok(window_contains(&data, pattern))
    }

    pub fn lifetime_ack(&mut self, pattern: &[u8]) -> Result<()> {
        if !self.check_lifetime(pattern)? {
            let what = if pattern == CMD_START { "CMD:START" } else { "CMD:END" };
            return Err(self.poison(Error::new(
                ErrorKind::Protocol,
                format!("XML DA 拒绝命令生命周期（未收到 {what} 或返回 <result>ERR</result>）"),
            )));
        }
        self.ack(None)
    }

    /// 发一条 XML 命令：等 `CMD:START` → 回 ACK → 发 XML → 读 `OK` 应答。
    pub fn send_cmd(&mut self, xml: &str) -> Result<()> {
        self.lifetime_ack(CMD_START)?;
        self.send(xml.as_bytes())?;
        self.read_ack()
    }

    /// 发命令 + 等 `CMD:END` 并回 ACK。
    pub fn send_cmd_ext(&mut self, xml: &str) -> Result<()> {
        self.send_cmd(xml)?;
        self.lifetime_ack(CMD_END)
    }

    // ── 文件传输 / 进度 / 文件系统 ───────────────────────────────────────────────

    /// 主机 → 设备传文件（`CMD:DOWNLOAD-FILE`）。`reader` 必须恰好能读出 `size` 字节。
    pub fn download_file(&mut self, size: u64, reader: &mut dyn Read) -> Result<()> {
        let resp = self.read_data()?;
        let resp_string = String::from_utf8_lossy(&resp).into_owned();
        if tag_text(&resp_string, "command").as_deref() != Some("CMD:DOWNLOAD-FILE") {
            return Err(self.poison(Error::new(
                ErrorKind::Protocol,
                "期望设备发 CMD:DOWNLOAD-FILE（下载文件协商）",
            )));
        }
        self.ack(None)?;
        self.ack(Some(size as usize))?;
        self.read_ack()?;
        let packet_length = tag_u64(&resp_string, "packet_length").unwrap_or(0x8000).clamp(0x400, 0x40000) as usize;

        self.emit_progress(0, size);
        let mut buf = vec![0u8; packet_length];
        let mut sent = 0u64;
        while sent < size {
            check_cancel(&self.cancel)?;
            let to_send = (packet_length as u64).min(size - sent) as usize;
            if let Err(e) = reader.read_exact(&mut buf[..to_send]) {
                return Err(Error::io(format!(
                    "读取本地镜像失败（在 0x{sent:X} 处还差 0x{:X} 字节）：{e}",
                    size - sent
                )));
            }
            self.ack(Some(0))?;
            self.read_ack()?;
            self.send(&buf[..to_send])?;
            self.read_ack()?;
            sent += to_send as u64;
            self.emit_progress(sent, size);
        }
        Ok(())
    }

    /// 设备 → 主机传文件（`CMD:UPLOAD-FILE`）。返回收到的字节数。
    pub fn upload_file(&mut self, writer: &mut dyn Write) -> Result<u64> {
        let resp = self.read_data()?;
        let resp_string = String::from_utf8_lossy(&resp).into_owned();
        if tag_text(&resp_string, "command").as_deref() != Some("CMD:UPLOAD-FILE") {
            return Err(self.poison(Error::new(
                ErrorKind::Protocol,
                "期望设备发 CMD:UPLOAD-FILE（上传文件协商）",
            )));
        }
        self.ack(None)?;
        let length_resp = self.read_data()?;
        let length_str = String::from_utf8_lossy(&length_resp).into_owned();
        let trimmed = length_str.trim_end_matches('\0').trim();
        let hex = trimmed.strip_prefix("OK@0x").ok_or_else(|| {
            self.poison(Error::new(
                ErrorKind::Protocol,
                format!("上传文件长度应答格式错误（期望 OK@0x<hex>\\0）：{trimmed}"),
            ))
        })?;
        let size = u64::from_str_radix(hex, 16).map_err(|_| {
            self.poison(Error::new(ErrorKind::Protocol, format!("上传文件长度不是合法十六进制：{hex}")))
        })?;
        self.ack(None)?;
        let packet_length = tag_u64(&resp_string, "packet_length").unwrap_or(0x8000).clamp(0x400, 0x40000) as usize;

        self.emit_progress(0, size);
        let mut received = 0u64;
        while received < size {
            check_cancel(&self.cancel)?;
            self.read_ack()?;
            self.ack(None)?;
            let data = self.read_data()?;
            writer
                .write_all(&data)
                .map_err(|e| Error::io(format!("写入本地文件失败：{e}")))?;
            self.ack(None)?;
            received += data.len() as u64;
            self.emit_progress(received, size);
            if data.len() > packet_length {
                return Err(self.poison(Error::new(
                    ErrorKind::Protocol,
                    format!("设备发来的数据帧超过协商的 packet_length（{} > {packet_length}）", data.len()),
                )));
            }
        }
        Ok(received)
    }

    /// 进度报告：等 `CMD:PROGRESS-REPORT` → ACK → 循环读 `OK!PROGRESS@n` 直到 `OK!EOT`。
    pub fn progress_report(&mut self) -> Result<()> {
        let resp = self.read_data_timeout(DATA_TIMEOUT_MS)?;
        let resp_string = String::from_utf8_lossy(&resp).into_owned();
        if tag_text(&resp_string, "command").as_deref() != Some("CMD:PROGRESS-REPORT") {
            return Err(self.poison(Error::new(
                ErrorKind::Protocol,
                "期望设备发 CMD:PROGRESS-REPORT（进度报告）",
            )));
        }
        self.ack(None)?;
        loop {
            check_cancel(&self.cancel)?;
            let frame = self.read_data_timeout(DATA_TIMEOUT_MS)?;
            self.ack(None)?;
            let s = String::from_utf8_lossy(&frame);
            let t = s.trim_end_matches('\0').trim();
            if t == "OK!EOT" {
                break;
            }
            if let Some(prog) = t.strip_prefix("OK!PROGRESS@") {
                if let Ok(p) = prog.trim().parse::<u64>() {
                    self.emit_progress(p, 100);
                }
            }
        }
        self.emit_progress(100, 100);
        Ok(())
    }

    /// 应答设备的 `CMD:FILE-SYS-OPERATION`（模拟文件系统）。
    pub fn file_system_op(&mut self, op: FileSystemOp) -> Result<()> {
        let resp = self.read_data_timeout(DATA_TIMEOUT_MS)?;
        let resp_string = String::from_utf8_lossy(&resp).into_owned();
        if tag_text(&resp_string, "command").as_deref() != Some("CMD:FILE-SYS-OPERATION") {
            return Err(self.poison(Error::new(
                ErrorKind::Protocol,
                "期望设备发 CMD:FILE-SYS-OPERATION（文件系统操作）",
            )));
        }
        self.ack(None)?;
        self.send(format!("OK@{}\0", op.value_text()).as_bytes())
    }

    // ── 会话上线 ───────────────────────────────────────────────────────────────

    /// DA1 跳转后的 XML stage-1 初始化（SEND_DA / JUMP_DA 已由 [`crate::connection::Connection`] 完成）。
    pub fn upload_stage1(&mut self) -> Result<()> {
        self.send_cmd_ext(&cmd_set_runtime_parameter(true, self.verbose, self.usb_log))?;
        self.send_cmd_ext(&cmd_host_supported_commands())?;
        self.send_cmd(&cmd_notify_init_hw())?;
        self.progress_report()?;
        self.lifetime_ack(CMD_END)?;
        self.send_cmd_ext(&cmd_set_host_info("KunClient"))?;
        Ok(())
    }

    /// `BOOT-TO`：发命令 → 按 DOWNLOAD-FILE 节奏上传 DA2 → 等 CMD:END。
    pub fn boot_to(&mut self, addr: u64, data: &[u8]) -> Result<()> {
        self.send_cmd(&cmd_boot_to(addr, data.len() as u64))?;
        let mut reader = std::io::Cursor::new(data);
        self.download_file(data.len() as u64, &mut reader)?;
        self.lifetime_ack(CMD_END)?;
        Ok(())
    }

    /// DA2 起来之后的 stage-2 初始化。
    pub fn stage2_init(&mut self) -> Result<()> {
        // 这两条在部分设备上可能失败，按 penumbra 容忍
        let _ = self.send_cmd_ext(&cmd_host_supported_commands());
        self.send_cmd(&cmd_notify_init_hw())?;
        self.progress_report()?;
        self.lifetime_ack(CMD_END)?;
        Ok(())
    }

    /// 读取 `DA.SLA` 属性；启用时：
///   · 提供了签名 → `SECURITY-SET-FLASH-POLICY` + `DOWNLOAD-FILE` 上传签名；
///   · 未提供 → 先试 256 字节 0 的占位签名（与 penumbra 一致），仍失败则明确报错
///     （不绕过 SLA 校验）。
    pub fn handle_sla(&mut self, signature: Option<&[u8]>) -> Result<()> {
        self.send_cmd(&cmd_get_sys_property("DA.SLA"))?;
        let mut buf = Vec::new();
        self.upload_file(&mut buf)?;
        self.lifetime_ack(CMD_END)?;
        let resp = String::from_utf8_lossy(&buf).into_owned();
        if !resp.contains("ENABLED") {
            return Ok(());
        }
        if let Some(sig) = signature.filter(|s| !s.is_empty()) {
            self.send_cmd(&cmd_security_set_flash_policy("KunClient SLA challenge"))?;
            let mut reader = std::io::Cursor::new(sig);
            self.download_file(sig.len() as u64, &mut reader)?;
            self.lifetime_ack(CMD_END)?;
            return Ok(());
        }
        let dummy = [0u8; 256];
        if self
            .send_cmd(&cmd_security_set_flash_policy("KunClient Dummy SLA challenge"))
            .is_ok()
        {
            let mut reader = std::io::Cursor::new(&dummy[..]);
            if self.download_file(dummy.len() as u64, &mut reader).is_ok()
                && self.lifetime_ack(CMD_END).is_ok()
            {
                return Ok(());
            }
        }
        Err(Error::new(
            ErrorKind::Protocol,
            "DA SLA 已启用，但未提供可用的签名（请在参数里指定带签名的 DA/认证文件；本实现不绕过 SLA）",
        ))
    }

    // ── 读写擦 ─────────────────────────────────────────────────────────────────

    /// `READ-PARTITION`：按分区名回读。
    pub fn read_partition(&mut self, part_name: &str, writer: &mut dyn Write) -> Result<u64> {
        self.send_cmd(&cmd_read_partition(part_name))?;
        let n = self.upload_file(writer)?;
        self.lifetime_ack(CMD_END)?;
        Ok(n)
    }

    /// `READ-FLASH`：按物理地址/分区类型回读。
    pub fn read_flash(&mut self, addr: u64, size: u64, section: &str, writer: &mut dyn Write) -> Result<()> {
        self.send_cmd(&cmd_read_flash(section, size, addr))?;
        self.upload_file(writer)?;
        self.lifetime_ack(CMD_END)?;
        Ok(())
    }

    /// `WRITE-PARTITION`：按分区名写入（整分区）。`reader` 必须恰好能读出 `size` 字节。
    pub fn download_partition(&mut self, part_name: &str, size: u64, reader: &mut dyn Read) -> Result<()> {
        self.send_cmd(&cmd_write_partition(part_name))?;
        if !matches!(part_name, "preloader" | "preloader_backup") {
            self.progress_report()?;
        }
        self.file_system_op(FileSystemOp::Exists)?;
        self.file_system_op(FileSystemOp::Exists)?;
        self.download_file(size, reader)?;
        self.lifetime_ack(CMD_END)?;
        Ok(())
    }

    /// `WRITE-FLASH`：按物理地址写入。
    pub fn write_flash(&mut self, addr: u64, size: u64, section: &str, reader: &mut dyn Read) -> Result<()> {
        self.send_cmd(&cmd_write_flash(section, size, addr))?;
        self.file_system_op(FileSystemOp::FileSize(size))?;
        self.progress_report()?;
        self.download_file(size, reader)?;
        self.lifetime_ack(CMD_END)?;
        Ok(())
    }

    /// `ERASE-PARTITION`：按分区名格式化。
    pub fn format_partition(&mut self, part_name: &str) -> Result<()> {
        self.send_cmd(&cmd_erase_partition(part_name))?;
        self.progress_report()?;
        self.lifetime_ack(CMD_END)?;
        Ok(())
    }

    /// `ERASE-FLASH`：按物理地址擦除。
    pub fn erase_flash(&mut self, addr: u64, size: u64, section: &str) -> Result<()> {
        self.send_cmd(&cmd_erase_flash(section, size, addr))?;
        self.progress_report()?;
        self.lifetime_ack(CMD_END)?;
        Ok(())
    }

    pub fn shutdown_device(&mut self) -> Result<()> {
        self.send_cmd_ext(&cmd_reboot("IMMEDIATE"))?;
        self.close();
        Ok(())
    }

    pub fn reboot_device(&mut self, mode: RebootMode) -> Result<()> {
        match mode {
            RebootMode::Normal | RebootMode::HomeScreen => self.shutdown_device(),
            RebootMode::Fastboot => {
                self.send_cmd_ext(&cmd_set_boot_mode("FASTBOOT"))?;
                self.close();
                Ok(())
            }
        }
    }

    /// 读 `GET-HW-INFO` 应答（用于存储探测 / 设备信息）。
    pub fn get_hw_info(&mut self) -> Result<String> {
        self.send_cmd(&cmd_get_hw_info())?;
        let mut buf = Vec::new();
        self.upload_file(&mut buf)?;
        self.lifetime_ack(CMD_END)?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }
}

/// 解析 XML `GET-HW-INFO` 里的存储信息（与 penumbra `from_xml_response` 同字段）。
pub fn parse_xml_storage(resp: &str) -> Option<crate::storage::XmlStorageInfo> {
    let storage = tag_text(resp, "storage")?;
    match storage.trim() {
        "EMMC" => {
            let block = block_text(resp, "emmc").unwrap_or(resp);
            Some(crate::storage::XmlStorageInfo::Emmc {
                block_size: tag_u64(block, "block_size").unwrap_or(512) as u32,
                boot1_size: tag_u64(block, "boot1_size").unwrap_or(0),
                boot2_size: tag_u64(block, "boot2_size").unwrap_or(0),
                rpmb_size: tag_u64(block, "rpmb_size").unwrap_or(0),
                gp_sizes: [
                    tag_u64(block, "gp1_size").unwrap_or(0),
                    tag_u64(block, "gp2_size").unwrap_or(0),
                    tag_u64(block, "gp3_size").unwrap_or(0),
                    tag_u64(block, "gp4_size").unwrap_or(0),
                ],
                user_size: tag_u64(block, "user_size").unwrap_or(0),
                cid: tag_text(block, "id").unwrap_or_default(),
            })
        }
        "UFS" => {
            let block = block_text(resp, "ufs").unwrap_or(resp);
            Some(crate::storage::XmlStorageInfo::Ufs {
                block_size: tag_u64(block, "block_size").unwrap_or(4096) as u32,
                lu_sizes: [
                    tag_u64(block, "lua0_size").unwrap_or(0),
                    tag_u64(block, "lua1_size").unwrap_or(0),
                    tag_u64(block, "lua2_size").unwrap_or(0),
                ],
                cid: tag_text(block, "ufs_cid")
                    .or_else(|| tag_text(block, "id"))
                    .unwrap_or_default(),
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::da::xflash::{frame_bytes, status_frame};
    use crate::types::XDataType;

    fn flow(text: &[u8]) -> Vec<u8> {
        frame_bytes(XDataType::ProtocolFlow, text)
    }

    struct Rec {
        inner: crate::port::ScriptedPort,
        tx: Arc<std::sync::Mutex<Vec<u8>>>,
    }

    impl Rec {
        fn new(rx: Vec<u8>) -> (Self, Arc<std::sync::Mutex<Vec<u8>>>) {
            let tx = Arc::new(std::sync::Mutex::new(Vec::new()));
            (
                Self {
                    inner: crate::port::ScriptedPort::new(rx),
                    tx: tx.clone(),
                },
                tx,
            )
        }
    }

    impl Port for Rec {
        fn is_open(&self) -> bool {
            self.inner.is_open()
        }
        fn last_error(&self) -> String {
            self.inner.last_error()
        }
        fn max_write_packet(&self) -> usize {
            self.inner.max_write_packet()
        }
        fn clear(&mut self) {
            self.inner.clear();
        }
        fn write_all(&mut self, buf: &[u8]) -> Result<()> {
            self.inner.write_all(buf)?;
            self.tx.lock().unwrap().extend_from_slice(buf);
            Ok(())
        }
        fn read_exact(&mut self, buf: &mut [u8]) -> Result<usize> {
            self.inner.read_exact(buf)
        }
        fn close(&mut self) {
            self.inner.close();
        }
        fn set_timeout(&mut self, t: Option<Duration>) -> Result<()> {
            self.inner.set_timeout(t)
        }
        fn get_connection_type(&self) -> crate::port::ConnectionType {
            self.inner.get_connection_type()
        }
        fn get_port_name(&self) -> String {
            self.inner.get_port_name()
        }
    }

    #[test]
    fn set_runtime_parameter_has_version_1_1_and_adv_section() {
        let xml = cmd_set_runtime_parameter(true, false, false);
        assert!(xml.contains("<version>1.1</version>"));
        assert!(xml.contains("<command>CMD:SET-RUNTIME-PARAMETER</command>"));
        assert!(xml.contains("<da_log_level>INFO</da_log_level>"));
        assert!(xml.contains("<log_channel>UART</log_channel>"));
        assert!(xml.contains("<arg>"));
        assert!(xml.contains("<adv><initialize_dram>YES</initialize_dram></adv>"));
        assert!(xml.ends_with("</da>\u{0}"));
    }

    #[test]
    fn boot_to_command_has_addresses_and_mem_source() {
        let xml = cmd_boot_to(0x4000_0000, 0x1234);
        assert!(xml.contains("<at_address>0x40000000</at_address>"));
        assert!(xml.contains("<jmp_address>0x40000000</jmp_address>"));
        assert!(xml.contains("<source_file>MEM://0x0:0x1234</source_file>"));
        assert!(xml.contains("<version>1.0</version>"));
    }

    #[test]
    fn read_partition_and_write_flash_templates() {
        let xml = cmd_read_partition("boot");
        assert!(xml.contains("<partition>boot</partition>"));
        assert!(xml.contains("<target_file>boot.bin</target_file>"));
        let xml = cmd_write_flash("EMMC-USER", 0x200, 0x1000);
        assert!(xml.contains("<source_file>MEM:\\0x0:0x200</source_file>"));
        assert!(xml.contains("<offset>0x1000</offset>"));
    }

    #[test]
    fn partition_name_is_xml_escaped() {
        let xml = cmd_read_partition("a&b<c>");
        assert!(xml.contains("<partition>a&amp;b&lt;c&gt;</partition>"));
    }

    #[test]
    fn send_cmd_waits_start_sends_xml_and_reads_ack() {
        // RX: CMD:START 帧 → (主机 ACK) → OK\0 应答
        let mut rx = flow(CMD_START);
        rx.extend(flow(b"OK\0"));
        let (port, tx) = Rec::new(rx);
        let mut xml = XmlDa::new(Box::new(port));
        xml.send_cmd(&cmd_notify_init_hw()).unwrap();

        let written = tx.lock().unwrap().clone();
        // 第一次写是 ACK：帧头 + "OK\0"
        let ack_frame = frame_bytes(XDataType::ProtocolFlow, b"OK\0");
        assert!(written.starts_with(&ack_frame));
        // 之后是 XML 命令帧（含 CMD:NOTIFY-INIT-HW 文本）
        let cmd = cmd_notify_init_hw();
        assert!(written
            .windows(12 + cmd.len())
            .any(|w| w[0..4] == XFLASH_MAGIC.to_le_bytes() && &w[12..] == cmd.as_bytes()));
    }

    #[test]
    fn send_cmd_reports_da_err_text() {
        let mut rx = flow(CMD_START);
        rx.extend(flow(b"ERR!UNSUPPORTED CMD\0"));
        let (port, _tx) = Rec::new(rx);
        let mut xml = XmlDa::new(Box::new(port));
        let err = xml.send_cmd(&cmd_notify_init_hw()).unwrap_err();
        assert!(err.message.contains("ERR!UNSUPPORTED CMD"), "{}", err.message);
        // ERR! 是命令级错误：帧同步仍然正常，会话不该被 poison。
        assert!(xml.is_healthy());
    }

    #[test]
    fn upload_file_streams_chunks_with_acks() {
        // 应答序列：CMD:UPLOAD-FILE → OK@0x4\0 → (read_ack OK → ack → data → ack) → 结束
        let mut rx = vec![];
        rx.extend(flow(b"<da><command>CMD:UPLOAD-FILE</command><arg><packet_length>0x400</packet_length></arg></da>\0"));
        rx.extend(flow(b"OK@0x4\0"));
        rx.extend(flow(b"OK\0")); // read_ack
        rx.extend(flow(&[1, 2, 3, 4])); // data
        let (port, tx) = Rec::new(rx);
        let mut xml = XmlDa::new(Box::new(port));
        let mut out = Vec::new();
        let n = xml.upload_file(&mut out).unwrap();
        assert_eq!(n, 4);
        assert_eq!(out, vec![1, 2, 3, 4]);
        let written = tx.lock().unwrap().clone();
        assert!(written.windows(12 + 3).any(|w| w[0..4] == XFLASH_MAGIC.to_le_bytes() && &w[12..] == b"OK\0"));
    }

    #[test]
    fn progress_report_reads_until_eot() {
        let mut rx = vec![];
        rx.extend(flow(b"<da><command>CMD:PROGRESS-REPORT</command><arg><message>erasing</message></arg></da>\0"));
        rx.extend(flow(b"OK!PROGRESS@40\0"));
        rx.extend(flow(b"OK!EOT\0"));
        let (port, _tx) = Rec::new(rx);
        let mut xml = XmlDa::new(Box::new(port));
        xml.progress_report().unwrap();
    }

    #[test]
    fn parse_xml_storage_emmc_and_ufs() {
        let emmc = "<da><storage>EMMC</storage><emmc><block_size>512</block_size><boot1_size>4194304</boot1_size><boot2_size>4194304</boot2_size><rpmb_size>16384</rpmb_size><gp1_size>0</gp1_size><gp2_size>0</gp2_size><gp3_size>0</gp3_size><gp4_size>0</gp4_size><user_size>61000000000</user_size><id>00112233</id></emmc></da>";
        match parse_xml_storage(emmc).unwrap() {
            crate::storage::XmlStorageInfo::Emmc { block_size, user_size, boot1_size, .. } => {
                assert_eq!(block_size, 512);
                assert_eq!(user_size, 61_000_000_000);
                assert_eq!(boot1_size, 4_194_304);
            }
            _ => panic!("应解析为 eMMC"),
        }
        let ufs = "<da><storage>UFS</storage><ufs><block_size>4096</block_size><lua0_size>4096</lua0_size><lua1_size>4096</lua1_size><lua2_size>8000000</lua2_size><ufs_cid>aabb</ufs_cid></ufs></da>";
        match parse_xml_storage(ufs).unwrap() {
            crate::storage::XmlStorageInfo::Ufs { lu_sizes, block_size, .. } => {
                assert_eq!(block_size, 4096);
                assert_eq!(lu_sizes, [4096, 4096, 8_000_000]);
            }
            _ => panic!("应解析为 UFS"),
        }
        assert!(parse_xml_storage("<da><storage>NAND</storage></da>").is_none());
    }

    #[test]
    fn tag_helpers() {
        assert_eq!(tag_text("<a><x>1</x></a>", "x").as_deref(), Some("1"));
        assert_eq!(tag_u64("<a><x>0x20</x></a>", "x"), Some(32));
        assert_eq!(tag_u64("<a><x>31</x></a>", "x"), Some(31));
        assert!(tag_text("<a></a>", "x").is_none());
    }

    #[test]
    fn frame_status_helper_unused_compiles() {
        let _ = status_frame(0);
        let _ = FileSystemOp::FileSize(16).value_text();
    }
}