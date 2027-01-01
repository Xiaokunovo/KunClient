//! `port` — MTK 字节通道层（协议行为参考 penumbra 1.1.0 `connection/port.rs` + backend，
//! 独立实现，不拷贝其源码）。
//!
//! 这一层只回答两个问题：**这台设备是什么阶段（BROM / Preloader / DA）**、**字节怎么进出**。
//! BROM 命令与 DA 协议都在上层（[`crate::connection`] / [`crate::da`]），与具体通道无关。

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use kun_core::{Error, Result};

use crate::types::K_BROM_FALLBACK_MAX_PACKET;

pub mod serial;

/// 端口对应的 MTK 阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionType {
    Brom,
    Preloader,
    Da,
}

impl ConnectionType {
    pub fn as_str(&self) -> &'static str {
        match self {
            ConnectionType::Brom => "BROM",
            ConnectionType::Preloader => "Preloader",
            ConnectionType::Da => "DA",
        }
    }

    /// 握手后的默认波特率：BROM 115200，Preloader / DA 921600。
    pub fn default_baudrate(&self) -> u32 {
        match self {
            ConnectionType::Brom => 115_200,
            ConnectionType::Preloader | ConnectionType::Da => 921_600,
        }
    }
}

/// 已知的 MTK 家族 USB VID/PID（协议行为参考 penumbra 1.1.0 `KNOWN_PORTS`，独立整理）。
pub const KNOWN_PORTS: &[(u16, u16, ConnectionType)] = &[
    (0x0E8D, 0x0003, ConnectionType::Brom),      // MediaTek USB Port (BROM)
    (0x0E8D, 0x6000, ConnectionType::Preloader), // MediaTek USB Port (Preloader)
    (0x0E8D, 0x2000, ConnectionType::Preloader), // MediaTek USB Port (Preloader)
    (0x0E8D, 0x2001, ConnectionType::Da),        // MediaTek USB Port (DA)
    (0x0E8D, 0x20FF, ConnectionType::Preloader), // MediaTek USB Port (Preloader)
    (0x0E8D, 0x3000, ConnectionType::Preloader), // MediaTek USB Port (Preloader)
    (0x1004, 0x6000, ConnectionType::Preloader), // LG USB Port (Preloader)
    (0x22D9, 0x0006, ConnectionType::Preloader), // OPPO USB Port (Preloader)
    (0x0FCE, 0xF200, ConnectionType::Brom),      // Sony USB Port (BROM)
    (0x0FCE, 0xD1E9, ConnectionType::Brom),      // Sony USB Port (BROM XA1)
    (0x0FCE, 0xD1E2, ConnectionType::Brom),      // Sony USB Port (BROM)
    (0x0FCE, 0xD1EC, ConnectionType::Brom),      // Sony USB Port (BROM L1)
    (0x0FCE, 0xD1DD, ConnectionType::Brom),      // Sony USB Port (BROM F3111)
];

/// 按 VID/PID 查阶段；未知返回 `None`。
pub fn connection_type_for(vid: u16, pid: u16) -> Option<ConnectionType> {
    KNOWN_PORTS
        .iter()
        .find(|&&(v, p, _)| v == vid && p == pid)
        .map(|&(_, _, ct)| ct)
}

/// 字节通道（串口 / LibUsb / 测试脚本）。
pub trait Port: Send {
    fn is_open(&self) -> bool;
    fn last_error(&self) -> String;
    fn max_write_packet(&self) -> usize {
        K_BROM_FALLBACK_MAX_PACKET
    }
    fn clear(&mut self);
    fn write_all(&mut self, buf: &[u8]) -> Result<()>;
    fn read_exact(&mut self, buf: &mut [u8]) -> Result<usize>;
    fn close(&mut self);
    /// 设置单次读超时；默认实现允许（测试端口无真实超时）。
    fn set_timeout(&mut self, _timeout: Option<Duration>) -> Result<()> {
        Ok(())
    }
    fn get_connection_type(&self) -> ConnectionType;
    fn get_port_name(&self) -> String;
}

// ── 测试用脚本端口 ─────────────────────────────────────────────────────────

/// `ScriptedPort`：按脚本回放 RX 字节并记录 TX，用于字节级协议单测。
pub struct ScriptedPort {
    rx: VecDeque<u8>,
    tx: Vec<u8>,
    pub clear_calls: usize,
    pub empty_writes: usize,
    pub fail_writes: bool,
    pub timeouts_set: Vec<u64>,
    open: bool,
    closed: bool,
    max_write_packet: usize,
    connection_type: ConnectionType,
    port_name: String,
}

impl ScriptedPort {
    pub fn new(rx: impl Into<Vec<u8>>) -> Self {
        Self {
            rx: rx.into().into_iter().collect(),
            tx: Vec::new(),
            clear_calls: 0,
            empty_writes: 0,
            fail_writes: false,
            timeouts_set: Vec::new(),
            open: true,
            closed: false,
            max_write_packet: K_BROM_FALLBACK_MAX_PACKET,
            connection_type: ConnectionType::Brom,
            port_name: "SCRIPT".to_string(),
        }
    }

    pub fn empty() -> Self {
        Self::new(Vec::new())
    }

    pub fn push_rx(&mut self, bytes: &[u8]) {
        self.rx.extend(bytes.iter().copied());
    }

    pub fn written(&self) -> &[u8] {
        &self.tx
    }

    pub fn rx_len(&self) -> usize {
        self.rx.len()
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn set_max_write_packet(&mut self, n: usize) {
        self.max_write_packet = n;
    }

    pub fn set_open(&mut self, open: bool) {
        self.open = open;
    }

    pub fn set_connection_type(&mut self, ct: ConnectionType) {
        self.connection_type = ct;
    }

    pub fn set_port_name(&mut self, name: &str) {
        self.port_name = name.to_string();
    }
}

impl Port for ScriptedPort {
    fn is_open(&self) -> bool {
        self.open
    }

    fn last_error(&self) -> String {
        String::new()
    }

    fn max_write_packet(&self) -> usize {
        self.max_write_packet
    }

    fn clear(&mut self) {
        self.clear_calls += 1;
    }

    fn write_all(&mut self, buf: &[u8]) -> Result<()> {
        if self.fail_writes {
            return Err(Error::transport("scripted port: write failed"));
        }
        if buf.is_empty() {
            self.empty_writes += 1;
            return Ok(());
        }
        self.tx.extend_from_slice(buf);
        Ok(())
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> Result<usize> {
        if self.rx.len() < buf.len() {
            let got = self.rx.len();
            for (slot, b) in buf.iter_mut().zip(self.rx.drain(..)) {
                *slot = b;
            }
            return Err(Error::timeout(format!(
                "scripted port: 期望 {} 字节，只回放了 {} 字节",
                buf.len(),
                got
            )));
        }
        for slot in buf.iter_mut() {
            *slot = self.rx.pop_front().unwrap();
        }
        Ok(buf.len())
    }

    fn close(&mut self) {
        self.closed = true;
        self.open = false;
    }

    fn set_timeout(&mut self, timeout: Option<Duration>) -> Result<()> {
        self.timeouts_set.push(timeout.map(|d| d.as_millis() as u64).unwrap_or(0));
        Ok(())
    }

    fn get_connection_type(&self) -> ConnectionType {
        self.connection_type
    }

    fn get_port_name(&self) -> String {
        self.port_name.clone()
    }
}

// ── 取消辅助 ────────────────────────────────────────────────────────────────

/// 轻量取消令牌：`None` 表示不可取消。
pub type CancelToken = Option<Arc<AtomicBool>>;

pub fn check_cancel(cancel: &CancelToken) -> Result<()> {
    if let Some(flag) = cancel {
        if flag.load(Ordering::Relaxed) {
            return Err(Error::cancelled());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_ports_classify_brom_preloader_da() {
        assert_eq!(connection_type_for(0x0E8D, 0x0003), Some(ConnectionType::Brom));
        assert_eq!(connection_type_for(0x0E8D, 0x2000), Some(ConnectionType::Preloader));
        assert_eq!(connection_type_for(0x0E8D, 0x2001), Some(ConnectionType::Da));
        assert_eq!(connection_type_for(0x22D9, 0x0006), Some(ConnectionType::Preloader));
        assert_eq!(connection_type_for(0x0E8D, 0xDEAD), None);
    }

    #[test]
    fn scripted_port_replays_rx_and_records_tx() {
        let mut port = ScriptedPort::new(vec![1, 2, 3]);
        port.write_all(&[9, 8]).unwrap();
        let mut buf = [0u8; 2];
        assert_eq!(port.read_exact(&mut buf).unwrap(), 2);
        assert_eq!(buf, [1, 2]);
        assert_eq!(port.written(), &[9, 8]);
        // 剩余不足 → 超时错误
        let mut one = [0u8; 2];
        assert!(port.read_exact(&mut one).is_err());
    }
}