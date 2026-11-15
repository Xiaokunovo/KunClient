// ─────────────────────────────────────────────────────────────────────────────
//  SaharaClient —— Qualcomm Sahara 协议（Qt protocol/Sahara.cpp 等价移植）
//  支持：HELLO/HELLO_RSP、命令模式（0x0d/0e/0f）、镜像传输模式、设备信息查询、
//  Programmer 上传（含 offset 异常防护循环）、DONE/END_TRANSFER 收尾。
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;

namespace KunClient.WinUI.Engine;

internal sealed class SaharaClient
{
    private const uint Hello = 0x01, HelloResponse = 0x02, ReadData = 0x03,
                       EndTransfer = 0x04, Done = 0x05, DoneResponse = 0x06,
                       CommandReady = 0x0b, SwitchMode = 0x0c,
                       ExecuteRequest = 0x0d, ExecuteResponse = 0x0e, ExecuteData = 0x0f,
                       ReadData64 = 0x12, ResetStateMachine = 0x13;

    private const uint SerialNumberRead = 0x01, MsmHardwareIdRead = 0x02, OemPkHashRead = 0x03,
                       SblSoftwareVersionRead = 0x07, ChipIdV3Read = 0x0a;

    private readonly EdlTransport _transport;
    private readonly List<string> _log;
    private readonly Action<ulong, ulong>? _progress;
    private readonly Func<bool> _cancelled;

    public SaharaClient(EdlTransport transport, List<string> log, Action<ulong, ulong>? progress,
                        Func<bool> cancelled)
    {
        _transport = transport;
        _log = log;
        _progress = progress;
        _cancelled = cancelled;
    }

    internal static uint LE32(byte[] b, int off) => BitConverter.ToUInt32(b, off);
    internal static ulong LE64(byte[] b, int off) => BitConverter.ToUInt64(b, off);
    internal static void Put32(List<byte> b, uint v) { for (int i = 0; i < 4; i++) b.Add((byte)((v >> (8 * i)) & 0xff)); }

    /// <summary>读取一个 Sahara 包（header+payload）；packet=null 表示失败。</summary>
    public byte[]? ReadPacket(int timeoutMs, out string? error)
    {
        error = null;
        byte[]? header = _transport.ReadExactly(8, timeoutMs, out error);
        if (header is null) return null;

        uint command = LE32(header, 0);
        uint length = LE32(header, 4);
        if (length < 8 || length > 1024 * 1024)
        {
            error = $"Sahara 包长度异常：{length}";
            return null;
        }

        if (length == 8) return header;
        byte[]? body = _transport.ReadExactly((int)(length - 8), timeoutMs, out error);
        if (body is null) return null;
        byte[] packet = new byte[8 + body.Length];
        Buffer.BlockCopy(header, 0, packet, 0, 8);
        Buffer.BlockCopy(body, 0, packet, 8, body.Length);
        return packet;
    }

    /// <summary>HELLO 读取器：跳过前导垃圾字节，找到合法的 HELLO 包。</summary>
    public byte[]? ReadHelloPacket(int timeoutMs, out string? error)
    {
        error = null;
        var sw = System.Diagnostics.Stopwatch.StartNew();
        int skipped = 0;

        while (sw.ElapsedMilliseconds < timeoutMs)
        {
            int remaining = timeoutMs - (int)sw.ElapsedMilliseconds;
            byte[] header = _transport.PeekExactly(8, out bool timedOut, remaining, out string? peekErr);
            if (timedOut || header.Length < 8)
            {
                error = peekErr ?? "等待 Sahara Hello 超时";
                return null;
            }

            uint command = LE32(header, 0);
            uint length = LE32(header, 4);
            if (command == Hello && length >= 48 && length <= 4096)
            {
                byte[]? packet = _transport.ReadExactly((int)length, remaining, out string? readErr);
                if (packet is null) { error = readErr; return null; }
                if (skipped > 0) _log.Add($"[Sahara] Hello 重同步：跳过 {skipped} 个前导字节");
                _log.Add($"[Sahara] HELLO 头原始字节：{BitConverter.ToString(packet[..Math.Min(24, packet.Length)])}");
                return packet;
            }

            // 丢掉一个字节再试
            byte[]? discarded = _transport.ReadExactly(1, Math.Max(1, remaining), out string? discardErr);
            if (discarded is null) { error = discardErr; return null; }
            skipped++;
            if (skipped >= 64 * 1024) { error = "Sahara Hello 重同步超过 64 KiB"; return null; }
        }
        error = $"等待 Sahara Hello 超时（已跳过 {skipped} 个前导字节）";
        return null;
    }

    public bool SendHelloResponse(uint mode, out string? error, uint version = 2, uint minimumVersion = 2)
    {
        var response = new List<byte>(48);
        Put32(response, HelloResponse);
        Put32(response, 48);
        Put32(response, version);
        Put32(response, minimumVersion);
        Put32(response, 0);
        Put32(response, mode);
        for (uint i = 0; i < 6; ++i) Put32(response, mode == 3 ? i + 1 : 0);
        return _transport.WriteAll(response.ToArray(), 3000, out error);
    }

    private bool ExecuteCommand(uint commandId, out byte[]? data, out string? error)
    {
        data = null; error = null;
        var request = new List<byte>(12);
        Put32(request, ExecuteRequest);
        Put32(request, 12);
        Put32(request, commandId);
        if (!_transport.WriteAll(request.ToArray(), 1500, out error)) return false;

        byte[]? response = ReadPacket(1200, out error);
        if (response is null) return false;
        uint cmd = LE32(response, 0);
        if (cmd != ExecuteResponse || response.Length < 16)
        {
            error = $"Sahara EXECUTE 0x{commandId:x} 收到异常响应 0x{cmd:x}";
            return false;
        }
        uint responseId = LE32(response, 8);
        uint dataLength = LE32(response, 12);
        if (responseId != commandId || dataLength == 0 || dataLength > 1024 * 1024)
        {
            error = $"Sahara EXECUTE 0x{commandId:x} 返回长度异常：{dataLength}";
            return false;
        }

        var dataRequest = new List<byte>(12);
        Put32(dataRequest, ExecuteData);
        Put32(dataRequest, 12);
        Put32(dataRequest, commandId);
        if (!_transport.WriteAll(dataRequest.ToArray(), 1500, out error)) return false;
        data = _transport.ReadExactly((int)dataLength, 1800, out error);
        return data is not null;
    }

    /// <summary>读设备信息（命令模式），返回是否是 v3（影响 ChipId 解析方式）。</summary>
    public bool ReadDeviceInfo(byte[] hello, out Dictionary<string, string> info,
                               out byte[]? nextHello, out string? error)
    {
        info = new Dictionary<string, string>();
        nextHello = null; error = null;
        if (hello.Length < 48) { error = "Sahara Hello 或设备信息参数异常"; return false; }

        uint deviceVersion = LE32(hello, 8);
        uint negotiatedVersion = Math.Clamp(deviceVersion, 1, 3);
        info["saharaVersion"] = deviceVersion.ToString();
        _log.Add($"Sahara 版本 {deviceVersion}，进入命令模式读取设备信息");

        if (!SendHelloResponse(3, out error, negotiatedVersion, negotiatedVersion)) return false;

        byte[]? packet = ReadPacket(1800, out error);
        if (packet is null || LE32(packet, 0) != CommandReady)
        {
            error = $"Sahara 命令模式期待 CMD_READY，收到 0x{(packet is null ? 0 : LE32(packet, 0)):x}";
            return false;
        }

        bool version3 = deviceVersion >= 3;

        // serial number
        byte[]? serial;
        if (ExecuteCommand(SerialNumberRead, out serial, out _) && serial is { Length: >= 4 })
            info["serial"] = LE32(serial, 0).ToString("x8");

        uint oemId = 0;
        if (version3)
        {
            byte[]? chip;
            if (ExecuteCommand(ChipIdV3Read, out chip, out _) && chip is { Length: >= 46 })
            {
                uint msmId = LE32(chip, 36);
                ushort modelId = BitConverter.ToUInt16(chip, 42);
                info["msmId"] = msmId.ToString("x8");
                oemId = BitConverter.ToUInt16(chip, 40);
                if (oemId == 0) oemId = BitConverter.ToUInt16(chip, 44);
                info["hwid"] = info["msmId"] + oemId.ToString("x4") + modelId.ToString("x4");
            }
            else
            {
                byte[]? hardware;
                if (ExecuteCommand(MsmHardwareIdRead, out hardware, out _) && hardware is { Length: >= 8 })
                {
                    ulong hwId = LE64(hardware, 0);
                    info["hwid"] = hwId.ToString("x16");
                    info["msmId"] = hwId.ToString("x16")[..8];
                    oemId = Convert.ToUInt32(info["hwid"].Substring(8, 4), 16);
                }
            }
        }
        else
        {
            byte[]? hardware;
            if (ExecuteCommand(MsmHardwareIdRead, out hardware, out _) && hardware is { Length: >= 8 })
            {
                ulong hwId = LE64(hardware, 0);
                info["hwid"] = hwId.ToString("x16");
                info["msmId"] = hwId.ToString("x16")[..8];
                oemId = Convert.ToUInt32(info["hwid"].Substring(8, 4), 16);
            }
        }
        if (oemId != 0) info["brand"] = VendorName(oemId);

        byte[]? pkHash;
        if (ExecuteCommand(OemPkHashRead, out pkHash, out _) && pkHash is { Length: >= 32 })
            info["pkHash"] = Convert.ToHexString(pkHash, 0, 32).ToLowerInvariant();

        byte[]? sbl;
        if (ExecuteCommand(SblSoftwareVersionRead, out sbl, out _) && sbl is { Length: >= 4 })
            info["sblVersion"] = LE32(sbl, 0).ToString("x8");

        // 退出命令模式：传 3（v3），失败再传 0（v0/旧版）
        if (!SendSwitchMode(version3 ? 3u : 0u, out error) && !SendSwitchMode(0u, out error))
            return false;

        byte[]? next = ReadHelloPacket(2500, out error);
        if (next is null)
        {
            if (!SendSwitchMode(0, out error)) return false;
            next = ReadHelloPacket(2500, out error);
        }
        if (next is null) { error = "Sahara 命令模式退出后未收到新的 Hello"; return false; }

        nextHello = next;
        return true;
    }

    private string VendorName(uint oemId) => oemId switch
    {
        0x0072 => "Xiaomi",
        0x0050 or 0x0051 or 0x0052 => "OPLUS",
        0x0001 => "Qualcomm",
        0x0017 => "Samsung",
        0x0019 => "LG",
        0x001a => "Motorola",
        0x001b => "Lenovo",
        0x001e => "Huawei",
        0x0021 => "ZTE",
        0x0022 => "Sony",
        0x0023 => "ASUS",
        0x0025 => "vivo",
        0x0030 => "Nokia",
        0x0031 => "Google",
        _ => $"OEM 0x{oemId:x4}",
    };

    public bool SendSwitchMode(uint mode, out string? error)
    {
        var packet = new List<byte>(12);
        Put32(packet, SwitchMode);
        Put32(packet, 12);
        Put32(packet, mode);
        return _transport.WriteAll(packet.ToArray(), 3000, out error);
    }

    private bool SendResetStateMachine(out string? error)
    {
        var packet = new List<byte>(8);
        Put32(packet, ResetStateMachine);
        Put32(packet, 8);
        return _transport.WriteAll(packet.ToArray(), 3000, out error);
    }

    public bool WaitForHello(out byte[]? packet, out string? error)
    {
        packet = ReadHelloPacket(600, out _);
        if (packet is not null) { error = null; return true; }

        string receiveError = "未收到 HELLO";
        for (int attempt = 0; attempt < 3; attempt++)
        {
            if (_cancelled()) { packet = null; error = "操作已停止"; return false; }
            _log.Add($"Sahara 唤醒 {attempt + 1}/3：切换命令模式并重置状态机");

            string? writeError;
            if (!SendHelloResponse(3, out writeError)) { receiveError = writeError ?? "?"; continue; }
            Thread.Sleep(40);
            if (!SendSwitchMode(0, out writeError)) { receiveError = writeError ?? "?"; continue; }
            Thread.Sleep(40);
            packet = ReadHelloPacket(attempt == 0 ? 1200 : 2200, out receiveError);
            if (packet is not null) { error = null; return true; }

            if (!SendResetStateMachine(out writeError)) { receiveError = writeError ?? "?"; continue; }
            Thread.Sleep(60);
            packet = ReadHelloPacket(attempt == 0 ? 1200 : 2500, out receiveError);
            if (packet is not null) { error = null; return true; }
            Thread.Sleep(attempt == 0 ? 80 : 180);
        }

        error = $"Sahara 状态机唤醒后仍未收到 Hello：{receiveError}";
        packet = null;
        return false;
    }

    /// <summary>上传 Programmer 到设备（按设备请求的 offset/length 分块读取并发送）。</summary>
    public bool UploadProgrammer(string programmerPath, Dictionary<string, string> deviceInfo,
                                 out string? error, bool queryIdentity = true)
    {
        error = null;
        if (!System.IO.File.Exists(programmerPath))
        {
            error = "打开 Programmer 失败：文件不存在：" + programmerPath;
            return false;
        }
        if (new System.IO.FileInfo(programmerPath).Length == 0)
        {
            error = "Programmer 文件为空";
            return false;
        }

        if (!WaitForHello(out byte[]? packet, out error) || packet is null) return false;

        if (queryIdentity)
        {
            if (!ReadDeviceInfo(packet, out Dictionary<string, string> identity,
                                out byte[]? imageHello, out string? infoError))
            {
                _log.Add($"Sahara 设备信息读取未完整完成，恢复映像传输模式：{infoError}");
                // 多轮恢复：先尝试走 WaitForHello；失败就反复踢（与 waitForHello 同构）
                bool recovered = false;
                for (int attempt = 1; attempt <= 3 && !recovered; attempt++)
                {
                    if (WaitForHello(out byte[]? retry, out string? retryErr) && retry is not null)
                    {
                        imageHello = retry;
                        recovered = true;
                        _log.Add($"Sahara 映像传输模式恢复（第 {attempt} 次）");
                        break;
                    }
                    _log.Add($"Sahara 恢复重试 {attempt}/3：{retryErr}");
                    Thread.Sleep(350);
                }
                if (!recovered) { error = "Sahara 命令模式失败且无法恢复映像传输模式"; return false; }
            }
            else
            {
                foreach (var kv in identity) deviceInfo[kv.Key] = kv.Value;
                packet = imageHello;
            }
        }
        else
        {
            _log.Add("Sahara 版本 " + LE32(packet, 8) + "，跳过身份查询直接传输 Programmer");
        }

        if (!SendHelloResponse(0, out error)) return false;

        long programmerSize = new System.IO.FileInfo(programmerPath).Length;
        using var file = new System.IO.FileStream(programmerPath, FileMode.Open, FileAccess.Read, FileShare.Read);

        var totalTimer = System.Diagnostics.Stopwatch.StartNew();
        const int totalTimeoutMs = 600_000;
        ulong transferred = 0;
        ulong lastOffset = 0, maxOffset = 0;
        int sameOffsetRepeats = 0, backwardCount = 0;
        const int anomalyLimit = 32;

        for (;;)
        {
            if (totalTimer.ElapsedMilliseconds > totalTimeoutMs)
            {
                error = $"Sahara 传输总超时（>600s，已传 {transferred} 字节）";
                return false;
            }
            if (_cancelled()) { error = "操作已停止"; return false; }

            byte[]? resp = ReadPacket(10_000, out error);
            if (resp is null) return false;
            uint command = LE32(resp, 0);
            if (command == ReadData)
            {
                if (resp.Length < 20) { error = "Sahara READ_DATA 包过短"; return false; }
                uint offset32 = LE32(resp, 12), length32 = LE32(resp, 16);
                ulong offset = offset32, length = length32;
                if (!AcceptOffset(offset, length, ref lastOffset, ref maxOffset, ref sameOffsetRepeats, ref backwardCount, anomalyLimit))
                { error = $"Sahara READ_DATA 请求异常（重复/倒退 offset={offset}，已传 {transferred} 字节），已中止"; return false; }
                if (!SendRange(file, offset, length, ref transferred, out error)) return false;
                continue;
            }
            if (command == ReadData64)
            {
                if (resp.Length < 32) { error = "Sahara READ_DATA_64 包过短"; return false; }
                ulong offset = LE64(resp, 16), length = LE64(resp, 24);
                if (!AcceptOffset(offset, length, ref lastOffset, ref maxOffset, ref sameOffsetRepeats, ref backwardCount, anomalyLimit))
                { error = $"Sahara READ_DATA_64 请求异常（重复/倒退 offset={offset}，已传 {transferred} 字节），已中止"; return false; }
                if (!SendRange(file, offset, length, ref transferred, out error)) return false;
                continue;
            }
            if (command == EndTransfer)
            {
                if (resp.Length < 16) { error = "Sahara END_TRANSFER 包过短"; return false; }
                uint status = LE32(resp, 12);
                if (status != 0)
                {
                    error = $"Programmer 传输失败，Sahara 状态：{status} / 0x{status:x8} {SaharaStatusText(status)}";
                    return false;
                }
                var done = new List<byte>(8);
                Put32(done, Done);
                Put32(done, 8);
                if (!_transport.WriteAll(done.ToArray(), 3000, out error)) return false;
                resp = ReadPacket(5000, out error);
                if (resp is null) return false;
                if (LE32(resp, 0) != DoneResponse)
                {
                    error = $"预期 Sahara DONE_RESPONSE，收到 0x{LE32(resp, 0):x}";
                    return false;
                }
                _progress?.Invoke((ulong)programmerSize, (ulong)programmerSize);
                _log.Add("Programmer 传输完成");
                return true;
            }
            error = $"未处理的 Sahara 命令：0x{command:x}";
            return false;
        }
    }

    private static bool AcceptOffset(ulong offset, ulong length, ref ulong lastOffset,
                                     ref ulong maxOffset, ref int sameOffsetRepeats,
                                     ref int backwardCount, int anomalyLimit = 32)
    {
        if (maxOffset == 0 && lastOffset == 0)
        {
            lastOffset = offset; maxOffset = offset + length; return true;
        }
        if (offset == lastOffset)
        {
            sameOffsetRepeats++;
            if (maxOffset < offset + length) maxOffset = offset + length;
            return sameOffsetRepeats <= anomalyLimit;
        }
        if (offset >= maxOffset)
        {
            lastOffset = offset; maxOffset = offset + length;
            sameOffsetRepeats = 0; backwardCount = 0; return true;
        }
        backwardCount++;
        lastOffset = offset;
        if (maxOffset < offset + length) maxOffset = offset + length;
        return backwardCount <= anomalyLimit;
    }

    private bool SendRange(System.IO.FileStream file, ulong offset, ulong length, ref ulong transferred,
                           out string? error)
    {
        error = null;
        if (offset > (ulong)file.Length || length > (ulong)file.Length - offset)
        {
            error = $"设备请求的 Programmer 范围越界：offset={offset}, length={length}";
            return false;
        }
        file.Seek((long)offset, SeekOrigin.Begin);

        const ulong chunk = 2UL * 1024 * 1024;
        ulong remaining = length;
        byte[] buf = new byte[chunk];
        while (remaining > 0)
        {
            if (_cancelled()) { error = "操作已停止"; return false; }
            int want = (int)Math.Min(remaining, chunk);
            int got = file.Read(buf, 0, want);
            if (got != want) { error = "读取 Programmer 失败"; return false; }
            if (!_transport.WriteAll(new ReadOnlySpan<byte>(buf, 0, got).ToArray(), 10000, out error)) return false;
            remaining -= (ulong)got;
            transferred += (ulong)got;
            if (_progress is not null) _progress(Math.Min(transferred, (ulong)file.Length), (ulong)file.Length);
        }
        return true;
    }

    private string SaharaStatusText(uint status) => status switch
    {
        0x01 => "INVALID_CMD",
        0x02 => "PROTOCOL_MISMATCH",
        0x05 => "INVALID_PACKET_SIZE",
        0x06 => "UNEXPECTED_IMAGE_ID",
        0x07 => "INVALID_HEADER_SIZE",
        0x08 => "INVALID_DATA_SIZE",
        0x09 => "INVALID_IMAGE_TYPE",
        0x0c => "GENERAL_TX_RX_ERROR",
        0x14 => "INVALID_ELF_HEADER",
        0x16 => "TIMEOUT_RX",
        0x17 => "TIMEOUT_TX",
        0x21 => "HASH_TABLE_AUTH_FAILURE（Programmer 签名链与设备不匹配）",
        0x22 => "HASH_VERIFICATION_FAILURE（Programmer 数据校验失败）",
        0x23 => "HASH_TABLE_NOT_FOUND（Programmer 缺少哈希表）",
        _ => "UNKNOWN_STATUS",
    };
}
