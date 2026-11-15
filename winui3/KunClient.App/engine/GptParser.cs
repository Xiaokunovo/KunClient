// ─────────────────────────────────────────────────────────────────────────────
//  GptParser — 纯 C# GPT 分区表解析（不依赖 adb；可被 GPT 读/写/恢复各路径共用）
//    · 头在扇区 1（"EFI PART"）；分区项在头指定的 entry LBA 处
//    · 支持 512 / 4096 字节扇区（SniffSectorSize 自动嗅探）
// ─────────────────────────────────────────────────────────────────────────────
using System;
using System.Collections.Generic;
using System.Linq;
using System.Text;

namespace KunClient.WinUI.Engine;

internal sealed record GptEntryInfo(ulong FirstLba, ulong LastLba, ulong Attributes,
    string UniqueGuid, string Name, ulong SizeBytes);

internal static class GptParser
{
    private const int GptMaxEntries = 128;

    public static int SniffSectorSize(byte[] head)
    {
        if (head.Length >= 520 && Encoding.ASCII.GetString(head, 512, 8) == "EFI PART") return 512;
        if (head.Length >= 4104 && Encoding.ASCII.GetString(head, 4096, 8) == "EFI PART") return 4096;
        return 0;
    }

    public static List<GptEntryInfo> ParseGpt(byte[] head, int sectorSize)
    {
        var entries = new List<GptEntryInfo>();
        int gptHeaderOffset = sectorSize;              // EFI PART at sector 1

        if (head.Length < gptHeaderOffset + 92 ||
            Encoding.ASCII.GetString(head, gptHeaderOffset, 8) != "EFI PART")
            return entries;

        // GPT 头字段：分区项 LBA(u64 @72) / 分区项数量(u32 @80) / 分区项大小(u32 @84)
        ulong entryStartLba = ReadU64Le(head, gptHeaderOffset + 72);
        uint numEntries = ReadU32Le(head, gptHeaderOffset + 80);
        uint entrySize = ReadU32Le(head, gptHeaderOffset + 84);

        int count = (int)Math.Min(numEntries, GptMaxEntries);
        if (entrySize < 128 || count <= 0) return entries;

        long entriesOffset = checked((long)(entryStartLba * (ulong)sectorSize));
        if (entriesOffset <= 0 || entriesOffset >= head.Length) return entries;

        for (int i = 0; i < count; i++)
        {
            long offset = entriesOffset + (long)i * entrySize;
            if (offset + 128 > head.Length) break;

            int o = (int)offset;
            byte[] typeGuid = head[o..(o + 16)];
            if (typeGuid.All(b => b == 0)) continue;            // 空项
            ulong firstLba = ReadU64Le(head, o + 32);
            ulong lastLba = ReadU64Le(head, o + 40);
            if (lastLba < firstLba) continue;

            ulong attrs = ReadU64Le(head, o + 48);
            byte[] uniq = head[(o + 16)..(o + 32)];
            string guid = ToGuidString(uniq);
            string name = Encoding.Unicode.GetString(head, o + 56, 72).TrimEnd('\0');

            entries.Add(new GptEntryInfo(firstLba, lastLba, attrs, guid, name,
                (lastLba - firstLba + 1) * (ulong)sectorSize));
        }
        return entries;
    }

    private static ulong ReadU64Le(byte[] b, int o)
    {
        ulong v = 0;
        for (int i = 7; i >= 0; i--) v = (v << 8) | b[o + i];
        return v;
    }

    private static uint ReadU32Le(byte[] b, int o)
        => (uint)(b[o] | (b[o + 1] << 8) | (b[o + 2] << 16) | (b[o + 3] << 24));

    private static string ToGuidString(byte[] guid)
    {
        // GPT 存储：前三段 little-endian（dword/word/word），后八字节原样
        uint d1 = ReadU32Le(guid, 0);
        ushort d2 = BitConverter.ToUInt16(guid, 4);
        ushort d3 = BitConverter.ToUInt16(guid, 6);
        string d4a = string.Concat(guid[8..10].Select(b => b.ToString("X2")));
        string d4b = string.Concat(guid[10..16].Select(b => b.ToString("X2")));
        return $"{d1:X8}-{d2:X4}-{d3:X4}-{d4a}-{d4b}";
    }
}
