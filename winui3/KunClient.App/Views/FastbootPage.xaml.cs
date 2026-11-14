using System.Linq;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

/// <summary>单行镜像（手绘表格）。</summary>
public sealed class ImageRow
{
    public int Index { get; set; }
    public string Name { get; set; } = "";
    public string Size { get; set; } = "";
    public string Sha { get; set; } = "";

    public bool Selected
    {
        get => _selected;
        set
        {
            _selected = value;
            if (CheckBoxRef is not null && CheckBoxRef.IsChecked != value) CheckBoxRef.IsChecked = value;
        }
    }

    private bool _selected;

    public CheckBox? CheckBoxRef { get; set; }
    public TextBlock? StatusRef { get; set; }

    public void SetStatus(string s)
    {
        if (StatusRef is not null) StatusRef.Text = s;
    }
}

/// <summary>
/// FASTBOOT 页（批次 2）：mock fastboot 设备 + 镜像目录 + 勾选 + 写入 + 校验。
/// 真实 fastboot 协议通过 C++ 引擎桥（未接，见 README §5）。
/// </summary>
public sealed partial class FastbootPage : Page
{
    private sealed record ImageSeed(string Name, long SizeBytes);

    private static readonly ImageSeed[] MockImages =
    {
        new("boot_a",       64L  * 1024 * 1024),
        new("abl_a",        2L   * 1024 * 1024),
        new("vbmeta_a",     4L   * 1024 * 1024),
        new("dtbo_a",       12L  * 1024 * 1024),
        new("vendor_boot_a", 96L * 1024 * 1024),
        new("modem_a",      312L * 1024 * 1024),
    };

    public ObservableCollectionShim<ImageRow> Images { get; } = new();

    private bool _connected;
    private bool _busy;
    private CancellationTokenSource? _cts;

    public FastbootPage()
    {
        InitializeComponent();
        BuildTable();
        Log("fastboot 页就绪（mock 设备枚举）");
        _ = DispatcherQueue.TryEnqueue(RefreshDevices);
    }

    private void RefreshDevices()
    {
        // mock：USB 扫描出一台 fastboot 设备；真机走 fastboot oem device-id / getvar product
        DeviceCombo.ItemsSource = new[] { "FA8A66B12345AB (fastboot)" };
        DeviceCombo.SelectedIndex = 0;
        Log("枚举 fastboot 设备：FA8A66B12345AB（fastboot）");
    }

    private void RefreshDevicesButton_Click(object sender, RoutedEventArgs e) { if (!_busy) RefreshDevices(); }

    // ════════════════════════ 设备 ══════════════════════════════
    private async void ConnectButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (_connected) { Disconnect(); Log("已断开 fastboot 设备"); return; }

        _busy = true;
        SetBusyUi(true, "正在连接…");
        Log("打开 fastboot 端点、读取 product / serial …");
        try
        {
            await Task.Delay(600);
            _connected = true;
            ConnectButton.Content = "断开";
            InfoSerial.Text = "FA8A66B12345AB";
            InfoProduct.Text = "Xiaomi Pad（模拟）";
            InfoParts.Text = "12 个分区";
            Log("fastboot 设备已连接：FA8A66B12345AB");
        }
        finally
        {
            _busy = false;
            SetBusyUi(false, "就绪");
        }
    }

    private void Disconnect()
    {
        _connected = false;
        _busy = false;
        _cts?.Cancel();
        ConnectButton.Content = "连接设备";
        SetDeviceInfo("-", "-", "-");
        SetBusyUi(false, "就绪");
    }

    private void SetDeviceInfo(string serial, string product, string parts)
    {
        InfoSerial.Text = serial;
        InfoProduct.Text = product;
        InfoParts.Text = parts;
    }

    // ════════════════════════ 镜像表（自绘） ════════════════════════
    private void BuildTable()
    {
        TablePanel.Children.Clear();
        Images.Clear();

        int idx = 0;
        foreach (var seed in MockImages)
        {
            var row = new ImageRow
            {
                Index = idx++,
                Name = seed.Name,
                Size = FormatSize(seed.SizeBytes),
                Sha = "sha256-" + (seed.SizeBytes * 2654435761L % 0xfffffff).ToString("x7"),
            };
            Images.Add(row);

            var grid = new Grid { Padding = new Thickness(4, 5, 4, 5) };
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(36) });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(120) });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(90) });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(90) });

            var check = new CheckBox { Tag = row.Index, VerticalAlignment = VerticalAlignment.Center };
            check.Click += ImageCheck_Click;
            row.CheckBoxRef = check;

            TextBlock Cell(int col, string text, bool faint = false)
            {
                var tb = new TextBlock
                {
                    Text = text,
                    FontSize = 12,
                    VerticalAlignment = VerticalAlignment.Center,
                    Foreground = (Brush)Application.Current.Resources[faint ? "TextFaintBrush" : "TextPrimaryBrush"],
                };
                Grid.SetColumn(tb, col);
                return tb;
            }

            Grid.SetColumn(check, 0);
            grid.Children.Add(check);
            grid.Children.Add(Cell(1, row.Name));
            grid.Children.Add(Cell(2, row.Size, faint: true));
            grid.Children.Add(Cell(3, row.Sha, faint: true));
            var status = Cell(4, "就绪", faint: true);
            row.StatusRef = status;
            grid.Children.Add(status);

            TablePanel.Children.Add(grid);
        }

        UpdateSelectedCount();
    }

    private void ImageCheck_Click(object sender, RoutedEventArgs e)
    {
        if (sender is CheckBox cb && cb.Tag is int idx)
        {
            var row = Images.FirstOrDefault(r => r.Index == idx);
            if (row is not null) row.Selected = cb.IsChecked == true;
            UpdateSelectedCount();
        }
    }

    private void SelectAllCheck_Click(object sender, RoutedEventArgs e)
    {
        var check = sender as CheckBox;
        bool value = check?.IsChecked == true;
        foreach (var row in Images) row.Selected = value;
        UpdateSelectedCount();
    }

    private void UpdateSelectedCount()
    {
        SelectedCountText.Text = $"已选 {Images.Count(r => r.Selected)} 项";
    }

    // ════════════════════════ 写入（mock） ══════════════════════════════
    private async void FlashButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!_connected) { Log("请先连接 fastboot 设备"); return; }

        var selected = Images.Where(r => r.Selected).ToList();
        if (selected.Count == 0) { Log("未勾选任何镜像"); return; }

        _busy = true;
        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        var token = _cts.Token;
        SetBusyUi(true, "写入中…");
        try
        {
            for (int i = 0; i < selected.Count; i++)
            {
                var row = selected[i];
                if (token.IsCancellationRequested) { Log("已取消：写入"); return; }
                StageText.Text = $"写入 {row.Name}…";
                Log($"fastboot flash {row.Name} …");
                row.SetStatus("写入中");

                for (int p = 0; p <= 100; p += 20)
                {
                    if (token.IsCancellationRequested) break;
                    SetProgress(p, i, selected.Count);
                    await Task.Delay(60, token);
                }
                row.SetStatus("已写入");
            }

            if (VerifyCheck?.IsChecked == true)
            {
                StageText.Text = "校验中…";
                Log("fastboot getvar all …");
                await Task.Delay(500, token);
                Log("校验 OK（模拟）");
            }

            SetTotalProgress(100);
            SetPartProgress(100);
            StageText.Text = "完成";
            Log("刷写完成（模拟）");
        }
        catch (TaskCanceledException) { Log("已取消：写入"); }
        finally { _busy = false; SetBusyUi(false, "就绪"); }
    }

    private void SetProgress(int percent, int index, int count)
    {
        SetPartProgress(percent);
        SetTotalProgress((int)((index * 100.0 + percent) / count));
    }

    private void SetTotalProgress(int percent) =>
        TotalProgressFill.Width = 200 * Math.Clamp(percent, 0, 100) / 100.0;

    private void SetPartProgress(int percent) =>
        PartProgressFill.Width = 200 * Math.Clamp(percent, 0, 100) / 100.0;

    private void RebootButton_Click(object sender, RoutedEventArgs e)
    {
        if (!_connected) { Log("设备未连接"); return; }
        Log("fastboot reboot（模拟）");
    }

    private void StopButton_Click(object sender, RoutedEventArgs e)
    {
        _cts?.Cancel();
        Log("已请求停止");
    }

    private void SetBusyUi(bool busy, string stage)
    {
        StageText.Text = stage;
        ConnectButton.IsEnabled = !busy;
        RefreshDevicesButton.IsEnabled = !busy;
        FlashButton.IsEnabled = !busy;
        RebootButton.IsEnabled = !busy;
        StopButton.IsEnabled = busy;
    }

    private static string FormatSize(long bytes)
    {
        if (bytes >= 1024L * 1024 * 1024) return $"{bytes / 1024.0 / 1024 / 1024:0.0} GB";
        return $"{bytes / 1024.0 / 1024:0.0} MB";
    }

    private void Log(string line)
    {
        var stamp = DateTime.Now.ToString("HH:mm:ss");
        LogBox.Text += $"[{stamp}] {line}\n";
        LogBox.SelectionStart = LogBox.Text.Length;
    }
}

/// <summary>ObservableCollection 别名（避免额外 using 污染）。</summary>
public sealed class ObservableCollectionShim<T> : System.Collections.ObjectModel.ObservableCollection<T> { }
