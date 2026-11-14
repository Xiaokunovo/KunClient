using System.Runtime.InteropServices;
using System.Security.Cryptography;

namespace KunClient.WinUI.Engine;

/// <summary>Sahara 协议包编解码（原生引擎桥）。</summary>
public static class Sahara
{
    public static byte[] HelloResponse(uint mode = 3, uint version = 3, uint minVersion = 3)
    {
        var buf = new byte[48];
        NativeMethods.kc_sahara_hello_response(mode, version, minVersion, buf);
        return buf;
    }

    public static string Hex(byte[] data, int count) =>
        BitConverter.ToString(data, 0, count).Replace('-', ' ');
}

/// <summary>C++ 引擎桥高层封装（含异常转 bool）。</summary>
public static class EngineBridge
{
    public static string? TryVersion()
    {
        try { return Marshal.PtrToStringUTF8(NativeMethods.kc_engine_version()); }
        catch { return null; }
    }

    /// <summary>返回 (ok, hex)。ok=false 表示引擎不可用或计算失败。</summary>
    public static (bool ok, string hex) Sha256File(string path)
    {
        try
        {
            var hash = new byte[32];
            if (NativeMethods.kc_engine_sha256_file(path, hash) != 0) return (false, "");
            return (true, Convert.ToHexString(hash).ToLowerInvariant());
        }
        catch { return (false, ""); }
    }

    /// <summary>CRC32（IEEE，断点续传块校验）。</summary>
    public static uint Crc32(byte[] data) => NativeMethods.kc_engine_crc32(data, (uint)data.Length);

    /// <summary>分段计划（默认 4 MiB 段，最多 8 段）。返回 (start, end_inclusive) 或 null。</summary>
    public static (ulong start, ulong end)[]? RangePlan(ulong totalBytes, ulong preferredSegmentBytes = 4UL * 1024 * 1024)
    {
        var ranges = new NativeMethods.Range[16];
        int rc = NativeMethods.kc_engine_range_plan(totalBytes, preferredSegmentBytes, ranges, 16);
        if (rc <= 0) return null;
        var arr = new (ulong start, ulong end)[rc];
        for (int i = 0; i < rc; i++) arr[i] = (ranges[i].firstLba, ranges[i].lastLba);
        return arr;
    }

    /// <summary>Firehose configure 帧（原生引擎构造的真字节）。</summary>
    public static string BuildFirehoseConfigure(
        string storageType, string target, uint maxPayloadBytes = 1048576, uint sectorSize = 4096)
    {
        var buf = new byte[512];
        int rc = NativeMethods.kc_firehose_build_configure(storageType, target, maxPayloadBytes, sectorSize, buf, (uint)buf.Length);
        return rc <= 1 ? "" : System.Text.Encoding.ASCII.GetString(buf, 0, rc - 1);
    }

    /// <summary>解析 Firehose ACK/NAK：1=ACK，0=NAK，-1=无法识别。</summary>
    public static int ParseFirehoseAck(string xml)
    {
        NativeMethods.kc_firehose_parse_response(xml, (uint)xml.Length, out int ack);
        return ack;
    }

    /// <summary>交叉验证：本机引擎计算的 SHA-256 与 .NET 自带实现应一致。</summary>
    public static (bool ok, string detail) CrossCheck(string path)
    {
        var (ok, hex) = Sha256File(path);
        if (!ok) return (false, "引擎不可用或文件不可读");
        using var sha = SHA256.Create();
        using var fs = System.IO.File.OpenRead(path);
        var managedHex = Convert.ToHexString(sha.ComputeHash(fs)).ToLowerInvariant();
        return (managedHex == hex, $"engine={hex[..16]}… dotnet={managedHex[..16]}… 一致={managedHex == hex}");
    }
}
