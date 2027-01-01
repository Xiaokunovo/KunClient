//! `da::xflash` — XFlash V5 二进制协议：帧、命令、状态、`devctrl`、数据收发。
//!
//! 协议行为参考 penumbra 1.1.0（`da/xflash/{xflash_lib,da_protocol,cmds,flash}.rs`），
//! 独立实现，未拷贝其源码。线格式：
//!   · 12 字节帧头：`magic=0xFEEEEEEF`、`datatype`(1=Flow, 2=Message)、`length`，全小端；
//!   · 命令帧：Flow 帧，payload = 命令字 u32 LE；每个 `send_data` 末尾读一次状态帧；
//!   · 状态帧：Flow 帧，payload = 状态 u32 LE；`0` = OK，`0x434E5953` = SyncSignal；
//!   · Message 帧：payload[0..4] 为优先级，后面是 DA 日志文本，读取时跳过并转日志。

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use kun_core::{Error, ErrorKind, Result};

use crate::port::{check_cancel, CancelToken, Port};
use crate::types::{LogFn, ProgressFn, XCmd, XDataType, K_XFLASH_STATUS_COMPLETE};

pub const XFLASH_MAGIC: u32 = 0xFEEE_EEEF;
pub const SYNC_SIGNAL: u32 = 0x434E_5953;
pub const HEADER_SIZE: usize = 12;
pub const DEFAULT_WRITE_PACKET_LENGTH: u32 = 0x8000;
pub const DEFAULT_READ_PACKET_LENGTH: u32 = 0x100000;
/// 单帧 payload 的合理上限（防止坏帧头导致一次分配几百 MB）。
const MAX_FRAME_LEN: u32 = 64 * 1024 * 1024;

/// 状态码 → 可读错误。XFlash 状态编码：`severity << 30 | domain << 16 | code`。
pub fn xflash_status_error(status: u32) -> Error {
    if status == 0xFFFF_FFFF {
        return Error::protocol("XFlash 返回空状态（0xFFFFFFFF）：设备拒绝命令或会话已失效");
    }
    if status == SYNC_SIGNAL {
        return Error::protocol("XFlash 收到 SyncSignal（0x434E5953）而非预期状态 0");
    }
    if status == K_XFLASH_STATUS_COMPLETE {
        return Error::protocol("XFlash 状态 0x40040005 是进度结束标记，不应出现在此处");
    }
    let severity = status >> 30;
    let domain = (status >> 16) & 0x3FFF;
    let code = status & 0xFFFF;
    let sev = match severity {
        0 => "Success",
        1 => "Info",
        2 => "Warning",
        3 => "Error",
        _ => "Unknown",
    };
    Error::protocol(format!(
        "XFlash 错误 0x{status:08X}（{sev}，domain=0x{domain:04X}，code=0x{code:04X}）"
    ))
}

/// 拼一个 XFlash 帧（帧头 + payload），测试与脚本回放用。
pub fn frame_bytes(datatype: XDataType, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_SIZE + payload.len());
    out.extend_from_slice(&XFLASH_MAGIC.to_le_bytes());
    out.extend_from_slice(&(datatype.value()).to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out
}

/// 状态帧（Flow + u32 LE 状态）。
pub fn status_frame(status: u32) -> Vec<u8> {
    frame_bytes(XDataType::ProtocolFlow, &status.to_le_bytes())
}

/// XFlash V5 会话。
pub struct XFlash {
    pub(crate) port: Box<dyn Port>,
    write_packet_length: u32,
    read_packet_length: u32,
    pub(crate) timeout_ms: u64,
    pub(crate) cancel: CancelToken,
    log: Option<LogFn>,
    progress: Option<ProgressFn>,
    healthy: bool,
    closed: bool,
}

impl XFlash {
    pub fn new(port: Box<dyn Port>) -> Self {
        Self {
            port,
            write_packet_length: DEFAULT_WRITE_PACKET_LENGTH,
            read_packet_length: DEFAULT_READ_PACKET_LENGTH,
            timeout_ms: 15_000,
            cancel: None,
            log: None,
            progress: None,
            healthy: true,
            closed: false,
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

    pub fn write_packet_length(&self) -> u32 {
        self.write_packet_length
    }

    pub fn read_packet_length(&self) -> u32 {
        self.read_packet_length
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
                "XFlash 会话已失效（之前的帧/状态异常，或已取消）：请重新连接设备",
            ));
        }
        if self.closed {
            return Err(Error::new(ErrorKind::Transport, "XFlash 会话已关闭"));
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

    fn write_frame(&mut self, datatype: XDataType, payload: &[u8]) -> Result<()> {
        self.ensure_healthy()?;
        let mut hdr = [0u8; HEADER_SIZE];
        hdr[0..4].copy_from_slice(&XFLASH_MAGIC.to_le_bytes());
        hdr[4..8].copy_from_slice(&datatype.value().to_le_bytes());
        hdr[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        if let Err(e) = self.port.write_all(&hdr).and_then(|_| self.port.write_all(payload)) {
            return Err(self.poison(e));
        }
        Ok(())
    }

    /// 写一个 Flow 帧但**不读状态**（进度 ACK / FormatPartition 分区名用；设备对这些
    /// 帧不回状态，走 `send_data` 会把下一帧数据当成状态吃掉）。
    pub(crate) fn write_raw_flow(&mut self, payload: &[u8]) -> Result<()> {
        self.write_frame(XDataType::ProtocolFlow, payload)
    }

    /// 读一帧原始 `(datatype, payload)`。
    fn read_frame(&mut self, timeout_ms: u64) -> Result<(u32, Vec<u8>)> {
        self.ensure_healthy()?;
        check_cancel(&self.cancel)?;
        let _ = self.port.set_timeout(Some(Duration::from_millis(timeout_ms)));
        let mut hdr = [0u8; HEADER_SIZE];
        if let Err(e) = self.port.read_exact(&mut hdr) {
            return Err(self.poison(e));
        }
        let magic = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let datatype = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        let length = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
        if magic != XFLASH_MAGIC {
            return Err(self.poison(Error::new(
                ErrorKind::Protocol,
                format!("XFlash 帧头魔数错误：0x{magic:08X}（期望 0x{XFLASH_MAGIC:08X}）"),
            )));
        }
        if length > MAX_FRAME_LEN {
            return Err(self.poison(Error::new(
                ErrorKind::Protocol,
                format!("XFlash 帧长度异常：0x{length:X}"),
            )));
        }
        let mut payload = vec![0u8; length as usize];
        if length > 0 {
            if let Err(e) = self.port.read_exact(&mut payload) {
                return Err(self.poison(e));
            }
        }
        Ok((datatype, payload))
    }

    /// 读下一个 Flow 帧的 payload；跳过并记录 Message（DA 日志）帧。
    pub fn read_data_timeout(&mut self, timeout_ms: u64) -> Result<Vec<u8>> {
        loop {
            let (datatype, payload) = self.read_frame(timeout_ms)?;
            match datatype {
                x if x == XDataType::ProtocolFlow.value() => return Ok(payload),
                x if x == XDataType::Message.value() => {
                    let text = if payload.len() > 4 {
                        String::from_utf8_lossy(&payload[4..]).trim().to_string()
                    } else {
                        String::new()
                    };
                    if !text.is_empty() {
                        self.emit_log("info", format!("[DA] {text}"));
                    }
                    // 继续读真正的 Flow 帧
                }
                other => {
                    return Err(self.poison(Error::new(
                        ErrorKind::Protocol,
                        format!("XFlash 帧 datatype 未知：{other}"),
                    )));
                }
            }
        }
    }

    /// 读一个 Flow 帧（默认超时）。
    pub fn read_data(&mut self) -> Result<Vec<u8>> {
        let t = self.timeout_ms;
        self.read_data_timeout(t)
    }

    /// 读状态帧：空 payload 视为 `0xFFFFFFFF` 错误；非 0 / 非 SyncSignal 直接报错。
    ///
    /// 注意：命令级非零状态（设备完整回了一帧状态）**不**毒化会话——流仍然同步，
    /// 调用方可以选择继续（如 `SlaEnabledStatus` / `GetEmmcInfo` 的探测）。只有帧级
    /// 损坏（坏魔数 / 长度异常 / 读超时）才 poison。
    pub fn get_status(&mut self) -> Result<u32> {
        let data = self.read_data()?;
        if data.len() < 4 {
            return Err(xflash_status_error(0xFFFF_FFFF));
        }
        let status = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        if status == 0 || status == SYNC_SIGNAL {
            Ok(status)
        } else {
            Err(xflash_status_error(status))
        }
    }

    /// 状态必须是 0。
    pub fn status_ok(&mut self) -> Result<()> {
        let status = self.get_status()?;
        if status == 0 {
            Ok(())
        } else {
            Err(Error::protocol(format!(
                "XFlash 状态 0x{status:08X}（期望 0x0；收到 SyncSignal）"
            )))
        }
    }

    /// 状态必须是给定集合之一；返回实际状态。
    pub fn status_any(&mut self, allowed: &[u32]) -> Result<u32> {
        let status = self.get_status()?;
        if allowed.contains(&status) {
            Ok(status)
        } else {
            Err(xflash_status_error(status))
        }
    }

    // ── 数据收发 ──────────────────────────────────────────────────────────────

    /// 对每个参数段：写 12 字节头 + 按 `write_packet_length` 切块写 body；全部发完读一次状态。
    pub fn send_data(&mut self, params: &[&[u8]]) -> Result<()> {
        self.ensure_healthy()?;
        let max_chunk = self.write_packet_length.max(0x400) as usize;
        for param in params {
            let mut hdr = [0u8; HEADER_SIZE];
            hdr[0..4].copy_from_slice(&XFLASH_MAGIC.to_le_bytes());
            hdr[4..8].copy_from_slice(&XDataType::ProtocolFlow.value().to_le_bytes());
            hdr[8..12].copy_from_slice(&(param.len() as u32).to_le_bytes());
            if let Err(e) = self.port.write_all(&hdr) {
                return Err(self.poison(e));
            }
            let mut pos = 0usize;
            while pos < param.len() {
                let end = (pos + max_chunk).min(param.len());
                if let Err(e) = self.port.write_all(&param[pos..end]) {
                    return Err(self.poison(e));
                }
                pos = end;
            }
        }
        self.status_ok()
    }

    /// `send` = 单参数 `send_data`（发完读一次状态）。
    pub fn send(&mut self, data: &[u8]) -> Result<()> {
        self.send_data(&[data])
    }

    /// 发命令字（Flow 帧 + 读状态）。
    pub fn send_cmd(&mut self, cmd: XCmd) -> Result<()> {
        self.send(&cmd.value().to_le_bytes())
    }

    /// `DeviceCtrl (0x010009)` 封装：
    ///   `DeviceCtrl` 命令 → `cmd` 子命令 → 有参数则 `send_data(params)`；无参数则读一个
    ///   Flow 帧作为响应，再读一次状态。
    pub fn devctrl(&mut self, cmd: XCmd, params: Option<&[&[u8]]>) -> Result<Vec<u8>> {
        self.send_cmd(XCmd::DeviceCtrl)?;
        self.send_cmd(cmd)?;
        if let Some(p) = params {
            self.send_data(p)?;
            return Ok(Vec::new());
        }
        let read = self.read_data();
        self.status_ok()?;
        read
    }

    /// `GetPacketLength (0x040007)`：返回 `(write, read)` 并更新会话的包长限制。
    pub fn get_packet_length(&mut self) -> Result<(u32, u32)> {
        let resp = self.devctrl(XCmd::GetPacketLength, None)?;
        if resp.len() < 8 {
            return Err(Error::new(
                ErrorKind::Protocol,
                format!("GetPacketLength 应答过短（{} 字节，期望 8）", resp.len()),
            ));
        }
        let write_len = u32::from_le_bytes([resp[0], resp[1], resp[2], resp[3]]);
        let read_len = u32::from_le_bytes([resp[4], resp[5], resp[6], resp[7]]);
        if write_len == 0 || write_len > 0x1000_0000 {
            return Err(Error::new(
                ErrorKind::Protocol,
                format!("GetPacketLength 返回值异常（write=0x{write_len:X}）"),
            ));
        }
        self.write_packet_length = write_len;
        self.read_packet_length = if read_len == 0 || read_len > 0x1000_0000 {
            DEFAULT_READ_PACKET_LENGTH
        } else {
            read_len
        };
        Ok((self.write_packet_length, self.read_packet_length))
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::RecordingPort;
    use super::*;
    use std::sync::{Arc, Mutex};

    type SharedTx = Arc<Mutex<Vec<u8>>>;

    fn xf(rx: Vec<u8>) -> (XFlash, SharedTx) {
        let (port, tx) = RecordingPort::new(rx);
        (XFlash::new(Box::new(port)), tx)
    }

    #[test]
    fn frame_bytes_layout_is_le_header_plus_payload() {
        let f = frame_bytes(XDataType::ProtocolFlow, &[1, 2, 3]);
        assert_eq!(&f[0..4], &0xFEEE_EEEFu32.to_le_bytes());
        assert_eq!(&f[4..8], &1u32.to_le_bytes());
        assert_eq!(&f[8..12], &3u32.to_le_bytes());
        assert_eq!(&f[12..], &[1, 2, 3]);
    }

    #[test]
    fn send_cmd_writes_cmd_frame_and_consumes_status() {
        let (mut x, tx) = xf(status_frame(0));
        x.send_cmd(XCmd::GetDaVersion).unwrap();
        let written = tx.lock().unwrap().clone();
        let mut expect = frame_bytes(XDataType::ProtocolFlow, &XCmd::GetDaVersion.value().to_le_bytes());
        // send_data 之后还应有读取的状态帧（rx），TX 只有一帧
        assert_eq!(written, expect.split_off(0));
    }

    #[test]
    fn status_nonzero_is_error_and_keeps_session_in_sync() {
        let (mut x, _tx) = xf(status_frame(0x8003_0005));
        let err = x.status_ok().unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
        assert!(err.message.contains("0x80030005"), "{}", err.message);
        // 命令级状态错误不毒化会话：设备完整回了一帧，流仍然同步。
        assert!(x.ensure_healthy().is_ok());
    }

    #[test]
    fn status_empty_payload_is_0xffffffff_error() {
        let (mut x, _tx) = xf(frame_bytes(XDataType::ProtocolFlow, &[]));
        let err = x.get_status().unwrap_err();
        assert!(err.message.contains("0xFFFFFFFF"), "{}", err.message);
    }

    #[test]
    fn read_data_skips_message_frames_and_logs_them() {
        let mut rx = frame_bytes(XDataType::Message, &[0, 0, 0, 0, b'h', b'e', b'l', b'l', b'o']);
        rx.extend(frame_bytes(XDataType::ProtocolFlow, &[0xAA, 0xBB]));
        let (mut x, _tx) = xf(rx);
        assert_eq!(x.read_data().unwrap(), vec![0xAA, 0xBB]);
    }

    #[test]
    fn read_bad_magic_is_protocol_error() {
        let bad = [0u8; 16];
        let (mut x, _tx) = xf(bad.to_vec());
        let err = x.read_data().unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
        assert!(err.message.contains("魔数"));
    }

    #[test]
    fn devctrl_without_params_reads_response_then_status() {
        // DeviceCtrl 命令 → status；GetDaVersion 命令 → status；数据帧；最后 status
        let mut rx = vec![];
        rx.extend(status_frame(0));
        rx.extend(status_frame(0));
        rx.extend(frame_bytes(XDataType::ProtocolFlow, &[4, 1, 0, 0]));
        rx.extend(status_frame(0));
        let (mut x, tx) = xf(rx);
        let resp = x.devctrl(XCmd::GetDaVersion, None).unwrap();
        assert_eq!(resp, vec![4, 1, 0, 0]);

        // TX：DeviceCtrl 帧 + GetDaVersion 帧
        let mut expect = frame_bytes(XDataType::ProtocolFlow, &XCmd::DeviceCtrl.value().to_le_bytes());
        expect.extend(frame_bytes(XDataType::ProtocolFlow, &XCmd::GetDaVersion.value().to_le_bytes()));
        assert_eq!(*tx.lock().unwrap(), expect);
    }

    #[test]
    fn get_packet_length_updates_limits() {
        let mut rx = vec![];
        rx.extend(status_frame(0)); // DeviceCtrl
        rx.extend(status_frame(0)); // GetPacketLength cmd
        let mut resp = Vec::new();
        resp.extend_from_slice(&0x8000u32.to_le_bytes());
        resp.extend_from_slice(&0x10000u32.to_le_bytes());
        rx.extend(frame_bytes(XDataType::ProtocolFlow, &resp));
        rx.extend(status_frame(0));
        let (mut x, _tx) = xf(rx);
        assert_eq!(x.get_packet_length().unwrap(), (0x8000, 0x10000));
        assert_eq!(x.write_packet_length(), 0x8000);
    }

    #[test]
    fn send_data_chunks_body_by_write_packet_length() {
        // 设 write_packet_length = 0x400（最小 clamp），发 0x600 字节 → 两段 body
        let (mut x, tx) = xf(status_frame(0));
        x.write_packet_length = 0x400;
        let data = vec![0x5Au8; 0x600];
        x.send_data(&[&data]).unwrap();
        let written = tx.lock().unwrap().clone();
        // 12 头 + 0x600 body
        assert_eq!(written.len(), 12 + 0x600);
        assert_eq!(&written[0..4], &XFLASH_MAGIC.to_le_bytes());
        assert_eq!(&written[8..12], &0x600u32.to_le_bytes());
        assert!(written[12..].iter().all(|&b| b == 0x5A));
    }

    #[test]
    fn send_data_writes_one_header_per_param() {
        let (mut x, tx) = xf(status_frame(0));
        x.send_data(&[&[1, 2], &[3, 4, 5]]).unwrap();
        let written = tx.lock().unwrap().clone();
        // 2 帧头 + 5 字节 payload
        assert_eq!(written.len(), 24 + 5);
        assert_eq!(&written[12..14], &[1, 2]);
        assert_eq!(&written[14..26], &frame_bytes(XDataType::ProtocolFlow, &[3, 4, 5])[0..12]);
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::port::ConnectionType;
    use std::sync::Mutex;

    /// 回放 RX 并共享 TX 记录的端口。
    pub struct RecordingPort {
        inner: crate::port::ScriptedPort,
        tx: Arc<Mutex<Vec<u8>>>,
    }

    impl RecordingPort {
        pub fn new(rx: Vec<u8>) -> (Self, Arc<Mutex<Vec<u8>>>) {
            let mut inner = crate::port::ScriptedPort::new(rx);
            inner.set_connection_type(ConnectionType::Da);
            let tx = Arc::new(Mutex::new(Vec::new()));
            (Self { inner, tx: tx.clone() }, tx)
        }
    }

    impl Port for RecordingPort {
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
        fn get_connection_type(&self) -> ConnectionType {
            self.inner.get_connection_type()
        }
        fn get_port_name(&self) -> String {
            self.inner.get_port_name()
        }
    }
}