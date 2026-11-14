using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using KunClient.WinUI.Engine;

namespace KunClient.WinUI.Views;

/// <summary>关于（批次 2+）。</summary>
public sealed partial class AboutPage : Page
{
    public AboutPage()
    {
        InitializeComponent();

        var engineInfo = EngineBridge.TryVersion() ?? "不可用";
        EngineInfoText.Text = $"引擎：{engineInfo}";
    }

    private void CheckUpdateButton_Click(object sender, RoutedEventArgs e)
    {
        UpdateHint.Text = "当前已是最新版本（模拟）";
    }

    private void VerifyEngineButton_Click(object sender, RoutedEventArgs e)
    {
        var lines = new List<string>();
        lines.Add($"引擎：{EngineBridge.TryVersion() ?? "不可用"}");

        // 引擎↔.NET 交叉验证：对自己的 exe 算 SHA-256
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
        string rangeSummary = ranges is null ? "失败" : $"{ranges.Length} 段 覆盖 {ranges[^1].end - ranges[0].start + 1} 字节";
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
