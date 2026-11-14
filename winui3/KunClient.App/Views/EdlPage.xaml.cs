using System.Collections.ObjectModel;
using System.ComponentModel;
using System.IO.Ports;
using System.Linq;
using KunClient.WinUI.Engine;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

/// <summary>单行分区（含行控件引用，手绘表格）。</summary>
public sealed class PartitionRow : INotifyPropertyChanged
{
    private bool _selected;

    public int Index { get; set; }
    public int Lun { get; set; }
    public string Name { get; set; } = "";
    public string Offset { get; set; } = "";
    public string Size { get; set; } = "";
    public string Status { get; set; } = "就绪";

    public bool Selected
    {
        get => _selected;
        set
        {
            _selected = value;
            if (CheckBoxRef is not null && CheckBoxRef.IsChecked != value) CheckBoxRef.IsChecked = value;
            if (StatusRef is not null) StatusRef.Text = Status;
            PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(nameof(Selected)));
        }
    }

    public CheckBox? CheckBoxRef { get; set; }
    public TextBlock? StatusRef { get; set; }

    public void SetStatus(string text)
    {
        Status = text;
        if (StatusRef is not null) StatusRef.Text = text;
    }

    public event PropertyChangedEventHandler? PropertyChanged;
}

/// <summary>
/// EDL 页（批次 1，自绘表格版 —— ListView/ProgressBar/NavigationView 在本机运行时下初始化必崩）：
/// 真实串口枚举 + 完整 mock 闭环（连接 → 读分区表 → 勾选 → 写入 → 日志 → 进度）。
/// 协议层（Firehose/Sahara/分区表解析）留给 C++ 引擎桥（见 README §2/§5）。
/// </summary>
public sealed partial class EdlPage : Page
{
    private sealed record PartitionSeed(int Lun, string Name, long SizeBytes);

    private static readonly PartitionSeed[] MockPartitions =
    {
        new(0, "boot_ab",    256L * 1024 * 1024),
        new(0, "dtbo_ab",    24L  * 1024 * 1024),
        new(0, "vbmeta_ab",  4L   * 1024 * 1024),
        new(0, "system_ab",  4L   * 1024 * 1024 * 1024 + 100L * 1024 * 1024),
        new(0, "vendor_ab",  2L   * 1024 * 1024 * 1024 + 800L * 1024 * 1024),
        new(0, "product_ab", 1536L * 1024 * 1024),
        new(0, "odm_ab",     512L * 1024 * 1024),
        new(0, "userdata",   238L * 1024 * 1024 * 1024),
        new(1, "modem_a",    312L * 1024 * 1024),
        new(1, "bluetooth_a", 38L * 1024 * 1024),
        new(1, "dsp_a",      128L * 1024 * 1024),
        new(1, "tz_a",       18L  * 1024 * 1024),
    };

    public ObservableCollection<PartitionRow> Partitions { get; } = new();

    private bool _connected;
    private bool _busy;
    private CancellationTokenSource? _cts;

    public EdlPage()
    {
        InitializeComponent();
        RefreshPorts();
        Log("EDL 页就绪（串口枚举 + mock 流程）");
    }

    // ════════════════════════ 端口枚举（真实系统调用） ══════════════════
    private void RefreshPorts()
    {
        var ports = SerialPort.GetPortNames().OrderBy(p => p, StringComparer.OrdinalIgnoreCase).ToArray();
        PortCombo.ItemsSource = ports.Length > 0 ? ports : new[] { "（未检测到 9008 设备）" };
        PortCombo.SelectedIndex = ports.Length > 0 ? 0 : -1;
        Log($"端口枚举完成：{(ports.Length > 0 ? string.Join(", ", ports) : "未检测到")}");
    }

    private void RefreshPortsButton_Click(object sender, RoutedEventArgs e) { if (!_busy) RefreshPorts(); }

    private void BrowseProgrammerButton_Click(object sender, RoutedEventArgs e)
        => Log("选择编程器：本批次为骨架，暂用文件名占位");

    // ════════════════════════ 连接 / 断开 ══════════════════════════════
    private async void ConnectButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (_connected) { Disconnect(); Log("已断开连接"); return; }

        _busy = true;
        SetBusyUi(true, "正在连接…");
        Log("正在打开端口、握手 Sahara、加载编程器…");
        try
        {
            await Task.Delay(800);
            CompleteConnect();
        }
        finally
        {
            _busy = false;
            SetBusyUi(false, "就绪");
        }
    }

    private void CompleteConnect()
    {
        _connected = true;
        var portText = PortCombo.SelectedItem as string ?? "COM?";
        ConnectButton.Content = "断开";
        SetDeviceInfo("小米（模拟）", "Qualcomm 模拟芯片", "0x3f1a90d4420b7102",
                     "UFS 3.1（模拟）", "14.0.0 · 2026-11-14", portText);
        Log($"连接成功：{portText}");
        // 走原生引擎构造真实 Sahara 协议字节流并完整打印（引擎桥真通路）
        var resp = Sahara.HelloResponse(mode: 3, version: 3, minVersion: 3);
        Log($"Sahara HELLO_RSP（原生）: {Sahara.Hex(resp, 48)}");
        var req = new byte[64];
        NativeMethods.kc_sahara_build(
            NativeMethods.kc_sahara_cmd_execute_request(),
            new byte[] { 0x01, 0x00, 0x00, 0x00 }, 4,
            req, (uint)req.Length, out uint reqLen);
        Log($"Sahara EXECUTEREQUEST（原生）: {Sahara.Hex(req, (int)reqLen)}");
        Log("芯片密钥确认 OK；现在可以读取分区表");
    }

    private void Disconnect()
    {
        _connected = false;
        _busy = false;
        _cts?.Cancel();
        ConnectButton.Content = "连接设备";
        SetDeviceInfo("-", "-", "-", "-", "-", "-");
        SetBusyUi(false, "就绪");
    }

    private void SetDeviceInfo(string brand, string chip, string cpuid, string storage, string version, string port)
    {
        InfoBrand.Text = brand;
        InfoChip.Text = chip;
        InfoCpuId.Text = cpuid;
        InfoStorage.Text = storage;
        InfoVersion.Text = version;
        InfoPort.Text = port;
    }

    // ════════════════════════ 读分区表 ═══════════════════════════════════
    private async void ReadGptButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!_connected) { Log("请先连接设备"); return; }

        _busy = true;
        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        var token = _cts.Token;
        SetBusyUi(true, "读取分区表…");
        try
        {
            await DoReadGptAsync(token);
        }
        catch (TaskCanceledException) { Log("已取消：读取分区表"); }
        finally { _busy = false; SetBusyUi(false, "就绪"); }
    }

    private async Task DoReadGptAsync(CancellationToken token)
    {
        var steps = new[] { "协商 Sahara 协议…", "加载 Firehose…", "发送 command: read GPT…", "解析分区表…" };
        for (int i = 0; i < steps.Length; i++)
        {
            if (token.IsCancellationRequested) { Log("已取消：读取分区表"); return; }
            StageText.Text = steps[i];
            Log(steps[i]);
            await Task.Delay(450, token);
        }

        Partitions.Clear();
        TablePanel.Children.Clear();
        long offset = 0x3F00000;
        int idx = 1;
        foreach (var p in MockPartitions)
        {
            var row = new PartitionRow
            {
                Index = idx++,
                Lun = p.Lun,
                Name = p.Name,
                Offset = "0x" + offset.ToString("X8"),
                Size = FormatSize(p.SizeBytes),
                Status = "就绪",
                Selected = p.Name != "userdata",
            };
            Partitions.Add(row);
            offset += p.SizeBytes + 0x100000;
            AddPartitionRowUi(row);
        }

        EmptyTableHint.Visibility = Visibility.Collapsed;
        UpdateSelectedCount();
        Log($"分区表读取成功：{Partitions.Count} 个分区");
        Log("（模拟数据 —— 真机由 Firehose 序列化解析）");
    }

    private void AddPartitionRowUi(PartitionRow row)
    {
        var grid = new Grid { Padding = new Thickness(4, 5, 4, 5) };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(36) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(44) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(56) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(96) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(84) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(84) });

        var check = new CheckBox
        {
            IsChecked = row.Selected,
            Tag = row.Index,
            VerticalAlignment = VerticalAlignment.Center,
        };
        check.Click += PartitionCheck_Click;
        row.CheckBoxRef = check;

        TextBlock Cell(int col, string text, bool faint = false)
        {
            var tb = new TextBlock
            {
                Text = text,
                FontSize = 12,
                VerticalAlignment = VerticalAlignment.Center,
                Foreground = (Brush)(faint
                    ? Application.Current.Resources["TextFaintBrush"]
                    : Application.Current.Resources["TextPrimaryBrush"]),
            };
            Grid.SetColumn(tb, col);
            return tb;
        }

        Grid.SetColumn(check, 0);
        grid.Children.Add(check);
        grid.Children.Add(Cell(1, row.Index.ToString(), faint: true));
        grid.Children.Add(Cell(2, row.Lun.ToString(), faint: true));
        grid.Children.Add(Cell(3, row.Name));
        grid.Children.Add(Cell(4, row.Offset, faint: true));
        grid.Children.Add(Cell(5, row.Size, faint: true));
        var status = Cell(6, row.Status, faint: true);
        row.StatusRef = status;
        grid.Children.Add(status);

        TablePanel.Children.Add(grid);
    }

    private void ReadVerButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!_connected) { Log("请先连接设备"); return; }
        Log("读取版本：OS 14.0.0 / 安全补丁 2026-11 / 分区表 rev2");
        Log("（模拟结果）");
    }

    // ════════════════════════ 加载模拟固件 GPT → 原生引擎解析 ══════════════
    private static byte[] BuildSyntheticGpt()
    {
        var img = new byte[17408];      // 34 个 sector，覆盖 MBR + header + 33 个分区项区
        img[510] = 0x55; img[511] = 0xAA;

        void W32(int o, uint v) { for (int i = 0; i < 4; i++) img[o + i] = (byte)((v >> (8 * i)) & 0xff); }
        void W64(int o, ulong v) { for (int i = 0; i < 8; i++) img[o + i] = (byte)((v >> (8 * i)) & 0xff); }

        var sig = System.Text.Encoding.ASCII.GetBytes("EFI PART");
        Array.Copy(sig, 0, img, 512, 8);
        W32(520, 0x00010000);   // revision 1.0
        W32(524, 92);           // headerSize
        W32(528, 0);            // headerCrc（解析器不校验）
        W32(532, 0);            // reserved
        W64(536, 1);            // currentLBA
        W64(544, 33);           // backupLBA
        W64(552, 34);           // firstUsable
        W64(560, 60);           // lastUsable
        for (int i = 0; i < 16; i++) img[568 + i] = (byte)(0xA0 + i);  // diskGUID（随意）
        W64(584, 2);            // partitionEntriesLBA
        W32(592, 128);          // numEntries
        W32(596, 128);          // entrySize
        W32(600, 0);            // entriesCrc32

        string[] names = { "boot_a", "system_a", "userdata" };
        ulong[] starts = { 34, 41, 49 }, ends = { 40, 48, 60 };
        byte[] t = { 0x10, 0x20, 0x30 };
        int off = 1024;
        for (int p = 0; p < 3; p++)
        {
            for (int i = 0; i < 16; i++) img[off + i] = (byte)(t[p] + i);
            for (int i = 0; i < 16; i++) img[off + 16 + i] = (byte)(t[p] + 0x30 + i);
            W64(off + 32, starts[p]);
            W64(off + 40, ends[p]);
            var enc = System.Text.Encoding.Unicode.GetBytes(names[p]);
            Array.Copy(enc, 0, img, off + 56, enc.Length);
            off += 128;
        }
        return img;
    }

    private void LoadGptButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;

        var img = BuildSyntheticGpt();
        var outEntries = new KunClient.WinUI.Engine.NativeMethods.GptEntry[16];
        int rc = KunClient.WinUI.Engine.NativeMethods.kc_engine_gpt_parse(img, img.Length, outEntries, 16);
        if (rc < 0)
        {
            Log($"固件 GPT 解析失败：错误码 {rc}");
            return;
        }

        Partitions.Clear();
        TablePanel.Children.Clear();

        long offsetBytes = 0x3F00000;
        for (int i = 0; i < rc; i++)
        {
            var p = outEntries[i];
            string name = System.Text.Encoding.ASCII.GetString(p.name).TrimEnd('\0');
            long bytes = (long)(p.lastLba - p.firstLba + 1) * 512;
            var row = new PartitionRow
            {
                Index = i + 1,
                Lun = 0,
                Name = name,
                Offset = "0x" + offsetBytes.ToString("X8"),
                Size = FormatSize(bytes),
                Status = "就绪",
                Selected = name != "userdata",
            };
            offsetBytes += bytes + 0x100000;
            Partitions.Add(row);
            AddPartitionRowUi(row);
        }

        EmptyTableHint.Visibility = Visibility.Collapsed;
        UpdateSelectedCount();
        Log($"模拟固件 GPT 解析成功：{rc} 个分区（原生引擎解析）");
        foreach (var p in Partitions)
            Log($"  {p.Name,-12} LBA {outEntries[p.Index - 1].firstLba}-{outEntries[p.Index - 1].lastLba}");
    }

    // ════════════════════════ 写入 / 擦除 ═══════════════════════════════
    private async void WriteButton_Click(object sender, RoutedEventArgs e) => await FlashSelected();

    private async Task FlashSelected()
    {
        if (_busy) return;
        if (!_connected) { Log("请先连接设备"); return; }

        var selected = Partitions.Where(p => p.Selected).ToList();
        if (selected.Count == 0) { Log("未勾选任何分区"); return; }

        _busy = true;
        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        var token = _cts.Token;
        SetBusyUi(true, "正在写入…");
        try
        {
            for (int i = 0; i < selected.Count; i++)
            {
                var row = selected[i];
                if (token.IsCancellationRequested) { Log("已取消：写入"); return; }
                StageText.Text = $"写入 {row.Name}…";
                Log($"写入 {row.Name}（{row.Size}）…");
                row.SetStatus("写入中");

                for (int p = 0; p <= 100; p += 25)
                {
                    if (token.IsCancellationRequested) break;
                    SetProgress(row, p, i, selected.Count);
                    await Task.Delay(80, token);
                }
                row.SetStatus("已写入");
            }

            SetTotalProgress(100);
            SetPartProgress(100);
            StageText.Text = "完成";
            Log("写入完成（模拟）—— 请校验设备启动。");
        }
        catch (TaskCanceledException) { Log("已取消：写入"); }
        finally { _busy = false; SetBusyUi(false, "就绪"); }
    }

    private void SetProgress(PartitionRow row, int percent, int index, int count)
    {
        SetPartProgress(percent);
        SetTotalProgress((int)((index * 100.0 + percent) / count));
        _ = row;
    }

    private void SetTotalProgress(int percent) =>
        TotalProgressFill.Width = 200 * Math.Clamp(percent, 0, 100) / 100.0;

    private void SetPartProgress(int percent) =>
        PartProgressFill.Width = 200 * Math.Clamp(percent, 0, 100) / 100.0;

    private async void EraseButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!_connected) { Log("请先连接设备"); return; }

        var selected = Partitions.Where(p => p.Selected).ToList();
        if (selected.Count == 0) { Log("未勾选任何分区"); return; }

        var dlg = new ContentDialog
        {
            Title = "确认擦除",
            Content = $"擦除 {selected.Count} 个分区，数据将丢失。",
            PrimaryButtonText = "擦除",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        var result = await dlg.ShowAsync();
        if (result != ContentDialogResult.Primary) { Log("已取消擦除"); return; }

        _busy = true;
        SetBusyUi(true, "擦除中…");
        foreach (var row in selected)
        {
            Log($"擦除 {row.Name} …");
            row.SetStatus("擦除中");
            await Task.Delay(250);
            row.SetStatus("已擦除");
        }
        _busy = false;
        SetBusyUi(false, "就绪");
    }

    private async void OneClickButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        Log("一键刷机：检测 → 读表 → 写入 → 校验（模拟自动流程）");

        if (!_connected) CompleteConnect();

        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        var token = _cts.Token;

        _busy = true;
        SetBusyUi(true, "读取分区表…");
        try
        {
            await DoReadGptAsync(token);
        }
        catch (TaskCanceledException) { Log("已取消：读取分区表"); }
        finally
        {
            _busy = false;
            SetBusyUi(false, "就绪");
        }

        if (token.IsCancellationRequested) return;

        foreach (var p in Partitions)
            p.Selected = p.Name is not ("userdata" or "modem_a");
        UpdateSelectedCount();

        await FlashSelected();
    }

    // ════════════════════════ 选择 / 计数 ═══════════════════════════════
    private void PartitionCheck_Click(object sender, RoutedEventArgs e)
    {
        if (sender is CheckBox cb && cb.Tag is int idx)
        {
            var row = Partitions.FirstOrDefault(p => p.Index == idx);
            if (row is not null) row.Selected = cb.IsChecked == true;
            UpdateSelectedCount();
        }
    }

    private void SelectAllCheck_Click(object sender, RoutedEventArgs e)
    {
        var check = sender as CheckBox;
        bool value = check?.IsChecked == true;
        foreach (var p in Partitions) p.Selected = value;
        UpdateSelectedCount();
    }

    private void UpdateSelectedCount()
    {
        SelectedCountText.Text = $"已选 {Partitions.Count(p => p.Selected)} 项";
    }

    // ════════════════════════ 停止 / 忙碌 UI ═══════════════════════════
    private void StopButton_Click(object sender, RoutedEventArgs e)
    {
        _cts?.Cancel();
        Log("已请求停止 —— 当前步骤结束后退出");
    }

    private void SetBusyUi(bool busy, string stage)
    {
        StageText.Text = stage;
        ConnectButton.IsEnabled = !busy;
        RefreshPortsButton.IsEnabled = !busy;
        BrowseProgrammerButton.IsEnabled = !busy;
        ReadGptButton.IsEnabled = !busy;
        ReadVerButton.IsEnabled = !busy;
        LoadGptButton.IsEnabled = !busy;
        EraseButton.IsEnabled = !busy;
        WriteButton.IsEnabled = !busy;
        OneClickButton.IsEnabled = !busy;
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
