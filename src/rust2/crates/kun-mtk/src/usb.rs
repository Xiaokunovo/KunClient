//! `usb` — LibUsb 直连通道（对应 C++ 的 `MtkUsbTransport.h/.cpp`）。
//!
//! 🔴 本构建**不包含 libusb**（任务依赖约束：除 kun-core 外只允许 serialport(optional)
//! 与 serde_json）。因此本模块提供的是 C++ `KC_MTK_USB=0` 分支的等价物：
//!   · [`compiled`] 恒为 `false`；
//!   · [`UsbTransport::open`] 恒返回 [`ErrorKind::Unsupported`]（明确失败，不假成功）；
//!   · 所有 [`crate::transport::Transport`] 方法恒返回 `Unsupported` 错误；
//!   · 调用方（`device_session`）按 C++ 契约**回退到 COM 口**（见 MtkDeviceSession 的
//!     preferUsb 说明）：LibUsb 的任何失败都不允许让一台以前能连的设备连不上。
//!
//! 若未来接入 libusb（nusb / libusb1-sys），这里整体替换为真实实现即可，
//! [`UsbTransport`] 的公开形状（构造参数 vid/pid/bus_number/port_path、
//! endpoint_summary、max_write_packet）保持不变。

use kun_core::{Error, ErrorKind, Result};

use crate::transport::Transport;
use crate::types::{K_BROM_FALLBACK_MAX_PACKET, K_VID_MTK};

/// 本构建是否真的编进了 libusb。恒为 `false`（见模块文档）。
pub fn compiled() -> bool {
    false
}

/// LibUsb 直连候选设备的拓扑信息折叠：每个 hub 端口号占 4 bit，深 7 级也只要 28 bit。
/// 纯函数，与 C++ 的 foldPortPath 同口径；端口号 > 15 时饱和到 15。
pub fn fold_port_path(ports: &[u8], fallback_port_number: u8) -> i32 {
    if ports.is_empty() {
        return (fallback_port_number & 0x0F) as i32;
    }
    let mut path: i32 = 0;
    let use_len = ports.len().min(7);
    for &p in &ports[..use_len] {
        path = (path << 4) | (p.min(15) as i32);
    }
    path
}

/// LibUsb 直连传输（本构建恒不可用 —— 见模块文档）。
/// open() 失败后调用方回退 SerialTransport；不要在用户侧静默假成功。
pub struct UsbTransport {
    vid: u16,
    pid: u16,
    bus_number: i32,
    port_path: i32,
    last_error: String,
}

impl UsbTransport {
    /// port_path 传 0 表示「不在乎拓扑，按 VID/PID 认第一台」（与 C++ 同口径）。
    pub fn new(vid: u16, pid: u16, bus_number: i32, port_path: i32) -> Self {
        Self {
            vid: if vid == 0 { K_VID_MTK } else { vid },
            pid,
            bus_number,
            port_path,
            last_error: "本构建未包含 libusb（kun-mtk 依赖约束：仅 kun-core + serialport）".to_string(),
        }
    }

    pub fn vid(&self) -> u16 {
        self.vid
    }

    pub fn pid(&self) -> u16 {
        self.pid
    }

    pub fn bus_number(&self) -> i32 {
        self.bus_number
    }

    pub fn port_path(&self) -> i32 {
        self.port_path
    }

    /// 失败原因（固定为 Unsupported，见模块文档）。
    pub fn open(&mut self) -> Result<()> {
        Err(Error::new(
            ErrorKind::Unsupported,
            "LibUsb 直连在本构建中不可用（未编入 libusb）；请改用 COM 口（usbser）连接",
        ))
    }

    pub fn close(&mut self) {}

    /// 示例："bulk EP OUT 0x01 / IN 0x81，包长 512B"。本构建恒为 None。
    pub fn endpoint_summary(&self) -> Option<String> {
        None
    }

    pub fn out_endpoint(&self) -> u8 {
        0
    }

    pub fn in_endpoint(&self) -> u8 {
        0
    }
}

impl Transport for UsbTransport {
    fn is_open(&self) -> bool {
        false
    }

    fn last_error(&self) -> String {
        self.last_error.clone()
    }

    fn max_write_packet(&self) -> usize {
        K_BROM_FALLBACK_MAX_PACKET
    }

    fn clear(&mut self) {}

    fn write_all(&mut self, _data: &[u8]) -> Result<()> {
        Err(Error::new(ErrorKind::Unsupported, "LibUsb 直连在本构建中不可用（未编入 libusb）"))
    }

    fn read_exact(&mut self, _bytes: usize, _timeout_ms: u64) -> Result<Vec<u8>> {
        Err(Error::new(ErrorKind::Unsupported, "LibUsb 直连在本构建中不可用（未编入 libusb）"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_open_is_explicit_unsupported_not_fake_ok() {
        let mut usb = UsbTransport::new(0x0E8D, 0x0003, 3, 2);
        let err = usb.open().unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
        assert!(!usb.is_open());
        let err = usb.write_all(b"x").unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
        let err = usb.read_exact(1, 10).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
        assert_eq!(usb.max_write_packet(), K_BROM_FALLBACK_MAX_PACKET);
        assert!(!compiled());
    }

    #[test]
    fn fold_port_path_packs_nibbles() {
        assert_eq!(fold_port_path(&[3, 2], 0), 0x00000032);
        assert_eq!(fold_port_path(&[1, 15, 7, 9, 2, 4, 6, 8], 0), 0x01F79246); // 深 7 级，第 8 级截断
        assert_eq!(fold_port_path(&[17], 0), 0x0F); // 饱和到 15
        assert_eq!(fold_port_path(&[], 9), 0x09);
        assert_eq!(fold_port_path(&[], 0x2A), 0x0A); // 高位被 mask 掉
    }
}
