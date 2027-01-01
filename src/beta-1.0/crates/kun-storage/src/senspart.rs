//! persist / modem 这类「敏感分区」的读写护栏。
//!
//! ## 为什么要单独一层
//!
//! persist 存的是射频校准、传感器标定、WiFi MAC、DRM key；
//! modem 存的是基带固件与 NV 数据。这两块**写错就会失信号 / 无法开机**，
//! 而且不像 boot / system 那样随便重刷能恢复 —— 校准数据是产线一次性写入的，
//! 丢了只能返厂。
//!
//! 所以这里的原则是：
//!   1. **先读后写**：任何写入前必须先把原内容完整读出来落盘备份，
//!      备份失败就不许写；
//!   2. **写入前校验**：新内容的长度必须与原分区一致，不吃不满一个分区的数据；
//!   3. **写完回读**：写完立刻读回比对，不一致就报「可能已损坏」；
//!   4. **只校验、不瞎改**：`verify` 与 `inspect` 是安全操作，随时可做。
//!
//! 真正碰串口的部分在 CLI（`edl` 子命令），这里只做**不碰设备的纯逻辑**：
//! 备份文件命名、内容长度校验、回读比对、十六进制转储。

use std::path::{Path, PathBuf};

/// 敏感分区名单（写入前必须备份 + 二次确认）。
pub const SENSITIVE_PARTITIONS: &[&str] = &[
    "persist",
    "persistbak",
    "modem",
    "modemst1",
    "modemst2",
    "fsg",
    "fsc",
    "bluetooth",
    "devinfo",
    "nvdata",
    "nvram",
    "protect1",
    "protect2",
];

/// 是否是敏感分区（A/B 槽位归一后比较）。
pub fn is_sensitive(name: &str) -> bool {
    let normalized = crate::maintenance::normalize_partition_name(name);
    SENSITIVE_PARTITIONS.contains(&normalized.as_str())
}

/// 备份文件路径：`<dir>/<partition>-<时间戳>.bin`。
///
/// 时间戳用「年月日-时分秒」，同一秒内重复备份会加序号，不会互相覆盖。
pub fn backup_path(dir: &Path, partition: &str, stamp: &str) -> PathBuf {
    dir.join(format!("{partition}-{stamp}.bin"))
}

/// 备份不覆盖已有文件：存在就加 `-2`、`-3`…
pub fn unique_backup_path(dir: &Path, partition: &str, stamp: &str) -> PathBuf {
    let base = backup_path(dir, partition, stamp);
    if !base.exists() {
        return base;
    }
    for index in 2..1000 {
        let candidate = dir.join(format!("{partition}-{stamp}-{index}.bin"));
        if !candidate.exists() {
            return candidate;
        }
    }
    base
}

/// 写入前的内容校验。
///
/// 规则：
///   · 新内容长度必须 **≤ 分区容量**（允许不足，尾部由设备补 0xFF）
///   · 但**不允许为空**（空写等于擦除，不能拿「写入」当「擦除」用）
///   · 敏感分区**必须**长度正好等于分区容量，防止半截覆盖把校准区写花
pub fn validate_write(
    partition: &str,
    new_len: usize,
    capacity: u64,
    require_exact: bool,
) -> Result<(), String> {
    if new_len == 0 {
        return Err(format!(
            "{partition}：新内容为空 —— 空写等于擦除，请改用「擦除」或提供完整镜像"
        ));
    }
    if new_len as u64 > capacity {
        return Err(format!(
            "{partition}：新内容 {} 字节超过分区容量 {} 字节",
            new_len, capacity
        ));
    }
    if require_exact && (new_len as u64) != capacity {
        return Err(format!(
            "{partition}：敏感分区必须整分区写入（容量 {} 字节，实际 {} 字节）——\
             半截写入会把校准/基带数据写坏，请提供完整的分区镜像",
            capacity, new_len
        ));
    }
    Ok(())
}

/// 写后回读比对结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyOutcome {
    /// 完全一致
    Match,
    /// 有差异，给出第一个不一致的字节偏移
    Mismatch {
        offset: usize,
        expected: u8,
        actual: u8,
    },
    /// 回读长度不够（读少了也算失败）
    TooShort { expected: usize, actual: usize },
}

impl VerifyOutcome {
    pub fn is_ok(&self) -> bool {
        matches!(self, VerifyOutcome::Match)
    }

    pub fn describe(&self, partition: &str) -> String {
        match self {
            VerifyOutcome::Match => format!("{partition}：回读校验通过（逐字节一致）"),
            VerifyOutcome::Mismatch { offset, expected, actual } => format!(
                "{partition}：回读校验失败 —— 偏移 0x{offset:X} 处期望 0x{expected:02X}，实际 0x{actual:02X}。\
                 设备可能未真正写入（找过写保护？），请勿重启，重新执行一次"
            ),
            VerifyOutcome::TooShort { expected, actual } => format!(
                "{partition}：回读长度不足（期望 {expected} 字节，实际 {actual} 字节）"
            ),
        }
    }
}

/// 逐字节比对写入内容与回读内容。
pub fn verify(written: &[u8], readback: &[u8]) -> VerifyOutcome {
    if readback.len() < written.len() {
        return VerifyOutcome::TooShort {
            expected: written.len(),
            actual: readback.len(),
        };
    }
    for (index, (&expected, &actual)) in written.iter().zip(readback.iter()).enumerate() {
        if expected != actual {
            return VerifyOutcome::Mismatch { offset: index, expected, actual };
        }
    }
    VerifyOutcome::Match
}

/// 十六进制转储（检查分区内容时用）。
///
/// 输出 16 字节一行：`00000000  4A 4B 4C 4D ...  |JKLM...|`
pub fn hex_dump(data: &[u8], max_bytes: usize) -> String {
    let limit = data.len().min(max_bytes);
    let mut out = String::new();
    for (row, chunk) in data[..limit].chunks(16).enumerate() {
        out.push_str(&format!("{:08X}  ", row * 16));
        for index in 0..16 {
            match chunk.get(index) {
                Some(b) => out.push_str(&format!("{b:02X} ")),
                None => out.push_str("   "),
            }
        }
        out.push_str(" |");
        for &b in chunk {
            out.push(if (0x20..0x7F).contains(&b) { b as char } else { '.' });
        }
        out.push_str("|\n");
    }
    if data.len() > limit {
        out.push_str(&format!("…（共 {} 字节，只显示前 {} 字节）\n", data.len(), limit));
    }
    out
}

/// 判断内容是否「全 0xFF」或「全 0x00」——这两种通常说明读到了空区/未初始化区，
/// 而不是真的校准数据。用于提醒用户「你备份到的可能是空的」。
pub fn looks_blank(data: &[u8]) -> bool {
    if data.is_empty() {
        return true;
    }
    let first = data[0];
    (first == 0x00 || first == 0xFF) && data.iter().all(|&b| b == first)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_names_recognized() {
        assert!(is_sensitive("persist"));
        assert!(is_sensitive("modem"));
        assert!(is_sensitive("modem_b"), "A/B 槽位要归一");
        assert!(is_sensitive("PERSIST"));
        assert!(!is_sensitive("boot"));
        assert!(!is_sensitive("system"));
    }

    #[test]
    fn write_validation_rules() {
        // 空内容拒绝
        assert!(validate_write("persist", 0, 1024, true).is_err());
        // 超容量拒绝
        assert!(validate_write("persist", 2048, 1024, false).is_err());
        // 敏感分区必须整分区
        assert!(validate_write("persist", 512, 1024, true).is_err());
        assert!(validate_write("persist", 1024, 1024, true).is_ok());
        // 非敏感分区允许不足
        assert!(validate_write("boot", 512, 1024, false).is_ok());
    }

    #[test]
    fn verify_detects_mismatch_and_short_read() {
        assert_eq!(verify(b"abc", b"abc"), VerifyOutcome::Match);
        assert!(matches!(
            verify(b"abc", b"abd"),
            VerifyOutcome::Mismatch { offset: 2, expected: b'c', actual: b'd' }
        ));
        assert!(matches!(
            verify(b"abcdef", b"abc"),
            VerifyOutcome::TooShort { expected: 6, actual: 3 }
        ));
    }

    #[test]
    fn hex_dump_layout() {
        let text = hex_dump(b"JKLM", 64);
        assert!(text.contains("00000000"));
        assert!(text.contains("4A 4B 4C 4D"));
        assert!(text.contains("|JKLM|"));
    }

    #[test]
    fn blank_detection() {
        assert!(looks_blank(&[0u8; 64]));
        assert!(looks_blank(&[0xFFu8; 64]));
        assert!(!looks_blank(&[0x00, 0x01, 0x00]));
        assert!(looks_blank(&[]));
    }

    #[test]
    fn unique_backup_path_avoids_overwrite() {
        let dir = std::env::temp_dir().join(format!("kun-persist-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = unique_backup_path(&dir, "persist", "20260101-000000");
        std::fs::write(&first, b"x").unwrap();
        let second = unique_backup_path(&dir, "persist", "20260101-000000");
        assert_ne!(first, second, "同秒备份不能互相覆盖");
        assert!(second.to_string_lossy().contains("-2.bin"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
