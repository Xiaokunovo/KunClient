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

use crate::types::{DeviceStage, K_PID_BROM, K_PID_DA, K_PID_PRELOADER, is_brom_pid};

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
    let ports = match serialport::available_ports() {
        Ok(ports) => ports,
        Err(_) => return result, // 枚举失败 = 没有可用信息，按未找到处理
    };
    for port in ports {
        let serialport::SerialPortType::UsbPort(usb) = port.port_type else {
            continue;
        };
        if usb.vid != crate::types::K_VID_MTK {
            continue;
        }
        let stage = stage_from_pid(usb.pid);
        if stage == DeviceStage::Disconnected {
            continue;
        }
        result.push(MtkUsbDevice {
            stage,
            vid: usb.vid,
            pid: usb.pid,
            com_port: port.port_name,
            device_path: usb.product.unwrap_or_else(|| usb.serial_number.unwrap_or_default()),
        });
    }
    result
}

/// 未启用 `serial` feature：返回空（与 C++ 的 KC_MTK_USB=0 降级壳一致）。
#[cfg(not(feature = "serial"))]
pub fn scan_mtk_devices() -> Vec<MtkUsbDevice> {
    Vec::new()
}

/// LibUsb 侧枚举：本构建未包含 libusb → 恒返回空（调用方按「USB 不可用」回退串口）。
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
}
