using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;
using KunClient.WinUI.Views;

namespace KunClient.WinUI;

/// <summary>
/// 外壳（手写导航）：216px 侧栏 + 内容 Frame。
/// NavigationView 本机崩溃 → 手写等价骨架（功能一致：Ctrl+K 命令面板、深浅主题切换）。
/// </summary>
public sealed partial class MainWindow : Window
{
    private sealed record PageEntry(string Key, string Title, string Group);

    private static readonly PageEntry[] AllPages =
    {
        new("DeviceHome",     "设备主页",   "概览"),
        new("EdlFlash",       "Qualcomm EDL", "刷机"),
        new("FastbootFlash",  "FASTBOOT",   "刷机"),
        new("Payload",        "Payload",    "刷机"),
        new("OnePlusFlash",   "欧加线刷",   "刷机"),
        new("XiaomiFastboot", "小米线刷",   "刷机"),
        new("VisualFlash",    "可视刷写",   "刷机"),
        new("MtkFlash",       "MTK",        "刷机"),
        new("BatchFlash",     "批量刷机",   "刷机"),
        new("AndroidTools",   "安卓工具",   "设备"),
        new("Y700Root",       "一键 Root",  "设备"),
        new("Y700Download",   "固件下载",   "设备"),
        new("ScreenMirror",   "投屏",       "设备"),
        new("AppManager",     "应用管理",   "设备"),
        new("FileTransfer",   "文件传输",   "设备"),
        new("CommandConsole", "命令行",     "工具"),
        new("Shortcuts",      "快捷指令",   "工具"),
        new("CloudDriver",    "云端驱动",   "工具"),
        new("Settings",       "设置",       "系统"),
        new("About",          "关于",       "系统"),
        new("Login",          "登录",       "系统"),
        new("Subscription",   "订阅",       "系统"),
    };

    private readonly List<Button> _navButtons = new();
    private Button? _activeButton;

    public MainWindow()
    {
        InitializeComponent();
        Title = "KunClient";

        BuildSidebar();

        RootGrid.KeyboardAccelerators.Add(new KeyboardAccelerator { Modifiers = VirtualKeyModifiers.Control, Key = VirtualKey.K });
        RootGrid.KeyboardAccelerators.Add(new KeyboardAccelerator { Modifiers = VirtualKeyModifiers.Control, Key = VirtualKey.T });

        Navigate("DeviceHome");

        // 自检指定起始页：KC_WINUI_START=EdlFlash / Overview 等 → 逐页无头冒烟
        var start = Environment.GetEnvironmentVariable("KC_WINUI_START");
        if (!string.IsNullOrEmpty(start)) Navigate(start);
    }

    // ── 侧栏（分组标题 + 按钮行，数据驱动）─────────────────────────────
    private void BuildSidebar()
    {
        string? lastGroup = null;
        foreach (var p in AllPages)
        {
            if (p.Group != lastGroup)
            {
                lastGroup = p.Group;
                NavStack.Children.Add(new TextBlock
                {
                    Text = lastGroup,
                    Margin = new Thickness(8, 12, 8, 4),
                    FontSize = 11,
                    Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
                });
            }

            var btn = new Button
            {
                Content = p.Title,
                Tag = p.Key,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Left,
                Background = new SolidColorBrush(Microsoft.UI.Colors.Transparent),
                BorderThickness = new Thickness(0),
                Padding = new Thickness(10, 6, 10, 6),
                Margin = new Thickness(0, 1, 0, 1),
            };
            btn.Click += NavItem_Click;
            _navButtons.Add(btn);
            NavStack.Children.Add(btn);
        }
    }

    private void NavItem_Click(object sender, RoutedEventArgs e)
    {
        if (sender is Button btn && btn.Tag is string key) Navigate(key);
    }

    private void Navigate(string key)
    {
        if (key == "DeviceHome") ContentFrame.Navigate(typeof(OverviewPage));
        else if (key == "EdlFlash") ContentFrame.Navigate(typeof(EdlPage));
        else if (key == "FastbootFlash") ContentFrame.Navigate(typeof(FastbootPage));
        else if (key == "Settings") ContentFrame.Navigate(typeof(SettingsPage));
        else if (key == "About") ContentFrame.Navigate(typeof(AboutPage));
        else if (key == "MtkFlash") ContentFrame.Navigate(typeof(MtkFlashPage));
        else if (key == "BatchFlash") ContentFrame.Navigate(typeof(BatchFlashPage));
        else if (key == "AndroidTools") ContentFrame.Navigate(typeof(AndroidToolsPage));
        else if (key == "Payload") ContentFrame.Navigate(typeof(PayloadPage));
        else if (key == "OnePlusFlash") ContentFrame.Navigate(typeof(OnePlusFlashPage));
        else if (key == "XiaomiFastboot") ContentFrame.Navigate(typeof(XiaomiFastbootPage));
        else if (key == "VisualFlash") ContentFrame.Navigate(typeof(VisualFlashPage));
        else if (key == "Y700Root") ContentFrame.Navigate(typeof(Y700RootPage));
        else if (key == "Y700Download") ContentFrame.Navigate(typeof(Y700DownloadPage));
        else if (key == "ScreenMirror") ContentFrame.Navigate(typeof(ScreenMirrorPage));
        else if (key == "AppManager") ContentFrame.Navigate(typeof(AppManagerPage));
        else if (key == "FileTransfer") ContentFrame.Navigate(typeof(FileTransferPage));
        else if (key == "CommandConsole") ContentFrame.Navigate(typeof(CommandConsolePage));
        else if (key == "Shortcuts") ContentFrame.Navigate(typeof(ShortcutsPage));
        else if (key == "CloudDriver") ContentFrame.Navigate(typeof(CloudDriverPage));
        else if (key == "Login") ContentFrame.Navigate(typeof(LoginPage));
        else if (key == "Subscription") ContentFrame.Navigate(typeof(SubscriptionPage));
        else ContentFrame.Navigate(typeof(PlaceholderPage), key);

        foreach (var b in _navButtons)
        {
            bool active = (string?)b.Tag == key;
            b.Background = new SolidColorBrush(active
                ? Microsoft.UI.ColorHelper.FromArgb(0x1A, 0x25, 0x63, 0xEB)
                : Microsoft.UI.Colors.Transparent);
            if (active) _activeButton = b;
        }
    }

    // ── 命令面板（Ctrl+K）─────────────────────────────────────────────
    private async void OpenCommandPalette()
    {
        var text = new TextBox { PlaceholderText = "输入页面名 / 关键词…" };
        var list = new ListView { ItemsSource = AllPages, DisplayMemberPath = nameof(PageEntry.Title) };
        var panel = new StackPanel { MinWidth = 420, Spacing = 8 };
        panel.Children.Add(text);
        panel.Children.Add(list);

        var dlg = new ContentDialog
        {
            Title = "命令面板",
            Content = panel,
            CloseButtonText = "关闭",
            XamlRoot = ContentFrame.XamlRoot,
        };

        void Jump(PageEntry? entry)
        {
            if (entry is null) return;
            Navigate(entry.Key);
            try { dlg.Hide(); } catch { }
        }

        text.TextChanged += (_, _) =>
        {
            var q = (text.Text ?? "").Trim();
            list.ItemsSource = string.IsNullOrEmpty(q)
                ? AllPages
                : AllPages.Where(p => (p.Title + p.Group + p.Key).Contains(q, StringComparison.OrdinalIgnoreCase)).ToArray();
        };
        text.KeyDown += (_, args) =>
        {
            if (args.Key == VirtualKey.Enter && list.SelectedItem is PageEntry e) Jump(e);
        };
        list.SelectionChanged += (_, _) => Jump(list.SelectedItem as PageEntry);

        await dlg.ShowAsync();
    }

    // ── 主题（Ctrl+T / 顶栏按钮由上层触发）──────────────────────────
    private void ToggleTheme()
    {
        Application.Current.RequestedTheme =
            Application.Current.RequestedTheme == ApplicationTheme.Dark
                ? ApplicationTheme.Light
                : ApplicationTheme.Dark;
    }

    private void PaletteButton_Click(object sender, RoutedEventArgs e) => OpenCommandPalette();
    private void ThemeToggle_Click(object sender, RoutedEventArgs e) => ToggleTheme();
}
