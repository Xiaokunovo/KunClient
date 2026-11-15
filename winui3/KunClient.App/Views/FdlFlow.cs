// ─────────────────────────────────────────────────────────────────────────────
//  FdlFlow —— 小米 FDL 进入 EDL 流程（Xaml ContentDialog；对齐 Qt XiaomiEdlPage + FdlAuthDialog）
//    · 检测设备 → unlocked 状态
//    · 已解锁：显示「直接 oem edl」
//    · 未解锁：读取 token blob（只读 + 复制），粘 sig（十六进制/Base64），
//      点「执行」= 临时 bin(sig) → fastboot stage → oem edl → 等 9008 出现
//    · 日志右栏；成功后关闭对话框并回调外部日志
// ─────────────────────────────────────────────────────────────────────────────
using System.Text;
using KunClient.WinUI.Engine;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KunClient.WinUI.Views;

internal sealed class FdlFlow
{
    private readonly ContentDialog _dialog;
    private readonly TextBlock _deviceState;
    private readonly TextBlock _hint;
    private readonly TextBox _blobBox;
    private readonly TextBox _sigBox;
    private readonly TextBox _logBox;
    private readonly Button _detectButton;
    private readonly Button _readBlobButton;
    private readonly Button _copyBlobButton;
    private readonly Button _runButton;
    private readonly StackPanel _blobSection;
    private readonly TextBlock _unlockedNote;

    private ProbeResultState _state = ProbeResultState.Idle;
    private bool _unlocked;

    private enum ProbeResultState { Idle, Detecting, Ready }

    private FdlFlow()
    {
        var panel = new StackPanel { Spacing = 12, MinWidth = 640 };

        panel.Children.Add(new TextBlock
        {
            Text = "设备管理器里显示 “Qualcomm HS-USB QDLoader 9008” 后，再回到 EDL 页面连接。",
            FontSize = 12,
            Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextMutedBrush"],
            TextWrapping = TextWrapping.Wrap,
        });

        _deviceState = new TextBlock { Text = "设备：未检测", FontFamily = new Microsoft.UI.Xaml.Media.FontFamily("Consolas"), FontSize = 12 };
        panel.Children.Add(_deviceState);

        _detectButton = new Button { Content = "检测 fastboot 设备", HorizontalAlignment = HorizontalAlignment.Stretch };
        _detectButton.Click += async (_, _) => await DetectAsync();
        panel.Children.Add(_detectButton);

        _unlockedNote = new TextBlock
        {
            FontSize = 12,
            TextWrapping = TextWrapping.Wrap,
            Visibility = Visibility.Collapsed,
        };
        panel.Children.Add(_unlockedNote);

        // blob section（锁机才显示）
        _blobSection = new StackPanel { Spacing = 6, Visibility = Visibility.Collapsed };
        _blobSection.Children.Add(new TextBlock { Text = "token blob（getvar token 输出；只读）", FontSize = 12, Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFaintBrush"] });
        var blobRow = new Grid { ColumnSpacing = 6 };
        blobRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        blobRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        _blobBox = new TextBox { IsReadOnly = true, PlaceholderText = "点「读取 blob」后显示（可用复制按钮取出）", TextWrapping = TextWrapping.NoWrap };
        blobRow.Children.Add(_blobBox);
        _copyBlobButton = new Button { Content = "复制", VerticalAlignment = VerticalAlignment.Center };
        _copyBlobButton.Click += (_, _) => CopyBlob();
        blobRow.Children.Add(_copyBlobButton);
        Grid.SetColumn(_copyBlobButton, 1);
        _blobSection.Children.Add(blobRow);

        _readBlobButton = new Button { Content = "读取 blob（fastboot getvar token）", HorizontalAlignment = HorizontalAlignment.Stretch };
        _readBlobButton.Click += async (_, _) => await ReadBlobAsync();
        _blobSection.Children.Add(_readBlobButton);

        _blobSection.Children.Add(new TextBlock { Text = "sig（粘贴；只粘签名，不粘 blob）", FontSize = 12, Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFaintBrush"] });
        _sigBox = new TextBox
        {
            PlaceholderText = "十六进制（0x30A3EF…）或 Base64（cX8j…）—— 从 FDL Auth / 签名工具拿到的 sig",
            AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap,
            FontFamily = new Microsoft.UI.Xaml.Media.FontFamily("Consolas"),
            FontSize = 12,
            MinHeight = 120,
        };
        _sigBox.TextChanged += (_, _) => UpdateRunState();
        _blobSection.Children.Add(_sigBox);
        panel.Children.Add(_blobSection);

        _hint = new TextBlock { FontSize = 11, TextWrapping = TextWrapping.Wrap, Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextMutedBrush"], Text = "" };
        panel.Children.Add(_hint);

        panel.Children.Add(new TextBlock { Text = "执行日志", FontSize = 12, Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["TextFaintBrush"] });
        _logBox = new TextBox
        {
            IsReadOnly = true,
            AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap,
            FontFamily = new Microsoft.UI.Xaml.Media.FontFamily("Consolas"),
            FontSize = 11,
            MinHeight = 160,
        };
        panel.Children.Add(_logBox);

        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, HorizontalAlignment = HorizontalAlignment.Right };
        _runButton = new Button
        {
            Content = "执行 FDL",
            IsEnabled = false,
            Background = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["AccentBrush"],
            Foreground = (Microsoft.UI.Xaml.Media.Brush)Application.Current.Resources["AccentTextBrush"],
        };
        _runButton.Click += async (_, _) => await RunAsync();
        var cancelButton = new Button { Content = "取消" };
        cancelButton.Click += (_, _) => _dialog.Hide();
        actions.Children.Add(_runButton);
        actions.Children.Add(cancelButton);
        panel.Children.Add(actions);

        _dialog = new ContentDialog
        {
            Title = "FDL 进入 EDL（小米）",
            Content = new ScrollViewer { MaxHeight = 560, VerticalScrollBarVisibility = ScrollBarVisibility.Auto, Content = panel },
            CloseButtonText = null,
        };
    }

    public static async Task<bool> ShowAsync(XamlRoot xamlRoot, Action<string> outerLog)
    {
        var flow = new FdlFlow();
        flow._dialog.XamlRoot = xamlRoot;
        await flow._dialog.ShowAsync();
        if (outerLog is not null) outerLog(flow._state == ProbeResultState.Ready ? "FDL 流程结束" : "FDL 对话框已关闭");
        return true;
    }

    private void Log(string line)
    {
        foreach (string part in line.Split('\n'))
            if (part.Trim().Length > 0)
                _logBox.Text += $"[{DateTime.Now:HH:mm:ss}] {part}\n";
        _logBox.SelectionStart = _logBox.Text.Length;
    }

    private async Task DetectAsync()
    {
        if (_state == ProbeResultState.Detecting) return;
        _state = ProbeResultState.Detecting;
        SetBusy(true);

        var probe = await XiaomiFdl.ProbeAsync();
        if (!probe.FastbootFound)
        {
            _deviceState.Text = "设备：未找到 fastboot 设备（fastboot devices 为空）";
            _unlockedNote.Visibility = Visibility.Collapsed;
            _blobSection.Visibility = Visibility.Collapsed;
            _hint.Text = "请把设备关机、按住音量键插 USB 进入 fastboot 后重试检测。";
            UpdateRunState();
            SetBusy(false);
            _state = ProbeResultState.Idle;
            return;
        }

        _deviceState.Text = $"设备：{probe.Serial}（fastboot）· raw getvar: {probe.RawUnlocked}";
        _unlocked = probe.Unlocked == true;

        if (_unlocked)
        {
            _unlockedNote.Text = "已解锁（unlocked）：直接 oem edl 进入 9008（无需 blob/sig）。";
            _unlockedNote.Visibility = Visibility.Visible;
            _blobSection.Visibility = Visibility.Collapsed;
            _hint.Text = "点「执行 FDL」。";
        }
        else
        {
            _unlockedNote.Text = "未解锁（或无法确认）：需要 blob + sig。先点「读取 blob」，再粘 sig。";
            _unlockedNote.Visibility = Visibility.Visible;
            _blobSection.Visibility = Visibility.Visible;
            _hint.Text = "① 先「检测设备」② 再「读取 blob」③ 粘 sig →「执行 FDL」";
        }
        UpdateRunState();
        _state = ProbeResultState.Ready;
        SetBusy(false);
    }

    private async Task ReadBlobAsync()
    {
        SetBusy(true, "读取 blob…");
        string readCmd = SettingsStore.GetXiaomiReadCommand();
        Log($"$ fastboot getvar {readCmd}");
        string? blob = await XiaomiFdl.ReadTokenBlobAsync(readCmd);
        if (blob is null)
        {
            _hint.Text = $"读取 blob 失败（fastboot getvar {readCmd} 输出里没找到 “{readCmd}:” 行）。请检查命令是否是 {readCmd}";
            Log("blob 读取失败：输出里没有可用数据");
        }
        else
        {
            _blobBox.Text = blob;
            _hint.Text = $"blob 读取成功（{blob.Length} 字符）。把它复制到 FDL Auth / 签名工具换取 sig，然后粘在下方。";
            Log($"blob 已读入（{blob.Length} 字符）");
        }
        SetBusy(false);
        UpdateRunState();
    }

    private void CopyBlob()
    {
        if (_blobBox.Text.Length == 0) { _hint.Text = "blob 是空的，先点「读取 blob」"; return; }
        try
        {
            var package = new Windows.ApplicationModel.DataTransfer.DataPackage();
            package.SetText(_blobBox.Text);
            Windows.ApplicationModel.DataTransfer.Clipboard.SetContent(package);
            _hint.Text = "blob 已复制到剪贴板";
        }
        catch (Exception ex) { _hint.Text = "复制失败：" + ex.Message; }
    }

    private void UpdateRunState()
    {
        if (_state != ProbeResultState.Ready) { _runButton.IsEnabled = false; return; }
        if (_unlocked) { _runButton.Content = "执行 FDL（oem edl 直接进入 9008）"; _runButton.IsEnabled = true; return; }
        byte[]? sig = XiaomiFdl.ParseSig(_sigBox.Text ?? "");
        _runButton.Content = sig is not null ? $"执行 FDL（{sig.Length} 字节 sig stage + oem edl）" : "执行 FDL（需要有效 sig）";
        _runButton.IsEnabled = sig is not null;
    }

    private async Task RunAsync()
    {
        SetBusy(true, "执行 FDL…");
        try
        {
            string edlCmd = SettingsStore.GetXiaomiEdlCommand();
            string writeCmd = SettingsStore.GetXiaomiWriteCommand();

            if (_unlocked)
            {
                Log("$ fastboot oem edl（unlocked 直通）");
                var (ok, text) = await XiaomiFdl.JumpUnlockedAsync(edlCmd);
                Log(text);
                if (ok) { _hint.Text = "设备已进入 9008。请回到 EDL 页面连接刷机。"; _dialog.Hide(); }
                else { _hint.Text = "FDL 流程未成功（未检测到 9008 出现）。请查看执行日志；可重新插拔后再试。"; }
                return;
            }

            byte[]? sig = XiaomiFdl.ParseSig(_sigBox.Text ?? "");
            if (sig is null) { _hint.Text = "sig 无法解析（需要偶数长度十六进制，或标准 Base64）。"; return; }

            Log($"sig 解析成功（{sig.Length} 字节）：fastboot {writeCmd} + {edlCmd}");
            var result = await XiaomiFdl.StageAndEnterAsync(sig, writeCmd, edlCmd);
            Log(result.Log);
            if (result.Ok)
            {
                _hint.Text = "设备已进入 9008。请回到 EDL 页面连接刷机。";
                _dialog.Hide();
            }
            else
            {
                _hint.Text = "FDL 流程未成功（未检测到 9008 出现）。请核对 blob/sig 是否匹配本机，重新插拔设备后再试。";
            }
        }
        finally { SetBusy(false); }
    }

    private void SetBusy(bool busy, string? why = null)
    {
        _detectButton.IsEnabled = !busy;
        _readBlobButton.IsEnabled = !busy && !_unlocked;
        _runButton.IsEnabled = !busy;
        if (busy && why is not null) _hint.Text = why;
        if (!busy) UpdateRunState();
    }
}
