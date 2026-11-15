// ─────────────────────────────────────────────────────────────────────────────
//  MtkBrom —— BROM（Boot ROM）会话（对齐 Qt MtkBrom.{h,cpp}）
//    · 回显式协议：host 逐字节发 A0 0A 50 05，device 逐字节回 ~b & 0xFF
//    · 命令字节发出后读回同一字节确认；多字节字段一律大端（">I" / ">H"）
//    · SEND_DA 状态 0x1D0D = 需要 SLA → 明确报错（当前实现不支持）
// ─────────────────────────────────────────────────────────────────────────────
namespace KunClient.WinUI.Engine.Mtk;

internal sealed class BromSession
{
    private const int EchoTimeoutMs = 250;
    private const int CmdTimeoutMs = 800;
    private const int StatusTimeoutMs = 1500;
    private const int UploadTailTimeoutMs = 20_000;

    private ITransport? _tp;              // 可为 null（JUMP_DA 后 replaceTransport(null) 会先释放旧 transport）
    private readonly Action<string, string> _log;             // (level, message)
    private readonly Func<bool>? _cancel;

    public BromSession(ITransport transport, Action<string, string> log, Func<bool>? cancel = null)
    {
        _tp = transport;
        _log = log;
        _cancel = cancel;
    }

    // ── Transport 管理（替代 Qt replaceTransport）─────────────────────

    /// <summary>当前 transport；null 表示已置空（等待新 transport 安装）。</summary>
    public ITransport? CurrentTransport => _tp;

    public ITransport Transport =>
        _tp ?? throw new InvalidOperationException("BROM 会话没有可用的 transport（JUMP_DA 后可能等待重新枚举）");

    /// <summary>Qt replaceTransport 语义：null = 释放并置空；非 null = 安装为当前 transport。</summary>
    public void ReplaceTransport(ITransport? transport)
    {
        if (transport is null) { _tp?.Dispose(); _tp = null; return; }
        _tp = transport;
    }

    public bool IsOpen => _tp?.IsOpen == true;

    private void Log(string level, string message) => _log(level, message);

    public bool Cancelled => _cancel?.Invoke() == true;

    // ── 线原语 ──────────────────────────────────────────────────

    private static byte[] Be32(uint value) =>
        new[] { (byte)(value >> 24), (byte)(value >> 16), (byte)(value >> 8), (byte)value };

    private static bool BytesEqual(byte[] a, byte[] b) =>
        a.Length == b.Length && a.AsSpan().SequenceEqual(b);

    private bool Echo(byte[] data)
    {
        if (_tp is null || !_tp.Write(data)) return false;
        byte[] back = _tp.ReadExact(data.Length, EchoTimeoutMs);
        return BytesEqual(back, data);
    }

    private bool EchoU32(uint value) => Echo(Be32(value));

    private bool ReadWord(out ushort value, int timeoutMs)
    {
        value = 0;
        if (_tp is null) return false;
        byte[] raw = _tp.ReadExact(2, timeoutMs);
        if (raw.Length != 2) return false;
        value = (ushort)((raw[0] << 8) | raw[1]);
        return true;
    }

    private bool ReadDwords(int count, out List<uint> outDwords, int timeoutMs)
    {
        outDwords = new List<uint>(count);
        if (count <= 0) return true;
        if (_tp is null) return false;
        byte[] raw = _tp.ReadExact(4 * count, timeoutMs);
        if (raw.Length != 4 * count) return false;
        for (int i = 0; i < count; i++)
            outDwords.Add(((uint)raw[i * 4] << 24) | ((uint)raw[i * 4 + 1] << 16) | ((uint)raw[i * 4 + 2] << 8) | raw[i * 4 + 3]);
        return true;
    }

    // ── 握手 ────────────────────────────────────────────────────

    public bool Handshake(out string? error)
    {
        error = null;
        if (!IsOpen)
        {
            error = "会话未打开";
            return false;
        }

        const int kAttempts = 20;
        for (int attempt = 1; attempt <= kAttempts; attempt++)
        {
            if (Cancelled) { error = "已取消"; return false; }
            if (_tp is null) { error = "会话未打开"; return false; }

            _tp.Clear();   // 丢掉上一轮的残字节

            int matched = 0;
            bool transportDead = false;
            while (matched < MtkConst.BromHandshakeLen)
            {
                if (_tp is null) { transportDead = true; break; }
                byte b = MtkConst.BromHandshakeBytes[matched];
                if (!_tp.Write(new[] { b })) { transportDead = true; break; }
                byte[] back = _tp.ReadExact(1, EchoTimeoutMs);
                if (back.Length == 1 && back[0] == (byte)(~b & 0xFF))
                {
                    matched++;
                }
                else if (back.Length == 0)
                {
                    break;   // 一个字节都没回 → 本轮到此为止
                }
                else
                {
                    matched = 0;   // 不是取反 → 对齐错了，从第一个字节重试
                }
            }

            if (matched == MtkConst.BromHandshakeLen)
            {
                Log("success", $"BROM 握手成功（回显 A0 0A 50 05，第 {attempt} 次尝试）");
                return true;
            }
            if (transportDead)
            {
                error = $"写入失败：{_tp?.LastError ?? "端口已关闭"}";
                return false;
            }
            Thread.Sleep(50);
        }

        Log("error", $"BROM 握手超时（{kAttempts} 轮无有效回显）");
        error = "BROM 握手超时。请确认：① 设备已关机后按住音量键插 USB 进入 BROM/9008 模式；" +
                "② 已安装 MTK USB 驱动（设备管理器无感叹号）；③ 端口号正确且未被其他工具占用。";
        return false;
    }

    // ── 芯片识别 ────────────────────────────────────────────────

    public bool GetHwCode(out ushort hwCode, out string? error)
    {
        hwCode = 0;
        error = null;
        if (_tp is null) { error = "会话未打开"; return false; }

        if (!_tp.Write(new[] { MtkConst.CmdGetHwCode }))
        {
            error = "发送 GET_HW_CODE 失败：" + _tp.LastError;
            return false;
        }
        byte[] ack = _tp.ReadExact(1, CmdTimeoutMs);
        if (ack.Length != 1 || ack[0] != MtkConst.CmdGetHwCode)
        {
            error = $"GET_HW_CODE 未被确认（回 {(ack.Length == 0 ? "空" : ack[0].ToString("X2"))}）";
            return false;
        }
        byte[] payload = _tp.ReadExact(4, CmdTimeoutMs);
        if (payload.Length != 4)
        {
            error = $"GET_HW_CODE 应答长度不足（{payload.Length}/4）";
            return false;
        }
        hwCode = (ushort)((payload[0] << 8) | payload[1]);
        ushort hwVer = (ushort)((payload[2] << 8) | payload[3]);
        Log("info", $"HW code = 0x{hwCode:X4}（hwver = 0x{hwVer:X4}）");
        return true;
    }

    // ── 内存读写（BROM 的 0xD1/0xD4 只作用于 RAM，不是存储分区）──

    public bool Read32(uint addr, int dwords, out List<uint> outDwords, out string? error)
    {
        outDwords = new List<uint>();
        error = null;
        if (_tp is null) { error = "会话未打开"; return false; }
        if (dwords <= 0) return true;

        if (!Echo(new[] { MtkConst.CmdRead32 })) { error = "READ32 命令未被回显"; return false; }
        if (!EchoU32(addr)) { error = $"READ32 地址 0x{addr:X8} 未被回显"; return false; }
        if (!EchoU32((uint)dwords)) { error = $"READ32 长度 {dwords} 未被回显"; return false; }

        if (!ReadWord(out ushort status, StatusTimeoutMs)) { error = "READ32 未收到状态字"; return false; }
        if (status > 0xFF) { error = $"READ32 被拒（status=0x{status:X4} @ 0x{addr:X8}）"; return false; }

        if (!ReadDwords(dwords, out outDwords, StatusTimeoutMs)) { error = "READ32 数据不完整"; return false; }
        if (!ReadWord(out ushort tail, StatusTimeoutMs) || tail > 0xFF) { error = "READ32 尾状态异常"; return false; }
        return true;
    }

    public bool Write32(uint addr, IReadOnlyList<uint> values, out string? error)
    {
        error = null;
        if (_tp is null) { error = "会话未打开"; return false; }
        if (values.Count == 0) return true;

        if (!Echo(new[] { MtkConst.CmdWrite32 })) { error = "WRITE32 命令未被回显"; return false; }
        if (!EchoU32(addr)) { error = $"WRITE32 地址 0x{addr:X8} 未被回显"; return false; }
        if (!EchoU32((uint)values.Count)) { error = $"WRITE32 长度 {values.Count} 未被回显"; return false; }

        if (!ReadWord(out ushort status, StatusTimeoutMs)) { error = "WRITE32 未收到状态字"; return false; }
        if (status > 0xFF) { error = $"WRITE32 被拒（status=0x{status:X4} @ 0x{addr:X8}）"; return false; }

        // 只有 status <= 3 才继续发数据（status==3 视为设备拒绝但不报错，对齐 Qt）
        if (status <= 3)
        {
            foreach (uint value in values)
                if (!EchoU32(value)) { error = "WRITE32 数据字未被回显"; return false; }

            if (!ReadWord(out ushort tail, StatusTimeoutMs))
            {
                error = "WRITE32 未收到尾状态";
                return false;
            }
            if (tail > 0xFF)
            {
                error = $"WRITE32 尾状态异常（0x{tail:X4}）";
                return false;
            }
        }
        return true;
    }

    // ── DA 上传 ─────────────────────────────────────────────────

    public static ushort DaChecksum(byte[] data)
    {
        ushort checksum = 0;
        for (int pos = 0; pos + 2 <= data.Length; pos += 2)
            checksum ^= (ushort)(data[pos] | (data[pos + 1] << 8));  // 小端 u16
        if (data.Length % 2 == 1)
            checksum ^= data[^1];
        return checksum;
    }

    private bool UploadData(byte[] data)
    {
        if (_tp is null) return false;
        int maxPacket = Math.Max(1, _tp.MaxWritePacket);
        int pos = 0;
        while (pos < data.Length)
        {
            if (Cancelled) return false;
            int size = Math.Min(maxPacket, data.Length - pos);
            if (!_tp.Write(data[pos..(pos + size)])) return false;
            pos += size;
            if (pos % 0x2000 == 0)
                if (!_tp.Write(Array.Empty<byte>())) return false;   // 0 字节 = 给设备的接收窗口边界
        }
        if (!_tp.Write(Array.Empty<byte>())) return false;
        Thread.Sleep(120);
        return true;
    }

    public bool SendDa(uint addr, byte[] data, uint sigLen, out string? error)
    {
        error = null;
        if (_tp is null) { error = "会话未打开"; return false; }

        byte[] payload = data;
        if (payload.Length % 2 != 0) payload = payload.Append<byte>(0).ToArray();
        ushort expected = DaChecksum(payload);

        if (!Echo(new[] { MtkConst.CmdSendDa })) { error = "SEND_DA 命令未被回显"; return false; }
        if (!EchoU32(addr)) { error = $"SEND_DA 地址 0x{addr:X8} 未被回显"; return false; }
        if (!EchoU32((uint)payload.Length)) { error = $"SEND_DA 长度 {payload.Length} 未被回显"; return false; }
        if (!EchoU32(sigLen)) { error = $"SEND_DA 签名长度 {sigLen} 未被回显"; return false; }

        if (!ReadWord(out ushort status, StatusTimeoutMs))
        {
            error = "SEND_DA 未收到状态字";
            return false;
        }
        if (status == MtkConst.StatusSlaRequired)
        {
            Log("error", "SEND_DA 返回 0x1D0D — 设备要求 SLA（Secure Legacy Auth）");
            error = "设备要求 SLA（0x1D0D）：该 DA 需要 Secure Legacy Auth 签名校验。" +
                    "当前版本不实现 SLA，无法继续。请使用与设备匹配且已解锁的固件包，或换用官方工具。";
            return false;
        }
        if (status > 0xFF)
        {
            error = $"SEND_DA 被拒（status=0x{status:X4}）";
            return false;
        }

        Log("info", $"正在上传 DA1（{payload.Length} 字节 @ 0x{addr:X8}，块 {_tp.MaxWritePacket}B）");
        if (!UploadData(payload))
        {
            error = $"DA 数据上传失败：{_tp.LastError}";
            return false;
        }

        byte[] tail = _tp.ReadExact(4, UploadTailTimeoutMs);
        if (tail.Length != 4)
        {
            error = $"DA 上传后未收到 (checksum,status)（收到 {tail.Length} 字节）";
            return false;
        }
        ushort gotChecksum = (ushort)((tail[0] << 8) | tail[1]);
        ushort gotStatus = (ushort)((tail[2] << 8) | tail[3]);

        if (gotChecksum != expected && gotChecksum != 0)
            Log("warning", $"DA 上传校验和不匹配（本地 0x{expected:X4} / 设备 0x{gotChecksum:X4}），继续尝试跳转");
        if (gotStatus > 0xFF)
        {
            error = $"DA 上传被设备拒绝（status=0x{gotStatus:X4}）";
            return false;
        }

        Log("success", $"DA1 上传完成（校验和 0x{gotChecksum:X4}）");
        return true;
    }

    public bool JumpDa(uint addr, out string? error) => JumpDaInternal(addr, is64: false, out error);

    public bool JumpDa64(uint addr, out string? error) => JumpDaInternal(addr, is64: true, out error);

    private bool JumpDaInternal(uint addr, bool is64, out string? error)
    {
        error = null;
        if (_tp is null) { error = "会话未打开"; return false; }

        byte cmd = is64 ? MtkConst.CmdJumpDa64 : MtkConst.CmdJumpDa;
        string name = is64 ? "JUMP_DA64" : "JUMP_DA";

        if (!Echo(new[] { cmd })) { error = $"{name} 命令未被回显"; return false; }
        if (!_tp.Write(Be32(addr))) { error = $"{name} 地址写入失败"; return false; }

        // 注意：后面的 addr **不是 echo**，是直接读回地址
        if (!ReadDwords(1, out List<uint> resAddr, StatusTimeoutMs)) { error = $"{name} 未收到地址回显"; return false; }
        if (resAddr.Count == 0 || resAddr[0] != addr)
        {
            error = $"{name} 地址回显不符（发 0x{addr:X8} / 收 0x{(resAddr.Count > 0 ? resAddr[0] : 0):X8}）";
            return false;
        }

        if (is64 && !Echo(new byte[] { 0x01 })) { error = "JUMP_DA64 的 64 位标志未被回显"; return false; }

        if (!ReadWord(out ushort status, StatusTimeoutMs))
        {
            error = $"{name} 未收到状态字";
            return false;
        }
        Thread.Sleep(100);   // 参考实现：先读状态后 sleep
        if (status != 0)
        {
            error = $"{name} 返回失败状态 0x{status:X4}";
            return false;
        }
        Log("success", $"已跳转到 DA @ 0x{addr:X8}，等待 DA 就绪");
        return true;
    }
}
