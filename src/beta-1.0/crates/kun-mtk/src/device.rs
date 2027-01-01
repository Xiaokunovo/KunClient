//! `device` — MTK 设备发现（对应 C++ 的 `MtkDevice.h/.cpp`）。
//!
//! 设备识别（口径与上游一致）：
//!   · VID 固定 0x0E8D（MediaTek）；
//!   · PID 区分阶段：BROM（0x0003 及变体）/ 0x2000=Preloader / 0x2001=DA；
//!   · 经 usbser 驱动呈现为 COM 口（友好名常见 "MTK USB Port (COMxx)"）。
//!
//! feature `serial`：经 `serialport::available_ports()` 枚举（serialport 在 Windows 下
//! 走 SetupAPI + cfgmgr32，能拿到 VID/PID + COM 口号）；未启用 feature 时
//! [`scan_mtk_devices`] 返回空（与 C++ 的 `KC_MTK_USB=0` 降级壳一致）。
//!
//! LibUsb 侧枚举（[`scan_mtk_usb_targets`]）：本构建未包含 libusb → 恒返回空，
//! 调用方按「USB 不可用」回退串口，这是正常路径。
//!
//! 挑选逻辑（[`select_mtk_device`] / [`select_mtk_usb_target`]）是**纯函数**，
//! 与 C++ findMtkDevice() 的缺陷 ③ 口径逐条对齐：
//!   · Disconnected → "BROM 侧可用"：只在 Brom/Preloader 里挑，显式跳过 Da，
//!     BROM 优先于 Preloader；
//!   · 其它 atLeast → 阶段 >= atLeast；
//!   · 多候选时优先有 COM 口，其次阶段更高。

use crate::types::{DeviceStage, K_PID_BROM, K_PID_DA, K_PID_PRELOADER, is_brom_pid, stage_from_vid_pid};

/// 一个在线 MTK 设备（按阶段归类）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MtkUsbDevice {
    pub stage: DeviceStage,
    pub vid: u16,
    pub pid: u16,
    /// 关联 COM 口（无驱动 / 无端口时为空）。
    pub com_port: String,
    /// 设备实例 ID（诊断用）。
    pub device_path: String,
}

/// LibUsb 侧的一个候选设备（只有 USB 拓扑信息，没有 COM 口概念）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MtkUsbTarget {
    pub stage: DeviceStage,
    pub vid: u16,
    pub pid: u16,
    pub bus_number: i32,
    /// 折叠后的端口路径（离根集线器逐级端口号，每级 4 bit）。
    pub port_path: i32,
    /// 诊断用，例："BUS 3 端口 2"。
    pub topo_label: String,
}

/// USB-only 候选在 `com_port` 为空时，用这个字符串作为 `--port` 的稳定选择器。
/// 形如 `USB:0E8D:0003:1:4`（VID:PID:bus:port_path）。有 COM 口的设备仍直接用 COMx。
pub const USB_SELECTOR_PREFIX: &str = "USB:";

pub fn usb_port_selector(vid: u16, pid: u16, bus_number: i32, port_path: i32) -> String {
    format!("{USB_SELECTOR_PREFIX}{vid:04X}:{pid:04X}:{bus_number}:{port_path}")
}

pub fn parse_usb_port_selector(selector: &str) -> Option<(u16, u16, i32, i32)> {
    let rest = selector.strip_prefix(USB_SELECTOR_PREFIX)?;
    let mut parts = rest.split(':');
    let vid = u16::from_str_radix(parts.next()?, 16).ok()?;
    let pid = u16::from_str_radix(parts.next()?, 16).ok()?;
    let bus_number = parts.next()?.parse::<i32>().ok()?;
    let port_path = parts.next()?.parse::<i32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((vid, pid, bus_number, port_path))
}

pub fn is_usb_port_selector(selector: &str) -> bool {
    parse_usb_port_selector(selector).is_some()
}

impl MtkUsbDevice {
    /// 传给 CLI `--port` / worker 的通道标识：有 COM 用 COM，无 COM 用 USB 选择器。
    pub fn port_selector(&self) -> String {
        if !self.com_port.is_empty() {
            self.com_port.clone()
        } else if is_usb_port_selector(&self.device_path) {
            self.device_path.clone()
        } else {
            String::new()
        }
    }
}

/// 三种 PID → 设备阶段（未命中 → Disconnected）。
pub fn stage_from_pid(pid: u16) -> DeviceStage {
    match pid {
        K_PID_BROM => DeviceStage::Brom,
        K_PID_PRELOADER => DeviceStage::Preloader,
        K_PID_DA => DeviceStage::Da,
        _ => DeviceStage::Disconnected,
    }
}

/// LibUsb 枚举口径：BROM 变体 PID 都算 Brom。
pub fn stage_from_pid_extended(pid: u16) -> DeviceStage {
    if is_brom_pid(pid) {
        return DeviceStage::Brom;
    }
    stage_from_pid(pid)
}

/// 串口产品名兜底：有些 usbser / 厂商驱动在 `available_ports()` 里拿不到 VID/PID
/// （或回报为 0），但产品名 / 制造商仍带 MTK 标志。只认足够明确的词，避免把普通
/// USB 串口误判成刷机口。`Preloader` / `DA` 关键字按阶段归类，其余 MTK 词归 BROM。
pub fn stage_from_port_text(vid: u16, pid: u16, manufacturer: Option<&str>, product: Option<&str>, port_name: &str) -> DeviceStage {
    let known = stage_from_vid_pid(vid, pid);
    if known != DeviceStage::Disconnected {
        return known;
    }
    // 只有 VID/PID 不可用时才允许文字兜底（已知但未知阶段不猜）。
    if vid != 0 || pid != 0 {
        return DeviceStage::Disconnected;
    }
    let text = format!(
        "{} {} {}",
        manufacturer.unwrap_or(""),
        product.unwrap_or(""),
        port_name
    )
    .to_ascii_lowercase();
    let mtk_brand = text.contains("mediatek")
        || text.contains("mtk usb")
        || text.contains("mtk vcom")
        || text.contains("media tek");
    if !mtk_brand {
        return DeviceStage::Disconnected;
    }
    if text.contains("preloader") || text.contains("pre-loader") {
        DeviceStage::Preloader
    } else if text.contains("da usb") || text.contains("download agent") || text.contains(" vcom da") {
        DeviceStage::Da
    } else {
        DeviceStage::Brom
    }
}

/// 从友好名里抠 COM 口号："MTK USB Port (COM7)" → "COM7"。
/// 大小写不敏感；返回大写形式；没有则返回 None。
pub fn com_port_from_friendly_name(friendly: &str) -> Option<String> {
    let bytes = friendly.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        if bytes[i..i + 3].eq_ignore_ascii_case(b"COM") {
            let mut j = i + 3;
            let digits_start = j;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > digits_start {
                return Some(friendly[i..j].to_uppercase());
            }
            // "COM" 后面不是数字：继续往后找（如 "COMSTRONG" 不算）
        }
        i += 1;
    }
    None
}

/// BROM 侧优先级：BROM > Preloader（数值**大于** Preloader）。
/// 与 enum 的数值序相反，因为 Preloader 驻留下载代理，BROM 握手接不上它。
fn brom_side_rank(stage: DeviceStage) -> u8 {
    match stage {
        DeviceStage::Brom => 2,
        DeviceStage::Preloader => 1,
        _ => 0, // Da / Disconnected：BROM 侧不认
    }
}

/// 挑选口径（与 C++ findMtkDevice 逐条对齐）：
///   · at_least == Disconnected → 只挑 BROM/Preloader（跳过 Da），BROM 优先；
///   · 其它 → stage >= at_least；
///   · 优先有 COM 口 > 阶段更高。
pub fn select_mtk_device(devices: &[MtkUsbDevice], at_least: DeviceStage) -> Option<&MtkUsbDevice> {
    let want_brom_side = at_least == DeviceStage::Disconnected;

    let mut best: Option<&MtkUsbDevice> = None;
    for device in devices {
        if want_brom_side {
            if brom_side_rank(device.stage) == 0 {
                continue;
            }
        } else if (device.stage as u8) < (at_least as u8) {
            continue;
        }
        best = match best {
            None => Some(device),
            Some(current) => {
                let has_port = !device.com_port.is_empty();
                let best_has_port = !current.com_port.is_empty();
                if has_port != best_has_port {
                    if has_port { Some(device) } else { Some(current) }
                } else {
                    let rank = if want_brom_side {
                        brom_side_rank(device.stage) as i32
                    } else {
                        device.stage as i32
                    };
                    let best_rank = if want_brom_side {
                        brom_side_rank(current.stage) as i32
                    } else {
                        current.stage as i32
                    };
                    if rank > best_rank { Some(device) } else { Some(current) }
                }
            }
        };
    }
    best
}

/// LibUsb 侧的挑选口径与 select_mtk_device 逐条对齐；无 COM 口维度，只比阶段优先级。
pub fn select_mtk_usb_target(targets: &[MtkUsbTarget], at_least: DeviceStage) -> Option<&MtkUsbTarget> {
    let want_brom_side = at_least == DeviceStage::Disconnected;

    let mut best: Option<&MtkUsbTarget> = None;
    for target in targets {
        if want_brom_side {
            if brom_side_rank(target.stage) == 0 {
                continue;
            }
        } else if (target.stage as u8) < (at_least as u8) {
            continue;
        }
        best = match best {
            None => Some(target),
            Some(current) => {
                let rank = if want_brom_side {
                    brom_side_rank(target.stage) as i32
                } else {
                    target.stage as i32
                };
                let best_rank = if want_brom_side {
                    brom_side_rank(current.stage) as i32
                } else {
                    current.stage as i32
                };
                if rank > best_rank { Some(target) } else { Some(current) }
            }
        };
    }
    best
}

/// 枚举当前在线的 MTK 设备（纯查询，无阻塞 IO）。
/// 未启用 `serial` feature 时返回空（与 C++ 的 KC_MTK_USB=0 降级壳一致）。
#[cfg(feature = "serial")]
pub fn scan_mtk_devices() -> Vec<MtkUsbDevice> {
    let mut result = Vec::new();
    if let Ok(ports) = serialport::available_ports() {
        for port in ports {
            let (stage, vid, pid, device_path) = match port.port_type {
                serialport::SerialPortType::UsbPort(usb) => {
                    let stage = stage_from_port_text(
                        usb.vid,
                        usb.pid,
                        usb.manufacturer.as_deref(),
                        usb.product.as_deref(),
                        &port.port_name,
                    );
                    let path = usb.product.unwrap_or_else(|| usb.serial_number.unwrap_or_default());
                    (stage, usb.vid, usb.pid, path)
                }
                // Windows 某些 VCOM 驱动（尤其 MT6893 等新平台的 OEM 驱动）会以
                // 非 UsbPort 类型出现在 available_ports 中；仍按端口名兜底识别。
                _ => (stage_from_port_text(0, 0, None, None, &port.port_name), 0, 0, String::new()),
            };
            if stage == DeviceStage::Disconnected {
                continue;
            }
            result.push(MtkUsbDevice {
                stage,
                vid,
                pid,
                com_port: port.port_name,
                device_path,
            });
        }
    }

    // 串口列表只覆盖已绑定 usbser 的设备。BROM / Preloader 在没有 COM 口（驱动未
    // 绑定、WinUSB 直连）时仍会出现在 LibUsb 里；把这些设备也并进结果，UI/CLI 才
    // 能发现并选择它们的 USB 选择器，而不是直接报「没有发现 MTK 端口」。
    for target in scan_mtk_usb_targets() {
        let already_has_com = result.iter().any(|d| {
            d.stage == target.stage
                && d.vid == target.vid
                && d.pid == target.pid
                && !d.com_port.is_empty()
        });
        if already_has_com {
            continue;
        }
        result.push(MtkUsbDevice {
            stage: target.stage,
            vid: target.vid,
            pid: target.pid,
            com_port: String::new(),
            device_path: usb_port_selector(
                target.vid,
                target.pid,
                target.bus_number,
                target.port_path,
            ),
        });
    }
    result
}

/// 未启用 `serial` feature：返回空（与 C++ 的 KC_MTK_USB=0 降级壳一致）。
#[cfg(not(feature = "serial"))]
pub fn scan_mtk_devices() -> Vec<MtkUsbDevice> {
    Vec::new()
}

/// LibUsb 侧枚举：按已知 VID/PID 表识别设备；未编入 `usb` feature 时为空。
#[cfg(feature = "usb")]
pub fn scan_mtk_usb_targets() -> Vec<MtkUsbTarget> {
    let Ok(devices) = rusb::devices() else {
        return Vec::new();
    };
    let mut result = Vec::new();
    for dev in devices.iter() {
        let Ok(desc) = dev.device_descriptor() else { continue };
        let stage = stage_from_vid_pid(desc.vendor_id(), desc.product_id());
        if stage == DeviceStage::Disconnected {
            continue;
        }
        let bus_number = dev.bus_number() as i32;
        let mut ports = dev.port_numbers().unwrap_or_default();
        if ports.is_empty() {
            let one = dev.port_number();
            ports.push(if one > 0 { one } else { dev.address() });
        }
        let port_path = crate::usb::fold_port_path(&ports, dev.address());
        result.push(MtkUsbTarget {
            stage,
            vid: desc.vendor_id(),
            pid: desc.product_id(),
            bus_number,
            port_path,
            topo_label: format!("BUS {bus_number} 端口 {port_path:#X}"),
        });
    }
    result
}

/// 未编入 libusb：没有 LibUsb 候选（调用方仍可用 COM 口枚举）。
#[cfg(not(feature = "usb"))]
pub fn scan_mtk_usb_targets() -> Vec<MtkUsbTarget> {
    Vec::new()
}

/// 在扫描结果里挑一个可用设备（见模块文档的挑选口径）。
pub fn find_mtk_device(at_least: DeviceStage) -> Option<MtkUsbDevice> {
    select_mtk_device(&scan_mtk_devices(), at_least).cloned()
}

/// 在 LibUsb 侧挑一个可用设备（口径与 find_mtk_device 一致）。
pub fn find_mtk_usb_target(at_least: DeviceStage) -> Option<MtkUsbTarget> {
    select_mtk_usb_target(&scan_mtk_usb_targets(), at_least).cloned()
}

/// 端口锁定判定的结果（见 [`relock_mtk_port`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortLock {
    /// 锁定的端口仍在（同一台设备，没跳口）。
    Same(MtkUsbDevice),
    /// 锁定的端口不在了：同一台 MTK 设备重新枚举到了新端口
    /// （BROM → Preloader → DA 跳口，COM 口号通常会变）。
    Jumped { from: String, to: MtkUsbDevice },
    /// 之前还没锁过端口 → 首次锁定到扫描到的设备。
    New(MtkUsbDevice),
    /// 没有发现任何带连接选择器的 MTK 设备（掉线 / 还没进引导模式）。
    Missing,
}

/// 端口锁定候选的阶段优先级：BROM > Preloader > DA。
/// 天玑 1200 及以下在 BROM → DA 之间会跳口（PID 0x0003 → 0x2001），
/// 同一时刻机器上可能同时挂着旧阶段的残留枚举，优先挑能握手的阶段。
fn lock_rank(stage: DeviceStage) -> u8 {
    match stage {
        DeviceStage::Brom => 3,
        DeviceStage::Preloader => 2,
        DeviceStage::Da => 1,
        DeviceStage::Disconnected => 0,
    }
}

/// MTK「端口锁定」：设备跳口（BROM → Preloader → DA，Windows 重新绑定 usbser 后
/// COM 口号常常从 COM5 变成 COM7）时，把锁定的端口跟到同一台 MTK 设备的新端口上，
/// 而不是继续用已经打不开的旧口号。
///
/// 规则：
///   · `locked` 匹配当前任一设备的选择器（COM 口 / USB 选择器，大小写不敏感）→ [`PortLock::Same`]；
///   · 否则在带选择器的设备里按 BROM > Preloader > DA 挑一个（同档先扫到的优先）；
///   · `locked` 为空 → [`PortLock::New`]；非空但匹配不上 → [`PortLock::Jumped`]；
///   · 没有任何带选择器的设备 → [`PortLock::Missing`]（调用方保留旧锁，等设备再出现）。
///
/// 纯函数：不碰串口/注册表，便于单测。
pub fn relock_mtk_port(locked: &str, devices: &[MtkUsbDevice]) -> PortLock {
    let usable: Vec<&MtkUsbDevice> = devices
        .iter()
        .filter(|d| !d.port_selector().is_empty())
        .collect();
    if !locked.is_empty() {
        if let Some(same) = usable
            .iter()
            .find(|d| d.port_selector().eq_ignore_ascii_case(locked))
        {
            return PortLock::Same((*same).clone());
        }
    }
    let mut best: Option<&MtkUsbDevice> = None;
    for dev in usable {
        best = match best {
            None => Some(dev),
            Some(cur) => {
                if lock_rank(dev.stage) > lock_rank(cur.stage) {
                    Some(dev)
                } else {
                    Some(cur)
                }
            }
        };
    }
    match best {
        Some(dev) if locked.is_empty() => PortLock::New(dev.clone()),
        Some(dev) => PortLock::Jumped {
            from: locked.to_string(),
            to: dev.clone(),
        },
        None => PortLock::Missing,
    }
}

/// 传输层探测用的 PID 阶段名（日志）。
pub fn stage_name(stage: DeviceStage) -> &'static str {
    stage.name()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::K_VID_MTK;

    fn device(stage: DeviceStage, com_port: &str) -> MtkUsbDevice {
        MtkUsbDevice {
            stage,
            vid: K_VID_MTK,
            pid: match stage {
                DeviceStage::Brom => K_PID_BROM,
                DeviceStage::Preloader => K_PID_PRELOADER,
                DeviceStage::Da => K_PID_DA,
                DeviceStage::Disconnected => 0,
            },
            com_port: com_port.to_string(),
            device_path: String::new(),
        }
    }

    #[test]
    fn friendly_name_com_port_extraction() {
        assert_eq!(com_port_from_friendly_name("MTK USB Port (COM7)").as_deref(), Some("COM7"));
        assert_eq!(com_port_from_friendly_name("mtk usb port (com128)").as_deref(), Some("COM128"));
        assert_eq!(com_port_from_friendly_name("No port here"), None);
        assert_eq!(com_port_from_friendly_name("COM"), None);
        assert_eq!(com_port_from_friendly_name("COMX"), None);
    }

    #[test]
    fn stage_from_pid_mapping() {
        assert_eq!(stage_from_pid(0x0003), DeviceStage::Brom);
        assert_eq!(stage_from_pid(0x2000), DeviceStage::Preloader);
        assert_eq!(stage_from_pid(0x2001), DeviceStage::Da);
        assert_eq!(stage_from_pid(0xDEAD), DeviceStage::Disconnected);
        assert_eq!(stage_from_pid_extended(0xD1DD), DeviceStage::Brom);
        assert_eq!(stage_from_pid_extended(0x2001), DeviceStage::Da);
    }

    #[test]
    fn dimensity_and_oem_vid_pid_variants_are_recognized() {
        assert_eq!(stage_from_vid_pid(0x0E8D, 0x0003), DeviceStage::Brom);
        assert_eq!(stage_from_vid_pid(0x0E8D, 0x2000), DeviceStage::Preloader);
        assert_eq!(stage_from_vid_pid(0x0E8D, 0x20FF), DeviceStage::Preloader);
        assert_eq!(stage_from_vid_pid(0x0E8D, 0x3000), DeviceStage::Preloader);
        assert_eq!(stage_from_vid_pid(0x0E8D, 0x6000), DeviceStage::Preloader);
        assert_eq!(stage_from_vid_pid(0x0E8D, 0x2001), DeviceStage::Da);
        assert_eq!(stage_from_vid_pid(0x1004, 0x6000), DeviceStage::Preloader);
        assert_eq!(stage_from_vid_pid(0x22D9, 0x0006), DeviceStage::Preloader);
        assert_eq!(stage_from_vid_pid(0x0FCE, 0xF200), DeviceStage::Brom);
        assert_eq!(stage_from_vid_pid(0x0E8D, 0xDEAD), DeviceStage::Disconnected);
    }

    #[test]
    fn unknown_vid_pid_can_fall_back_to_explicit_mtk_product_text() {
        assert_eq!(
            stage_from_port_text(0, 0, Some("MediaTek Inc."), Some("Preloader USB VCOM"), "COM9"),
            DeviceStage::Preloader
        );
        assert_eq!(
            stage_from_port_text(0, 0, Some("MediaTek"), Some("MTK USB Port"), "COM4"),
            DeviceStage::Brom
        );
        assert_eq!(
            stage_from_port_text(0, 0, Some("FTDI"), Some("USB Serial Port"), "COM4"),
            DeviceStage::Disconnected
        );
        // 已知 VID/PID 永远优先，不被产品名覆盖。
        assert_eq!(
            stage_from_port_text(0x0E8D, 0x2001, Some("MediaTek"), Some("Preloader"), "COM4"),
            DeviceStage::Da
        );
    }

    #[test]
    fn usb_selector_roundtrips_and_survives_worker_port_parameter() {
        let selector = usb_port_selector(0x0E8D, 0x0003, 2, 0x14);
        assert_eq!(selector, "USB:0E8D:0003:2:20");
        assert_eq!(parse_usb_port_selector(&selector), Some((0x0E8D, 0x0003, 2, 0x14)));
        assert!(is_usb_port_selector(&selector));
        assert_eq!(parse_usb_port_selector("COM7"), None);
        assert_eq!(parse_usb_port_selector("USB:0E8D:0003:2"), None);

        let usb_only = MtkUsbDevice {
            stage: DeviceStage::Brom,
            vid: 0x0E8D,
            pid: 0x0003,
            com_port: String::new(),
            device_path: selector.clone(),
        };
        assert_eq!(usb_only.port_selector(), selector);
        let devices = [usb_only];
        let picked = select_mtk_device(&devices, DeviceStage::Disconnected).unwrap();
        assert_eq!(picked.port_selector(), "USB:0E8D:0003:2:20");
    }

    #[test]
    fn disconnected_atleast_skips_da_and_prefers_brom() {
        let devices = vec![
            device(DeviceStage::Da, "COM3"),
            device(DeviceStage::Preloader, "COM4"),
            device(DeviceStage::Brom, "COM5"),
        ];
        let picked = select_mtk_device(&devices, DeviceStage::Disconnected).unwrap();
        assert_eq!(picked.com_port, "COM5", "BROM 侧必须跳过 Da、优先 BROM");
    }

    #[test]
    fn disconnected_atleast_without_brom_falls_back_to_preloader() {
        let devices = vec![device(DeviceStage::Da, "COM3"), device(DeviceStage::Preloader, "COM4")];
        let picked = select_mtk_device(&devices, DeviceStage::Disconnected).unwrap();
        assert_eq!(picked.com_port, "COM4");
    }

    #[test]
    fn at_least_da_selects_da_device() {
        let devices = vec![device(DeviceStage::Brom, "COM5"), device(DeviceStage::Da, "COM3")];
        let picked = select_mtk_device(&devices, DeviceStage::Da).unwrap();
        assert_eq!(picked.com_port, "COM3");
    }

    #[test]
    fn prefers_device_with_com_port_over_higher_rank() {
        let devices = vec![
            device(DeviceStage::Brom, ""),          // BROM 但拿不到 COM 口
            device(DeviceStage::Preloader, "COM4"), // 有 COM 口
        ];
        let picked = select_mtk_device(&devices, DeviceStage::Disconnected).unwrap();
        assert_eq!(picked.com_port, "COM4");
    }

    #[test]
    fn usb_targets_have_no_com_port_dimension() {
        let targets = vec![
            MtkUsbTarget { stage: DeviceStage::Da, vid: K_VID_MTK, pid: K_PID_DA, bus_number: 3, port_path: 1, topo_label: "BUS 3 端口 1".into() },
            MtkUsbTarget { stage: DeviceStage::Brom, vid: K_VID_MTK, pid: K_PID_BROM, bus_number: 3, port_path: 2, topo_label: "BUS 3 端口 2".into() },
        ];
        let picked = select_mtk_usb_target(&targets, DeviceStage::Disconnected).unwrap();
        assert_eq!(picked.pid, K_PID_BROM);
    }

    #[test]
    fn empty_list_finds_nothing() {
        assert!(select_mtk_device(&[], DeviceStage::Disconnected).is_none());
        assert!(select_mtk_usb_target(&[], DeviceStage::Disconnected).is_none());
    }

    #[test]
    fn relock_same_port_when_locked_device_is_still_online() {
        let devices = vec![device(DeviceStage::Brom, "COM5"), device(DeviceStage::Da, "COM3")];
        match relock_mtk_port("com5", &devices) {
            PortLock::Same(d) => assert_eq!(d.com_port, "COM5", "锁定端口大小写不敏感匹配"),
            other => panic!("应保持锁定在 COM5，实际 {other:?}"),
        }
    }

    #[test]
    fn relock_follows_device_after_port_jump() {
        // 旧锁 COM5（BROM 口已消失）→ 设备跳到 COM7（Preloader / DA）
        let devices = vec![device(DeviceStage::Da, "COM7")];
        match relock_mtk_port("COM5", &devices) {
            PortLock::Jumped { from, to } => {
                assert_eq!(from, "COM5");
                assert_eq!(to.port_selector(), "COM7");
                assert_eq!(to.stage, DeviceStage::Da);
            }
            other => panic!("应识别为跳口并跟到 COM7，实际 {other:?}"),
        }
    }

    #[test]
    fn relock_prefers_brom_side_over_da_when_multiple_devices() {
        // 同时出现 Preloader(旧枚举残留) + DA(新阶段) → 优先 Preloader（BROM 侧能握手）
        let devices = vec![device(DeviceStage::Da, "COM7"), device(DeviceStage::Preloader, "COM8")];
        match relock_mtk_port("COM5", &devices) {
            PortLock::Jumped { to, .. } => assert_eq!(to.com_port, "COM8"),
            other => panic!("应优先 BROM 侧（Preloader），实际 {other:?}"),
        }
    }

    #[test]
    fn relock_locks_first_device_when_no_lock_yet() {
        let devices = vec![device(DeviceStage::Da, "COM7"), device(DeviceStage::Brom, "COM5")];
        match relock_mtk_port("", &devices) {
            PortLock::New(d) => assert_eq!(d.com_port, "COM5", "首次锁定时 BROM 优先"),
            other => panic!("应首次锁定 COM5，实际 {other:?}"),
        }
    }

    #[test]
    fn relock_reports_missing_and_keeps_old_lock() {
        assert_eq!(relock_mtk_port("COM5", &[]), PortLock::Missing);
        // 扫到设备但既没有 COM 口也没有 USB 选择器 → 不能锁到空选择器
        let mut no_selector = device(DeviceStage::Brom, "");
        no_selector.device_path = "USB\\VID_0E8D&PID_0003".into();
        assert_eq!(relock_mtk_port("COM5", &[no_selector]), PortLock::Missing);
    }

    #[test]
    fn relock_can_follow_usb_selector_devices() {
        let selector = usb_port_selector(0x0E8D, 0x2001, 3, 2);
        let usb_da = MtkUsbDevice {
            stage: DeviceStage::Da,
            vid: 0x0E8D,
            pid: 0x2001,
            com_port: String::new(),
            device_path: selector.clone(),
        };
        match relock_mtk_port("COM5", &[usb_da]) {
            PortLock::Jumped { to, .. } => assert_eq!(to.port_selector(), selector),
            other => panic!("无 COM 口时跟到 USB 选择器，实际 {other:?}"),
        }
    }
}
