//! `da` — Download Agent 协议层（XFlash V5 二进制 / XML V6 两条路径）。
//!
//! 协议行为参考 penumbra 1.1.0（`da/xflash/*`、`da/xml/*`），独立实现，未拷贝其源码。
//! 两条路径共用同一套引导前半段（[`crate::connection::Connection`] 的 SEND_DA / JUMP_DA），
//! 从 DA 同步信号开始分叉：
//!   · **XFlash（DA v5，`MTK_DOWNLOAD_AGENT`）**：[`xflash::XFlash`]
//!   · **XML（DA v6，`MTK_DA_v6`）**：[`xml::XmlDa`]

pub mod xflash;
pub mod xflash_boot;
pub mod xflash_flash;
pub mod xml;

pub use xflash::XFlash;
pub use xml::XmlDa;

/// 关机 / 重启时 `RebootParams.bootup` 的取值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebootMode {
    Normal,
    HomeScreen,
    Fastboot,
}

impl RebootMode {
    pub fn bootup(self) -> u32 {
        match self {
            RebootMode::Normal => 0,
            RebootMode::HomeScreen => 1,
            RebootMode::Fastboot => 2,
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "normal" | "system" => Some(RebootMode::Normal),
            "home" | "home_screen" | "homescreen" => Some(RebootMode::HomeScreen),
            "fastboot" | "bootloader" => Some(RebootMode::Fastboot),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            RebootMode::Normal => "normal",
            RebootMode::HomeScreen => "home",
            RebootMode::Fastboot => "fastboot",
        }
    }
}

/// `Shutdown (0x010007)` 的 28 字节 `RebootParams`（全小端 u32）。
pub fn reboot_params(is_dev_reboot: bool, mode: RebootMode) -> [u8; 28] {
    let mut buf = [0u8; 28];
    let fields: [u32; 7] = [
        u32::from(is_dev_reboot),
        0, // timeout_ms
        0, // async_flag
        if is_dev_reboot { mode.bootup() } else { 0 },
        0, // dlbit
        0, // not_reset_rtc_time
        0, // not_disconnect_usb
    ];
    for (i, v) in fields.iter().enumerate() {
        buf[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reboot_params_layout_is_28_bytes_le() {
        let buf = reboot_params(true, RebootMode::Fastboot);
        assert_eq!(buf.len(), 28);
        assert_eq!(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]), 1);
        assert_eq!(u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]), 2);
        let off = reboot_params(false, RebootMode::Normal);
        assert!(off.iter().all(|&b| b == 0));
    }

    #[test]
    fn reboot_mode_names() {
        assert_eq!(RebootMode::from_name("fastboot"), Some(RebootMode::Fastboot));
        assert_eq!(RebootMode::from_name("NORMAL"), Some(RebootMode::Normal));
        assert_eq!(RebootMode::from_name("bogus"), None);
    }
}