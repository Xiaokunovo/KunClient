// ─────────────────────────────────────────────────────────────────────────────
//  MtkXflash —— DA2 的 XFlash 协议会话（DA 起来之后的全部存储操作；对齐 Qt MtkXflash.{h,cpp}）
//    · 包格式：12 字节包头 <III(magic=0xFEEEEEEF / datatype / length)> + payload；命令 u32 小端
//    · 典型时序：JUMP_DA → 设备发 1 字节 0xC0 → syncDa → setupEnv → setupHwInit
//      → xread 等 <I SYNC_SIGNAL> → getConnectionAgent →（agent == "brom"）sendEmi
//      → bootTo(DA2) → 之后读写
//    · 帧边界失步毒化会话（不可继续）；"DA 干净拒绝"（完整回非 0 status）不毒化
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;

namespace KunClient.WinUI.Engine.Mtk;

internal sealed class XflashSession
{
    private const int FrameTimeoutMs = 5000;
    private const int DataTimeoutMs = 30_000;
    private const int ParamChunk = MtkConst.XflashParamChunk;
    private const int MaxContinueRounds = 4096;
    private const uint MaxPacket = 64u * 1024u * 1024u;

    private readonly ITransport _tp;
    private readonly Action<string, string> _log;       // (level, message)
    private readonly Func<bool>? _cancel;
    private readonly Action<long, long>? _progress;     // (done, total)

    public XflashSession(ITransport transport, Action<string, string> log,
        Func<bool>? cancel = null, Action<long, long>? progress = null)
    {
        _tp = transport;
        _log = log;
        _cancel = cancel;
        _progress = progress;
    }

    public bool IsOpen => _tp.IsOpen;
    public const long FrameError = -1;

    // 内部状态："usable" 为 false 表示帧边界已不可信（任何命令不再发出）
    private bool _usable = true;
    private uint _writePacket = MtkConst.BromFallbackMaxPacket;
    private uint _readPacket = MtkConst.XflashMaxPacketFallback;

    public uint WritePacketSize => _writePacket;
    public uint ReadPacketSize => _readPacket;

    /// <summary>存储传输失败后帧边界不再可信；必须销毁会话再连接。</summary>
    public bool IsUsable => _usable;

    private void Log(string level, string message) => _log(level, message);

    private bool Cancelled => _cancel?.Invoke() == true;

    private bool ValidStorageRange(ulong addr, ulong size, out string? error)
    {
        error = null;
        if (size == 0 || addr % 512 != 0 || size % 512 != 0 || addr + size < addr)
        {
            error = "存储范围无效：长度为零、未按 512 对齐或地址/长度溢出";
            return false;
        }
        return true;
    }

    private sealed class StorageTransferGuard : IDisposable
    {
        private readonly XflashSession _session;
        private bool _complete;
        public StorageTransferGuard(XflashSession session) { _session = session; }
        public void MarkComplete() { _complete = true; }
        public void Dispose() { if (!_complete) _session._usable = false; }
    }

    private static byte[] LeU32(ulong value) =>
        new[] { (byte)value, (byte)(value >> 8), (byte)(value >> 16), (byte)(value >> 24),
                (byte)(value >> 32), (byte)(value >> 40), (byte)(value >> 48), (byte)(value >> 56) };

    private static byte[] Le32(uint value) =>
        new[] { (byte)value, (byte)(value >> 8), (byte)(value >> 16), (byte)(value >> 24) };

    public static uint RdLe32(byte[] p, int offset) =>
        (uint)(p[offset] | (p[offset + 1] << 8) | (p[offset + 2] << 16) | (p[offset + 3] << 24));

    private static uint RdBe16(byte[] p, int offset) => (ushort)((p[offset] << 8) | p[offset + 1]);

    private static byte[] StorageParam(DaStorage storage, uint partType, ulong addr, ulong size)
    {
        // pack("<IIQQ", storage, parttype, addr, size) + NandExtension 全零 = 56 字节
        byte[] param = new byte[56];
        Array.Copy(Le32((uint)storage), 0, param, 0, 4);
        Array.Copy(Le32(partType), 0, param, 4, 4);
        Array.Copy(LeU32(addr), 0, param, 8, 8);
        Array.Copy(LeU32(size), 0, param, 16, 8);
        return param;
    }

    // ── 帧原语 ──────────────────────────────────────────────────

    public bool XSend(XCmd cmd, XDataType type, byte[] payload)
    {
        if (!_usable || Cancelled || !_tp.IsOpen) return false;

        // cmd 自身即 payload（4 字节小端），不是「空负载」
        byte[] body = payload.Length == 0 ? Le32((uint)cmd) : payload;
        if ((ulong)body.Length > MaxPacket) return false;

        byte[] header = new byte[12];
        Array.Copy(Le32(MtkConst.XflashMagic), 0, header, 0, 4);
        Array.Copy(Le32((uint)type), 0, header, 4, 4);
        Array.Copy(Le32((uint)body.Length), 0, header, 8, 4);
        return _tp.Write(header) && _tp.Write(body);
    }

    public bool XSend(XCmd cmd) => XSend(cmd, XDataType.ProtocolFlow, Array.Empty<byte>());

    public byte[] XRead(int timeoutMs, out bool ok)
    {
        ok = false;
        if (!_usable || Cancelled || !_tp.IsOpen) return Array.Empty<byte>();

        byte[] header = _tp.ReadExact(12, timeoutMs);
        if (header.Length != 12) return Array.Empty<byte>();
        if (RdLe32(header, 0) != MtkConst.XflashMagic)
        {
            Log("error", $"xread：包头 magic 不对（0x{RdLe32(header, 0):X8}）");
            return Array.Empty<byte>();
        }
        uint length = RdLe32(header, 8);
        if (length > MaxPacket)
        {
            Log("error", $"xread：包长异常（{length}）");
            return Array.Empty<byte>();
        }
        byte[] payload = Array.Empty<byte>();
        if (length > 0)
        {
            payload = _tp.ReadExact((int)length, timeoutMs);
            if (payload.Length != (int)length)
            {
                Log("error", $"xread：数据不足（{payload.Length}/{length}）");
                return Array.Empty<byte>();
            }
        }
        ok = true;
        return payload;
    }

    public long Status(int timeoutMs)
    {
        if (!_usable || Cancelled || !_tp.IsOpen) return FrameError;

        byte[] header = _tp.ReadExact(12, timeoutMs);
        if (header.Length != 12) return FrameError;
        if (RdLe32(header, 0) != MtkConst.XflashMagic)
        {
            Log("error", $"status：包头 magic 不对（0x{RdLe32(header, 0):X8}）");
            return FrameError;
        }
        uint length = RdLe32(header, 8);
        if (length != 2 && (length < 4 || length > 64u * 1024u || length % 4 != 0))
            return FrameError;

        byte[] payload = _tp.ReadExact((int)length, timeoutMs);
        if (payload.Length != (int)length) return FrameError;

        if (length == 2)
        {
            ushort value = (ushort)(payload[0] | (payload[1] << 8));
            return value == 0 ? 0 : value;
        }
        uint v = RdLe32(payload, 0);
        if (v == 0 || v == MtkConst.XflashMagic) return 0;
        return v;
    }

    public string StatusText(long status)
    {
        if (status == FrameError) return "帧错误（包头/长度不对）";
        uint value = unchecked((uint)status);
        uint severity = value >> 30;
        uint domain = (value >> 16) & 0xFF;
        uint code = value & 0xFFFF;
        string sevName = severity switch { 0 => "Success", 1 => "Info", 2 => "Warning", _ => "Error" };
        return $"{sevName}（0x{value:X8}：severity={severity} domain={domain} code=0x{code:X4}）";
    }

    /// <summary>send_param：每块 0x200 分块写；末尾读一次状态。cleanlyRejected 表示 DA 完整回了一个非 0 status（帧边界完好，可恢复）。</summary>
    public bool SendParam(IReadOnlyList<byte[]> params_, out bool cleanlyRejected)
    {
        cleanlyRejected = false;
        if (!_usable || Cancelled || !_tp.IsOpen) return false;

        foreach (byte[] param in params_)
        {
            if (Cancelled || (ulong)param.Length > MaxPacket) return false;

            byte[] header = new byte[12];
            Array.Copy(Le32(MtkConst.XflashMagic), 0, header, 0, 4);
            Array.Copy(Le32((uint)XDataType.ProtocolFlow), 0, header, 4, 4);
            Array.Copy(Le32((uint)param.Length), 0, header, 8, 4);
            if (!_tp.Write(header)) return false;

            for (int pos = 0; pos < param.Length;)
            {
                if (Cancelled) return false;
                int size = Math.Min(ParamChunk, param.Length - pos);
                if (!_tp.Write(param[pos..(pos + size)])) return false;
                pos += size;
            }
        }

        long st = Status(FrameTimeoutMs);
        if (st == 0) return true;
        if ((uint)st == 0xC0040050u)
        {
            Log("warning", "send_param 返回 0xC0040050（按参考实现视为可接受）");
            return true;
        }
        cleanlyRejected = true;   // DA 完整回了一个状态包再拒绝 — 帧边界没坏
        Log("error", $"send_param 失败：{StatusText(st)}");
        return false;
    }

    public bool SendParam(byte[] param, out bool cleanlyRejected) =>
        SendParam(new[] { param }, out cleanlyRejected);

    public bool SendParam(IReadOnlyList<byte[]> params_) =>
        SendParam(params_, out _);

    private bool SendData(byte[] data)
    {
        if (!_usable || Cancelled || !_tp.IsOpen || (ulong)data.Length > MaxPacket) return false;

        byte[] header = new byte[12];
        Array.Copy(Le32(MtkConst.XflashMagic), 0, header, 0, 4);
        Array.Copy(Le32((uint)XDataType.ProtocolFlow), 0, header, 4, 4);
        Array.Copy(Le32((uint)data.Length), 0, header, 8, 4);
        if (!_tp.Write(header)) return false;

        int maxPacket = Math.Max(1, _tp.MaxWritePacket);
        for (int pos = 0; pos < data.Length;)
        {
            if (Cancelled) return false;
            int size = Math.Min(maxPacket, data.Length - pos);
            if (!_tp.Write(data[pos..(pos + size)])) return false;
            pos += size;
        }

        long st = Status(FrameTimeoutMs);
        if (st != 0)
        {
            Log("error", $"send_data 失败：{StatusText(st)}");
            return false;
        }
        return true;
    }

    public bool SendDataPublic(byte[] data) => SendData(data);

    public bool Ack()
    {
        // ack = 一包 length=4、内容为 0 的 PROTOCAL_FLOW；随后读一次状态
        if (!SendFlowPacket(Le32(0), FrameTimeoutMs)) return false;
        return Status(FrameTimeoutMs) == 0;
    }

    public bool SendFlowPacket(byte[] payload, int timeoutMs)
    {
        if (!_usable || Cancelled || !_tp.IsOpen || (ulong)payload.Length > MaxPacket) return false;
        byte[] header = new byte[12];
        Array.Copy(Le32(MtkConst.XflashMagic), 0, header, 0, 4);
        Array.Copy(Le32((uint)XDataType.ProtocolFlow), 0, header, 4, 4);
        Array.Copy(Le32((uint)payload.Length), 0, header, 8, 4);
        if (!_tp.Write(header)) return false;
        return payload.Length == 0 || _tp.Write(payload);
    }

    public bool SendDevCtrl(XCmd cmd, byte[]? param, out byte[]? outData)
    {
        outData = null;
        if (!XSend(XCmd.DeviceCtrl)) return false;
        long s1 = Status(FrameTimeoutMs);
        if (s1 != 0)
        {
            if ((uint)s1 != 0xC0010004u) Log("error", $"DEVICE_CTRL 失败：{StatusText(s1)}");
            return false;
        }
        if (!XSend(cmd)) return false;
        long s2 = Status(FrameTimeoutMs);
        if (s2 != 0)
        {
            if ((uint)s2 != 0xC0010004u)
                Log("error", $"设备控制 0x{(uint)cmd:X6} 失败：{StatusText(s2)}");
            return false;
        }
        if (param is null || param.Length == 0)
        {
            byte[] data = XRead(FrameTimeoutMs, out bool ok);
            if (!ok) return false;
            outData = data;
            return true;
        }
        return SendParam(param, out _);
    }

    public bool SendDevCtrl(XCmd cmd, byte[]? param = null) =>
        SendDevCtrl(cmd, param, out _);

    public bool SendDevCtrl(XCmd cmd, out byte[] data) =>
        SendDevCtrl(cmd, null, out data);

    // ── DA2 初始化 ──────────────────────────────────────────────

    public bool WaitDaReady(out string? error)
    {
        error = null;
        if (!_tp.IsOpen) { error = "DA 口未打开"; return false; }

        const int kMaxReads = 40;   // DA1 起来后先发 1 字节 0xC0；顺带吐串口日志则跳过并记录
        for (int i = 0; i < kMaxReads; i++)
        {
            if (Cancelled) { error = "已取消"; return false; }
            byte[] one = _tp.ReadExact(1, 250);
            if (one.Length == 0) continue;
            if (one[0] == MtkConst.DaReadyByte)
            {
                Log("success", "DA 已就绪（收到 0xC0）");
                return true;
            }
            Log("info", $"DA 口杂散字节 0x{one[0]:X2}（已跳过）");
        }
        error = "等待 DA 就绪超时（未收到 0xC0）";
        return false;
    }

    public bool SyncDa(out string? error)
    {
        error = null;
        // 参考实现 Sync：发一包流式包，payload = leU32(0x434E5953)（SYNC）
        if (!SendFlowPacket(Le32(MtkConst.XflashSyncSignal), FrameTimeoutMs))
        {
            error = "发送 SYNC 失败";
            return false;
        }
        return true;
    }

    public bool SetupEnv(out string? error)
    {
        error = null;
        if (!XSend(XCmd.SetupEnvironment)) { error = "SETUP_ENVIRONMENT 发送失败"; return false; }
        // <IIIII: log_level=2 / log_channel=2(USB) / system_os=1(LINUX) / ufs=0 / 0>
        byte[] param = new byte[20];
        Array.Copy(Le32(2), 0, param, 0, 4);
        Array.Copy(Le32(2), 0, param, 4, 4);
        Array.Copy(Le32(1), 0, param, 8, 4);
        if (!SendParam(param, out _)) { error = "SETUP_ENVIRONMENT 参数被拒"; return false; }
        return true;
    }

    public bool SetupHwInit(out string? error)
    {
        error = null;
        if (!XSend(XCmd.SetupHwInitParams)) { error = "SETUP_HW_INIT_PARAMS 发送失败"; return false; }
        if (!SendParam(Le32(0), out _)) { error = "SETUP_HW_INIT_PARAMS 参数被拒"; return false; }
        return true;
    }

    public bool HandshakeStage2(out string? error)
    {
        error = null;
        if (!SyncDa(out error)) return false;
        if (!SetupEnv(out error)) return false;
        if (!SetupHwInit(out error)) return false;

        byte[] res = XRead(FrameTimeoutMs, out bool ok);
        if (!ok || res.Length != 4)
        {
            error = "DA2 未回 SYNC 数据";
            return false;
        }
        if (RdLe32(res, 0) != MtkConst.XflashSyncSignal)
        {
            error = $"DA2 SYNC 值不符（0x{RdLe32(res, 0):X8}）";
            return false;
        }
        Log("success", "DA2 会话已建立（SYNC 0x434E5953）");
        RefreshPacketSize();
        return true;
    }

    // ── 信息查询 ────────────────────────────────────────────────

    public bool GetConnectionAgent(out string? agent, out string? error)
    {
        agent = null;
        error = null;
        byte[] data;
        if (!SendDevCtrl(XCmd.GetConnectionAgent, null, out data))
        {
            error = "GET_CONNECTION_AGENT 失败";
            return false;
        }
        if (Status(FrameTimeoutMs) != 0)
        {
            error = "GET_CONNECTION_AGENT 状态非 0";
            return false;
        }
        agent = System.Text.Encoding.Latin1.GetString(data).Trim();
        return true;
    }

    public bool GetDaVersion(out string? version, out string? error)
    {
        version = null;
        error = null;
        byte[] data;
        if (!SendDevCtrl(XCmd.GetDaVersion, null, out data))
        {
            error = "GET_DA_VERSION 失败";
            return false;
        }
        if (Status(FrameTimeoutMs) != 0)
        {
            error = "GET_DA_VERSION 状态非 0";
            return false;
        }
        version = System.Text.Encoding.Latin1.GetString(data).Trim();
        return true;
    }

    public bool GetPacketLength(out uint writeLen, out uint readLen, out string? error)
    {
        writeLen = readLen = 0;
        error = null;
        byte[] data;
        if (!SendDevCtrl(XCmd.GetPacketLength, null, out data))
        {
            error = "GET_PACKET_LENGTH 失败";
            return false;
        }
        if (Status(FrameTimeoutMs) != 0)
        {
            error = "GET_PACKET_LENGTH 状态非 0";
            return false;
        }
        if (data.Length < 8)
        {
            error = $"GET_PACKET_LENGTH 应答过短（{data.Length}）";
            return false;
        }
        writeLen = RdLe32(data, 0);
        readLen = RdLe32(data, 4);
        return true;
    }

    /// <summary>供上层复用：写入前先问一次最优包长。</summary>
    public void RefreshPacketSize()
    {
        if (GetPacketLength(out uint w, out uint r, out _))
        {
            if (w >= 512) _writePacket = (Math.Min(w, MaxPacket) / 512) * 512;
            if (r >= 512) _readPacket = (Math.Min(r, MaxPacket) / 512) * 512;
            Log("info", $"DA 最优包长：写 {_writePacket} B / 读 {_readPacket} B");
        }
        else
        {
            Log("warning", $"未能取得 DA 包长，回退到写 {_writePacket} B / 读 {_readPacket} B");
        }
    }

    public bool SetChecksumLevel(uint level, out string? error)
    {
        error = null;
        if (!SendDevCtrl(XCmd.SetChecksumLevel, Le32(level)))
        {
            error = "SET_CHECKSUM_LEVEL 失败";
            return false;
        }
        return true;
    }

    public bool SetResetKey(uint key, out string? error)
    {
        error = null;
        if (!SendDevCtrl(XCmd.SetResetKey, Le32(key)))
        {
            error = "SET_RESET_KEY 失败";
            return false;
        }
        return true;
    }

    public bool SlaEnabledStatus(out bool enabled, out string? error)
    {
        enabled = false;
        error = null;
        byte[] data;
        if (!SendDevCtrl(XCmd.SlaEnabledStatus, null, out data))
        {
            error = "SLA_ENABLED_STATUS 失败";
            return false;
        }
        if (Status(FrameTimeoutMs) != 0)
        {
            error = "SLA_ENABLED_STATUS 状态非 0";
            return false;
        }
        uint value = 0;
        for (int i = 0; i < data.Length; i++) value |= (uint)data[i] << (8 * i);   // little-endian 聚合
        enabled = value != 0;
        return true;
    }

    public bool GetChipId(out ushort hwCode, out ushort hwSubCode, out ushort hwVersion, out string? error)
    {
        hwCode = hwSubCode = hwVersion = 0;
        error = null;
        byte[] data;
        if (!SendDevCtrl(XCmd.GetChipId, null, out data))
        {
            error = "GET_CHIP_ID 失败";
            return false;
        }
        if (Status(FrameTimeoutMs) != 0)
        {
            error = "GET_CHIP_ID 状态非 0";
            return false;
        }
        if (data.Length < 10)
        {
            error = $"GET_CHIP_ID 应答过短（{data.Length}）";
            return false;
        }
        hwCode = (ushort)(data[0] | (data[1] << 8));
        hwSubCode = (ushort)(data[2] | (data[3] << 8));
        hwVersion = (ushort)(data[4] | (data[5] << 8));
        return true;
    }

    /// <summary>探测设备的存储类型：先问 UFS，再问 eMMC。只发查询命令，不做任何读写。</summary>
    public bool ProbeStorageType(out StorageType outType, out string? error)
    {
        outType = StorageType.None;
        error = null;
        if (!_usable || !_tp.IsOpen) { error = "DA 会话未打开或已失效"; return false; }
        if (Cancelled) { error = "已取消"; return false; }

        if (QueryDevCtrlQuiet(XCmd.GetUfsInfo, out string? ufsError))
        {
            outType = StorageType.Ufs;
            Log("info", "设备存储类型探测：UFS");
            return true;
        }
        if (Cancelled) { error = "已取消"; return false; }
        if (QueryDevCtrlQuiet(XCmd.GetEmmcInfo, out string? emmcError))
        {
            outType = StorageType.Emmc;
            Log("info", "设备存储类型探测：eMMC");
            return true;
        }
        error = $"{ufsError}；{emmcError}";
        return false;
    }

    private bool QueryDevCtrlQuiet(XCmd cmd, out string? error)
    {
        // 完整消费应答（含数据包）——少读任何一帧都会让后续帧错位
        error = null;
        string name = cmd == XCmd.GetUfsInfo ? "GET_UFS_INFO" : "GET_EMMC_INFO";

        if (!XSend(XCmd.DeviceCtrl)) { error = $"{name}：DEVICE_CTRL 发送失败"; return false; }
        if (Status(FrameTimeoutMs) != 0) { error = $"{name}：DEVICE_CTRL 状态非 0"; return false; }
        if (!XSend(cmd)) { error = $"{name}：命令发送失败"; return false; }
        if (Status(FrameTimeoutMs) != 0) { error = $"{name}：命令被拒（该 DA 未实现）"; return false; }
        XRead(FrameTimeoutMs, out bool readOk);   // 内容用不上，但必须吃掉
        if (!readOk) { error = $"{name}：应答数据包读取失败"; return false; }
        if (Status(FrameTimeoutMs) != 0) { error = $"{name}：收尾状态非 0"; return false; }
        return true;
    }

    // ── 存储操作 ────────────────────────────────────────────────

    public bool SendEmi(byte[] emi, out string? error)
    {
        error = null;
        if (!XSend(XCmd.InitExtRam)) { error = "INIT_EXT_RAM 发送失败"; return false; }
        if (Status(FrameTimeoutMs) != 0) { error = "INIT_EXT_RAM 状态非 0"; return false; }
        Thread.Sleep(10);

        if (!SendFlowPacket(Le32((uint)emi.Length), FrameTimeoutMs)) { error = "EMI 长度发送失败"; return false; }
        if (!SendParam(emi, out _)) { error = "EMI 数据被拒（DRAM 初始化失败）"; return false; }
        Log("success", "DRAM 参数（EMI）已被设备接受");
        return true;
    }

    public bool BootTo(uint addr, byte[] data, int settleMs, out string? error)
    {
        error = null;
        if (!XSend(XCmd.BootTo)) { error = "BOOT_TO 发送失败"; return false; }
        long s1 = Status(FrameTimeoutMs);
        if (s1 != 0) { error = $"BOOT_TO 被拒：{StatusText(s1)}"; return false; }

        // param = <QQ addr, len>
        byte[] param = new byte[16];
        Array.Copy(LeU32(addr), 0, param, 0, 8);
        Array.Copy(LeU32((ulong)data.Length), 0, param, 8, 8);

        byte[] header = new byte[12];
        Array.Copy(Le32(MtkConst.XflashMagic), 0, header, 0, 4);
        Array.Copy(Le32((uint)XDataType.ProtocolFlow), 0, header, 4, 4);
        Array.Copy(Le32((uint)param.Length), 0, header, 8, 4);
        if (!_tp.Write(header) || !_tp.Write(param)) { error = "BOOT_TO 参数发送失败"; return false; }
        if (!SendData(data)) { error = "BOOT_TO 镜像发送失败"; return false; }

        if (settleMs > 0)
        {
            const int step = 100;
            for (int waited = 0; waited < settleMs; waited += step)
            {
                if (Cancelled) { error = "已取消"; return false; }
                Thread.Sleep(step);
            }
        }

        long s2 = Status(FrameTimeoutMs);
        if (s2 == 0 || (uint)s2 == MtkConst.XflashSyncSignal)
        {
            Log("success", $"DA2 引导成功（0x{addr:X8}）");
            return true;
        }
        error = $"DA2 引导失败：{StatusText(s2)}（addr=0x{addr:X8}）";
        return false;
    }

    public bool WriteData(ulong addr, DaStorage storage, uint partType, byte[] data, out string? error)
    {
        using var source = new MemoryStream(data, writable: false);
        return WriteFromDevice(addr, (ulong)data.Length, storage, partType, source, out error);
    }

    public bool WriteFromDevice(ulong addr, ulong size, DaStorage storage, uint partType, Stream source, out string? error)
    {
        error = null;
        if (!_usable || !_tp.IsOpen) { error = "DA 会话未打开或已失效，请重新连接"; return false; }
        if (Cancelled) { error = "已取消"; return false; }
        if (!source.CanRead || size > (ulong)long.MaxValue - 511)
        {
            error = "源设备不可读或镜像长度溢出";
            return false;
        }
        ulong total = (size + 511) & ~511UL;
        if (!ValidStorageRange(addr, total, out error)) return false;

        using var transfer = new StorageTransferGuard(this);

        if (!XSend(XCmd.WriteData)) { error = "WRITE_DATA 发送失败"; return false; }
        long s1 = Status(FrameTimeoutMs);
        if (s1 != 0) { error = $"WRITE_DATA 被拒：{StatusText(s1)}"; return false; }
        if (!SendParam(StorageParam(storage, partType, addr, total), out _)) { error = "WRITE_DATA 参数被拒"; return false; }

        int packet = (int)Math.Clamp(_writePacket, 512u, MaxPacket) / 512 * 512;
        for (ulong pos = 0; pos < total;)
        {
            if (Cancelled) { error = "已取消"; return false; }
            int chunkSize = (int)Math.Min((ulong)packet, total - pos);
            int sourceSize = (int)Math.Min((ulong)chunkSize, size - Math.Min(pos, size));
            byte[] chunk = new byte[chunkSize];
            int received = 0;
            while (received < sourceSize)
            {
                if (Cancelled) { error = "已取消"; return false; }
                int n = source.Read(chunk, received, sourceSize - received);
                if (n <= 0 || n > sourceSize - received) { error = "源镜像读取不足或失败"; return false; }
                received += n;
            }

            ushort checksum = 0;   // XFlash：数据块的 16 位加法和
            foreach (byte b in chunk) checksum = (ushort)((checksum + b) & 0xFFFF);

            if (!SendParam(new[] { Le32(0), Le32((uint)checksum), chunk }, out _))
            {
                error = $"写入 0x{addr + pos:X} 处失败";
                return false;
            }
            pos += (ulong)chunkSize;
            _progress?.Invoke((long)pos, (long)total);
        }

        long s2 = Status(FrameTimeoutMs);
        if (s2 != 0) { error = $"写入收尾状态异常：{StatusText(s2)}"; return false; }
        if (!SendDevCtrl(XCmd.CcOptionalDownloadAct, null) || Cancelled)   // 设备侧下载动作收尾（保活）
        {
            error = Cancelled ? "已取消" : "写入下载动作收尾失败";
            return false;
        }
        transfer.MarkComplete();
        return true;
    }

    public bool ReadData(ulong addr, ulong size, DaStorage storage, uint partType, out byte[] outData, out string? error)
    {
        outData = Array.Empty<byte>();
        using var destination = new MemoryStream();
        if (!ReadToDevice(addr, size, storage, partType, destination, out error)) return false;
        outData = destination.ToArray();
        return true;
    }

    public bool ReadToDevice(ulong addr, ulong size, DaStorage storage, uint partType, Stream destination, out string? error)
    {
        error = null;
        if (!_usable || !_tp.IsOpen) { error = "DA 会话未打开或已失效，请重新连接"; return false; }
        if (Cancelled) { error = "已取消"; return false; }
        if (!destination.CanWrite) { error = "读回目标不可写"; return false; }
        if (!ValidStorageRange(addr, size, out error)) return false;

        using var transfer = new StorageTransferGuard(this);

        // 帧边界安全策略：DA **干净拒绝**（完整应答一个非 0 status）不毒化会话
        bool cleanReject() { transfer.MarkComplete(); return false; }

        if (!XSend(XCmd.ReadData)) { error = "READ_DATA 发送失败"; return false; }
        long s1 = Status(FrameTimeoutMs);
        if (s1 != 0) { error = $"READ_DATA 被拒：{StatusText(s1)}"; return cleanReject(); }
        if (!SendParam(StorageParam(storage, partType, addr, size), out bool paramRejectedCleanly))
        {
            error = "READ_DATA 参数被拒";
            return paramRejectedCleanly ? cleanReject() : false;
        }
        long s2 = Status(FrameTimeoutMs);
        if (s2 != 0) { error = $"READ_DATA 就绪状态异常：{StatusText(s2)}"; return cleanReject(); }

        uint packet = Math.Clamp(_readPacket, 512u, MaxPacket);
        ulong remaining = size;

        while (remaining > 0)
        {
            if (Cancelled) { error = "已取消"; return false; }

            byte[] header = _tp.ReadExact(12, FrameTimeoutMs);
            if (header.Length != 12) { error = "读回数据包头超时"; return false; }
            if (RdLe32(header, 0) != MtkConst.XflashMagic) { error = $"读回数据包 magic 不对（0x{RdLe32(header, 0):X8}）"; return false; }
            uint payloadLen = RdLe32(header, 8);
            if (payloadLen <= 4 || payloadLen > MaxPacket || payloadLen > remaining)
            {
                error = $"读回包长度异常或提前结束（{payloadLen}，尚需 {remaining}）";
                return false;
            }

            uint received = 0;
            while (received < payloadLen)
            {
                if (Cancelled) { error = "已取消"; return false; }
                uint want = (uint)Math.Min(packet, payloadLen - received);
                byte[] part = _tp.ReadExact((int)want, DataTimeoutMs);
                if (part.Length != (int)want) { error = $"读回数据不完整（{part.Length}/{want}）"; return false; }
                destination.Write(part, 0, (int)want);
                received += want;
                remaining -= want;
                _progress?.Invoke((long)(size - remaining), (long)size);
            }

            if (!SendFlowPacket(Le32(0), FrameTimeoutMs)) { error = "读回确认发送失败"; return false; }
        }

        if (Cancelled) { error = "已取消"; return false; }
        byte[] tailHeader = _tp.ReadExact(12, FrameTimeoutMs);
        if (tailHeader.Length != 12 || RdLe32(tailHeader, 0) != MtkConst.XflashMagic) { error = "读取收尾状态包头丢失或无效"; return false; }
        uint tailLen = RdLe32(tailHeader, 8);
        if (tailLen != 2 && tailLen != 4) { error = $"读取收尾状态长度异常（{tailLen}）"; return false; }
        byte[] tail = _tp.ReadExact((int)tailLen, FrameTimeoutMs);
        if (tail.Length != (int)tailLen) { error = "读取收尾状态不完整或非 0"; return false; }
        uint tailValue = tailLen == 2 ? (uint)(tail[0] | (tail[1] << 8)) : RdLe32(tail, 0);
        if (tailValue != 0) { error = "读取收尾状态不完整或非 0"; return false; }

        transfer.MarkComplete();
        return true;
    }

    public bool Format(ulong addr, ulong size, DaStorage storage, uint partType, out string? error)
    {
        error = null;
        if (!_usable || !_tp.IsOpen) { error = "DA 会话未打开或已失效，请重新连接"; return false; }
        if (Cancelled) { error = "已取消"; return false; }
        if (!ValidStorageRange(addr, size, out error)) return false;

        using var transfer = new StorageTransferGuard(this);
        if (!XSend(XCmd.Format)) { error = "FORMAT 发送失败"; return false; }
        long st = Status(FrameTimeoutMs);
        if (st != 0) { error = $"FORMAT 被拒：{StatusText(st)}"; return false; }
        if (!SendParam(StorageParam(storage, partType, addr, size), out _)) { error = "FORMAT 参数被拒"; return false; }

        st = Status(FrameTimeoutMs);
        int rounds = 0;
        while ((uint)st == MtkConst.XflashStatusContinue && rounds < MaxContinueRounds)
        {
            rounds++;
            if (Cancelled) { error = "已取消"; return false; }

            long delay = Status(FrameTimeoutMs);   // 设备给的下一步等待毫秒数
            if (delay < 0 || delay >= 60000) { error = "FORMAT 等待时间状态异常"; return false; }
            for (long waited = 0; waited < delay;)
            {
                if (Cancelled) { error = "已取消"; return false; }
                long step = Math.Min(100, delay - waited);
                Thread.Sleep((int)step);
                waited += step;
            }
            if (!Ack()) { error = "FORMAT 进度确认失败"; return false; }
            st = Status(FrameTimeoutMs);
        }

        if ((uint)st == MtkConst.XflashStatusComplete && !Cancelled)
        {
            _progress?.Invoke((long)size, (long)size);
            if (Cancelled) { error = "已取消"; return false; }
            transfer.MarkComplete();
            Log("success", $"擦除完成（0x{addr:X8}，{size} 字节）");
            return true;
        }
        error = $"FORMAT 未完成：{StatusText(st)}";
        return false;
    }

    public bool Shutdown(out string? error)
    {
        error = null;
        if (!XSend(XCmd.Shutdown)) { error = "SHUTDOWN 发送失败"; return false; }
        if (Status(FrameTimeoutMs) != 0) { error = "SHUTDOWN 状态非 0"; return false; }

        // <IIIIIIII: hasflags=0 / enablewdt=0 / async_mode=0 / bootmode=0 / dl_bit=0 / ... / 0>
        byte[] param = new byte[32];
        if (!SendFlowPacket(param, FrameTimeoutMs)) { error = "SHUTDOWN 参数发送失败"; return false; }
        if (Status(FrameTimeoutMs) != 0) { error = "SHUTDOWN 参数被拒"; return false; }
        return true;
    }
}

internal static class MtkStorageProbe
{
    /// <summary>判定「读分区表该用哪个存储类型」：requested 非 None 直接用 UI 值；否则探测；探测失败试读反证。</summary>
    public static bool ResolveReadStorage(XflashSession xflash, StorageType requested,
        out StorageType outType, out string? error)
    {
        outType = StorageType.None;
        error = null;

        if (requested != StorageType.None) { outType = requested; return true; }

        if (!xflash.IsOpen)
        {
            error = "未知存储类型，且当前没有可用的 DA 会话可用于探测；请在「存储」里手动选择 UFS 或 eMMC 后重试";
            return false;
        }

        string probeError;
        if (xflash.ProbeStorageType(out StorageType probed, out string? qError) && probed != StorageType.None)
        {
            outType = probed;
            return true;
        }
        probeError = qError ?? "DA 未应答存储类型查询";

        if (xflash.IsUsable && DetectStorageByRead(xflash, out StorageType detected, out string? detectError))
        {
            outType = detected;
            return true;
        }
        error = $"无法自动判定设备存储类型（{probeError}）。为避免猜错，本次不读取。" +
                "请在「存储」下拉框里选择 UFS 或 eMMC，再直接点「读分区表」重试 —— 会话仍然可用，无需重新连接";
        return false;
    }

    /// <summary>试读反证：先试 UFS 再试 eMMC，用一次 512 字节的 LBA0 读来判定存储类型。</summary>
    public static bool DetectStorageByRead(XflashSession xflash, out StorageType outType, out string? error)
    {
        outType = StorageType.None;
        error = null;
        const ulong kProbeBytes = 512;

        var failures = new List<string>();
        var attempts = new[]
        {
            (StorageType.Ufs, DaStorage.Ufs, (uint)UfsPartitionType.User, "UFS"),
            (StorageType.Emmc, DaStorage.Emmc, (uint)EmmcPartitionType.User, "eMMC"),
        };

        foreach (var (type, storage, partType, label) in attempts)
        {
            bool ok = xflash.ReadData(0, kProbeBytes, storage, partType, out byte[] probe, out string? attemptError);
            if (ok && (ulong)probe.Length == kProbeBytes)
            {
                outType = type;
                return true;
            }
            failures.Add($"{label}: {(ok ? $"只读到 {probe.Length} 字节" : attemptError)}");
            if (!xflash.IsUsable) break;   // 帧边界失步的情况，第二次尝试也发不出去
        }
        error = "试读判定失败：" + string.Join("；", failures);
        return false;
    }
}
