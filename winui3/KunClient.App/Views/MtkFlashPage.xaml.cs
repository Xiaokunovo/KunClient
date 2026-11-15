// ─────────────────────────────────────────────────────────────────────────────
//  MtkFlashPage —— 联发科刷机（Qt MtkFlashPage 移植：scatter 解析 → DA 引导 → 分区写/擦）
//    · BROM 握手 → GET_HW_CODE → 从 DA 文件选条目 → 上传 DA1 → JUMP_DA → 换 DA 口
//    · XFlash：handshake → connection agent（brom ⇒ 从 preloader 抠 EMI）→ BOOT_TO DA2
//    · 分区写入/擦除经 regionToTarget（UFS_LU0 / EMMC_USER …）映射到 DA 目标
//    · BINREGION/PROTECTED 分区写入前要求二次确认（保护名单）
//    · 支持写入后回读逐字节校验（勾选）
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Linq;
using System.Text;
using System.Threading.Tasks;
using System.Collections.Generic;
using KunClient.WinUI.Engine;
using KunClient.WinUI.Engine.Mtk;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

public sealed partial class MtkFlashPage : Page
{
    private sealed class Row
    {
        public ScatterPartition Part = null!;
        public CheckBox? CheckRef { get; set; }
        public TextBlock? SizeRef { get; set; }
        public TextBlock? StatusRef { get; set; }

        public bool Enabled
        {
            get => CheckRef?.IsChecked == true;
            set { if (CheckRef is not null) CheckRef.IsChecked = value; }
        }
    }

    private sealed class Tool : ToolShell
    {
        private readonly TextBox _scatterBox = new() { PlaceholderText = "scatter.txt / .xml", IsReadOnly = true };
        private readonly TextBox _daBox = new() { PlaceholderText = "MTK DA 文件（MTK_AllInOne_DA.bin / MTK_DA_*.bin；不捆绑，需用户提供）" };
        private readonly TextBlock _deviceInfo = new() { TextWrapping = TextWrapping.Wrap, FontFamily = new FontFamily("Consolas"), FontSize = 12 };
        private readonly TextBlock _protectedHint = new() { FontSize = 11, TextWrapping = TextWrapping.Wrap, Foreground = (Brush)Application.Current.Resources["TextMutedBrush"] };
        private readonly StackPanel _partPanel = new() { Spacing = 2 };
        private readonly CheckBox _verifyCheck = new() { Content = "写入后回读逐字节校验", IsChecked = true };
        private readonly CheckBox _protectCheck = new() { Content = "保护 BINREGION / PROTECTED 分区（勾选时跳过）", IsChecked = true };
        private readonly ComboBox _storageCombo = new() { SelectedIndex = 0, HorizontalAlignment = HorizontalAlignment.Stretch };
        private readonly TextBlock _progressText = new() { FontSize = 11, HorizontalAlignment = HorizontalAlignment.Right, Text = "就绪" };

        private ScatterInfo? _scatter;
        private List<Row> _rows = new();
        private MtkDeviceSession? _session;
        private CancellationTokenSource? _cts;
        private StorageType _deviceStorage = StorageType.None;

        public Tool() : base("MTK 刷机", "MediaTek BROM → DA → scatter 下载 · 分区写入/擦除 + 回读校验")
        {
            _storageCombo.Items.Add(new ComboBoxItem { Content = "自动探测（UFS / eMMC）" });
            _storageCombo.Items.Add(new ComboBoxItem { Content = "UFS" });
            _storageCombo.Items.Add(new ComboBoxItem { Content = "eMMC" });
            _deviceInfo.Text = "设备：未检测";
        }

        protected override void BuildLeft(StackPanel panel)
        {
            // 散射文件
            panel.Children.Add(SectionLabel("散射表（MTK scatter）"));
            var scatterRow = new Grid { ColumnSpacing = 6 };
            scatterRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            scatterRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            scatterRow.Children.Add(_scatterBox);
            var scatterBtn = new Button { Content = "选择…", VerticalAlignment = VerticalAlignment.Center };
            scatterBtn.Click += async (_, _) => await PickScatterAsync();
            scatterRow.Children.Add(scatterBtn);
            Grid.SetColumn(scatterBtn, 1);
            panel.Children.Add(scatterRow);

            // DA 文件
            panel.Children.Add(SectionLabel("DA 文件（厂商提供；不捆绑）"));
            var daRow = new Grid { ColumnSpacing = 6 };
            daRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            daRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            daRow.Children.Add(_daBox);
            var daBtn = new Button { Content = "选择…", VerticalAlignment = VerticalAlignment.Center };
            daBtn.Click += async (_, _) => await PickDaAsync();
            daRow.Children.Add(daBtn);
            Grid.SetColumn(daBtn, 1);
            panel.Children.Add(daRow);
            panel.Children.Add(new TextBlock
            {
                FontSize = 10,
                TextWrapping = TextWrapping.Wrap,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
                Text = "DA（Download Agent）由设备厂商/第三方提供，仓库不附带。需与芯片的 hw code 匹配（DA 目录里有 MTK_AllInOne_DA.bin 或 MTK_DA_*.bin）。",
            });

            // 分区列表（替代 ListBox 以自绘勾选列）
            panel.Children.Add(SectionLabel("分区（*勾选要下载的项*；保护项默认跳过）"));
            var scroll = new ScrollViewer { MaxHeight = 280, VerticalScrollBarVisibility = ScrollBarVisibility.Auto };
            scroll.Content = _partPanel;
            panel.Children.Add(scroll);
            panel.Children.Add(_protectedHint);

            // 存储 + 操作
            panel.Children.Add(SectionLabel("存储"));
            panel.Children.Add(_storageCombo);

            var scan = new Button { Content = "扫描 MTK 设备", HorizontalAlignment = HorizontalAlignment.Stretch };
            scan.Click += async (_, _) => await ScanAsync();
            panel.Children.Add(scan);

            panel.Children.Add(_deviceInfo);

            var connect = new Button
            {
                Content = "连接（BROM → DA）",
                Background = (Brush)Application.Current.Resources["AccentBrush"],
                Foreground = (Brush)Application.Current.Resources["AccentTextBrush"],
                HorizontalAlignment = HorizontalAlignment.Stretch,
            };
            connect.Click += async (_, _) => await ConnectAsync();
            panel.Children.Add(connect);

            var match = new Button { Content = "自动匹配镜像（<scatter目录>/<分区名>.img/.bin/.mbn）", HorizontalAlignment = HorizontalAlignment.Stretch };
            match.Click += (_, _) => AutoMatchImages();
            panel.Children.Add(match);

            panel.Children.Add(_verifyCheck);
            panel.Children.Add(_protectCheck);

            var flash = new Button { Content = "刷入选中分区（高风险）", HorizontalAlignment = HorizontalAlignment.Stretch };
            flash.Click += async (_, _) => await FlashSelectedAsync();
            panel.Children.Add(flash);

            var erase = new Button { Content = "擦除选中分区（不可回滚）", HorizontalAlignment = HorizontalAlignment.Stretch };
            erase.Click += async (_, _) => await EraseSelectedAsync();
            panel.Children.Add(erase);

            var readGpt = new Button { Content = "读分区表（只读 · LUN0）", HorizontalAlignment = HorizontalAlignment.Stretch };
            readGpt.Click += async (_, _) => await ReadGptAsync();
            panel.Children.Add(readGpt);

            var stop = new Button { Content = "停止（在当前镜像处停住）", HorizontalAlignment = HorizontalAlignment.Stretch };
            stop.Click += (_, _) => { _cts?.Cancel(); Log("[MTK] 已请求停止"); };
            panel.Children.Add(stop);

            panel.Children.Add(_progressText);
        }

        private static TextBlock SectionLabel(string text) => new()
        {
            Text = text,
            FontSize = 12,
            Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            Margin = new Thickness(0, 8, 0, 0),
        };

        // ═══════════ scatter ═══════════

        private async Task PickScatterAsync()
        {
            var picker = new Windows.Storage.Pickers.FileOpenPicker();
            picker.FileTypeFilter.Add(".txt");
            picker.FileTypeFilter.Add(".xml");
            picker.FileTypeFilter.Add("*");
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            WinRT.Interop.InitializeWithWindow.Initialize(picker,
                WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var file = await picker.PickSingleFileAsync();
            if (file is null) return;
            await LoadScatterAsync(file.Path);
        }

        private async Task LoadScatterAsync(string path)
        {
            _partPanel.Children.Clear();
            _rows = new List<Row>();
            _daBox.PlaceholderText = $"DA 文件（与 {Path.GetFileNameWithoutExtension(path)} 芯片匹配）";
            _scatter = await Task.Run(() => ScatterParser.ParseFile(path));

            if (!_scatter.Valid)
            {
                Log("[MTK] scatter 解析失败：" + (_scatter.ErrorMessage ?? "未知原因"));
                return;
            }

            _scatterBox.Text = path;
            Log($"[MTK] scatter 已解析：芯片 {_scatter.ChipName}，存储 {_scatter.StorageName}，{_scatter.Partitions.Count} 个分区");
            if (_scatter.Warnings.Count > 0)
                foreach (string w in _scatter.Warnings) Log("[MTK] 警告：" + w);

            // 保护名单：BINREGION / PROTECTED 类分区默认不勾（Qt 的 isProtectedPartition 口径）
            bool IsProtected(ScatterPartition p) =>
                _scatter.ProtectedParts.Contains(p.Name, StringComparer.OrdinalIgnoreCase) ||
                p.OperationType.Contains("BINREGION") || p.OperationType.Contains("PROTECTED");

            foreach (ScatterPartition part in _scatter.Partitions)
            {
                var row = new Row { Part = part };
                AddRowUi(row, IsProtected(part));
                _rows.Add(row);
            }
            _protectedHint.Text = _scatter.ProtectedParts.Count > 0
                ? $"保护分区（默认跳过）：{string.Join(", ", _scatter.ProtectedParts)} —— 由 operation_type BINREGION/PROTECTED 决定"
                : "没有 BINREGION/PROTECTED 类分区";
        }

        private void AddRowUi(Row row, bool isProtected)
        {
            var grid = new Grid { ColumnSpacing = 6 };
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(80) });
            grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(90) });

            var check = new CheckBox { IsChecked = row.Part.Enabled && !isProtected, VerticalAlignment = VerticalAlignment.Center };
            row.CheckRef = check;
            grid.Children.Add(check);

            var name = new TextBlock
            {
                Text = row.Part.Name,
                FontSize = 12,
                VerticalAlignment = VerticalAlignment.Center,
                FontFamily = new FontFamily("Consolas"),
            };
            Grid.SetColumn(name, 1);
            grid.Children.Add(name);

            var size = new TextBlock
            {
                Text = FormatSize((long)row.Part.Size),
                FontSize = 11,
                VerticalAlignment = VerticalAlignment.Center,
                Foreground = (Brush)Application.Current.Resources["TextMutedBrush"],
            };
            Grid.SetColumn(size, 2);
            grid.Children.Add(size);
            row.SizeRef = size;

            var status = new TextBlock
            {
                Text = row.Part.FileExists ? "就位" : "无镜像",
                FontSize = 11,
                VerticalAlignment = VerticalAlignment.Center,
                Foreground = (Brush)Application.Current.Resources[row.Part.FileExists ? "AccentBrush" : "TextFaintBrush"],
            };
            Grid.SetColumn(status, 3);
            grid.Children.Add(status);
            row.StatusRef = status;

            _partPanel.Children.Add(grid);
        }

        private void AutoMatchImages()
        {
            if (_scatter is null) { Log("[MTK] 请先解析 scatter"); return; }
            string dir = Path.GetDirectoryName(_scatterBox.Text) ?? "";
            if (dir.Length == 0) { Log("[MTK] scatter 目录为空"); return; }

            int matched = 0;
            foreach (Row row in _rows)
            {
                foreach (string ext in new[] { ".img", ".bin", ".mbn" })
                {
                    string candidate = Path.Combine(dir, row.Part.Name + ext);
                    if (File.Exists(candidate))
                    {
                        // 预解析：absoluteFilePath 更新；UI 状态更新
                        row.Part.AbsoluteFilePath = candidate;
                        row.Part.FileExists = true;
                        if (row.StatusRef is not null) row.StatusRef.Text = "就位";
                        matched++;
                        break;
                    }
                }
            }
            Log($"[MTK] 自动匹配到 {matched} 个镜像（目录 {Path.GetFileName(dir)}）");
        }

        // ═══════════ scan / connect ═══════════

        private async Task ScanAsync()
        {
            _deviceInfo.Text = "设备：扫描中…";
            var devices = await Task.Run(() => MtkDevice.ScanDevices());
            if (devices.Count == 0)
            {
                _deviceInfo.Text = "设备：未检测到（关机后按住音量键插入进 BROM/9008）";
                Log("未检测到 MTK 设备");
                return;
            }
            var sb = new StringBuilder();
            foreach (var d in devices)
                sb.AppendLine($"  PID 0x{d.Pid:X4} · {MtkNames.DeviceStageName(d.Stage)} · {(d.ComPort.Length > 0 ? d.ComPort : "无 COM 口")} · {d.DevicePath}");
            _deviceInfo.Text = $"设备：{devices.Count} 台\n{sb.ToString().TrimEnd()}";
            Log($"扫描到 {devices.Count} 个 MTK 设备");
        }

        private async Task<bool> ConnectAsync()
        {
            _cts?.Cancel();
            _cts = new CancellationTokenSource();

            // 选设备：只挑 BROM 侧（BROM > Preloader；跳过 DA）
            if (!MtkDevice.FindDevice(DeviceStage.Disconnected, out var found) || found is null)
            {
                _deviceInfo.Text = "设备：未找到 BROM/9008 设备";
                Log("未找到可连接的 MTK 设备（请关机后按住音量键插入）");
                return false;
            }
            if (found.ComPort.Length == 0)
            {
                _deviceInfo.Text = "设备：有 USB 枚举但没有 COM 口（驱动未绑定 usbser）";
                Log("MTK 设备没有分到 COM 口：请安装 MTK USB 驱动后重试");
                return false;
            }

            string daPath = _daBox.Text?.Trim() ?? "";
            if (daPath.Length == 0 || !File.Exists(daPath))
            {
                Log("请先选择 DA 文件");
                return false;
            }

            SetBusy(true, $"连接 {found.ComPort}…");
            string portName = found.ComPort;
            var log = new Action<string, string>((lvl, msg) =>
            {
                foreach (string line in msg.Split('\n'))
                    if (line.Trim().Length > 0) Log($"[{lvl}] {line}");
            });
            var progress = new Action<long, long>((done, total) =>
            {
                try { PostToUi(() => _progressText.Text = total > 0 ? $"{done * 100 / Math.Max(total, 1)}%（{done / 1024 / 1024}/{total / 1024 / 1024} MiB）" : ""); } catch { }
            });

            // scatter 第一个 PRELOADER 分区作为 preloaderPath（EMI 抠取用）
            string preloaderPath = _scatter?.Partitions
                .FirstOrDefault(p => p.Name.Contains("PRELOADER", StringComparison.OrdinalIgnoreCase))
                ?.AbsoluteFilePath ?? Path.GetFullPath(Path.Combine(Path.GetDirectoryName(_scatterBox.Text) ?? "", "preloader.bin"));
            if (!File.Exists(preloaderPath)) preloaderPath = "";

            try
            {
                Log($"打开 {portName}（115200 8N1）进行 BROM 握手…");
                bool ok = false;
                await Task.Run(() =>
                {
                    MtkDeviceSession session = null!;
                    session = MtkDeviceSession.OpenBrom(portName, log,
                        () => _cts?.IsCancellationRequested == true,
                        progress, out string? openError)!;
                    if (session is null) { Log("[MTK] " + (openError ?? "打开失败")); return; }
                    if (!session.BootDa(daPath, preloaderPath, out string? bootError))
                    {
                        Log("[MTK] DA 引导失败：" + bootError);
                        session.Dispose();
                        _session = null;
                        return;
                    }
                    _session = session;
                    ok = true;
                });
                if (!ok) return false;

                // 存储类型：USB 探测优先；用户明确选了则尊重
                StorageType storage = _storageCombo.SelectedIndex switch
                {
                    1 => StorageType.Ufs,
                    2 => StorageType.Emmc,
                    _ => StorageType.None,
                };
                bool hasDa = _session.DaReady && _session.Xflash is not null;
                if (storage == StorageType.None && hasDa)
                {
                    if (MtkStorageProbe.ResolveReadStorage(_session.Xflash!, StorageType.None, out StorageType resolved, out string? probeError))
                        storage = resolved;
                    else if (_session.Xflash!.IsUsable)
                        Log("[MTK] 存储类型探测失败：" + probeError);
                }
                string storageLabel = storage switch
                {
                    StorageType.Ufs => "UFS",
                    StorageType.Emmc => "eMMC",
                    StorageType.None => "未知",
                    _ => "?",
                };
                _deviceStorage = storage;
                _deviceInfo.Text = $"设备：已连接 {_session.ComPort}（{storageLabel} · hw=0x{_session.HwCode:X4}）";
                Log($"连接成功：{_session.ComPort}（{storageLabel} · hw=0x{_session.HwCode:X4}）");
                return true;
            }
            catch (Exception ex)
            {
                Log("连接失败：" + ex.Message);
                return false;
            }
            finally { SetBusy(false, "就绪"); }
        }

        private async Task<MtkDeviceSession?> EnsureSessionAsync()
        {
            if (_session is not null && _session.DaReady) return _session;
            bool ok = await ConnectAsync();
            return ok ? _session : null;
        }

        // ═══════════ 分区操作 ═══════════

        private async Task ReadGptAsync()
        {
            MtkDeviceSession? session = await EnsureSessionAsync();
            if (session?.Xflash is null) return;

            SetBusy(true, "读取 GPT…");
            try
            {
                // LUN0 user：扇区 512，读前 34 扇区（17KB）够 EFI PART 表
                DaStorage daStorage = _deviceStorage == StorageType.Emmc ? DaStorage.Emmc : DaStorage.Ufs;
                uint partType = daStorage == DaStorage.Emmc ? (uint)EmmcPartitionType.User : (uint)UfsPartitionType.User;
                byte[]? gptBuf = null;
                await Task.Run(() =>
                {
                    if (session.Xflash!.ReadData(0, 34 * 512UL, daStorage, partType, out byte[] data, out string? err))
                    {
                        gptBuf = data;
                    }
                    else
                    {
                        Log("[MTK] 读取 GPT 失败：" + err);
                    }
                });
                if (gptBuf is null) { Log("[MTK] 请确认存储类型选对（自动探测未能判定时去「存储」里手动选一项）"); return; }

                int ss = GptParser.SniffSectorSize(gptBuf);
                if (ss == 0) { Log("头里没找到 “EFI PART” 签名"); return; }
                var entries = GptParser.ParseGpt(gptBuf, ss);
                Log($"GPT 解析完成：{entries.Count} 个分区（扇区 {ss}）");
                foreach (var e in entries.Take(12))
                    Log($"  · {e.Name,-16} LBA {e.FirstLba}-{e.LastLba}  size {FormatSize((long)e.SizeBytes)}");
            }
            finally { SetBusy(false, "就绪"); }
        }

        private List<Row> SelectedFlashRows()
        {
            IEnumerable<Row> rows = _rows.Where(r => r.Enabled);
            bool protectedChecked = _protectCheck.IsChecked == true;
            if (protectedChecked)
            {
                rows = rows.Where(r =>
                {
                    string ot = r.Part.OperationType.ToUpperInvariant();
                    bool isProtected = ot.Contains("BINREGION") || ot.Contains("PROTECTED")
                        || (_scatter?.ProtectedParts.Contains(r.Part.Name, StringComparer.OrdinalIgnoreCase) == true);
                    if (isProtected) Log($"  保护分区 {r.Part.Name} 已跳过（勾选「保护 BINREGION」可打开覆盖）");
                    return !isProtected;
                });
            }
            return rows.ToList();
        }

        private async Task FlashSelectedAsync()
        {
            string daPath = _daBox.Text?.Trim() ?? "";
            if (daPath.Length == 0) { Log("请选择 DA 文件"); return; }
            if (_scatter is null) { Log("请选择 scatter 文件"); return; }

            List<Row> targets = SelectedFlashRows()
                .Where(r => File.Exists(r.Part.AbsoluteFilePath))
                .ToList();
            if (targets.Count == 0) { Log("没有可刷入的分区（镜像缺失或全被保护勾选）"); return; }

            string dir = Path.GetDirectoryName(_scatterBox.Text) ?? "";
            string summary = $"将向设备写入 {targets.Count} 个分区：\n" + string.Join("\n", targets.Select(t => $"  • {t.Part.Name} ← {Path.GetFileName(t.Part.AbsoluteFilePath)}"));
            if (!await ConfirmAsync("确认刷入", summary, "开始"))
            {
                Log("已取消：刷入");
                return;
            }
            if (!await RequireLicenseAsync($"MTK 刷入 {targets.Count} 个分区")) return;

            _cts?.Cancel();
            _cts = new CancellationTokenSource();

            MtkDeviceSession? session = await EnsureSessionAsync();
            if (session?.Xflash is null) { Log("连接失败，终止刷入"); return; }

            // 预备份（可选）：刷写前把目标分区先读一份到桌面
            if (SettingsStore.GetPreFlashBackup())
            {
                SetBusy(true, "预备份中…");
                string preDir = System.IO.Path.Combine(
                    Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                    "KunBackups-" + DateTimeOffset.Now.ToString("yyyyMMdd-HHmmss"));
                System.IO.Directory.CreateDirectory(preDir);
                Log($"[预备份] 开始（目录：{preDir}）…");
                foreach (Row row in targets)
                {
                    if (_cts.IsCancellationRequested) { Log("[MTK] 已取消：预备份"); return; }

                    DaTarget target;
                    if (!MtkTargetMap.RegionToTarget(row.Part.Region, row.Part.Storage, out DaTarget t))
                        target = new DaTarget { Storage = row.Part.Storage == StorageType.Emmc ? DaStorage.Emmc : DaStorage.Ufs,
                                                  PartType = row.Part.Storage == StorageType.Emmc ? (uint)EmmcPartitionType.User : (uint)UfsPartitionType.User,
                                                  Label = "STORAGE-USER" };
                    else target = t;

                    _progressText.Text = $"预备份 {row.Part.Name}…";
                    byte[] backed = Array.Empty<byte>();
                    string? readError = null;
                    bool ok = await Task.Run(() =>
                    {
                        bool success = session!.Xflash!.ReadData(row.Part.StartAddress, row.Part.Size, target.Storage, target.PartType, out byte[] payload, out string? err);
                        backed = payload;
                        readError = err;
                        return success;
                    });
                    if (!ok)
                    {
                        Log($"[预备份] 读取 {row.Part.Name} 失败（{readError}）—— 终止刷入");
                        return;
                    }
                    string dest = System.IO.Path.Combine(preDir, row.Part.Name + ".img");
                    await System.IO.File.WriteAllBytesAsync(dest, backed);
                    Log($"[预备份] {row.Part.Name} → 已保存（{backed.Length:N0} 字节）");
                }
            }

            SetBusy(true, $"刷入 {targets.Count} 个分区…");
            try
            {
                int index = 0;
                foreach (Row row in targets)
                {
                    index++;
                    if (_cts.IsCancellationRequested) { Log("[MTK] 已停止（剩余未刷）"); break; }

                    string imgPath = Path.GetFullPath(row.Part.AbsoluteFilePath);
                    if (!File.Exists(imgPath)) { Log($"  跳过 {row.Part.Name}：找不到 {imgPath}"); continue; }

                    // 片内 pad 到 512 的整数倍（对齐 Qt 的 *源缓冲补零*）
                    byte[] imageBytes = await File.ReadAllBytesAsync(imgPath);
                    if (imageBytes.Length % 512 != 0)
                    {
                        byte[] padded = new byte[(((long)imageBytes.Length + 511) / 512) * 512];
                        Array.Copy(imageBytes, padded, imageBytes.Length);
                        imageBytes = padded;
                        Log($"  镜像 {Path.GetFileName(imgPath)} 补零到 {FormatSize(imageBytes.Length)}");
                    }

                    _progressText.Text = $"写入 {row.Part.Name}…";
                    if (row.StatusRef is not null) row.StatusRef.Text = "写入中";
                    Log($"$ WRITE_DATA {row.Part.Name}（{FormatSize(imageBytes.Length)}）→ 0x{row.Part.StartAddress:X}，区域 {row.Part.Region}");

                    DaTarget target;
                    if (!MtkTargetMap.RegionToTarget(row.Part.Region, row.Part.Storage, out DaTarget t))
                    {
                        // LUN 类 region 认不出来 → 退回 scatter 顶层 storage + LUN0 user
                        DaStorage fallbackStorage = row.Part.Storage switch
                        {
                            StorageType.Ufs => DaStorage.Ufs,
                            StorageType.Emmc => DaStorage.Emmc,
                            _ => DaStorage.Ufs,
                        };
                        target = new DaTarget
                        {
                            Storage = fallbackStorage,
                            PartType = fallbackStorage == DaStorage.Ufs ? (uint)UfsPartitionType.User : (uint)EmmcPartitionType.User,
                            Label = "STORAGE-USER",
                        };
                        Log($"  region '{row.Part.Region}' 无法解析，回退 {target.Label}");
                    }
                    else target = t;

                    using var ms = new MemoryStream(imageBytes, writable: false);
                    string? writeError = null;
                    bool ok = await Task.Run(() =>
                    {
                        return session.Xflash!.WriteFromDevice(row.Part.StartAddress, (ulong)imageBytes.Length,
                            target.Storage, target.PartType, ms, out writeError);
                    });

                    if (!ok)
                    {
                        if (row.StatusRef is not null) row.StatusRef.Text = "失败";
                        Log($"  {row.Part.Name} 写入失败：{writeError}");
                        return;   // 失败即停（同 Qt）
                    }
                    if (row.StatusRef is not null) row.StatusRef.Text = "已写入";
                    Log($"  {row.Part.Name} OK");
                    SetProgress(index * 100 / targets.Count);
                }

                // 写入后回读逐字节校验（可选）
                if (_verifyCheck.IsChecked == true)
                {
                    Log("[MTK] 开始写入后回读逐字节校验…");
                    for (int i = 0; i < targets.Count; i++)
                    {
                        Row row = targets[i];
                        string imgPath = Path.GetFullPath(row.Part.AbsoluteFilePath);
                        if (!File.Exists(imgPath)) continue;

                        byte[] expected = await File.ReadAllBytesAsync(imgPath);
                        byte[] padded = expected.Length % 512 == 0 ? expected
                            : expected.Concat(new byte[(((long)expected.Length + 511) / 512) * 512 - expected.Length]).ToArray();

                        DaTarget target;
                        if (!MtkTargetMap.RegionToTarget(row.Part.Region, row.Part.Storage, out DaTarget t))
                            target = new DaTarget { Storage = DaStorage.Ufs, PartType = (uint)UfsPartitionType.User, Label = "UFS-LU0" };
                        else target = t;

                        byte[] readback = Array.Empty<byte>();
                        bool ok = await Task.Run(() =>
                            session.Xflash!.ReadData(row.Part.StartAddress, (ulong)padded.Length, target.Storage, target.PartType, out readback, out _));
                        if (!ok) { Log($"  回读 {row.Part.Name} 失败"); continue; }
                        bool equal = readback.AsSpan().SequenceEqual(padded);
                        Log(equal ? $"  {row.Part.Name} 校验一致 ✓" : $"  {row.Part.Name} 回读不一致 ✗");
                        if (!equal) break;
                    }
                }

                Log("[MTK] 刷入流程结束");
                FlashHistory.Append("mtk", $"刷入 {targets.Count} 个分区：{string.Join(",", targets.Select(t => t.Part.Name))}", "ok");
            }
            finally { SetBusy(false, "就绪"); }
        }

        private async Task EraseSelectedAsync()
        {
            if (_scatter is null) { Log("请先解析 scatter"); return; }
            if (!_scatter.Partitions.Any(p => p.IsDownload)) { Log("scatter 里没有可擦除的分区"); return; }

            List<Row> targets = _rows.Where(r => r.Enabled).ToList();
            if (targets.Count == 0) { Log("未勾选任何分区"); return; }

            string names = string.Join(", ", targets.Select(t => t.Part.Name));
            if (!await ConfirmAsync("确认擦除",
                $"即将擦除 {targets.Count} 个分区：{names}\n\n擦除会把分区内容清零，**没有镜像可以回滚**。确定继续？", "擦除"))
                return;
            if (!await RequireLicenseAsync($"MTK 擦除 {targets.Count} 个分区")) return;

            _cts?.Cancel();
            _cts = new CancellationTokenSource();

            MtkDeviceSession? session = await EnsureSessionAsync();
            if (session?.Xflash is null) { Log("连接失败，终止擦除"); return; }

            SetBusy(true, $"擦除 {targets.Count} 个分区…");
            try
            {
                foreach (Row row in targets)
                {
                    if (_cts.IsCancellationRequested) break;

                    DaTarget target;
                    if (!MtkTargetMap.RegionToTarget(row.Part.Region, row.Part.Storage, out DaTarget t))
                        target = new DaTarget { Storage = DaStorage.Ufs, PartType = (uint)UfsPartitionType.User, Label = "UFS-LU0" };
                    else target = t;

                    Log($"$ FORMAT {row.Part.Name}（0x{row.Part.StartAddress:X}，{FormatSize((long)row.Part.Size)}）→ {target.Label}");
                    bool ok = await Task.Run(() =>
                        session.Xflash!.Format(row.Part.StartAddress, row.Part.Size, target.Storage, target.PartType, out string? err));
                    if (row.StatusRef is not null) row.StatusRef.Text = ok ? "已擦除" : "失败";
                    Log(ok ? $"  {row.Part.Name} OK" : $"  {row.Part.Name} 失败");
                    if (!ok) return;
                }
                Log("[MTK] 擦除流程结束");
            }
            finally { SetBusy(false, "就绪"); }
        }

        private async Task PickDaAsync()
        {
            var picker = new Windows.Storage.Pickers.FileOpenPicker();
            picker.FileTypeFilter.Add(".bin");
            picker.FileTypeFilter.Add("*");
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            WinRT.Interop.InitializeWithWindow.Initialize(picker,
                WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var file = await picker.PickSingleFileAsync();
            if (file is null) return;
            if (!DaFile.LooksLikeDaFile(file.Path, out string? lookError))
            {
                Log("[MTK] 警告：" + lookError);
                Log("[MTK] 仍然填入，但 DA 解析很可能失败");
            }
            _daBox.Text = file.Path;
            Log($"选择 DA：{System.IO.Path.GetFileName(file.Path)}");
        }

        private void SetProgress(int percent) => _progressText.Text = $"进度 {Math.Clamp(percent, 0, 100)}%";

        private static string FormatSize(long bytes)
        {
            if (bytes < 1024) return bytes + " B";
            if (bytes < 1024 * 1024) return $"{bytes / 1024.0:0.0} KB";
            if (bytes < 1024L * 1024 * 1024) return $"{bytes / 1024.0 / 1024.0:0.0} MB";
            return $"{bytes / 1024.0 / 1024.0 / 1024.0:0.00} GB";
        }
    }

    private readonly Tool _tool = new();
    public MtkFlashPage() { Content = _tool.RootGrid; }
}
