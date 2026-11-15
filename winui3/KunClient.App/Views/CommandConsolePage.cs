// ─────────────────────────────────────────────────────────────────────────────
//  CommandConsolePage —— 命令控制台（Qt CommandConsolePage 的准实实现）
//    · 三种模式：adb shell / fastboot / cmd（raw 原样执行）
//    · 等宽输出区（上限 900 行），带输入历史（↑/↓ 翻历），常用 chip 一键填入
//    · 每条命令 spawn 一次进程并把 stdout/stderr 行实时灌进控制台；超时 60s
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Text;
using System.Threading.Tasks;
using System.Collections.Generic;
using KunClient.WinUI.Engine;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace KunClient.WinUI.Views;

public sealed partial class CommandConsolePage : Page
{
    private enum ConsoleMode { AdbShell, Fastboot, RawCmd }

    private readonly TextBox _output = new()
    {
        IsReadOnly = true,
        AcceptsReturn = true,
        TextWrapping = TextWrapping.Wrap,
        FontFamily = new FontFamily("Consolas"),
        FontSize = 12,
    };
    private readonly TextBox _input = new() { PlaceholderText = "输入命令，回车执行；↑/↓ 翻历" };
    private readonly ComboBox _mode = new() { SelectedIndex = 0, Width = 150 };
    private readonly TextBlock _hint = new();
    private const int kMaxLines = 900;
    private readonly List<string> _history = new();
    private int _historyIndex = -1;

    public CommandConsolePage()
    {
        _mode.Items.Add(new ComboBoxItem { Content = "adb shell" });
        _mode.Items.Add(new ComboBoxItem { Content = "fastboot" });
        _mode.Items.Add(new ComboBoxItem { Content = "原样执行 (cmd)" });

        Content = BuildUi();
        AppendLine("KunClient 命令控制台就绪（adb shell / fastboot / cmd 三种模式）");
        AppendLine("提示：工具路径探测遵循 tools/ 优先 → 环境变量 → %LOCALAPPDATA%/KunClientState；");
        AppendLine("adb 侧命令默认执行「adb shell <你的命令>」；fastboot 侧执行「fastboot <你的命令>」。");
        _ = Task.Run(async () =>
        {
            await Task.Delay(100);
            string? adb = PlatformTools.AdbPath();
            string? fastboot = PlatformTools.FastbootPath();
            AppendLine("工具检查：adb = " + (adb ?? "未找到（请装 tools/adb.exe 或设置 KUNCLIENT_ADB）")
                     + " · fastboot = " + (fastboot ?? "未找到（请装 tools/fastboot.exe 或设置 KUNCLIENT_FASTBOOT）"));
        });
    }

    private Grid BuildUi()
    {
        var grid = new Grid
        {
            Background = (Brush)Application.Current.Resources["AppBackgroundBrush"],
            Padding = new Thickness(12),
        };
        grid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

        var outputCard = new Border
        {
            Background = (Brush)Application.Current.Resources["SurfaceBrush"],
            CornerRadius = (CornerRadius)Application.Current.Resources["CardCorner"],
            Padding = new Thickness(4),
            Child = _output,
        };
        grid.Children.Add(outputCard);
        Grid.SetRow(outputCard, 0);

        _hint.Text = "";
        _hint.FontSize = 11;
        _hint.Foreground = (Brush)Application.Current.Resources["TextMutedBrush"];
        _hint.Margin = new Thickness(4, 4, 4, 0);
        _hint.TextWrapping = TextWrapping.Wrap;
        grid.Children.Add(_hint);
        Grid.SetRow(_hint, 1);

        var inputCard = new Border
        {
            Background = (Brush)Application.Current.Resources["SurfaceBrush"],
            CornerRadius = (CornerRadius)Application.Current.Resources["CardCorner"],
            Padding = new Thickness(10),
            Margin = new Thickness(0, 8, 0, 0),
        };
        var inputGrid = new Grid { ColumnSpacing = 6 };
        inputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        inputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        inputGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var run = new Button { Content = "执行", MinWidth = 72 };
        run.Click += async (_, _) => await RunInputAsync();
        inputGrid.Children.Add(_mode);
        Grid.SetColumn(_mode, 0);
        inputGrid.Children.Add(_input);
        Grid.SetColumn(_input, 1);
        inputGrid.Children.Add(run);
        Grid.SetColumn(run, 2);
        inputCard.Child = inputGrid;
        grid.Children.Add(inputCard);
        Grid.SetRow(inputCard, 2);

        _input.KeyDown += Input_KeyDown;
        return grid;
    }

    private void Input_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter) { e.Handled = true; _ = RunInputAsync(); return; }
        if (e.Key == VirtualKey.Up) { NavigateHistory(-1); e.Handled = true; }
        else if (e.Key == VirtualKey.Down) { NavigateHistory(1); e.Handled = true; }
    }

    private void NavigateHistory(int delta)
    {
        if (_history.Count == 0) return;
        _historyIndex = Math.Clamp(_historyIndex + delta, -1, _history.Count - 1);
        _input.Text = _historyIndex < 0 ? "" : _history[_history.Count - 1 - _historyIndex];
        _input.SelectionStart = _input.Text.Length;
    }

    private ConsoleMode Mode() => (ConsoleMode)_mode.SelectedIndex;

    private async Task RunInputAsync()
    {
        string cmd = _input.Text?.Trim() ?? "";
        if (cmd.Length == 0) return;

        _history.Add(cmd);
        _historyIndex = -1;
        _input.Text = "";

        ConsoleMode mode = Mode();
        string label = mode == ConsoleMode.AdbShell ? "adb shell" : mode == ConsoleMode.Fastboot ? "fastboot" : "cmd";
        AppendLine("$ " + label + " " + cmd);

        string? exe;
        string[] args;
        TimeSpan timeout = TimeSpan.FromSeconds(60);

        switch (mode)
        {
            case ConsoleMode.AdbShell:
                exe = PlatformTools.AdbPath();
                if (exe is null) { AppendLine("未找到 adb（tools/ 或 KUNCLIENT_ADB）"); return; }
                args = new[] { "shell" }.Concat(cmd.Split(' ', StringSplitOptions.RemoveEmptyEntries)).ToArray();
                break;
            case ConsoleMode.Fastboot:
                exe = PlatformTools.FastbootPath();
                if (exe is null) { AppendLine("未找到 fastboot（tools/ 或 KUNCLIENT_FASTBOOT）"); return; }
                args = cmd.Split(' ', StringSplitOptions.RemoveEmptyEntries);
                break;
            default:
                exe = "cmd.exe";
                args = new[] { "/c", cmd };
                break;
        }

        _output.IsReadOnly = true;   // 保留 UI 只读状态
        await StreamCommandAsync(exe, args, timeout, CancellationToken.None);
    }

    private async Task StreamCommandAsync(string exe, string[] args, TimeSpan timeout, CancellationToken ct)
    {
        var psi = new System.Diagnostics.ProcessStartInfo
        {
            FileName = exe,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            UseShellExecute = false,
            CreateNoWindow = true,
        };
        foreach (string a in args) psi.ArgumentList.Add(a);

        var tcs = new TaskCompletionSource<int>(TaskCreationOptions.RunContinuationsAsynchronously);
        using var p = new System.Diagnostics.Process { StartInfo = psi, EnableRaisingEvents = true };
        p.OutputDataReceived += (_, e) => { if (e.Data is not null) AppendLine(e.Data); };
        p.ErrorDataReceived += (_, e) => { if (e.Data is not null) AppendLine(e.Data); };
        p.Exited += (_, _) => tcs.TrySetResult(p.ExitCode);

        p.Start();
        p.BeginOutputReadLine();
        p.BeginErrorReadLine();

        using var cts = CancellationTokenSource.CreateLinkedTokenSource(ct);
        cts.CancelAfter(timeout);

        try
        {
            await Task.WhenAny(tcs.Task, Task.Delay(Timeout.Infinite, cts.Token)).ConfigureAwait(false);
        }
        catch (OperationCanceledException) { /* 已取消 */ }

        if (!tcs.Task.IsCompleted)
        {
            try { p.Kill(entireProcessTree: true); } catch { /* 已退出 */ }
            AppendLine($"（超时，已终止：{exe}）");
            return;
        }
        if (tcs.Task.Result != 0) AppendLine($"（退出码 {tcs.Task.Result}）");
    }

    private void AppendLine(string line)
    {
        var lines = _output.Text.Split('\n');
        string combined = _output.Text + line + "\n";
        if (lines.Length > kMaxLines)
        {
            var keep = lines.Skip(lines.Length - kMaxLines);
            _output.Text = string.Join('\n', keep);
        }
        else _output.Text = combined;
        _output.SelectionStart = _output.Text.Length;
    }
}
