// ─────────────────────────────────────────────────────────────────────────────
//  OnePlusFlashPage —— 一加/欧加 线刷（Qt OnePlusFlashPage 移植）
//    按扩展名分流：
//      · .ofp/.ops → `adb edl "<file>"`（EDL 协议）
//      · .ozip/.zip → 解压（Windows tar.exe）→ payload.bin / flash_all.bat / *.img / rawprogram*.xml
//    安全：二次确认 + 订阅/登录校验 + 失败即停
// ─────────────────────────────────────────────────────────────────────────────
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Collections.Generic;
using System.Xml.Linq;
using KunClient.WinUI.Engine;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

public sealed partial class OnePlusFlashPage : Page
{
    private sealed class Tool : ToolShell
    {
        private readonly TextBox _fileBox = new() { PlaceholderText = ".ofp / .ops / .ozip / .zip 线刷包", IsReadOnly = true };
        private readonly TextBlock _progressLabel = new() { FontSize = 11, Foreground = (Brush)UiTheme.Res["TextMutedBrush"] };
        private readonly TextBlock _romKind = new() { FontSize = 11, Foreground = (Brush)UiTheme.Res["TextFaintBrush"], TextWrapping = TextWrapping.Wrap };
        private volatile bool _cancel;

        public Tool() : base("欧加线刷", "一加 / OPPO / 真我 线刷包一键刷写（edl / fastboot 自动分流）")
        {
            _progressLabel.Text = "就绪";
            _romKind.Text = "";
        }

        protected override void BuildLeft(StackPanel panel)
        {
            panel.Children.Add(new TextBlock
            {
                Text = "刷写包文件",
                FontSize = 12,
                Foreground = (Brush)UiTheme.Res["TextFaintBrush"],
            });
            var row = new Grid { ColumnSpacing = 6 };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            row.Children.Add(_fileBox);
            var browse = new Button { Content = "选择…", VerticalAlignment = VerticalAlignment.Center };
            browse.Click += async (_, _) => await PickAsync();
            row.Children.Add(browse);
            Grid.SetColumn(browse, 1);
            panel.Children.Add(row);

            panel.Children.Add(_romKind);

            var rebootD = new Button { Content = "重启进 fastbootd（d = dynamic partitions）", HorizontalAlignment = HorizontalAlignment.Stretch };
            rebootD.Click += async (_, _) =>
            {
                var adb = new Adb();
                if (!adb.IsAvailable) { Log("未找到 adb"); return; }
                ProcessResult r = await adb.RawAsync(new[] { "reboot", "fastboot" }, TimeSpan.FromSeconds(15));
                Log(r.Ok ? "已重启到 fastbootd" : "重启失败：" + r.Text.Trim());
            };
            panel.Children.Add(rebootD);

            panel.Children.Add(_progressLabel);

            var start = new Button
            {
                Content = "开始刷写（高风险：会重写分区）",
                Background = (Brush)UiTheme.Res["AccentBrush"],
                Foreground = (Brush)UiTheme.Res["AccentTextBrush"],
                HorizontalAlignment = HorizontalAlignment.Stretch,
            };
            start.Click += async (_, _) => await StartAsync();
            panel.Children.Add(start);

            var stop = new Button { Content = "停止（在当前镜像处停住）", HorizontalAlignment = HorizontalAlignment.Stretch };
            stop.Click += (_, _) => { _cancel = true; _progressLabel.Text = "已请求停止"; Log("[欧加线刷] 已请求停止"); };
            panel.Children.Add(stop);
        }

        private async Task PickAsync()
        {
            var picker = new Windows.Storage.Pickers.FileOpenPicker();
            picker.FileTypeFilter.Add(".ofp");
            picker.FileTypeFilter.Add(".ops");
            picker.FileTypeFilter.Add(".ozip");
            picker.FileTypeFilter.Add(".zip");
            picker.FileTypeFilter.Add("*");
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var file = await picker.PickSingleFileAsync();
            if (file is null) return;

            _fileBox.Text = file.Path;
            string ext = System.IO.Path.GetExtension(file.Path).TrimStart('.').ToLowerInvariant();
            _romKind.Text = ext switch
            {
                "ofp" or "ops" => "识别：EDL 刷写包（adb edl …）",
                "ozip" or "zip" => "识别：OTA/完整包（解压后按 payload.bin / flash_all.bat / *.img 分流）",
                _ => $"识别：{ext}（未知扩展名，仍按通用逻辑处理）",
            };
            Log($"选择线刷包：{System.IO.Path.GetFileName(file.Path)}");
        }

        private async Task StartAsync()
        {
            string file = _fileBox.Text?.Trim() ?? "";
            if (file.Length == 0 || !File.Exists(file)) { Log("请选择有效的刷写包"); return; }

            string ext = System.IO.Path.GetExtension(file).TrimStart('.').ToLowerInvariant();
            if (!await ConfirmAsync("确认刷写", $"确认开始刷写？\n文件: {file}", "开始")) return;
            if (!await RequireLicenseAsync("一加/欧加 一键线刷")) return;

            _cancel = false;
            SetBusy(true, "刷写中…");
            _progressLabel.Text = "0%";
            try
            {
                bool ok = false;
                if (ext is "ofp" or "ops")
                {
                    ok = await EdlFlashAsync(file);
                }
                else if (ext is "ozip" or "zip")
                {
                    ok = await OtaFlashAsync(file);
                }
                else
                {
                    Log($"非 OFP/OZIP 格式：{ext} —— 视为 images 目录逐个 fastboot flash？仅支持上面 4 种扩展名。");
                }
                _progressLabel.Text = ok ? "刷写完成" : "刷写失败（见日志）";
                Log(ok ? "[欧加线刷] 刷写成功" : "[欧加线刷] 刷写失败");
                FlashHistory.Append("oneplus",
                    ok ? $"刷入 {System.IO.Path.GetFileName(file)}" : $"刷入 {System.IO.Path.GetFileName(file)} 失败",
                    ok ? "ok" : "fail");

                if (ok)
                {
                    PetService.AddXp(3);
                    SoundPlayer.PlayFlashSuccessIfEnabled();
                }            }
            finally { SetBusy(false, "就绪"); }
        }

        private async Task<bool> EdlFlashAsync(string file)
        {
            var adb = new Adb();
            if (!adb.IsAvailable) { Log("未找到 adb"); return false; }

            _progressLabel.Text = "adb edl…";
            Log($"[欧加线刷] adb edl \"{file}\"");
            ProcessResult r = await adb.RawAsync(new[] { "edl", file }, TimeSpan.FromHours(2));
            Log((r.Ok ? "edl 完成：" : "edl 失败：") + r.Text.Trim());
            SetProgress(100);
            return r.Ok;
        }

        private async Task<bool> OtaFlashAsync(string zipPath)
        {
            string extractDir = System.IO.Path.Combine(Path.GetTempPath(),
                $"KunClient_oneplus_{DateTimeOffset.UtcNow.ToUnixTimeMilliseconds()}");
            Directory.CreateDirectory(extractDir);
            Log($"[欧加线刷] 解压到：{extractDir}");

            // 用 Windows tar.exe 解压（对齐 Qt tar -xf）
            var extract = new System.Diagnostics.Process();
            extract.StartInfo = new System.Diagnostics.ProcessStartInfo("tar.exe")
            {
                Arguments = $"-xf \"{zipPath}\" -C \"{extractDir}\"",
                RedirectStandardOutput = true,
                RedirectStandardError = true,
                UseShellExecute = false,
                CreateNoWindow = true,
            };
            SetProgress(5);
            extract.Start();
            extract.WaitForExit();
            if (extract.ExitCode != 0)
            {
                string stderr = await extract.StandardError.ReadToEndAsync();
                Log("[欧加线刷] 解压失败：" + stderr.Trim());
                return false;
            }
            Log("[欧加线刷] 解压完成");
            SetProgress(20);

            string payload = System.IO.Path.Combine(extractDir, "payload.bin");
            if (File.Exists(payload))
            {
                Log("[欧加线刷] 检测到 payload.bin —— 解析并逐分区提取");
                if (!PayloadParser.Inspect(payload, out PayloadInfo? info, out string? err) || info is null)
                {
                    Log("[欧加线刷] payload 解析失败：" + err);
                    return false;
                }

                string outDir = System.IO.Path.Combine(extractDir, "images");
                var progress = new Progress<(int Percent, string Message)>(p =>
                {
                    SetProgress(20 + p.Percent * 6 / 10);       // 20%~80%
                    _progressLabel.Text = p.Message;
                });
                List<string> extractedNames = new List<string>();
                string? extractError = null;
                bool ok = await Task.Run(() => PayloadParser.Extract(payload, outDir, null,
                    out extractedNames, out extractError, progress));
                if (!ok) { Log("[欧加线刷] payload 提取失败：" + extractError); return false; }

                string flashDir = outDir;
                string bat = System.IO.Path.Combine(extractDir, "flash_all.bat");
                if (File.Exists(bat)) return await RunFlashAllBatAsync(bat, extractDir);

                return await FastbootFlashImagesAsync(flashDir);
            }

            // 没有 payload.bin：直接在解压目录里找 *.img
            string[] images = Directory.GetFiles(extractDir, "*.img", SearchOption.TopDirectoryOnly);
            if (images.Length > 0)
            {
                Log($"[欧加线刷] 解压目录有 {images.Length} 个 *.img —— 逐个 fastboot flash");
                return await FastbootFlashImagesAsync(extractDir);
            }

            // 没有 *.img：rawprogram*.xml 里找本地文件名对应
            string[] rawprograms = Directory.GetFiles(extractDir, "rawprogram*.xml", SearchOption.TopDirectoryOnly);
            if (rawprograms.Length > 0)
            {
                Log($"[欧加线刷] 找到 {rawprograms.Length} 个 rawprogram XML —— 对照本地文件逐个 flash");
                return await FlashByRawprogramAsync(rawprograms, extractDir);
            }

            Log("[欧加线刷] 解压后没找到 payload.bin / *.img / rawprogram*.xml —— 无法确定刷写方式");
            return false;
        }

        private async Task<bool> RunFlashAllBatAsync(string batPath, string workDir)
        {
            if (!await ConfirmAsync("执行刷写脚本",
                $"将执行 {Path.GetFileName(batPath)}。会擦除并重写分区。", "执行")) return false;

            Log($"[欧加线刷] 执行 flash_all.bat（工作目录 {workDir}）…");
            var psi = new ProcessStartInfo("cmd.exe", $"/c \"{batPath}\"")
            {
                WorkingDirectory = workDir,
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
            };
            using var p = Process.Start(psi)!;
            var sbOut = new StringBuilder();
            _ = Task.Run(async () => { string s = await p.StandardOutput.ReadToEndAsync(); sbOut.Append(s); });
            string err = await p.StandardError.ReadToEndAsync();
            p.WaitForExit(30 * 60 * 1000);
            string all = sbOut.ToString() + "\n" + err;
            foreach (string line in all.Split('\n')) if (line.Trim().Length > 0) Log("  " + line.Trim());
            SetProgress(100);
            Log(p.ExitCode == 0 ? "[欧加线刷] flash_all.bat 执行完毕" : $"[欧加线刷] flash_all.bat 退出码 {p.ExitCode}");
            return p.ExitCode == 0;
        }

        private async Task<bool> FastbootFlashImagesAsync(string flashDir)
        {
            var fastboot = new Fastboot();
            List<FastbootDevice> devices = await fastboot.ListDevicesAsync();
            if (devices.Count == 0)
            {
                Log("[欧加线刷] 未检测到 fastboot 设备（adb reboot bootloader 后再试）");
                return false;
            }

            string[] images = Directory.GetFiles(flashDir, "*.img", SearchOption.TopDirectoryOnly);
            if (images.Length == 0) { Log("[欧加线刷] 没找到 *.img"); return false; }

            int total = images.Length, idx = 0;
            Log($"[欧加线刷] 开始刷入 {total} 个镜像到 {devices[0].Serial}…");
            foreach (string img in images)
            {
                idx++;
                if (_cancel) { Log("[欧加线刷] 已停止（剩余镜像未刷）"); return false; }
                string partition = System.IO.Path.GetFileNameWithoutExtension(img);
                Log($"$ fastboot flash {partition} {Path.GetFileName(img)}");
                ProcessResult r = await fastboot.FlashAsync(partition, img, TimeSpan.FromMinutes(30));
                if (r.Ok) { Log($"  {partition} OK"); SetProgress(80 + idx * 20 / total); }
                else { Log($"  {partition} 失败：" + r.Text.Trim()); return false; }
            }
            Log("[欧加线刷] 全部镜像刷入完成");
            SetProgress(100);
            return true;
        }

        private async Task<bool> FlashByRawprogramAsync(string[] rawprograms, string extractDir)
        {
            var fastboot = new Fastboot();
            List<FastbootDevice> devices = await fastboot.ListDevicesAsync();
            if (devices.Count == 0) { Log("[欧加线刷] 未检测到 fastboot 设备"); return false; }

            var rx = new Regex("\\bfile_name=\"([^\"]+)\"", RegexOptions.IgnoreCase);
            foreach (string rp in rawprograms)
            {
                Log($"[欧加线刷] rawprogram： {Path.GetFileName(rp)}");
                string xml = await File.ReadAllTextAsync(rp);
                foreach (Match m in rx.Matches(xml))
                {
                    string fname = m.Groups[1].Value;
                    if (string.IsNullOrWhiteSpace(fname)) continue;
                    string local = System.IO.Path.Combine(extractDir, fname);
                    if (!File.Exists(local)) { Log($"  跳过（本地无 {fname}）"); continue; }

                    string partition = System.IO.Path.GetFileNameWithoutExtension(fname);
                    Log($"$ fastboot flash {partition} {fname}");
                    ProcessResult r = await fastboot.FlashAsync(partition, local, TimeSpan.FromMinutes(30));
                    if (!r.Ok) { Log($"  {partition} 失败：" + r.Text.Trim()); return false; }
                    Log($"  {partition} OK");
                }
            }
            SetProgress(100);
            return true;
        }

        private void SetProgress(int percent)
        {
            _progressLabel.Text = $"进度 {Math.Clamp(percent, 0, 100)}%";
        }
    }

    private readonly Tool _tool = new();
    public OnePlusFlashPage() { Content = _tool.RootGrid; }
}
