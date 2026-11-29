//! C++ `core/Types.h` 的对应实现（去掉 `Q_DECLARE_METATYPE`，改为 serde 由上层决定）。

/// 存储类型（`StorageType`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StorageType {
    Emmc,
    Ufs,
}

impl StorageType {
    /// 与 C++ `storageName()` 完全一致：`ufs` / `emmc`（Firehose `MemoryName` 用）。
    pub fn as_str(&self) -> &'static str {
        match self {
            StorageType::Ufs => "ufs",
            StorageType::Emmc => "emmc",
        }
    }
}

/// 会话状态（`SessionState`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionState {
    Disconnected,
    OpeningPort,
    SaharaHandshake,
    UploadingProgrammer,
    OplusVipVerification,
    WaitingForFirehose,
    Configuring,
    Ready,
    Reading,
    Writing,
    Erasing,
    Rebooting,
    Failed,
}

impl SessionState {
    /// 给人看的中文（可随时改措辞，与 C++ `stateText` 一致）。
    pub fn text(&self) -> &'static str {
        match self {
            Self::Disconnected => "未连接",
            Self::OpeningPort => "正在打开端口",
            Self::SaharaHandshake => "Sahara 握手",
            Self::UploadingProgrammer => "传输 Programmer",
            Self::OplusVipVerification => "OPPO VIP 验证",
            Self::WaitingForFirehose => "等待 Firehose",
            Self::Configuring => "配置存储",
            Self::Ready => "EDL 已就绪",
            Self::Reading => "正在读取",
            Self::Writing => "正在写入",
            Self::Erasing => "正在擦除",
            Self::Rebooting => "正在重启",
            Self::Failed => "操作失败",
        }
    }

    /// 机器标识（小驼峰 ASCII，外部程序/CLI/脚本按此判断；**改动即破坏兼容**）。
    pub fn key(&self) -> &'static str {
        match self {
            Self::Disconnected => "disconnected",
            Self::OpeningPort => "openingPort",
            Self::SaharaHandshake => "saharaHandshake",
            Self::UploadingProgrammer => "uploadingProgrammer",
            Self::OplusVipVerification => "oplusVipVerification",
            Self::WaitingForFirehose => "waitingForFirehose",
            Self::Configuring => "configuring",
            Self::Ready => "ready",
            Self::Reading => "reading",
            Self::Writing => "writing",
            Self::Erasing => "erasing",
            Self::Rebooting => "rebooting",
            Self::Failed => "failed",
        }
    }
}

/// 分区信息（`PartitionInfo`）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PartitionInfo {
    pub name: String,
    pub type_guid: String,
    pub unique_guid: String,
    pub lun: u32,
    pub first_lba: u64,
    pub last_lba: u64,
    pub attributes: u64,
    /// 0 = 由工具按存储类型决定（UFS 4096 / eMMC 512）。
    pub sector_size_bytes: u64,
    /// true = 扇区范围直接来自 rawprogram XML 的绝对扇区（空盘容量未知时的绝对写入策略）。
    pub absolute_sector_range: bool,
}

impl PartitionInfo {
    /// `lastLba - firstLba + 1`；倒序数据返回 0（与 C++ 同）。
    pub fn sector_count(&self) -> u64 {
        if self.last_lba >= self.first_lba {
            self.last_lba - self.first_lba + 1
        } else {
            0
        }
    }
}

/// 设备信息（`DeviceInfo`，全部字段可缺省 —— 空串 = 未知）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceInfo {
    pub port_name: String,
    pub storage: String,
    pub programmer: String,
    pub serial: String,
    pub hwid: String,
    pub pk_hash: String,
    pub vip_mode: String,
    pub brand: String,
    pub model: String,
    pub msm_id: String,
    pub sahara_version: String,
    pub sbl_version: String,
    pub storage_product: String,
    pub storage_vendor: String,
    pub product_name: String,
    pub android_version: String,
    pub system_version: String,
    pub security_patch: String,
    pub build_fingerprint: String,
    pub storage_bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_key_is_stable_camel_case() {
        assert_eq!(SessionState::OplusVipVerification.key(), "oplusVipVerification");
        assert_eq!(SessionState::WaitingForFirehose.key(), "waitingForFirehose");
        assert_eq!(SessionState::Failed.key(), "failed");
    }

    #[test]
    fn storage_type_names_match_firehose() {
        assert_eq!(StorageType::Ufs.as_str(), "ufs");
        assert_eq!(StorageType::Emmc.as_str(), "emmc");
    }

    #[test]
    fn sector_count_degenerate_range() {
        let mut p = PartitionInfo::default();
        p.first_lba = 10;
        p.last_lba = 9;
        assert_eq!(p.sector_count(), 0);
        p.last_lba = 10;
        assert_eq!(p.sector_count(), 1);
    }
}
