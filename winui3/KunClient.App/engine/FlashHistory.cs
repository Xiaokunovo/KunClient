// ─────────────────────────────────────────────────────────────────────────────
//  FlashHistory —— 刷机历史（对齐 Qt kc/diag/FlashHistory）
//    · 每条记录：时间/工具/概要/结果（成功/失败）
//    · 落盘位置：CustomerState/KunClientState/flash-history.json（保留最近 100 条）
//    · Append/List/Count/Clear/FilePath，对外是集合接口，无线程外访问
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Linq;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace KunClient.WinUI.Engine;

internal sealed record FlashHistoryEntry(
    string Tool,
    string Summary,
    string Result,          // "ok" / "fail" / "cancel"
    DateTimeOffset AtUtc);

internal static class FlashHistory
{
    public const int MaxRecords = 100;
    private static readonly object Sync = new();

    public static string FilePath => Path.Combine(AppStatePaths.Root(), "flash-history.json");

    public static bool Append(string tool, string summary, string result)
    {
        if (string.IsNullOrWhiteSpace(tool) || string.IsNullOrWhiteSpace(summary)) return false;
        lock (Sync)
        {
            List<FlashHistoryEntry> list = LoadAllInternal();
            list.Insert(0, new FlashHistoryEntry(tool, summary, result, DateTimeOffset.UtcNow));
            while (list.Count > MaxRecords) list.RemoveAt(list.Count - 1);
            return Save(list);
        }
    }

    public static IReadOnlyList<FlashHistoryEntry> LoadAll()
    {
        lock (Sync) return LoadAllInternal();
    }

    public static int Count
    {
        get { lock (Sync) return LoadAllInternal().Count; }
    }

    public static bool Clear()
    {
        lock (Sync) return Save(new List<FlashHistoryEntry>());
    }

    private static List<FlashHistoryEntry> LoadAllInternal()
    {
        try
        {
            byte[]? raw = AppStatePaths.ReadAll(FilePath);
            if (raw is null) return new List<FlashHistoryEntry>();
            string text = System.Text.Encoding.UTF8.GetString(raw);
            if (string.IsNullOrWhiteSpace(text)) return new List<FlashHistoryEntry>();

            JsonNode? root = JsonNode.Parse(text);
            if (root is not JsonArray array) return new List<FlashHistoryEntry>();

            var list = new List<FlashHistoryEntry>();
            foreach (JsonNode? item in array)
            {
                try
                {
                    string tool = (item?["tool"])?.GetValue<string>() ?? "";
                    string summary = (item?["summary"])?.GetValue<string>() ?? "";
                    string result = (item?["result"])?.GetValue<string>() ?? "ok";
                    string atRaw = (item?["at"])?.GetValue<string>() ?? "";
                    DateTimeOffset at = DateTimeOffset.TryParse(atRaw, out DateTimeOffset parsed) ? parsed : DateTimeOffset.UtcNow;
                    if (tool.Length > 0)
                        list.Add(new FlashHistoryEntry(tool, summary, result, at));
                }
                catch { /* 单行损坏跳过 */ }
            }
            return list;
        }
        catch { return new List<FlashHistoryEntry>(); }
    }

    private static bool Save(List<FlashHistoryEntry> list)
    {
        try
        {
            string path = FilePath;
            string? dir = Path.GetDirectoryName(path);
            if (!string.IsNullOrEmpty(dir)) Directory.CreateDirectory(dir);

            var array = new JsonArray();
            foreach (FlashHistoryEntry e in list)
            {
                array.Add(new JsonObject
                {
                    ["tool"] = e.Tool,
                    ["summary"] = e.Summary,
                    ["result"] = e.Result,
                    ["at"] = e.AtUtc.UtcDateTime.ToString("O"),
                });
            }
            byte[] bytes = System.Text.Encoding.UTF8.GetBytes(array.ToJsonString(new JsonSerializerOptions { WriteIndented = false }));
            return AppStatePaths.WriteAtomic(path, bytes);
        }
        catch { return false; }
    }
}
