// ─────────────────────────────────────────────────────────────────────────────
//  ScatterParser —— MTK scatter / v6 XML 解析（对齐 Qt ScatterParser.{h,cpp}）
//    · 支持经典 `partition_index:` 风格的 .txt 与 v6 XML
//    · 字段名大小写不敏感；字段前 "- " 前缀兼容；BINREGION/PROTECTED 记为受保护分区
//    · 无 partition_name 的分区块跳过并告警（不判死整包）
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Text;
using System.Xml.Linq;

namespace KunClient.WinUI.Engine.Mtk;

internal static class ScatterParser
{
    private static readonly HashSet<string> PartitionFields = new()
    {
        "partition_name", "file_name", "is_download", "physical_start_addr",
        "partition_size", "region", "storage", "operation_type", "is_reserved",
        "linear_start_addr", "type", "reserve",
    };

    private static bool IsTrueText(string? value)
    {
        string v = value?.Trim().ToLowerInvariant() ?? "";
        return v is "true" or "yes" or "1";
    }

    private static string StripBom(string text) =>
        text.Length > 0 && text[0] == '\uFEFF' ? text[1..] : text;

    public static bool ParseNumber(string? text, out ulong outValue)
    {
        outValue = 0;
        string t = text?.Trim() ?? "";
        if (t.Length == 0) return false;
        try
        {
            if (t.StartsWith("0x", StringComparison.OrdinalIgnoreCase))
                outValue = Convert.ToUInt64(t[2..], 16);
            else
                outValue = ulong.Parse(t);
            return true;
        }
        catch { return false; }
    }

    private static void FinalizeFiles(ScatterInfo info, string baseDir)
    {
        foreach (ScatterPartition part in info.Partitions)
        {
            if (part.FileName.Length == 0) continue;
            string abs = Path.GetFullPath(Path.Combine(baseDir, part.FileName));
            part.AbsoluteFilePath = abs;
            part.FileExists = File.Exists(abs);
        }
    }

    public static ScatterInfo ParseFile(string filePath)
    {
        string text;
        try
        {
            text = File.ReadAllText(filePath, Encoding.UTF8);
        }
        catch (Exception ex)
        {
            return new ScatterInfo { ErrorMessage = $"无法打开 scatter 文件：{ex.Message}" };
        }

        string baseDir = Path.GetDirectoryName(Path.GetFullPath(filePath)) ?? "";
        if (filePath.EndsWith(".xml", StringComparison.OrdinalIgnoreCase))
            return ParseXmlText(text, baseDir);
        return ParseClassicText(text, baseDir);
    }

    public static ScatterInfo ParseClassicText(string text, string baseDir)
    {
        var info = new ScatterInfo();
        string body = StripBom(text);
        int current = -1;

        foreach (string rawLine in body.Split('\n'))
        {
            string line = rawLine.Replace("\r", "").Trim();
            if (line.Length == 0 || line.StartsWith('#')) continue;

            string bodyText = line;
            if (bodyText.StartsWith("- ", StringComparison.Ordinal))
                bodyText = bodyText[2..].Trim();

            int colon = bodyText.IndexOf(':');
            if (colon < 0) continue;
            string key = bodyText[..colon].Trim().ToLowerInvariant();
            string value = bodyText[(colon + 1)..].Trim();

            if (key == "partition_index")
            {
                info.Partitions.Add(new ScatterPartition { IsDownload = true, Enabled = true });
                current = info.Partitions.Count - 1;
                continue;
            }

            if (current >= 0 && PartitionFields.Contains(key))
            {
                ScatterPartition part = info.Partitions[current];
                switch (key)
                {
                    case "partition_name": part.Name = value; break;
                    case "file_name": part.FileName = value; break;
                    case "is_download": part.IsDownload = IsTrueText(value); part.Enabled = part.IsDownload; break;
                    case "physical_start_addr": if (ParseNumber(value, out ulong sa)) part.StartAddress = sa; break;
                    case "partition_size": if (ParseNumber(value, out ulong sz)) part.Size = sz; break;
                    case "region": part.Region = value; break;
                    case "storage": part.Storage = MtkNames.StorageTypeFromName(value); break;
                    case "operation_type":
                        part.OperationType = value.ToUpperInvariant();
                        if (part.OperationType.Contains("BINREGION") || part.OperationType.Contains("PROTECTED"))
                            info.ProtectedParts.Add(part.Name);
                        break;
                    case "is_reserved": part.IsReserved = IsTrueText(value); break;
                }
                continue;
            }

            // 顶层通用字段；不在分区块里 ⇒ 分区块结束
            current = -1;
            if (key == "platform" || key == "chip_name") info.ChipName = value;
            else if (key == "storage")
            {
                info.StorageName = value;
                info.Storage = MtkNames.StorageTypeFromName(value);
            }
        }

        if (info.Partitions.Count == 0)
        {
            info.ErrorMessage = "scatter 中未找到任何分区（partition_index）";
            return info;
        }
        DropUnnamedPartitions(info);

        FinalizeFiles(info, baseDir);
        info.Valid = true;
        return info;
    }

    public static ScatterInfo ParseXmlText(string text, string baseDir)
    {
        var info = new ScatterInfo();
        XDocument doc;
        try { doc = XDocument.Parse(StripBom(text)); }
        catch (Exception ex)
        {
            info.ErrorMessage = "XML 解析失败：" + ex.Message;
            return info;
        }

        ScatterPartition? current = null;
        void FlushCurrent()
        {
            if (current is not null) info.Partitions.Add(current);
            current = null;
        }

        foreach (XElement e in doc.Descendants())
        {
            string tag = e.Name.LocalName.Trim().ToLowerInvariant();
            switch (tag)
            {
                case "platform": info.ChipName = e.Value.Trim(); break;
                case "skip_pt_operate": info.SkipPtOperation = e.Value.Trim().Equals("TRUE", StringComparison.OrdinalIgnoreCase); break;
                case "storage_type":
                {
                    string name = e.Attribute("name")?.Value?.Trim() ?? "";
                    info.StorageName = name;
                    info.Storage = MtkNames.StorageTypeFromName(name);
                    break;
                }
                case "partition_index":
                    FlushCurrent();
                    current = new ScatterPartition { IsDownload = true, Enabled = true };
                    break;
                case "is_download" when current is not null:
                    current.IsDownload = IsTrueText(e.Value);
                    current.Enabled = current.IsDownload;
                    break;
                case "partition_name" when current is not null: current.Name = e.Value.Trim(); break;
                case "physical_start_addr" when current is not null: if (ParseNumber(e.Value, out ulong sa2)) current.StartAddress = sa2; break;
                case "partition_size" when current is not null: if (ParseNumber(e.Value, out ulong sz2)) current.Size = sz2; break;
                case "region" when current is not null: current.Region = e.Value.Trim(); break;
                case "file_name" when current is not null: current.FileName = e.Value.Trim(); break;
                case "operation_type" when current is not null:
                    current.OperationType = e.Value.Trim().ToUpperInvariant();
                    if (current.OperationType.Contains("BINREGION") || current.OperationType.Contains("PROTECTED"))
                        info.ProtectedParts.Add(current.Name);
                    break;
                case "storage" when current is not null: current.Storage = MtkNames.StorageTypeFromName(e.Value); break;
                case "is_reserved" when current is not null: current.IsReserved = IsTrueText(e.Value); break;
            }
        }
        FlushCurrent();

        if (info.Partitions.Count == 0)
        {
            info.ErrorMessage = "XML scatter 中未找到任何 PARTITION_INDEX";
            return info;
        }
        DropUnnamedPartitions(info);

        FinalizeFiles(info, baseDir);
        info.Valid = true;
        return info;
    }

    private static void DropUnnamedPartitions(ScatterInfo info)
    {
        var kept = new List<ScatterPartition>(info.Partitions.Count);
        foreach (ScatterPartition p in info.Partitions)
        {
            if (p.Name.Length == 0)
            {
                info.Warnings.Add("已跳过 1 个没有 partition_name 的分区块");
                continue;
            }
            kept.Add(p);
        }
        info.Partitions.Clear();
        info.Partitions.AddRange(kept);
        if (info.Partitions.Count == 0)
            info.ErrorMessage = "scatter 中没有可用的分区（全部缺少 partition_name）";
    }
}
