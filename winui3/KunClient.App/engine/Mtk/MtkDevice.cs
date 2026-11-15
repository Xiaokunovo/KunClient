// ─────────────────────────────────────────────────────────────────────────────
//  MtkDevice —— MTK 设备发现（SetupAPI P/Invoke；无 libusb 路径）
//    · 枚举 Ports 类设备 → 读硬件 ID（自身 + 父设备）→ 过滤 VID_0E8D
//    · PID → 阶段：0x0003(Brom) / 0x2000(Preloader) / 0x2001(Da)
//    · BROM-侧精选口径与 Qt findMtkDevice 一致（Disconnected 只挑 Brom/Preloader，跳过 Da）
//    · 纯查询，无阻塞 IO
// ─────────────────────────────────────────────────────────────────────────────
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;

namespace KunClient.WinUI.Engine.Mtk;

internal static class MtkDevice
{
    [StructLayout(LayoutKind.Sequential)]
    private struct Guid
    {
        public uint Data1;
        public ushort Data2;
        public ushort Data3;
        [MarshalAs(UnmanagedType.ByValArray, SizeConst = 8)]
        public byte[] Data4;
        public Guid(uint d1, ushort d2, ushort d3, byte d40, byte d41, byte d42, byte d43, byte d44, byte d45, byte d46, byte d47)
        {
            Data1 = d1; Data2 = d2; Data3 = d3;
            Data4 = new byte[] { d40, d41, d42, d43, d44, d45, d46, d47 };
        }
    }

    private static readonly Guid kGuidPorts = new(0x4D36E978, 0xE325, 0x11CE,
        0xBF, 0xC1, 0x08, 0x00, 0x2B, 0xE1, 0x03, 0x18);

    private const int DIGCF_PRESENT = 0x00000002;
    private const int SPDRP_HARDWAREID = 0x00000001;
    private const int SPDRP_FRIENDLYNAME = 0x0000000C;
    private const int CR_SUCCESS = 0;
    private const int CM_DRP_HARDWAREID = 0x00000001;
    private const int MAX_ID_CHARS = 1024;
    private const int MAX_FRIENDLY_CHARS = 512;

    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern IntPtr SetupDiGetClassDevsW(ref Guid ClassGuid, string? Enumerator, IntPtr hwndParent, int Flags);

    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool SetupDiEnumDeviceInfo(IntPtr DeviceInfoSet, uint MemberIndex, ref SP_DEVINFO_DATA DeviceInfoData);

    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool SetupDiGetDeviceRegistryPropertyW(IntPtr DeviceInfoSet, ref SP_DEVINFO_DATA DeviceInfoData, int Property, out uint PropertyRegDataType, byte[] PropertyBuffer, int PropertyBufferSize, out uint RequiredSize);

    [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern bool SetupDiDestroyDeviceInfoList(IntPtr DeviceInfoSet);

    [DllImport("cfgmgr32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern int CM_Get_Parent(out uint pdnDevInst, uint dnDevInst, int ulFlags);

    [DllImport("cfgmgr32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern int CM_Get_DevNode_Registry_PropertyW(uint dnDevInst, int ulProperty, IntPtr pulRegDataType, byte[] Buffer, ref uint pulLength, int ulFlags);

    [DllImport("cfgmgr32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    private static extern int CM_Get_Device_IDW(uint dnDevInst, char[] buffer, uint bufferLen, int ulFlags);

    [StructLayout(LayoutKind.Sequential)]
    private struct SP_DEVINFO_DATA
    {
        public uint cbSize;
        public Guid ClassGuid;
        public uint DevInst;
        public IntPtr Reserved;
    }

    public sealed record MtkUsbDevice(DeviceStage Stage, ushort Vid, ushort Pid, string ComPort, string DevicePath);

    private static readonly Regex ComRe = new(@"\bCOM\d+\b", RegexOptions.IgnoreCase);

    private static string ComPortFromFriendlyName(string friendly)
    {
        Match m = ComRe.Match(friendly);
        return m.Success ? m.Value.ToUpperInvariant() : "";
    }

    private static DeviceStage StageFromPid(ushort pid) => pid switch
    {
        MtkConst.PidBrom => DeviceStage.Brom,
        MtkConst.PidPreloader => DeviceStage.Preloader,
        MtkConst.PidDa => DeviceStage.Da,
        _ => DeviceStage.Disconnected,
    };

    /// <summary>读设备实例的硬件 ID（REG_MULTI_SZ 解码为 UTF-16 字节流）。</summary>
    private static byte[]? ReadHardwareIds(IntPtr infoSet, ref SP_DEVINFO_DATA devInfo)
    {
        var buffer = new byte[MAX_ID_CHARS * 2];
        bool ok = SetupDiGetDeviceRegistryPropertyW(infoSet, ref devInfo, SPDRP_HARDWAREID,
            out _, buffer, buffer.Length, out uint requiredSize);
        return ok && requiredSize >= 2 ? buffer : null;
    }

    private static string? DecodeMultiSz(byte[] buffer)
    {
        try { return Encoding.Unicode.GetString(buffer).TrimEnd('\0'); }
        catch { return null; }
    }

    private static bool FindVidPid(byte[]? buffer, out ushort vid, out ushort pid)
    {
        vid = pid = 0;
        if (buffer is null) return false;
        string? text = DecodeMultiSz(buffer)?.ToUpperInvariant();
        if (text is null) return false;

        int idx = text.IndexOf("VID_0E8D&PID_", StringComparison.Ordinal);
        if (idx < 0) return false;
        vid = MtkConst.VidMtk;

        string hex = text.Substring(idx + 13, 4);
        pid = ushort.TryParse(hex, System.Globalization.NumberStyles.HexNumber, null, out ushort p) ? p : (ushort)0;
        return true;
    }

    public static List<MtkUsbDevice> ScanDevices()
    {
        var result = new List<MtkUsbDevice>();
        var guid = kGuidPorts;
        IntPtr infoSet = SetupDiGetClassDevsW(ref guid, null, IntPtr.Zero, DIGCF_PRESENT);
        if (infoSet == IntPtr.Zero || infoSet == (IntPtr)(-1)) return result;

        try
        {
            var devInfo = new SP_DEVINFO_DATA { cbSize = (uint)Marshal.SizeOf<SP_DEVINFO_DATA>() };
            for (uint index = 0; SetupDiEnumDeviceInfo(infoSet, index, ref devInfo); index++)
            {
                // 口设备自身的硬件 ID（有的驱动直接写 USB 硬件 ID）
                if (!FindVidPid(ReadHardwareIds(infoSet, ref devInfo), out ushort vid, out ushort pid))
                {
                    // 查父设备（usbser 端口的父就是 USB 设备本身）
                    int rc = CM_Get_Parent(out uint parent, devInfo.DevInst, 0);
                    if (rc != CR_SUCCESS) continue;
                    var parentIds = new byte[MAX_ID_CHARS * 2];
                    uint length = (uint)parentIds.Length;   // cfgmgr32 的长度单位是字节
                    rc = CM_Get_DevNode_Registry_PropertyW(parent, CM_DRP_HARDWAREID, IntPtr.Zero, parentIds, ref length, 0);
                    if (rc != CR_SUCCESS || length < 2) continue;
                    if (!FindVidPid(parentIds, out vid, out pid)) continue;
                }

                DeviceStage stage = StageFromPid(pid);
                if (stage == DeviceStage.Disconnected) continue;

                string comPort = "";
                var friendlyBytes = new byte[MAX_FRIENDLY_CHARS * 2];
                if (SetupDiGetDeviceRegistryPropertyW(infoSet, ref devInfo, SPDRP_FRIENDLYNAME,
                        out _, friendlyBytes, friendlyBytes.Length, out _))
                {
                    string name = Encoding.Unicode.GetString(friendlyBytes).TrimEnd('\0');
                    comPort = ComPortFromFriendlyName(name);
                }

                var instanceId = new char[MAX_FRIENDLY_CHARS];
                if (CM_Get_Device_IDW(devInfo.DevInst, instanceId, (uint)MAX_FRIENDLY_CHARS, 0) == CR_SUCCESS)
                {
                    string devicePath = new string(instanceId).TrimEnd('\0');
                    result.Add(new MtkUsbDevice(stage, vid, pid, comPort, devicePath));
                }
                else
                {
                    result.Add(new MtkUsbDevice(stage, vid, pid, comPort, ""));
                }
            }
        }
        finally
        {
            SetupDiDestroyDeviceInfoList(infoSet);
        }

        return result;
    }

    /// <summary>按 atLeast 挑一个设备。Disconnected ⇒ 只挑 BROM 侧（Brom > Preloader > 跳过 Da）。</summary>
    public static bool FindDevice(DeviceStage atLeast, out MtkUsbDevice? outDevice)
    {
        outDevice = null;
        List<MtkUsbDevice> devices = ScanDevices();

        bool wantBromSide = atLeast == DeviceStage.Disconnected;
        static int Rank(DeviceStage stage, bool bromSide) => stage switch
        {
            DeviceStage.Brom => bromSide ? 2 : 0,
            DeviceStage.Preloader => bromSide ? 1 : 1,
            DeviceStage.Da => bromSide ? 0 : 2,
            _ => 0,
        };

        MtkUsbDevice? best = null;
        foreach (MtkUsbDevice device in devices)
        {
            if (wantBromSide)
            {
                if (device.Stage != DeviceStage.Brom && device.Stage != DeviceStage.Preloader) continue;
            }
            else if ((int)device.Stage < (int)atLeast) continue;

            if (best is null) { best = device; continue; }

            bool hasPort = device.ComPort.Length > 0;
            bool bestHasPort = best.ComPort.Length > 0;
            if (hasPort != bestHasPort)
            {
                if (hasPort) best = device;
                continue;
            }
            if (Rank(device.Stage, wantBromSide) > Rank(best.Stage, wantBromSide)) best = device;
        }

        outDevice = best;
        return best is not null;
    }
}
