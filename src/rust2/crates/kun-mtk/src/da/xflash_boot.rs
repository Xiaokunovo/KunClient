//! `da::xflash_boot` — XFlash V5 的 DA1/DA2 上线流程与设备读数。
//!
//! 协议行为参考 penumbra 1.1.0（`da/xflash/{xflash_lib,da_protocol,storage}.rs`），
//! 独立实现，未拷贝其源码。流程：
//!   1. BROM 阶段由 [`crate::connection::Connection`] 完成 `SEND_DA` + `JUMP_DA`；
//!   2. 端口交给 [`XFlash`] 后 `stage1_sync()`：读 0xC0 → 写 SyncSignal（不读状态）
//!      → SetupEnvironment → SetupHwInitParams → 等 SyncSignal → SetChecksumLevel；
//!   3. `handle_emi()`：BROM 下需要 preloader 里的 EMI 配置，否则 InitExtRam；
//!   4. `get_packet_length()` → `boot_to(da2)` → `handle_sla()` → `get_packet_length()`；
//!   5. 之后 `detect_storage()` 用 `GetEmmcInfo` / `GetUfsInfo` 探测存储。

use std::time::Duration;

use kun_core::{Error, ErrorKind, Result};

use crate::da::xflash::{XFlash, SYNC_SIGNAL};
use crate::da_file::extract_emi_from_preloader;
use crate::devinfo::{parse_emmc_info, parse_ufs_info, StorageInfo};
use crate::types::{DaStorage, XCmd};

impl XFlash {
    fn read_sync_byte(&mut self) -> Result<u8> {
        let _ = self.port.set_timeout(Some(Duration::from_millis(self.timeout_ms)));
        let mut b = [0u8; 1];
        self.port.read_exact(&mut b)?;
        Ok(b[0])
    }

    /// DA1 跳转后的同步阶段（对应 penumbra `upload_stage1` 中 JUMP_DA 之后的部分）。
    ///
    /// `log_debug` 只在非 BROM 时有效（BROM 下 DEBUG 级日志会让 DA 挂起，恒用 INFO）。
    pub fn stage1_sync(&mut self, log_debug: bool, usb_log: bool) -> Result<()> {
        self.ensure_healthy()?;
        let sync_byte = self.read_sync_byte()?;
        if sync_byte != 0xC0 {
            return Err(Error::new(
                ErrorKind::Protocol,
                format!("DA1 跳转后同步字节错误：0x{sync_byte:02X}（期望 0xC0）"),
            ));
        }
        // SyncSignal：直接写原始帧，设备不回状态
        self.write_raw_flow(&SYNC_SIGNAL.to_le_bytes())?;

        // SetupEnvironment: da_log_level, log_channel, system_os, ufs_provision, reserved (5×u32 LE)
        let da_log_level: u32 = if log_debug { 1 } else { 2 };
        let log_channel: u32 = 1 + u32::from(usb_log);
        let mut env = [0u8; 20];
        env[0..4].copy_from_slice(&da_log_level.to_le_bytes());
        env[4..8].copy_from_slice(&log_channel.to_le_bytes());
        env[8..12].copy_from_slice(&1u32.to_le_bytes()); // system_os = LINUX
        env[12..16].copy_from_slice(&0u32.to_le_bytes()); // ufs_provision
        env[16..20].copy_from_slice(&0u32.to_le_bytes()); // reserved
        self.send_data(&[&XCmd::SetupEnvironment.value().to_le_bytes(), &env])?;

        // SetupHwInitParams: 4 字节 0
        self.send_data(&[&XCmd::SetupHwInitParams.value().to_le_bytes(), &[0u8; 4]])?;

        // 等 SyncSignal（get_status 已接受 0 / SyncSignal）
        self.status_any(&[0, SYNC_SIGNAL])?;

        // SetChecksumLevel = 0（关闭逐包校验和之外的额外校验）
        self.devctrl(XCmd::SetChecksumLevel, Some(&[&0u32.to_le_bytes()]))?;
        Ok(())
    }

    /// BROM 下初始化外部 RAM：若连接代理是 preloader 则跳过；否则需要 preloader 的 EMI 配置。
    pub fn handle_emi(&mut self, preloader: Option<&[u8]>) -> Result<()> {
        let conn_agent = self.devctrl(XCmd::GetConnectionAgent, None).unwrap_or_default();
        if conn_agent == b"preloader" {
            return Ok(());
        }
        let pl = preloader.ok_or_else(|| {
            Error::new(
                ErrorKind::InvalidInput,
                "设备处于 BROM，需要 preloader 文件来提取 EMI 配置（请在参数里指定 preloader 镜像）",
            )
        })?;
        let emi = extract_emi_from_preloader(pl);
        if emi.is_empty() {
            return Err(Error::new(
                ErrorKind::Protocol,
                "无法从 preloader 中提取 EMI 配置（文件里没有 EMI 段）",
            ));
        }
        self.send_cmd(XCmd::InitExtRam)?;
        self.send_data(&[&(emi.len() as u32).to_le_bytes(), &emi])?;
        Ok(())
    }

    /// `BOOT_TO`：把 DA2 载入并跳转。16 字节参数 = addr u64 LE + len u64 LE；参数与数据各一帧。
    pub fn boot_to(&mut self, addr: u64, data: &[u8]) -> Result<()> {
        self.send_cmd(XCmd::BootTo)?;
        let mut param = [0u8; 16];
        param[0..8].copy_from_slice(&addr.to_le_bytes());
        param[8..16].copy_from_slice(&(data.len() as u64).to_le_bytes());
        self.send_data(&[&param, data])?;
        self.status_any(&[0, SYNC_SIGNAL])?;
        Ok(())
    }

    /// SLA 检查：`SlaEnabledStatus` 查询（失败/不支持视为未启用）；若已启用，
    /// 有签名则 `SetRemoteSecPolicy` 提交，否则先试 256 字节 0 的占位签名，
    /// 仍失败则明确报错（不绕过校验）。
    pub fn handle_sla(&mut self, auth: Option<&[u8]>) -> Result<()> {
        let resp = match self.devctrl(XCmd::SlaEnabledStatus, None) {
            Ok(r) => r,
            Err(_) => return Ok(()),
        };
        if resp.len() < 4 {
            return Ok(());
        }
        let enabled = u32::from_le_bytes([resp[0], resp[1], resp[2], resp[3]]) != 0;
        if !enabled {
            return Ok(());
        }
        if let Some(sig) = auth.filter(|s| !s.is_empty()) {
            self.devctrl(XCmd::SetRemoteSecPolicy, Some(&[sig]))?;
            return Ok(());
        }
        let dummy = [0u8; 256];
        if self.devctrl(XCmd::SetRemoteSecPolicy, Some(&[&dummy])).is_ok() {
            return Ok(());
        }
        Err(Error::new(
            ErrorKind::Protocol,
            "DA SLA 已启用，且未提供可用的签名（请在参数里指定带签名的 DA/认证文件；本实现不绕过 SLA）",
        ))
    }

    /// `GetDaVersion` 原始应答。
    pub fn da_version(&mut self) -> Result<Vec<u8>> {
        self.devctrl(XCmd::GetDaVersion, None)
    }

    /// `GetConnectionAgent` 原始应答（如 `b"preloader"` / `b"DA"`）。
    pub fn connection_agent(&mut self) -> Result<Vec<u8>> {
        self.devctrl(XCmd::GetConnectionAgent, None)
    }

    /// 探测存储：`GetEmmcInfo` 非全 0 → eMMC；否则 `GetUfsInfo` 非全 0 → UFS。
    ///
    /// 注意：探测失败时可能留下一次「命令级错误」之后读到的空响应，但帧仍然同步，
    /// 会话可继续用；都探测不到返回 `None`（调用方决定报错还是继续）。
    pub fn detect_storage(&mut self) -> Option<StorageInfo> {
        if let Ok(resp) = self.devctrl(XCmd::GetEmmcInfo, None) {
            if let Some(e) = parse_emmc_info(&resp) {
                return Some(StorageInfo::Emmc(e));
            }
        }
        if let Ok(resp) = self.devctrl(XCmd::GetUfsInfo, None) {
            if let Some(u) = parse_ufs_info(&resp) {
                return Some(StorageInfo::Ufs(u));
            }
        }
        None
    }

    /// 把 `DaTarget` 映射成 eMMC/UFS 的 `section` 文本（XML 协议用）。
    pub fn section_name(target: &crate::types::DaTarget) -> String {
        if target.storage == DaStorage::Emmc {
            match target.part_type {
                1 => "EMMC-BOOT1".to_string(),
                2 => "EMMC-BOOT2".to_string(),
                3 => "EMMC-RPMB".to_string(),
                4 => "EMMC-GP1".to_string(),
                5 => "EMMC-GP2".to_string(),
                6 => "EMMC-GP3".to_string(),
                7 => "EMMC-GP4".to_string(),
                _ => "EMMC-USER".to_string(),
            }
        } else if target.storage == DaStorage::Ufs {
            if target.part_type == 0 {
                "UFS-UNKNOWN".to_string()
            } else {
                format!("UFS-LU{}", target.part_type - 1)
            }
        } else {
            "EMMC-USER".to_string()
        }
    }

    /// `section` 文本 → part_type（eMMC / UFS，与 [`Self::section_name`] 互逆）。
    pub fn section_part_type(section: &str) -> Option<(DaStorage, u32)> {
        let up = section.to_ascii_uppercase();
        if let Some(rest) = up.strip_prefix("EMMC-") {
            let pt = match rest {
                "BOOT1" => 1,
                "BOOT2" => 2,
                "RPMB" => 3,
                "GP1" => 4,
                "GP2" => 5,
                "GP3" => 6,
                "GP4" => 7,
                "USER" | "END" => 8,
                _ => return None,
            };
            Some((DaStorage::Emmc, pt))
        } else if let Some(rest) = up.strip_prefix("UFS-LU") {
            let idx: u32 = rest.parse().ok()?;
            Some((DaStorage::Ufs, idx + 1))
        } else if up == "UFS-UNKNOWN" {
            Some((DaStorage::Ufs, 0))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::da::xflash::test_support::RecordingPort;
    use crate::da::xflash::{frame_bytes, status_frame};
    use crate::types::{DaTarget, XDataType};

    fn ok() -> Vec<u8> {
        status_frame(0)
    }

    #[test]
    fn stage1_sync_reads_c0_writes_sync_and_env_and_checks_status() {
        let mut rx: Vec<u8> = vec![0xC0];
        // SetupEnvironment → 状态 0
        rx.extend(ok());
        // SetupHwInitParams → 状态 0
        rx.extend(ok());
        // status_any → SyncSignal 状态帧
        rx.extend(status_frame(SYNC_SIGNAL));
        // devctrl SetChecksumLevel: DeviceCtrl status, SetChecksumLevel status, send_data status
        rx.extend(ok());
        rx.extend(ok());
        rx.extend(ok());
        let (port, tx) = RecordingPort::new(rx);
        let mut x = XFlash::new(Box::new(port));
        x.stage1_sync(false, false).unwrap();
        let written = tx.lock().unwrap().clone();
        // SyncSignal 原始帧（12B 头 + 4B payload）
        let sync = frame_bytes(XDataType::ProtocolFlow, &SYNC_SIGNAL.to_le_bytes());
        assert!(written.windows(sync.len()).any(|w| w == sync.as_slice()));
        // SetupEnvironment 参数
        assert!(written
            .windows(4)
            .any(|w| w == XCmd::SetupEnvironment.value().to_le_bytes()));
        // SetupHwInitParams 参数
        assert!(written
            .windows(4)
            .any(|w| w == XCmd::SetupHwInitParams.value().to_le_bytes()));
    }

    #[test]
    fn stage1_sync_rejects_wrong_sync_byte() {
        let (port, _tx) = RecordingPort::new(vec![0x55]);
        let mut x = XFlash::new(Box::new(port));
        let err = x.stage1_sync(false, false).unwrap_err();
        assert!(err.message.contains("0xC0"), "{}", err.message);
    }

    #[test]
    fn section_name_roundtrips_for_emmc_and_ufs() {
        let emmc_user = DaTarget { storage: DaStorage::Emmc, part_type: 8, label: "EMMC-USER".into() };
        assert_eq!(XFlash::section_name(&emmc_user), "EMMC-USER");
        assert_eq!(XFlash::section_part_type("EMMC-USER"), Some((DaStorage::Emmc, 8)));
        let emmc_boot1 = DaTarget { storage: DaStorage::Emmc, part_type: 1, label: "EMMC-BOOT1".into() };
        assert_eq!(XFlash::section_name(&emmc_boot1), "EMMC-BOOT1");
        assert_eq!(XFlash::section_part_type("EMMC-BOOT1"), Some((DaStorage::Emmc, 1)));
        let ufs_lu2 = DaTarget { storage: DaStorage::Ufs, part_type: 3, label: "UFS-LU2".into() };
        assert_eq!(XFlash::section_name(&ufs_lu2), "UFS-LU2");
        assert_eq!(XFlash::section_part_type("UFS-LU2"), Some((DaStorage::Ufs, 3)));
        assert_eq!(XFlash::section_part_type("UFS-LU0"), Some((DaStorage::Ufs, 1)));
        assert_eq!(XFlash::section_part_type("bogus"), None);
    }
}