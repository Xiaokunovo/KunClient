using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.UI.ViewManagement;

namespace KunClient.WinUI.Views;

/// <summary>
/// 设置（批次 2）。外观切换真实现：Light/Dark/跟随系统（走 UISettings 前景色亮度解析）。
/// </summary>
public sealed partial class SettingsPage : Page
{
    public SettingsPage()
    {
        InitializeComponent();
    }

    private void ThemeLightButton_Click(object sender, RoutedEventArgs e) => ApplyTheme(ApplicationTheme.Light, "浅色");
    private void ThemeDarkButton_Click(object sender, RoutedEventArgs e) => ApplyTheme(ApplicationTheme.Dark, "深色");
    private void ThemeSystemButton_Click(object sender, RoutedEventArgs e)
    {
        // 跟随系统：前景色亮 → 深色背景；前景色暗 → 浅色背景
        var fg = new UISettings().GetColorValue(UIColorType.Foreground);
        double luminance = (0.2126 * fg.R + 0.7152 * fg.G + 0.0722 * fg.B) / 255.0;
        ApplyTheme(luminance > 0.5 ? ApplicationTheme.Dark : ApplicationTheme.Light, "跟随系统");
    }

    private void ApplyTheme(ApplicationTheme theme, string label)
    {
        Application.Current.RequestedTheme = theme;
        SaveHint.Text = $"已切换到{label}";
    }

    private void SaveButton_Click(object sender, RoutedEventArgs e)
    {
        // TODO(批次3): 持久化到 %APPDATA%\KunClient\settings.json
        SaveHint.Text = "已保存（模拟持久化，未写盘）";
    }
}
