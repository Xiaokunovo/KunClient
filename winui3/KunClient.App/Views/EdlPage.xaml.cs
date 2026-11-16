using System.Collections.ObjectModel;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Runtime.InteropServices;
using System.IO.Ports;
using System.Linq;
using System.Text;
using System.Threading.Tasks;
using System.Collections.Generic;
using KunClient.WinUI.Engine;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Navigation;
using Windows.UI;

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

    // 每行独立镜像（对齐 C++ m_partitionImagePaths）
    public string? ImagePath { get; set; }
    public string FileName => string.IsNullOrEmpty(ImagePath) ? "—" : Path.GetFileName(ImagePath);

    public bool Selected
    {
        get => _selected;
        set
        {
            _selected = value;
            if (CheckBoxRef is not null && CheckBoxRef.IsChecked != value) CheckBoxRef.IsChecked = value;
            PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(nameof(Selected)));
        }
    }

    public CheckBox? CheckBoxRef { get; set; }
    public TextBlock? StatusRef { get; set; }
    public TextBlock? FileRef { get; set; }

    public void SetStatus(string text, Brush? brush = null)
    {
        Status = text;
        if (StatusRef is not null)
        {
            StatusRef.Text = text;
            if (brush is not null) StatusRef.Foreground = brush;
        }
    }

    public void SetImage(string? path)
    {
        ImagePath = path;
        if (FileRef is not null) FileRef.Text = FileName;
    }

    public event PropertyChangedEventHandler? PropertyChanged;
}

/// <summary>
/// EDL 页 —— 布局 1:1 回归 C++ 老版（swt-edl MainWindow）：
/// 左卡配置 + 5 列分区表，右卡日志 + 设备信息 + 状态横幅 + 双进度；
/// 引擎仍是真实链路：COM → Sahara → Firehose → GPT / 备份 / 写入 / 擦除。
/// </summary>
public sealed partial class EdlPage : Page
{
    // ── 设备会话 ────────────────────────────────────────────────
    private EdlTransport? _transport;
    private FirehoseClient? _firehose;
    private SaharaClient? _sahara;
    private readonly List<string> _engineLog = new();
    private bool _connected;
    private IntPtr _nativeHandle = IntPtr.Zero;   // 原生引擎句柄；!=0 表示走 native 通道
    private bool _busy;
    private bool _programmerPicking;
    private CancellationTokenSource? _cts;
    private int _sectorSize = 4096;                       // UFS(4K)；onconnect 时被 getstorageinfo 覆盖
    private Dictionary<string, string> _saharaIdentity = new();
    private EdlNative.VipPackageInfo? _vipPackage;        // OPPO VIP 包（目录发现）

    // ── 页面状态 ────────────────────────────────────────────────
    private DispatcherTimer? _portTimer;
    private string _lastPortsKey = "";
    private bool _debugLog;
    private Stopwatch? _speedWatch;
    private long _speedBaseBytes;

    private const string BackupGenerateXml = "backup/generateXml";
    private const string OpOplusVip = "operation/oplusVip";

    // ── GPT 行信息 ──────────────────────────────────────────────
    public ObservableCollection<PartitionRow> Partitions { get; } = new();

    public EdlPage()
    {
        InitializeComponent();
        LoadOptions();
        RefreshPorts();
        UpdateSelectedCount();

        _portTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(2) };
        _portTimer.Tick += (_, _) =>
        {
            if (AutoScanCheck.IsChecked == true && !_busy && !_connected) RefreshPorts();
        };
        _portTimer.Start();

        Log("EDL 页就绪（Sahara / Firehose 真实链路，等待设备）");
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        base.OnNavigatedTo(e);
        _portTimer?.Start();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        _portTimer?.Stop();
        base.OnNavigatedFrom(e);
    }

    private void LoadOptions()
    {
        AutoRebootCheck.IsChecked = SettingsStore.GetAutoReboot();
        ProtectPartitionsCheck.IsChecked = SettingsStore.GetProtectPartitions();
        ReadInfoCheck.IsChecked = SettingsStore.GetReadVersionInfo();
        GenerateXmlCheck.IsChecked = SettingsStore.GetBool(BackupGenerateXml, true);
        VipCheck.IsChecked = SettingsStore.GetBool(OpOplusVip, false);
    }

    // ════════════════════════ 端口枚举 ═══════════════════════
    private void RefreshPorts()
    {
        if (_connected) return;

        var ports = SerialPort.GetPortNames().OrderBy(p => p, StringComparer.OrdinalIgnoreCase).ToArray();
        string key = string.Join("|", ports);
        if (key == _lastPortsKey && PortCombo.Items.Count > 0) return;
        _lastPortsKey = key;

        string? previous = PortCombo.SelectedItem as string;
        if (ports.Length == 0)
        {
            PortCombo.ItemsSource = new[] { "（未检测到 9008 设备）" };
            PortCombo.SelectedIndex = -1;
        }
        else
        {
            PortCombo.ItemsSource = ports;
            int preferred = previous is not null ? Array.IndexOf(ports, previous) : -1;
            PortCombo.SelectedIndex = preferred >= 0 ? preferred : 0;
        }

        Log($"扫描完成：检测到 {ports.Length} 个串口{(ports.Length > 0 ? "（" + string.Join(", ", ports) + "）" : "")}");
    }

    private void AutoScanCheck_Click(object sender, RoutedEventArgs e)
    {
        if (AutoScanCheck.IsChecked == true) RefreshPorts();
    }

    private async void ProgrammerBox_DoubleTapped(object sender, DoubleTappedRoutedEventArgs e)
        => await PickProgrammerAsync();

    // WinUI TextBox 对 DoubleTapped 不一定可靠 → 同时接 Tapped，保证「点一下」即可挑文件
    private async void ProgrammerBox_Tapped(object sender, RoutedEventArgs e)
        => await PickProgrammerAsync();

    private async Task<string?> PickProgrammerAsync()
    {
        if (_programmerPicking) return null;   // Tapped/DoubleTapped 可能重复触发，去重
        _programmerPicking = true;
        try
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
            if (file is null) return null;
            ProgrammerBox.Text = file.Path;
            RefreshVipPackage(Path.GetDirectoryName(file.Path) ?? "", file.Path);
            return file.Path;
        }
        finally { _programmerPicking = false; }
    }

    /// <summary>识别 sibling 目录里的 OPPO VIP 包（native 引擎可用时）。</summary>
    private void RefreshVipPackage(string directory, string preferredProgrammer)
    {
        _vipPackage = null;
        if (!EdlNative.IsAvailable() || directory.Length == 0 || !Directory.Exists(directory)) return;
        string storage = StorageCombo.SelectedIndex == 1 ? "emmc" : "ufs";
        var found = EdlNative.DiscoverVipPackage(directory, storage, preferredProgrammerPath: preferredProgrammer, recursive: false);
        if (found is null)
        {
            // native 未识别到 VIP 包时不清掉用户手动勾选（例如手动指定过 VIP 目录）
            return;
        }
        _vipPackage = found;
        Log($"识别为 OPPO VIP 包：{Path.GetFileName(found.ProgrammerPath)} / {Path.GetFileName(found.DigestPath)} / {Path.GetFileName(found.SignaturePath)}" +
            (found.Candidates.Count > 1 ? $"（候选 {found.Candidates.Count} 个）" : ""));
        VipCheck.IsChecked = true;
    }

    /// <summary>手动选择 VIP 包目录（递归发现 + 自动填入 Programmer）。</summary>
    private async void VipBrowseButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!EdlNative.IsAvailable())
        {
            UiNotify("OPPO VIP 需要原生引擎（KUN_EDL_NATIVE=1）", true);
            return;
        }
        var picker = new Windows.Storage.Pickers.FolderPicker { SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop };
        picker.FileTypeFilter.Add("*");
        WinRT.Interop.InitializeWithWindow.Initialize(picker,
            WinRT.Interop.WindowNative.GetWindowHandle(((App)Application.Current).CurrentWindow!));
        var folder = await picker.PickSingleFolderAsync();
        if (folder is null) return;

        string storage = StorageCombo.SelectedIndex == 1 ? "emmc" : "ufs";
        var found = EdlNative.DiscoverVipPackage(folder.Path, storage, recursive: true);
        if (found is null)
        {
            string msg = "未在该目录识别到 OPPO VIP 包（需要 Programmer + Digest + Sign 同目录档案）";
            Log(msg);
            UiNotify(msg, true);
            return;
        }
        _vipPackage = found;
        ProgrammerBox.Text = found.ProgrammerPath;   // 与 Qt 一致：自动填入
        Log($"VIP 包已识别：{Path.GetFileName(found.ProgrammerPath)} / digest {Path.GetFileName(found.DigestPath)} / sign {Path.GetFileName(found.SignaturePath)}" +
            (found.Candidates.Count > 1 ? $"（{found.Candidates.Count} 个候选 Programmer）" : ""));
        VipCheck.IsChecked = true;
    }

    private async void RomDirButton_Click(object sender, RoutedEventArgs e) => await PickFirmwareFolderAsync();
    private async void RomDirBox_DoubleTapped(object sender, DoubleTappedRoutedEventArgs e) => await PickFirmwareFolderAsync();
    private async void RomDirBox_Tapped(object sender, RoutedEventArgs e) => await PickFirmwareFolderAsync();

    private async Task PickFirmwareFolderAsync()
    {
        var picker = new Windows.Storage.Pickers.FolderPicker();
        picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
        picker.FileTypeFilter.Add("*");
        WinRT.Interop.InitializeWithWindow.Initialize(picker,
            WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
        var folder = await picker.PickSingleFolderAsync();
        if (folder is null) return;
        RomDirBox.Text = folder.Path;
        AutoMatchImages();
    }

    /// <summary>从资料目录按分区名自动找同名镜像（.img/.bin/.mbn）。</summary>
    private void AutoMatchImages()
    {
        string dir = RomDirBox.Text?.Trim() ?? "";
        if (dir.Length == 0 || !Directory.Exists(dir)) return;

        int matched = 0, missing = 0;
        foreach (var row in Partitions)
        {
            string? hit = !string.IsNullOrEmpty(row.ImagePath) && File.Exists(row.ImagePath)
                ? row.ImagePath
                : FindImage(dir, row.Name);
            if (hit is not null)
            {
                row.SetImage(hit);
                matched++;
            }
            else
            {
                missing++;
            }
            RefreshRowStatus(row);
        }
        Log($"[EDL] 自动匹配：{matched} 个分区有镜像，{missing} 个缺失（目录 {Path.GetFileName(dir)}）");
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
            programmer = await PickProgrammerAsync() ?? "";
            if (programmer.Length == 0) return;
        }
        if (!File.Exists(programmer)) { Log("Firehose 编程器文件不存在：" + programmer); return; }

        string storage = StorageCombo.SelectedIndex == 1 ? "emmc" : "ufs";
        bool wantVip = VipCheck.IsChecked == true;

        _busy = true;
        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        SetBusyUi(true, "正在连接…");
        ResetSpeed();
        Log($"打开 {port}，开始 Sahara 握手 + 上传编程器 → {Path.GetFileName(programmer)} …");

        bool ok = false;
        try
        {
            ConnectOutcome outcome = await Task.Run(() => ConnectCore(port, programmer, storage, wantVip));
            ok = outcome.Ok;
            if (ok)
            {
                _connected = true;
                ConnectButton.Content = "断开连接";
                SetDeviceInfo(outcome.Brand, outcome.Chip, "-", outcome.UserArea,
                              "EDL 已就绪", outcome.Model, outcome.Product, "-", "-", "-");
                StageText.Text = "EDL 已就绪";
                SetFooterState("EDL 已就绪", connected: true, failed: false);
                Log("连接成功：" + port);
            }
            else
            {
                StageText.Text = "连接失败";
                SetFooterState("操作失败", connected: false, failed: true);
                UiNotify("EDL 连接失败：请检查设备 / 串口与烧录模式后重试");
            }
        }
        catch (Exception ex)
        {
            Log("连接异常：" + ex.Message);
            StageText.Text = "连接失败";
            SetFooterState("操作失败", connected: false, failed: true);
            UiNotify("EDL 连接异常：" + ex.Message);
        }
        finally
        {
            _busy = false;
            SetBusyUi(false, ok ? "EDL 已就绪" : "连接设备后即可开始操作");
        }
    }

    private sealed record ConnectOutcome(
        bool Ok, string Brand, string Chip, string UserArea, string Model, string Product);

    /// <summary>原生（Qt-free / Win32）引擎连接路径：Sahara 唤醒 → 上传编程器 → Firehose Configure。
    /// 环境变量 KUN_EDL_NATIVE=1 时启用。失败回到 null，再由调用方回退 C# 引擎。</summary>
    private ConnectOutcome ConnectCoreNative(string port, string programmer, string storage, bool wantVip)
    {
        var logPin = new { Lines = new List<string>(), Token = _cts?.Token ?? CancellationToken.None };

        void LogLine(IntPtr msg, IntPtr _)
        {
            if (msg == IntPtr.Zero) return;
            string text = Marshal.PtrToStringUTF8(msg) ?? "";
            if (text.Length > 0) DispatcherQueue.TryEnqueue(() => Log("[native] " + text));
        }

        IntPtr handle = EdlNative.Connect(port, _ => logPin.Token.IsCancellationRequested ? 1 : 0, IntPtr.Zero);
        if (handle == IntPtr.Zero)
        {
            Log("[native] 打开端口失败：" + EdlNative.LastError());
            return new ConnectOutcome(false, "-", "-", "-", "-", "-");
        }

        var vip = wantVip ? _vipPackage : null;
        string uploadPath = vip?.ProgrammerPath ?? programmer;
        bool uploadOk = EdlNative.UploadProgrammer(
            handle, uploadPath, !wantVip, LogLine, IntPtr.Zero);
        if (!uploadOk)
        {
            Log("[native] Sahara 上传失败：" + EdlNative.LastError());
            EdlNative.Close(handle);
            return new ConnectOutcome(false, "-", "-", "-", "-", "-");
        }

        // 上传成功后缓存身份信息，供“读版本 / 设备信息”按钮显示
        _saharaIdentity = EdlNative.GetIdentity(handle);

        _sectorSize = storage == "ufs" ? 4096 : 512;   // GPT 读取时还会按签名嗅探覆盖
        bool configOk;
        if (vip is not null)
        {
            // OPPO VIP：Digest→Verify→Sign→SHA-256→Configure
            Log("[native] OPPO VIP 握手：Digest → Verify → Sign → SHA-256 → Configure …");
            var progress = new EdlNative.KcvProgressCallback((done, total, _) =>
            {
                ulong pct = total > 0 ? done * 100 / total : 0;
                DispatcherQueue.TryEnqueue(() => StageText.Text = $"VIP 握手 {pct}%");
            });
            configOk = EdlNative.VipInit(handle, vip.DigestPath, vip.SignaturePath,
                                         storage == "emmc" ? "emmc" : "ufs",
                                         LogLine, IntPtr.Zero, progress, IntPtr.Zero);
            GC.KeepAlive(progress);
            if (!configOk)
            {
                Log("[native] OPPO VIP 握手失败：" + EdlNative.LastError());
                EdlNative.Close(handle);
                return new ConnectOutcome(false, "-", "-", "-", "-", "-");
            }
        }
        else
        {
            configOk = EdlNative.Configure(handle, storage == "ufs" ? "ufs" : "emmc", LogLine, IntPtr.Zero);
            if (!configOk)
            {
                Log("[native] Firehose Configure 失败：" + EdlNative.LastError());
                EdlNative.Close(handle);
                return new ConnectOutcome(false, "-", "-", "-", "-", "-");
            }
        }

        // getstorageinfo LUN0：native 内部会把检测结果并入身份缓存
        ulong storageBytes = 0;
        if (EdlNative.GetStorageInfo(handle, 0, out ulong lun0Bytes, LogLine, IntPtr.Zero))
        {
            storageBytes = lun0Bytes;
            Log($"[native] getstorageinfo LUN0: {lun0Bytes} 字节（{lun0Bytes / 1024.0 / 1024 / 1024:0.00} GB）");
        }
        else
        {
            Log("[native] getstorageinfo LUN0 失败：" + EdlNative.LastError());
        }

        // Firehose configure 后重新取身份（含 Detected 并入的 model/storageProduct/storageBytes）
        _saharaIdentity = EdlNative.GetIdentity(handle);
        if (_saharaIdentity.TryGetValue("brand", out string? br)) Log("[native] 设备识别 brand: " + br);
        if (_saharaIdentity.TryGetValue("model", out string? m)) Log("[native] 设备识别 model: " + m);
        if (_saharaIdentity.TryGetValue("msmId", out string? mid)) Log("[native] 设备识别 msmId: " + mid);

        string brand = _saharaIdentity.TryGetValue("brand", out string? b1) ? b1 : "-";
        string chip = _saharaIdentity.TryGetValue("model", out string? chipModel)
            ? chipModel
            : (_saharaIdentity.TryGetValue("msmId", out string? msm) ? msm : "-");
        string product = _saharaIdentity.TryGetValue("productName", out string? pName)
            ? pName
            : (_saharaIdentity.TryGetValue("model", out string? modelName) ? modelName : "-");

        if (wantVip && _vipPackage is null)
            Log("[native] 已勾选 OPPO VIP，但所选编程器旁未发现 VIP 包（digest/signature），按普通模式连接");
        Log(vip is not null
            ? "[native] 原生引擎连接成功（Sahara + OPPO VIP 五步握手）"
            : "[native] 原生引擎连接成功（Sahara + Firehose Configure）");
        _nativeHandle = handle;
        return new ConnectOutcome(true, brand, chip,
            storageBytes > 0 ? FormatSize((long)storageBytes) : "-",
            storage == "emmc" ? "eMMC" : "UFS",
            product);
    }

    /// <summary>连接内核（后台线程；只碰引擎对象，不碰任何 UI 控件）。</summary>
    private ConnectOutcome ConnectCore(string port, string programmer, string storage, bool wantVip)
    {
        // KUN_EDL_NATIVE=1 且原生引擎可用时走原生 Sahara→Firehose（Qt-free 完整协议栈）
        if (Environment.GetEnvironmentVariable("KUN_EDL_NATIVE") == "1" && EdlNative.IsAvailable())
        {
            return ConnectCoreNative(port, programmer, storage, wantVip);
        }
        if (wantVip)
            Log("[VIP] 托管引擎不支持 OPPO VIP 握手；请设置 KUN_EDL_NATIVE=1 使用原生引擎，否则按普通模式连接");

        ConnectOutcome Fail() => new(false, "-", "-", "-", "-", "-");

        _transport?.Dispose();
        _transport = new EdlTransport();
        if (!_transport.Open(port, out string? openErr))
        {
            Log("打开端口失败：" + openErr);
            return Fail();
        }

        var identity = new Dictionary<string, string>();
        _engineLog.Clear();
        _sahara = new SaharaClient(_transport, _engineLog, (ulong a, ulong b) =>
        {
            // 后台线程回调：投回 UI 线程
            DispatcherQueue.TryEnqueue(() =>
            {
                ulong pct = b > 0 ? a * 100 / b : 0;
                StageText.Text = $"上传编程器… {pct}%";
                UpdateSpeed((long)a);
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
        if (!helloOk)
        {
            Log("Sahara 握手失败：" + helloErr);
            Log(string.Join("\n", _engineLog));
            return Fail();
        }

        Log("Sahara Hello 收到。开始上传编程器（queryIdentity=true）…");
        bool uploadOk = _sahara.UploadProgrammer(programmer, identity, out string? uploadErr, queryIdentity: true);
        foreach (string line in _engineLog) Log(line);
        if (!uploadOk)
        {
            Log("Sahara 上传失败：" + uploadErr);
            return Fail();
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
                UpdateSpeed((long)done);
                StageText.Text = $"传输 {pct}%";
            }),
            () => _cts?.IsCancellationRequested == true);
        if (!_firehose.Ping(out string? pingErr))
        {
            Log("Firehose nop ping 失败：" + pingErr);
            Log(string.Join("\n", _engineLog));
            return Fail();
        }
        Log("Firehose ping 成功。开始 configure…");
        if (!_firehose.Configure(storage, out string? cfgErr))
        {
            Log("Firehose configure 失败：" + cfgErr);
            Log(string.Join("\n", _engineLog));
            return Fail();
        }

        // getstorageinfo(LUN 0，确认存储介质与块大小)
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
        string product = _saharaIdentity.TryGetValue("productName", out string? productName)
            ? productName
            : (_saharaIdentity.TryGetValue("product_name", out string? productName2) ? productName2
               : (_saharaIdentity.TryGetValue("model", out string? mdl) ? mdl : "-"));

        return new ConnectOutcome(
            Ok: true,
            Brand: brand,
            Chip: chipName,
            UserArea: storageBytes > 0 ? FormatSize((long)storageBytes) : "-",
            Model: storage == "emmc" ? "eMMC" : "UFS",
            Product: product);
    }

    private Task DisconnectAsync()
    {
        // 原生引擎句柄优先释放
        if (_nativeHandle != IntPtr.Zero)
        {
            try { EdlNative.Close(_nativeHandle); } catch { /* 已关闭 */ }
            _nativeHandle = IntPtr.Zero;
        }
        else
        {
            try { _transport?.Dispose(); } catch { /* 已关闭 */ }
        }
        _transport = null; _firehose = null; _sahara = null; _engineLog.Clear();
        _connected = false;
        _busy = false;
        _cts?.Cancel();
        ConnectButton.Content = "查找分区";
        SetDeviceInfo("-", "-", "-", "-", "-", "-", "-", "-", "-", "-");
        StageText.Text = "连接设备后即可开始操作";
        SetFooterState("等待连接", connected: false, failed: false);
        SetBusyUi(false, "连接设备后即可开始操作");
        ResetSpeed();
        return Task.CompletedTask;
    }

    private void SetDeviceInfo(string brand, string chip, string cpuid, string userArea, string mode,
                               string model, string product, string android, string version, string security)
    {
        InfoBrand.Text = brand;
        InfoChip.Text = chip;
        InfoCpuId.Text = cpuid;
        InfoStorage.Text = userArea;
        InfoMode.Text = mode;
        InfoModel.Text = model;
        InfoProduct.Text = product;
        InfoAndroid.Text = android;
        InfoVersion.Text = version;
        InfoSecurity.Text = security;
    }

    // ════════════════════════ 读分区表（真 GPT）═════════════════════
    private async void ReadGptButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!_connected) { Log("请先连接设备"); UiNotify("请先连接 EDL 设备后再读取分区表", true); return; }

        // UI 控件值必须在 UI 线程取好，DoReadGpt 跑在线程池
        string romDir = RomDirBox.Text?.Trim() ?? "";

        _busy = true;
        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        var token = _cts.Token;
        SetBusyUi(true, "读取分区表…");
        ResetSpeed();
        try
        {
            await Task.Run(() => DoReadGpt(token, romDir));
        }
        catch (Exception ex)
        {
            Log("读取分区表异常：" + ex.Message);
        }
        finally { _busy = false; SetBusyUi(false, IdleStage); }
    }

    // ════════════════════════ 读分区表（原生引擎通道）═════════════════════
    private void DoReadGptNative(CancellationToken token, string romDir)
    {
        if (_nativeHandle == IntPtr.Zero) { Log("原生引擎句柄未建立"); return; }

        DispatcherQueue.TryEnqueue(() =>
        {
            Partitions.Clear();
            TablePanel.Children.Clear();
            EmptyTableHint.Visibility = Visibility.Visible;
            SelectAllCheck.IsChecked = false;
        });

        var rows = new List<PartitionRow>();
        var seenNames = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        int idx = 1;
        for (int lun = 0; lun < 6; lun++)
        {
            if (token.IsCancellationRequested) return;

            Log($"读取 LUN {lun} GPT（原生）…");
            var gptData = EdlNative.ReadGptSectors(_nativeHandle, (uint)lun);
            if (gptData is null) { Log($"  LUN {lun} GPT 读取失败"); continue; }

            int ss = GptParser.SniffSectorSize(gptData);
            if (ss == 0) { Log($"  LUN {lun} 头里没找到 “EFI PART” 签名"); continue; }
            if (ss != _sectorSize) { _sectorSize = ss; Log($"  嗅探到扇区大小：{ss}"); }

            var entries = GptParser.ParseGpt(gptData, ss);
            Log($"  LUN {lun}: {entries.Count} 个分区");
            foreach (var entry in entries)
            {
                if (!seenNames.Add(entry.Name)) continue;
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
                    ImagePath = FindImage(romDir, entry.Name),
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

    private void DoReadGpt(CancellationToken token, string romDir)
    {
        if (_nativeHandle != IntPtr.Zero)
        {
            DoReadGptNative(token, romDir);
            return;
        }

        if (_firehose is null) { Log("Firehose 会话未建立"); return; }

        // 清空分区表 UI（DoReadGpt 跑在后台线程，集合与控件都必须回 UI 线程改）
        DispatcherQueue.TryEnqueue(() =>
        {
            Partitions.Clear();
            TablePanel.Children.Clear();
            EmptyTableHint.Visibility = Visibility.Visible;
            SelectAllCheck.IsChecked = false;
        });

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
                    ImagePath = FindImage(romDir, entry.Name),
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
        var grid = new Grid
        {
            Padding = new Thickness(8, 0, 8, 0),
            Height = 30,
            Tag = row,
        };
        if (TablePanel.Children.Count % 2 == 1)
            grid.Background = new SolidColorBrush(Color.FromArgb(14, 128, 128, 128));

        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(34) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(84) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(92) });

        var check = new CheckBox
        {
            IsChecked = row.Selected,
            Tag = row,
            MinWidth = 0,
            Width = 18,
            Height = 18,
            Padding = new Thickness(0),
            VerticalAlignment = VerticalAlignment.Center,
            HorizontalAlignment = HorizontalAlignment.Center,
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
                TextTrimming = TextTrimming.CharacterEllipsis,
                Foreground = faint
                    ? MutedBrush
                    : new SolidColorBrush(IsDarkTheme
                        ? Color.FromArgb(255, 0xE7, 0xEB, 0xF0)
                        : Color.FromArgb(255, 0x0F, 0x17, 0x2A)),
            };
            Grid.SetColumn(tb, col);
            return tb;
        }

        Grid.SetColumn(check, 0);
        grid.Children.Add(check);
        grid.Children.Add(Cell(1, row.Name));
        var file = Cell(2, row.FileName, faint: true);
        row.FileRef = file;
        grid.Children.Add(file);
        grid.Children.Add(Cell(3, row.Size, faint: true));
        var status = Cell(4, row.Status, faint: true);
        row.StatusRef = status;
        grid.Children.Add(status);

        grid.DoubleTapped += PartitionRow_DoubleTapped;
        TablePanel.Children.Add(grid);
        RefreshRowStatus(row);
    }

    private async void PartitionRow_DoubleTapped(object sender, DoubleTappedRoutedEventArgs e)
    {
        if (_busy) return;
        if (sender is not FrameworkElement { Tag: PartitionRow row }) return;

        var picker = new Windows.Storage.Pickers.FileOpenPicker();
        picker.FileTypeFilter.Add(".img");
        picker.FileTypeFilter.Add(".bin");
        picker.FileTypeFilter.Add(".mbn");
        picker.FileTypeFilter.Add("*");
        picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
        WinRT.Interop.InitializeWithWindow.Initialize(picker,
            WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
        var file = await picker.PickSingleFileAsync();
        if (file is null) return;

        row.SetImage(file.Path);
        RefreshRowStatus(row);
        Log($"分区 {row.Name} 选择镜像：{file.Path}");
    }

    private void RefreshRowStatus(PartitionRow row)
    {
        bool protect = ProtectPartitionsCheck.IsChecked == true && IsProtectedName(row.Name);
        if (!string.IsNullOrEmpty(row.ImagePath) && File.Exists(row.ImagePath))
            row.SetStatus("镜像已选择", OkBrush);
        else if (row.Selected)
            row.SetStatus("双击选择镜像", WarnBrush);
        else
            row.SetStatus(protect ? "保护已开启" : "就绪", protect ? WarnBrush : OkBrush);
    }

    private async void ReadVerButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!_connected) { Log("请先连接设备"); return; }

        Log("读版本：Sahara / Firehose 识别结果如下 —");
        foreach (var kv in _saharaIdentity) Log($"  {kv.Key} = {kv.Value}");
        if (_firehose?.Detected.Count > 0)
        {
            Log("Firehose 识别结果 —");
            foreach (var kv in _firehose.Detected) Log($"  {kv.Key} = {kv.Value}");
        }

        if (_nativeHandle == IntPtr.Zero)
        {
            Log("（Android 版本 / 安全补丁需要原生引擎：设置 KUN_EDL_NATIVE=1 后重连即可读取 super 分区）");
            return;
        }

        // 从分区表找 super（动态分区）或物理 system 分区
        var superRow = Partitions.FirstOrDefault(p =>
            string.Equals(p.Name, "super", StringComparison.OrdinalIgnoreCase));
        var systemRow = superRow ?? Partitions.FirstOrDefault(p =>
            p.Name.Equals("system", StringComparison.OrdinalIgnoreCase)
            || p.Name.Equals("system_a", StringComparison.OrdinalIgnoreCase)
            || p.Name.Equals("system_b", StringComparison.OrdinalIgnoreCase));
        if (systemRow is null)
        {
            Log("（未在分区表中找到 super/system 分区，无法读取 Android 版本信息）");
            return;
        }

        bool useSuper = superRow is not null;
        ulong bytes = systemRow.SectorCount * (ulong)_sectorSize;
        _busy = true;
        SetBusyUi(true, useSuper ? "读取 super 分区（动态版本）…" : "读取 system 分区…");
        Log($"读取 {(useSuper ? "super" : systemRow.Name)}（LUN {systemRow.Lun}，{FormatSize((long)bytes)}）的 Android 版本信息…");
        try
        {
            var progress = new EdlNative.KcvLogCallback((msg, _) =>
            {
                if (msg == IntPtr.Zero) return;
                string text = Marshal.PtrToStringUTF8(msg) ?? "";
                if (text.Length > 0) DispatcherQueue.TryEnqueue(() => Log("[native] " + text));
            });
            var info = await Task.Run(() =>
                EdlNative.ReadSystemVersion(_nativeHandle, (uint)systemRow.Lun,
                                            systemRow.FirstLba, bytes, (ushort)_sectorSize,
                                            useSuper, progress, IntPtr.Zero));
            GC.KeepAlive(progress);

            if (info is null || info.Count == 0)
            {
                Log("系统版本读取失败：" + EdlNative.LastError());
                return;
            }

            string[] order = { "model", "brand", "marketName", "device", "androidVersion", "systemVersion",
                               "otaVersion", "securityPatch", "region", "buildDate", "fingerprint", "platform", "project" };
            foreach (string key in order)
            {
                if (info.TryGetValue(key, out string? v)) Log($"  {key} = {v}");
            }
            foreach (var kv in info)
            {
                if (Array.IndexOf(order, kv.Key) < 0) Log($"  {kv.Key} = {kv.Value}");
            }
        }
        finally
        {
            _busy = false;
            SetBusyUi(false, IdleStage);
        }
    }

    // ════════════════════════ 备份选中（读出分区）═════════════════════
    // ════════════════════════ 备份 Native 通道 ═════════════════════
    private void BackupNative(CancellationToken token, string destDir, List<PartitionRow> targets, bool wantXml)
    {
        if (_nativeHandle == IntPtr.Zero) { Log("原生引擎句柄未建立"); return; }
        foreach (var row in targets)
        {
            if (token.IsCancellationRequested) { Log("已取消：备份"); return; }
            PostToUi(() => StageText.Text = $"备份 {row.Name}（原生）…");
            Log($"备份 {row.Name}（LUN {row.Lun}，{row.SectorCount} 个扇区）…");
            if (!EdlNative.ReadPartition(_nativeHandle, row.FirstLba, row.SectorCount,
                                         (uint)row.Lun, (ushort)_sectorSize,
                                         null, default, null, default, out var data, out bool ok))
            {
                Log($"  {row.Name} 读取失败");
                continue;
            }
            string dest = Path.Combine(destDir, row.Name + ".img");
            File.WriteAllBytes(dest, data!);
            Log($"  已保存 {row.Name}.img（{data!.Length:N0} 字节，MD5 {ComputeMd5(data!)}）");
        }
        if (wantXml) GenerateRawprogramXmlFiles(targets, destDir);
        Log($"备份完成（原生引擎）：{destDir}");
    }

    private async void BackupButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!_connected || (_nativeHandle == IntPtr.Zero && _firehose is null)) { Log("请先连接设备"); return; }

        var targets = Partitions.Where(p => p.Selected).ToList();
        if (targets.Count == 0) { Log("未勾选任何分区"); return; }
        if (!await ConfirmAsync("备份选中分区", $"将读出 {targets.Count} 个分区并保存到桌面 KunBackup-<时间戳>。继续？", "开始")) return;
        if (!await RequireLicenseAsync($"EDL 备份 {targets.Count} 个分区")) return;

        _busy = true;
        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        var token = _cts.Token;
        // UI 线程先取好值，后台线程不碰任何控件
        bool wantXml = GenerateXmlCheck.IsChecked == true;
        SetBusyUi(true, "备份中…");
        ResetSpeed();
        try
        {
            await Task.Run(() =>
            {
                string destDir = Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                    "KunBackup-" + DateTimeOffset.Now.ToString("yyyyMMdd-HHmmss"));
                Directory.CreateDirectory(destDir);

                if (_nativeHandle != IntPtr.Zero)
                {
                    BackupNative(token, destDir, targets, wantXml);
                    return;
                }

                foreach (var row in targets)
                {
                    if (token.IsCancellationRequested) { Log("已取消：备份"); return; }
                    PostToUi(() => StageText.Text = $"备份 {row.Name}…");
                    Log($"备份 {row.Name}（LUN {row.Lun}，{row.SectorCount} 个扇区）…");
                    byte[]? data = _firehose.ReadToByteArray(row.FirstLba, row.SectorCount, row.Lun, _sectorSize,
                        out string? rdErr, row.Name, row.Name + ".img");
                    if (data is null) { Log($"  {row.Name} 读取失败：{rdErr}"); continue; }
                    string dest = Path.Combine(destDir, row.Name + ".img");
                    File.WriteAllBytes(dest, data);
                    Log($"  已保存 {row.Name}.img（{data.Length:N0} 字节，MD5 {ComputeMd5(data)}）");
                }

                if (wantXml) GenerateRawprogramXmlFiles(targets, destDir);
                Log($"备份完成：{destDir}");
            });
        }
        catch (Exception ex) { Log("备份失败：" + ex.Message); }
        finally { _busy = false; SetBusyUi(false, IdleStage); }
    }

    private static string ComputeMd5(byte[] data)
    {
        using var md5 = System.Security.Cryptography.MD5.Create();
        return Convert.ToHexString(md5.ComputeHash(data));
    }

    /// <summary>按 LUN 生成可回刷 rawprogram*.xml（每 LUN 一个文件，含 start_sector / size_in_KB / filename）。</summary>
    private void GenerateRawprogramXmlFiles(List<PartitionRow> targets, string destDir)
    {
        foreach (var lunGroup in targets.GroupBy(r => r.Lun).OrderBy(g => g.Key))
        {
            string xmlPath = Path.Combine(destDir, "rawprogram" + lunGroup.Key + ".xml");
            var sb = new System.Text.StringBuilder();
            sb.AppendLine("<?xml version=\"1.0\" encoding=\"utf-8\"?>");
            sb.AppendLine("<data>");
            foreach (var row in lunGroup.OrderBy(r => r.FirstLba))
            {
                ulong sizeKb = row.SizeBytes / 1024;
                string fileName = System.IO.Path.GetFileName(row.ImagePath ?? row.Name + ".img");
                if (string.IsNullOrEmpty(fileName)) fileName = row.Name + ".img";
                sb.AppendLine(
                    $"  <program SECTOR_SIZE_IN_BYTES=\"{_sectorSize}\" file_sector_offset=\"0\" " +
                    $"filename=\"{fileName}\" physical_partition_number=\"{row.Lun}\" " +
                    $"label=\"{row.Name}\" size_in_KB=\"{sizeKb}\" sparse=\"false\" " +
                    $"start_sector=\"{row.FirstLba}\" />");
            }
            sb.AppendLine("</data>");
            File.WriteAllText(xmlPath, sb.ToString());
            Log($"已生成 {xmlPath}（{lunGroup.Count()} 个分区）");
        }
    }

    // ════════════════════════ 写入 / 擦除 ═══════════════════
    private async void WriteButton_Click(object sender, RoutedEventArgs e) => await FlashSelected();

    private async Task FlashSelected()
    {
        if (_busy) return;
        if (!_connected || _firehose is null) { Log("请先连接设备"); return; }

        var selected = Partitions.Where(p => p.Selected).ToList();
        if (selected.Count == 0) { Log("未勾选任何分区"); return; }

        bool keepUserData = SettingsStore.GetKeepUserData();
        if (keepUserData)
        {
            selected = selected.Where(p => p.Name is not ("userdata" or "metadata")).ToList();
            if (selected.Count == 0) { Log("勾选了“保留用户数据”，跳过 userdata/metadata 后没有可写入的分区"); return; }
        }

        // 保护分区：写入/擦除时默认跳过（C++ 同口径）
        if (ProtectPartitionsCheck.IsChecked == true)
        {
            var guarded = selected.Where(p => IsProtectedName(p.Name)).Select(p => p.Name).ToList();
            if (guarded.Count > 0)
            {
                selected = selected.Where(p => !IsProtectedName(p.Name)).ToList();
                Log("[保护分区] 已跳过：" + string.Join(", ", guarded));
            }
            if (selected.Count == 0) { Log("勾选的分区全部受保护，未执行写入"); return; }
        }

        // 每行镜像：优先用户双击指定的文件，其次固件目录里的同名镜像
        string romDir = RomDirBox.Text?.Trim() ?? "";
        var plan = new List<(PartitionRow Row, string Image)>();
        foreach (var row in selected)
        {
            string? img = ResolveImage(row, romDir);
            if (img is null)
            {
                Log($"分区 {row.Name} 没有可用镜像：双击分区选择文件，或把 <分区名>.img 放进资料目录");
                return;
            }
            plan.Add((row, img));
        }

        // 二次确认（包含分区列表 + 镜像文件名）
        var dlg = new ContentDialog
        {
            Title = "确认写入",
            Content = $"将写入 {plan.Count} 个分区：\n"
                + string.Join("\n", plan.Select(s => $"  • {s.Row.Name} ← {Path.GetFileName(s.Image)}")),
            PrimaryButtonText = "写入",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        if (await dlg.ShowAsync() != ContentDialogResult.Primary) { Log("已取消：写入"); return; }
        if (!await RequireLicenseAsync($"EDL 写入 {plan.Count} 个分区")) return;

        _busy = true;
        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        var token = _cts.Token;

        // 预备份（可选）：任何写入前，把将要覆盖的分区先抽走一份
        bool preFlashBackup = SettingsStore.GetPreFlashBackup();
        if (preFlashBackup)
        {
            SetBusyUi(true, "预备份中…");
            string preDir = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                "KunBackups-" + DateTimeOffset.Now.ToString("yyyyMMdd-HHmmss"));
            Directory.CreateDirectory(preDir);
            Log($"[预备份] 开始（目录：{preDir}）…");
            foreach (var (row, _) in plan)
            {
                if (token.IsCancellationRequested) { Log("已取消：预备份"); return; }
                PostToUi(() => StageText.Text = $"预备份 {row.Name}…");
                byte[]? data;
                if (_nativeHandle != IntPtr.Zero)
                {
                    if (!EdlNative.ReadPartition(_nativeHandle, row.FirstLba, row.SectorCount,
                                                 (uint)row.Lun, (ushort)_sectorSize,
                                                 null, default, null, default, out var nativeData, out _))
                    {
                        Log($"  [预备份] {row.Name} 读取失败"); continue;
                    }
                    data = nativeData;
                }
                else
                {
                    data = await Task.Run(() =>
                        _firehose!.ReadToByteArray(row.FirstLba, row.SectorCount, row.Lun, _sectorSize, out string? rerr, row.Name));
                }
                if (data is not null)
                {
                    string dest = Path.Combine(preDir, row.Name + ".img");
                    await File.WriteAllBytesAsync(dest, data, token);
                    Log($"[预备份] {row.Name} → {dest}（{data.Length:N0} 字节）");
                }
                else
                {
                    Log($"[预备份] {row.Name} 读取失败（继续，但不刷了）");
                    Log("[预备份] 终止：预备份失败不允许往下走");
                    return;
                }
            }
        }

        SetBusyUi(true, "正在写入…");
        ResetSpeed();
        try
        {
            int idx = 0;
            foreach (var (row, img) in plan)
            {
                if (token.IsCancellationRequested) { Log("已取消：写入"); return; }
                idx++;
                byte[] bytes = await File.ReadAllBytesAsync(img, token);
                PostToUi(() => StageText.Text = $"写入 {row.Name}…");
                Log($"写入 {row.Name}（{FormatSize(bytes.Length)}）→ LUN {row.Lun} LBA {row.FirstLba} …");
                row.SetStatus("写入中", WarnBrush);

                bool ok;
                if (_nativeHandle != IntPtr.Zero)
                {
                    ok = EdlNative.ProgramPartition(_nativeHandle, row.FirstLba, row.SectorCount,
                        (uint)row.Lun, (ushort)_sectorSize,
                        bytes,
                        null, default, null, default);
                }
                else
                {
                    ok = await Task.Run(() =>
                        _firehose!.Program(bytes, row.FirstLba, row.Lun, _sectorSize, out string? programErr, row.Name, img));
                }
                if (!ok)
                {
                    Log($"  {row.Name} 写入失败（见 Firehose 日志）");
                    row.SetStatus("失败", DangerBrush);
                    FlashHistory.Append("edl", $"{row.Name} 写入失败（LUN {row.Lun}）", "fail");
                    UiNotify($"EDL 写入 {row.Name} 失败：Firehose 未放行写入", true);
                    return;
                }
                row.SetStatus("已写入", OkBrush);
                Log($"  {row.Name} OK");
                SetTotalProgress(idx * 100 / plan.Count);
                SetPartProgress(100);
            }

            StageText.Text = "完成";
            FlashHistory.Append("edl", $"刷入 {plan.Count} 个分区：{string.Join(",", plan.Select(s => s.Row.Name))}", "ok");
            PetService.AddXp(3); SoundPlayer.PlayFlashSuccessIfEnabled();
            UiNotify($"EDL 写入完成：{plan.Count} 个分区", false);
            Log("写入完成 — 建议：重启进系统前先备份可疑分区（persist/oemowninfo）");

            if (AutoRebootCheck.IsChecked == true && (_nativeHandle != IntPtr.Zero || _firehose is not null))
            {
                Log("[自动重启] 按设置尝试重启到系统…");
                bool rebootOk;
                if (_nativeHandle != IntPtr.Zero)
                    rebootOk = EdlNative.Reboot(_nativeHandle, toEdl: false, null, default);
                else
                    rebootOk = _firehose!.RebootDevice(false, out string? rebootErr);
                if (rebootOk)
                    Log("[自动重启] 已发送重启命令（USB 断开是正常现象）");
                else
                    Log("[自动重启] 重启命令失败");
            }
        }
        catch (Exception ex) { Log("写入过程异常：" + ex.Message); }
        finally { _busy = false; SetBusyUi(false, IdleStage); }
    }

    private static string? ResolveImage(PartitionRow row, string romDir)
    {
        if (!string.IsNullOrEmpty(row.ImagePath) && File.Exists(row.ImagePath)) return row.ImagePath;
        return romDir.Length > 0 ? FindImage(romDir, row.Name) : null;
    }

    private static string? FindImage(string dir, string partition)
    {
        if (dir.Length == 0) return null;
        foreach (string ext in new[] { ".img", ".bin", ".mbn" })
        {
            string candidate = Path.Combine(dir, partition + ext);
            if (File.Exists(candidate)) return candidate;
        }
        return null;
    }

    private void SetTotalProgress(int percent)
    {
        percent = Math.Clamp(percent, 0, 100);
        if (!DispatcherQueue.HasThreadAccess)
        {
            DispatcherQueue.TryEnqueue(() => SetTotalProgress(percent));
            return;
        }
        TotalFillCol.Width = new GridLength(percent, GridUnitType.Star);
        TotalRestCol.Width = new GridLength(100 - percent, GridUnitType.Star);
        TotalProgressText.Text = $"总体进度  {percent:0.0}%";
    }

    private void SetPartProgress(int percent)
    {
        percent = Math.Clamp(percent, 0, 100);
        if (!DispatcherQueue.HasThreadAccess)
        {
            DispatcherQueue.TryEnqueue(() => SetPartProgress(percent));
            return;
        }
        TaskFillCol.Width = new GridLength(percent, GridUnitType.Star);
        TaskRestCol.Width = new GridLength(100 - percent, GridUnitType.Star);
        TaskProgressText.Text = $"当前任务  {percent:0.0}%";
    }

    private void ResetSpeed()
    {
        _speedWatch = Stopwatch.StartNew();
        _speedBaseBytes = 0;
        if (DispatcherQueue.HasThreadAccess) SpeedText.Text = "速度  0.00 MB/s";
        else DispatcherQueue.TryEnqueue(() => SpeedText.Text = "速度  0.00 MB/s");
    }

    private void UpdateSpeed(long done)
    {
        if (_speedWatch is null) { _speedWatch = Stopwatch.StartNew(); _speedBaseBytes = 0; }
        double seconds = _speedWatch.Elapsed.TotalSeconds;
        if (seconds < 0.2) return;
        double mbps = (done - _speedBaseBytes) / 1048576.0 / seconds;
        SpeedText.Text = $"速度  {mbps:0.00} MB/s";
        if (seconds >= 1.0)
        {
            _speedWatch.Restart();
            _speedBaseBytes = done;
        }
    }

    private async void EraseButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!_connected || (_nativeHandle == IntPtr.Zero && _firehose is null)) { Log("请先连接设备"); return; }

        var selected = Partitions.Where(p => p.Selected).ToList();
        if (selected.Count == 0) { Log("未勾选任何分区"); return; }

        if (ProtectPartitionsCheck.IsChecked == true)
        {
            var guarded = selected.Where(p => IsProtectedName(p.Name)).Select(p => p.Name).ToList();
            if (guarded.Count > 0)
            {
                selected = selected.Where(p => !IsProtectedName(p.Name)).ToList();
                Log("[保护分区] 已跳过：" + string.Join(", ", guarded));
            }
            if (selected.Count == 0) { Log("勾选的分区全部受保护，未执行擦除"); return; }
        }

        var dlg = new ContentDialog
        {
            Title = "确认擦除",
            Content = $"擦除 {selected.Count} 个分区，数据将丢失。\n\n"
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
            string preDir = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                "KunBackups-" + DateTimeOffset.Now.ToString("yyyyMMdd-HHmmss"));
            Directory.CreateDirectory(preDir);
            Log($"[预备份] 擦除前自动备份：{preDir}");
            foreach (var row in selected)
            {
                PostToUi(() => StageText.Text = $"预备份 {row.Name}…");
                byte[]? data;
                if (_nativeHandle != IntPtr.Zero)
                {
                    if (!EdlNative.ReadPartition(_nativeHandle, row.FirstLba, row.SectorCount,
                                                 (uint)row.Lun, (ushort)_sectorSize,
                                                 null, default, null, default, out var nativeData, out _))
                    {
                        Log($"[预备份] {row.Name} 读取失败——终止擦除");
                        return;
                    }
                    data = nativeData;
                }
                else
                {
                    data = await Task.Run(() =>
                        _firehose!.ReadToByteArray(row.FirstLba, row.SectorCount, row.Lun, _sectorSize, out _, row.Name));
                }
                if (data is not null)
                {
                    await File.WriteAllBytesAsync(Path.Combine(preDir, row.Name + ".img"), data);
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
        ResetSpeed();
        try
        {
            foreach (var row in selected)
            {
                Log($"擦除 {row.Name} → LUN {row.Lun} LBA {row.FirstLba} ({row.SectorCount} 扇区)");
                row.SetStatus("擦除中", WarnBrush);
                bool ok;
                if (_nativeHandle != IntPtr.Zero)
                {
                    ok = EdlNative.ErasePartition(_nativeHandle, row.FirstLba, row.SectorCount,
                        (uint)row.Lun, (ushort)_sectorSize,
                        null, default);
                }
                else
                {
                    ok = await Task.Run(() =>
                        _firehose!.Erase(row.FirstLba, row.SectorCount, row.Lun, _sectorSize, out string? eraseErr, row.Name));
                }
                row.SetStatus(ok ? "已擦除" : "失败", ok ? OkBrush : DangerBrush);
                Log(ok ? $"  {row.Name} OK" : $"  {row.Name} 失败（Firehose 日志）");
                if (!ok)
                {
                    FlashHistory.Append("edl", $"擦除 {row.Name} 失败（LUN {row.Lun}）", "fail");
                    return;
                }
            }
            Log("擦除完成");
            FlashHistory.Append("edl", $"擦除 {string.Join(",", selected.Select(s => s.Name))}", "ok");
            PetService.AddXp(3); SoundPlayer.PlayFlashSuccessIfEnabled();
            if (AutoRebootCheck.IsChecked == true && (_nativeHandle != IntPtr.Zero || _firehose is not null))
            {
                Log("[自动重启] 按设置尝试重启回 9008…");
                bool rebootOk;
                if (_nativeHandle != IntPtr.Zero)
                    rebootOk = EdlNative.Reboot(_nativeHandle, toEdl: true, null, default);
                else
                    rebootOk = _firehose!.RebootDevice(true, out string? rebootErr);
                if (rebootOk)
                    Log("[自动重启] 已发送重启命令（USB 断开是正常现象）");
                else
                    Log("[自动重启] 重启命令失败");
            }
        }
        catch (Exception ex) { Log("擦除异常：" + ex.Message); UiNotify("EDL 擦除过程异常：" + ex.Message); }
        finally { _busy = false; SetBusyUi(false, IdleStage); }
    }

    // ════════════════════════ XML 刷入（rawprogram 一键刷写）═══════════════
    private async void XmlFlashButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!_connected) { Log("请先连接设备"); return; }
        if (_nativeHandle == IntPtr.Zero)
        {
            Log("XML 刷入需要原生引擎通道：请设置 KUN_EDL_NATIVE=1 并重新连接设备");
            UiNotify("XML 刷入暂不支持托管引擎，请启用 KUN_EDL_NATIVE=1 重连");
            return;
        }

        // 1) 选择 rawprogram XML（可多选）
        var picker = new Windows.Storage.Pickers.FileOpenPicker
        {
            SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop,
            ViewMode = Windows.Storage.Pickers.PickerViewMode.List,
        };
        picker.FileTypeFilter.Add(".xml");
        WinRT.Interop.InitializeWithWindow.Initialize(picker,
            WinRT.Interop.WindowNative.GetWindowHandle(((App)Application.Current).CurrentWindow!));
        var files = await picker.PickMultipleFilesAsync();
        if (files is null || files.Count == 0) return;
        var xmlPaths = files.Select(f => f.Path).ToList();

        // 2) 分析（不触碰设备）：展示确认对话框
        EdlNative.FlashXmlPlanInfo? plan = EdlNative.AnalyzeXml(xmlPaths);
        if (plan is null)
        {
            Log("XML 解析失败：" + EdlNative.LastError());
            UiNotify("XML 解析失败：" + EdlNative.LastError(), true);
            return;
        }

        int dynamicCount = plan.Entries.Count(x => !x.StartResolved);
        var sb = new System.Text.StringBuilder();
        sb.AppendLine($"将刷写 {plan.Entries.Count} 个镜像，共 {FormatSize((long)plan.TotalBytes)}");
        if (plan.SplitSuper)
            sb.AppendLine($"检测到动态 super：META + {plan.DynamicSuperCount} 张动态分区镜像（稀疏展开后分块写入）");
        if (dynamicCount > 0)
            sb.AppendLine($"其中 {dynamicCount} 项使用 NUM_DISK_SECTORS 动态扇区表达式");
        if (ProtectPartitionsCheck.IsChecked == true)
            sb.AppendLine("保护分区已开启：受保护分区（名称或 GPT 范围冲突）将自动跳过");
        sb.AppendLine();
        sb.AppendLine("目标列表（最多显示 30 项）：");
        foreach (var entry in plan.Entries.Take(30))
        {
            string tag = entry.DynamicSuper ? "[super] " : (entry.StartResolved ? "" : "[动态扇区] ");
            string name = string.IsNullOrEmpty(entry.Label) ? entry.Filename : entry.Label;
            sb.AppendLine($"  {tag}{name} ← {Path.GetFileName(entry.ImagePath)}");
        }
        if (plan.Entries.Count > 30) sb.AppendLine($"  … 等共 {plan.Entries.Count} 项");
        if (plan.Warnings.Count > 0)
        {
            sb.AppendLine();
            sb.AppendLine("警告：");
            foreach (var warning in plan.Warnings.Take(5)) sb.AppendLine("  " + warning);
        }
        sb.AppendLine();
        sb.AppendLine("此操作不可撤销；建议先备份要覆盖的分区。");

        var dlg = new ContentDialog
        {
            Title = "确认 XML 刷入",
            Content = new ScrollViewer
            {
                Content = new TextBlock { Text = sb.ToString(), TextWrapping = TextWrapping.Wrap, FontSize = 12 },
                MaxHeight = 480,
            },
            PrimaryButtonText = "刷入",
            CloseButtonText = "取消",
            DefaultButton = ContentDialogButton.Close,
            XamlRoot = this.XamlRoot,
        };
        if (await dlg.ShowAsync() != ContentDialogResult.Primary) return;
        if (!await RequireLicenseAsync($"EDL XML 刷入 {plan.Entries.Count} 项")) return;

        // 3) 执行刷写（native 引擎）
        _busy = true;
        _cts?.Cancel();
        _cts = new CancellationTokenSource();
        var cts = _cts;
        string storage = StorageCombo.SelectedIndex == 1 ? "emmc" : "ufs";
        bool allowProtected = ProtectPartitionsCheck.IsChecked != true;
        bool wantReboot = AutoRebootCheck.IsChecked == true;
        SetBusyUi(true, "XML 刷写…");
        ResetSpeed();
        SetTotalProgress(0);
        bool ok = false;
        string? flashErr = null;
        try
        {
            (ok, flashErr) = await Task.Run(() =>
            {
                var logCb = new EdlNative.KcvLogCallback((msg, _) =>
                {
                    if (msg == IntPtr.Zero) return;
                    string text = Marshal.PtrToStringUTF8(msg) ?? "";
                    if (text.Length > 0) DispatcherQueue.TryEnqueue(() => Log("[native] " + text));
                });
                var progress = new EdlNative.KcvProgressCallback((done, total, _) =>
                {
                    double pct = total > 0 ? (double)done / total : 0;
                    DispatcherQueue.TryEnqueue(() => SetTotalProgress((int)(pct * 100)));
                });
                using var cancel = new EdlNative.FlashCancel(cts);
                var summary = EdlNative.FlashXml(_nativeHandle, xmlPaths, allowProtected, storage,
                                                  logCb, IntPtr.Zero, progress, IntPtr.Zero, cancel);
                GC.KeepAlive(progress);
                GC.KeepAlive(logCb);
                return (summary is not null, summary is null ? EdlNative.LastError() : null);
            });
            if (ok)
            {
                Log("XML 刷写完成");
                SetTotalProgress(100);
                UiNotify("XML 刷入完成");
            }
            else
            {
                Log("XML 刷写失败：" + (flashErr ?? "未知错误"));
                UiNotify("XML 刷写失败：" + (flashErr ?? "未知错误"), true);
            }
        }
        catch (Exception ex)
        {
            Log("XML 刷写异常：" + ex.Message);
            UiNotify("XML 刷写异常：" + ex.Message, true);
        }
        finally
        {
            _busy = false;
            SetBusyUi(false, IdleStage);
            if (ok && wantReboot)
            {
                Log("[自动重启] 按设置尝试重启到系统…");
                if (EdlNative.Reboot(_nativeHandle, toEdl: false, null, default))
                    Log("[自动重启] 已发送重启命令（USB 断开是正常现象）");
                else
                    Log("[自动重启] 重启命令失败");
            }
        }
    }

    // ════════════════════════ 重启设备（菜单）═══════════════════════════
    private async void RebootSystem_Click(object sender, RoutedEventArgs e) => await RebootAsync(false);
    private async void RebootEdl_Click(object sender, RoutedEventArgs e) => await RebootAsync(true);

    private async Task RebootAsync(bool toEdl)
    {
        if (_busy) return;
        if (!_connected || (_nativeHandle == IntPtr.Zero && _firehose is null)) { Log("请先连接设备"); return; }

        string target = toEdl ? "9008" : "系统";
        if (!await ConfirmAsync("重启设备", $"确定要重启到{target}吗？", "重启")) return;

        var (ok, error) = await Task.Run(() =>
        {
            bool r;
            string? err = null;
            if (_nativeHandle != IntPtr.Zero)
            {
                r = EdlNative.Reboot(_nativeHandle, toEdl, null, default);
            }
            else
            {
                r = _firehose!.RebootDevice(toEdl, out err);
            }
            return (r, err);
        });

        if (!ok)
        {
            Log($"重启到{target}失败：{error}");
            return;
        }
        Log($"已发送重启到{target}命令（USB 断开是正常现象）");
        _connected = false;
        ConnectButton.Content = "查找分区";
        StageText.Text = $"正在重启到{target}…";
        SetFooterState($"正在重启到{target}", connected: false, failed: false);
        SetBusyUi(false, $"正在重启到{target}…");
        RebootButton.IsEnabled = false;
    }

    // ════════════════════════ FDL（进入 EDL）═══════════════════════════
    private async void FdlButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        await FdlFlow.ShowAsync(this.XamlRoot, line => DispatcherQueue.TryEnqueue(() => Log("[FDL] " + line)));
    }

    // FDL 按钮支持双击直接进入（与 Qt 端「双击 FDL」习惯对齐）
    private void FdlButton_DoubleTapped(object sender, Microsoft.UI.Xaml.RoutedEventArgs e)
        => FdlButton_Click(sender, e);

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

    // ════════════════════════ 选择 / 计数 / 状态 ═════════════════════════
    private void PartitionCheck_Click(object sender, RoutedEventArgs e)
    {
        if (sender is CheckBox cb && cb.Tag is PartitionRow row)
        {
            row.Selected = cb.IsChecked == true;
            RefreshRowStatus(row);
            UpdateSelectedCount();
        }
    }

    private void SelectAllCheck_Click(object sender, RoutedEventArgs e)
    {
        bool value = SelectAllCheck.IsChecked == true;
        foreach (var p in Partitions)
        {
            p.Selected = value;
            RefreshRowStatus(p);
        }
        UpdateSelectedCount();
    }

    private void UpdateSelectedCount()
    {
        SelectedCountText.Text = $"已选 {Partitions.Count(p => p.Selected)} 项";
    }

    private void OptionCheck_Click(object sender, RoutedEventArgs e)
    {
        SettingsStore.Set(SettingsStore.OpAutoReboot, AutoRebootCheck.IsChecked == true);
        SettingsStore.Set(SettingsStore.OpProtectPartitions, ProtectPartitionsCheck.IsChecked == true);
        SettingsStore.Set(SettingsStore.OpReadVersionInfo, ReadInfoCheck.IsChecked == true);
        SettingsStore.Set(BackupGenerateXml, GenerateXmlCheck.IsChecked == true);
        SettingsStore.Set(OpOplusVip, VipCheck.IsChecked == true);

        if (ReferenceEquals(sender, ProtectPartitionsCheck))
            foreach (var row in Partitions) RefreshRowStatus(row);
    }

    private void DebugButton_Click(object sender, RoutedEventArgs e)
    {
        _debugLog = DebugButton.IsChecked == true;
        DebugButton.Content = _debugLog ? "Debug（开）" : "Debug";
        Log(_debugLog ? "已开启调试日志：显示 Firehose 原始帧 / 底层命令" : "已关闭调试日志");
    }

    private void ClearLogButton_Click(object sender, RoutedEventArgs e) => LogBox.Text = string.Empty;

    // ════════════════════════ 停止 / 忙碌 UI ═════════════════════════
    // 给 EDL 页内部使用的轻提示（Toast 由 MainWindow 持有，避免跨页引用）。
    private void UiNotify(string message, bool isError = true)
    {
        if (Application.Current is KunClient.WinUI.App app && app.CurrentWindow is KunClient.WinUI.MainWindow main)
            main.ShowToast(message, isError);
    }

    private void StopButton_Click(object sender, RoutedEventArgs e)
    {
        _cts?.Cancel();
        Log("已请求停止 — 当前步骤结束后退出");
    }

    private void SetBusyUi(bool busy, string stage)
    {
        // 后台线程（Sahara 上传进度回调）也会调到这里
        if (!DispatcherQueue.HasThreadAccess)
        {
            DispatcherQueue.TryEnqueue(() => SetBusyUi(busy, stage));
            return;
        }
        StageText.Text = stage;
        ConnectButton.IsEnabled = !busy;
        PortCombo.IsEnabled = !busy;
        AutoScanCheck.IsEnabled = !busy;
        StorageCombo.IsEnabled = !busy;
        ProgrammerBox.IsEnabled = !busy;
        ModeCombo.IsEnabled = !busy;
        ChipsetCombo.IsEnabled = !busy;
        RomDirButton.IsEnabled = !busy;
        ReadGptButton.IsEnabled = !busy;
        BackupButton.IsEnabled = !busy;
        ReadVerButton.IsEnabled = !busy;
        FdlButton.IsEnabled = !busy;
        EraseButton.IsEnabled = !busy;
        WriteButton.IsEnabled = !busy;
        XmlFlashButton.IsEnabled = !busy;
        StopButton.IsEnabled = busy;
        RebootButton.IsEnabled = !busy && _connected;
        AutoRebootCheck.IsEnabled = !busy;
        VipBrowseButton.IsEnabled = !busy;
        VipCheck.IsEnabled = !busy;
        GenerateXmlCheck.IsEnabled = !busy;
        ProtectPartitionsCheck.IsEnabled = !busy;
        ReadInfoCheck.IsEnabled = !busy;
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

    private static bool IsProtectedName(string name)
    {
        string normalized = Path.GetFileNameWithoutExtension(name.Trim()).ToLowerInvariant();
        if (normalized.EndsWith("_a") || normalized.EndsWith("_b")) normalized = normalized[..^2];
        return normalized is "persist" or "persistbak" or "ocdt"
            or "modemst1" or "modemst2" or "fsg" or "fsc"
            or "oplusdycnvbk" or "oplusstanvbk" or "oplusreserve4" or "oplusreserve5"
            or "param" or "preisp_otp" or "preisp_dt" or "preisp_dt_bk";
    }

    private static string FormatSize(long bytes)
    {
        if (bytes >= 1024L * 1024 * 1024) return $"{bytes / 1024.0 / 1024 / 1024:0.0} GB";
        return $"{bytes / 1024.0 / 1024:0.0} MB";
    }

    // ════════════════════════ 状态 / 颜色 ═════════════════════════
    private string IdleStage => _connected ? "EDL 已就绪" : "连接设备后即可开始操作";

    private bool IsDarkTheme =>
        ActualTheme == ElementTheme.Dark ||
        (ActualTheme == ElementTheme.Default && Application.Current.RequestedTheme == ApplicationTheme.Dark);

    private Brush OkBrush => new SolidColorBrush(IsDarkTheme
        ? Color.FromArgb(255, 0x3D, 0xDC, 0x97) : Color.FromArgb(255, 0x13, 0x84, 0x51));

    private Brush WarnBrush => new SolidColorBrush(IsDarkTheme
        ? Color.FromArgb(255, 0xF4, 0xC9, 0x5D) : Color.FromArgb(255, 0xA9, 0x6C, 0x09));

    private Brush DangerBrush => new SolidColorBrush(IsDarkTheme
        ? Color.FromArgb(255, 0xFF, 0x68, 0x72) : Color.FromArgb(255, 0xC9, 0x2F, 0x37));

    private Brush MutedBrush => new SolidColorBrush(IsDarkTheme
        ? Color.FromArgb(255, 0x8C, 0x98, 0xA6) : Color.FromArgb(255, 0x66, 0x70, 0x85));

    private void SetFooterState(string state, bool connected, bool failed)
    {
        if (!DispatcherQueue.HasThreadAccess)
        {
            DispatcherQueue.TryEnqueue(() => SetFooterState(state, connected, failed));
            return;
        }
        FooterStatusText.Text = "●  " + state;
        FooterStatusText.Foreground = failed ? DangerBrush : connected ? OkBrush : MutedBrush;
        ProtocolStatusText.Text = failed ? "协议通信状态：异常" : "协议通信状态：正常";
        ProtocolStatusText.Foreground = failed ? DangerBrush : OkBrush;
    }

    private void Log(string line)
    {
        // 🔴 Firehose/Sahara 回调可能在线程池线程：统一投递回 UI 线程再写 LogBox
        if (!DispatcherQueue.HasThreadAccess)
        {
            DispatcherQueue.TryEnqueue(() => Log(line));
            return;
        }
        if (!_debugLog &&
            (line.Contains("[DEBUG]", StringComparison.OrdinalIgnoreCase) ||
             line.Contains("[Sahara][DEBUG]", StringComparison.OrdinalIgnoreCase)))
            return;

        var stamp = DateTime.Now.ToString("HH:mm:ss");
        string text = LogBox.Text + $"[{stamp}] {line}\n";
        if (text.Length > 800_000) text = text[^400_000..];
        LogBox.Text = text;
        LogBox.SelectionStart = LogBox.Text.Length;
    }
}
