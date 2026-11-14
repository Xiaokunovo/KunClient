using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KunClient.WinUI.Views;

/// <summary>关于（批次 2）。</summary>
public sealed partial class AboutPage : Page
{
    public AboutPage()
    {
        InitializeComponent();
    }

    private void CheckUpdateButton_Click(object sender, RoutedEventArgs e)
    {
        // TODO(批次3): 接入 UpdateService（复用 C++ 的下载/校验逻辑）
        UpdateHint.Text = "当前已是最新版本（模拟）";
    }
}
