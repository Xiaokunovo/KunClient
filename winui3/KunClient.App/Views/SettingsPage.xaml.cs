using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.UI.ViewManagement;
using KunClient.WinUI.Engine;

namespace KunClient.WinUI.Views;

/// <summary>
/// 设置（持久化）。外观：Light/Dark/System（写入 SettingsStore 生效至重启）；
/// 小米 FDL 命令：与 Qt AppSettings 同键（xiaomiEdlReadCommand / WriteCommand / EdlCommand）。
/// </summary>
public sealed partial class SettingsPage : Page
{
    public SettingsPage()
    {
        InitializeComponent();
        LoadFdlCommands();

        string? theme = SettingsStore.GetString("theme", "System");
        SaveHint.Text = theme switch
        {
            "Light" => "当前主题：浅色",
            "Dark" => "当前主题：深色",
            _ => "当前主题：跟随系统",
        };
    }

    private void LoadFdlCommands()
    {
        ReadCommandBox.Text = SettingsStore.GetXiaomiReadCommand();
        WriteCommandBox.Text = SettingsStore.GetXiaomiWriteCommand();
        EdlCommandBox.Text = SettingsStore.GetXiaomiEdlCommand();
    }

    private void ThemeLightButton_Click(object sender, RoutedEventArgs e) => ApplyTheme(ApplicationTheme.Light, "浅色");
    private void ThemeDarkButton_Click(object sender, RoutedEventArgs e) => ApplyTheme(ApplicationTheme.Dark, "深色");
    private void ThemeSystemButton_Click(object sender, RoutedEventArgs e) => ApplyTheme(DecideTheme(), "跟随系统");

    private static ApplicationTheme DecideTheme()
    {
        var fg = new UISettings().GetColorValue(UIColorType.Foreground);
        double luminance = (0.2126 * fg.R + 0.7152 * fg.G + 0.0722 * fg.B) / 255.0;
        return luminance > 0.5 ? ApplicationTheme.Dark : ApplicationTheme.Light;
    }

    private void ApplyTheme(ApplicationTheme theme, string label)
    {
        Application.Current.RequestedTheme = theme;
        SettingsStore.Set("theme", label switch
        {
            "浅色" => "Light",
            "深色" => "Dark",
            _ => "System",
        });
        SaveHint.Text = $"已切换到{label}（已保存）";
    }

    private void FdlSaveButton_Click(object sender, RoutedEventArgs e)
    {
        string read = ReadCommandBox.Text.Trim();
        string write = WriteCommandBox.Text.Trim();
        string edl = EdlCommandBox.Text.Trim();
        if (read.Length == 0 || write.Length == 0 || edl.Length == 0)
        {
            SaveHint.Text = "命令不能为空（至少各需要一个命令字）";
            return;
        }

        SettingsStore.Set(SettingsStore.XiaomiReadCommand, read);
        SettingsStore.Set(SettingsStore.XiaomiWriteCommand, write);
        SettingsStore.Set(SettingsStore.XiaomiEdlCommand, edl);
        SaveHint.Text = $"FDL 命令已保存：getvar {read} · fastboot {write} · fastboot {edl}";
    }

    private void FdlResetButton_Click(object sender, RoutedEventArgs e)
    {
        SettingsStore.Set(SettingsStore.XiaomiReadCommand, "token");
        SettingsStore.Set(SettingsStore.XiaomiWriteCommand, "stage");
        SettingsStore.Set(SettingsStore.XiaomiEdlCommand, "oem edl");
        LoadFdlCommands();
        SaveHint.Text = "FDL 命令已恢复默认：token / stage / oem edl";
    }
}
