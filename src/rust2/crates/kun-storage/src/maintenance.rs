//! EDL 维护类操作的纯逻辑（移植自 `src/cpp/core/EdlMaintenance.cpp`）。
//!
//! 这里只做**内存里的字节变换与名称匹配**，不碰设备、不碰文件：
//! 真正的读回 / 写回由 CLI 层（`kunclient-cli edl …`）调用 firehose 完成。
//! 拆出来的好处是这些规则能被单测逐条钉死 —— C++ 版踩过的坑（越界、
//! 非 0/1 字节被当成锁定、BCB 命令超长截断）全部在这里 fail-closed。

/// BCB（bootloader control block）载荷大小：misc 分区起始 2048 字节。
pub const BCB_BLOCK_BYTES: usize = 2048;

/// `bootloader_message.command[32]`：最多 31 个可见字符 + NUL。
pub const BCB_COMMAND_BYTES: usize = 32;

/// devinfo 分区里 OEM 解锁开关字节的偏移（0x1F4）：0x00 = 锁定，0x01 = 已解锁。
pub const DEVINFO_UNLOCK_BYTE_OFFSET: usize = 0x1F4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevinfoUnlockResult {
    /// 解锁字节由 0x00 改为 0x01，调用方需要写回设备。
    Changed,
    /// 解锁字节已是 0x01，无需改写。
    AlreadyUnlocked,
    /// 缓冲区太小或字节值不是 0/1 —— fail-closed。
    Rejected,
}

/// 构造写入 misc 分区的 BCB 载荷：`command` 放偏移 0（NUL 结尾），其余清零。
///
/// 命令为空、含内嵌 NUL、或超过 31 字节时返回 `None` —— 调用方必须按失败处理，
/// **绝不能**退化成「写一块全零」：那等于替用户选了一个它没要求的启动目标。
pub fn build_bcb_payload(command: &str) -> Option<Vec<u8>> {
    let bytes = command.as_bytes();
    if bytes.is_empty() || bytes.len() >= BCB_COMMAND_BYTES {
        return None;
    }
    if bytes.contains(&0) {
        return None;
    }
    let mut payload = vec![0u8; BCB_BLOCK_BYTES];
    payload[..bytes.len()].copy_from_slice(bytes);
    Some(payload)
}

/// 在**已读回的 devinfo 首扇区**上应用 OEM 解锁开关（纯内存，不写设备）。
///
/// 先改后写：写回失败时设备上仍是旧内容，不会留下半成品状态。
pub fn apply_devinfo_unlock(sector: &mut [u8]) -> Result<DevinfoUnlockResult, String> {
    if sector.len() <= DEVINFO_UNLOCK_BYTE_OFFSET {
        return Err(format!(
            "devinfo 扇区只有 {} 字节，够不到解锁开关（偏移 {}）",
            sector.len(),
            DEVINFO_UNLOCK_BYTE_OFFSET
        ));
    }
    let current = sector[DEVINFO_UNLOCK_BYTE_OFFSET];
    match current {
        0x01 => Ok(DevinfoUnlockResult::AlreadyUnlocked),
        0x00 => {
            sector[DEVINFO_UNLOCK_BYTE_OFFSET] = 0x01;
            Ok(DevinfoUnlockResult::Changed)
        }
        other => Err(format!(
            "devinfo 解锁字节为 0x{other:02x}，既非锁定（0x00）也非解锁（0x01）——格式与已知实现不一致，拒绝改写"
        )),
    }
}

/// 从 BCB 载荷里读出当前遗留的启动命令（空串 = 没有残留）。
///
/// QDL 的 misc 起始就是 `bootloader_message`：command 非空说明设备上次被要求
/// 「下次开机进 Recovery / FastbootD」，这类残留最容易让用户误以为刷坏了。
pub fn read_bcb_command(block: &[u8]) -> String {
    let end = block.len().min(BCB_COMMAND_BYTES);
    let mut text = String::new();
    for &byte in &block[..end] {
        if byte == 0 {
            break;
        }
        text.push(byte as char);
    }
    text.trim().to_string()
}

/// 恢复出厂要擦的分区（按归一化名匹配 GPT，A/B 槽位自动覆盖）。
pub fn factory_reset_partition_names() -> &'static [&'static str] {
    &["userdata", "metadata"]
}

/// 基带备份预设分区：`modem` + NV（`modemst1`/`st2`）+ SIM（`fsg`/`fsc`）+ 蓝牙固件。
pub fn baseband_backup_partition_names() -> &'static [&'static str] {
    &["modem", "modemst1", "modemst2", "fsg", "fsc", "bluetooth"]
}

/// 保护分区（校准 / 基带指纹 / OPLUS NV）：写入与擦除默认跳过。
pub fn protected_partition_names() -> &'static [&'static str] {
    &[
        "persist",
        "persistbak",
        "modemst1",
        "modemst2",
        "fsg",
        "fsc",
        "modem",
        "bluetooth",
        "devinfo",
        "oplusreserve1",
        "oplusreserve2",
        "oplusreserve3",
        "oplusreserve4",
        "oplusreserve5",
        "op1",
        "op2",
    ]
}

/// 归一化分区名：去掉 A/B 后缀与 `_a`/`_b` 变体，统一小写。
///
/// 只剥**已知槽位后缀**（`_a`/`_b`），不剥其它下划线：`system_ext` 这类名字
/// 不能被误伤成 `system`。
pub fn normalize_partition_name(name: &str) -> String {
    let lower = name.trim().to_ascii_lowercase();
    for suffix in ["_a", "_b"] {
        if let Some(stripped) = lower.strip_suffix(suffix) {
            // `userdata_b` 之外的 `_b` 都可能是真名（如 `xbl_b` 是槽位）——
            // 这里按 GPT 的实际用法，槽位后缀一定是 `_a`/`_b` 且前段非空。
            if !stripped.is_empty() {
                return stripped.to_string();
            }
        }
    }
    lower
}

/// 名单 → 需要操作的分区筛选结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionSelection {
    /// 命中名单的分区（原始名，保持 GPT 里的写法）。
    pub matched: Vec<String>,
    /// 名单里有、但设备上没找到的名字。
    pub missing: Vec<String>,
}

/// 按预设名单匹配一组分区名（大小写不敏感 + A/B 槽位归一）。
pub fn match_partition_preset<'a>(
    candidates: impl IntoIterator<Item = &'a str>,
    preset: &[&str],
) -> PartitionSelection {
    let wanted: Vec<String> = preset.iter().map(|n| normalize_partition_name(n)).collect();
    let mut matched = Vec::new();
    let mut seen = vec![false; wanted.len()];
    for name in candidates {
        let normalized = normalize_partition_name(name);
        if let Some(index) = wanted.iter().position(|w| w == &normalized) {
            seen[index] = true;
            if !matched.iter().any(|m| m == name) {
                matched.push(name.to_string());
            }
        }
    }
    let missing = preset
        .iter()
        .zip(seen.iter())
        .filter(|(_, hit)| !**hit)
        .map(|(name, _)| (*name).to_string())
        .collect();
    PartitionSelection { matched, missing }
}

/// GPT 导出文件名：LUN 0 主表 → `gpt_main0.bin`；备份表 → `gpt_backup0.bin`。
pub fn gpt_file_name(lun: u32, backup: bool) -> String {
    if backup {
        format!("gpt_backup{lun}.bin")
    } else {
        format!("gpt_main{lun}.bin")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bcb_payload_rejects_empty_and_too_long() {
        assert!(build_bcb_payload("").is_none());
        // 31 字节是上限（command[32] 留一个 NUL）。
        assert!(build_bcb_payload(&"x".repeat(31)).is_some());
        assert!(build_bcb_payload(&"x".repeat(32)).is_none());
        assert!(build_bcb_payload("a\0b").is_none());
    }

    #[test]
    fn bcb_payload_places_command_at_offset_zero() {
        let payload = build_bcb_payload("boot-fastboot").expect("应能构造");
        assert_eq!(payload.len(), BCB_BLOCK_BYTES);
        assert_eq!(&payload[..13], b"boot-fastboot");
        assert!(payload[13..].iter().all(|&b| b == 0));
        assert_eq!(read_bcb_command(&payload), "boot-fastboot");
    }

    #[test]
    fn read_bcb_command_stops_at_nul() {
        let mut block = vec![0u8; 64];
        block[..4].copy_from_slice(b"boot");
        block[4] = 0;
        block[5] = b'x';
        assert_eq!(read_bcb_command(&block), "boot");
        assert_eq!(read_bcb_command(&vec![0u8; 64]), "");
    }

    #[test]
    fn devinfo_unlock_is_fail_closed() {
        let mut sector = vec![0u8; 512];
        assert_eq!(apply_devinfo_unlock(&mut sector), Ok(DevinfoUnlockResult::Changed));
        assert_eq!(sector[DEVINFO_UNLOCK_BYTE_OFFSET], 0x01);
        assert_eq!(apply_devinfo_unlock(&mut sector), Ok(DevinfoUnlockResult::AlreadyUnlocked));

        let mut odd = vec![0u8; 512];
        odd[DEVINFO_UNLOCK_BYTE_OFFSET] = 0x07;
        assert!(apply_devinfo_unlock(&mut odd).is_err());

        let mut small = vec![0u8; 64];
        assert!(apply_devinfo_unlock(&mut small).is_err());
    }

    #[test]
    fn preset_matching_covers_ab_slots() {
        let selection = match_partition_preset(
            ["userdata", "metadata", "modem_b", "system_ext"],
            factory_reset_partition_names(),
        );
        assert_eq!(selection.matched, vec!["userdata", "metadata"]);
        assert!(selection.missing.is_empty());

        let baseband = match_partition_preset(
            ["modem_a", "modemst1", "fsg", "fsc", "bluetooth", "system_ext"],
            baseband_backup_partition_names(),
        );
        assert_eq!(baseband.matched, vec!["modem_a", "modemst1", "fsg", "fsc", "bluetooth"]);
        assert_eq!(baseband.missing, vec!["modemst2"]);
    }

    #[test]
    fn normalize_keeps_inner_underscores() {
        assert_eq!(normalize_partition_name("system_ext"), "system_ext");
        assert_eq!(normalize_partition_name("System_Ext"), "system_ext");
        assert_eq!(normalize_partition_name("system_a"), "system");
        assert_eq!(normalize_partition_name("SYSTEM_B"), "system");
        assert_eq!(normalize_partition_name("modem"), "modem");
    }

    #[test]
    fn gpt_file_names_match_cpp() {
        assert_eq!(gpt_file_name(0, false), "gpt_main0.bin");
        assert_eq!(gpt_file_name(3, true), "gpt_backup3.bin");
    }
}
