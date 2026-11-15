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
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        // 恢复持久化的主题（SettingsStore 持 Light/Dark/System；System 时不改 RequestedTheme）
        string? savedTheme = Engine.SettingsStore.GetString("theme");
        if (savedTheme == "Light") Application.Current.RequestedTheme = ApplicationTheme.Light;
        else if (savedTheme == "Dark") Application.Current.RequestedTheme = ApplicationTheme.Dark;

        window = new MainWindow();
        window.Activate();

        if (Environment.GetEnvironmentVariable("KC_WINUI_SELFTEST") == "1")
        {
            window.DispatcherQueue.TryEnqueue(() =>
            {
                var t = new DispatcherTimer { Interval = TimeSpan.FromSeconds(2) };
                t.Tick += (_, _) => Exit();
                t.Start();
            });
        }
    }
}
