//! `connection` — BROM / Preloader 会话层。
//!
//! 协议行为参考 penumbra 1.1.0（`connection/mod.rs` + `connection/command.rs`），
//! 独立实现，未拷贝其源码。要点：
//!   · 握手：主机逐字节发 `A0 0A 50 05`，设备逐字节回 `~b & 0xFF`；
//!   · 命令：发命令字节 → 读回同一字节（echo）；多字节字段一律**大端**；
//!   · 状态：2 字节大端，0 = OK；`0x1D0D` = SLA 校验失败；echo `0xDC` = Preloader 安全拦截。

use std::thread::sleep;
use std::time::{Duration, Instant};

use kun_core::{Error, ErrorKind, Result};

use crate::port::{check_cancel, CancelToken, ConnectionType, Port};

// BROM / Preloader 命令字（公开协议常量）
pub const CMD_GET_HW_SW_VER: u8 = 0xFC;
pub const CMD_GET_HW_CODE: u8 = 0xFD;
pub const CMD_READ32: u8 = 0xD1;
pub const CMD_JUMP_DA: u8 = 0xD5;
pub const CMD_SEND_DA: u8 = 0xD7;
pub const CMD_GET_TARGET_CONFIG: u8 = 0xD8;
pub const CMD_SEND_AUTH: u8 = 0xE2;
pub const CMD_GET_SOC_ID: u8 = 0xE7;

/// 状态码：SLA 校验失败（需要签名 DA）。
pub const STATUS_SLA_REQUIRED: u16 = 0x1D0D;
/// echo 被 Preloader 安全策略拦下时返回的字节。
pub const ECHO_BLOCKED: u8 = 0xDC;

/// 把 BROM/Preloader 状态码翻成可读文案。
pub fn brpl_status_message(code: u16) -> String {
    match code {
        0 => "OK".to_string(),
        STATUS_SLA_REQUIRED => "SLA 校验失败：设备要求带签名的 DA（SLA required）".to_string(),
        0x00DC => "Preloader 安全拦截（0xDC）：该设备要求 OEM 认证后才能继续".to_string(),
        other => format!("BROM/Preloader 错误 0x{other:04X}"),
    }
}

/// BROM 会话。
pub struct Connection {
    port: Box<dyn Port>,
    connection_type: ConnectionType,
    cancel: CancelToken,
    timeout_ms: u64,
    handshake_budget_ms: u64,
    retry_delay: Duration,
}

impl Connection {
    pub fn new(port: Box<dyn Port>) -> Self {
        let connection_type = port.get_connection_type();
        Self {
            port,
            connection_type,
            cancel: None,
            timeout_ms: 3000,
            handshake_budget_ms: 5000,
            retry_delay: Duration::from_millis(5),
        }
    }

    pub fn connection_type(&self) -> ConnectionType {
        self.connection_type
    }

    pub fn port_name(&self) -> String {
        self.port.get_port_name()
    }

    pub fn set_cancel(&mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.cancel = Some(flag);
    }

    pub fn set_timeout_ms(&mut self, ms: u64) {
        self.timeout_ms = ms.max(50);
        let _ = self.port.set_timeout(Some(Duration::from_millis(self.timeout_ms)));
    }

    pub fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }

    pub fn clear(&mut self) {
        self.port.clear();
    }

    pub fn close(&mut self) {
        self.port.close();
    }

    pub fn is_open(&self) -> bool {
        self.port.is_open()
    }

    pub fn last_error(&self) -> String {
        self.port.last_error()
    }

    /// 换掉底层通道（BROM → DA 重枚举之后用）。
    pub fn replace_port(&mut self, port: Box<dyn Port>) {
        self.port.close();
        self.port = port;
        self.connection_type = self.port.get_connection_type();
    }

    /// 取出底层通道（交给 XFlash / XML 会话）。
    pub fn into_port(self) -> Box<dyn Port> {
        self.port
    }

    pub fn port_mut(&mut self) -> &mut dyn Port {
        self.port.as_mut()
    }

    // ── 基础读写 ──────────────────────────────────────────────────────────────

    pub fn write(&mut self, data: &[u8]) -> Result<()> {
        self.port.write_all(data)
    }

    pub fn read(&mut self, size: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; size];
        self.port.read_exact(&mut buf)?;
        Ok(buf)
    }

    fn read_u16_be(&mut self) -> Result<u16> {
        let b = self.read(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn read_u16_le(&mut self) -> Result<u16> {
        let b = self.read(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32_be(&mut self) -> Result<u32> {
        let b = self.read(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// 发一段数据并校验设备回显与之一致。
    pub fn echo(&mut self, data: &[u8]) -> Result<()> {
        self.write(data)?;
        let got = self.read(data.len())?;
        if got == data {
            return Ok(());
        }
        // Preloader 安全拦截：命令字节被回 0xDC
        if data.len() == 1 && got.first() == Some(&ECHO_BLOCKED) {
            return Err(Error::protocol(brpl_status_message(0x00DC)));
        }
        Err(Error::protocol(format!(
            "BROM 回显不一致：发 {:02X?}，收 {:02X?}",
            data, got
        )))
    }

    /// 读 2 字节大端状态，非 0 即错误。
    pub fn status_ok(&mut self) -> Result<()> {
        let status = self.read_u16_be()?;
        if status == 0 {
            Ok(())
        } else {
            Err(Error::protocol(brpl_status_message(status)))
        }
    }

    // ── 握手 ─────────────────────────────────────────────────────────────────

    /// BROM 握手：逐字节发 `A0 0A 50 05`，设备逐字节回 `~b`。
    ///
    /// 与 penumbra 同口径：回 `0xA0` 视为「已经握过手」直接成功；回错字节从头发。
    pub fn handshake(&mut self) -> Result<()> {
        let seq = [0xA0u8, 0x0A, 0x50, 0x05];
        let deadline = Instant::now() + Duration::from_millis(self.handshake_budget_ms);
        self.port.clear();
        let mut i = 0usize;
        while Instant::now() < deadline {
            check_cancel(&self.cancel)?;
            self.port.write_all(&[seq[i]])?;
            let mut b = [0u8; 1];
            match self.port.read_exact(&mut b) {
                Ok(_) => {}
                Err(e) if e.kind == ErrorKind::Timeout => {
                    i = 0;
                    self.port.clear();
                    continue;
                }
                Err(e) => return Err(e),
            }
            let got = b[0];
            if got == seq[0] {
                return Ok(());
            }
            if got == !seq[i] {
                i += 1;
                if i == seq.len() {
                    return Ok(());
                }
            } else {
                i = 0;
                sleep(self.retry_delay);
            }
        }
        Err(Error::timeout(
            "BROM 握手超时：设备未回应 A0 0A 50 05（确认设备已进入 BROM 模式、驱动/端口正常）",
        ))
    }

    // ── BROM 命令 ─────────────────────────────────────────────────────────────

    /// `GET_HW_CODE (0xFD)`：2 字节大端硬件码 + 2 字节状态。
    pub fn get_hw_code(&mut self) -> Result<u16> {
        self.echo(&[CMD_GET_HW_CODE])?;
        let code = self.read_u16_be()?;
        self.status_ok()?;
        Ok(code)
    }

    /// `GET_HW_SW_VER (0xFC)`：`(hw_sub_code, hw_ver, sw_ver)` 三个小端 u16。
    pub fn get_hw_sw_ver(&mut self) -> Result<(u16, u16, u16)> {
        self.echo(&[CMD_GET_HW_SW_VER])?;
        let hw_sub = self.read_u16_le()?;
        let hw_ver = self.read_u16_le()?;
        let sw_ver = self.read_u16_le()?;
        self.status_ok()?;
        Ok((hw_sub, hw_ver, sw_ver))
    }

    /// `GET_SOC_ID (0xE7)`：4 字节大端长度 + 数据 + 状态。
    pub fn get_soc_id(&mut self) -> Result<Vec<u8>> {
        self.echo(&[CMD_GET_SOC_ID])?;
        let len = self.read_u32_be()? as usize;
        if len > 32 {
            return Err(Error::protocol(format!("SoC ID 长度异常：{len}（上限 32）")));
        }
        let mut data = self.read(len)?;
        self.status_ok()?;
        data.truncate(len);
        Ok(data)
    }

    /// `GET_TARGET_CONFIG (0xD8)`：bit0=SBC、bit1=SLA、bit2=DAA。仅诊断用。
    pub fn get_target_config(&mut self) -> Result<u32> {
        self.echo(&[CMD_GET_TARGET_CONFIG])?;
        let config = self.read_u32_be()?;
        self.status_ok()?;
        Ok(config)
    }

    /// `READ32 (0xD1)`：按 4 字节对齐读设备内存。
    pub fn read32(&mut self, address: u32, size: usize) -> Result<Vec<u8>> {
        let aligned = size.div_ceil(4) * 4;
        self.echo(&[CMD_READ32])?;
        self.echo(&address.to_be_bytes())?;
        self.echo(&((aligned / 4) as u32).to_be_bytes())?;
        self.status_ok()?;
        let mut data = self.read(aligned)?;
        self.status_ok()?;
        data.truncate(size);
        Ok(data)
    }

    /// `SEND_DA (0xD7)`：echo(addr, len, sig_len) → 状态 → 写数据 → 读 checksum → 状态。
    pub fn send_da(&mut self, addr: u32, data: &[u8], sig_len: u32) -> Result<()> {
        let len = data.len() as u32;
        self.echo(&[CMD_SEND_DA])?;
        self.echo(&addr.to_be_bytes())?;
        self.echo(&len.to_be_bytes())?;
        self.echo(&sig_len.to_be_bytes())?;
        self.status_ok()?;
        self.write(data)?;
        let checksum = self.read_u16_be()?;
        let _ = checksum;
        self.status_ok()?;
        Ok(())
    }

    /// `SEND_AUTH (0xE2)`：echo(len) → 状态 → 写数据 → 读 checksum → 状态。
    pub fn send_auth(&mut self, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            return Err(Error::invalid_input("认证数据为空"));
        }
        let len = data.len() as u32;
        self.echo(&[CMD_SEND_AUTH])?;
        self.echo(&len.to_be_bytes())?;
        self.status_ok()?;
        self.write(data)?;
        let _checksum = self.read_u16_be()?;
        self.status_ok()?;
        Ok(())
    }

    /// `JUMP_DA (0xD5)`：echo(addr) → 状态。之后设备以 DA 口重新枚举。
    pub fn jump_da(&mut self, addr: u32) -> Result<()> {
        self.echo(&[CMD_JUMP_DA])?;
        self.echo(&addr.to_be_bytes())?;
        self.status_ok()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::ScriptedPort;

    fn conn(rx: Vec<u8>) -> Connection {
        let mut port = ScriptedPort::new(rx);
        port.set_connection_type(ConnectionType::Brom);
        Connection::new(Box::new(port))
    }

    #[test]
    fn handshake_writes_sequence_and_accepts_complements() {
        let mut c = conn(vec![!0xA0u8, !0x0Au8, !0x50u8, !0x05u8]);
        c.handshake().unwrap();
    }

    #[test]
    fn handshake_short_circuits_when_device_replies_a0() {
        let mut c = conn(vec![0xA0]);
        c.handshake().unwrap();
    }

    #[test]
    fn handshake_retries_on_wrong_byte() {
        // 第一轮首字节回 0x00（错）→ i 归 0；随后正常回 4 个补码
        let mut c = conn(vec![0x00, !0xA0u8, !0x0Au8, !0x50u8, !0x05u8]);
        c.handshake().unwrap();
    }

    #[test]
    fn handshake_times_out_without_response() {
        let mut c = conn(Vec::new());
        c.handshake_budget_ms = 60;
        c.retry_delay = Duration::from_millis(1);
        let err = c.handshake().unwrap_err();
        assert_eq!(err.kind, ErrorKind::Timeout);
        assert!(err.message.contains("BROM 握手超时"));
    }

    #[test]
    fn get_hw_code_returns_be_code_and_checks_status() {
        // echo FD + hwcode 0x0668 + status 0
        let mut c = conn(vec![0xFD, 0x06, 0x68, 0x00, 0x00]);
        assert_eq!(c.get_hw_code().unwrap(), 0x0668);
    }

    #[test]
    fn status_sla_required_gives_actionable_message() {
        let mut c = conn(vec![0xFD, 0x06, 0x68, 0x1D, 0x0D]);
        let err = c.get_hw_code().unwrap_err();
        assert!(err.message.contains("SLA"), "{}", err.message);
    }

    #[test]
    fn echo_blocked_0xdc_is_reported_as_preloader_security() {
        let mut c = conn(vec![0xDC]);
        let err = c.echo(&[CMD_GET_HW_CODE]).unwrap_err();
        assert!(err.message.contains("Preloader 安全拦截"), "{}", err.message);
    }

    #[test]
    fn get_hw_sw_ver_reads_three_le_fields() {
        let mut c = conn(vec![
            0xFC, // echo
            0x01, 0x00, // hw_sub
            0x02, 0x00, // hw_ver
            0x03, 0x00, // sw_ver
            0x00, 0x00, // status
        ]);
        assert_eq!(c.get_hw_sw_ver().unwrap(), (1, 2, 3));
    }

    #[test]
    fn get_soc_id_checks_length_bounds() {
        // 长度 33 越界
        let mut c = conn(vec![0xE7, 0x00, 0x00, 0x00, 33]);
        let err = c.get_soc_id().unwrap_err();
        assert!(err.message.contains("SoC ID 长度"), "{}", err.message);

        // 正常 4 字节
        let mut c = conn(vec![0xE7, 0x00, 0x00, 0x00, 4, 1, 2, 3, 4, 0, 0]);
        assert_eq!(c.get_soc_id().unwrap(), vec![1, 2, 3, 4]);
    }

    #[test]
    fn send_da_emits_echo_fields_status_data_checksum_status() {
        let mut rx = vec![];
        rx.extend_from_slice(&[CMD_SEND_DA]); // echo cmd
        rx.extend_from_slice(&[0x20, 0x10, 0x00, 0x00]); // echo addr
        rx.extend_from_slice(&[0x00, 0x00, 0x00, 0x04]); // echo len
        rx.extend_from_slice(&[0x00, 0x00, 0x00, 0x00]); // echo sig_len
        rx.extend_from_slice(&[0x00, 0x00]); // status
        rx.extend_from_slice(&[0x12, 0x34]); // checksum
        rx.extend_from_slice(&[0x00, 0x00]); // final status
        let mut c = conn(rx);
        c.send_da(0x2010_0000, &[0xAA, 0xBB, 0xCC, 0xDD], 0).unwrap();
    }

    #[test]
    fn jump_da_echoes_address_then_status() {
        let mut rx = vec![];
        rx.extend_from_slice(&[CMD_JUMP_DA]);
        rx.extend_from_slice(&[0x00, 0x10, 0x20, 0x30]);
        rx.extend_from_slice(&[0x00, 0x00]);
        let mut c = conn(rx);
        c.jump_da(0x0010_2030).unwrap();
    }

    #[test]
    fn read32_aligns_size_and_returns_truncated_data() {
        let mut rx = vec![];
        rx.push(CMD_READ32);
        rx.extend_from_slice(&[0x00, 0x00, 0x00, 0x10]); // addr echo
        rx.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]); // 4 bytes → 1 word echo
        rx.extend_from_slice(&[0x00, 0x00]); // status
        rx.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0xDD]);
        rx.extend_from_slice(&[0x00, 0x00]); // status
        let mut c = conn(rx);
        assert_eq!(c.read32(0x10, 3).unwrap(), vec![0xAA, 0xBB, 0xCC]);
    }

    #[test]
    fn send_auth_rejects_empty_and_sends_sequence() {
        let mut c = conn(vec![]);
        assert!(c.send_auth(&[]).is_err());

        let mut rx = vec![CMD_SEND_AUTH];
        rx.extend_from_slice(&[0x00, 0x00, 0x00, 0x02]);
        rx.extend_from_slice(&[0x00, 0x00]);
        rx.extend_from_slice(&[0x12, 0x34]);
        rx.extend_from_slice(&[0x00, 0x00]);
        let mut c = conn(rx);
        c.send_auth(&[0x01, 0x02]).unwrap();
    }

    #[test]
    fn echo_mismatch_is_protocol_error() {
        let mut c = conn(vec![0x00]);
        let err = c.echo(&[0x11]).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Protocol);
        assert!(err.message.contains("回显不一致"));
    }

    #[test]
    fn get_target_config_is_be_u32() {
        let mut c = conn(vec![0xD8, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00]);
        assert_eq!(c.get_target_config().unwrap(), 6);
    }
}