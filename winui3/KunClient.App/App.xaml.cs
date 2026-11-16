using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;

namespace KunClient.WinUI;

/// <summary>
/// Application 入口。
/// 环境变量 KC_WINUI_SELFTEST=1 时自动起一个窗口、2 秒后干净退出 —— 供无头构建验证。
/// </summary>
public partial class App : Application
{
    private Window? window;

    /// <summary>当前主窗口（供 FileOpenPicker/FolderPicker 的 InitializeWithWindow 使用）。</summary>
    internal Window? CurrentWindow => window;

    /// <summary>
    /// 主窗口构造期就登记，保证构造里路由页面时 UiTheme / 主题资源已能取到正确主题
    /// （OnLaunched 里 `window = new MainWindow()` 要等构造函数返回才赋值）。
    /// </summary>
    internal void AttachWindow(Window w) => window = w;

    public App()
    {
        InitializeComponent();

        // 诊断：关窗成本太高（避免每次小更新的「未处理异常直接退出」）
        this.UnhandledException += (sender, e) =>
        {
            try
            {
                string? path = System.IO.Path.Combine(
                    System.Environment.GetFolderPath(System.Environment.SpecialFolder.DesktopDirectory),
                    "KunClient-crash.log");
                System.IO.File.WriteAllLines(path, new[]
                {
                    "KunClient crash at " + System.DateTimeOffset.Now.ToString("O"),
                    "Message: " + (e.Exception?.Message ?? "(null)"),
                    "Stack: " + (e.Exception?.StackTrace ?? "(null)"),
                    "Inner HResult: 0x" + (e.Exception is null ? "0" : e.Exception.HResult.ToString("X8")),
                });
            }
            catch { /* 最后一个兜底 */ }
            e.Handled = true;   // 不要让进程退出 —— 保持窗口可诊断
        };
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        window = new MainWindow();
        ApplySavedTheme();

        window.Activate();

        if (Environment.GetEnvironmentVariable("KC_WINUI_SELFTEST") == "1")
        {
            // 释放测试：2 秒后关窗（不再调用 App.Exit，避免本机 WinUI 3 运行时
            // 在 Exit 阶段触发 COM 层 0x80073d54/bad_cast；窗口 Close 足够触发终结）
            var timer = DispatcherQueue.GetForCurrentThread().CreateTimer();
            timer.Interval = TimeSpan.FromSeconds(4);
            timer.IsRepeating = false;
            timer.Tick += (_, _) =>
            {
                timer.Stop();
                window.Close();
            };
            timer.Start();
        }
    }

    /// <summary>把已保存的主题应用到根元素（Application.RequestedTheme 在窗口创建后设置不生效）。</summary>
    internal void ApplySavedTheme()
    {
        string? savedTheme = Engine.SettingsStore.GetString("theme");
        ApplyTheme(savedTheme switch
        {
            "Light" => ElementTheme.Light,
            "Dark" => ElementTheme.Dark,
            _ => ElementTheme.Default,
        });
    }

    /// <summary>切换客户端 + 系统标题栏主题（Settings 页也会调用）。</summary>
    internal void ApplyTheme(ElementTheme theme)
    {
        if (window?.Content is FrameworkElement root) root.RequestedTheme = theme;
        if (window is MainWindow mainWindow) mainWindow.ApplyTitleBarTheme(ResolveDark(theme));
    }

    internal static bool ResolveDark(ElementTheme theme) => theme switch
    {
        ElementTheme.Dark => true,
        ElementTheme.Light => false,
        _ => Application.Current.RequestedTheme == ApplicationTheme.Dark,
    };
}
