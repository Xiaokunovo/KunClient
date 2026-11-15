// ─────────────────────────────────────────────────────────────────────────────
//  MtkDaFile —— MTK DA 文件（MTK_AllInOne_DA.bin / MTK_DA_*.bin）解析与 EMI 提取
//    · 结构（来源：mtkclient DA/daconfig.py parse_da_loader）：
//        0x00..0x68 文件头（"MTK_DA_v6" / "MTK_DOWNLOAD_AGENT"）
//        0x68..0x6C u32 LE = DA 条目数
//        0x6C...   DA 条目表（每条 0xDC 新式 / 0xD8 旧式）
//    · region 下标语义：[1] = DA1（SEND_DA + JUMP_DA）；[2] = DA2（BOOT_TO 引导）
//    · 纯解析，无 IO 副作用（readRegion 除外）；合成 DA 文件可做单测
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;

namespace KunClient.WinUI.Engine.Mtk;

internal sealed class DaRegion
{
    public uint Buf { get; set; }
    public uint Len { get; set; }
    public uint StartAddr { get; set; }
    public uint StartOffset { get; set; }
    public uint SigLen { get; set; }

    public bool IsSane(ulong fileSize) =>
        Len != 0 && SigLen <= Len && (ulong)Buf + Len <= fileSize;
}

internal sealed class DaEntry
{
    public ushort Magic { get; set; }
    public ushort HwCode { get; set; }
    public ushort HwSubCode { get; set; }
    public ushort HwVersion { get; set; }
    public ushort SwVersion { get; set; }
    public ushort Pagesize { get; set; }
    public ushort EntryRegionIndex { get; set; }
    public ushort EntryRegionCount { get; set; }
    public bool V6 { get; set; }
    public bool Legacy { get; set; }
    public List<DaRegion> Regions { get; } = new();

    public DaRegion? RegionAt(int index) =>
        index >= 0 && index < Regions.Count ? Regions[index] : null;

    public DaRegion? Da1 => RegionAt(1);
    public DaRegion? Da2 => RegionAt(2);
}

internal static class DaFile
{
    private const ulong kDaEntryRegionBytes = 20;   // 5 × u32

    private static ushort RdU16(byte[] buf, int offset)
    {
        if (offset < 0 || offset + 2 > buf.Length) return 0;
        return (ushort)(buf[offset] | (buf[offset + 1] << 8));
    }

    private static uint RdU32(byte[] buf, int offset)
    {
        if (offset < 0 || offset + 4 > buf.Length) return 0;
        return (uint)(buf[offset] | (buf[offset + 1] << 8) | (buf[offset + 2] << 16) | (buf[offset + 3] << 24));
    }

    public static bool LooksLikeDaFile(string path, out string? error)
    {
        error = null;
        try
        {
            using var fs = File.OpenRead(path);
            byte[] head = new byte[0x30];
            int n = fs.Read(head, 0, head.Length);
            if (n > 0 && (Contains(head, n, "MTK_DOWNLOAD_AGENT") || Contains(head, n, "MTK_DA"))) return true;

            error = $"{Path.GetFileName(path)} 不像 DA 文件（头部没找到 MTK_DOWNLOAD_AGENT / MTK_DA 标识）";
            return false;
        }
        catch (Exception ex)
        {
            error = $"无法打开 {path}：{ex.Message}";
            return false;
        }
    }

    private static bool Contains(byte[] buf, int len, string marker)
    {
        byte[] needle = System.Text.Encoding.ASCII.GetBytes(marker);
        for (int i = 0; i + needle.Length <= len; i++)
        {
            bool match = true;
            for (int j = 0; j < needle.Length; j++)
                if (buf[i + j] != needle[j]) { match = false; break; }
            if (match) return true;
        }
        return false;
    }

    public static bool Parse(string path, out List<DaEntry> entries, out string? error)
    {
        entries = new List<DaEntry>();
        error = null;

        try
        {
            using var fs = File.OpenRead(path);
            ulong fileSize = (ulong)fs.Length;
            if (fileSize < MtkConst.DaEntryTableOffset + MtkConst.DaEntrySize)
            {
                error = $"{Path.GetFileName(path)} 太小（{fileSize} 字节），不像 DA 文件";
                return false;
            }

            byte[] head = new byte[MtkConst.DaFileHeaderSize];
            int headRead = fs.Read(head, 0, head.Length);
            if (headRead != head.Length) { error = "读取 DA 文件头失败"; return false; }
            bool v6 = Contains(head, head.Length, "MTK_DA_v6");

            byte[] countRaw = new byte[4];
            if (fs.Read(countRaw, 0, 4) != 4) { error = "读取 DA 条目数失败"; return false; }
            uint countDa = (uint)(countRaw[0] | (countRaw[1] << 8) | (countRaw[2] << 16) | (countRaw[3] << 24));
            if (countDa == 0 || countDa > 256)
            {
                error = $"DA 条目数异常：{countDa}";
                return false;
            }

            // 新式/旧式条目长度：用「第二个条目」的 magic 位置判定
            bool legacy = false;
            fs.Seek(MtkConst.DaEntryTableOffset + MtkConst.DaEntrySizeLegacy, SeekOrigin.Begin);
            byte[] probe = new byte[2];
            if (fs.Read(probe, 0, 2) == 2 && probe[0] == 0xDA && probe[1] == 0xDA) legacy = true;
            uint entrySize = legacy ? MtkConst.DaEntrySizeLegacy : MtkConst.DaEntrySize;

            for (uint index = 0; index < countDa; index++)
            {
                ulong offset = MtkConst.DaEntryTableOffset + (ulong)index * entrySize;
                if (offset + entrySize > fileSize) break;
                fs.Seek((long)offset, SeekOrigin.Begin);
                byte[] record = new byte[entrySize];
                if (fs.Read(record, 0, (int)entrySize) != (int)entrySize) break;

                DaEntry entry = new()
                {
                    Legacy = legacy,
                    V6 = v6,
                    Magic = RdU16(record, 0x00),
                    HwCode = RdU16(record, 0x02),
                    HwSubCode = RdU16(record, 0x04),
                    HwVersion = RdU16(record, 0x06),
                };

                int pos = legacy ? 0x08 : 0x0C;
                if (!legacy) entry.SwVersion = RdU16(record, 0x08);
                entry.Pagesize = RdU16(record, pos); pos += 2;
                pos += 2;   // reserved3
                entry.EntryRegionIndex = RdU16(record, pos); pos += 2;
                entry.EntryRegionCount = RdU16(record, pos); pos += 2;

                if (entry.Magic != MtkConst.DaEntryMagic) continue;
                if (entry.EntryRegionCount == 0) continue;
                if (pos + (int)(entry.EntryRegionCount * kDaEntryRegionBytes) > record.Length) continue;  // region 表越界，跳过

                for (int r = 0; r < entry.EntryRegionCount; r++)
                {
                    int baseOffset = pos + r * (int)kDaEntryRegionBytes;
                    entry.Regions.Add(new DaRegion
                    {
                        Buf = RdU32(record, baseOffset + 0x00),
                        Len = RdU32(record, baseOffset + 0x04),
                        StartAddr = RdU32(record, baseOffset + 0x08),
                        StartOffset = RdU32(record, baseOffset + 0x0C),
                        SigLen = RdU32(record, baseOffset + 0x10),
                    });
                }
                entries.Add(entry);
            }

            if (entries.Count == 0)
            {
                error = $"{Path.GetFileName(path)} 里没有可用的 DA 条目（magic 0xDADA 未命中）";
                return false;
            }
            return true;
        }
        catch (Exception ex)
        {
            error = $"解析 DA 文件失败：{ex.Message}";
            return false;
        }
    }

    public static bool ReadRegion(string path, DaRegion region, out byte[] outData, out string? error)
    {
        outData = Array.Empty<byte>();
        error = null;

        try
        {
            using var fs = File.OpenRead(path);
            ulong fileSize = (ulong)fs.Length;
            if (!region.IsSane(fileSize))
            {
                error = $"DA region 越界（offset=0x{region.Buf:X} len=0x{region.Len:X} 文件=0x{fileSize:X}）";
                return false;
            }
            fs.Seek(region.Buf, SeekOrigin.Begin);
            outData = new byte[region.Len];
            if (fs.Read(outData, 0, (int)region.Len) != (int)region.Len)
            {
                error = "读取 DA region 不完整";
                return false;
            }
            return true;
        }
        catch (Exception ex)
        {
            error = $"读取 DA region 失败：{ex.Message}";
            return false;
        }
    }

    public static DaEntry? PickForHwCode(List<DaEntry> entries, ushort hwCode, out string? why)
    {
        DaEntry? best = null;
        foreach (DaEntry entry in entries)
        {
            if (entry.HwCode != hwCode) continue;
            if (entry.Da1 is null || entry.Da2 is null) continue;
            if (best is null) { best = entry; continue; }
            if (entry.HwVersion > best.HwVersion
                || (entry.HwVersion == best.HwVersion && entry.SwVersion > best.SwVersion))
                best = entry;
        }
        if (best is not null) { why = null; return best; }

        string available = entries.Count == 0 ? "空" : string.Join(", ", entries.Select(e => $"0x{e.HwCode:X4}"));
        why = $"DA 文件里没有 hw code 0x{hwCode:X4} 的条目（现有：{available}）";
        return null;
    }

    /// <summary>从 preloader 镜像抠 DRAM 参数（EMI）。两种形态（对齐 Qt extractEmiFromPreloader）。</summary>
    public static byte[] ExtractEmiFromPreloader(byte[] preloaderData)
    {
        byte[] data = preloaderData;

        byte[] emiMagic = { 0x4D, 0x4D, 0x4D, 0x01, 0x38, 0x00, 0x00, 0x00 };
        int idx = IndexOf(data, emiMagic);
        if (idx >= 0)
        {
            data = data[idx..];
            if (data.Length < 0x30) return Array.Empty<byte>();
            uint mlen = RdU32(data, 0x20);
            uint siglen = RdU32(data, 0x2C);
            if (mlen <= siglen || mlen > (uint)data.Length) return Array.Empty<byte>();
            data = data[..(int)(mlen - siglen)];

            if (data.Length < 4) return Array.Empty<byte>();
            uint dramsize = RdU32(data, data.Length - 4);
            if (dramsize == 0)
            {
                if (data.Length <= 0x800) return Array.Empty<byte>();
                data = data[..(data.Length - 0x800)];
                dramsize = RdU32(data, data.Length - 4);
            }
            int start = data.Length - (int)dramsize - 4;
            if (dramsize == 0 || start < 0) return Array.Empty<byte>();
            return data[start..(start + (int)dramsize)];
        }

        byte[] bldr = System.Text.Encoding.ASCII.GetBytes("MTK_BLOADER_INFO_v");
        int bldrIdx = IndexOf(data, bldr);
        if (bldrIdx < 0) return Array.Empty<byte>();
        if (bldrIdx == 0) return data;   // xflash 体系：整个 data 就是 EMI

        byte[] binMagic = System.Text.Encoding.ASCII.GetBytes("MTK_BIN");
        int binIdx = IndexOf(data, binMagic);
        if (binIdx >= 0 && binIdx + 0xC < data.Length) return data[(binIdx + 0xC)..];
        return Array.Empty<byte>();
    }

    private static int IndexOf(byte[] haystack, byte[] needle)
    {
        for (int i = 0; i + needle.Length <= haystack.Length; i++)
        {
            bool match = true;
            for (int j = 0; j < needle.Length; j++)
                if (haystack[i + j] != needle[j]) { match = false; break; }
            if (match) return i;
        }
        return -1;
    }
}
