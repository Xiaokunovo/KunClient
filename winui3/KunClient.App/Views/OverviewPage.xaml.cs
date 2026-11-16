using System.Linq;
using System.Threading.Tasks;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using KunClient.WinUI.Engine;

namespace KunClient.WinUI.Views;

/// <summary>
/// 概览（设备主页）—— 真实化：ADB / FASTBOOT 实时探测、刷机记录（本地）、订阅状态（本地缓存）、
/// 快捷入口直接跳对应页。Qualcomm 9008 需到 EDL 页连接.
/// </summary>
public sealed partial class OverviewPage : Page
{
    private readonly Adb _adb = new();
    private readonly Fastboot _fastboot = new();

    public OverviewPage()
    {
        InitializeComponent();
        RefreshHistory();
        RefreshSub();
        // 自检时 2-4 秒内关窗：子进程探测+关窗在这台机器上会撞出 0xc000027b，
        // 所以不再自动探测；由页上的「刷新检测」按钮触发。

    }

    private void QuickAction_Click(object sender, RoutedEventArgs e)
    {
        if (sender is Button { Tag: string key } && key.Length > 0)
            NavigateTo(key);
    }

    private static void NavigateTo(string key)
    {
        if (Application.Current is KunClient.WinUI.App app &&
            app.CurrentWindow is KunClient.WinUI.MainWindow main)
        {
            main.NavigateKey(key);
        }
    }

    // ── 刷机记录（本地 flash-history.json）─────────────────────────
    private void RefreshHistory()
    {
        var list = FlashHistory.LoadAll();
        HistoryValue.Text = list.Count.ToString();
        if (list.Count == 0)
        {
            HistoryLast.Text = "尚无刷机记录";
            return;
        }
        FlashHistoryEntry e = list[0];
        string result = e.Result switch
        {
            "ok" => "成功",
            "fail" => "失败",
            _ => e.Result,
        };
        string summary = e.Summary.Length > 40 ? e.Summary[..40] + "…" : e.Summary;
        HistoryLast.Text = $"最近：{e.Tool} · {result} · {summary}";
    }

    // ── 订阅状态（本地缓存；不出网络）────────────────────────────
    private void RefreshSub()
    {
        var auth = CliBridge.ReadAuth();
        if (auth.Licensed)
        {
            SubValue.Text = "已授权";
            SubDetail.Text = string.IsNullOrEmpty(auth.VipExpireAt) ? "长期有效" : $"到期：{auth.VipExpireAt}";
            return;
        }
        if (auth.LoggedIn)
        {
            SubValue.Text = "未订阅";
            SubDetail.Text = "已登录，基础功能可用 · 去「订阅」解锁全部刷机能力";
            return;
        }
        SubValue.Text = "未登录";
        SubDetail.Text = "去「订阅」页登录可解锁全部功能";
    }

    // ── ADB / FASTBOOT 实时探测（Qt 设备主页口径：型号/安卓/补丁/电池/存储/Root）───────
    //   不用 ConfigureAwait(false)：await 回到 UI 上下文，SetChip 写 UI 才安全
    //   后台线程只拿数据，控件写回 UI 线程（这里全程在 UI 上下文）
    private async Task RefreshDevicesAsync()
    {
        try
        {
            List<AdbDevice> adbDevices = await _adb.ListDevicesAsync();
            SetChip(AdbChip, adbDevices.Count == 0
                ? "ADB · 未检测到设备"
                : adbDevices.Count == 1
                    ? $"ADB · 已连接（{adbDevices[0].Serial}）"
                    : $"ADB · 检测到 {adbDevices.Count} 台设备",
                adbDevices.Count > 0);
            if (adbDevices.Count > 0) await ProbeAdbInfoAsync(adbDevices[0]);
            else SetDeviceInfoEmpty("未连接设备");
        }
        catch { SetChip(AdbChip, "ADB · 检测失败（见命令行）", false); }

        try
        {
            List<FastbootDevice> fbDevices = await _fastboot.ListDevicesAsync();
            SetChip(FastbootChip, fbDevices.Count == 0
                ? "FASTBOOT · 未检测到设备"
                : fbDevices.Count == 1
                    ? $"FASTBOOT · 已连接（{fbDevices[0].Serial}）"
                    : $"FASTBOOT · 检测到 {fbDevices.Count} 台设备",
                fbDevices.Count > 0);
        }
        catch { SetChip(FastbootChip, "FASTBOOT · 检测失败（见命令行）", false); }
    }

    private async Task ProbeAdbInfoAsync(AdbDevice device)
    {
        // 型号 / 品牌 / 安卓版本 / 安全补丁（getprop 全量 15s）
        try
        {
            var snap = await _adb.DeviceSnapshotAsync();
            string brand = Value(snap, "ro.product.manufacturer", string.Empty);
            string model = Value(snap, "ro.product.model", "—");
            DeviceModel.Text = string.IsNullOrWhiteSpace(device.Model) || device.Model == "-"
                ? model
                : device.Model;
            DeviceSerial.Text = string.IsNullOrEmpty(device.Serial) ? "—" : device.Serial;
            BrandValue.Text = string.IsNullOrWhiteSpace(brand) ? model : (brand + " " + model).Trim();
            string android = Value(snap, "ro.build.version.release", "—");
            AndroidValue.Text = android == "—" ? "—" : "Android " + android;
            SecurityValue.Text = Value(snap, "ro.build.version.security_patch", "—");
        }
        catch { SetDeviceInfoEmpty("ADB 读取失败"); }

        // 电池（dumpsys battery，失败不阻断其它信息）
        try
        {
            string batt = (await _adb.ShellAsync("dumpsys battery", TimeSpan.FromSeconds(6))).Text;
            int idx = batt.IndexOf("level:", StringComparison.OrdinalIgnoreCase);
            if (idx >= 0)
            {
                string rest = batt[(idx + 6)..].TrimStart();   // 输出里 level: 后还有一个空格
                string digits = "";
                foreach (char c in rest) { if (char.IsDigit(c)) digits += c; else break; }
                BatteryValue.Text = digits.Length > 0 ? digits + "%" : "—";
            }
            else BatteryValue.Text = "—";
        }
        catch { BatteryValue.Text = "—"; }

        // 存储（df /data）
        try
        {
            string df = (await _adb.ShellAsync("df /data", TimeSpan.FromSeconds(6))).Text;
            string? dataLine = df.Split('\n').FirstOrDefault(l => l.Contains("/data", StringComparison.Ordinal));
            StorageValue.Text = "—";
            if (!string.IsNullOrEmpty(dataLine))
            {
                string[] parts = dataLine.Split(new[] { ' ' }, StringSplitOptions.RemoveEmptyEntries);
                if (parts.Length >= 4 && long.TryParse(parts[1], out long total) &&
                    long.TryParse(parts[3], out long avail) && total > 0)
                {
                    long free = avail * 100 / total;
                    StorageValue.Text = $"可用 {free}%";
                }
            }
        }
        catch { StorageValue.Text = "—"; }

        // Root（adb shell su -c id；失败不阻断）
        try
        {
            var (su, _) = await _adb.CheckRootAsync();
            RootValue.Text = su ? "已授权" : "未授权";
        }
        catch { RootValue.Text = "—"; }
    }

    private static string Value(IReadOnlyDictionary<string, string> snap, string key, string fallback)
        => snap.TryGetValue(key, out string? v) && !string.IsNullOrWhiteSpace(v) ? v : fallback;

    private void SetDeviceInfoEmpty(string why)
    {
        AndroidValue.Text = SecurityValue.Text = BatteryValue.Text = StorageValue.Text = RootValue.Text = BrandValue.Text = "—";
        DeviceModel.Text = why;
        DeviceSerial.Text = "—";
    }

    private async void RefreshDevicesButton_Click(object sender, RoutedEventArgs e)
    {
        RefreshDevicesButton.IsEnabled = false;
        try { await RefreshDevicesAsync(); }
        finally { RefreshDevicesButton.IsEnabled = true; }
    }

    // ── 快捷指令（一键发送 / 一键复制）──────────────────────────
    private void CopyCommand_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not Button { Tag: string cmd } || cmd.Length == 0) return;
        var pkg = new Windows.ApplicationModel.DataTransfer.DataPackage();
        pkg.SetText(cmd);
        Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(pkg);
        Notify($"已复制：{cmd}");
    }

    private async void RunDeviceCommand_Click(object sender, RoutedEventArgs e)
    {
        if (sender is not Button button || button.Tag is not string tag) return;
        int sep = tag.IndexOf(':');
        if (sep < 0) return;
        string tool = tag[..sep];
        string mode = tag[(sep + 1)..];

        // edl 类指令会中断当前连接：先确认
        bool needsConfirm = mode == "edl" || mode == "oem-edl";
        string display = tool == "adb"
            ? "adb reboot" + (mode.Length > 0 ? " " + mode : "")
            : mode == "oem-edl"
                ? "fastboot oem edl"
                : "fastboot reboot" + (mode.Length > 0 ? " " + mode : "");

        if (needsConfirm)
        {
            var dlg = new ContentDialog
            {
                Title = "确认指令",
                Content = $"将执行：{display}\n\n设备会断开 ADB / Fastboot 连接并进入 9008。",
                PrimaryButtonText = "执行",
                CloseButtonText = "取消",
                DefaultButton = ContentDialogButton.Close,
                XamlRoot = this.XamlRoot,
            };
            if (await dlg.ShowAsync() != ContentDialogResult.Primary) return;
        }

        button.IsEnabled = false;
        try
        {
            bool ok;
            if (tool == "adb")
            {
                ok = await _adb.RebootAsync(mode);
            }
            else
            {
                ok = mode == "oem-edl"
                    ? (await _fastboot.RawAsync(new[] { "oem", "edl" }, TimeSpan.FromSeconds(10))).Ok
                    : (await _fastboot.RebootAsync(mode)).Ok;
            }
            Notify(ok ? $"已发送：{display}" : $"发送失败：{display}（设备未响应或不支持该指令）", !ok);
        }
        catch (Exception ex)
        {
            Notify($"{display}：{ex.Message}", isError: true);
        }
        finally { button.IsEnabled = true; }
    }

    private static void Notify(string message, bool isError = false)
    {
        if (Application.Current is KunClient.WinUI.App { CurrentWindow: KunClient.WinUI.MainWindow main })
            main.ShowToast(message, isError);
    }
    private void SetChip(TextBlock chip, string text, bool connected)
    {
        chip.Text = text;
        chip.Foreground = (Brush)(connected
            ? UiTheme.Res["AccentBrush"]
            : UiTheme.Res["TextFaintBrush"]);
    }
}
