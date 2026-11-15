// ─────────────────────────────────────────────────────────────────────────────
//  XiaomiFastbootPage —— 小米线刷（MiFlash 风格；Qt XiaomiFastbootPage 移植）
//    · 选刷机包目录（内含 flash_all.bat），或直接选 .tgz/.tar.gz（自动本地解压）
//    · 解析 .bat 里的 `fastboot flash <partition>` 列出分区清单
//    · 三种模式：全盘 flash_all.bat / flash_all_except_storage.bat / flash_all_lock.bat
//    · 设备侧：fastboot 设备检测（adb reboot bootloader 切换）
//    · 执行：cmd /c <chosen .bat>（工作目录 = ROM 目录），逐行灌入日志；失败即停
// ─────────────────────────────────────────────────────────────────────────────
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using System.Collections.Generic;
using KunClient.WinUI.Engine;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

public sealed partial class XiaomiFastbootPage : Page
{
    private sealed class Tool : ToolShell
    {
        private static readonly (string Label, string Bat)[] Scripts =
        {
            ("全盘刷入（flash_all.bat）", "flash_all.bat"),
            ("保留用户数据（flash_all_except_storage.bat）", "flash_all_except_storage.bat"),
            ("全盘刷入并上锁（flash_all_lock.bat）", "flash_all_lock.bat"),
        };

        private readonly ListBox _partitionList = new() { MinHeight = 220, FontFamily = new FontFamily("Consolas"), FontSize = 12 };
        private readonly TextBox _romDirBox = new() { IsReadOnly = true, PlaceholderText = "刷机包目录（含 flash_all.bat），或直接选 .tgz" };
        private readonly TextBlock _romHint = new()
        {
            FontSize = 11,
            Foreground = (Brush)Application.Current.Resources["TextMutedBrush"],
            TextWrapping = TextWrapping.Wrap,
        };
        private readonly TextBlock _progressText = new() { FontSize = 11, Foreground = (Brush)Application.Current.Resources["TextMutedBrush"], Text = "就绪" };
        private readonly TextBlock _deviceHint = new() { FontSize = 11, TextWrapping = TextWrapping.Wrap };
        private readonly ComboBox _modeCombo = new() { SelectedIndex = 0, HorizontalAlignment = HorizontalAlignment.Stretch };
        private volatile bool _cancel;

        private string? _romDir;
        private string? _chosenBat;
        private IReadOnlyList<string> _partitions = new List<string>();

        public Tool() : base("小米线刷", "MiFlash 风格 · 选目录 / .tgz → 三种模式 × flash_all*.bat")
        {
            foreach (var (label, _) in Scripts) _modeCombo.Items.Add(new ComboBoxItem { Content = label });
            _romHint.Text = "未选择刷机包。请先「选目录」或「选 .tgz/.tar.gz」。";
            _deviceHint.Text = "设备：未检测（fastboot 模式）";
            _deviceHint.Foreground = (Brush)Application.Current.Resources["TextMutedBrush"];
        }

        protected override void BuildLeft(StackPanel panel)
        {
            panel.Children.Add(new TextBlock
            {
                Text = "刷机包",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            var row = new Grid { ColumnSpacing = 6 };
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            row.Children.Add(_romDirBox);
            var dirBtn = new Button { Content = "选目录", VerticalAlignment = VerticalAlignment.Center };
            dirBtn.Click += async (_, _) => await PickDirAsync();
            row.Children.Add(dirBtn);
            Grid.SetColumn(dirBtn, 1);
            var tgzBtn = new Button { Content = ".tgz…", VerticalAlignment = VerticalAlignment.Center };
            tgzBtn.Click += async (_, _) => await PickTgzAsync();
            row.Children.Add(tgzBtn);
            Grid.SetColumn(tgzBtn, 2);
            panel.Children.Add(row);

            panel.Children.Add(_romHint);

            panel.Children.Add(new Border { Height = 1, Background = (Brush)Application.Current.Resources["DividerBrush"] });

            panel.Children.Add(new TextBlock
            {
                Text = "设备（fastboot）",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            _deviceHint.Text = "设备：未检测";
            panel.Children.Add(_deviceHint);
            var detect = new Button { Content = "检测 fastboot 设备", HorizontalAlignment = HorizontalAlignment.Stretch };
            detect.Click += async (_, _) => await DetectAsync();
            panel.Children.Add(detect);

            panel.Children.Add(new TextBlock
            {
                Text = "模式",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
                Margin = new Thickness(0, 8, 0, 0),
            });
            panel.Children.Add(_modeCombo);

            panel.Children.Add(new TextBlock
            {
                Text = "分区清单（从 flash_all*.bat 解析）",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
                Margin = new Thickness(0, 8, 0, 0),
            });
            panel.Children.Add(_partitionList);

            panel.Children.Add(new Border { Height = 1, Background = (Brush)Application.Current.Resources["DividerBrush"] });
            panel.Children.Add(_progressText);

            var flash = new Button
            {
                Content = "开始刷入（高风险 · 重写分区）",
                Background = (Brush)Application.Current.Resources["AccentBrush"],
                Foreground = (Brush)Application.Current.Resources["AccentTextBrush"],
                HorizontalAlignment = HorizontalAlignment.Stretch,
            };
            flash.Click += async (_, _) => await StartFlashAsync();
            panel.Children.Add(flash);

            var stop = new Button { Content = "停止（不再进入下一步）", HorizontalAlignment = HorizontalAlignment.Stretch };
            stop.Click += (_, _) => { _cancel = true; Log("[小米线刷] 已请求停止"); };
            panel.Children.Add(stop);
        }

        private async Task PickDirAsync()
        {
            var picker = new Windows.Storage.Pickers.FolderPicker();
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            picker.FileTypeFilter.Add("*");
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var folder = await picker.PickSingleFolderAsync();
            if (folder is null) return;
            await ApplyRomAsync(folder.Path);
        }

        private async Task PickTgzAsync()
        {
            var picker = new Windows.Storage.Pickers.FileOpenPicker();
            picker.FileTypeFilter.Add(".tgz");
            picker.FileTypeFilter.Add(".tar.gz");
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var file = await picker.PickSingleFileAsync();
            if (file is null) return;

            SetBusy(true, "解压 .tgz…");
            string extractDir = System.IO.Path.Combine(Path.GetTempPath(),
                $"KunClient_xiaomi_{DateTimeOffset.UtcNow.ToUnixTimeMilliseconds()}");
            Directory.CreateDirectory(extractDir);
            Log($"[小米线刷] 解压 {Path.GetFileName(file.Path)} → {extractDir}…");
            try
            {
                var psi = new ProcessStartInfo("tar.exe", $"-xzf \"{file.Path}\" -C \"{extractDir}\"")
                {
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                    UseShellExecute = false,
                    CreateNoWindow = true,
                };
                using var p = Process.Start(psi)!;
                string stderr = await p.StandardError.ReadToEndAsync();
                p.WaitForExit();
                if (p.ExitCode != 0) { Log("解压失败：" + stderr.Trim()); SetBusy(false, "就绪"); return; }

                string found = FindRomRoot(extractDir) ?? extractDir;
                await ApplyRomAsync(found);
            }
            finally { SetBusy(false, "就绪"); }
        }

        private static string? FindRomRoot(string directory)
        {
            // 解压后一般多一层：ROM_xxx/flash_all.bat（递归最多两层）
            foreach (string bat in Directory.EnumerateFiles(directory, "flash_all*.bat", SearchOption.AllDirectories))
                return Path.GetDirectoryName(bat);
            return null;
        }

        private async Task ApplyRomAsync(string romDir)
        {
            _romDir = romDir;
            _romDirBox.Text = romDir;
            _partitionList.Items.Clear();
            _partitions = new List<string>();

            string bat = System.IO.Path.Combine(romDir, "flash_all.bat");
            _chosenBat = File.Exists(bat) ? bat : null;
            if (_chosenBat is null)
            {
                string? anyBat = Directory.EnumerateFiles(romDir, "flash_all*.bat").FirstOrDefault();
                if (anyBat is null)
                {
                    _romHint.Text = "目录里没找到 flash_all*.bat（请选择 MiFlash 风格的线刷包目录）。";
                    Log(_romHint.Text);
                    return;
                }
                _chosenBat = anyBat;
            }

            _romHint.Text = $"刷机包目录：{System.IO.Path.GetFileName(romDir)}\n脚本：{System.IO.Path.GetFileName(_chosenBat)}";
            Log("[小米线刷] 已识别 ROM：" + _romHint.Text.Replace('\n', ' '));

            if (!ParseFlashScript(_chosenBat)) { Log("未解析到 fastboot flash 行（脚本内容可能是空/异常）"); return; }
            foreach (string p in _partitions) _partitionList.Items.Add($"  {p}");
            Log($"[小米线刷] 分区清单：{_partitions.Count} 项");
            await Task.CompletedTask;
        }

        private bool ParseFlashScript(string batPath)
        {
            var names = new List<string>();
            try
            {
                foreach (string raw in File.ReadLines(batPath, Encoding.GetEncoding(1252))) // 批处理常为 ANSI
                {
                    string line = raw.Trim();
                    if (line.Length == 0) continue;
                    Match m = Regex.Match(line, @"fastboot\s+(?:[^\s]+\s+)*flash\s+([A-Za-z0-9_\.\-]+)\s+", RegexOptions.IgnoreCase);
                    if (!m.Success) continue;
                    string part = m.Groups[1].Value;
                    if (!names.Contains(part, StringComparer.OrdinalIgnoreCase)) names.Add(part);
                }
            }
            catch (Exception ex)
            {
                Log("读取脚本失败：" + ex.Message);
                return false;
            }
            _partitions = names;
            return names.Count > 0;
        }

        private async Task DetectAsync()
        {
            _deviceHint.Text = "设备：检测中…";
            var fastboot = new Fastboot();
            List<FastbootDevice> devices = await fastboot.ListDevicesAsync();
            if (devices.Count == 0)
            {
                _deviceHint.Text = "设备：未检测到（adb reboot bootloader 进 fastboot 后再试）";
                Log("未检测到 fastboot 设备");
                return;
            }
            _deviceHint.Text = $"设备：{devices[0].Serial}（{devices.Count} 台）";
            Log($"fastboot 设备：{string.Join(", ", devices.Select(d => d.Serial))}");
        }

        private async Task StartFlashAsync()
        {
            if (_romDir is null || _chosenBat is null || !File.Exists(_chosenBat))
            {
                Log("请先选择有效的刷机包目录");
                return;
            }
            int modeIndex = _modeCombo.SelectedIndex;
            string mode = Scripts[Math.Max(0, Math.Min(modeIndex, Scripts.Length - 1))].Label;
            string bat = System.IO.Path.Combine(_romDir, Scripts[Math.Max(0, Math.Min(modeIndex, Scripts.Length - 1))].Bat);
            if (!File.Exists(bat)) bat = _chosenBat;

            if (!await ConfirmAsync("确认线刷", $"模式：{mode}\n脚本：{bat}\n\n此操作会擦除并重写分区，设备数据可能丢失。继续？", "开始")) return;
            if (!await RequireLicenseAsync("小米一键线刷")) return;

            _cancel = false;
            SetBusy(true, "刷入中…");
            _progressText.Text = "开始…";
            Log($"$ cmd /c \"{bat}\"");
            try
            {
                var psi = new ProcessStartInfo("cmd.exe", $"/c \"{bat}\"")
                {
                    WorkingDirectory = _romDir,
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                    UseShellExecute = false,
                    CreateNoWindow = true,
                };
                using var p = Process.Start(psi)!;
                _ = Task.Run(async () =>
                {
                    try { string s = await p.StandardOutput.ReadToEndAsync(); foreach (string line in s.Split('\n')) if (line.Trim().Length > 0) Log("  " + line.Trim()); }
                    catch { /* 进程被杀时忽略 */ }
                });
                string err = await p.StandardError.ReadToEndAsync();
                if (!string.IsNullOrWhiteSpace(err)) foreach (string line in err.Split('\n')) if (line.Trim().Length > 0) Log("  ! " + line.Trim());

                int spinCount = 0;
                while (!p.WaitForExit(2000))
                {
                    spinCount++;
                    if (_cancel) { try { p.Kill(true); } catch { } break; }
                    _progressText.Text = $"刷入中… {Math.Min(95, spinCount * 3)}%";
                }
                p.WaitForExit();
                int rc = p.ExitCode;
                _progressText.Text = rc == 0 ? "刷入完成" : _progressText.Text;
                Log(rc == 0 ? "[小米线刷] 刷入完成" : $"[小米线刷] 脚本退出码 {rc}（失败即停）");
                if (rc == 0)
                    FlashHistory.Append("xiaomi-fastboot", $"执行 {System.IO.Path.GetFileName(bat)}", "ok");
                else
                    FlashHistory.Append("xiaomi-fastboot", $"{System.IO.Path.GetFileName(bat)} 退出码 {rc}", "fail");
            }
            finally { SetBusy(false, "就绪"); }
        }
    }

    private readonly Tool _tool = new();
    public XiaomiFastbootPage() { Content = _tool.RootGrid; }
}
