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
        window.Activate();

        // 恢复持久化的主题（Light/Dark/System；System 时不强制切换）。
        // 重要：必须等 window.Activated 之后再改 RequestedTheme —— 在 unpackaged
        // 环境里，提前修改会遇到 COM 层 0x80073d54（bad_cast on combase）。
        window.Activated += (_, __) =>
        {
            string? savedTheme = Engine.SettingsStore.GetString("theme");
            if (savedTheme == "Light") Application.Current.RequestedTheme = ApplicationTheme.Light;
            else if (savedTheme == "Dark") Application.Current.RequestedTheme = ApplicationTheme.Dark;
        };

        if (Environment.GetEnvironmentVariable("KC_WINUI_SELFTEST") == "1")
        {
            // 释放测试：2 秒后关窗（不再调用 App.Exit，避免本机 WinUI 3 运行时
            // 在 Exit 阶段触发 COM 层 0x80073d54/bad_cast；窗口 Close 足够触发终结）
            var timer = DispatcherQueue.GetForCurrentThread().CreateTimer();
            timer.Interval = TimeSpan.FromSeconds(2);
            timer.IsRepeating = false;
            timer.Tick += (_, _) =>
            {
                timer.Stop();
                window.Close();
            };
            timer.Start();
        }
    }
}
