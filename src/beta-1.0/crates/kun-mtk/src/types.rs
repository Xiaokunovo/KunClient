//! `types` — MTK（联发科）刷写功能的公共类型与协议常量。
//!
//! 对应 C++ 的 `MtkTypes.h` / `MtkTypes.cpp`。
//! 全部协议常量 **1:1 保留 C++ 版的数值**（DA_FILE_SIG、BROM_CMD_*、STORAGE_* 等）。
//!
//! ⚠️ 存储类型分两套枚举，数值不同，别混用：
//!   · [`StorageType`]  —— DA 硬件类型（`MTK_DA_HW_STORAGE_*`）；
//!   · [`DaStorage`]    —— XFlash 参数里的 storage 值（`mtkclient DaStorage`）。

use std::sync::Arc;

// ── 存储类型（口径对齐上游 HW_StorageType_E / mtkclient StorageType）────────
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum StorageType {
    None = 0,
    Nor = 1,
    Nand = 2,
    Emmc = 3,
    Sdmmc = 4,
    Ufs = 5,
}

impl StorageType {
    pub fn name(self) -> &'static str {
        match self {
            StorageType::Nor => "NOR",
            StorageType::Nand => "NAND",
            StorageType::Emmc => "EMMC",
            StorageType::Sdmmc => "SDMMC",
            StorageType::Ufs => "UFS",
            StorageType::None => "-",
        }
    }

    /// 名称 → 存储类型。兼容三种写法："EMMC" / "HW_STORAGE_EMMC" / "emmc"（大小写不敏感）。
    /// 在 endsWith 语义（上游口径）之上再补 starts_with：
    /// "EMMC_BOOT_1" / "UFS_LU0" 这类 MTK region 串前缀本身就自带存储类型，
    /// 不补的话从 region 串里永远识别不出存储类型（只能靠 scatter 顶层 storage 兜底）。
    /// 既有 endsWith 命中全部原样保留，不改变既有行为。
    pub fn from_name(raw_name: &str) -> Self {
        let name = raw_name.trim().to_uppercase();
        if name.starts_with("UFS") {
            return StorageType::Ufs;
        }
        if name.starts_with("EMMC_") || name == "EMMC" {
            return StorageType::Emmc;
        }
        if name.starts_with("SDMMC") {
            return StorageType::Sdmmc;
        }
        if name.starts_with("NAND") {
            return StorageType::Nand;
        }
        if name.starts_with("NOR") {
            return StorageType::Nor;
        }
        if name.ends_with("UFS") {
            StorageType::Ufs
        } else if name.ends_with("EMMC") {
            StorageType::Emmc
        } else if name.ends_with("SDMMC") {
            StorageType::Sdmmc
        } else if name.ends_with("NAND") {
            StorageType::Nand
        } else if name.ends_with("NOR") {
            StorageType::Nor
        } else {
            StorageType::None
        }
    }
}

// ── 设备阶段（上游 CONN_END_STAGE 的对外可见子集）───────────────────────────
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum DeviceStage {
    Disconnected = 0,
    Brom = 1,
    Preloader = 2,
    Da = 3,
}

impl DeviceStage {
    pub fn name(self) -> &'static str {
        match self {
            DeviceStage::Brom => "BROM",
            DeviceStage::Preloader => "Preloader",
            DeviceStage::Da => "DA",
            DeviceStage::Disconnected => "未连接",
        }
    }
}

// ── USB 识别常量（MTK 厂牌 VID，全社区实现一致）────────────────────────────
pub const K_VID_MTK: u16 = 0x0E8D;
pub const K_PID_BROM: u16 = 0x0003; // BROM 模式（主）
pub const K_PID_PRELOADER: u16 = 0x2000; // Preloader
pub const K_PID_DA: u16 = 0x2001; // DA 高速模式

/// BROM 阶段可能出现的全部 PID（mtkclient Port.run_handshake 的 brom_pids）。
pub fn is_brom_pid(pid: u16) -> bool {
    matches!(pid, 0x0003 | 0xF200 | 0xD1E9 | 0xD1E2 | 0xD1EC | 0xD1DD)
}

/// 按 **VID + PID** 识别 MTK 家族设备阶段。
///
/// BROM 变体有些是索尼的 PID（VID 0x0FCE），因此不能只看 PID；Preloader/DA 在
/// 不同厂商的整机包里也会换 VID（LG 0x1004、OPPO 0x22D9）。Dimensity 1200
/// (MT6893) 及其它新平台常见 PID：0x2000 / 0x20FF / 0x3000 / 0x6000 = Preloader，
/// 0x2001 = DA。串口枚举和 LibUsb 枚举必须共用这一张表，否则同一台设备会只被
/// 其中一侧看到（旧实现只认 0x0E8D:0x2000，于是「检测 MTK 端口」永远为空）。
pub fn stage_from_vid_pid(vid: u16, pid: u16) -> DeviceStage {
    match (vid, pid) {
        (K_VID_MTK, K_PID_BROM) => DeviceStage::Brom,
        (K_VID_MTK, 0x2000 | 0x20FF | 0x3000 | 0x6000) => DeviceStage::Preloader,
        (K_VID_MTK, K_PID_DA) => DeviceStage::Da,
        (0x1004, 0x6000) => DeviceStage::Preloader, // LG USB Port (Preloader)
        (0x22D9, 0x0006) => DeviceStage::Preloader, // OPPO USB Port (Preloader)
        (0x0FCE, 0x0003 | 0xF200 | 0xD1E9 | 0xD1E2 | 0xD1EC | 0xD1DD) => DeviceStage::Brom,
        _ => DeviceStage::Disconnected,
    }
}

/// 该 VID/PID 是否属于已知 MTK 刷机端口（含厂商改 VID 的 OEM 变体）。
pub fn is_known_mtk_port(vid: u16, pid: u16) -> bool {
    stage_from_vid_pid(vid, pid) != DeviceStage::Disconnected
}

// ── BROM 协议常量 ────────────────────────────────────────────────────────────
//  🔴 波特率两个口径：USB bulk 路径 921600，串口（usbser/CDC → COMx）路径 115200。
//     KunClient 走 COM 口，故默认 115200；若真机握不上手改 [`K_BROM_BAUD_USB`]。
pub const K_BROM_BAUD: u32 = 115_200;
/// USB bulk 路径波特率口径（见 MtkUsbTransport.cpp 的注释：USB 下波特率是假的，
/// set_line_coding(921600) 只是驱动侧节流）。COM 路径保持 115200。
pub const K_BROM_BAUD_USB: u32 = 921_600;

/// 握手串：host 逐字节发；device 逐字节回 `~b & 0xFF`（= 5F F5 AF FA）。
pub const K_BROM_HANDSHAKE_BYTES: [u8; 4] = [0xA0, 0x0A, 0x50, 0x05];
pub const K_BROM_HANDSHAKE_LEN: usize = 4;

/// BROM 单条命令字（mtkclient Preloader.Cmd）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum BromCmd {
    Read16 = 0xD0,
    Read32 = 0xD1,
    Write16 = 0xD2,
    Write16NoEcho = 0xD3,
    Write32 = 0xD4,
    JumpDa = 0xD5,
    JumpBl = 0xD6,
    SendDa = 0xD7,
    GetTargetConfig = 0xD8,
    SendEnvPrepare = 0xD9,
    BromRegisterAccess = 0xDA,
    JumpDa64 = 0xDE,
    GetHwSwVer = 0xFC, // GET_HW_SW_VER
    GetHwCode = 0xFD,  // GET_HW_CODE（识别芯片，读 4 字节 → 两个 u16 大端）
    GetBlVer = 0xFE,   // GET_BL_VER
    GetVersion = 0xFF, // GET_VERSION
}

impl BromCmd {
    pub fn value(self) -> u8 {
        self as u8
    }
}

/// SEND_DA 之后设备若返回此状态 = 要求 SLA（Secure Legacy Auth / 签名校验）。
pub const K_STATUS_SLA_REQUIRED: u16 = 0x1D0D;

/// JUMP_DA 之后设备侧会发 1 字节 0xC0 表示 DA 已起来（DA 自身再回 SYNC 包）。
pub const K_DA_READY_BYTE: u8 = 0xC0;

/// BROM 阶段单次 USB 写入上限（无 EP 信息时的保守回退，见 mtkclient upload_data）。
pub const K_BROM_FALLBACK_MAX_PACKET: usize = 0x400;

// ── DA 文件（MTK_AllInOne_DA.bin / MTK_DA_*.bin）结构 ───────────────────────
pub const K_DA_FILE_HEADER_SIZE: u32 = 0x68; // magic + ID 区，含 "MTK_DA_v6" 判定
pub const K_DA_ENTRY_COUNT_OFFSET: u32 = 0x68; // 此处读 4 字节 LE = DA 条目数
pub const K_DA_ENTRY_TABLE_OFFSET: u32 = 0x6C; // DA 条目表起点
pub const K_DA_ENTRY_SIZE: u32 = 0xDC; // 新式条目长度（v5/v6）
pub const K_DA_ENTRY_SIZE_LEGACY: u32 = 0xD8; // 旧式条目长度
pub const K_DA_ENTRY_MAGIC: u16 = 0xDADA; // 条目起始的 u16 magic（LE 存为 DA DA）

// ── XFlash DA2 会话常量 ─────────────────────────────────────────────────────
pub const K_XFLASH_MAGIC: u32 = 0xFEEEEEEF; // 每个包头中的 magic
pub const K_XFLASH_SYNC_SIGNAL: u32 = 0x434E5953; // "SYNC" 小端
pub const K_XFLASH_PACKET_HEADER_LEN: usize = 12; // <III = magic / datatype / length
pub const K_XFLASH_PARAM_CHUNK: usize = 0x200; // send_param 每块字节数
pub const K_XFLASH_EXTENSIONS_ADDRESS: u32 = 0x4FFF0000;
pub const K_XFLASH_MAX_PACKET_FALLBACK: u32 = 0x100000; // get_packet_length 失败时的读回退（1MB）

/// XFlash 命令字（mtkclient Cmd）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum XCmd {
    Unknown = 0x010000,
    Download = 0x010001,
    Upload = 0x010002,
    Format = 0x010003,
    WriteData = 0x010004,
    ReadData = 0x010005,
    FormatPartition = 0x010006,
    Shutdown = 0x010007,
    BootTo = 0x010008,
    DeviceCtrl = 0x010009,
    InitExtRam = 0x01000A,
    SwitchUsbSpeed = 0x01000B,
    ReadOtpZone = 0x01000C,
    WriteOtpZone = 0x01000D,
    WriteEfuse = 0x01000E,
    ReadEfuse = 0x01000F,
    SetupEnvironment = 0x010100,
    SetupHwInitParams = 0x010101,

    SetBatteryOpt = 0x020002,
    SetChecksumLevel = 0x020003,
    SetResetKey = 0x020004,
    SetHostInfo = 0x020005,
    SetMetaBootMode = 0x020006,

    GetEmmcInfo = 0x040001,
    GetNandInfo = 0x040002,
    GetNorInfo = 0x040003,
    GetUfsInfo = 0x040004,
    GetDaVersion = 0x040005,
    GetExpireData = 0x040006,
    GetPacketLength = 0x040007,
    GetRandomId = 0x040008,
    GetPartitionTblCata = 0x040009,
    GetConnectionAgent = 0x04000A,
    GetUsbSpeed = 0x04000B,
    GetRamInfo = 0x04000C,
    GetChipId = 0x04000D,
    GetExpireDate = 0x040011,
    GetDramType = 0x040012,
    GetDevFwInfo = 0x040013,
    SlaEnabledStatus = 0x040016,

    StartDlInfo = 0x080001,
    EndDlInfo = 0x080002,
    CcOptionalDownloadAct = 0x080005,
}

impl XCmd {
    pub fn value(self) -> u32 {
        self as u32
    }
}

/// 包头 DataType（mtkclient DataType）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum XDataType {
    ProtocolFlow = 1,
    Message = 2,
}

impl XDataType {
    pub fn value(self) -> u32 {
        self as u32
    }
}

/// XFlash 参数里的 storage 值（mtkclient DaStorage）。**不是** [`StorageType`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum DaStorage {
    Emmc = 0x1,
    Sdmmc = 0x2,
    Nand = 0x10,
    NandSlc = 0x11,
    NandMlc = 0x12,
    NandTlc = 0x13,
    NandAmlc = 0x14,
    NandSpi = 0x15,
    Nor = 0x20,
    NorSerial = 0x21,
    NorParallel = 0x22,
    Ufs = 0x30,
}

impl DaStorage {
    pub fn value(self) -> u32 {
        self as u32
    }
}

/// eMMC 分区（mtkclient EmmcPartitionType）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum EmmcPartitionType {
    Boot1 = 1,
    Boot2 = 2,
    Rpmb = 3,
    Gp1 = 4,
    Gp2 = 5,
    Gp3 = 6,
    Gp4 = 7,
    User = 8,
    End = 9,
}

impl EmmcPartitionType {
    pub fn value(self) -> u32 {
        self as u32
    }
}

/// UFS 分区（mtkclient UFSPartitionType）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum UfsPartitionType {
    Boot1 = 1,
    Boot2 = 2,
    User = 3,
    Rpmb = 4,
}

impl UfsPartitionType {
    pub fn value(self) -> u32 {
        self as u32
    }
}

/// 长操作进度状态：0x40040004 = 进行中（后面跟毫秒或百分比），0x40040005 = 完成。
pub const K_XFLASH_STATUS_CONTINUE: u32 = 0x40040004;
pub const K_XFLASH_STATUS_COMPLETE: u32 = 0x40040005;

/// 错误码编码：severity<<30 | domain<<16 | code（mtkclient ErrorHandler）。
/// severity: 0=Success 1=Info 2=Warning 3=Error（存的是 >>30 后的值）。
pub fn xflash_status_code(status: u32) -> u32 {
    status & 0xFFFF
}

// ── 回调类型 ─────────────────────────────────────────────────────────────────
//  日志回调（C++ `logLine(level, message)` 信号）：level ∈ info/success/warning/error。
//  进度回调（C++ `ProgressFn`）：(已完成字节, 总字节)。取消信号见 `Arc<AtomicBool>`。
/// 日志回调：(level, message)。
///
/// 用 `Arc` 而不是 `Box`：worker 需要把回调同时交给 session（BROM/DA）并保留一份
/// 自己写日志，`Box` 只能 take 一次，导致握手后的成功/失败日志全部静默丢失。
pub type LogFn = Arc<dyn Fn(&str, &str)>;
/// 进度回调：(已完成字节, 总字节)。
pub type ProgressFn = Arc<dyn Fn(u64, u64)>;

// ── scatter 分区条目（经典 .txt 与 v6 XML 的统一产物）───────────────────────
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScatterPartition {
    /// 分区序号原始串（scatter 里的 `partition_index`，如 "0x0" / "SYS0"）。
    pub partition_index: String,
    /// 分区名（PRELOADER / boot / …）。
    pub name: String,
    /// 镜像文件名（相对 scatter 所在目录）。
    pub file_name: String,
    /// 解析后的绝对路径（可能不存在）。
    pub absolute_file_path: String,
    /// `linear_start_addr`（线性地址，部分 scatter 才带）。
    pub linear_start_addr: u64,
    /// `addr_type` 原始串（如 "physical" / "EMMC_BOOT_1" 的口径因打包工具而异）。
    pub addr_type: String,
    /// physical_start_addr（**存储偏移**，不是内存地址）。
    pub start_address: u64,
    /// partition_size。
    pub size: u64,
    /// EMMC_USER / EMMC_BOOT_1 / UFS_LU0 / …。
    pub region: String,
    pub storage: StorageType,
    /// BOOTLOADERS / UPDATE / BASIC / RESERVED …。
    pub operation_type: String,
    /// scatter 标记是否参与下载。
    pub is_download: bool,
    /// 保留分区。
    pub is_reserved: bool,
    /// UI 勾选态（默认跟随 is_download）。
    pub enabled: bool,
    /// absolute_file_path 是否真实存在。
    pub file_exists: bool,
}

// ── scatter 解析产物 ────────────────────────────────────────────────────────
#[derive(Debug, Clone, Default)]
pub struct ScatterInfo {
    pub valid: bool,
    pub error_message: String,
    /// platform（MT6768 / MT6785 …）。
    pub chip_name: String,
    pub storage: StorageType,
    /// 原始 storage 串。
    pub storage_name: String,
    pub partitions: Vec<ScatterPartition>,
    /// BINREGION / PROTECTED 类分区（上游保护名单口径）。
    pub protected_parts: Vec<String>,
    /// 非致命问题（如被跳过的无名分区块）——页面按警告显示。
    pub warnings: Vec<String>,
    pub skip_pt_operation: bool,
}

impl Default for StorageType {
    fn default() -> Self {
        StorageType::None
    }
}

// ── scatter region → DA 三元组 ──────────────────────────────────────────────
//  刷写/擦除的 XFlash 参数是 pack("<IIQQ", storage, parttype, addr, size)。
//  region 串决定 parttype（LUN / boot 区），addr 是**该 region 内的偏移**。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaTarget {
    /// XFlash 参数 storage（[`DaStorage`]）。
    pub storage: DaStorage,
    /// EmmcPartitionType / UfsPartitionType / NandCellUsage。
    pub part_type: u32,
    /// 供日志显示（如 "EMMC-USER"）。
    pub label: String,
}

/// 从 region 串里抠出 `LU<digit>` 的下标；没有则返回 None。
/// 🔴 不能写成 `\bLU`：region 串是 `UFS_LU0` / `EMMC_BOOT_1` 这种下划线风格，
///    而 `_` 属于 `\w`，`_` 与 `L` 之间**没有词边界** → 正则永远不匹配 → 静默回退成 LU0。
fn ufs_lu_index(upper_region: &str) -> Option<usize> {
    // 与 C++ 的正则 `LU\s*([0-9])` 同口径：LU 后允许任意空白，再接一位数字。
    let bytes = upper_region.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'L' && bytes[i + 1] == b'U' {
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            return match bytes.get(j).copied() {
                Some(d) if d.is_ascii_digit() => Some((d - b'0') as usize),
                _ => None,
            };
        }
        i += 1;
    }
    None
}

/// 把 scatter 的 region 串映射成 DA 目标。
///   region 取值（MTK scatter 惯例）：EMMC_USER / EMMC_BOOT_1 / EMMC_BOOT_2 /
///   EMMC_RPMB / EMMC_GP1..4 / UFS_LU0..LU5 / NAND / NOR（大小写不敏感）。
///   storageHint 是 scatter 顶层的 storage 字段，region 认不出来时作为兜底。
/// 🔴 UFS 的 LU→parttype 映射沿用 mtkclient 口径（LU0=user / LU1=boot1 /
///   LU2=boot2 / LU3=rpmb）；不同 DA 版本对 LU 的解释可能不同，真机需复核。
pub fn region_to_target(region: &str, storage_hint: StorageType) -> Option<DaTarget> {
    let r = region.trim().to_uppercase();

    // region 串里通常自带存储类型（EMMC_USER / UFS_LU0 / NAND …）；
    // 认不出来（空串 / 纯 "user"）时才回退到 scatter 顶层 storage 字段。
    let mut st = StorageType::from_name(&r);
    if st == StorageType::None {
        st = storage_hint;
    }
    if st == StorageType::None {
        return None;
    }

    match st {
        StorageType::Emmc | StorageType::Sdmmc => {
            let storage = if st == StorageType::Sdmmc {
                DaStorage::Sdmmc
            } else {
                DaStorage::Emmc
            };
            let (part_type, label) = if r.contains("BOOT_1") || r.contains("BOOT1") {
                (EmmcPartitionType::Boot1 as u32, "EMMC-BOOT1")
            } else if r.contains("BOOT_2") || r.contains("BOOT2") {
                (EmmcPartitionType::Boot2 as u32, "EMMC-BOOT2")
            } else if r.contains("RPMB") {
                (EmmcPartitionType::Rpmb as u32, "EMMC-RPMB")
            } else if r.contains("GP1") {
                (EmmcPartitionType::Gp1 as u32, "EMMC-GP1")
            } else if r.contains("GP2") {
                (EmmcPartitionType::Gp2 as u32, "EMMC-GP2")
            } else if r.contains("GP3") {
                (EmmcPartitionType::Gp3 as u32, "EMMC-GP3")
            } else if r.contains("GP4") {
                (EmmcPartitionType::Gp4 as u32, "EMMC-GP4")
            } else {
                (EmmcPartitionType::User as u32, "EMMC-USER")
            };
            Some(DaTarget { storage, part_type, label: label.to_string() })
        }
        StorageType::Ufs => {
            // 🔴 LU→parttype 沿用 mtkclient（storage.py partitiontype_and_size）：
            //    LU0=user / LU1=boot1 / LU2=boot2 / LU3=rpmb。不同 DA 版本口径可能不同。
            let (part_type, label) = match ufs_lu_index(&r) {
                Some(1) => (UfsPartitionType::Boot1 as u32, "UFS-BOOT1"),
                Some(2) => (UfsPartitionType::Boot2 as u32, "UFS-BOOT2"),
                Some(3) => (UfsPartitionType::Rpmb as u32, "UFS-RPMB"),
                _ => (UfsPartitionType::User as u32, "UFS-LU0"),
            };
            Some(DaTarget { storage: DaStorage::Ufs, part_type, label: label.to_string() })
        }
        StorageType::Nand => Some(DaTarget {
            storage: DaStorage::Nand,
            part_type: 0, // cellusage（uni）
            label: "NAND".to_string(),
        }),
        StorageType::Nor => Some(DaTarget {
            storage: DaStorage::Nor,
            part_type: 0,
            label: "NOR".to_string(),
        }),
        StorageType::None => None,
    }
}

/// 把 (存储类型, LUN 序号) 映射成 DA 目标；lun 越界返回 None。
///   eMMC: 0=USER, 1=BOOT1, 2=BOOT2, 3=RPMB, 4..7=GP1..GP4（capacity 盘 eMMC 只有 LU0）
///   UFS : 0=USER, 1=BOOT1, 2=BOOT2, 3=RPMB —— 与 region_to_target 的 LU 口径一致
/// 不支持的存储类型（None/Nand/Nor/Sdmmc 的 LUN 语义）返回 None。
pub fn lun_to_target(storage: StorageType, lun: u32) -> Option<DaTarget> {
    match storage {
        StorageType::Emmc => {
            // LUN 序号即 eMMC 的物理分区槽位（mtkclient EmmcPartitionType 的编号）：
            //   LU0=user / LU1=boot1 / LU2=boot2 / LU3=rpmb / LU4..LU7=gp1..gp4。
            // ⚠️ 大多数容量盘只真的做了 USER + BOOT1/BOOT2 + RPMB；GP* 不存在时
            //    DA 会以命令级错误拒绝（不影响会话可用性）。
            let (part_type, label) = match lun {
                0 => (EmmcPartitionType::User as u32, "EMMC-USER"),
                1 => (EmmcPartitionType::Boot1 as u32, "EMMC-BOOT1"),
                2 => (EmmcPartitionType::Boot2 as u32, "EMMC-BOOT2"),
                3 => (EmmcPartitionType::Rpmb as u32, "EMMC-RPMB"),
                4 => (EmmcPartitionType::Gp1 as u32, "EMMC-GP1"),
                5 => (EmmcPartitionType::Gp2 as u32, "EMMC-GP2"),
                6 => (EmmcPartitionType::Gp3 as u32, "EMMC-GP3"),
                7 => (EmmcPartitionType::Gp4 as u32, "EMMC-GP4"),
                _ => return None, // 越界：eMMC 的 LUN 只有 0..7
            };
            Some(DaTarget { storage: DaStorage::Emmc, part_type, label: label.to_string() })
        }
        StorageType::Ufs => {
            // 🔴 与 region_to_target 的 UFS 口径逐条对齐（mtkclient storage.py）：
            //    LU0=user / LU1=boot1 / LU2=boot2 / LU3=rpmb。两处的标签也必须
            //    一致，否则同一块分区在 scatter 路径与 LUN 路径下日志显示不同名。
            let (part_type, label) = match lun {
                0 => (UfsPartitionType::User as u32, "UFS-LU0"),
                1 => (UfsPartitionType::Boot1 as u32, "UFS-BOOT1"),
                2 => (UfsPartitionType::Boot2 as u32, "UFS-BOOT2"),
                3 => (UfsPartitionType::Rpmb as u32, "UFS-RPMB"),
                _ => return None, // 越界：UFS 只认 0..3
            };
            Some(DaTarget { storage: DaStorage::Ufs, part_type, label: label.to_string() })
        }
        // 这几种没有"LUN"语义（NAND/NOR 用 cellusage + raw 地址；SDMMC 不是
        // MTK 的目标存储）—— 猜一个 parttype 只会让 DA 拒命令，直接判失败。
        StorageType::None | StorageType::Nor | StorageType::Nand | StorageType::Sdmmc => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brom_constants_keep_crib_values() {
        assert_eq!(K_BROM_HANDSHAKE_BYTES, [0xA0, 0x0A, 0x50, 0x05]);
        assert_eq!(BromCmd::SendDa.value(), 0xD7);
        assert_eq!(BromCmd::GetHwCode.value(), 0xFD);
        assert_eq!(BromCmd::GetTargetConfig.value(), 0xD8);
        assert_eq!(BromCmd::JumpDa.value(), 0xD5);
        assert_eq!(BromCmd::JumpDa64.value(), 0xDE);
        assert_eq!(K_STATUS_SLA_REQUIRED, 0x1D0D);
        assert_eq!(K_DA_READY_BYTE, 0xC0);
        assert_eq!(K_DA_FILE_HEADER_SIZE, 0x68);
        assert_eq!(K_DA_ENTRY_TABLE_OFFSET, 0x6C);
        assert_eq!(K_DA_ENTRY_SIZE, 0xDC);
        assert_eq!(K_DA_ENTRY_SIZE_LEGACY, 0xD8);
        assert_eq!(K_DA_ENTRY_MAGIC, 0xDADA);
        assert_eq!(K_XFLASH_MAGIC, 0xFEEEEEEF);
        assert_eq!(K_XFLASH_SYNC_SIGNAL, 0x434E5953);
        assert_eq!(K_XFLASH_PARAM_CHUNK, 0x200);
        assert_eq!(K_XFLASH_STATUS_CONTINUE, 0x40040004);
        assert_eq!(K_XFLASH_STATUS_COMPLETE, 0x40040005);
        assert_eq!(DaStorage::Emmc.value(), 0x1);
        assert_eq!(DaStorage::Ufs.value(), 0x30);
        assert_eq!(XCmd::GetPacketLength.value(), 0x040007);
        assert_eq!(XCmd::SlaEnabledStatus.value(), 0x040016);
        assert_eq!(XCmd::CcOptionalDownloadAct.value(), 0x080005);
    }

    #[test]
    fn storage_type_roundtrip() {
        assert_eq!(StorageType::from_name("EMMC"), StorageType::Emmc);
        assert_eq!(StorageType::from_name("hw_storage_ufs"), StorageType::Ufs);
        assert_eq!(StorageType::from_name("emmc"), StorageType::Emmc);
        assert_eq!(StorageType::from_name("HW_STORAGE_SDMMC"), StorageType::Sdmmc);
        assert_eq!(StorageType::from_name("nand"), StorageType::Nand);
        assert_eq!(StorageType::from_name("NOR"), StorageType::Nor);
        assert_eq!(StorageType::from_name("bogus"), StorageType::None);
    }

    #[test]
    fn is_brom_pid_variants() {
        assert!(is_brom_pid(0x0003));
        assert!(is_brom_pid(0xF200));
        assert!(is_brom_pid(0xD1DD));
        assert!(!is_brom_pid(0x2001));
    }

    #[test]
    fn region_to_target_emmc_regions() {
        let t = region_to_target("EMMC_BOOT_1", StorageType::Emmc).unwrap();
        assert_eq!(t.storage, DaStorage::Emmc);
        assert_eq!(t.part_type, EmmcPartitionType::Boot1 as u32);
        assert_eq!(t.label, "EMMC-BOOT1");

        assert_eq!(region_to_target("emmc_boot_2", StorageType::None).unwrap().part_type,
                   EmmcPartitionType::Boot2 as u32);
        assert_eq!(region_to_target("EMMC_RPMB", StorageType::None).unwrap().part_type,
                   EmmcPartitionType::Rpmb as u32);
        assert_eq!(region_to_target("EMMC_GP4", StorageType::None).unwrap().part_type,
                   EmmcPartitionType::Gp4 as u32);
        assert_eq!(region_to_target("EMMC_USER", StorageType::None).unwrap().part_type,
                   EmmcPartitionType::User as u32);
    }

    #[test]
    fn region_to_target_ufs_regions() {
        let t = region_to_target("UFS_LU1", StorageType::Ufs).unwrap();
        assert_eq!(t.storage, DaStorage::Ufs);
        assert_eq!(t.part_type, UfsPartitionType::Boot1 as u32);
        assert_eq!(t.label, "UFS-BOOT1");
        assert_eq!(region_to_target("UFS_LU2", StorageType::None).unwrap().part_type,
                   UfsPartitionType::Boot2 as u32);
        assert_eq!(region_to_target("UFS_LU3", StorageType::None).unwrap().part_type,
                   UfsPartitionType::Rpmb as u32);
        // 未列举 / 无数字下标 → 按 mtkclient 口径落到 LU0=user
        assert_eq!(region_to_target("UFS_LU0", StorageType::None).unwrap().part_type,
                   UfsPartitionType::User as u32);
        assert_eq!(region_to_target("UFS_LU9", StorageType::None).unwrap().part_type,
                   UfsPartitionType::User as u32);
    }

    #[test]
    fn region_falls_back_to_hint_then_fails() {
        let t = region_to_target("whatever", StorageType::Emmc).unwrap();
        assert_eq!(t.part_type, EmmcPartitionType::User as u32);
        assert!(region_to_target("whatever", StorageType::None).is_none());
        assert!(region_to_target("", StorageType::None).is_none());
    }

    #[test]
    fn ufs_lu_index_extraction() {
        assert_eq!(ufs_lu_index("UFS_LU3"), Some(3));
        assert_eq!(ufs_lu_index("UFS LU 1"), Some(1));
        assert_eq!(ufs_lu_index("EMMC_BOOT_1"), None);
        assert_eq!(ufs_lu_index(""), None);
    }

    #[test]
    fn lun_to_target_emmc() {
        assert_eq!(lun_to_target(StorageType::Emmc, 0).unwrap().part_type,
                   EmmcPartitionType::User as u32);
        assert_eq!(lun_to_target(StorageType::Emmc, 3).unwrap().part_type,
                   EmmcPartitionType::Rpmb as u32);
        assert_eq!(lun_to_target(StorageType::Emmc, 7).unwrap().part_type,
                   EmmcPartitionType::Gp4 as u32);
        assert!(lun_to_target(StorageType::Emmc, 8).is_none());
    }

    #[test]
    fn lun_to_target_ufs() {
        assert_eq!(lun_to_target(StorageType::Ufs, 0).unwrap().label, "UFS-LU0");
        assert_eq!(lun_to_target(StorageType::Ufs, 2).unwrap().part_type,
                   UfsPartitionType::Boot2 as u32);
        assert_eq!(lun_to_target(StorageType::Ufs, 3).unwrap().label, "UFS-RPMB");
        assert!(lun_to_target(StorageType::Ufs, 4).is_none());
    }

    #[test]
    fn lun_to_target_rejects_non_lun_storages() {
        assert!(lun_to_target(StorageType::None, 0).is_none());
        assert!(lun_to_target(StorageType::Nand, 0).is_none());
        assert!(lun_to_target(StorageType::Nor, 0).is_none());
        assert!(lun_to_target(StorageType::Sdmmc, 0).is_none());
    }
}
