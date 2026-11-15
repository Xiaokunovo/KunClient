// ─────────────────────────────────────────────────────────────────────────────
//  MtkTypes —— MTK（联发科）刷写功能的公共类型与协议常量（对齐 Qt MtkTypes.{h,cpp}）
//    · 移植自 SP Flash Tool 源码行为（C# 侧自研实现，与 Qt 逐字对齐）
//    · BROM 回显式协议（A0 0A 50 05 + ~b 回显；> 大端多字节）
//    · 全部协议常量取自社区公开实现；真机行为不符时先改这里
// ─────────────────────────────────────────────────────────────────────────────
using System.Text;
using System.Text.RegularExpressions;

namespace KunClient.WinUI.Engine.Mtk;

internal enum StorageType { None = 0, Nor = 1, Nand = 2, Emmc = 3, Sdmmc = 4, Ufs = 5 }

internal static class MtkNames
{
    public static string StorageTypeName(StorageType t) => t switch
    {
        StorageType.Nor => "NOR",
        StorageType.Nand => "NAND",
        StorageType.Emmc => "EMMC",
        StorageType.Sdmmc => "SDMMC",
        StorageType.Ufs => "UFS",
        _ => "-",
    };

    public static string DeviceStageName(DeviceStage stage) => stage switch
    {
        DeviceStage.Brom => "BROM",
        DeviceStage.Preloader => "Preloader",
        DeviceStage.Da => "DA",
        _ => "未连接",
    };

    public static StorageType StorageTypeFromName(string rawName)
    {
        string name = rawName?.Trim().ToUpperInvariant() ?? "";
        if (name.EndsWith("UFS", StringComparison.Ordinal)) return StorageType.Ufs;
        if (name.EndsWith("EMMC", StringComparison.Ordinal)) return StorageType.Emmc;
        if (name.EndsWith("SDMMC", StringComparison.Ordinal)) return StorageType.Sdmmc;
        if (name.EndsWith("NAND", StringComparison.Ordinal)) return StorageType.Nand;
        if (name.EndsWith("NOR", StringComparison.Ordinal)) return StorageType.Nor;
        return StorageType.None;
    }
}

internal enum DeviceStage { Disconnected, Brom, Preloader, Da }

internal static class MtkConst
{
    // ── USB 识别常量（MTK VID，社区实现一致） ──────────────────────
    public const ushort VidMtk = 0x0E8D;
    public const ushort PidBrom = 0x0003;
    public const ushort PidPreloader = 0x2000;
    public const ushort PidDa = 0x2001;

    public static bool IsBromPid(ushort pid) =>
        pid is 0x0003 or 0xF200 or 0xD1E9 or 0xD1E2 or 0xD1EC or 0xD1DD;

    // ── BROM 协议常量（回显式） ──────────────────────────────────────
    public const int BromBaud = 115200;
    public static readonly byte[] BromHandshakeBytes = { 0xA0, 0x0A, 0x50, 0x05 };
    public const int BromHandshakeLen = 4;

    public const byte CmdRead16 = 0xD0;
    public const byte CmdRead32 = 0xD1;
    public const byte CmdWrite16 = 0xD2;
    public const byte CmdWrite16NoEcho = 0xD3;
    public const byte CmdWrite32 = 0xD4;
    public const byte CmdJumpDa = 0xD5;
    public const byte CmdJumpBl = 0xD6;
    public const byte CmdSendDa = 0xD7;
    public const byte CmdGetTargetConfig = 0xD8;
    public const byte CmdSendEnvPrepare = 0xD9;
    public const byte CmdBromRegisterAccess = 0xDA;
    public const byte CmdJumpDa64 = 0xDE;
    public const byte CmdGetHwSwVer = 0xFC;
    public const byte CmdGetHwCode = 0xFD;   // 识别芯片，回 4 字节 = 两个 u16 大端
    public const byte CmdGetBlVer = 0xFE;
    public const byte CmdGetVersion = 0xFF;

    public const ushort StatusSlaRequired = 0x1D0D;
    public const byte DaReadyByte = 0xC0;
    public const int BromFallbackMaxPacket = 0x400;

    // ── DA 文件（MTK_AllInOne_DA.bin / MTK_DA_*.bin）结构 ────────────
    public const uint DaFileHeaderSize = 0x68;
    public const uint DaEntryCountOffset = 0x68;   // 此处 4 字节 LE = DA 条目数
    public const uint DaEntryTableOffset = 0x6C;   // DA 条目表起点
    public const uint DaEntrySize = 0xDC;          // v5/v6 条目长度
    public const uint DaEntrySizeLegacy = 0xD8;    // 旧式条目长度
    public const ushort DaEntryMagic = 0xDADA;

    // ── XFlash DA2 会话常量 ──────────────────────────────────────────
    public const uint XflashMagic = 0xFEEEEEEF;
    public const uint XflashSyncSignal = 0x434E5953;
    public const uint XflashPacketHeaderLen = 12;
    public const int XflashParamChunk = 0x200;
    public const uint XflashExtensionsAddress = 0x4FFF0000;
    public const uint XflashMaxPacketFallback = 0x100000;

    public const uint XflashStatusContinue = 0x40040004;
    public const uint XflashStatusComplete = 0x40040005;
    public static uint XflashStatusCode(uint status) => status & 0xFFFFu;
}

internal enum XCmd : uint
{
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
    GetUsbSpeed = 0x04000B,
    GetRamInfo = 0x04000C,
    GetConnectionAgent = 0x04000A,
    GetChipId = 0x04000D,
    GetExpireDate = 0x040011,
    GetDramType = 0x040012,
    GetDevFwInfo = 0x040013,
    SlaEnabledStatus = 0x040016,

    StartDlInfo = 0x080001,
    EndDlInfo = 0x080002,
    CcOptionalDownloadAct = 0x080005,
}

internal enum XDataType : uint
{
    ProtocolFlow = 1,
    Message = 2,
}

/// <summary>XFlash 参数里的 storage 值（不是 StorageType！）</summary>
internal enum DaStorage : uint
{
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

internal enum EmmcPartitionType : uint
{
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

internal enum UfsPartitionType : uint
{
    Boot1 = 1,
    Boot2 = 2,
    User = 3,
    Rpmb = 4,
}

internal sealed class ScatterPartition
{
    public string Name { get; set; } = "";
    public string FileName { get; set; } = "";
    public string AbsoluteFilePath { get; set; } = "";
    public ulong StartAddress { get; set; }
    public ulong Size { get; set; }
    public string Region { get; set; } = "";
    public StorageType Storage { get; set; } = StorageType.None;
    public string OperationType { get; set; } = "";
    public bool IsDownload { get; set; }
    public bool IsReserved { get; set; }
    public bool Enabled { get; set; }
    public bool FileExists { get; set; }
}

internal sealed class ScatterInfo
{
    public bool Valid { get; set; }
    public string? ErrorMessage { get; set; }
    public string ChipName { get; set; } = "";
    public StorageType Storage { get; set; } = StorageType.None;
    public string StorageName { get; set; } = "";
    public List<ScatterPartition> Partitions { get; } = new();
    public List<string> ProtectedParts { get; } = new();
    public List<string> Warnings { get; } = new();
    public bool SkipPtOperation { get; set; }
}

internal struct DaTarget
{
    public DaStorage Storage;
    public uint PartType;
    public string Label;
}

internal static class MtkTargetMap
{
    private static readonly Regex LuRe = new(@"LU\s*([0-9])", RegexOptions.IgnoreCase | RegexOptions.Compiled);

    private static int UfsLuIndex(string upperRegion)
    {
        Match m = LuRe.Match(upperRegion);
        return m.Success && int.TryParse(m.Groups[1].Value, out int idx) ? idx : -1;
    }

    public static bool RegionToTarget(string region, StorageType storageHint, out DaTarget outTarget)
    {
        outTarget = default;

        string r = region?.Trim().ToUpperInvariant() ?? "";
        StorageType st = MtkNames.StorageTypeFromName(r);
        if (st == StorageType.None) st = storageHint;
        if (st == StorageType.None) return false;

        switch (st)
        {
            case StorageType.Emmc:
            case StorageType.Sdmmc:
                outTarget.Storage = st == StorageType.Sdmmc ? DaStorage.Sdmmc : DaStorage.Emmc;
                if (r.Contains("BOOT_1") || r.Contains("BOOT1")) { outTarget.PartType = (uint)EmmcPartitionType.Boot1; outTarget.Label = "EMMC-BOOT1"; }
                else if (r.Contains("BOOT_2") || r.Contains("BOOT2")) { outTarget.PartType = (uint)EmmcPartitionType.Boot2; outTarget.Label = "EMMC-BOOT2"; }
                else if (r.Contains("RPMB")) { outTarget.PartType = (uint)EmmcPartitionType.Rpmb; outTarget.Label = "EMMC-RPMB"; }
                else if (r.Contains("GP1")) { outTarget.PartType = (uint)EmmcPartitionType.Gp1; outTarget.Label = "EMMC-GP1"; }
                else if (r.Contains("GP2")) { outTarget.PartType = (uint)EmmcPartitionType.Gp2; outTarget.Label = "EMMC-GP2"; }
                else if (r.Contains("GP3")) { outTarget.PartType = (uint)EmmcPartitionType.Gp3; outTarget.Label = "EMMC-GP3"; }
                else if (r.Contains("GP4")) { outTarget.PartType = (uint)EmmcPartitionType.Gp4; outTarget.Label = "EMMC-GP4"; }
                else { outTarget.PartType = (uint)EmmcPartitionType.User; outTarget.Label = "EMMC-USER"; }
                return true;

            case StorageType.Ufs:
                outTarget.Storage = DaStorage.Ufs;
                switch (UfsLuIndex(r))
                {
                    case 1: outTarget.PartType = (uint)UfsPartitionType.Boot1; outTarget.Label = "UFS-BOOT1"; break;
                    case 2: outTarget.PartType = (uint)UfsPartitionType.Boot2; outTarget.Label = "UFS-BOOT2"; break;
                    case 3: outTarget.PartType = (uint)UfsPartitionType.Rpmb; outTarget.Label = "UFS-RPMB"; break;
                    default: outTarget.PartType = (uint)UfsPartitionType.User; outTarget.Label = "UFS-LU0"; break;
                }
                return true;

            case StorageType.Nand:
                outTarget.Storage = DaStorage.Nand; outTarget.PartType = 0; outTarget.Label = "NAND"; return true;

            case StorageType.Nor:
                outTarget.Storage = DaStorage.Nor; outTarget.PartType = 0; outTarget.Label = "NOR"; return true;

            default:
                return false;
        }
    }

    public static bool LunToTarget(StorageType storage, uint lun, out DaTarget outTarget)
    {
        outTarget = default;
        DaStorage daStorage;
        uint partType;
        string label;

        switch (storage)
        {
            case StorageType.Emmc:
                daStorage = DaStorage.Emmc;
                (partType, label) = lun switch
                {
                    0 => ((uint)EmmcPartitionType.User, "EMMC-USER"),
                    1 => ((uint)EmmcPartitionType.Boot1, "EMMC-BOOT1"),
                    2 => ((uint)EmmcPartitionType.Boot2, "EMMC-BOOT2"),
                    3 => ((uint)EmmcPartitionType.Rpmb, "EMMC-RPMB"),
                    4 => ((uint)EmmcPartitionType.Gp1, "EMMC-GP1"),
                    5 => ((uint)EmmcPartitionType.Gp2, "EMMC-GP2"),
                    6 => ((uint)EmmcPartitionType.Gp3, "EMMC-GP3"),
                    7 => ((uint)EmmcPartitionType.Gp4, "EMMC-GP4"),
                    _ => (0u, ""),
                };
                if (label.Length == 0) return false;
                break;

            case StorageType.Ufs:
                daStorage = DaStorage.Ufs;
                (partType, label) = lun switch
                {
                    0 => ((uint)UfsPartitionType.User, "UFS-LU0"),
                    1 => ((uint)UfsPartitionType.Boot1, "UFS-BOOT1"),
                    2 => ((uint)UfsPartitionType.Boot2, "UFS-BOOT2"),
                    3 => ((uint)UfsPartitionType.Rpmb, "UFS-RPMB"),
                    _ => (0u, ""),
                };
                if (label.Length == 0) return false;
                break;

            default:
                return false;
        }

        outTarget = new DaTarget { Storage = daStorage, PartType = partType, Label = label };
        return true;
    }
}
