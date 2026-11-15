// ─────────────────────────────────────────────────────────────────────────────
//  Diagnostics —— 本机诊断包 / 日志上传（端点 /api/v2/client/logs；与 Qt LogUploadService 同口径）
//    · GenerateReport：抓 OS / .NET / 本工具版本 / 订阅状态 / 最近 25 条刷机历史 → 桌面 .txt
//      纯本地，不出网，用作附件或自己分析
//    · UploadDiagnostic：两步走（握手 + 签名 POST），body 走 A256GCM 加密
//      body = { build, note, meta, files:[{name,size,content(base64)}] }
//      限制与服务端同源：≤5 文件，≤1MB 单文件，≤2MB 合计，note ≤ 500 字
//      outcome 分类（ok/notLoggedIn/rateLimit/tooLarge/serverError/network = 退出码由调用方处理）
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;
using System.Threading.Tasks;
using System.Runtime;
using System.Reflection;
using System.Runtime.InteropServices;

namespace KunClient.WinUI.Engine;

internal static class Diagnostics
{
    public sealed record Report(string FilePath, string Summary);

    public static bool GenerateReport(out Report? report, out string? error)
    {
        report = null;
        error = null;
        try
        {
            var auth = CliBridge.ReadAuth();
            var sub = CliBridge.ReadSubscription();

            string os = RuntimeInformation.OSDescription;
            string osArch = RuntimeInformation.OSArchitecture.ToString();
            string framework = RuntimeInformation.FrameworkDescription;
            string now = DateTimeOffset.Now.ToString("yyyy-MM-dd HH:mm:ss zzz");

            var sb = new StringBuilder();
            sb.AppendLine("KunClient 诊断报告");
            sb.AppendLine("=" + new string('=', 40));
            sb.AppendLine($"生成时间：{now}");
            sb.AppendLine($"操作系统：{os} ({osArch})");
            sb.AppendLine($".NET 运行时：{framework}");
            sb.AppendLine($"工具版本：2.4.0");
            sb.AppendLine($"内部引擎版本：{TryTryEngineVersion()}");
            sb.AppendLine();
            sb.AppendLine("账号 / 订阅");
            sb.AppendLine($"  已登录：{auth.LoggedIn}");
            sb.AppendLine($"  用户名：{auth.UserName ?? "-"}（{auth.Role ?? "-"}）");
            sb.AppendLine($"  VIP 等级：{auth.VipLevelLabel}（{auth.VipExpireAt}）");
            sb.AppendLine($"  licensed：{auth.Licensed}");
            sb.AppendLine($"  订阅状态：{(sub is null ? "不可用" : $"{sub.Status}（剩余 {sub.DaysLeft} 天）")}");
            sb.AppendLine();
            sb.AppendLine("设备 / 环境");
            sb.AppendLine($"  处理器架构：{RuntimeInformation.ProcessArchitecture}");
            sb.AppendLine($"  处理器数：{Environment.ProcessorCount}");
            sb.AppendLine($"  工作目录：{Directory.GetCurrentDirectory()}");
            sb.AppendLine($"  状态目录：{AppStatePaths.Root()}");
            sb.AppendLine();

            // 刷机历史前 25 条
            var history = FlashHistory.LoadAll();
            sb.AppendLine("最近 25 条刷机记录");
            int idx = 0;
            foreach (FlashHistoryEntry entry in history.Take(25))
            {
                sb.AppendLine($"  [{idx++}] {entry.AtUtc.LocalDateTime:yyyy-MM-dd HH:mm:ss} {entry.Tool,-8} {entry.Result,-4} — {entry.Summary}");
            }
            if (history.Count == 0) sb.AppendLine("  （暂无记录）");

            string desk = Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);
            string path = System.IO.Path.Combine(desk, $"KunClient-DiagReport-{DateTimeOffset.Now:yyyyMMdd-HHmmss}.txt");
            File.WriteAllText(path, sb.ToString(), new UTF8Encoding(false));

            string summary = $"OS={os} · {auth.UserName ?? "-"}/{auth.Role ?? "-"} · 许可证={auth.Licensed} · 刷写历史={history.Count} 条";
            report = new Report(path, summary);
            return true;
        }
        catch (Exception ex)
        {
            error = "生成诊断报告失败：" + ex.Message;
            return false;
        }
    }

    /// <summary>上传诊断日志到服务器（/api/v2/client/logs）。note ≤ 500 字自动截断。</summary>
    public static async Task<(bool Ok, string Message, string Code)> UploadAsync(string note, string? attachReportPath = null)
    {
        // ── 本地文件收集：0..3 文件（保持与 Qt 的 1..5 口径兼容；没有日志也发一份错误摘要） ──
        byte[] body;
        var files = new List<(string Name, byte[] Bytes)>();
        string desk = Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);

        if (GenerateReport(out Report? report, out _) && report is not null && File.Exists(report.FilePath))
        {
            files.Add(("diag-report.txt", await File.ReadAllBytesAsync(report.FilePath)));
            try { File.Delete(report.FilePath); } catch { /* 临时文件尽力清理 */ }
        }

        // 如果用户填了附加文件路径，附上去（可选）
        if (!string.IsNullOrWhiteSpace(attachReportPath) && File.Exists(attachReportPath))
        {
            try
            {
                byte[] extra = await File.ReadAllBytesAsync(attachReportPath);
                if (extra.Length <= 1024 * 1024)
                    files.Add((Path.GetFileName(attachReportPath), extra));
            }
            catch { /* 附加文件读失败跳过 */ }
        }

        if (files.Count == 0)
            return (false, "本地没有可上传的内容（也没生成诊断报告）", "NO_LOGS");

        // ── base64 编码 ──
        var arr = new JsonArray();
        long total = 0;
        foreach ((string name, byte[] bytes) in files)
        {
            if (bytes.Length > 1024 * 1024) return (false, "单个文件超 1MB：" + name, "TOO_LARGE");
            total += bytes.Length;
            if (total > 2 * 1024 * 1024) return (false, "合计超 2MB", "TOO_LARGE");
            arr.Add(new JsonObject
            {
                ["name"] = name,
                ["size"] = bytes.Length,
                ["content"] = Convert.ToBase64String(bytes),
            });
        }

        string build = "2.4.0";
        string trimmedNote = note?.Length > 500 ? note[..500] : (note ?? "");
        var meta = new JsonObject
        {
            ["os"] = RuntimeInformation.OSDescription,
            ["arch"] = RuntimeInformation.OSArchitecture.ToString(),
            ["runtime"] = RuntimeInformation.FrameworkDescription,
            ["version"] = build,
        };

        string json = new JsonObject
        {
            ["build"] = build,
            ["note"] = trimmedNote,
            ["meta"] = meta,
            ["files"] = arr,
        }.ToJsonString(new JsonSerializerOptions { WriteIndented = false });
        body = Encoding.UTF8.GetBytes(json);

        try
        {
            var (ok, error, respBody) = await SubscriptionService.Instance.PostDiagnosticLogsAsync(body).ConfigureAwait(false);
            if (!ok)
                return (false, error ?? "上传失败", "");

            using JsonDocument doc = JsonDocument.Parse(respBody);
            JsonElement root = doc.RootElement;
            bool success = root.TryGetProperty("success", out JsonElement s) && s.GetBoolean();
            string message = root.TryGetProperty("message", out JsonElement m) ? (m.GetString() ?? "") : "";
            string dataId = root.TryGetProperty("data", out JsonElement d) && d.ValueKind == JsonValueKind.Object &&
                            d.TryGetProperty("id", out JsonElement id) ? (id.ToString() ?? "") : "";
            if (!success) return (false, message.Length > 0 ? message : "服务器拒绝", "");
            return (true, message.Length > 0 ? message : "已上报", dataId);
        }
        catch (JsonException)
        {
            return (false, "服务器响应不是合法 JSON", "PROTOCOL");
        }
        catch (Exception ex)
        {
            return (false, "网络异常：" + ex.Message, "NETWORK");
        }
    }

    private static string TryTryEngineVersion()
    {
        try
        {
            var v = EngineBridge.TryVersion();
            return string.IsNullOrEmpty(v) ? "unavailable" : v;
        }
        catch { return "unavailable"; }
    }
}
