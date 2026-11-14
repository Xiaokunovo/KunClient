using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using KunClient.WinUI.Engine;

namespace KunClient.WinUI.Views;

/// <summary>关于（批次 2）。</summary>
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
        // 引擎版本 + 对当前 exe 做 SHA-256 交叉验证（native vs .NET）
        var version = EngineBridge.TryVersion() ?? "不可用";
        var self = Environment.ProcessPath;
        if (string.IsNullOrEmpty(self))
        {
            EngineHint.Text = $"引擎：{version}\n无法定位当前进程路径";
            return;
        }

        var (ok, detail) = EngineBridge.CrossCheck(self);
        EngineHint.Text = $"引擎：{version}\n{detail}";
    }
}
