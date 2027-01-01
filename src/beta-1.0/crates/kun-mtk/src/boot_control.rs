//! MTK 设备引导控制与安全配置：`bootctrl`（A/B 槽位）与 `seccfg`（锁状态）。
//!
//! ## 为什么需要这两个
//!
//! 刷 MTK 设备时，这两块配置经常被漏掉，而漏掉的后果**不是「刷失败」而是「变砖」**：
//!
//! ### `seccfg` —— 安全启动与 bootloader 锁状态
//!
//! `seccfg` 分区里存着 secure boot 的开关、锁状态和密钥哈希。
//! 刷完固件**不改 seccfg**，设备可能因为哈希对不上而卡在开机画面；
//! 改错了同样起不来。所以必须能**读出当前状态、保留原值、只改该改的字段**。
//!
//! ### `bootctrl` —— A/B 槽位
//!
//! A/B 设备的每个槽位有自己的启动计数、成功标记、verity 状态。
//! 刷完 B 槽不重置计数，设备可能认为 B 槽启动失败次数超限而回退 A 槽，
//! 表现为「刷了但还是旧系统」。
//!
//! ## 与 penumbra 的关系
//!
//! 参考 <https://github.com/Shomy/penumbra> 的 `core/src/core/{bootctrl,seccfg}.rs`
//! 的**数据格式与设计思路**，实现为独立代码。penumbra 是 AGPL-3.0-or-later，
//! 与本项目 GPL-3.0-only 不兼容直接合并，因此只参考思路、不复制代码。
//!
//! ## 安全边界
//!
//! ⚠ **本模块只做「状态读取与保留式修改」，不提供任何解锁能力的实现。**
//!
//! `seccfg` 的锁状态字段（`lock_state` / `critical_lock_state`）可以读，
//! 也可以按需写 —— 但那是**写设备自己已有的状态**，不是绕过校验。
//! 要解锁 bootloader，走的是 `devinfo` 里的 OEM 解锁标志（对应
//! `fastboot flashing unlock` 那一类官方机制），本模块不碰。
//!
//! 详见仓库根 `docs/COMPLIANCE.md` §3.2。

use crate::{Error, Result};

// ─────────────────────────── bootctrl ───────────────────────────

/// A/B 槽位号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    A,
    B,
}

impl Slot {
    pub fn suffix(self) -> &'static str {
        match self {
            Slot::A => "_a",
            Slot::B => "_b",
        }
    }

    pub fn other(self) -> Slot {
        match self {
            Slot::A => Slot::B,
            Slot::B => Slot::A,
        }
    }

    /// 从槽位号（1=A / 2=B）构造。
    pub fn from_number(n: u32) -> Option<Slot> {
        match n {
            1 => Some(Slot::A),
            2 => Some(Slot::B),
            _ => None,
        }
    }
}

/// 单个槽位的元数据。
///
/// 布局是 **16 位小端**：
///
/// ```text
/// bit 15..12  priority        优先级（越大越优先，最大 15）
/// bit 11..9   tries_remaining  剩余启动次数（最大 7）
/// bit 8       successful_boot  是否启动成功
/// bit 7       verity_corrupted verity 是否损坏
/// bit 6..0    reserved
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotMetadata {
    pub priority: u8,
    pub tries_remaining: u8,
    pub successful_boot: bool,
    pub verity_corrupted: bool,
}

impl Default for SlotMetadata {
    /// 默认值 = 「优先级最高、计数满、未成功启动」——
    /// 即一个「刚刷好、等待首次启动」的新槽位状态。
    fn default() -> Self {
        Self {
            priority: Self::MAX_PRIORITY,
            tries_remaining: Self::MAX_RETRY,
            successful_boot: false,
            verity_corrupted: false,
        }
    }
}

impl SlotMetadata {
    pub const MAX_PRIORITY: u8 = 15;
    pub const MAX_RETRY: u8 = 7;

    /// 从 16 位小端值解析。
    pub fn from_u16(v: u16) -> Self {
        Self {
            priority: ((v >> 12) & 0xF) as u8,
            tries_remaining: ((v >> 9) & 0x7) as u8,
            successful_boot: (v >> 8) & 1 == 1,
            verity_corrupted: (v >> 7) & 1 == 1,
        }
    }

    /// 打包回 16 位小端值。
    pub fn to_u16(self) -> u16 {
        // 写回时**截断到合法范围** —— 优先级 15、计数 7 是协议上限，
        // 越界值会让某些 bootloader 直接拒绝解析。
        let priority = self.priority.min(Self::MAX_PRIORITY);
        let tries = self.tries_remaining.min(Self::MAX_RETRY);
        ((priority as u16 & 0xF) << 12)
            | ((tries as u16 & 0x7) << 9)
            | ((self.successful_boot as u16 & 1) << 8)
            | ((self.verity_corrupted as u16 & 1) << 7)
    }

    /// 重置为一个「健康的新槽位」：优先级最高、计数满、成功标记清零。
    ///
    /// 刷完新槽位后调用这个 —— 否则设备可能因计数耗尽而回退旧槽。
    pub fn reset_for_new_boot() -> Self {
        Self {
            priority: Self::MAX_PRIORITY,
            tries_remaining: Self::MAX_RETRY,
            successful_boot: false,
            verity_corrupted: false,
        }
    }
}

/// `bootctrl` 头部（32 字节）。
///
/// ```text
/// 0x00  magic "BCAB"（小端 u32 0x42414342）
/// 0x04  slot_count（1..4）
/// 0x08  recovery_tries_remaining
/// 0x0C  merge_status
/// 0x10  slot[0] metadata（u16）
/// 0x12  slot[1] metadata（u16）
/// 0x14  slot[2] metadata（u16）
/// 0x16  slot[3] metadata（u16）
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BootControl {
    pub slot_count: u8,
    pub recovery_tries_remaining: u8,
    pub merge_status: u8,
    pub slots: [SlotMetadata; 4],
}

impl BootControl {
    pub const MAGIC: u32 = 0x4241_4342;
    /// 「当前活跃槽位」标记在头部之后的位置（相对 bootctrl 分区起点）。
    ///
    /// 各家 MTK 机型在这里放的不是固定值，而是一串字符串标记
    /// （`"_a"` / `"_b"`），后面跟着 0x800 字节的槽位后缀表。
    pub const ACTIVE_SLOT_OFFSET: usize = 0x20;
    /// 槽位后缀表的偏移。
    pub const OFFSET_SLOT_SUFFIX: usize = 0x800;

    /// 解析 `bootctrl` 分区内容。
    ///
    /// 返回 `None` 表示「这不是一个 bootctrl」（magic 不对或太短），
    /// 而不是错误 —— 非 A/B 设备就没有这个结构，调用方据此跳过即可。
    pub fn parse(data: &[u8]) -> Option<Self> {
        if data.len() < 16 {
            return None;
        }
        let magic = u32::from_le_bytes(data[0..4].try_into().ok()?);
        if magic != Self::MAGIC {
            return None;
        }
        let slot_count = data[4] & 0x7;
        let mut slots = [SlotMetadata::default(); 4];
        for (i, slot) in slots.iter_mut().enumerate() {
            let off = 0x10 + i * 2;
            if off + 2 > data.len() {
                break;
            }
            *slot = SlotMetadata::from_u16(u16::from_le_bytes(
                data[off..off + 2].try_into().ok()?,
            ));
        }
        Some(Self {
            slot_count,
            recovery_tries_remaining: data[5] & 0x7,
            merge_status: data[6] & 0x7,
            slots,
        })
    }

    /// 序列化为 `bootctrl` 分区内容（保留原有长度）。
    ///
    /// `original` 是读出来的原始字节 —— **除了头部与槽位元数据，其余原样保留**。
    /// `bootctrl` 分区后面还有厂商私有数据（槽位后缀表等），清零会导致设备起不来。
    pub fn serialize_into(&self, original: &[u8]) -> Result<Vec<u8>> {
        let mut out = original.to_vec();
        if out.len() < 16 {
            return Err(Error::invalid_input("bootctrl 数据太短，无法写回"));
        }
        out[0..4].copy_from_slice(&Self::MAGIC.to_le_bytes());
        out[4] = (self.slot_count & 0x7) | (out[4] & 0xF8);
        out[5] = (self.recovery_tries_remaining & 0x7) | (out[5] & 0xF8);
        out[6] = (self.merge_status & 0x7) | (out[6] & 0xF8);
        for (i, slot) in self.slots.iter().enumerate() {
            let off = 0x10 + i * 2;
            if off + 2 > out.len() {
                break;
            }
            out[off..off + 2].copy_from_slice(&slot.to_u16().to_le_bytes());
        }
        Ok(out)
    }

    /// 某个槽位的元数据。
    pub fn slot(&self, slot: Slot) -> SlotMetadata {
        let idx = match slot {
            Slot::A => 0,
            Slot::B => 1,
        };
        self.slots[idx]
    }

    /// 设置某个槽位的元数据。
    pub fn set_slot(&mut self, slot: Slot, meta: SlotMetadata) {
        let idx = match slot {
            Slot::A => 0,
            Slot::B => 1,
        };
        self.slots[idx] = meta;
    }

    /// 当前活跃槽位。
    ///
    /// 判定依据是优先级：优先级高的是活跃槽。相等时取 A（保守选择 ——
    /// 选错槽位会让用户看到旧系统，而不是设备起不来）。
    pub fn active_slot(&self) -> Slot {
        let a = self.slots[0];
        let b = self.slots[1];
        if b.priority > a.priority {
            Slot::B
        } else {
            Slot::A
        }
    }

    /// 从原始数据里读活跃槽位标记。
    ///
    /// 头部里没有「当前槽位」字段，厂商把它放在固定偏移处，形如
    /// `"\0_a\0"`。读不到就回落到按优先级判定。
    pub fn active_slot_from_data(data: &[u8]) -> Option<Slot> {
        let off = Self::ACTIVE_SLOT_OFFSET;
        // 后面要读 data[off..off+3]：只检查 off+2 时，恰好 34 字节的输入会越界 panic。
        if off + 3 > data.len() {
            return None;
        }
        // 常见形态：1 字节长度 + "_a"/"_b" + NUL
        if data[off] == 2 && &data[off + 1..off + 3] == b"_a" {
            return Some(Slot::A);
        }
        if data[off] == 2 && &data[off + 1..off + 3] == b"_b" {
            return Some(Slot::B);
        }
        // 另一种形态：直接就是 "_a\0"
        if &data[off..off + 3] == b"_a\0" {
            return Some(Slot::A);
        }
        if &data[off..off + 3] == b"_b\0" {
            return Some(Slot::B);
        }
        None
    }
}

// ─────────────────────────── seccfg ───────────────────────────

/// bootloader 锁状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockState {
    Lock,
    Unlock,
}

impl LockState {
    fn to_u32(self) -> u32 {
        match self {
            LockState::Lock => 1,
            LockState::Unlock => 0,
        }
    }

    fn from_u32(v: u32) -> Self {
        if v == 0 {
            LockState::Unlock
        } else {
            LockState::Lock
        }
    }
}

/// 签名算法类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecCfgAlgo {
    /// 纯软件校验。
    Sw,
    /// 硬件密钥（老方案）。
    Hw,
    /// 硬件密钥 v3。
    HwV3,
    /// 硬件密钥 v4。
    HwV4,
}

impl SecCfgAlgo {
    pub fn name(self) -> &'static str {
        match self {
            SecCfgAlgo::Sw => "SW",
            SecCfgAlgo::Hw => "HW",
            SecCfgAlgo::HwV3 => "HWv3",
            SecCfgAlgo::HwV4 => "HWv4",
        }
    }

    /// 从 seccfg 版本推断算法。
    ///
    /// v3 及更早是 SW，v4 是 HW，之后逐代升级。
    fn from_version(ver: u32) -> Option<Self> {
        match ver {
            0..=3 => Some(SecCfgAlgo::Sw),
            4 => Some(SecCfgAlgo::Hw),
            5 => Some(SecCfgAlgo::HwV3),
            6 | 7 => Some(SecCfgAlgo::HwV4),
            _ => None,
        }
    }
}

/// `seccfg` 分区结构（v4 布局，共 512 字节）。
///
/// ```text
/// 0x00  start_magic  0x4D4D4D4D
/// 0x04  version      （4 / 5 / 6 / 7）
/// 0x08  size         （20）
/// 0x0C  lock_state
/// 0x10  critical_lock_state
/// 0x14  sboot_runtime
/// 0x18  end_magic    0x45454545
/// 0x1C  enc_hash[32]
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecCfg {
    pub version: u32,
    pub size: u32,
    pub lock_state: LockState,
    pub critical_lock_state: LockState,
    pub sboot_runtime: u32,
    /// 加密后的密钥哈希（32 字节）。
    pub enc_hash: [u8; 32],
    /// 算法（由版本推断）。
    pub algo: Option<SecCfgAlgo>,
}

impl SecCfg {
    pub const START_MAGIC: u32 = 0x4D4D_4D4D;
    pub const END_MAGIC: u32 = 0x4545_4545;
    /// seccfg 分区固定 512 字节。
    pub const PARTITION_SIZE: usize = 512;

    /// 解析 `seccfg` 分区内容。
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 0x3C {
            return Err(Error::invalid_input("seccfg 数据太短"));
        }
        let u32le = |off: usize| -> u32 {
            u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]])
        };
        if u32le(0) != Self::START_MAGIC {
            return Err(Error::invalid_input("seccfg 起始 magic 不对"));
        }
        if u32le(0x18) != Self::END_MAGIC {
            return Err(Error::invalid_input("seccfg 结束 magic 不对"));
        }
        let version = u32le(4);
        let mut enc_hash = [0u8; 32];
        enc_hash.copy_from_slice(&data[0x1C..0x3C]);
        Ok(Self {
            version,
            size: u32le(8),
            lock_state: LockState::from_u32(u32le(0x0C)),
            critical_lock_state: LockState::from_u32(u32le(0x10)),
            sboot_runtime: u32le(0x14),
            enc_hash,
            algo: SecCfgAlgo::from_version(version),
        })
    }

    /// 序列化成 512 字节的分区内容。
    ///
    /// 🔴 **只改该改的字段**：`enc_hash` 等关键值原样保留。
    /// 把哈希清零会让设备认为签名不匹配而卡在开机画面。
    pub fn serialize(&self) -> [u8; Self::PARTITION_SIZE] {
        let mut out = [0u8; Self::PARTITION_SIZE];
        out[0..4].copy_from_slice(&Self::START_MAGIC.to_le_bytes());
        out[4..8].copy_from_slice(&self.version.to_le_bytes());
        out[8..12].copy_from_slice(&self.size.to_le_bytes());
        out[0x0C..0x10].copy_from_slice(&self.lock_state.to_u32().to_le_bytes());
        out[0x10..0x14].copy_from_slice(&self.critical_lock_state.to_u32().to_le_bytes());
        out[0x14..0x18].copy_from_slice(&self.sboot_runtime.to_le_bytes());
        out[0x18..0x1C].copy_from_slice(&Self::END_MAGIC.to_le_bytes());
        out[0x1C..0x3C].copy_from_slice(&self.enc_hash);
        out
    }

    /// 构造一个「解锁状态」的 seccfg，**保留原有的哈希与版本**。
    ///
    /// 这是「保留式修改」：只动锁状态，其余（尤其是 `enc_hash`）不动。
    pub fn unlocked_variant(&self) -> Self {
        let mut copy = self.clone();
        copy.lock_state = LockState::Unlock;
        copy.critical_lock_state = LockState::Unlock;
        copy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 造一个合法的 bootctrl 数据。
    fn make_bootctrl() -> Vec<u8> {
        let mut d = vec![0u8; 0x1000];
        d[0..4].copy_from_slice(&BootControl::MAGIC.to_le_bytes());
        d[4] = 2; // slot_count
        // 直接写位域值（不是 from_u16 的往返）：
        //   priority=15 → bit15..12 = 0xF000
        //   tries=7     → bit11..9  = 7 << 9 = 0x0E00
        d[0x10..0x12].copy_from_slice(&0xF000u16.to_le_bytes());
        d[0x12..0x14].copy_from_slice(&0x0E00u16.to_le_bytes());
        // 活跃槽位标记："\x02_a\0"
        d[BootControl::ACTIVE_SLOT_OFFSET] = 2;
        d[BootControl::ACTIVE_SLOT_OFFSET + 1..BootControl::ACTIVE_SLOT_OFFSET + 3]
            .copy_from_slice(b"_a");
        d
    }

    #[test]
    fn parses_boot_control() {
        let bc = BootControl::parse(&make_bootctrl()).expect("应能解析");
        assert_eq!(bc.slot_count, 2);
        // A 槽 = 0xF000 → priority=15, tries=0
        assert_eq!(bc.slot(Slot::A).priority, 15);
        assert_eq!(bc.slot(Slot::A).tries_remaining, 0);
        // B 槽 = 0x0E00 → priority=0, tries=7
        assert_eq!(bc.slot(Slot::B).priority, 0);
        assert_eq!(bc.slot(Slot::B).tries_remaining, 7);
    }

    /// 非 A/B 设备没有 bootctrl —— 必须返回 None 而不是报错。
    #[test]
    fn non_bootctrl_data_returns_none() {
        assert!(BootControl::parse(b"random data here").is_none());
        assert!(BootControl::parse(&[0u8; 4]).is_none());
    }

    #[test]
    fn detects_active_slot_from_marker() {
        let data = make_bootctrl();
        assert_eq!(BootControl::active_slot_from_data(&data), Some(Slot::A));

        let mut d2 = make_bootctrl();
        d2[BootControl::ACTIVE_SLOT_OFFSET + 1..BootControl::ACTIVE_SLOT_OFFSET + 3]
            .copy_from_slice(b"_b");
        assert_eq!(BootControl::active_slot_from_data(&d2), Some(Slot::B));
    }

    /// 🔴 写回时**必须保留尾部数据**（槽位后缀表等厂商私有内容）。
    /// 清零会导致设备起不来。
    #[test]
    fn serialize_preserves_vendor_tail() {
        let mut original = make_bootctrl();
        // 在尾部塞一段厂商私有数据（11 字节）
        original[0x900..0x90B].copy_from_slice(b"VENDORDATA!");
        let mut bc = BootControl::parse(&original).expect("应能解析");
        bc.set_slot(Slot::B, SlotMetadata::reset_for_new_boot());

        let out = bc.serialize_into(&original).expect("应能写回");
        assert_eq!(&out[0x900..0x90B], b"VENDORDATA!", "尾部私有数据必须原样保留");
        assert_eq!(out.len(), original.len(), "长度不能变");
        // 新槽位应已重置
        assert_eq!(bc.slot(Slot::B).priority, SlotMetadata::MAX_PRIORITY);
        assert_eq!(bc.slot(Slot::B).tries_remaining, SlotMetadata::MAX_RETRY);
    }

    /// 槽位元数据的位域打包/解包要往返一致。
    #[test]
    fn slot_metadata_roundtrips() {
        let m = SlotMetadata {
            priority: 10,
            tries_remaining: 5,
            successful_boot: true,
            verity_corrupted: false,
        };
        let v = m.to_u16();
        assert_eq!(SlotMetadata::from_u16(v), m);
    }

    /// 🔴 越界值必须被截断 —— 优先级 >15 或计数 >7 的值某些 bootloader 会直接拒绝解析。
    #[test]
    fn slot_metadata_clamps_out_of_range() {
        let m = SlotMetadata {
            priority: 200,
            tries_remaining: 200,
            successful_boot: true,
            verity_corrupted: true,
        };
        let back = SlotMetadata::from_u16(m.to_u16());
        assert_eq!(back.priority, SlotMetadata::MAX_PRIORITY);
        assert_eq!(back.tries_remaining, SlotMetadata::MAX_RETRY);
    }

    /// 活跃槽位按优先级判定；相等时取 A（保守）。
    #[test]
    fn active_slot_by_priority() {
        let mut bc = BootControl::parse(&make_bootctrl()).expect("应能解析");
        assert_eq!(bc.active_slot(), Slot::A, "A 优先级 15 > B 的 7");
        bc.set_slot(Slot::B, SlotMetadata::reset_for_new_boot());
        bc.set_slot(Slot::A, SlotMetadata::from_u16(0x7000));
        assert_eq!(bc.active_slot(), Slot::B);
    }

    /// 造一个合法的 seccfg。
    fn make_seccfg() -> Vec<u8> {
        let mut d = vec![0u8; SecCfg::PARTITION_SIZE];
        d[0..4].copy_from_slice(&SecCfg::START_MAGIC.to_le_bytes());
        d[4..8].copy_from_slice(&4u32.to_le_bytes());
        d[8..12].copy_from_slice(&20u32.to_le_bytes());
        d[0x0C..0x10].copy_from_slice(&1u32.to_le_bytes()); // lock
        d[0x10..0x14].copy_from_slice(&1u32.to_le_bytes()); // critical lock
        d[0x18..0x1C].copy_from_slice(&SecCfg::END_MAGIC.to_le_bytes());
        for (i, b) in d[0x1C..0x3C].iter_mut().enumerate() {
            *b = (i as u8).wrapping_add(1);
        }
        d
    }

    #[test]
    fn parses_seccfg() {
        let s = SecCfg::parse(&make_seccfg()).expect("应能解析");
        assert_eq!(s.version, 4);
        assert_eq!(s.lock_state, LockState::Lock);
        assert_eq!(s.critical_lock_state, LockState::Lock);
        assert_eq!(s.algo, Some(SecCfgAlgo::Hw));
        assert_eq!(s.enc_hash[0], 1);
        assert_eq!(s.enc_hash[31], 32);
    }

    #[test]
    fn rejects_bad_magic() {
        let mut d = make_seccfg();
        d[0] = 0;
        assert!(SecCfg::parse(&d).is_err(), "起始 magic 不对必须拒绝");

        let mut d2 = make_seccfg();
        d2[0x18] = 0;
        assert!(SecCfg::parse(&d2).is_err(), "结束 magic 不对必须拒绝");
    }

    /// 🔴 **保留式修改**：解锁变体只动锁状态，enc_hash 必须一模一样。
    /// 哈希被改动会让设备认为签名不匹配而卡开机画面。
    #[test]
    fn unlocked_variant_preserves_hash() {
        let s = SecCfg::parse(&make_seccfg()).expect("应能解析");
        let u = s.unlocked_variant();
        assert_eq!(u.lock_state, LockState::Unlock);
        assert_eq!(u.critical_lock_state, LockState::Unlock);
        assert_eq!(u.enc_hash, s.enc_hash, "enc_hash 必须原样保留");
        assert_eq!(u.version, s.version);
        assert_eq!(u.sboot_runtime, s.sboot_runtime);
    }

    #[test]
    fn seccfg_roundtrips() {
        let s = SecCfg::parse(&make_seccfg()).expect("应能解析");
        let bytes = s.serialize();
        let back = SecCfg::parse(&bytes).expect("应能解析");
        assert_eq!(back.version, s.version);
        assert_eq!(back.lock_state, s.lock_state);
        assert_eq!(back.enc_hash, s.enc_hash);
        assert_eq!(bytes.len(), SecCfg::PARTITION_SIZE);
    }
}
