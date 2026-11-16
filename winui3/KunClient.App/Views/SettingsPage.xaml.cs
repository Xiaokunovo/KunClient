using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.UI.ViewManagement;
using KunClient.WinUI.Engine;

namespace KunClient.WinUI.Views;

/// <summary>
/// 设置（持久化）。外观：Light/Dark/System / 刷机保护 / 引擎调节 / 刷机历史 / 诊断——全部真写入 SettingsStore。
/// </summary>
public sealed partial class SettingsPage : Page
{
    public SettingsPage()
    {
        InitializeComponent();
        LoadEverything();

        string? theme = SettingsStore.GetString("theme", "System");
        SaveHint.Text = theme switch
        {
            "Light" => "当前主题：浅色",
            "Dark" => "当前主题：深色",
            _ => "当前主题：跟随系统",
        };
        MarkActiveThemeButton(theme ?? "System");
    }

    private void LoadEverything()
    {
        // 刷机保护
        PreFlashBackupCheck.IsChecked = SettingsStore.GetPreFlashBackup();
        AutoRebootCheck.IsChecked = SettingsStore.GetAutoReboot();
        ProtectPartitionsCheck.IsChecked = SettingsStore.GetProtectPartitions();
        ReadVersionInfoCheck.IsChecked = SettingsStore.GetReadVersionInfo();
        KeepUserDataCheck.IsChecked = SettingsStore.GetKeepUserData();

        // 刷机引擎
        int baud = SettingsStore.GetEngineMtkBaud();
        MtkBaudCombo.SelectedIndex = baud == 921600 ? 1 : baud == 57600 ? 2 : 0;
        CompatModeCheck.IsChecked = SettingsStore.GetEngineCompatMode();
        EraseSentinelBox.Text = SettingsStore.GetEraseSentinelWaitMs().ToString();
        VerifyCombo.SelectedIndex = SettingsStore.GetPostFlashVerify() switch
        {
            "off" => 0,
            "full" => 2,
            _ => 1,
        };

        // FDL 命令
        LoadFdlCommands();
        ReloadHistoryCount();

        // 彩蛋
        PetEnabledCheck.IsChecked = SettingsStore.GetPetEnabled();
        FlashSoundCheck.IsChecked = SettingsStore.GetFlashSound();
    }

    // ── 彩蛋 ─────────────────────────────────────────────

    private void PetEnabledCheck_Click(object sender, RoutedEventArgs e)
    {
        SettingsStore.SetPetEnabled(PetEnabledCheck.IsChecked == true);
        if (Application.Current is KunClient.WinUI.App app &&
            app.CurrentWindow is KunClient.WinUI.MainWindow main)
        {
            main.RefreshPetVisibility();
        }
        SaveHint.Text = PetEnabledCheck.IsChecked == true ? "阿鲲上线：状态栏右边见" : "阿鲲已下线（XP 还在）";
    }

    private void FlashSoundCheck_Click(object sender, RoutedEventArgs e)
        => SettingsStore.SetFlashSound(FlashSoundCheck.IsChecked == true);

    // ── 主题 ───────────────────────────────────────────────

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
        string saved = label switch
        {
            "浅色" => "Light",
            "深色" => "Dark",
            _ => "System",
        };
        SettingsStore.Set("theme", saved);

        // 根元素 + 系统标题栏一起切换（Application.RequestedTheme 启动后设置无效）
        ((App)Application.Current).ApplyTheme(saved switch
        {
            "Light" => ElementTheme.Light,
            "Dark" => ElementTheme.Dark,
            _ => ElementTheme.Default,
        });
        SaveHint.Text = $"已切换到{label}（已保存）";
        MarkActiveThemeButton(saved);
    }

    // ── 当前主题可视化标记（选中的主题按钮加强调边框 + 表面色底）──────────────
    private void MarkActiveThemeButton(string savedTheme)
    {
        var (b1, b2, b3) = (ThemeLightButton, ThemeDarkButton, ThemeSystemButton);
        var (k1, k2, k3) = ("Light", "Dark", "System");
        var res = Resources;
        Apply(b1, string.Equals(savedTheme, k1, StringComparison.OrdinalIgnoreCase));
        Apply(b2, string.Equals(savedTheme, k2, StringComparison.OrdinalIgnoreCase));
        Apply(b3, string.Equals(savedTheme, k3, StringComparison.OrdinalIgnoreCase));

        void Apply(Button btn, bool active)
        {
            btn.Style = (Microsoft.UI.Xaml.Style)res[active ? "ThemeChoiceActiveStyle" : "ThemeChoiceIdleStyle"];
        }
    }

    // ── 刷机保护（立即持久化）────────────────────────────────
    private void PreFlashBackupCheck_Click(object sender, RoutedEventArgs e)
        => SettingsStore.Set(SettingsStore.OpPreFlashBackup, PreFlashBackupCheck.IsChecked == true);
    private void AutoRebootCheck_Click(object sender, RoutedEventArgs e)
        => SettingsStore.Set(SettingsStore.OpAutoReboot, AutoRebootCheck.IsChecked == true);
    private void ProtectPartitionsCheck_Click(object sender, RoutedEventArgs e)
        => SettingsStore.Set(SettingsStore.OpProtectPartitions, ProtectPartitionsCheck.IsChecked == true);
    private void ReadVersionInfoCheck_Click(object sender, RoutedEventArgs e)
        => SettingsStore.Set(SettingsStore.OpReadVersionInfo, ReadVersionInfoCheck.IsChecked == true);
    private void KeepUserDataCheck_Click(object sender, RoutedEventArgs e)
        => SettingsStore.Set(SettingsStore.OpKeepUserData, KeepUserDataCheck.IsChecked == true);

    // ── 引擎（点“保存引擎设置”才生效）─────────────────────────────
    private void EngineSaveButton_Click(object sender, RoutedEventArgs e)
    {
        SettingsStore.Set(SettingsStore.EngineMtkBaud, MtkBaudCombo.SelectedIndex switch
        {
            1 => 921600,
            2 => 57600,
            _ => 115200,
        });
        SettingsStore.Set(SettingsStore.EngineCompatMode, CompatModeCheck.IsChecked == true);

        // 哨兵等待：允许 80–500
        if (!int.TryParse(EraseSentinelBox.Text?.Trim(), out int sentinel))
        {
            SaveHint.Text = "擦除哨兵等待必须是 80–500 之间的整数（毫秒）";
            return;
        }
        sentinel = Math.Clamp(sentinel, 80, 500);
        SettingsStore.Set(SettingsStore.OpEraseSentinelWaitMs, sentinel);
        EraseSentinelBox.Text = sentinel.ToString();

        SettingsStore.Set(SettingsStore.OpPostFlashVerify, VerifyCombo.SelectedIndex switch
        {
            0 => "off",
            2 => "full",
            _ => "sample",
        });
        SaveHint.Text = "引擎设置已保存";
    }

    private void EngineResetButton_Click(object sender, RoutedEventArgs e)
    {
        SettingsStore.Set(SettingsStore.EngineMtkBaud, 115200);
        SettingsStore.Set(SettingsStore.EngineCompatMode, false);
        SettingsStore.Set(SettingsStore.OpEraseSentinelWaitMs, 350);
        SettingsStore.Set(SettingsStore.OpPostFlashVerify, "sample");
        SettingsStore.Set(SettingsStore.OpPreFlashBackup, false);
        SettingsStore.Set(SettingsStore.OpAutoReboot, false);
        SettingsStore.Set(SettingsStore.OpProtectPartitions, true);
        SettingsStore.Set(SettingsStore.OpReadVersionInfo, true);
        SettingsStore.Set(SettingsStore.OpKeepUserData, false);
        LoadEverything();
        SaveHint.Text = "引擎设置已恢复默认（说明：这不会清账号/历史/主题）";
    }

    // ── FDL 进入 EDL（Qt 口径，同键）────────────────────────────

    private void LoadFdlCommands()
    {
        ReadCommandBox.Text = SettingsStore.GetXiaomiReadCommand();
        WriteCommandBox.Text = SettingsStore.GetXiaomiWriteCommand();
        EdlCommandBox.Text = SettingsStore.GetXiaomiEdlCommand();
    }

    private void FdlSaveButton_Click(object sender, RoutedEventArgs e)
    {
        string read = ReadCommandBox.Text?.Trim() ?? "";
        string write = WriteCommandBox.Text?.Trim() ?? "";
        string edl = EdlCommandBox.Text?.Trim() ?? "";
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

    // ── 刷机历史 / 诊断 ───────────────────────────────────────────

    private void ReloadHistoryCount()
    {
        int count = FlashHistory.Count;
        HistoryCount.Text = count == 0 ? "刷机历史：暂无记录" : $"刷机历史：共 {count} 条（最近刷机/擦除成功记录都会记在此）";
    }

    private async void OpenHistoryFileButton_Click(object sender, RoutedEventArgs e)
    {
        Microsoft.UI.Xaml.Controls.ContentDialog dlg = new()
        {
            Title = "刷机历史文件",
            Content = $"路径：\n{FlashHistory.FilePath}\n\n最近 {FlashHistory.Count} 条记录，文件不存在时打开会新建（保留最新 100 条）。",
            PrimaryButtonText = "打开所在文件夹",
            CloseButtonText = "关",
            XamlRoot = this.XamlRoot,
        };
        var result = await dlg.ShowAsync();
        if (result == ContentDialogResult.Primary)
        {
            string dir = System.IO.Path.GetDirectoryName(FlashHistory.FilePath)!;
            System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo("explorer.exe", $"/select,\"{FlashHistory.FilePath}\"")
            {
                UseShellExecute = true,
            });
        }
    }

    private async void ClearHistoryButton_Click(object sender, RoutedEventArgs e)
    {
        int count = FlashHistory.Count;
        if (count == 0) { SaveHint.Text = "历史为空"; return; }

        var dlg = new ContentDialog
        {
            Title = "清空刷机历史",
            Content = $"将删除 {count} 条刷机记录，不可恢复。\n\n这些记录仅保存在本机 flash-history.json 里，不会被上报或同步。",
            PrimaryButtonText = "清空",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        var confirmed = await dlg.ShowAsync();
        if (confirmed == ContentDialogResult.Primary)
        {
            FlashHistory.Clear();
            ReloadHistoryCount();
            SaveHint.Text = "历史已清空";
        }
        else
        {
            SaveHint.Text = "已取消";
        }
    }

    private async void GenerateReportButton_Click(object sender, RoutedEventArgs e)
    {
        if (Diagnostics.GenerateReport(out Diagnostics.Report? report, out string? error))
        {
            DiagHint.Text = $"已保存到桌面：{report?.FilePath}\n概要：{report?.Summary}";
        }
        else
        {
            DiagHint.Text = "生成失败：" + error;
        }
    }

    private async void UploadDiagButton_Click(object sender, RoutedEventArgs e)
    {
        if (!CliBridge.ReadAuth().LoggedIn)
        {
            DiagHint.Text = "请先登录。仅在有登录态时才能上报（服务端契约要求 Bearer 鉴权）。";
            return;
        }

        // 让用户填写一段备注（帮助定位）
        var text = new TextBox
        {
            PlaceholderText = "可写问题现象（500 字以内），例如：EDL 写入 boot_a 后无法开机",
            AcceptsReturn = true,
            MinHeight = 80,
            TextWrapping = TextWrapping.Wrap,
        };
        var dlg = new ContentDialog
        {
            Title = "上报诊断（给开发者）",
            Content = text,
            PrimaryButtonText = "上报",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        if (await dlg.ShowAsync() != ContentDialogResult.Primary)
        {
            DiagHint.Text = "已取消";
            return;
        }

        DiagHint.Text = "正在上传…";
        var (ok, message, code) = await Diagnostics.UploadAsync(text.Text ?? "");
        DiagHint.Text = ok
            ? $"上报成功：{message}（记录 ID：{code}）"
            : $"上报失败：{message}" + (code.Length > 0 ? $"（代码 {code}）" : "");
    }
}
