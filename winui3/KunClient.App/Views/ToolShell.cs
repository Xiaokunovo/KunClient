using KunClient.WinUI.Engine;
// ─────────────────────────────────────────────────────────────────────────────
//  ToolShell — adb/fastboot 工具页的共享骨架
//    · 左栏：滚动面板（ShellBody），标题 + 副标题 + 主体卡片
//    · 右栏：操作日志 TextBox + 状态行 + 清空按钮
//    · Busy 状态：isBusy + busyText
//    · RequireLicenseAsync(name) 统一订阅校验
//
//  【重要】视觉树不在基类构造里构建：构造函数里对派生类字段一律是默认值（null），
//  而 XAML UIElementCollection.Add(null) 会直接以 0xc000027b（stowed
//  exception）把进程带走（WindowsAppRuntime 2.6.5 实测）。因此整棵树的
//  构建被延迟到第一次访问 RootGrid 时（此时派生类一定已经完成构造）。
// ─────────────────────────────────────────────────────────────────────────────
using System.Text;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

internal abstract class ToolShell
{
    private readonly TextBox _log = new()
    {
        IsReadOnly = true,
        AcceptsReturn = true,
        TextWrapping = TextWrapping.Wrap,
        FontFamily = new FontFamily("Consolas"),
        FontSize = 12,
    };

    private readonly TextBlock _status = new()
    {
        Text = "就绪",
        FontSize = 12,
        Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
        VerticalAlignment = VerticalAlignment.Center,
    };

    private readonly TextBlock _title = new()
    {
        Style = (Style)Application.Current.Resources["TitleTextBlockStyle"],
    };

    private readonly TextBlock _subtitle = new()
    {
        FontSize = 12,
        Foreground = (Brush)Application.Current.Resources["TextMutedBrush"],
    };

    private readonly TextBlock _licenseHint = new()
    {
        FontSize = 11,
        Foreground = (Brush)Application.Current.Resources["TextMutedBrush"],
        TextWrapping = TextWrapping.Wrap,
        Margin = new Thickness(0, 10, 0, 0),
        Text = "工具执行成功/失败由 adb / fastboot / 本地解压器原样返回；不调用网络下载。",
    };

    private readonly System.Threading.SynchronizationContext? _syncCtx;

    public ToolShell(string title, string subtitle)
    {
        // 构造时捕获 UI 线程的同步上下文 —
        _syncCtx = System.Threading.SynchronizationContext.Current;

        TitleText = title;
        SubtitleText = subtitle;
        _title.Text = title;
        _subtitle.Text = subtitle;
        _log.Text = "";
        Log(title + " 页就绪");
    }

    private Grid? _rootGrid;

    /// <summary>整棵视觉树（首次访问时惰性构建；此时派生页面一定已经构造完毕）。</summary>
    public Grid RootGrid => _rootGrid ??= BuildShellVisualTree();

    public TextBox LogBox => _log;
    public string TitleText { get; }
    public string SubtitleText { get; }
    public bool IsBusy { get; private set; }

    /// <summary>子类实现：向左栏 StackPanel 添加控件。</summary>
    protected abstract void BuildLeft(StackPanel panel);

    /// <summary>设置 busy 状态（线程安全）。</summary>
    public void SetBusy(bool busy, string stage)
    {
        var queue = _rootGrid?.DispatcherQueue;
        if (queue is not null && queue.TryEnqueue(() => SetBusySync(busy, stage))) return;
        // 对象未附着 / 投递失败：投回构造时捕获的同步上下文（始终是 UI 线程）
        _syncCtx?.Post(_ => SetBusySync(busy, stage), null);
    }

    private void SetBusySync(bool busy, string stage)
    {
        IsBusy = busy;
        _status.Text = busy ? stage : "就绪";
    }

    /// <summary>追加日志（从任意线程调都投回 UI 线程）。</summary>
    public void Log(string text)
    {
        if (string.IsNullOrEmpty(text)) return;
        var queue = _rootGrid?.DispatcherQueue;
        if (queue is not null && queue.TryEnqueue(() => AppendLogSync(text))) return;
        _syncCtx?.Post(_ => AppendLogSync(text), null);
    }

    private void AppendLogSync(string text)
    {
        foreach (string raw in text.Split('\n'))
        {
            string line = raw.TrimEnd('\r');
            if (line.Length == 0) continue;
            _log.Text += $"[{DateTime.Now:HH:mm:ss}] {line}\n";
        }
        _log.SelectionStart = _log.Text.Length;
    }

    /// <summary>把任意回调投到 UI 线程（从任意线程调用都安全）。</summary>
    protected void PostToUi(Action action) => _syncCtx?.Post(_ => action(), null);

    /// <summary>订阅校验：未登录/未授权返回 false 并记日志（与 Qt guardAndConsume 一致口径）。</summary>
    public async Task<bool> RequireLicenseAsync(string action)
    {
        var auth = CliBridge.ReadAuth();
        if (auth.LoggedIn && auth.Licensed) return true;

        var dlg = new ContentDialog
        {
            Title = "需要登录 / 订阅",
            Content = $"{action}\n\n此工具需要有效订阅（现有设备：{auth.UserName ?? "未登录"}）。\n请去「账户」页登录并开通订阅。",
            PrimaryButtonText = "前往订阅",
            CloseButtonText = "取消",
        };
        if (_rootGrid?.XamlRoot is not null)
        {
            dlg.XamlRoot = _rootGrid.XamlRoot;
            var result = await dlg.ShowAsync();
            Log(result == ContentDialogResult.Primary ? "用户选择前往订阅。" : "已取消（未授权）");
        }
        return false;
    }

    /// <summary>确认弹窗（是/否语境）。</summary>
    public async Task<bool> ConfirmAsync(string title, string message, string confirmText)
    {
        var dlg = new ContentDialog
        {
            Title = title,
            Content = message,
            PrimaryButtonText = confirmText,
            CloseButtonText = "取消",
        };
        if (_rootGrid?.XamlRoot is not null)
        {
            dlg.XamlRoot = _rootGrid.XamlRoot;
            return await dlg.ShowAsync() == ContentDialogResult.Primary;
        }
        return false;
    }

    // ── 视觉树惰性构建（此时派生页面一定已经构造完毕，字段均非空）────────────────

    private Grid BuildShellVisualTree()
    {
        var bodyPanel = new StackPanel { Spacing = 10 };
        bodyPanel.Children.Add(_title);
        bodyPanel.Children.Add(_subtitle);
        BuildLeft(bodyPanel);
        bodyPanel.Children.Add(_licenseHint);

        var bodyScroll = new ScrollViewer
        {
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            Content = bodyPanel,
        };

        var leftCard = new Border
        {
            Background = (Brush)Application.Current.Resources["SurfaceBrush"],
            CornerRadius = (CornerRadius)Application.Current.Resources["CardCorner"],
            Padding = new Thickness(14),
            Margin = new Thickness(0, 0, 12, 0),
            Child = bodyScroll,
        };

        var rightCard = new Border
        {
            Background = (Brush)Application.Current.Resources["SurfaceBrush"],
            CornerRadius = (CornerRadius)Application.Current.Resources["CardCorner"],
            Padding = new Thickness(12),
        };

        var rightGrid = new Grid();
        rightGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        rightGrid.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        rightGrid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

        var headerRow = new Grid { ColumnSpacing = 8 };
        headerRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        headerRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var headerLabel = new TextBlock
        {
            Text = "操作日志",
            FontSize = 12,
            Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            VerticalAlignment = VerticalAlignment.Center,
        };
        headerRow.Children.Add(headerLabel);
        Grid.SetColumn(headerLabel, 0);

        headerRow.Children.Add(_status);
        Grid.SetColumn(_status, 1);

        rightGrid.Children.Add(headerRow);
        Grid.SetRow(_log, 1);
        rightGrid.Children.Add(_log);

        var clearBtn = new Button { Content = "清空日志", Padding = new Thickness(8, 2, 8, 2) };
        clearBtn.Click += (_, _) => { _log.Text = string.Empty; };
        var tipRow = new Grid { ColumnSpacing = 8 };
        tipRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        tipRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        var tip = new TextBlock
        {
            Text = "",
            FontSize = 11,
            Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            VerticalAlignment = VerticalAlignment.Center,
        };
        tipRow.Children.Add(tip);
        Grid.SetColumn(tip, 0);
        tipRow.Children.Add(clearBtn);
        Grid.SetColumn(clearBtn, 1);
        rightGrid.Children.Add(tipRow);
        Grid.SetRow(tipRow, 2);
        rightCard.Child = rightGrid;

        var root = new Grid
        {
            Background = (Brush)Application.Current.Resources["AppBackgroundBrush"],
            Padding = new Thickness(12),
        };
        root.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(420) });
        root.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        Grid.SetColumn(leftCard, 0);
        root.Children.Add(leftCard);
        Grid.SetColumn(rightCard, 1);
        root.Children.Add(rightCard);
        return root;
    }
}
