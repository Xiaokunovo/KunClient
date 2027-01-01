//! MTK 硬件加密引擎数据结构：SEJ（Secure Encryption Job）与 RPMB。
//!
//! ## 合规边界
//!
//! 本模块**只定义数据结构与解析**，不实现密钥派生、不实现加密运算 ——
//! SEJ 是 SoC 内部的硬件引擎，软件侧只能通过 DA 的接口调用；
//! 在没有 DA 配合的情况下，软件本身无法完成 SEJ 运算。
//! 这里给出的是「DA 返回的数据怎么读」。
//!
//! ## 与 penumbra 的关系
//!
//! 数据格式参考 <https://github.com/Shomy/penumbra> 的
//! `core/src/core/crypto/sej.rs` 与 RPMB 帧定义，实现为独立代码。
//! penumbra 是 AGPL-3.0-or-later，本项目 GPL-3.0-only，不复制代码。

use crate::Result;

// ─────────────────────────── SEJ ───────────────────────────

/// SEJ 引擎的算法模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SejMode {
    /// AES-128-ECB（最老）。
    AesEcb,
    /// AES-128-CBC。
    AesCbc,
    /// AES-192。
    Aes192,
    /// AES-256。
    Aes256,
}

impl SejMode {
    /// 块大小恒为 16 字节（AES）。
    pub const BLOCK_SIZE: usize = 16;

    /// 该模式的密钥长度（字节）。
    pub fn key_len(self) -> usize {
        match self {
            SejMode::AesEcb | SejMode::AesCbc => 16,
            SejMode::Aes192 => 24,
            SejMode::Aes256 => 32,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            SejMode::AesEcb => "AES-ECB",
            SejMode::AesCbc => "AES-CBC",
            SejMode::Aes192 => "AES-192",
            SejMode::Aes256 => "AES-256",
        }
    }
}

/// SEJ 配置描述（DA 通过自定义命令返回）。
///
/// 这不是 SEJ 寄存器布局 —— 软件侧接触不到寄存器。
/// 这是「DA 告诉宿主：本机 SEJ 引擎支持哪些模式、密钥在哪个 NV 区」的描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SejConfig {
    pub mode: SejMode,
    /// 密钥来源的 NV 区号。
    pub key_nv_region: u32,
    /// 是否支持 HW 加密（不支持的话 SEJ 全部走软件回退）。
    pub hw_available: bool,
}

impl SejConfig {
    /// 从 DA 的自定义响应解析。
    ///
    /// DA 返回的是小端 u32 数组：`[mode, key_nv_region, hw_available]`。
    pub fn parse(raw: &[u8]) -> Result<Self> {
        if raw.len() < 12 {
            return Err(crate::Error::invalid_input("SEJ 配置响应太短"));
        }
        let u32le = |off: usize| -> u32 {
            u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
        };
        let mode = match u32le(0) {
            0 => SejMode::AesEcb,
            1 => SejMode::AesCbc,
            2 => SejMode::Aes192,
            3 => SejMode::Aes256,
            other => {
                return Err(crate::Error::invalid_input(format!(
                    "未知 SEJ 模式：{other}"
                )))
            }
        };
        Ok(Self {
            mode,
            key_nv_region: u32le(4),
            hw_available: u32le(8) != 0,
        })
    }
}

// ─────────────────────────── RPMB ───────────────────────────

/// RPMB 逻辑区域。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpmbRegion {
    R1 = 0,
    R2 = 1,
    R3 = 2,
    R4 = 3,
}

impl RpmbRegion {
    /// 从 DA 的原始区域号构造。
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(RpmbRegion::R1),
            1 => Some(RpmbRegion::R2),
            2 => Some(RpmbRegion::R3),
            3 => Some(RpmbRegion::R4),
            _ => None,
        }
    }
}

/// RPMB 单帧的数据区大小（字节）。
pub const RPMB_FRAME_DATA_SIZE: usize = 0x100;
/// RPMB 帧总大小（帧头 28 字节 + 数据 256 + MAC 32）。
pub const RPMB_FRAME_SIZE: usize = 512;

/// RPMB 帧头。
///
/// ```text
/// 0x00  stuff        u16（保留）
/// 0x02  block_count  u16
/// 0x04  result       u16
/// 0x06  req/resp     u16
/// 0x08  write_count  u32（防重放计数器）
/// 0x0C  addr         u32
/// 0x10  nonce        [u8; 16]
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpmbFrame {
    pub block_count: u16,
    pub result: u16,
    /// 请求 / 响应类型（eMMC 协议的 Operation Code）。
    pub req_resp: u16,
    /// 写计数器（防重放）。
    pub write_count: u32,
    /// 逻辑地址。
    pub address: u32,
    pub nonce: [u8; 16],
}

impl RpmbFrame {
    pub const HEADER_SIZE: usize = 28;
    /// 认证写请求。
    pub const REQ_AUTH_WRITE: u16 = 0x0006;
    /// 认证读请求。
    pub const REQ_AUTH_READ: u16 = 0x0005;
    /// 认证读响应。
    pub const RESP_AUTH_READ: u16 = 0x0004;

    pub fn parse(raw: &[u8]) -> Result<Self> {
        if raw.len() < Self::HEADER_SIZE {
            return Err(crate::Error::invalid_input("RPMB 帧太短"));
        }
        let u16le = |off: usize| -> u16 {
            u16::from_le_bytes([raw[off], raw[off + 1]])
        };
        let u32le = |off: usize| -> u32 {
            u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]])
        };
        let mut nonce = [0u8; 16];
        nonce.copy_from_slice(&raw[0x10..0x20]);
        Ok(Self {
            block_count: u16le(2),
            result: u16le(4),
            req_resp: u16le(6),
            write_count: u32le(8),
            address: u32le(0x0C),
            nonce,
        })
    }

    /// 结果是否成功（0 = OK）。
    pub fn is_ok(&self) -> bool {
        self.result == 0
    }

    /// 结果的人类可读描述（eMMC RPMB 标准结果码）。
    pub fn result_text(&self) -> &'static str {
        match self.result {
            0x00 => "OK",
            0x01 => "General failure",
            0x02 => "Authentication failure (MAC mismatch)",
            0x03 => "Counter failure (rollback attempt)",
            0x04 => "Address failure (out of range)",
            0x05 => "Write failure",
            0x06 => "Read failure",
            0x07 => "Authentication key not yet programmed",
            _ => "Unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sej_mode_key_lengths() {
        assert_eq!(SejMode::AesEcb.key_len(), 16);
        assert_eq!(SejMode::Aes192.key_len(), 24);
        assert_eq!(SejMode::Aes256.key_len(), 32);
        assert_eq!(SejMode::AesCbc.name(), "AES-CBC");
    }

    #[test]
    fn parses_sej_config() {
        let mut raw = vec![0u8; 12];
        raw[0..4].copy_from_slice(&1u32.to_le_bytes()); // AES-CBC
        raw[4..8].copy_from_slice(&7u32.to_le_bytes()); // NV 7
        raw[8..12].copy_from_slice(&1u32.to_le_bytes()); // HW available

        let cfg = SejConfig::parse(&raw).expect("应能解析");
        assert_eq!(cfg.mode, SejMode::AesCbc);
        assert_eq!(cfg.key_nv_region, 7);
        assert!(cfg.hw_available);
    }

    #[test]
    fn rejects_unknown_sej_mode() {
        let mut raw = vec![0u8; 12];
        raw[0..4].copy_from_slice(&99u32.to_le_bytes());
        assert!(SejConfig::parse(&raw).is_err());
        assert!(SejConfig::parse(&[0u8; 4]).is_err(), "太短必须拒绝");
    }

    #[test]
    fn parses_rpmb_frame() {
        let mut raw = vec![0u8; RPMB_FRAME_SIZE];
        raw[2..4].copy_from_slice(&1u16.to_le_bytes()); // block_count
        raw[4..6].copy_from_slice(&0u16.to_le_bytes()); // result OK
        raw[6..8].copy_from_slice(&RpmbFrame::RESP_AUTH_READ.to_le_bytes());
        raw[8..12].copy_from_slice(&42u32.to_le_bytes()); // write_count
        raw[12..16].copy_from_slice(&7u32.to_le_bytes()); // address
        for (i, b) in raw[0x10..0x20].iter_mut().enumerate() {
            *b = i as u8;
        }

        let frame = RpmbFrame::parse(&raw).expect("应能解析");
        assert_eq!(frame.block_count, 1);
        assert!(frame.is_ok());
        assert_eq!(frame.req_resp, RpmbFrame::RESP_AUTH_READ);
        assert_eq!(frame.write_count, 42);
        assert_eq!(frame.address, 7);
        assert_eq!(frame.nonce[0], 0);
        assert_eq!(frame.nonce[15], 15);
        assert_eq!(frame.result_text(), "OK");
    }

    #[test]
    fn rpmb_result_texts() {
        let mut raw = vec![0u8; RPMB_FRAME_SIZE];
        raw[4..6].copy_from_slice(&2u16.to_le_bytes()); // auth failure
        let frame = RpmbFrame::parse(&raw).expect("应能解析");
        assert!(!frame.is_ok());
        assert_eq!(frame.result_text(), "Authentication failure (MAC mismatch)");
    }

    #[test]
    fn rejects_short_rpmb_frame() {
        assert!(RpmbFrame::parse(&[0u8; 10]).is_err());
    }

    #[test]
    fn rpmb_region_from_u8() {
        assert_eq!(RpmbRegion::from_u8(0), Some(RpmbRegion::R1));
        assert_eq!(RpmbRegion::from_u8(3), Some(RpmbRegion::R4));
        assert_eq!(RpmbRegion::from_u8(4), None);
    }
}
