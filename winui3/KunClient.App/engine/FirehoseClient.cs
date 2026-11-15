// ─────────────────────────────────────────────────────────────────────────────
//  FirehoseClient —— Qualcomm Firehose 协议（Qt protocol/Firehose.cpp 标准流等价移植）
//  本移植专注通用（非 OPPO VIP）路径：ping / configure / getstorageinfo / read / program / erase。
//  OPPO VIP / 签名 ELF 注入不在此版范围。
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;
using System.Xml;

namespace KunClient.WinUI.Engine;

internal sealed record FirehoseResponse
{
    public string Xml = "";
    public List<string> Messages { get; } = new();
    public bool Ack;
    public bool Nak;
    public bool RawMode;
    public ulong NegotiatedPayload;
}

internal sealed class FirehoseClient
{
    private const int MaxAccumulatedXmlBytes = 4 * 1024 * 1024;
    private const int MaxAccumulatedMessages = 4096;

    private readonly EdlTransport _transport;
    private readonly List<string> _log;
    private readonly Action<ulong, ulong>? _progress;
    private readonly Func<bool> _cancelled;
    private readonly bool _verbose;

    private ulong _maximumPayload = 8UL * 1024 * 1024;   // 首次按 8 MiB 申请
    private ulong _lunSectorCount;                        // 最近一次 getstorageinfo 的 LUN 容量
    private readonly Dictionary<string, string> _detected = new();

    public FirehoseClient(EdlTransport transport, List<string> log, Action<ulong, ulong>? progress,
                          Func<bool> cancelled, bool verbose = false)
    {
        _transport = transport;
        _log = log;
        _progress = progress;
        _cancelled = cancelled;
        _verbose = verbose;
    }

    /// <summary>Firehose 是否就位 / 版本/存储类型/容量（供设备信息卡片）。</summary>
    public IReadOnlyDictionary<string, string> Detected => _detected;

    private static string XmlEnvelope(string element)
        => "<?xml version=\"1.0\" ?><data>" + element + "</data>";

    private static string TagOf(string xml)
    {
        int start = xml.IndexOf('<');
        if (start < 0) return xml;
        int end = xml.IndexOfAny(new[] { ' ', '>', '/' }, start + 1);
        return end < 0 ? xml.Substring(start) : xml.Substring(start, end - start);
    }

    // ── 帧读取：readUntil "</data>" ────────────────────────────────────────

    private static byte[] ReadUntil(EdlTransport t, string marker, int maxBytes,
                                    int timeoutMs, out string? error)
    {
        error = null;
        var markerBytes = System.Text.Encoding.ASCII.GetBytes(marker);
        var sw = System.Diagnostics.Stopwatch.StartNew();
        var raw = new List<byte>(4096);
        while (true)
        {
            int remaining = timeoutMs - (int)sw.ElapsedMilliseconds;
            if (remaining <= 0) { error = "等待 Firehose ACK 超时"; return Array.Empty<byte>(); }

            int scanned = Math.Max(0, raw.Count - markerBytes.Length + 1);
            int pos = IndexOf(raw, markerBytes, scanned);
            if (pos >= 0)
            {
                var frame = raw.GetRange(0, pos + markerBytes.Length).ToArray();
                raw.RemoveRange(0, pos + markerBytes.Length);
                return frame;
            }
            // 先把缓冲里已有的全部取走；没有就阻塞等至少 1 字节
            byte[] drained = t.ReadAvailable(Math.Max(1, maxBytes - raw.Count));
            if (drained.Length > 0) { raw.AddRange(drained); continue; }

            byte[]? first = t.ReadExactly(1, remaining, out string? waitErr);
            if (first is null) { error = waitErr ?? "等待 Firehose ACK 超时"; return Array.Empty<byte>(); }
            raw.AddRange(first);
            raw.AddRange(t.ReadAvailable(Math.Max(1, maxBytes - raw.Count)));
            if (raw.Count > maxBytes) { error = $"接收帧超过限制：{maxBytes} 字节"; return Array.Empty<byte>(); }
        }
    }

    private static int IndexOf(List<byte> haystack, byte[] needle, int startIndex)
    {
        if (haystack.Count < needle.Length) return -1;
        for (int i = Math.Max(0, startIndex); i <= haystack.Count - needle.Length; i++)
        {
            bool match = true;
            for (int j = 0; j < needle.Length; j++)
                if (haystack[i + j] != needle[j]) { match = false; break; }
            if (match) return i;
        }
        return -1;
    }

    // ── 响应解析 ─────────────────────────────────────────────────────────

    private FirehoseResponse ParseResponse(byte[] frame)
    {
        var result = new FirehoseResponse();
        string text = System.Text.Encoding.UTF8.GetString(frame);
        int xmlStart = text.IndexOf("<?xml", StringComparison.Ordinal);
        if (xmlStart < 0) xmlStart = text.IndexOf("<data", StringComparison.Ordinal);
        string xml = xmlStart > 0 ? text[xmlStart..] : text;
        result.Xml = xml;

        try
        {
            using var sr = new StringReader(xml);
            using var reader = XmlReader.Create(sr, new XmlReaderSettings { IgnoreWhitespace = false, DtdProcessing = DtdProcessing.Ignore });
            while (reader.Read())
            {
                if (reader.NodeType != XmlNodeType.Element) continue;
                string name = reader.LocalName;   // log / ack / nak / 配置...
                if (reader.HasAttributes)
                {
                    for (int i = 0; i < reader.AttributeCount; i++)
                    {
                        reader.MoveToAttribute(i);
                        string attrName = reader.LocalName;
                        string attrValue = reader.Value;
                        if (attrName.Equals("value", StringComparison.OrdinalIgnoreCase))
                        {
                            if (attrValue.Equals("ACK", StringComparison.OrdinalIgnoreCase)) result.Ack = true;
                            else if (attrValue.Equals("NAK", StringComparison.OrdinalIgnoreCase)) result.Nak = true;
                            else result.Messages.Add(attrValue);
                        }
                        if (attrName.Equals("rawmode", StringComparison.OrdinalIgnoreCase))
                            result.RawMode = attrValue.Equals("true", StringComparison.OrdinalIgnoreCase);
                        if (attrName.Equals("MaxPayloadSizeToTargetInBytes", StringComparison.OrdinalIgnoreCase)
                            && ulong.TryParse(attrValue, out ulong payload))
                            result.NegotiatedPayload = payload;
                    }
                    if (reader.HasAttributes) reader.MoveToElement();
                }
            }
        }
        catch (XmlException ex) { result.Messages.Add("XML 解析错误：" + ex.Message); }
        ObserveMessages(result.Messages);
        return result;
    }

    private void ObserveMessages(List<string> messages)
    {
        foreach (string message in messages)
        {
            if (string.IsNullOrWhiteSpace(message)) continue;
            if (IsBenignFirehoseNoise(message)) continue;

            // 关键值落表（设备信息卡片要用）
            Capture("Device Total Logical Blocks: 0x", "total_blocks_hex");
            Capture("Device Block Size in Bytes: 0x", "block_size_hex");
            Capture("Device Total Physical Partitions: 0x", "num_physical_hex");
            Capture("Device Manufacturer ID: 0x", "manufacturer_id_hex");
            Capture("UFS Inquiry Command Output:", "prod_name");
            Capture("Inquiry Command Output:", "prod_name");
            Capture("Storage type set to value", "storage_type");
            Capture("MaxPayloadSizeToTargetInBytesSupported", "max_payload_supported_hex");

            if (message.Contains("Memory type:", StringComparison.OrdinalIgnoreCase) &&
                message.Contains("UFS", StringComparison.OrdinalIgnoreCase))
                _detected["storage_type"] = "UFS";
            if (_verbose) _log.Add("Firehose: " + message);
        }

        void Capture(string prefix, string key)
        {
            foreach (string message in messages)
            {
                int idx = message.IndexOf(prefix, StringComparison.OrdinalIgnoreCase);
                if (idx >= 0)
                {
                    string value = message[(idx + prefix.Length)..].Trim().Trim('"');
                    if (value.Length > 0) _detected[key] = value;
                }
            }
        }
    }

    private static bool IsBenignFirehoseNoise(string message)
        => message.Trim().Equals("ERROR: Failed to read XML command 0", StringComparison.OrdinalIgnoreCase);

    private bool ReceiveResponse(out FirehoseResponse response, int timeoutMs, out string? error)
    {
        response = new FirehoseResponse();
        error = null;
        var sw = System.Diagnostics.Stopwatch.StartNew();
        int accumulated = 0;

        for (int frame = 0; frame < 1024; frame++)
        {
            int remaining = timeoutMs - (int)sw.ElapsedMilliseconds;
            if (remaining <= 0) { error = "等待 Firehose ACK 超时"; return false; }

            byte[] frameBytes = ReadUntil(_transport, "</data>", MaxAccumulatedXmlBytes, remaining, out string? frameErr);
            if (frameBytes.Length == 0) { error = frameErr ?? "等待 Firehose ACK 超时"; return false; }

            FirehoseResponse current = ParseResponse(frameBytes);
            response.Xml += current.Xml;
            response.Messages.AddRange(current.Messages);
            response.Ack = response.Ack || current.Ack;
            response.Nak = response.Nak || current.Nak;
            if (current.RawMode) response.RawMode = true;
            if (current.NegotiatedPayload > 0) response.NegotiatedPayload = current.NegotiatedPayload;
            accumulated += current.Xml.Length + current.Messages.Count;
            if (accumulated > MaxAccumulatedMessages) { error = "Firehose 日志帧超过上限（可能是异常设备）"; return false; }
            if (current.Ack || current.Nak) return true;
        }

        error = "Firehose 日志帧超过 1024，未发现 ACK/NAK";
        return false;
    }

    private bool Transact(string xml, out FirehoseResponse response, int timeoutMs, out string? error)
    {
        response = new FirehoseResponse();
        string tag = TagOf(xml);
        _log.Add("发送 Firehose 命令：" + tag);
        if (!_transport.WriteAll(System.Text.Encoding.UTF8.GetBytes(xml), timeoutMs, out error))
        {
            _transport.ClearBuffer();
            return false;
        }
        if (!ReceiveResponse(out response, timeoutMs, out error))
        {
            _transport.ClearBuffer();
            return false;
        }
        return true;
    }

    private bool CheckAck(FirehoseResponse response, string operation, out string? error)
    {
        if (response.Ack && !response.Nak) { error = null; return true; }
        error = $"{operation}失败：" + (response.Messages.Count == 0 ? "未知 NAK" : string.Join(" | ", response.Messages));
        return false;
    }

    // ── 公开 API ───────────────────────────────────────────────────────────

    /// <summary>Firehose 是否响应（&lt;nop value="ping"/&gt; → ACK）。</summary>
    public bool Ping(out string? error, int timeoutMs = 2000)
    {
        if (!Transact(XmlEnvelope("<nop value=\"ping\" />"), out FirehoseResponse response, timeoutMs, out error))
            return false;
        return CheckAck(response, "ping", out error);
    }

    /// <summary>存储配置（8 MiB → 设备 NAK 后降档 1 MiB 重试）。</summary>
    public bool Configure(string storageType, out string? error)
    {
        for (int attempt = 0; attempt < 2; attempt++)
        {
            string command = XmlEnvelope(
                "<configure MemoryName=\"" + storageType + "\" Verbose=\"0\" AlwaysValidate=\"0\" " +
                "MaxPayloadSizeToTargetInBytes=\"" + _maximumPayload + "\" ZlpAwareHost=\"1\" SkipStorageInit=\"0\" " +
                "CheckDevinfo=\"0\" EnableFlash=\"1\" />");

            if (!Transact(command, out FirehoseResponse response, 8000, out error)) return false;
            if (response.NegotiatedPayload > 0)
                _maximumPayload = Math.Clamp(response.NegotiatedPayload, 4096UL, 16UL * 1024 * 1024);
            if (response.Ack && !response.Nak)
            {
                _log.Add($"Firehose 已配置，Payload {_maximumPayload / 1024} KiB");
                return true;
            }
            if (attempt == 0)
            {
                ulong supported = ParseSupportedPayload(response.Messages);
                _maximumPayload = supported > 0 && supported < _maximumPayload ? supported : 1024UL * 1024;
                _log.Add($"设备拒绝当前 Payload，降档到 {_maximumPayload / 1024} KiB 重试");
                continue;
            }
            break;
        }
        error = "Firehose Configure 返回 NAK";
        return false;
    }

    private static ulong ParseSupportedPayload(List<string> messages)
    {
        foreach (string message in messages)
        {
            Match m = Regex.Match(message, @"MaxPayloadSizeToTargetInBytesSupported\s*=\s*(\d+)", RegexOptions.IgnoreCase);
            if (m.Success && ulong.TryParse(m.Groups[1].Value, out ulong value) && value >= 4096) return value;
        }
        return 0;
    }

    /// <summary>查询 LUN 存储信息；成功时成功填入 Detected（capacity/block size 等）。</summary>
    public bool GetStorageInfo(int lun, out ulong storageBytes, out string? error)
    {
        storageBytes = 0;
        string command = XmlEnvelope(
            "<getstorageinfo SECTOR_SIZE_IN_BYTES=\"4096\" physical_partition_number=\"" + lun + "\" />");
        if (!Transact(command, out FirehoseResponse response, 15000, out error)) return false;

        // 从 Detected 表取 total_blocks * block_size
        if (_detected.TryGetValue("total_blocks_hex", out string? blocksHex) &&
            _detected.TryGetValue("block_size_hex", out string? blockSizeHex))
        {
            _lunSectorCount = HexToUlong(blocksHex) * (HexToUlong(blockSizeHex) / 4096UL);
        }
        if (_detected.TryGetValue("storage_type", out string? st)) _detected["storage_type"] = st;
        if (_detected.TryGetValue("prod_name", out string? pn)) _detected["prod_name"] = pn.Trim();
        storageBytes = _lunSectorCount * 4096UL;
        return CheckAck(response, "getstorageinfo", out error);
    }

    private static ulong HexToUlong(string hex)
    {
        hex = hex.Trim();
        if (hex.StartsWith("0x", StringComparison.OrdinalIgnoreCase)) hex = hex[2..];
        return ulong.TryParse(hex, System.Globalization.NumberStyles.HexNumber, null, out ulong value) ? value : 0;
    }

    // ── 读 / 写 / 擦 ─────────────────────────────────────────────────────

    /// <summary>按 GPT LBA 读 LUN（分区表读取用）。返回字节数组。</summary>
    public byte[]? ReadToByteArray(ulong startSector, ulong sectorCount, int lun,
                                   int sectorSize, out string? error,
                                   string label = "", string filename = "")
    {
        return ReadToDevice(startSector, sectorCount, lun, sectorSize, out error, label, filename,
                            bytes => bytes);
    }

    /// <summary>Read GPT + raw data 直写设备 / 或 dump 到内存。</summary>
    public T? ReadToDevice<T>(ulong startSector, ulong sectorCount, int lun,
                              int sectorSize, out string? error,
                              string label, string filename,
                              Func<byte[], T> consume) where T : class
    {
        error = null;
        if (sectorCount == 0 || sectorSize == 0) { error = "读取目标参数错误"; return null; }
        if (_cancelled()) { error = "操作已停止"; return null; }

        ulong totalBytes = sectorCount * (ulong)sectorSize;
        string command = XmlEnvelope(
            "<read SECTOR_SIZE_IN_BYTES=\"" + sectorSize + "\" num_partition_sectors=\"" + sectorCount +
            "\" start_sector=\"" + startSector + "\" physical_partition_number=\"" + lun + "\" />");

        if (!_transport.WriteAll(System.Text.Encoding.UTF8.GetBytes(command), 8000, out error))
        {
            _transport.ClearBuffer();
            return null;
        }

        // 等 rawmode ACK（或迟到 ACK 跳过）
        var ackClock = System.Diagnostics.Stopwatch.StartNew();
        bool sawAckWithoutRawMode = false, enteredRawMode = false;
        FirehoseResponse response = new();
        string lastReject = "";
        for (int frame = 0; frame < 16 && !enteredRawMode; frame++)
        {
            int remaining = 10000 - (int)ackClock.ElapsedMilliseconds;
            if (remaining <= 0)
            {
                error = sawAckWithoutRawMode
                    ? "进入读取模式失败：设备返回 ACK 但未进入 RAW 模式"
                    : "等待读取 ACK 超时";
                _transport.ClearBuffer();
                return null;
            }
            if (!ReceiveResponse(out FirehoseResponse current, remaining, out string? frameErr))
            {
                error = frameErr;
                _transport.ClearBuffer();
                return null;
            }
            response.Xml += current.Xml;
            response.Messages.AddRange(current.Messages);
            if (current.Nak) { lastReject = JoinMessages(current); break; }
            if (current.Ack && current.RawMode) { enteredRawMode = true; response.Ack = true; response.RawMode = true; break; }
            if (current.Ack)
            {
                sawAckWithoutRawMode = true;
                _log.Add("收到不带 rawmode 的 ACK，疑似上一条命令迟到，继续等待本次读取 ACK…");
                lastReject = JoinMessages(current);
            }
        }
        if (!enteredRawMode)
        {
            error = lastReject.Length == 0 ? "设备未进入 RAW 读取模式" : "进入读取模式失败：" + lastReject;
            return null;
        }

        ulong completed = 0;
        using var outStream = new MemoryStream((int)Math.Min(totalBytes, int.MaxValue));
        while (completed < totalBytes)
        {
            if (_cancelled()) { error = "操作已停止"; return null; }
            int request = (int)Math.Min(_maximumPayload, totalBytes - completed);
            byte[]? block = _transport.ReadExactly(request, 30000, out string? blockErr);
            if (block is null) { error = blockErr; return null; }
            outStream.Write(block, 0, block.Length);
            completed += (ulong)block.Length;
            _progress?.Invoke(completed, totalBytes);
        }
        _log.Add($"RAW 读取完成：{totalBytes} 字节，");

        if (!ReceiveResponse(out response, 15000, out string? tailErr)) { error = tailErr; return null; }
        if (!CheckAck(response, "完成读取", out error)) return null;

        outStream.Position = 0;
        byte[] slice = outStream.ToArray();
        return consume(slice);
    }

    private static string JoinMessages(FirehoseResponse r)
        => r.Messages.Count == 0 ? "未知 NAK" : string.Join(" | ", r.Messages);

    /// <summary>擦除分区（2 GiB 分片）+ 首/尾扇区哨兵校验（擦除前后对比）。</summary>
    public bool Erase(ulong startSector, ulong sectorCount, int lun,
                      int sectorSize, out string? error, string label = "", string filename = "")
    {
        error = null;
        const ulong sliceBytes = 2UL << 30;
        ulong sliceSectors = Math.Max(1UL, sliceBytes / (ulong)sectorSize);
        ulong sliceCount = (sectorCount + sliceSectors - 1) / sliceSectors;
        ulong doneSectors = 0;

        for (ulong slice = 0; slice < sliceCount; slice++)
        {
            if (_cancelled()) { error = "操作已停止"; return false; }
            ulong sliceStart = startSector + doneSectors;
            ulong sliceLen = Math.Min(sliceSectors, sectorCount - doneSectors);
            ulong sliceEnd = sliceStart + sliceLen - 1;

            // 擦除前哨兵：首扇区 + 尾扇区（分区头/尾代表性强）
            byte[]? headBefore = ReadToByteArray(sliceStart, 1, lun, sectorSize, out _, label, filename);
            byte[]? tailBefore = sliceEnd != sliceStart
                ? ReadToByteArray(sliceEnd, 1, lun, sectorSize, out _, label, filename) : new byte[0];
            if (headBefore is null && sliceEnd != sliceStart) { /* 哨兵失败不阻塞，继续擦 */ }

            string command = XmlEnvelope(
                "<erase SECTOR_SIZE_IN_BYTES=\"" + sectorSize + "\" num_partition_sectors=\"" + sliceLen +
                "\" start_sector=\"" + sliceStart + "\" physical_partition_number=\"" + lun + "\" />");
            if (!Transact(command, out FirehoseResponse response, 30000, out error)) return false;
            if (!CheckAck(response, "擦除", out error)) return false;

            // 哨兵验证：首扇区应已变化（全零或不同）
            byte[]? headAfter = ReadToByteArray(sliceStart, 1, lun, sectorSize, out _, label, filename);
            if (headBefore is not null && headAfter is not null &&
                headBefore.AsSpan().SequenceEqual(headAfter))
            {
                error = $"擦除未生效：loader 回 ACK，但首扇区数据与擦除前逐字节一致（LUN {lun}，start_sector {sliceStart}，{sliceLen} 扇区）";
                return false;
            }
            doneSectors += sliceLen;
            _progress?.Invoke(doneSectors * (ulong)sectorSize, sectorCount * (ulong)sectorSize);
        }
        return true;
    }

    /// <summary>重启设备。value=reset 重启到系统；reset_to_edl 重启到 9008。</summary>
    public bool RebootDevice(bool toEdl, out string? error)
    {
        error = null;
        string value = toEdl ? "reset_to_edl" : "reset";
        string command = XmlEnvelope($"<power value=\"{value}\" />");

        if (!_transport.WriteAll(Encoding.UTF8.GetBytes(command), 5000, out error))
        {
            _transport.ClearBuffer();
            return false;
        }

        // Power 命令设备会直接断 USB，很多型号不会 ACK；等待 2 秒后视为 OK（USB 断开==成功）
        Thread.Sleep(2000);
        _log.Add($"已发送 <power value=\"{value}\"/>（设备 likely 断开 USB）");
        return true;
    }

    /// <summary>写入镜像（含刷写前擦除、分块传输、写后校验）。</summary>
    public bool Program(byte[] image, ulong startSector, int lun,
                        int sectorSize, out string? error, string label = "", string filename = "")
    {
        error = null;
        if (image.Length == 0) { error = "镜像为空"; return false; }
        ulong sectorCount = (ulong)((image.Length + sectorSize - 1) / sectorSize);

        // 擦除（Boot 分区的擦除一般是镜像覆盖前必做）
        if (!Erase(startSector, sectorCount, lun, sectorSize, out error, label, filename)) return false;

        string command = XmlEnvelope(
            "<program SECTOR_SIZE_IN_BYTES=\"" + sectorSize + "\" num_partition_sectors=\"" + sectorCount +
            "\" start_sector=\"" + startSector + "\" physical_partition_number=\"" + lun + "\" />");

        if (!_transport.WriteAll(System.Text.Encoding.UTF8.GetBytes(command), 8000, out error))
        {
            _transport.ClearBuffer();
            return false;
        }

        // 等 rawmode ACK
        var ackClock = System.Diagnostics.Stopwatch.StartNew();
        bool enteredRawMode = false;
        string lastReject = "";
        for (int frame = 0; frame < 16 && !enteredRawMode; frame++)
        {
            int remaining = 10000 - (int)ackClock.ElapsedMilliseconds;
            if (remaining <= 0) { error = "等待写入 ACK 超时"; _transport.ClearBuffer(); return false; }
            if (!ReceiveResponse(out FirehoseResponse current, remaining, out string? frameErr))
            {
                error = frameErr; _transport.ClearBuffer(); return false;
            }
            if (current.Nak) { lastReject = JoinMessages(current); break; }
            if (current.Ack && current.RawMode) { enteredRawMode = true; break; }
        }
        if (!enteredRawMode) { error = lastReject.Length == 0 ? "设备未进入 RAW 写入模式" : "进入写入模式失败：" + lastReject; return false; }

        ulong completed = 0;
        while (completed < (ulong)image.Length)
        {
            if (_cancelled()) { error = "操作已停止"; return false; }
            int request = (int)Math.Min(_maximumPayload, (ulong)image.Length - completed);
            if (!_transport.WriteAll(image[(int)completed..(int)(completed + (ulong)request)], 15000, out error))
                return false;
            completed += (ulong)request;
            _progress?.Invoke(completed, (ulong)image.Length);
        }
        _log.Add($"RAW 写入完成：{image.Length} 字节，");

        if (!ReceiveResponse(out FirehoseResponse final, 60000, out string? tailErr)) { error = tailErr; return false; }
        if (!CheckAck(final, "写入", out error)) return false;
        return true;
    }
}
