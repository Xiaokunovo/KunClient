//! ADB / Fastboot 设备扫描：菜单动作 → 结构化报告。
//!
//! 抽成独立模块是为了可单测：扫描结果决定顶部「当前模式」，而**扫描失败**
//! 和**扫到 0 台**必须区分开 —— 工具没装（scrcpy/adb 缺失）时把状态改成
//! 「未连接」是错的，会让用户以为设备掉了。

use kun_app::external_tools::{self as tools, AdbDevice};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeviceScan {
    Adb,
    Fastboot,
}

impl DeviceScan {
    pub(crate) fn menu_command(command: &str) -> Option<Self> {
        match command {
            "m:adb-devices" => Some(Self::Adb),
            "m:fastboot-devices" => Some(Self::Fastboot),
            _ => None,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Adb => "ADB",
            Self::Fastboot => "Fastboot",
        }
    }

    pub(crate) fn mode(self) -> &'static str {
        match self {
            Self::Adb => "ADB",
            Self::Fastboot => "FASTBOOT",
        }
    }

    pub(crate) fn run(self) -> ScanReport {
        let paths = tools::ToolsPaths::detect();
        let rows = match self {
            Self::Adb => tools::adb_devices(&paths).map(adb_rows),
            Self::Fastboot => tools::fastboot_devices(&paths).map(|devices| {
                devices
                    .into_iter()
                    .map(|serial| ScanRow {
                        name: serial.clone(),
                        detail: serial,
                    })
                    .collect()
            }),
        };
        self.report(rows)
    }

    fn report(self, rows: Result<Vec<ScanRow>, String>) -> ScanReport {
        let label = self.label();
        match rows {
            Ok(rows) if rows.is_empty() => ScanReport {
                status: format!("未发现 {label} 在线设备"),
                output: match self {
                    Self::Adb => "请检查 USB 连接、USB 调试及设备端授权弹窗。",
                    Self::Fastboot => "请确认设备处于 Bootloader 或 FastbootD 模式。",
                }
                .to_string(),
                level: 2,
                connection: ScanConnection::Empty,
            },
            Ok(rows) => ScanReport {
                status: format!("发现 {} 台 {label} 设备", rows.len()),
                output: rows
                    .iter()
                    .map(|row| row.detail.as_str())
                    .collect::<Vec<_>>()
                    .join("\n"),
                level: 1,
                connection: ScanConnection::Found(rows[0].name.clone()),
            },
            Err(error) => ScanReport {
                status: format!("{label} 检测失败"),
                output: error,
                level: 3,
                connection: ScanConnection::Unknown,
            },
        }
    }
}

fn adb_rows(devices: Vec<AdbDevice>) -> Vec<ScanRow> {
    devices
        .into_iter()
        .map(|d| {
            let name = if d.model.is_empty() {
                d.serial.clone()
            } else {
                format!("{} · {}", d.model, d.serial)
            };
            let detail = [d.serial, d.model, d.device]
                .into_iter()
                .filter(|field| !field.is_empty())
                .collect::<Vec<_>>()
                .join("  ");
            ScanRow { name, detail }
        })
        .collect()
}

struct ScanRow {
    name: String,
    detail: String,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ScanConnection {
    Found(String),
    Empty,
    Unknown,
}

impl ScanConnection {
    /// 只有「这台机器确实在扫、且扫到 0 台」时才允许清掉对应模式。
    ///
    /// 扫描失败（工具缺失 / adb 报错）一律不清 —— 否则用户只是没装 adb，
    /// 界面却把「ADB 已连接」抹成「未连接」。
    pub(crate) fn invalidates_previous_mode(&self, scan: DeviceScan, previous_mode: &str) -> bool {
        matches!(self, Self::Empty) && previous_mode == scan.mode()
    }
}

pub(crate) struct ScanReport {
    pub(crate) status: String,
    pub(crate) output: String,
    pub(crate) level: i32,
    pub(crate) connection: ScanConnection,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_scan_has_guidance_and_only_invalidates_its_mode() {
        for scan in [DeviceScan::Adb, DeviceScan::Fastboot] {
            let report = scan.report(Ok(vec![]));
            assert_eq!(report.level, 2);
            assert!(report.status.starts_with("未发现"), "{}", report.status);
            assert!(!report.output.is_empty());
            assert!(report.connection.invalidates_previous_mode(scan, scan.mode()));
            assert!(!report.connection.invalidates_previous_mode(scan, "EDL"));
        }
    }

    #[test]
    fn failed_scan_reports_error_without_claiming_device_disconnected() {
        let report = DeviceScan::Fastboot.report(Err("工具不存在".into()));
        assert_eq!(report.level, 3);
        assert_eq!(report.output, "工具不存在");
        assert_eq!(report.connection, ScanConnection::Unknown);
        assert!(!report.connection.invalidates_previous_mode(DeviceScan::Fastboot, "FASTBOOT"));
    }

    #[test]
    fn adb_scan_lists_serial_and_model_and_accepts_missing_model() {
        let report = DeviceScan::Adb.report(Ok(adb_rows(vec![
            AdbDevice {
                serial: "ABC".into(),
                product: String::new(),
                model: String::new(),
                device: String::new(),
            },
            AdbDevice {
                serial: "DEF".into(),
                product: "p".into(),
                model: "Model".into(),
                device: "d".into(),
            },
        ])));
        assert_eq!(report.status, "发现 2 台 ADB 设备");
        assert_eq!(report.output, "ABC\nDEF  Model  d");
        assert_eq!(report.connection, ScanConnection::Found("ABC".into()));
    }
}
