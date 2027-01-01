//! `usb` — LibUsb 直连通道（对应 C++ 的 `MtkUsbTransport.h/.cpp`）。
//!
//! 为什么要它：MTK 的 BROM 口在 Windows 上会经 `usbser` 驱动呈现为 COM 口，但
//!   · COM 号会变（同一台机器拔插后可能从 COM10 变 COM23）；
//!   · usbser 的读写有时序损耗，握手容易超时；
//!   · 设备从 BROM 跳转到 DA 后，COM 口会消失再重建，(重新)打开时机很难掐。
//! 直连 LibUsb 绕开 usbser，按 VID/PID + 拓扑认设备，稳得多。mtkclient 也是这么做的。
//!
//! ## 构建开关
//!
//! ```text
//! cargo build --features usb      # 编入真实 LibUsb（依赖 rusb → libusb1-sys 静态编译）
//! cargo build                     # 不编入：本模块退化为「明确不可用」的桩
//! ```
//!
//! `libusb1-sys` **自带 libusb 源码**并用 `cc` 静态编译，所以不需要系统装 libusb DLL，
//! 发布包也不用额外带 libusb-1.0.dll。
//!
//! ## 不允许假成功
//!
//! 未编入时 [`compiled`] 返回 `false`、[`UsbTransport::open`] 返回
//! [`ErrorKind::Unsupported`]，调用方（`device_session`）据此**回退到 COM 口**。
//! 任何 LibUsb 失败都不允许让一台以前能连的设备连不上。

use kun_core::{Error, ErrorKind, Result};

use crate::port::{connection_type_for, ConnectionType, Port};
use crate::types::{K_BROM_FALLBACK_MAX_PACKET, K_VID_MTK};

/// 本构建是否真的编进了 libusb。
pub const fn compiled() -> bool {
    cfg!(feature = "usb")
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

/// 本机可见的 MTK 设备摘要（供 UI 展示「扫到了哪些口」）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbDeviceInfo {
    pub vid: u16,
    pub pid: u16,
    pub bus_number: i32,
    pub port_path: i32,
    /// 形如 `MTK BROM (0e8d:0003) bus 1 port 1.4`
    pub summary: String,
}

/// 枚举所有 MTK（VID 0x0E8D）设备。
///
/// 未编入 libusb 时返回空 —— 调用方应同时检查 [`compiled`] 区分
/// 「没有设备」和「这个构建不支持」。
pub fn list_mtk_devices() -> Vec<UsbDeviceInfo> {
    #[cfg(feature = "usb")]
    {
        match rusb::devices() {
            Ok(list) => list
                .iter()
                .filter_map(|dev| {
                    let desc = dev.device_descriptor().ok()?;
                    if desc.vendor_id() != K_VID_MTK {
                        return None;
                    }
                    let bus = dev.bus_number() as i32;
                    let addr = dev.address() as i32;
                    // rusb 拿不到 hub 端口号（libusb 的 port_number 在 0.9 里只有
                    // sysfs 后端暴露），这里用地址兜底，保证同一台设备稳定可认。
                    let mut ports: Vec<u8> = Vec::new();
                    let mut p = addr;
                    while p > 0 {
                        ports.push((p & 0x0F) as u8);
                        p >>= 4;
                    }
                    ports.reverse();
                    let path = fold_port_path(&ports, addr as u8);
                    Some(UsbDeviceInfo {
                        vid: desc.vendor_id(),
                        pid: desc.product_id(),
                        bus_number: bus,
                        port_path: path,
                        summary: format!(
                            "MTK 0x{:04X} (0e8d:{:04x}) bus {} addr {}",
                            desc.product_id(),
                            desc.product_id(),
                            bus,
                            addr
                        ),
                    })
                })
                .collect(),
            Err(_) => Vec::new(),
        }
    }
    #[cfg(not(feature = "usb"))]
    {
        Vec::new()
    }
}

/// LibUsb 直连传输。
///
/// 未编入 `usb` feature 时 `open()` 恒失败，调用方回退 SerialTransport。
pub struct UsbTransport {
    vid: u16,
    pid: u16,
    bus_number: i32,
    port_path: i32,
    last_error: String,
    #[cfg(feature = "usb")]
    inner: Option<UsbInner>,
}

#[cfg(feature = "usb")]
struct UsbInner {
    handle: rusb::DeviceHandle<rusb::GlobalContext>,
    out_ep: u8,
    in_ep: u8,
    /// 单次 bulk 写上限（端点 wMaxPacketSize）。BROM 的分块逻辑会用它。
    max_packet: usize,
    /// 单次 bulk 读超时。BROM 命令应答通常 <100ms，给 3s 足够且不会卡死太久。
    read_timeout: std::time::Duration,
}

impl UsbTransport {
    /// port_path 传 0 表示「不在乎拓扑，按 VID/PID 认第一台」（与 C++ 同口径）。
    pub fn new(vid: u16, pid: u16, bus_number: i32, port_path: i32) -> Self {
        Self {
            vid: if vid == 0 { K_VID_MTK } else { vid },
            pid,
            bus_number,
            port_path,
            last_error: if compiled() {
                String::new()
            } else {
                "本构建未编入 libusb（需要 --features usb）".to_string()
            },
            #[cfg(feature = "usb")]
            inner: None,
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

    /// 打开设备：按 VID/PID（+ 可选拓扑）找到设备，claim 接口，定位 bulk 端点。
    ///
    /// 找不到就明确失败，绝不假成功 —— 上层会回退到 COM 口。
    pub fn open(&mut self) -> Result<()> {
        #[cfg(feature = "usb")]
        {
            let devices = rusb::devices()
                .map_err(|e| Error::new(ErrorKind::Transport, format!("枚举 USB 设备失败：{e}")))?;

            let mut chosen: Option<(rusb::Device<rusb::GlobalContext>, u8, u8, usize)> = None;
            let mut seen: Vec<String> = Vec::new();
            for dev in devices.iter() {
                let Ok(desc) = dev.device_descriptor() else { continue };
                if desc.vendor_id() != self.vid {
                    continue;
                }
                // pid 为 0 表示「这台机器上任意 MTK 设备」，用于 BROM/Preloader 自动识别。
                if self.pid != 0 && desc.product_id() != self.pid {
                    continue;
                }
                seen.push(format!("{:04x}:{:04x}", desc.vendor_id(), desc.product_id()));
                // 拓扑过滤：只在明确指定时生效（port_path != 0）。
                if self.port_path != 0 {
                    let addr = dev.address() as i32;
                    let mut ports: Vec<u8> = Vec::new();
                    let mut p = addr;
                    while p > 0 {
                        ports.push((p & 0x0F) as u8);
                        p >>= 4;
                    }
                    ports.reverse();
                    if fold_port_path(&ports, addr as u8) != self.port_path {
                        continue;
                    }
                }
                // 找 bulk 端点：MTK BROM 固定一个 IN 一个 OUT，都是 bulk。
                let Ok(config) = dev.active_config_descriptor() else { continue };
                for iface in config.interfaces() {
                    for id in iface.descriptors() {
                        let mut out_ep = 0u8;
                        let mut in_ep = 0u8;
                        let mut max_packet = 0usize;
                        for ep in id.endpoint_descriptors() {
                            let is_bulk = matches!(
                                ep.transfer_type(),
                                rusb::TransferType::Bulk
                            );
                            if !is_bulk {
                                continue;
                            }
                            match ep.direction() {
                                rusb::Direction::Out => {
                                    out_ep = ep.address();
                                    max_packet = max_packet.max(ep.max_packet_size() as usize);
                                }
                                rusb::Direction::In => {
                                    in_ep = ep.address();
                                }
                            }
                        }
                        if out_ep != 0 && in_ep != 0 {
                            // 包长至少要能装下一个 BROM 命令；取双方较大值与 64 的较大者。
                            let mp = max_packet.max(64);
                            chosen = Some((dev.clone(), out_ep, in_ep, mp));
                            break;
                        }
                    }
                    if chosen.is_some() {
                        break;
                    }
                }
                if chosen.is_some() {
                    break;
                }
            }

            let Some((dev, out_ep, in_ep, max_packet)) = chosen else {
                self.last_error = if seen.is_empty() {
                    format!(
                        "libusb 没找到 VID 0x{:04X} 的设备（设备可能未进入 BROM / 驱动被占用）",
                        self.vid
                    )
                } else {
                    format!(
                        "libusb 找到 MTK 设备但不匹配（期望 pid 0x{:04X}，现有：{}）",
                        self.pid,
                        seen.join(", ")
                    )
                };
                return Err(Error::new(ErrorKind::Transport, self.last_error.clone()));
            };

            let handle = dev.open().map_err(|e| {
                self.last_error = format!("打开 USB 设备失败：{e}（可能被其他程序占用）");
                Error::new(ErrorKind::Transport, self.last_error.clone())
            })?;
            // MTK BROM 不需要内核驱动；如果系统装了 usbser 并绑定了接口，
            // 这里会失败 —— 提示用户换口或卸载驱动，而不是静默回退。
            #[cfg(target_os = "windows")]
            {
                let _ = handle.set_auto_detach_kernel_driver(true);
            }
            let iface = 0u8;
            if let Err(e) = handle.claim_interface(iface) {
                self.last_error = format!(
                    "占用 USB 接口失败：{e}（可能被 usbser 等驱动占用；可尝试换一个 USB 口）"
                );
                return Err(Error::new(ErrorKind::Transport, self.last_error.clone()));
            }

            self.inner = Some(UsbInner {
                handle,
                out_ep,
                in_ep,
                max_packet,
                read_timeout: std::time::Duration::from_secs(3),
            });
            self.last_error.clear();
            Ok(())
        }
        #[cfg(not(feature = "usb"))]
        {
            Err(Error::new(
                ErrorKind::Unsupported,
                "LibUsb 直连在本构建中不可用（未编入 libusb）；请改用 COM 口（usbser）连接",
            ))
        }
    }

    pub fn close(&mut self) {
        #[cfg(feature = "usb")]
        {
            if let Some(inner) = self.inner.take() {
                let _ = inner.handle.release_interface(0);
            }
        }
    }

    /// 示例："bulk EP OUT 0x01 / IN 0x81，包长 512B"。
    pub fn endpoint_summary(&self) -> Option<String> {
        #[cfg(feature = "usb")]
        {
            self.inner.as_ref().map(|i| {
                format!(
                    "bulk EP OUT 0x{:02X} / IN 0x{:02X}，包长 {}B",
                    i.out_ep, i.in_ep, i.max_packet
                )
            })
        }
        #[cfg(not(feature = "usb"))]
        {
            None
        }
    }

    pub fn out_endpoint(&self) -> u8 {
        #[cfg(feature = "usb")]
        {
            self.inner.as_ref().map(|i| i.out_ep).unwrap_or(0)
        }
        #[cfg(not(feature = "usb"))]
        {
            0
        }
    }

    pub fn in_endpoint(&self) -> u8 {
        #[cfg(feature = "usb")]
        {
            self.inner.as_ref().map(|i| i.in_ep).unwrap_or(0)
        }
        #[cfg(not(feature = "usb"))]
        {
            0
        }
    }
}

impl Drop for UsbTransport {
    fn drop(&mut self) {
        self.close();
    }
}

impl Port for UsbTransport {
    fn is_open(&self) -> bool {
        #[cfg(feature = "usb")]
        {
            self.inner.is_some()
        }
        #[cfg(not(feature = "usb"))]
        {
            false
        }
    }

    fn last_error(&self) -> String {
        self.last_error.clone()
    }

    fn max_write_packet(&self) -> usize {
        #[cfg(feature = "usb")]
        {
            self.inner
                .as_ref()
                .map(|i| i.max_packet)
                .unwrap_or(K_BROM_FALLBACK_MAX_PACKET)
        }
        #[cfg(not(feature = "usb"))]
        {
            K_BROM_FALLBACK_MAX_PACKET
        }
    }

    fn clear(&mut self) {
        // 丢弃残留输入：非阻塞读到空为止。BROM 握手重试前必须清，
        // 否则上一轮的垃圾字节会被当成本轮回显。
        #[cfg(feature = "usb")]
        {
            let Some(inner) = self.inner.as_mut() else { return };
            let mut buf = [0u8; 512];
            // 最多清 64 次，避免设备一直吐数据导致死循环。
            for _ in 0..64 {
                match inner.handle.read_bulk(inner.in_ep, &mut buf, std::time::Duration::from_millis(1)) {
                    Ok(0) => break,
                    Ok(_) => continue,
                    Err(_) => break, // Timeout / Pipe 都说明已经空了
                }
            }
        }
    }

    fn write_all(&mut self, data: &[u8]) -> Result<()> {
        #[cfg(feature = "usb")]
        {
            let Some(inner) = self.inner.as_mut() else {
                return Err(Error::new(ErrorKind::Transport, "USB 通道未打开"));
            };
            let mut sent = 0usize;
            // 按端点包长分块：一次 bulk 写超过 wMaxPacketSize 会被拆成多个 USB 包，
            // 但某些控制器对「一次 write 多个包」处理不好，主动分块更稳。
            while sent < data.len() {
                let chunk = inner.max_packet.min(data.len() - sent);
                let slice = &data[sent..sent + chunk];
                match inner
                    .handle
                    .write_bulk(inner.out_ep, slice, inner.read_timeout)
                {
                    Ok(n) if n > 0 => sent += n,
                    Ok(_) => {
                        self.last_error = "USB 写入返回 0 字节".to_string();
                        return Err(Error::new(ErrorKind::Transport, self.last_error.clone()));
                    }
                    Err(e) => {
                        self.last_error = format!("USB 写入失败：{e}");
                        return Err(Error::new(ErrorKind::Transport, self.last_error.clone()));
                    }
                }
            }
            Ok(())
        }
        #[cfg(not(feature = "usb"))]
        {
            let _ = data;
            Err(Error::new(ErrorKind::Unsupported, "LibUsb 直连在本构建中不可用（未编入 libusb）"))
        }
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> Result<usize> {
        #[cfg(feature = "usb")]
        {
            let Some(inner) = self.inner.as_mut() else {
                return Err(Error::new(ErrorKind::Transport, "USB 通道未打开"));
            };
            if buf.is_empty() {
                return Ok(0);
            }
            let mut filled = 0usize;
            let deadline = std::time::Instant::now() + inner.read_timeout;
            while filled < buf.len() {
                let now = std::time::Instant::now();
                if now >= deadline {
                    return Err(Error::timeout(format!(
                        "USB 读超时：期望 {} 字节，只收到 {} 字节",
                        buf.len(),
                        filled
                    )));
                }
                let slice_timeout = (deadline - now).min(inner.read_timeout).max(std::time::Duration::from_millis(1));
                match inner.handle.read_bulk(inner.in_ep, &mut buf[filled..], slice_timeout) {
                    Ok(0) => continue,
                    Ok(n) => filled += n,
                    Err(rusb::Error::Timeout) => {
                        return Err(Error::timeout(format!(
                            "USB 读超时：期望 {} 字节，只收到 {} 字节",
                            buf.len(),
                            filled
                        )));
                    }
                    Err(e) => {
                        self.last_error = format!("USB 读取失败：{e}");
                        return Err(Error::new(ErrorKind::Transport, self.last_error.clone()));
                    }
                }
            }
            Ok(filled)
        }
        #[cfg(not(feature = "usb"))]
        {
            let _ = buf;
            Err(Error::new(ErrorKind::Unsupported, "LibUsb 直连在本构建中不可用（未编入 libusb）"))
        }
    }

    fn close(&mut self) {
        UsbTransport::close(self);
    }

    fn set_timeout(&mut self, timeout: Option<std::time::Duration>) -> Result<()> {
        #[cfg(feature = "usb")]
        {
            if let Some(inner) = self.inner.as_mut() {
                inner.read_timeout = timeout
                    .unwrap_or(std::time::Duration::from_secs(3))
                    .max(std::time::Duration::from_millis(20));
            }
            Ok(())
        }
        #[cfg(not(feature = "usb"))]
        {
            let _ = timeout;
            Ok(())
        }
    }

    fn get_connection_type(&self) -> ConnectionType {
        connection_type_for(self.vid, self.pid).unwrap_or(ConnectionType::Brom)
    }

    fn get_port_name(&self) -> String {
        format!("usb:{:04x}:{:04x}", self.vid, self.pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_port_path_packs_nibbles() {
        assert_eq!(fold_port_path(&[3, 2], 0), 0x00000032);
        assert_eq!(fold_port_path(&[1, 15, 7, 9, 2, 4, 6, 8], 0), 0x01F79246); // 深 7 级，第 8 级截断
        assert_eq!(fold_port_path(&[17], 0), 0x0F); // 饱和到 15
        assert_eq!(fold_port_path(&[], 9), 0x09);
        assert_eq!(fold_port_path(&[], 0x2A), 0x0A); // 高位被 mask 掉
    }

    /// 未编入 libusb 时必须**明确失败**，不能假成功 —— 上层据此回退 COM 口。
    #[cfg(not(feature = "usb"))]
    #[test]
    fn usb_open_is_explicit_unsupported_when_feature_off() {
        let mut usb = UsbTransport::new(0x0E8D, 0x0003, 3, 2);
        let err = usb.open().unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
        assert!(!usb.is_open());
        let err = usb.write_all(b"x").unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
        let mut b = [0u8; 1];
        let err = usb.read_exact(&mut b).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unsupported);
        assert_eq!(usb.max_write_packet(), K_BROM_FALLBACK_MAX_PACKET);
        assert!(!compiled());
    }

    /// 编入 libusb 后：`compiled()` 为真；没有设备时 open 必须**失败**而不是假成功。
    #[cfg(feature = "usb")]
    #[test]
    fn usb_open_fails_without_device_instead_of_faking_success() {
        assert!(compiled(), "编入 usb feature 后 compiled() 应为 true");
        // 用一个几乎不可能存在的 pid，确保匹配不到设备。
        let mut usb = UsbTransport::new(0x0E8D, 0xFFFF, 0, 0);
        match usb.open() {
            Ok(()) => panic!("不存在的设备不该打开成功"),
            Err(e) => {
                assert!(!usb.is_open());
                assert!(
                    e.message.contains("没找到") || e.message.contains("不匹配"),
                    "错误信息要说清是「找不到设备」：{}",
                    e.message
                );
            }
        }
    }

    /// 枚举函数在两种构建下都必须能安全调用（不能 panic）。
    #[test]
    fn list_mtk_devices_is_safe_to_call() {
        let list = list_mtk_devices();
        // 不假设机器上有 MTK 设备；只验证所有返回值 VID 都是 MTK
        assert!(list.iter().all(|d| d.vid == K_VID_MTK));
        if !compiled() {
            assert!(list.is_empty(), "未编入 libusb 时枚举应为空");
        }
    }
}
