using System.Collections.ObjectModel;
using System.ComponentModel;
using System.IO.Ports;
using System.Linq;
using System.Threading.Tasks;
using System.Collections.Generic;
using KunClient.WinUI.Engine;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

/// <summary>单行分区（含行控件引用，手绘表格）</summary>
public sealed class PartitionRow : INotifyPropertyChanged
{
    private bool _selected;

    public int Index { get; set; }
    public int Lun { get; set; }
    public string Name { get; set; } = "";
    public string Offset { get; set; } = "";
    public string Size { get; set; } = "";
    public string Status { get; set; } = "就绪";

    // 真实刷写需要的字段
    public ulong FirstLba { get; set; }
    public ulong SectorCount { get; set; }
    public ulong SizeBytes { get; set; }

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
/// EDL 页（批次 1 起）—— 真实链路：COM 枚举 → Sahara 握手/上传 → Firehose Configure →
/// getstorageinfo → 读 GPT（512/4096 自动嗅探）→ 备份/写入/擦除（Program/Erase + 用户确认）。
/// </summary>
public sealed partial class EdlPage : Page
{
    // ── 设备会话 ────────────────────────────────────────────────
    private EdlTransport? _transport;
    private FirehoseClient? _firehose;
    private SaharaClient? _sahara;
    private readonly List<string> _engineLog = new();
    private bool _connected;
    private bool _busy;
    private CancellationTokenSource? _cts;
    private int _sectorSize = 4096;                       // UFS(4K)；onconnect 时被 getstorageinfo 覆盖
    private Dictionary<string, string> _saharaIdentity = new();

    // ── GPT 行信息 ──────────────────────────────────────────────
    public ObservableCollection<PartitionRow> Partitions { get; } = new();

    public EdlPage()
    {
        InitializeComponent();
        RefreshPorts();
        Log("EDL 页就绪（串口枚举真；Sahara/Firehose 真实链路，等待设备）");
    }

    // ════════════════════════ 端口枚举 ═══════════════════════
    private void RefreshPorts()
    {
        var ports = SerialPort.GetPortNames().OrderBy(p => p, StringComparer.OrdinalIgnoreCase).ToArray();
        PortCombo.ItemsSource = ports.Length > 0 ? ports : new[] { "（未检测到 9008 设备）" };
        PortCombo.SelectedIndex = ports.Length > 0 ? 0 : -1;
        Log($"端口枚举完成：{(ports.Length > 0 ? string.Join(", ", ports) : "未检测到")}");
    }

    private void RefreshPortsButton_Click(object sender, RoutedEventArgs e) { if (!_busy) RefreshPorts(); }

    private async void BrowseProgrammerButton_Click(object sender, RoutedEventArgs e)
    {
        var picker = new Windows.Storage.Pickers.FileOpenPicker();
        picker.FileTypeFilter.Add(".mbn");
        picker.FileTypeFilter.Add(".elf");
        picker.FileTypeFilter.Add(".melf");
        picker.FileTypeFilter.Add(".bin");
        picker.FileTypeFilter.Add("*");
        picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
        WinRT.Interop.InitializeWithWindow.Initialize(picker,
            WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
        var file = await picker.PickSingleFileAsync();
        if (file is not null) ProgrammerBox.Text = file.Path;
    }

    private async void RomDirButton_Click(object sender, RoutedEventArgs e)
    {
        var picker = new Windows.Storage.Pickers.FolderPicker();
        picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
        picker.FileTypeFilter.Add("*");
        WinRT.Interop.InitializeWithWindow.Initialize(picker,
            WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
        var folder = await picker.PickSingleFolderAsync();
        if (folder is not null) RomDirBox.Text = folder.Path;
    }

    private async void RomMatchButton_Click(object sender, RoutedEventArgs e)
    {
        string dir = RomDirBox.Text?.Trim() ?? "";
        if (dir.Length == 0 || !System.IO.Directory.Exists(dir)) { Log("请先选择固件目录"); return; }
        if (_busy) return;

        await Task.Run(() =>
        {
            int matched = 0, missing = 0;
            foreach (var row in Partitions)
            {
                string name = row.Name;
                string? hit = null;
                foreach (string ext in new[] { ".img", ".bin", ".mbn" })
                {
                    string candidate = System.IO.Path.Combine(dir, name + ext);
                    if (System.IO.File.Exists(candidate)) { hit = candidate; break; }
                }
                if (hit is not null) matched++; else missing++;
            }
            Log($"[EDL] 自动匹配：{matched} 个分区有镜像，{missing} 个缺失（目录 {System.IO.Path.GetFileName(dir)}）");
        });
    }

    // ════════════════════════ 连接 / 断开 ══════════════════════════════
    private async void ConnectButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (_connected) { await DisconnectAsync(); Log("已断开连接"); return; }

        string port = PortCombo.SelectedItem as string ?? "";
        if (port.Length == 0 || port.StartsWith("（", StringComparison.Ordinal)) { Log("请选择 9008 端口"); return; }

        string programmer = ProgrammerBox.Text?.Trim() ?? "";
        if (programmer.Length == 0)
        {
            BrowseProgrammerButton_Click(sender, new RoutedEventArgs());
            return;
        }
        if (!System.IO.File.Exists(programmer)) { Log("Firehose 编程器文件不存在：" + programmer); return; }

        _busy = true;
        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        SetBusyUi(true, "正在连接…");
        Log($"打开 {port}，开始 Sahara 握手 + 上传编程器 → {System.IO.Path.GetFileName(programmer)} …");

        var tcs = new TaskCompletionSource<bool>();
        try
        {
            await Task.Run(() =>
            {
                var progress = new Progress<(ulong sent, ulong total)>(p =>
                {
                    ulong pct = p.total > 0 ? p.sent * 100 / p.total : 0;
                    SetBusyUi(true, $"上传编程器… {pct}%");
                    if (pct % 10 == 0) DispatcherQueue.TryEnqueue(() => Log($"[Sahara] 上传进度 {pct}%（{p.sent / 1024}/{p.total / 1024} KB）"));
                });

                _transport?.Dispose();
                _transport = new EdlTransport();
                if (!_transport.Open(port, out string? openErr))
                {
                    Log("打开端口失败：" + openErr);
                    tcs.SetResult(false);
                    return;
                }

                var identity = new Dictionary<string, string>();
                _engineLog.Clear();
                _sahara = new SaharaClient(_transport, _engineLog, (ulong a, ulong b) =>
                {
                    // 注意：这是从后台线程回调，必须投回 UI 线程
                    DispatcherQueue.TryEnqueue(() =>
                    {
                        ulong pct = b > 0 ? a * 100 / b : 0;
                        StageText.Text = $"上传编程器… {pct}%";
                    });
                }, () => _cts?.IsCancellationRequested == true);

                // Hello：先被动等，不行就主动唤醒命令模式再等
                bool helloOk = _sahara.WaitForHello(out byte[]? hello, out string? helloErr);
                if (!helloOk)
                {
                    Log("设备未主动送 Hello，切换命令模式唤醒…");
                    for (int attempt = 1; attempt <= 3 && !helloOk; attempt++)
                    {
                        if (!_sahara.SendHelloResponse(3, out string? cmdErr)) { Log("唤醒 #" + attempt + " 发送失败：" + cmdErr); }
                        helloOk = _sahara.WaitForHello(out hello, out helloErr);
                        if (helloOk) break;
                        Log($"唤醒 #{attempt}：仍未收到 Hello（{helloErr}）");
                        Thread.Sleep(500);
                    }
                }
                if (!helloOk) { Log("Sahara 握手失败：" + helloErr); Log(string.Join("\n", _engineLog)); tcs.SetResult(false); return; }

                Log("Sahara Hello 收到。开始上传编程器（queryIdentity=true）…");
                bool uploadOk = _sahara.UploadProgrammer(programmer, identity, out string? uploadErr, queryIdentity: true);
                foreach (string line in _engineLog) Log(line);
                if (!uploadOk)
                {
                    Log("Sahara 上传失败：" + uploadErr);
                    tcs.SetResult(false);
                    return;
                }

                _saharaIdentity = identity;
                if (_saharaIdentity.TryGetValue("productName", out string? pn) ||
                    _saharaIdentity.TryGetValue("product_name", out pn))
                    Log("设备识别 productName: " + pn);
                if (_saharaIdentity.TryGetValue("brand", out string? br))
                    Log("设备识别 brand: " + br);
                if (_saharaIdentity.TryGetValue("model", out string? modelValue))
                    Log("设备识别 model: " + modelValue);

                // Firehose
                _firehose = new FirehoseClient(_transport, _engineLog,
                    (ulong done, ulong total) => PostToUi(() =>
                    {
                        int pct = total > 0 ? (int)(done * 100 / total) : 0;
                        SetPartProgress(pct);
                        StageText.Text = $"传输 {pct}%";
                    }),
                    () => _cts?.IsCancellationRequested == true);
                string storage = StorageCombo.SelectedIndex == 1 ? "emmc" : "ufs";
                if (!_firehose.Ping(out string? pingErr))
                {
                    Log("Firehose nop ping 失败：" + pingErr);
                    Log(string.Join("\n", _engineLog));
                    tcs.SetResult(false);
                    return;
                }
                Log("Firehose ping 成功。开始 configure…");
                if (!_firehose.Configure(storage, out string? cfgErr))
                {
                    Log("Firehose configure 失败：" + cfgErr);
                    Log(string.Join("\n", _engineLog));
                    tcs.SetResult(false);
                    return;
                }

                // getstorageinfo(LUN 0/1，确认存储介质与块大小)
                _engineLog.Clear();
                ulong storageBytes = 0;
                if (_firehose.GetStorageInfo(0, out ulong lun0Bytes, out string? lun0Err))
                {
                    storageBytes = lun0Bytes;
                    Log($"getstorageinfo LUN0: {lun0Bytes} 字节（{lun0Bytes / 1024.0 / 1024 / 1024:0.00} GB）");
                }
                else
                {
                    Log("getstorageinfo LUN0 失败：" + lun0Err);
                }

                // 4K（UFS）还是 512（eMMC）：从 Detected 里取 block_size
                if (_firehose.Detected.TryGetValue("block_size_hex", out string? bsh))
                {
                    // block_size_hex 在 Detected 里通常是 "00001000" 这类 hex 字符串
                    if (ulong.TryParse(bsh.Replace("0x", "", StringComparison.OrdinalIgnoreCase),
                                       System.Globalization.NumberStyles.HexNumber, null, out ulong blk) && blk > 0)
                        _sectorSize = (int)blk;
                }
                _sectorSize = Math.Clamp(_sectorSize, 512, 4096);

                string mic = _firehose.Detected.TryGetValue("prod_name", out string? pn2) ? pn2 : "";
                string brand = _saharaIdentity.TryGetValue("brand", out string? b1) ? b1
                    : (string.IsNullOrEmpty(mic) ? "?" : mic);

                string chipName = _saharaIdentity.TryGetValue("product_name", out string? pName)
                    ? pName
                    : (_saharaIdentity.TryGetValue("productName", out string? pName2) ? pName2 : "-");
                string model = _saharaIdentity.TryGetValue("model", out string? md) ? md : "-";

                SetDeviceInfo(brand, chipName, "-", $"{(_sectorSize == 4096 ? "UFS" : "eMMC")} · {storageBytes / 1024.0 / 1024 / 1024:0.0} GB",
                              "-", port);
                tcs.SetResult(true);
            });
            bool ok = await tcs.Task;
            if (ok)
            {
                _connected = true;
                ConnectButton.Content = "断开";
                foreach (string line in _engineLog) Log(line);
                Log("连接成功：" + port);
            }
        }
        finally
        {
            _busy = false;
            SetBusyUi(false, "就绪");
        }
    }

    private Task DisconnectAsync()
    {
        try { _transport?.Dispose(); } catch { /* 已关闭 */ }
        _transport = null; _firehose = null; _sahara = null;
        _connected = false;
        _busy = false;
        _cts?.Cancel();
        ConnectButton.Content = "连接设备";
        SetDeviceInfo("-", "-", "-", "-", "-", "-");
        SetBusyUi(false, "就绪");
        return Task.CompletedTask;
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

    // ════════════════════════ 读分区表（真 GPT）═════════════════════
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
            await Task.Run(() => DoReadGpt(token));
        }
        catch (Exception ex)
        {
            Log("读取分区表异常：" + ex.Message);
        }
        finally { _busy = false; SetBusyUi(false, "就绪"); }
    }

    private void DoReadGpt(CancellationToken token)
    {
        if (_firehose is null) { Log("Firehose 会话未建立"); return; }

        Partitions.Clear();
        // 清空分区表 UI
        DispatcherQueue.TryEnqueue(() => TablePanel.Children.Clear());

        var rows = new List<PartitionRow>();
        var seenNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        int idx = 1;

        for (int lun = 0; lun < 6; lun++)
        {
            if (token.IsCancellationRequested) return;
            if (!_firehose.GetStorageInfo(lun, out _, out _)) continue;

            Log($"读取 LUN {lun} GPT…");
            byte[]? head = _firehose.ReadToByteArray(0, 34, lun, _sectorSize, out string? readErr);
            if (head is null) { Log($"  LUN {lun} GPT 读取失败：{readErr}"); continue; }

            int ss = GptParser.SniffSectorSize(head);
            if (ss == 0) { Log($"  LUN {lun} 头里没找到 “EFI PART” 签名"); continue; }
            if (ss != _sectorSize) { _sectorSize = ss; Log($"  嗅探到扇区大小：{ss}"); }

            var entries = GptParser.ParseGpt(head, ss);
            Log($"  LUN {lun}: {entries.Count} 个分区");
            foreach (var entry in entries)
            {
                if (!seenNames.Add(entry.Name)) continue;   // 多 LUN 同构 GPT，去重
                ulong firstLba = entry.FirstLba, lastLba = entry.LastLba;
                rows.Add(new PartitionRow
                {
                    Index = idx++,
                    Lun = lun,
                    Name = entry.Name,
                    Offset = "0x" + (firstLba * (ulong)ss).ToString("X8"),
                    Size = FormatSize((long)((lastLba - firstLba + 1) * (ulong)ss)),
                    Status = "就绪",
                    SizeBytes = (lastLba - firstLba + 1) * (ulong)ss,
                    SectorCount = lastLba - firstLba + 1,
                    FirstLba = firstLba,
                    Selected = entry.Name is not ("userdata" or "nvdata" or "metadata"),
                });
            }
        }

        if (rows.Count == 0) { Log("未从任何 LUN 读到分区表"); return; }

        foreach (var row in rows)
        {
            DispatcherQueue.TryEnqueue(() =>
            {
                Partitions.Add(row);
                AddPartitionRowUi(row);
            });
        }
        DispatcherQueue.TryEnqueue(() =>
        {
            EmptyTableHint.Visibility = Visibility.Collapsed;
            UpdateSelectedCount();
        });
        Log($"分区表读取完成：{rows.Count} 个分区");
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

        Log("读版本：Sahara 识别结果如下 —");
        foreach (var kv in _saharaIdentity) Log($"  {kv.Key} = {kv.Value}");
        if (_firehose?.Detected.Count > 0)
        {
            Log("Firehose 识别结果 —");
            foreach (var kv in _firehose.Detected) Log($"  {kv.Key} = {kv.Value}");
        }
        Log("（Android 版本 / 安全补丁需要超分区动态元数据解析，WinUI 3 版暂未实现）");
    }

    // ════════════════════════ 备份选中（读出分区）═════════════════════
    private async void BackupButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!_connected || _firehose is null) { Log("请先连接设备"); return; }

        var targets = Partitions.Where(p => p.Selected).ToList();
        if (targets.Count == 0) { Log("未勾选任何分区"); return; }
        if (!await ConfirmAsync("备份选中分区", $"将读出 {targets.Count} 个分区并保存到桌面 KunBackup-<时间戳>。继续？", "开始")) return;
        if (!await RequireLicenseAsync($"EDL 备份 {targets.Count} 个分区")) return;

        _busy = true;
        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        var token = _cts.Token;
        SetBusyUi(true, "备份中…");
        try
        {
            await Task.Run(() =>
            {
                string destDir = System.IO.Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                    "KunBackup-" + DateTimeOffset.Now.ToString("yyyyMMdd-HHmmss"));
                System.IO.Directory.CreateDirectory(destDir);

                foreach (var row in targets)
                {
                    if (token.IsCancellationRequested) { Log("已取消：备份"); return; }
                    PostToUi(() => StageText.Text = $"备份 {row.Name}…");
                    Log($"备份 {row.Name}（LUN {row.Lun}，{row.SectorCount} 个扇区）…");
                    byte[]? data = _firehose.ReadToByteArray(row.FirstLba, row.SectorCount, row.Lun, _sectorSize,
                        out string? rdErr, row.Name, row.Name + ".img");
                    if (data is null) { Log($"  {row.Name} 读取失败：{rdErr}"); continue; }
                    string dest = System.IO.Path.Combine(destDir, row.Name + ".img");
                    System.IO.File.WriteAllBytes(dest, data);
                    Log($"  已保存 {row.Name}.img（{data.Length:N0} 字节，MD5 {ComputeMd5(data)}）");
                }
                Log($"备份完成：{destDir}");
            });
        }
        catch (Exception ex) { Log("备份失败：" + ex.Message); }
        finally { _busy = false; SetBusyUi(false, "就绪"); }
    }

    private static string ComputeMd5(byte[] data)
    {
        using var md5 = System.Security.Cryptography.MD5.Create();
        return Convert.ToHexString(md5.ComputeHash(data));
    }

    // ════════════════════════ 写入 / 擦除 / 一键刷机 ═══════════════════
    private async void WriteButton_Click(object sender, RoutedEventArgs e) => await FlashSelected();

    private async Task FlashSelected()
    {
        if (_busy) return;
        if (!_connected || _firehose is null) { Log("请先连接设备"); return; }

        var selected = Partitions.Where(p => p.Selected).ToList();
        if (selected.Count == 0) { Log("未勾选任何分区"); return; }

        bool keepUserData = KeepUserDataCheck.IsChecked == true;
        if (keepUserData)
        {
            selected = selected.Where(p => p.Name is not ("userdata" or "metadata")).ToList();
            if (selected.Count == 0) { Log("勾选了”保留用户数据“，跳过 userdata/metadata 后没有可写入的分区"); return; }
        }

        string romDir = RomDirBox.Text?.Trim() ?? "";
        if (romDir.Length == 0 || !System.IO.Directory.Exists(romDir))
        {
            Log("请先选择固件目录（含 boot.img 等）");
            return;
        }

        // 二次确认（包含分区列表 + 目录）
        var dlg = new ContentDialog
        {
            Title = "确认写入",
            Content = $"将写入 {selected.Count} 个分区（固件目录 {System.IO.Path.GetFileName(romDir)}）：\n"
                + string.Join("\n", selected.Select(s => $"  • {s.Name} ← {(FileExists(romDir, s.Name) ? "找到镜像" : "缺失镜像")}")),
            PrimaryButtonText = "写入",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        if (await dlg.ShowAsync() != ContentDialogResult.Primary) { Log("已取消：写入"); return; }
        if (!await RequireLicenseAsync($"EDL 写入 {selected.Count} 个分区")) return;

        // 缺失镜像检查
        foreach (var row in selected)
        {
            string? img = FindImage(romDir, row.Name);
            if (img is null) { Log($"分区 {row.Name} 在固件目录里找不到同名镜像（<name>.img/.bin/.mbn），终止"); return; }
        }

        _busy = true;
        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        var token = _cts.Token;

        // 预备份（可选）：任何写入前，把将要覆盖的分区先抽走一份
        bool preFlashBackup = SettingsStore.GetPreFlashBackup();
        if (preFlashBackup)
        {
            SetBusyUi(true, "预备份中…");
            string preDir = System.IO.Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                "KunBackups-" + DateTimeOffset.Now.ToString("yyyyMMdd-HHmmss"));
            System.IO.Directory.CreateDirectory(preDir);
            Log($"[预备份] 开始（目录：{preDir}）…");
            foreach (var row in selected)
            {
                if (token.IsCancellationRequested) { Log("已取消：预备份"); return; }
                PostToUi(() => StageText.Text = $"预备份 {row.Name}…");
                byte[]? data = await Task.Run(() =>
                    _firehose!.ReadToByteArray(row.FirstLba, row.SectorCount, row.Lun, _sectorSize, out string? rerr, row.Name));
                if (data is not null)
                {
                    string dest = System.IO.Path.Combine(preDir, row.Name + ".img");
                    await System.IO.File.WriteAllBytesAsync(dest, data, token);
                    Log($"[预备份] {row.Name} → {dest}（{data.Length:N0} 字节）");
                }
                else
                {
                    Log($"[预备份] {row.Name} 读取失败（继续，但不刷了）：" + row.Name);
                    Log("[预备份] 终止：预备份失败不允许往下走");
                    return;
                }
            }
        }

        SetBusyUi(true, "正在写入…");
        try
        {
            int idx = 0;
            foreach (var row in selected)
            {
                if (token.IsCancellationRequested) { Log("已取消：写入"); return; }
                idx++;
                string img = FindImage(romDir, row.Name)!;
                byte[] bytes = await System.IO.File.ReadAllBytesAsync(img, token);
                PostToUi(() => StageText.Text = $"写入 {row.Name}…");
                Log($"写入 {row.Name}（{FormatSize(bytes.Length)}）→ LUN {row.Lun} LBA {row.FirstLba} …");
                row.SetStatus("写入中");

                bool ok = await Task.Run(() =>
                    _firehose!.Program(bytes, row.FirstLba, row.Lun, _sectorSize, out string? programErr, row.Name, img));
                if (!ok)
                {
                    Log($"  {row.Name} 写入失败（见 Firehose 日志）");
                    row.SetStatus("失败");
                    FlashHistory.Append("edl", $"{row.Name} 写入失败（LUN {row.Lun}）", "fail");
                    return;
                }
                row.SetStatus("已写入");
                Log($"  {row.Name} OK");
                SetTotalProgress(idx * 100 / selected.Count);
                SetPartProgress(100);
            }

            StageText.Text = "完成";
            FlashHistory.Append("edl", $"刷入 {selected.Count} 个分区：{string.Join(",", selected.Select(s => s.Name))}", "ok");
            Log("写入完成 — 建议：重启进系统前先备份可疑分区（persist/oemowninfo）");

            if (SettingsStore.GetAutoReboot() && _firehose is not null)
            {
                Log("[自动重启] 按设置尝试重启到系统…");
                if (_firehose.RebootDevice(false, out string? rebootErr))
                    Log("[自动重启] 已发送重启命令（USB 断开是正常现象）");
                else
                    Log("[自动重启] 重启命令失败：" + rebootErr);
            }
        }
        catch (Exception ex) { Log("写入过程异常：" + ex.Message); }
        finally { _busy = false; SetBusyUi(false, "就绪"); }
    }

    private static string? FindImage(string dir, string partition)
    {
        foreach (string ext in new[] { ".img", ".bin", ".mbn" })
        {
            string candidate = System.IO.Path.Combine(dir, partition + ext);
            if (System.IO.File.Exists(candidate)) return candidate;
        }
        return null;
    }

    private static bool FileExists(string dir, string partition) => FindImage(dir, partition) is not null;

    private void SetTotalProgress(int percent) =>
        TotalProgressFill.Width = 200 * Math.Clamp(percent, 0, 100) / 100.0;

    private void SetPartProgress(int percent) =>
        PartProgressFill.Width = 200 * Math.Clamp(percent, 0, 100) / 100.0;

    private async void EraseButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!_connected || _firehose is null) { Log("请先连接设备"); return; }

        var selected = Partitions.Where(p => p.Selected).ToList();
        if (selected.Count == 0) { Log("未勾选任何分区"); return; }

        var dlg = new ContentDialog
        {
            Title = "确认擦除",
            Content = $"擦除 {selected.Count} 个分区，数据将丢失。勾选「保留用户数据」不影响本次手动擦除。\n\n"
                + string.Join("\n", selected.Select(s => $"  • {s.Name}")),
            PrimaryButtonText = "擦除",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        var result = await dlg.ShowAsync();
        if (result != ContentDialogResult.Primary) { Log("已取消擦除"); return; }
        if (!await RequireLicenseAsync($"EDL 擦除 {selected.Count} 个分区")) return;

        if (SettingsStore.GetPreFlashBackup())
        {
            string preDir = System.IO.Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                "KunBackups-" + DateTimeOffset.Now.ToString("yyyyMMdd-HHmmss"));
            System.IO.Directory.CreateDirectory(preDir);
            Log($"[预备份] 擦除前自动备份：{preDir}");
            foreach (var row in selected)
            {
                PostToUi(() => StageText.Text = $"预备份 {row.Name}…");
                byte[]? data = await Task.Run(() =>
                    _firehose!.ReadToByteArray(row.FirstLba, row.SectorCount, row.Lun, _sectorSize, out _, row.Name));
                if (data is not null)
                {
                    await System.IO.File.WriteAllBytesAsync(System.IO.Path.Combine(preDir, row.Name + ".img"), data);
                    Log($"[预备份] {row.Name} → 已保存（{data.Length:N0} 字节）");
                }
                else
                {
                    Log($"[预备份] {row.Name} 读取失败——终止擦除");
                    return;
                }
            }
        }

        _busy = true;
        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        SetBusyUi(true, "擦除中…");
        try
        {
            foreach (var row in selected)
            {
                Log($"擦除 {row.Name} → LUN {row.Lun} LBA {row.FirstLba} ({row.SectorCount} 扇区)");
                row.SetStatus("擦除中");
                bool ok = await Task.Run(() =>
                    _firehose!.Erase(row.FirstLba, row.SectorCount, row.Lun, _sectorSize, out string? eraseErr, row.Name));
                row.SetStatus(ok ? "已擦除" : "失败");
                Log(ok ? $"  {row.Name} OK" : $"  {row.Name} 失败（Firehose 日志）");
                if (!ok)
                {
                    FlashHistory.Append("edl", $"擦除 {row.Name} 失败（LUN {row.Lun}）", "fail");
                    return;
                }
            }
            Log("擦除完成");
            FlashHistory.Append("edl", $"擦除 {string.Join(",", selected.Select(s => s.Name))}", "ok");
            if (SettingsStore.GetAutoReboot() && _firehose is not null)
            {
                Log("[自动重启] 按设置尝试重启回 9008…");
                if (_firehose.RebootDevice(true, out string? rebootErr))
                    Log("[自动重启] 已发送重启命令（USB 断开是正常现象）");
                else
                    Log("[自动重启] 重启命令失败：" + rebootErr);
            }
        }
        catch (Exception ex) { Log("擦除异常：" + ex.Message); }
        finally { _busy = false; SetBusyUi(false, "就绪"); }
    }

    private async void OneClickButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;

        string romDir = RomDirBox.Text?.Trim() ?? "";
        if (romDir.Length == 0)
        {
            // 没选固件目录 → 先弹一个选择器（当前目录 Desktop 起步）
            var picker = new Windows.Storage.Pickers.FolderPicker();
            picker.FileTypeFilter.Add("*");
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            WinRT.Interop.InitializeWithWindow.Initialize(picker,
                WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var folder = await picker.PickSingleFolderAsync();
            if (folder is null) { Log("已取消：需要固件目录"); return; }
            RomDirBox.Text = folder.Path;
            romDir = folder.Path;
        }

        if (!_connected) { Log("一键刷机：先连接设备…"); ConnectButton_Click(sender, new RoutedEventArgs()); return; }

        _busy = true;
        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        var token = _cts.Token;
        SetBusyUi(true, "读取分区表…");
        try
        {
            await Task.Run(() => DoReadGpt(token));
        }
        catch (Exception ex) { Log("一键：读取分区表失败：" + ex.Message); }
        finally { _busy = false; SetBusyUi(false, "就绪"); }

        if (token.IsCancellationRequested) return;

        // 勾选 userdata/metadata 除外的所有分区
        foreach (var p in Partitions)
            p.Selected = p.Name is not ("userdata" or "metadata");
        UpdateSelectedCount();
        Log("一键刷机：自动勾选非 userdata/metadata 分区；固件目录：" + romDir);

        await FlashSelected();
    }

    // ════════════════════════ FDL（进入 EDL）═══════════════════════════
    private async void FdlButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        await FdlFlow.ShowAsync(this.XamlRoot, line => DispatcherQueue.TryEnqueue(() => Log("[FDL] " + line)));
    }

    // ════════════════════════ 确认弹窗 ═════════════════════════════════
    private async Task<bool> ConfirmAsync(string title, string message, string confirmText)
    {
        var dlg = new ContentDialog
        {
            Title = title,
            Content = message,
            PrimaryButtonText = confirmText,
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        return await dlg.ShowAsync() == ContentDialogResult.Primary;
    }

    // ════════════════════════ 选择 / 计数 ═════════════════════════════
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

    // ════════════════════════ 停止 / 忙碌 UI ═════════════════════════
    private void StopButton_Click(object sender, RoutedEventArgs e)
    {
        _cts?.Cancel();
        Log("已请求停止 — 当前步骤结束后退出");
    }

    private void SetBusyUi(bool busy, string stage)
    {
        StageText.Text = stage;
        ConnectButton.IsEnabled = !busy;
        RefreshPortsButton.IsEnabled = !busy;
        BrowseProgrammerButton.IsEnabled = !busy;
        RomDirButton.IsEnabled = !busy;
        RomMatchButton.IsEnabled = !busy;
        ReadGptButton.IsEnabled = !busy;
        BackupButton.IsEnabled = !busy;
        ReadVerButton.IsEnabled = !busy;
        FdlButton.IsEnabled = !busy;
        EraseButton.IsEnabled = !busy;
        WriteButton.IsEnabled = !busy;
        OneClickButton.IsEnabled = !busy;
        StopButton.IsEnabled = busy;
    }

    private void PostToUi(Action action)
    {
        if (DispatcherQueue.HasThreadAccess) action();
        else DispatcherQueue.TryEnqueue(() => action());
    }

    private async Task<bool> RequireLicenseAsync(string action)
    {
        var auth = CliBridge.ReadAuth();
        if (auth.LoggedIn && auth.Licensed) return true;

        var dlg = new ContentDialog
        {
            Title = "需要登录 / 订阅",
            Content = $"{action}\n\n此工具需要有效订阅（现有设备：{auth.UserName ?? "未登录"}）。\n请去「账号 → 登录」并开通订阅。",
            PrimaryButtonText = "前往订阅",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        var result = await dlg.ShowAsync();
        Log(result == ContentDialogResult.Primary ? "用户选择前往订阅页" : "已取消（未授权）");
        return false;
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
