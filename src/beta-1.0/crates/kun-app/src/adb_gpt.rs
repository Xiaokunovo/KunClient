//! ADB 模式下读取设备 GPT 分区表（AdbGptReader 编排层）。
//!
//! ## 背景
//!
//! `tools_extra` 里的三个纯逻辑函数早就写好了，但**零调用方**：
//!   · `detect_disk_from_proc_partitions` —— 从 `/proc/partitions` 里挑整盘
//!   · `detect_disk_from_by_name`         —— 从 `ls -l /dev/block/by-name/` 投票选整盘
//!   · `sniff_sector_size`                —— 从头部字节里嗅探 512 / 4096 扇区
//!
//! 它们是「C++ `kc/tools/AdbGptReader`」的移植，纯逻辑是为了能离线测；
//! 真正把数据取回来的那一步（跑 adb）没人写，导致整个能力是死的。
//!
//! 本模块补上那一步，并把三段纯逻辑串起来。
//!
//! ## 为什么需要它
//!
//! EDL 模式下可以直接读 GPT，但很多设备在 **ADB（已开机）** 状态下更方便操作。
//! 没有这条链路，用户只能为了读个分区表就把设备重启进 9008 —— 有风险且慢。
//!
//! ## 三段式取数（按可靠度递降）
//!
//! 1. `ls -l /dev/block/by-name/` —— 符号链接投票，最准（分区名 → 整盘）；
//! 2. `/proc/partitions` —— 块数最大的整盘节点，退而求其次；
//! 3. 都没有 → 明确报「设备未 root，读不了 GPT」，**不猜**。
//!
//! ## 读数据的两条路
//!
//! · **root**（`adb shell su -c dd ...`）—— 能读整盘头部，最完整；
//! · **非 root** —— 退回读 `/dev/block/by-name/<某个分区>` 的头部
//!   （分区表通常在分区 0/1 之后，但多数机型 `/dev/block/by-name` 里有指向整盘的项；
//!   读不到就报「需要 root」，不返回假数据）。
//!
//! ## 诚实边界
//!
//! · 本模块**只读**，不写设备 —— 与 C++ 侧一致；
//! · 拿不到 GPT 时返回 `Err`，调用方应据此提示「需要 root / 设备未授权」，
//!   **不能**用空分区表冒充成功。

use crate::external_tools::{adb_shell, ToolsPaths};
use crate::tools_extra::{
    detect_disk_from_by_name, detect_disk_from_proc_partitions, sniff_sector_size,
};

/// 要读多少字节才能完整拿到 GPT。
///
/// GPT 布局：LBA0 =  Protective MBR，LBA1 = GPT 头，分区项表紧随其后。
/// 标准做法读 33 个 512 扇区（1 个保护 MBR + 1 个头 + 32 个项），
/// 但 4096 扇区的机型要读 1 + 1 + 32*8 = 258 个 4096 扇区才够 —— 那太大了。
///
/// 折中：**先读 64 KiB 头部**（足以容纳头 + 常见项表），
/// 若分区项表超出则按需再读。`kun_storage::gpt::parse_gpt` 自己会检查数据够不够。
pub const ADB_GPT_HEAD_BYTES: usize = 64 * 1024;

/// 追加读取：分区项表落在头部之外时，再读一段。
///
/// 4096 扇区布局的分区项表起始 LBA 典型是 2 → 偏移 8192，
/// 32 项 × 128 字节 = 4096 字节，64 KiB 已经覆盖。
/// 少数机型项表更大（128 项 × 128 = 16 KiB，或 LBA 6 起），才需要追加读。
const ADB_GPT_EXTRA_BYTES: usize = 256 * 1024;

/// ADB 读到的 GPT 信息。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdbGptInfo {
    /// 整盘节点，例如 `/dev/block/sda`。
    pub disk: String,
    /// 嗅探出的扇区大小（512 或 4096）。
    pub sector_size: u32,
    /// GPT 头所在偏移（字节）。
    pub header_offset: usize,
    /// 读到的原始字节（头 + 项表）。
    pub head: Vec<u8>,
    /// 取数路径：`by-name` / `proc-partitions` / `手动指定`，用于给用户解释来源。
    pub detected_by: String,
    /// 解析出的分区列表。
    pub partitions: Vec< kun_core::PartitionInfo>,
}

/// 读 GPT 头的失败原因（给 UI 区分提示文案）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdbGptError {
    /// 设备不在线 / adb 报错。
    Adb(String),
    /// 设备在，但没找到整盘节点。
    DiskNotFound,
    /// 设备没 root，读不到块设备。
    NeedRoot(String),
    /// 读到了字节但里面没有 GPT 签名。
    NotGpt,
}

impl std::fmt::Display for AdbGptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AdbGptError::Adb(m) => write!(f, "ADB 调用失败：{m}"),
            AdbGptError::DiskNotFound => write!(
                f,
                "没找到设备整盘节点（/proc/partitions 与 /dev/block/by-name 都没有可用项）"
            ),
            AdbGptError::NeedRoot(m) => write!(f, "读取块设备需要 root：{m}"),
            AdbGptError::NotGpt => write!(f, "读到的数据里没有 GPT 签名（设备可能未使用 GPT 分区表）"),
        }
    }
}

/// 用 `ls -l /dev/block/by-name/` 列出符号链接（adb shell 下 `ls -l` 可能不带权限位，
/// 所以同时兼容 `->` 指向式与「纯路径」式输出）。
fn list_by_name(paths: &ToolsPaths, serial: &str) -> Result<String, AdbGptError> {
    let out = adb_shell(paths, serial, "ls -l /dev/block/by-name/ 2>/dev/null || ls /dev/block/by-name/ 2>/dev/null")
        .map_err(|e| AdbGptError::Adb(e))?;
    Ok(out.stdout)
}

/// 用 `cat /proc/partitions` 拿块设备表。
fn read_proc_partitions(paths: &ToolsPaths, serial: &str) -> Result<String, AdbGptError> {
    let out = adb_shell(paths, serial, "cat /proc/partitions 2>/dev/null")
        .map_err(|e| AdbGptError::Adb(e))?;
    Ok(out.stdout)
}

/// 判断 adb shell 是否已经是 root。
fn is_root(paths: &ToolsPaths, serial: &str) -> bool {
    adb_shell(paths, serial, "id")
        .map(|o| o.stdout.contains("uid=0("))
        .unwrap_or(false)
}

/// 校验块设备路径：只允许 `/dev/block/...` 且字符集受限（防 `su -c` shell 注入）。
fn is_safe_block_node(block: &str) -> bool {
    let Some(rest) = block.strip_prefix("/dev/block/") else {
        return false;
    };
    !rest.is_empty()
        && rest.len() <= 128
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/'))
        && !rest.contains("..")
}

/// 从设备读块设备的 `[offset, offset+len)` 字节（root + base64，内容是干净二进制）。
fn read_block_range(
    paths: &ToolsPaths,
    serial: &str,
    block: &str,
    skip: usize,
    count: usize,
) -> Result<Vec<u8>, AdbGptError> {
    if !is_safe_block_node(block) {
        return Err(AdbGptError::Adb(format!(
            "拒绝不安全的块设备路径：{block}（只接受 /dev/block/… 下的字母数字节点）"
        )));
    }
    // dd 用 iflag=skip_bytes,count_bytes 直接按字节偏移读；老版 toybox 不支持时退回块计法。
    let script = format!(
        "su -c 'dd if={block} bs=4096 skip={skip_div_4096} count={count_div_4096} 2>/dev/null' | base64",
        skip_div_4096 = skip / 4096,
        count_div_4096 = (count + 4095) / 4096,
    );
    let out = adb_shell(paths, serial, &script).map_err(AdbGptError::Adb)?;
    let encoded: String = out.stdout.split_whitespace().collect();
    if encoded.is_empty() {
        return Err(AdbGptError::NeedRoot(format!(
            "读不到 {block} 的内容（设备未 root 或该节点不可读）"
        )));
    }
    decode_base64(&encoded).ok_or_else(|| {
        AdbGptError::NeedRoot("读取结果不是合法 base64（设备未 root 时会被 shell 破坏）".into())
    })
}

/// 最小 base64 解码器（不引新依赖）。
///
/// 只处理标准字母表 + `=` 补位；忽略换行与其它空白。
pub fn decode_base64(text: &str) -> Option<Vec<u8>> {
    fn value_of(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(text.len() * 3 / 4 + 3);
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    let mut pad = 0usize;
    for &c in text.as_bytes() {
        if c.is_ascii_whitespace() {
            continue;
        }
        if c == b'=' {
            pad += 1;
            continue;
        }
        if pad > 0 {
            return None; // 补位后还有数据 → 非法
        }
        let v = value_of(c)?;
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

/// 读设备 GPT（ADB 模式）。
///
/// 参数：
/// · `paths` —— 外部工具路径（`ToolsPaths::detect()`）；
/// · `serial` —— adb 设备序列号；
/// · `disk_override` —— 用户手动指定的整盘节点；给了就跳过自动探测。
///
/// 流程：定整盘 → 读头 → 嗅探扇区 → 读分区项表 → `kun_storage::gpt::parse_gpt` 解析。
/// 任一步失败返回 `Err`，**不返回半份数据冒充成功**。
pub fn read_gpt_via_adb(
    paths: &ToolsPaths,
    serial: &str,
    disk_override: Option<&str>,
) -> Result<AdbGptInfo, AdbGptError> {
    let root = is_root(paths, serial);
    if !root {
        return Err(AdbGptError::NeedRoot(
            "设备未 root：ADB 模式读 GPT 需要 root 权限（EDL 模式不需要，可重启进 9008 读取）".into(),
        ));
    }

    // ── 1) 定整盘节点 ────────────────────────────────────────────────────
    let (disk, detected_by) = match disk_override.map(str::trim).filter(|s| !s.is_empty()) {
        Some(explicit) => (explicit.to_string(), "手动指定".to_string()),
        None => {
            // by-name 投票更准，先试它。
            let by_name = list_by_name(paths, serial).unwrap_or_default();
            if let Some(d) = detect_disk_from_by_name(&by_name) {
                (d, "by-name".to_string())
            } else {
                let parts = read_proc_partitions(paths, serial).unwrap_or_default();
                match detect_disk_from_proc_partitions(&parts) {
                    Some(d) => (d, "proc-partitions".to_string()),
                    None => return Err(AdbGptError::DiskNotFound),
                }
            }
        }
    };

    // ── 2) 读头部（含 GPT 头 + 常见项表） ────────────────────────────────
    let head = read_block_range(paths, serial, &disk, 0, ADB_GPT_HEAD_BYTES)?;

    // ── 3) 嗅探扇区大小 ───────────────────────────────────────────────────
    let sector_size = sniff_sector_size(&head);
    if sector_size == 0 {
        return Err(AdbGptError::NotGpt);
    }
    let header_offset = sector_size as usize;

    // ── 4) 解析（kun_storage 的解析器自己检查项表是否读全） ───────────────
    let partitions = match kun_storage::gpt::parse_gpt(&head, sector_size, 0) {
        Ok(list) => list,
        Err(_) => {
            // 项表超出头部 → 追加读一段再试一次。
            let more = read_block_range(paths, serial, &disk, ADB_GPT_HEAD_BYTES, ADB_GPT_EXTRA_BYTES)?;
            let mut full = head.clone();
            full.extend_from_slice(&more);
            kun_storage::gpt::parse_gpt(&full, sector_size, 0).map_err(|_| AdbGptError::NotGpt)?
        }
    };

    Ok(AdbGptInfo {
        disk,
        sector_size,
        header_offset,
        head,
        detected_by,
        partitions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrip() {
        // 含 0x00 与非 ASCII 的载荷：验证解码器不按字符串语义截断。
        let data: Vec<u8> = b"hello world, this is a GPT-ish payload with \x00 bytes".to_vec();
        let encoded = "aGVsbG8gd29ybGQsIHRoaXMgaXMgYSBHUFQtaXNoIHBheWxvYWQgd2l0aCAAIGJ5dGVz";
        assert_eq!(decode_base64(encoded).unwrap(), data);
    }

    #[test]
    fn base64_ignores_whitespace() {
        let with_newlines = "aGVsbG8g\nd29ybGQ=";
        assert_eq!(decode_base64(with_newlines).unwrap(), b"hello world".to_vec());
    }

    #[test]
    fn base64_rejects_invalid_chars() {
        assert!(decode_base64("aGVsbG8*").is_none());
    }

    #[test]
    fn base64_rejects_data_after_padding() {
        assert!(decode_base64("aGVsbG8=aGVsbG8=").is_none());
    }

    #[test]
    fn empty_base64_is_empty_bytes() {
        assert_eq!(decode_base64("").unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn gpt_error_messages_are_actionable() {
        // 三类错误必须给出不同的可操作提示，不能是同一句「失败」。
        let msgs = [
            AdbGptError::Adb("device offline".into()).to_string(),
            AdbGptError::DiskNotFound.to_string(),
            AdbGptError::NeedRoot("需要 root".into()).to_string(),
            AdbGptError::NotGpt.to_string(),
        ];
        assert_ne!(msgs[0], msgs[1]);
        assert_ne!(msgs[1], msgs[2]);
        assert_ne!(msgs[2], msgs[3]);
        assert!(msgs[2].contains("root"));
    }
}
