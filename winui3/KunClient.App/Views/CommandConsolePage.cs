using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

/// <summary>命令行（mini console，mock 回显）。</summary>
public sealed partial class CommandConsolePage : Page
{
    private readonly TextBox _output = new()
    {
        IsReadOnly = true,
        AcceptsReturn = true,
        TextWrapping = TextWrapping.Wrap,
        FontFamily = new FontFamily("Consolas"),
        FontSize = 12,
    };

    private readonly TextBox _input = new()
    {
        PlaceholderText = "输入命令…（试试 help / getprop / reboot）",
        FontFamily = new FontFamily("Consolas"),
        FontSize = 12,
    };

    public CommandConsolePage()
    {
        Content = BuildUi();
        Append("KunClient mini shell（mock）\n输入 help 查看可用命令。");
    }

    private Grid BuildUi()
    {
        var grid = new Grid();
        grid.Background = (Brush)Application.Current.Resources["AppBackgroundBrush"];
        grid.Padding = new Thickness(12);

        var panel = new Grid();
        panel.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        panel.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        panel.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

        panel.Children.Add(new TextBlock
        {
            Text = "命令行",
            Style = (Style)Application.Current.Resources["TitleTextBlockStyle"],
            Margin = new Thickness(0, 0, 0, 8),
        });
        Grid.SetRow(_output, 1);
        panel.Children.Add(_output);

        var inputRow = new Grid { Margin = new Thickness(0, 8, 0, 0) };
        inputRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        inputRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        inputRow.Children.Add(_input);
        var runBtn = new Button { Content = "执行", Margin = new Thickness(8, 0, 0, 0) };
        runBtn.Click += (_, _) => Run();
        Grid.SetColumn(runBtn, 1);
        inputRow.Children.Add(runBtn);
        Grid.SetRow(inputRow, 2);
        panel.Children.Add(inputRow);

        grid.Children.Add(panel);
        return grid;
    }

    private void Run()
    {
        var cmd = (_input.Text ?? "").Trim().ToLowerInvariant();
        if (cmd.Length == 0) return;

        Append($"$ {cmd}");
        switch (cmd)
        {
            case "help":
                Append("可用命令：\n  help      显示本帮助\n  getprop   显示设备属性\n  reboot    重启设备\n  ls        列出 /sdcard\n  version   显示引擎版本");
                break;
            case "getprop":
                Append("[ro.product.model]: [Pad 6]\n[ro.product.brand]: [Xiaomi]\n[ro.build.version.release]: [14]");
                break;
            case "reboot":
                Append("reboot 指令已发送（模拟）");
                break;
            case "ls":
                Append("DCIM/  Download/  Pictures/  Android/  data/");
                break;
            case "version":
                Append("KunClientEngine/2.3.6 (mock)");
                break;
            default:
                Append($"未知命令：{cmd}\n输入 help 查看可用命令");
                break;
        }

        _input.Text = "";
    }

    private void Append(string line)
    {
        var stamp = DateTime.Now.ToString("HH:mm:ss");
        foreach (var l in line.Split('\n'))
            _output.Text += $"[{stamp}] {l}\n";
        _output.SelectionStart = _output.Text.Length;
    }
}
