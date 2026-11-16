using System.Buffers.Binary;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using KunClient.WinUI.Engine;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Input;

namespace KunClient.WinUI.Views;

public sealed partial class FastbootPage : Page
{
    /// <summary>分区行（与 Qt 版 7 行对齐：boot/init_boot/vendor_boot/dtbo/recovery/system/custom）。</summary>
    private sealed class PartitionRow
    {
        public string Key { get; init; } = "";
        public string Name { get; set; } = "";
        public string Size { get; set; } = "-";
        public string ImagePath { get; set; } = "";
        public bool Selected { get; set; }

        public CheckBox? CheckBoxRef { get; set; }
        public TextBox? NameBoxRef { get; set; }   // custom 行可编辑
        public TextBlock? SizeRef { get; set; }
        public TextBlock? ImageRef { get; set; }
        public TextBlock? StatusRef { get; set; }
    }

    private readonly List<PartitionRow> _rows = new();
    private readonly Fastboot _fastboot = new();
    private bool _busy;
    private bool _connected;

    public FastbootPage()
    {
        InitializeComponent();
        BuildRows();
        Log("FASTBOOT 页就绪（fastboot.exe 真实调用；等待设备）");

        _fastboot.OnLine += line => DispatcherQueue.TryEnqueue(() => Log(line));
    }

    // ════════════════════════ 分区表行（与 Qt 7 行对齐） ══════════════════
    private void BuildRows()
    {
        TablePanel.Children.Clear();
        _rows.Clear();

        (string Key, string Name)[] defs =
        {
            ("boot", "boot"),
            ("init_boot", "init_boot"),
            ("vendor_boot", "vendor_boot"),
            ("dtbo", "dtbo"),
            ("recovery", "recovery"),
            ("system", "system"),
            ("custom", "自定义分区"),
        };

        foreach (var (key, name) in defs)
        {
            var row = new PartitionRow { Key = key, Name = name };
            _rows.Add(row);
            AddRowUi(row);
        }
    }

    private void AddRowUi(PartitionRow row)
    {
        var grid = new Grid { Padding = new Thickness(4, 5, 4, 5) };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(36) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(130, GridUnitType.Pixel) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(110) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(90) });

        var check = new CheckBox
        {
            Tag = row,
            VerticalAlignment = VerticalAlignment.Center,
        };
        check.Click += RowCheck_Click;
        row.CheckBoxRef = check;

        // 分区名：custom 行可编辑，其余静态
        if (row.Key == "custom")
        {
            var nameBox = new TextBox { Text = row.Name, FontSize = 12 };
            nameBox.TextChanged += (_, _) => row.Name = nameBox.Text.Trim();
            row.NameBoxRef = nameBox;
        }

        TextBlock Cell(int col, string text, bool faint = false)
        {
            var tb = new TextBlock
            {
                Text = text,
                FontSize = 12,
                VerticalAlignment = VerticalAlignment.Center,
                Foreground = (Brush)UiTheme.Res[faint ? "TextFaintBrush" : "TextPrimaryBrush"],
            };
            Grid.SetColumn(tb, col);
            return tb;
        }

        Grid.SetColumn(check, 0);
        grid.Children.Add(check);
        if (row.NameBoxRef is not null) { Grid.SetColumn(row.NameBoxRef, 1); grid.Children.Add(row.NameBoxRef); }
        else grid.Children.Add(Cell(1, row.Name));

        var size = Cell(2, row.Size, faint: true);
        row.SizeRef = size;
        grid.Children.Add(size);

        var image = Cell(3, row.ImagePath.Length == 0 ? "双击选择镜像文件…" : Path.GetFileName(row.ImagePath), faint: true);
        image.PointerPressed += (_, e) =>
        {
            if (e.GetCurrentPoint(this).PointerDeviceType != Microsoft.UI.Input.PointerDeviceType.Mouse) return;
            _ = PickImageForRowAsync(row);
        };
        image.DoubleTapped += (_, _) => _ = PickImageForRowAsync(row);
        row.ImageRef = image;
        grid.Children.Add(image);

        var status = Cell(4, "就绪", faint: true);
        row.StatusRef = status;
        grid.Children.Add(status);

        TablePanel.Children.Add(grid);
    }

    private void RowCheck_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not CheckBox cb || cb.Tag is not PartitionRow row) return;
        row.Selected = cb.IsChecked == true;
        UpdateState();
    }

    private static string FormatSize(long? bytes)
    {
        if (bytes is null) return "-";
        long b = bytes.Value;
        if (b < 1024) return b + " B";
        if (b < 1024 * 1024) return $"{b / 1024.0:0.0} KB";
        if (b < 1024L * 1024 * 1024) return $"{b / 1024.0 / 1024.0:0.0} MB";
        return $"{b / 1024.0 / 1024.0 / 1024.0:0.00} GB";
    }

    private void UpdateState()
    {
        StageText.Text = _connected ? "已连接" : "未连接";
    }

    // ════════════════════ 设备检测 / getvar ════════════════════
    private async void RefreshButton_Click(object sender, RoutedEventArgs e) => await RefreshDeviceAsync();

    private async Task RefreshDeviceAsync()
    {
        if (_busy) return;
        SetBusy(true, "检测设备…");
        Log("fastboot devices…");
        try
        {
            var devices = await _fastboot.ListDevicesAsync();
            if (devices.Count == 0)
            {
                _connected = false;
                SetDeviceInfo("-", "-", "-", "-", "-", "未连接");
                Log("fastboot: 未检测到设备（进 Bootloader/Fastboot 再刷新）");
                StageText.Text = "未连接";
                UiNotify("未检测到 fastboot 设备（进 Bootloader/Fastboot 后重试）", true);
                return;
            }

            var d = devices[0];
            _connected = true;
            Log($"fastboot devices: {d.Serial}");
            // 读 getvar all（total 输出约 100 行；逐行解析 key:value 与 partition-size）
            InfoSerial.Text = d.Serial;
            InfoState.Text = "connected";
            StageText.Text = "已连接";
            await ReadGetvarAllAsync();
        }
        finally { SetBusy(false, "就绪"); }
    }

    private async Task ReadGetvarAllAsync()
    {
        if (!_connected) { Log("fastboot 未连接"); return; }
        Log("fastboot getvar all…");
        ProcessResult r = await _fastboot.RawAsync(new[] { "getvar", "all" }, TimeSpan.FromSeconds(20));
        string text = r.Text;

        // key:value 平铺解析（含 `(bootloader) key: value` 前缀）
        var map = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        foreach (string rawLine in text.Split('\n'))
        {
            string line = rawLine.Trim();
            if (line.StartsWith("(bootloader)", StringComparison.OrdinalIgnoreCase)) line = line.Substring(12).Trim();
            if (line.StartsWith("(", StringComparison.Ordinal) && line.EndsWith(")", StringComparison.Ordinal)
                && line.Contains(':')) { /* keep "(bootloader)" already removed; keep as-is */ }
            int idx = line.IndexOf(':');
            if (idx <= 0) continue;
            string key = line[..idx].Trim().ToLowerInvariant();
            string val = line[(idx + 1)..].Trim();
            if (key.Length == 0) continue;
            map[key] = val;
        }

        // 设备读数（与 Qt 显示的字段对齐）
        InfoProduct.Text = Get(map, "product", Get(map, "variant", "-"));
        InfoSecure.Text = Get(map, "secure", Get(map, "is-secure", Get(map, "secureboot", "-")));
        InfoUnlocked.Text = Get(map, "unlocked", Get(map, "is-unlocked", "-"));
        InfoSlot.Text = Get(map, "current-slot", Get(map, "slot-count", "-"));
        Log($"getvar all 读取完成：{map.Count} 个键");
    }

    private static string Get(Dictionary<string, string> map, string key, string fallback)
        => map.TryGetValue(key, out string? v) && v.Length > 0 ? v : fallback;

    private void SetDeviceInfo(string serial, string product, string unlocked, string slot, string secure, string state)
    {
        InfoSerial.Text = serial; InfoProduct.Text = product; InfoUnlocked.Text = unlocked;
        InfoSlot.Text = slot; InfoSecure.Text = secure; InfoState.Text = state;
    }

    // ════════════════════ 分区大小（getvar partition-size:<name>） ════════════
    private async void ReadTableButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy || !_connected) return;
        SetBusy(true, "读取分区大小…");
        Log("fastboot getvar partition-size:* …");
        try
        {
            foreach (var row in _rows)
            {
                if (row.Key == "custom") continue;
                ProcessResult r = await _fastboot.RawAsync(new[] { "getvar", "partition-size:" + row.Key }, TimeSpan.FromSeconds(8));
                string text = r.Text;
                Match m = Regex.Match(text, @"(?:partition-size:|\()\s*" + Regex.Escape(row.Key) + @"[^:]*:\s*(0x[0-9a-fA-F]+|\d+)", RegexOptions.IgnoreCase);
                if (m.Success)
                {
                    string token = m.Groups[1].Value;
                    long bytes = token.StartsWith("0x", StringComparison.OrdinalIgnoreCase)
                        ? Convert.ToInt64(token[2..], 16) : long.Parse(token);
                    row.Size = FormatSize(bytes);
                    if (row.SizeRef is not null) row.SizeRef.Text = row.Size;
                }
                else { row.Size = "?"; if (row.SizeRef is not null) row.SizeRef.Text = "?"; }
            }
            Log("分区表读取完成");
        }
        finally { SetBusy(false, "就绪"); }
    }

    // ════════════════════ 镜像选取 / 自动匹配 ════════════════════
    private async Task PickImageForRowAsync(PartitionRow row)
    {
        var picker = new Windows.Storage.Pickers.FileOpenPicker();
        picker.FileTypeFilter.Add(".img");
        picker.FileTypeFilter.Add(".bin");
        picker.FileTypeFilter.Add(".mbn");
        picker.FileTypeFilter.Add(".zip");
        picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
        WinRT.Interop.InitializeWithWindow.Initialize(
            picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
        var file = await picker.PickSingleFileAsync();
        if (file is null) return;
        row.ImagePath = file.Path;
        if (row.ImageRef is not null) row.ImageRef.Text = Path.GetFileName(file.Path);
        Log($"[fastboot] 选择 {row.Key} 镜像: {Path.GetFileName(file.Path)}");
    }

    private async void RomDirButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        var picker = new Windows.Storage.Pickers.FolderPicker();
        picker.FileTypeFilter.Add("*");
        picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
        WinRT.Interop.InitializeWithWindow.Initialize(
            picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
        var folder = await picker.PickSingleFolderAsync();
        if (folder is not null) RomDirBox.Text = folder.Path;
    }

    private async void RomMatchButton_Click(object sender, RoutedEventArgs e)
    {
        string dir = RomDirBox.Text?.Trim() ?? "";
        if (dir.Length == 0 || !Directory.Exists(dir)) { Log("请先选择固件目录"); return; }
        if (_busy) return;

        SetBusy(true, "匹配镜像…");
        try
        {
            int matched = 0;
            foreach (var row in _rows)
            {
                if (row.Key == "custom") continue;
                string? hit = null;
                foreach (string ext in new[] { ".img", ".bin", ".mbn" })
                {
                    string candidate = Path.Combine(dir, row.Key + ext);
                    if (File.Exists(candidate)) { hit = candidate; break; }
                }
                row.ImagePath = hit ?? "";
                if (row.ImageRef is not null)
                    row.ImageRef.Text = hit is null ? "（未匹配）" : Path.GetFileName(hit);
                if (hit is not null) matched++;
                else Log($"  目录里没有 {row.Key}.img / .bin，跳过");
            }
            Log($"[fastboot] 已匹配 {matched} 个分区镜像（目录 {Path.GetFileName(dir)}）");
        }
        finally { SetBusy(false, "就绪"); }
    }

    // ════════════════════ 刷入 / 擦除 / 常用命令 ════════════════════
    private async void FlashButton_Click(object sender, RoutedEventArgs e) => await FlashSelectedAsync();

    private async Task FlashSelectedAsync()
    {
        if (_busy) return;
        if (!_connected) { Log("请先连接 fastboot 设备"); UiNotify("请先连接 fastboot 设备", true); return; }

        var targets = _rows.Where(r => r.Selected).ToList();
        if (targets.Count == 0) { Log("未勾选任何分区"); UiNotify("请先勾选要刷写的分区", true); return; }
        foreach (var row in targets)
        {
            if (string.IsNullOrEmpty(row.ImagePath) || !File.Exists(row.ImagePath))
            {
                Log($"[fastboot] 分区 {row.Key} 没有镜像文件，请先选择");
                return;
            }
        }

        // 明确二次确认（这是破坏性操作）
        var dlg = new ContentDialog
        {
            Title = $"写入 {targets.Count} 个分区",
            Content = "将向设备写入下列分区镜像：\n" + string.Join("\n", targets.Select(t => $"  • {t.Key} ← {Path.GetFileName(t.ImagePath)}")),
            PrimaryButtonText = "写入",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        var confirm = await dlg.ShowAsync();
        if (confirm != ContentDialogResult.Primary) { Log("已取消：写入分区"); return; }

        if (!await ConfirmLicensedAsync("fastboot 写分区")) return;

        SetBusy(true, "写入中…");
        try
        {
            int total = targets.Count;
            for (int i = 0; i < targets.Count; i++)
            {
                var row = targets[i];
                string partition = row.Key == "custom" ? row.Name : row.Key;
                if (string.IsNullOrWhiteSpace(partition) || partition == "自定义分区")
                {
                    Log("[fastboot] custom 分区还没填分区名，请先填上");
                    row.StatusRef!.Text = "分区名缺失";
                    continue;
                }
                StageText.Text = $"写入 {partition}…";
                Log($"$ fastboot flash {partition} {Path.GetFileName(row.ImagePath)}");
                if (row.StatusRef is not null) row.StatusRef.Text = "写入中";
                ProcessResult r = await _fastboot.FlashAsync(partition, row.ImagePath);
                if (r.Ok)
                {
                    if (row.StatusRef is not null) row.StatusRef.Text = "已写入";
                    Log($"  {partition} OK");
                    FlashHistory.Append("fastboot", $"flash {partition}", "ok");
                PetService.AddXp(3); SoundPlayer.PlayFlashSuccessIfEnabled();
                }
                else { if (row.StatusRef is not null) row.StatusRef.Text = "失败"; Log("  写入失败：" + r.Text.Trim()); FlashHistory.Append("fastboot", $"flash {partition} 失败：{r.Text.Trim()}", "fail"); UiNotify($"fastboot 写入 {partition} 失败：{r.Text.Trim()}", true); break; }
                SetTotalProgress((int)((100.0 * (i + 1)) / total));
            }
        }
        finally { SetBusy(false, "就绪"); }
    }

    private async void EraseButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!_connected) { Log("请先连接 fastboot 设备"); UiNotify("请先连接 fastboot 设备", true); return; }
        var targets = _rows.Where(r => r.Selected).ToList();
        if (targets.Count == 0) { Log("未勾选任何分区"); UiNotify("请先勾选要擦除的分区", true); return; }

        var dlg = new ContentDialog
        {
            Title = "确认擦除",
            Content = "将擦除下列分区（数据会丢失）：\n" + string.Join("\n", targets.Select(t => $"  • {t.Key}")),
            PrimaryButtonText = "擦除",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        var confirm = await dlg.ShowAsync();
        if (confirm != ContentDialogResult.Primary) { Log("已取消擦除"); return; }
        if (!await ConfirmLicensedAsync("fastboot 擦除分区")) return;

        SetBusy(true, "擦除中…");
        try
        {
            foreach (var row in targets)
            {
                string partition = row.Key == "custom" ? row.Name : row.Key;
                Log($"$ fastboot erase {partition}");
                ProcessResult r = await _fastboot.EraseAsync(partition);
                Log(r.Ok ? $"  {partition} 已擦除" : $"  擦除失败：" + r.Text.Trim());
                FlashHistory.Append("fastboot",
                    r.Ok ? $"erase {partition}" : $"erase {partition} 失败：{r.Text.Trim()}",
                    r.Ok ? "ok" : "fail");
                if (row.StatusRef is not null) row.StatusRef.Text = r.Ok ? "已擦除" : "失败";
                if (!r.Ok) UiNotify($"fastboot 擦除 {partition} 失败：{r.Text.Trim()}", true);
            }
        }
        finally { SetBusy(false, "就绪"); }
    }

    private async void RebootButton_Click(object sender, RoutedEventArgs e)
    {
        if (!_connected) { Log("请先连接 fastboot 设备"); return; }
        Log("$ fastboot reboot");
        ProcessResult r = await _fastboot.RebootAsync();
        Log(r.Ok ? "  重启命令已发送" : "  reboot 失败：" + r.Text.Trim());
    }

    private async void RebootBootloaderButton_Click(object sender, RoutedEventArgs e)
    {
        if (!_connected) { Log("请先连接 fastboot 设备"); return; }
        Log("$ fastboot reboot-bootloader");
        ProcessResult r = await _fastboot.RebootAsync("bootloader");
        Log(r.Ok ? "  已重启到 Bootloader" : "  重启失败：" + r.Text.Trim());
    }

    private async void SetActiveAButton_Click(object sender, RoutedEventArgs e)
    {
        if (!_connected) { Log("请先连接 fastboot 设备"); return; }
        var dlg = new ContentDialog
        {
            Title = "切换活动槽位",
            Content = "将活动槽位切到 a（partition slot A/B 设备适用），确认？",
            PrimaryButtonText = "执行",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        var confirm = await dlg.ShowAsync();
        if (confirm != ContentDialogResult.Primary) { Log("已取消"); return; }

        Log("$ fastboot --set-active=a");
        ProcessResult r = await _fastboot.SetActiveSlotAsync("a");
        Log(r.Ok ? "  已切到槽位 a" : "  切换失败：" + r.Text.Trim());
    }

    private async void VbmetaButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        if (!_connected) { Log("请先连接 fastboot 设备"); return; }
        string dir = RomDirBox.Text?.Trim() ?? "";
        string? vbmeta = Directory.Exists(dir)
            ? FindFirst(dir, "vbmeta.img")
            : null;
        if (vbmeta is null) { Log("请先在固件目录放 vbmeta.img"); return; }

        var dlg = new ContentDialog
        {
            Title = "禁用 verity",
            Content = "将刷入 vbmeta.img 并带参数：--disable-verity --disable-verification\n此操作会破坏签名校验，仅用于解锁机型。",
            PrimaryButtonText = "执行",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        var confirm = await dlg.ShowAsync();
        if (confirm != ContentDialogResult.Primary) { Log("已取消：禁用 verity"); return; }

        SetBusy(true, "禁用 verity…");
        Log($"$ fastboot --disable-verity --disable-verification flash vbmeta {Path.GetFileName(vbmeta)}");
        ProcessResult r = await _fastboot.RawAsync(new[] { "--disable-verity", "--disable-verification", "flash", "vbmeta", vbmeta },
            TimeSpan.FromMinutes(10));
        Log(r.Ok ? "  vbmeta 已刷入（verity 已禁用）" : $"  禁用 verity 失败：" + r.Text.Trim());
        SetBusy(false, "就绪");
    }

    private static string? FindFirst(string dir, string name)
    {
        foreach (string f in Directory.EnumerateFiles(dir, name, SearchOption.TopDirectoryOnly))
            return f;
        return null;
    }

    private async void GetvarButton_Click(object sender, RoutedEventArgs e)
    {
        if (!_connected) { Log("请先连接 fastboot 设备"); return; }
        Log("$ fastboot getvar all");
        ProcessResult r = await _fastboot.RawAsync(new[] { "getvar", "all" }, TimeSpan.FromSeconds(20));
        Log(r.Stdout.Length > 0 ? r.Stdout : r.Stderr);
    }

    private async void ConnectButton_Click(object sender, RoutedEventArgs e) => await RefreshDeviceAsync();

    // ════════════════════ 通用 ════════════════════
    // 给本页操作失败 / 设备未检测到的轻提示（Toast 由 MainWindow 持有，避免跨页引用）。
    private void UiNotify(string message, bool isError = true)
    {
        if (Application.Current is KunClient.WinUI.App app && app.CurrentWindow is KunClient.WinUI.MainWindow main)
            main.ShowToast(message, isError);
    }

    private void SetBusy(bool busy, string stage)
    {
        _busy = busy;
        StageText.Text = stage;
        RefreshButton.IsEnabled = !busy;
        RebootButton.IsEnabled = !busy;
        EraseButton.IsEnabled = !busy;
        ReadTableButton.IsEnabled = !busy;
        FlashButton.IsEnabled = !busy;
        RomMatchButton.IsEnabled = !busy;
        VbmetaButton.IsEnabled = !busy;
    }

    private static void SetTotalProgress(int percent) { }

    private async Task<bool> ConfirmLicensedAsync(string action)
    {
        var auth = CliBridge.ReadAuth();
        if (auth.LoggedIn && auth.Licensed) return true;

        var dlg = new ContentDialog
        {
            Title = "需要登录 / 订阅",
            Content = $"{action}\n\n此工具需要有效订阅（现有设备：{auth.UserName ?? "未登录"}）。",
            PrimaryButtonText = "前往订阅",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        var result = await dlg.ShowAsync();
        Log(result == ContentDialogResult.Primary ? "用户选择前往订阅页" : "已取消（未授权）");
        return false;
    }

    private void Log(string line)
    {
        var stamp = DateTime.Now.ToString("HH:mm:ss");
        LogBox.Text += $"[{stamp}] {line}\n";
        LogBox.SelectionStart = LogBox.Text.Length;
    }
}
