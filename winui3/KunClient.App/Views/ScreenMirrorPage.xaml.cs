// ─────────────────────────────────────────────────────────────────────────────
//  ScreenMirrorPage —— 投屏（通过 adb + scrcpy client；缺则提示下载）
//    · 真实现：adb 查设备 + 启动 scrcpy 子进程；停止时 Kill 子进程
//    · 缺 scrcpy.exe 时提示「下载 scrcpy 并放到 tools/scrcpy/」
// ─────────────────────────────────────────────────────────────────────────────
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Threading.Tasks;
using KunClient.WinUI.Engine;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

public sealed partial class ScreenMirrorPage : Page
{
    private sealed class Tool : ToolShell
    {
        private readonly Adb _adb = new();
        private readonly TextBlock _status = new();
        private Process? _scrcpy;

        public Tool() : base("屏幕镜像", "adb + scrcpy · 缺 client 会提示下载链接")
        {
            _adb.OnLine += line => Log("[adb] " + line);
            Loaded();
        }

        protected override void BuildLeft(StackPanel panel)
        {
            panel.Children.Add(new TextBlock
            {
                Text = "设备状态",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            _status.Text = "未检测设备";
            _status.FontFamily = new FontFamily("Consolas");
            _status.TextWrapping = TextWrapping.Wrap;
            panel.Children.Add(_status);

            var detect = new Button { Content = "检测 adb 设备", HorizontalAlignment = HorizontalAlignment.Stretch };
            detect.Click += async (_, _) => await DetectAsync();
            panel.Children.Add(detect);

            var start = new Button { Content = "启动 scrcpy（USB 投屏）", HorizontalAlignment = HorizontalAlignment.Stretch };
            start.Click += async (_, _) => await StartAsync();
            panel.Children.Add(start);

            var stop = new Button { Content = "停止投屏", HorizontalAlignment = HorizontalAlignment.Stretch };
            stop.Click += (_, _) => StopAsync();
            panel.Children.Add(stop);

            panel.Children.Add(new Border { Height = 1, Background = (Brush)Application.Current.Resources["DividerBrush"] });
            panel.Children.Add(new TextBlock
            {
                FontSize = 11,
                TextWrapping = TextWrapping.Wrap,
                Foreground = (Brush)Application.Current.Resources["TextMutedBrush"],
                Text = "scrcpy client 需要单独下载（https://github.com/Genymobile/scrcpy）。把它放到 "
                    + "E:\\flashtool\\tools\\scrcpy\\scrcpy.exe 或 tools\\scrcpy 目录内任意位置，本页会自动检测并启动。",
            });
        }

        private void Loaded() { _ = DetectAsync(); }

        private async Task DetectAsync()
        {
            if (!_adb.IsAvailable) { _status.Text = "未找到 adb（tools/adb.exe 或 KUNCLIENT_ADB）"; Log("adb 不可用"); return; }

            var devices = await _adb.ListDevicesAsync();
            if (devices.Count == 0)
            {
                _status.Text = "未检测到 adb 设备";
                Log("未找到设备（请用 USB 连接 Android 设备并授权调试）");
                return;
            }
            _status.Text = $"设备：{devices[0].Serial}（其余 {devices.Count - 1} 台）";
            Log($"设备就位：{devices[0].Serial}");
        }

        private string? FindScrcpy()
        {
            // 按 Qt 版根目录 tools/scrcpy 的口径探测
            string[] roots =
            {
                AppContext.BaseDirectory,
                Path.Combine(AppContext.BaseDirectory, "tools", "scrcpy"),
                Path.Combine(AppContext.BaseDirectory, "..", "..", "tools", "scrcpy"),
                Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "tools", "scrcpy"),
                Path.Combine(AppContext.BaseDirectory, "..", "..", "..", "..", "tools", "scrcpy"),
            };
            foreach (string root in roots)
            {
                if (!Directory.Exists(root)) continue;
                string? found = FindScrcpyUnder(root);
                if (found is not null) return found;
            }
            return null;
        }

        private static string? FindScrcpyUnder(string directory)
        {
            try
            {
                foreach (string f in Directory.EnumerateFiles(directory, "scrcpy.exe", SearchOption.AllDirectories))
                    return f;
            }
            catch { /* 跳过访问失败的子目录 */ }
            return null;
        }

        private async Task StartAsync()
        {
            if (_scrcpy is not null && !_scrcpy.HasExited) { Log("投屏已在运行"); return; }

            if (!await RequireLicenseAsync("启动屏幕投屏")) return;

            string? scrcpy = FindScrcpy();
            if (scrcpy is null)
            {
                Log("未找到 scrcpy.exe（请把 scrcpy 放到 tools\\scrcpy\\scrcpy.exe）");
                return;
            }
            if (!_adb.IsAvailable) { Log("未找到 adb"); return; }

            var devices = await _adb.ListDevicesAsync();
            if (devices.Count == 0) { Log("未检测到 adb 设备"); return; }

            // scrcpy 参数：USB 直连 + 默认 800w x H720 30fps
            var psi = new ProcessStartInfo
            {
                FileName = scrcpy,
                ArgumentList =
                {
                    "-s", devices[0].Serial,
                    "--max-size", "1024",
                    "--video-bit-rate", "2M",
                    "--max-fps", "30",
                    "--no-audio",
                },
                UseShellExecute = false,
                CreateNoWindow = false,
            };
            SetBusy(true, "启动投屏…");
            try
            {
                _scrcpy = Process.Start(psi);
                Log("scrcpy 已启动…");
                await Task.Delay(500);
                Log(_scrcpy is { HasExited: false } ? "投屏运行中" : "scrcpy 启动后立即退出（请检查 USB 连接/授权）");
            }
            catch (Exception ex)
            {
                Log("scrcpy 启动失败：" + ex.Message);
            }
            finally { SetBusy(false, "就绪"); }
        }

        private void StopAsync()
        {
            if (_scrcpy is null) { Log("未在运行"); return; }
            try
            {
                if (!_scrcpy.HasExited) _scrcpy.Kill(entireProcessTree: true);
                _scrcpy = null;
                Log("投屏已停止");
            }
            catch (Exception ex) { Log("停止失败：" + ex.Message); }
        }
    }

    private readonly Tool _tool = new();
    public ScreenMirrorPage() { Content = _tool.RootGrid; }
}
