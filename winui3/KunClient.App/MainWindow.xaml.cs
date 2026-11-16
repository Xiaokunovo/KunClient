using Microsoft.UI;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;
using KunClient.WinUI.Engine;
using KunClient.WinUI.Views;

namespace KunClient.WinUI;

/// <summary>
/// 外壳（手写导航）：216px 侧栏 + 内容 Frame。
/// NavigationView 本机崩溃 → 手写等价骨架（功能一致：Ctrl+K 命令面板、深浅主题切换）。
/// </summary>
public sealed partial class MainWindow : Window
{
    private sealed record PageEntry(string Key, string Title, string Group);

    private const double InitialWidth = 1152;
    private const double InitialHeight = 720;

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
    private bool _gateActive;

    private static readonly SolidColorBrush TransparentBrush = new(Microsoft.UI.Colors.Transparent);
    private static readonly SolidColorBrush ActiveBrush = new(Microsoft.UI.ColorHelper.FromArgb(0x1A, 0x25, 0x63, 0xEB));
    private static readonly SolidColorBrush HoverBrush = new(Microsoft.UI.ColorHelper.FromArgb(0x0E, 0x25, 0x63, 0xEB));

    public MainWindow()
    {
        InitializeComponent();
        // 页面路由在构造函数里就会创建目标页：先把窗口挂到 App 并应用主题，
        // 否则动态创建的文字会按系统主题取刷子（暗色界面上出现暗字）。
        ((App)Application.Current).AttachWindow(this);
        ((App)Application.Current).ApplySavedTheme();
        // 初始尺寸（比旧 C++ 小，不再全屏式铺满）：跟窗体宽度匹配的最小范围
        try
        {
            var appWindow = AppWindow;
            if (appWindow is not null)
            {
                appWindow.Resize(new Windows.Graphics.SizeInt32((int)InitialWidth, (int)InitialHeight));
            }
        }
        catch { /* 个别底板上不让改尺寸，静默吞掉 */ }

        BrandLogo.Source = new Microsoft.UI.Xaml.Media.Imaging.BitmapImage(
            new Uri(System.IO.Path.Combine(AppContext.BaseDirectory, "Assets", "logo.png"), UriKind.Absolute));
        UpdateBrandSignature();

        BuildSidebar();

        // Ctrl+K 命令面板 / Ctrl+T 切换深浅色（Accelerator 必须注册 Invoked，否则键不生效）
        var kAcc = new KeyboardAccelerator { Modifiers = VirtualKeyModifiers.Control, Key = VirtualKey.K };
        kAcc.Invoked += (_, _) => OpenCommandPalette();
        RootGrid.KeyboardAccelerators.Add(kAcc);
        var tAcc = new KeyboardAccelerator { Modifiers = VirtualKeyModifiers.Control, Key = VirtualKey.T };
        tAcc.Invoked += (_, _) => ToggleTheme();
        RootGrid.KeyboardAccelerators.Add(tAcc);

        // 启动路由：
        //   · 自检（KC_WINUI_SELFTEST=1）不锁门；直接走 KC_WINUI_START 指定的页
        //   · 已勾「下次自动登录」且本地会话有效 → 直接进主界面
        //   · 其余一律先强制登录（Qt 口径的登录门：不登录进不去）
        string? start = Environment.GetEnvironmentVariable("KC_WINUI_SELFTEST") == "1"
            ? Environment.GetEnvironmentVariable("KC_WINUI_START")
            : null;
        if (start is not null) { Navigate(start); return; }

        bool autoEnter = SettingsStore.GetBool("login/autoLogin", false) && CliBridge.ReadAuth().LoggedIn;
        if (autoEnter) Navigate("DeviceHome");
        else EnterGate();

        // Konami 秘技侦测（上上下下左右左右BA；排除文本输入框）
        RootGrid.KeyDown += KonamiKey_Down;
    }

    // ── Konami 秘技彩蛋（Qt 版口径：无文字输入时生效）─────────────────────
    private static readonly Windows.System.VirtualKey[] KonamiTarget =
    {
        Windows.System.VirtualKey.Up, Windows.System.VirtualKey.Up,
        Windows.System.VirtualKey.Down, Windows.System.VirtualKey.Down,
        Windows.System.VirtualKey.Left, Windows.System.VirtualKey.Right,
        Windows.System.VirtualKey.Left, Windows.System.VirtualKey.Right,
        Windows.System.VirtualKey.B, Windows.System.VirtualKey.A,
    };

    private int _konamiProgress;
    private string[]? _toastMessages;
    private int _toastStep;
    private readonly DispatcherTimer _toastTimer = new() { Interval = TimeSpan.FromMilliseconds(1050) };

    private void KonamiKey_Down(object sender, KeyRoutedEventArgs e)
    {
        if (e.OriginalSource is TextBox || e.OriginalSource is PasswordBox) return;

        var key = e.Key;
        if (key == KonamiTarget[_konamiProgress]) { _konamiProgress++; }
        else if (key == KonamiTarget[0]) { _konamiProgress = 1; }
        else { _konamiProgress = 0; return; }

        if (_konamiProgress >= KonamiTarget.Length)
        {
            _konamiProgress = 0;
            RunToastSequence(
                "↑↑↓↓←→←→B A — 罕见到几乎没人能办到",
                "刷机是门手艺，顺序全在你手上",
                "以后刷机成功率，也要看在下手筋");
        }
    }

    /// <summary>给页面调用：顶部通知条（彩蛋吐槽 / 操作反馈）；isError 走错误红点，默认自动消失。</summary>
    internal void ShowToast(string message, bool isError = false)
    {
        ToastBanner.BorderBrush = isError
            ? (Brush)UiTheme.Res["ErrBorderBrush"]
            : (Brush)UiTheme.Res["AccentBrush"];
        _toastMessages = new[] { message };
        _toastStep = 0;
        _toastTimer.Stop();
        ToastBannerText.Text = message;
        ToastBanner.Visibility = Visibility.Visible;
        _toastTimer.Start();
    }

    private void RunToastSequence(params string[] messages)
    {
        if (messages.Length == 0) return;
        _toastMessages = messages;
        _toastStep = 0;
        _toastTimer.Stop();
        _toastTimer.Tick -= ToastTimer_Tick;
        _toastTimer.Tick += ToastTimer_Tick;
        ToastBannerText.Text = messages[0];
        ToastBanner.Visibility = Visibility.Visible;
        _toastTimer.Start();
    }

    private void ToastTimer_Tick(object? sender, object e)
    {
        if (_toastMessages is null) { _toastTimer.Stop(); return; }
        _toastStep++;
        if (_toastStep >= _toastMessages.Length)
        {
            _toastTimer.Stop();
            ToastBanner.Visibility = Visibility.Collapsed;
            _toastMessages = null;
            return;
        }
        ToastBannerText.Text = _toastMessages[_toastStep];
    }

    // ── 强制登录门（Qt LoginGate 口径）─────────────────────────────────────────
    //   · 隐藏侧栏 / 内容区全屏展示登录卡；整个应用对未登录用户不可见
    //   · 登录成功或已有有效会话时自动解锁（NotifyAuthChanged 驱动）
    private void EnterGate()
    {
        _gateActive = true;
        SidebarColumn.Width = new GridLength(0);
        SidebarBorder.Visibility = Visibility.Collapsed;
        Navigate("Login");
    }

    private void ExitGate()
    {
        _gateActive = false;
        SidebarColumn.Width = new GridLength(184);
        SidebarBorder.Visibility = Visibility.Visible;
        Navigate("DeviceHome");
    }

    /// <summary>供登录页在登录/退出后调用（Application 层转发）。</summary>
    internal void NotifyAuthChanged()
    {
        bool selfTest = Environment.GetEnvironmentVariable("KC_WINUI_SELFTEST") == "1";
        if (selfTest) return;

        bool loggedIn = CliBridge.ReadAuth().LoggedIn;
        UpdateBrandSignature();
        if (_gateActive && loggedIn) ExitGate();
        else if (!_gateActive && !loggedIn) EnterGate();
    }

    /// <summary>品牌区刷新（窗口标题 + 侧栏 by 小坤ovo + 个性签名/标语）。</summary>
    internal void UpdateBrandSignature()
    {
        var auth = CliBridge.ReadAuth();
        string sig = (auth.Signature ?? string.Empty).Trim();
        Title = string.IsNullOrEmpty(sig)
            ? "KunClient 3.0.0 · by 小坤ovo"
            : $"KunClient 3.0.0 · by 小坤ovo · {sig}";
        SignatureText.Text = string.IsNullOrEmpty(sig)
            ? "把设备从砖里救回来"
            : sig;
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
                    FontSize = 10,
                    Foreground = (Brush)UiTheme.Res["TextFaintBrush"],
                });
            }

            var btn = new Button
            {
                Content = p.Title,
                Tag = p.Key,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Left,
                Background = TransparentBrush,
                BorderThickness = new Thickness(0),
                FontSize = 12,
                Padding = new Thickness(8, 4, 8, 4),
                Margin = new Thickness(0, 1, 0, 1),
            };
            btn.Click += NavItem_Click;
            btn.PointerEntered += (_, _) => { if (!ReferenceEquals(btn, _activeButton)) btn.Background = HoverBrush; };
            btn.PointerExited += (_, _) => btn.Background = ReferenceEquals(btn, _activeButton) ? ActiveBrush : TransparentBrush;
            _navButtons.Add(btn);
            NavStack.Children.Add(btn);
        }
    }

    private void NavItem_Click(object sender, RoutedEventArgs e)
    {
        if (sender is Button btn && btn.Tag is string key) Navigate(key);
    }

    // 供其它页面触发跳转（如概览页快捷入口）
    internal void NavigateKey(string key) => Navigate(key);

    // 供设置页刷新宠物显隐
    internal void RefreshPetVisibility() => PetSprite.ApplyFromSettings();

    private void Navigate(string key)
    {
        if (_gateActive) key = "Login";   // 门未解锁：任何导航意图都只能到登录页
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
            b.Background = active ? ActiveBrush : TransparentBrush;
            b.FontWeight = active ? Microsoft.UI.Text.FontWeights.SemiBold : Microsoft.UI.Text.FontWeights.Normal;
            if (active) _activeButton = b;
        }
    }

    // ── 命令面板（Ctrl+K）─────────────────────────────────────────────
    // 注：不使用 ListView（本机 WindowsAppRuntime 2.6.5 上初始化即崩溃 0xc000027b），
    // 用 StackPanel+Button 手搓过滤列表：输入即过滤，Enter 跳第一个匹配，点击即跳转。
    private void OpenCommandPalette()
    {
        var text = new TextBox { PlaceholderText = "输入页面名 / 关键词…" };
        var listPanel = new StackPanel { Spacing = 2 };
        var empty = new TextBlock
        {
            Text = "无匹配页面",
            FontSize = 12,
            Margin = new Thickness(4, 10, 4, 10),
            Foreground = (Brush)UiTheme.Res["TextFaintBrush"],
        };
        var scroll = new ScrollViewer
        {
            Content = listPanel,
            MaxHeight = 320,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        var panel = new StackPanel { MinWidth = 420, Spacing = 8 };
        panel.Children.Add(text);
        panel.Children.Add(scroll);
        panel.Children.Add(empty);

        var dlg = new ContentDialog
        {
            Title = "命令面板",
            Content = panel,
            CloseButtonText = "关闭",
            XamlRoot = ContentFrame.XamlRoot,
        };

        static PageEntry[] Filter(string q)
        {
            if (string.IsNullOrWhiteSpace(q)) return AllPages;
            return AllPages.Where(p => (p.Title + "|" + p.Group + "|" + p.Key)
                .Contains(q, StringComparison.OrdinalIgnoreCase)).ToArray();
        }

        void Jump(string key)
        {
            Navigate(key);
            try { dlg.Hide(); } catch { }
        }

        void Refresh(string q)
        {
            PageEntry[] matches = Filter(q);
            listPanel.Children.Clear();
            empty.Visibility = matches.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
            foreach (PageEntry p in matches.Take(12))
            {
                var b = new Button
                {
                    Content = $"{p.Title}   ·  {p.Group}",
                    HorizontalAlignment = HorizontalAlignment.Stretch,
                    HorizontalContentAlignment = HorizontalAlignment.Left,
                    Background = TransparentBrush,
                    BorderThickness = new Thickness(0),
                    Padding = new Thickness(10, 6, 10, 6),
                    FontSize = 13,
                };
                string key = p.Key;
                b.Click += (_, _) => Jump(key);
                listPanel.Children.Add(b);
            }
        }

        text.TextChanged += (_, _) => Refresh((text.Text ?? "").Trim());
        text.KeyDown += (_, args) =>
        {
            if (args.Key != VirtualKey.Enter) return;
            PageEntry? first = Filter((text.Text ?? "").Trim()).FirstOrDefault();
            if (first is not null) Jump(first.Key);
        };

        Refresh("");
        _ = dlg.ShowAsync();
    }

    // ── 主题（Ctrl+T / 顶栏按钮由上层触发）──────────────────────────
    private void ToggleTheme()
    {
        // 直接切根元素主题（Application.RequestedTheme 启动后设置无效）
        ElementTheme current = RootGrid.RequestedTheme == ElementTheme.Default
            ? (Application.Current.RequestedTheme == ApplicationTheme.Dark ? ElementTheme.Dark : ElementTheme.Light)
            : RootGrid.RequestedTheme;
        ElementTheme next = current == ElementTheme.Dark ? ElementTheme.Light : ElementTheme.Dark;
        RootGrid.RequestedTheme = next;
        ApplyTitleBarTheme(next == ElementTheme.Dark);
    }

    /// <summary>同步系统标题栏明暗（Win11/Win10 2004+ 的 DWM 沉浸式暗色属性）。</summary>
    internal void ApplyTitleBarTheme(bool dark)
    {
        try
        {
            IntPtr hwnd = WinRT.Interop.WindowNative.GetWindowHandle(this);
            int value = dark ? 1 : 0;
            DwmSetWindowAttribute(hwnd, 20, ref value, sizeof(int));
        }
        catch { /* 受限环境忽略 */ }
    }

    [System.Runtime.InteropServices.DllImport("dwmapi.dll")]
    private static extern int DwmSetWindowAttribute(IntPtr hwnd, int attribute, ref int value, int size);

    private void PaletteButton_Click(object sender, RoutedEventArgs e) => OpenCommandPalette();
    private void ThemeToggle_Click(object sender, RoutedEventArgs e) => ToggleTheme();
}
