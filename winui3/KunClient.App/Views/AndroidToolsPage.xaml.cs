using System.IO;
using System.Linq;
using System.Text;
using System.Threading.Tasks;
using KunClient.WinUI.Engine;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;

namespace KunClient.WinUI.Views;

public sealed partial class AndroidToolsPage : Page
{
    private readonly Adb _adb = new();
    private bool _busy;
    private string _twrpPart => (TwrpPartitionCombo.SelectedItem as ComboBoxItem)?.Content as string ?? "boot";

    public AndroidToolsPage()
    {
        InitializeComponent();
        _adb.OnLine += line => Log(line);
        Log("安卓工具就绪（TWRP / Payload / 固件校验）");
    }

    // ════════════════════ TWRP 分区管理 ════════════════════
    // 命令口径对齐 Qt：dd if=/dev/block/by-name/<part> of=/sdcard/<part>.img
    private async void TwrpReadButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        string part = _twrpPart;
        string dest = System.IO.Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
            $"{part}_{DateTime.Now:yyyyMMdd_HHmmss}.img");
        if (!await ConfirmLicensedAsync("$ TWRP 读分区：" + part)) return;

        SetBusy(true, "读取中：" + part);
        Log($"$ TWRP 读分区 {part} → /sdcard/{part}.img");
        try
        {
            ProcessResult r = await _adb.RawAsync(new[]
            {
                "shell", "su", "-c", $"dd if=/dev/block/by-name/{part} of=/sdcard/{part}.img"
            }, TimeSpan.FromMinutes(10));
            if (!r.Ok) { Log("读取失败：" + r.Text.Trim()); SetBusy(false, "就绪"); return; }
            Log("dd 完成，pull 到 " + dest);

            ProcessResult pull = await _adb.RawAsync(new[]
            {
                "pull", $"/sdcard/{part}.img", dest
            }, TimeSpan.FromMinutes(10));
            Log(pull.Ok ? $"已保存：{dest}" : "pull 失败：" + pull.Text.Trim());
        }
        finally { SetBusy(false, "就绪"); }
    }

    private async void TwrpWriteButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        string part = _twrpPart;

        // 选镜像文件
        var path = await PickFileAsync("选择 " + part + ".img", new[] { ".img" });
        if (path is null) { Log("已取消：未选择镜像"); return; }

        var dlg = new ContentDialog
        {
            Title = "确认写入分区",
            Content = $"将把镜像写入设备分区 {part}（adb shell su dd）。继续？",
            PrimaryButtonText = "写入",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        if (await dlg.ShowAsync() != ContentDialogResult.Primary) { Log("已取消：写入分区"); return; }

        if (!await ConfirmLicensedAsync("$ TWRP 写分区：" + part)) return;

        SetBusy(true, "写入中：" + part);
        Log($"$ TWRP 写分区 {part} ← {System.IO.Path.GetFileName(path)}");
        try
        {
            ProcessResult push = await _adb.RawAsync(new[] { "push", path, $"/sdcard/{System.IO.Path.GetFileName(path)}" },
                TimeSpan.FromMinutes(10));
            if (!push.Ok) { Log("push 失败：" + push.Text.Trim()); SetBusy(false, "就绪"); return; }

            ProcessResult r = await _adb.RawAsync(new[]
            {
                "shell", "su", "-c",
                $"dd if=/sdcard/{System.IO.Path.GetFileName(path)} of=/dev/block/by-name/{part}"
            }, TimeSpan.FromMinutes(10));
            Log(r.Ok ? $"{part} 已写入" : "写失败：" + r.Text.Trim());
        }
        finally { SetBusy(false, "就绪"); }
    }

    private async void TwrpEraseButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        string part = _twrpPart;
        var dlg = new ContentDialog
        {
            Title = "确认擦除分区",
            Content = $"将擦除设备分区 {part}。此操作不可撤销，继续？",
            PrimaryButtonText = "擦除",
            CloseButtonText = "取消",
            XamlRoot = this.XamlRoot,
        };
        if (await dlg.ShowAsync() != ContentDialogResult.Primary) { Log("已取消：擦除分区"); return; }
        if (!await ConfirmLicensedAsync("$ TWRP 擦除分区：" + part)) return;

        SetBusy(true, "擦除中：" + part);
        Log($"$ TWRP 擦除 {part}");
        try
        {
            ProcessResult r = await _adb.RawAsync(new[]
            {
                "shell", "su", "-c", $"dd if=/dev/zero of=/dev/block/by-name/{part}"
            }, TimeSpan.FromMinutes(10));
            Log(r.Ok ? $"{part} 已擦除" : "擦除失败：" + r.Text.Trim());
        }
        finally { SetBusy(false, "就绪"); }
    }

    private async void TwrpZipButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        var path = await PickFileAsync("选择 TWRP 刷机包（.zip）", new[] { ".zip" });
        if (path is null) { Log("已取消：未选择 ZIP"); return; }
        if (!await ConfirmLicensedAsync("$ TWRP 刷入：" + System.IO.Path.GetFileName(path))) return;

        SetBusy(true, "推送中：" + System.IO.Path.GetFileName(path));
        Log($"$ TWRP 推送 {System.IO.Path.GetFileName(path)} → /sdcard/Download …");
        try
        {
            ProcessResult push = await _adb.RawAsync(new[]
            {
                "push", path, "/sdcard/Download/" + System.IO.Path.GetFileName(path),
            }, TimeSpan.FromMinutes(30));
            if (!push.Ok) { Log("push 失败：" + push.Text.Trim()); SetBusy(false, "就绪"); return; }

            Log("twrp install …");
            ProcessResult r = await _adb.RawAsync(new[]
            {
                "shell", "twrp", "install", "/sdcard/Download/" + System.IO.Path.GetFileName(path),
            }, TimeSpan.FromMinutes(30));
            Log(r.Ok ? "刷入完成" : "刷入失败：" + r.Text.Trim());
        }
        finally { SetBusy(false, "就绪"); }
    }

    // ════════════════════ Payload 转 Fastboot ════════════════════
    private async void PayloadBrowseButton_Click(object sender, RoutedEventArgs e)
    {
        var path = await PickFileAsync("选择 payload.bin", new[] { ".bin" });
        if (path is not null) PayloadBox.Text = path;
    }

    private async void PayloadConvertButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        string path = PayloadBox.Text?.Trim() ?? "";
        if (path.Length == 0 || !File.Exists(path)) { Log("请先选择 payload.bin"); return; }
        if (!await ConfirmLicensedAsync("$ Payload 转 Fastboot：" + System.IO.Path.GetFileName(path))) return;

        SetBusy(true, "转换中…");
        Log($"$ Payload 转 Fastboot: {System.IO.Path.GetFileName(path)}");
        try
        {
            string outDir = System.IO.Path.Combine(
                System.IO.Path.GetDirectoryName(path)!, "fastboot_scripts");
            Directory.CreateDirectory(outDir);

            // 先试设备端 payload_dumper
            bool? deviceOk = await PayloadConverter.TryDeviceDumpAsync(path, outDir, Log);
            if (deviceOk is true) { Log("[工具] Payload转换完成：" + outDir); return; }

            // 回落：头 4 KB 扫描生成 flash_all.sh
            if (PayloadConverter.TryHeaderFallback(path, outDir, out string? err))
            {
                string script = System.IO.Path.Combine(outDir, "flash_all.sh");
                Log("[工具] 已生成刷写脚本：" + script);
            }
            else
            {
                Log("Payload 转换失败：" + (err ?? "未知错误"));
            }
        }
        finally { SetBusy(false, "就绪"); }
    }

    // ════════════════════ 固件校验（MD5 / SHA256） ════════════════════
    private async void ChecksumBrowseButton_Click(object sender, RoutedEventArgs e)
    {
        // 文件优先；目录也接受（批量校验/生成）
        var path = await PickFileAsync("选择文件（.img / .zip / 固件包）", new[] { ".*", ".img", ".zip", ".bin", ".mbn", ".elf", ".apk" });
        if (path is not null) ChecksumPathBox.Text = path;
    }

    private ChecksumService.HashAlgo ChecksumAlgo =>
        (ChecksumAlgoCombo.SelectedItem as ComboBoxItem)?.Content as string == "MD5"
            ? ChecksumService.HashAlgo.Md5
            : ChecksumService.HashAlgo.Sha256;

    private async void ChecksumVerifyButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        string path = ChecksumPathBox.Text?.Trim() ?? "";
        if (path.Length == 0 || !File.Exists(path)) { Log("请先选择文件"); return; }

        SetBusy(true, "校验中…");
        ChecksumService.HashAlgo algo = ChecksumAlgo;   // UI 线程先取好，别在 Task.Run 里读下拉框
        Log($"$ 校验 {System.IO.Path.GetFileName(path)}（{algo}）");
        try
        {
            var (r, err) = await Task.Run(() => ChecksumService.VerifyFile(path, algo));
            if (r.Hash.Length == 0) { Log("校验失败：" + (err ?? "读取失败")); SetBusy(false, "就绪"); return; }
            ChecksumResultText.Text = $"{ChecksumService.AlgorithmName(algo).ToUpperInvariant()} = {r.Hash}";
            Log("hash: " + r.Hash);

            if (File.Exists(r.ChecksumFile))
            {
                Log((r.Ok ? "✓ 校验通过：" : "✗ 校验不匹配：") + r.ChecksumFile);
            }
            else
            {
                Log($"没有校验文件（{r.ChecksumFile}）；已算出摘要供比对。");
            }
        }
        finally { SetBusy(false, "就绪"); }
    }

    private async void ChecksumGenerateButton_Click(object sender, RoutedEventArgs e)
    {
        if (_busy) return;
        string path = ChecksumPathBox.Text?.Trim() ?? "";
        if (path.Length == 0) { Log("请先选择文件"); return; }
        if (!File.Exists(path)) { Log("文件不存在：" + path); return; }

        string file = System.IO.Path.GetFileName(path);
        SetBusy(true, "计算中：" + file);
        ChecksumService.HashAlgo algo = ChecksumAlgo;   // UI 线程先取好
        Log($"$ 生成校验文件 {ChecksumService.FileSuffix(algo)}: {file}");
        try
        {
            string hash = await Task.Run(() => ChecksumService.HashFile(path, algo, out string? err));
            if (hash.Length == 0) { Log("计算失败"); SetBusy(false, "就绪"); return; }
            string checkFile = System.IO.Path.ChangeExtension(path, ChecksumService.FileSuffix(algo));
            string content = ChecksumService.FormatLine(hash, file) + "\n";
            await File.WriteAllTextAsync(checkFile, content, new UTF8Encoding(false));
            ChecksumResultText.Text = $"{ChecksumService.AlgorithmName(algo).ToUpperInvariant()} = {hash}";
            Log("已写入：" + checkFile);
        }
        finally { SetBusy(false, "就绪"); }
    }

    // ════════════════════ 通用 ════════════════════
    private async Task<string?> PickFileAsync(string title, string[] extensions)
    {
        var app = (App)Microsoft.UI.Xaml.Application.Current;
        if (app.CurrentWindow is null) return null;

        var picker = new Windows.Storage.Pickers.FileOpenPicker();
        foreach (string ext in extensions) picker.FileTypeFilter.Add(ext.StartsWith('.') ? ext : "." + ext);
        picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
        WinRT.Interop.InitializeWithWindow.Initialize(
            picker,
            WinRT.Interop.WindowNative.GetWindowHandle(app.CurrentWindow));

        var file = await picker.PickSingleFileAsync();
        return file?.Path;
    }

    /// <summary>会员门槛：与 Qt 的 guardAndConsume 同口径——先打卡（服务端），没登录/过期就拦下。</summary>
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
        Log(result == ContentDialogResult.Primary
            ? "用户选择前往订阅页"
            : "已取消（未授权）");
        return false;
    }

    private void SetBusy(bool busy, string stage)
    {
        _busy = busy;
        BusyText.Text = stage;
        BusyBar.Visibility = busy ? Visibility.Visible : Visibility.Collapsed;
        TwrpReadButton.IsEnabled = !busy;
        TwrpWriteButton.IsEnabled = !busy;
        TwrpEraseButton.IsEnabled = !busy;
        TwrpZipButton.IsEnabled = !busy;
        PayloadBrowseButton.IsEnabled = !busy;
        PayloadConvertButton.IsEnabled = !busy;
        ChecksumBrowseButton.IsEnabled = !busy;
        ChecksumVerifyButton.IsEnabled = !busy;
        ChecksumGenerateButton.IsEnabled = !busy;
    }

    private void Log(string line)
    {
        var stamp = DateTime.Now.ToString("HH:mm:ss");
        LogBox.Text += $"[{stamp}] {line}\n";
        LogBox.SelectionStart = LogBox.Text.Length;
    }
}
