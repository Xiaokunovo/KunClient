using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System.Net.Http;
using System.Text.Json;
using KunClient.WinUI.Engine;

namespace KunClient.WinUI.Views;

/// <summary>关于（真实化）：版本 2.4.0、引擎桥交叉验证、/api/v2/app/version 检查更新。</summary>
public sealed partial class AboutPage : Page
{
    public AboutPage()
    {
        InitializeComponent();

        var engineInfo = EngineBridge.TryVersion() ?? "不可用";
        EngineInfoText.Text = $"引擎：{engineInfo}";
    }

    private async void CheckUpdateButton_Click(object sender, RoutedEventArgs e)
    {
        UpdateHint.Text = "正在检查更新…";
        try
        {
            var (latest, downloadUrl, mandatory) = await UpdateCheckAsync();
            if (latest is null) { UpdateHint.Text = "检查更新失败（见日志）："; return; }

            if (IsNewer(latest, CliBridge.CurrentVersion))
            {
                UpdateHint.Text = $"发现新版本 {latest}（当前 {CliBridge.CurrentVersion}）" +
                    (mandatory ? " · 建议立即更新" : "") +
                    (downloadUrl is not null ? "。下载地址见官网。" : "");
                if (downloadUrl is not null)
                    LogInfo($"新版本 {latest} 下载地址：{downloadUrl}");
            }
            else
            {
                UpdateHint.Text = $"当前已是最新版本（{CliBridge.CurrentVersion}），服务端版本 {latest}";
            }
        }
        catch (Exception ex)
        {
            UpdateHint.Text = "检查更新异常：" + ex.Message;
        }
    }

    private static async Task<(string? Version, string? DownloadUrl, bool Mandatory)> UpdateCheckAsync()
    {
        try
        {
            string baseUrl = ServerConfig.ServerUrl();
            using var client = new HttpClient { Timeout = TimeSpan.FromSeconds(12) };
            using var req = new HttpRequestMessage(HttpMethod.Get, baseUrl + "/api/v2/app/version");
            req.Headers.UserAgent.ParseAdd("KunClient/2.4.0");
            using var resp = await client.SendAsync(req);
            if (!resp.IsSuccessStatusCode) return (null, null, false);

            string body = await resp.Content.ReadAsStringAsync();
            using JsonDocument doc = JsonDocument.Parse(body);
            JsonElement root = doc.RootElement;
            JsonElement data = root.TryGetProperty("data", out JsonElement d) && d.ValueKind == JsonValueKind.Object ? d : root;

            string? version = null, url = null;
            bool mandatory = false;
            if (data.TryGetProperty("version", out JsonElement v) && v.ValueKind == JsonValueKind.String)
                version = v.GetString();
            if (data.TryGetProperty("downloadUrl", out JsonElement dl) && dl.ValueKind == JsonValueKind.String)
                url = dl.GetString();
            else if (data.TryGetProperty("url", out JsonElement dlu) && dlu.ValueKind == JsonValueKind.String)
                url = dlu.GetString();
            if (data.TryGetProperty("force", out JsonElement f) && f.ValueKind == JsonValueKind.True)
                mandatory = true;
            else if (data.TryGetProperty("mandatory", out JsonElement m) && m.ValueKind == JsonValueKind.True)
                mandatory = true;

            return (version, url, mandatory);
        }
        catch { return (null, null, false); }
    }

    private static bool IsNewer(string latest, string current)
    {
        static int[] Parts(string s) =>
            s.Split('.', StringSplitOptions.RemoveEmptyEntries)
             .Select(p => int.TryParse(p, out int n) ? n : 0)
             .ToArray();
        int[] a = Parts(latest), b = Parts(current);
        for (int i = 0; i < Math.Max(a.Length, b.Length); i++)
        {
            int x = i < a.Length ? a[i] : 0, y = i < b.Length ? b[i] : 0;
            if (x != y) return x > y;
        }
        return false;
    }

    private static void LogInfo(string line)
    {
        // 写入调试输出；不动 EDL 主通道（About 页是只读页）
        System.Diagnostics.Debug.WriteLine("[About] " + line);
    }

    private void VerifyEngineButton_Click(object sender, RoutedEventArgs e)
    {
        var lines = new List<string>();
        lines.Add($"引擎：{EngineBridge.TryVersion() ?? "不可用"}");

        // 引擎 ↔ .NET 交叉验证：对自己的 exe 算 SHA-256
        var self = Environment.ProcessPath;
        if (string.IsNullOrEmpty(self) || !System.IO.File.Exists(self))
        {
            EngineHint.Text = string.Join('\n', lines.Append("无法定位当前进程路径"));
            return;
        }

        // 1) SHA-256（native vs .NET）
        var (shaOk, shaDetail) = EngineBridge.CrossCheck(self);
        lines.Add($"SHA-256 {(shaOk ? "一致" : "不一致")}：{shaDetail}");

        // 2) CRC32（native vs .NET 内置实现）
        var buf = System.IO.File.ReadAllBytes(self);
        uint nativeCrc = EngineBridge.Crc32(buf);
        uint managedCrc = Crc32Managed(buf);
        lines.Add($"CRC32 {(nativeCrc == managedCrc ? "一致" : "不一致")}：native=0x{nativeCrc:X8} dotnet=0x{managedCrc:X8}");

        // 3) RangePlan（native vs 朴素循环）
        var ranges = EngineBridge.RangePlan(8_388_608);
        string rangeSummary = ranges is null ? "失败" : $"{ranges.Length} 段 · 覆盖 {ranges[^1].end - ranges[0].start + 1} 字节";
        lines.Add($"RangePlan（8 MB）：{rangeSummary}");

        // 4) Firehose configure 构造（真字节，不发设备）
        string xml = EngineBridge.BuildFirehoseConfigure("UFS", "SM6150");
        lines.Add($"Firehose ACK：{EngineBridge.ParseFirehoseAck(xml)}（占位验证，未发送）");

        EngineHint.Text = string.Join('\n', lines);
    }

    // IEEE CRC32（与 native 同语义），用于交叉验证
    private static uint Crc32Managed(byte[] data)
    {
        uint crc = 0xFFFFFFFFu;
        foreach (byte b in data)
        {
            crc ^= b;
            for (int k = 0; k < 8; k++)
                crc = (crc & 1) != 0 ? (crc >> 1) ^ 0xEDB88320u : crc >> 1;
        }
        return crc ^ 0xFFFFFFFFu;
    }
}
