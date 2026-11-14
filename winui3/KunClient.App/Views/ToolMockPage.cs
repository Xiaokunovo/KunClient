using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

/// <summary>一个动作 = 标签 + 日志行 +（可选）危险确认。</summary>
public sealed record ToolAction(string Label, string LogLine, bool RequiresConfirm = false);

/// <summary>一节 = 组标题 + 动作列表。</summary>
public sealed record ToolSection(string Heading, params ToolAction[] Actions);

/// <summary>页面规格：标题、副标题、分区。</summary>
public sealed record ToolPageSpec(string Title, string Subtitle, params ToolSection[] Sections);

/// <summary>
/// 工具页构建器（组合封装；不派生 Page，避免与 XAML partial 的基类冲突）。
/// 用法：Content = new ToolPageHost(Spec).Build();
/// </summary>
public sealed class ToolPageHost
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
    };

    private bool _busy;

    public ToolPageHost(ToolPageSpec spec)
    {
        Spec = spec;
        Log($"{spec.Title} 页就绪（mock 骨架）");
    }

    public ToolPageSpec Spec { get; }

    public Grid Build()
    {
        var root = new Grid();
        root.Background = (Brush)Application.Current.Resources["AppBackgroundBrush"];
        root.Padding = new Thickness(12);
        root.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(330) });
        root.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        // ── 左栏：配置卡 ──
        var card = new Border
        {
            Background = (Brush)Application.Current.Resources["SurfaceBrush"],
            CornerRadius = (CornerRadius)Application.Current.Resources["CardCorner"],
            Padding = new Thickness(16),
            Margin = new Thickness(0, 0, 12, 0),
        };
        var cardPanel = new StackPanel { Spacing = 10 };
        cardPanel.Children.Add(new TextBlock
        {
            Text = Spec.Title,
            Style = (Style)Application.Current.Resources["TitleTextBlockStyle"],
        });
        cardPanel.Children.Add(new TextBlock
        {
            Text = Spec.Subtitle,
            FontSize = 12,
            Foreground = (Brush)Application.Current.Resources["TextMutedBrush"],
        });

        foreach (var section in Spec.Sections)
        {
            cardPanel.Children.Add(new TextBlock
            {
                Text = section.Heading,
                Margin = new Thickness(0, 6, 0, 0),
                FontSize = 13,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });

            foreach (var action in section.Actions)
            {
                var btn = new Button
                {
                    Content = action.Label,
                    HorizontalAlignment = HorizontalAlignment.Stretch,
                };
                var a = action;
                btn.Click += async (_, _) => await RunActionAsync(a, btn);
                cardPanel.Children.Add(btn);
            }
        }

        cardPanel.Children.Add(_status);
        card.Child = new ScrollViewer { Content = cardPanel };
        Grid.SetColumn(card, 0);
        root.Children.Add(card);

        // ── 右栏：日志 ──
        var logCard = new Border
        {
            Background = (Brush)Application.Current.Resources["SurfaceBrush"],
            CornerRadius = (CornerRadius)Application.Current.Resources["CardCorner"],
            Padding = new Thickness(12),
        };
        var logPanel = new Grid();
        logPanel.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        logPanel.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        logPanel.Children.Add(new TextBlock
        {
            Text = "操作日志",
            FontSize = 12,
            Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
        });
        Grid.SetRow(_log, 1);
        logPanel.Children.Add(_log);
        logCard.Child = logPanel;
        Grid.SetColumn(logCard, 1);
        root.Children.Add(logCard);

        return root;
    }

    private async Task RunActionAsync(ToolAction action, Button source)
    {
        if (_busy) return;

        if (action.RequiresConfirm)
        {
            var dlg = new ContentDialog
            {
                Title = $"确认：{action.Label}",
                Content = "该操作会修改设备 / 文件，确认继续？",
                PrimaryButtonText = "确认",
                CloseButtonText = "取消",
                XamlRoot = source.XamlRoot,
            };
            var result = await dlg.ShowAsync();
            if (result != ContentDialogResult.Primary) { Log($"已取消：{action.Label}"); return; }
        }

        _busy = true;
        source.IsEnabled = false;
        Log($"→ {action.Label}");
        try
        {
            await Task.Delay(650);
            Log(action.LogLine);
        }
        finally
        {
            _busy = false;
            source.IsEnabled = true;
        }
    }

    private void Log(string line)
    {
        var stamp = DateTime.Now.ToString("HH:mm:ss");
        _log.Text += $"[{stamp}] {line}\n";
        _log.SelectionStart = _log.Text.Length;
    }
}
