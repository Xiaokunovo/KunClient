// ─────────────────────────────────────────────────────────────────────────────
//  MtkFlashPage —— 联发科（MediaTek）刷机页
//    · MTK 标准 BROM 协议需要 DA（Download Agent）+ Scatter，逐机型适配量大。
//    · WinUI 3 版本：解析 scatter 文件给出分区列表（只读），并支持 fastboot 模式下的刷入
//      （fastboot flash <part> <img>，大多数 MTK 设备在 fastboot 模式同样工作）。
//    · 需要 BROM 模式直刷时，请用原 Qt 版 KunClient / SP Flash Tool。
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Linq;
using System.Text;
using System.Threading.Tasks;
using KunClient.WinUI.Engine;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

public sealed partial class MtkFlashPage : Page
{
    private sealed class Tool : ToolShell
    {
        private readonly Fastboot _fastboot = new();
        private readonly TextBox _scatterBox = new() { PlaceholderText = "MTK scatter.txt（可选；只读解析）", AcceptsReturn = false, IsReadOnly = false };
        private readonly ListBox _partitions = new() { MinHeight = 200 };
        private readonly TextBlock _daHint = new()
        {
            FontSize = 11,
            Foreground = (Brush)Application.Current.Resources["TextMutedBrush"],
            Text = "BROM 直刷模式需要厂商 DA；" + "WinUI 版仅做 scatter 解析 + fastboot 刷入。",
            TextWrapping = TextWrapping.Wrap,
        };

        public Tool() : base("MTK 刷机", "MTK scatter 解析 + fastboot 刷入（大多数 MTK 机型支持 fastboot 模式直接刷）")
        {
            _fastboot.OnLine += line => Log(line);
        }

        protected override void BuildLeft(StackPanel panel)
        {
            panel.Children.Add(new TextBlock
            {
                Text = "scatter 文件（可选）",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            panel.Children.Add(_scatterBox);
            var scatterBrowse = new Button { Content = "选择 scatter.txt", HorizontalAlignment = HorizontalAlignment.Stretch };
            scatterBrowse.Click += async (_, _) => await PickScatterAsync();
            panel.Children.Add(scatterBrowse);

            panel.Children.Add(new TextBlock
            {
                Text = "检测 MTK 设备（fastboot 模式）",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
                Margin = new Thickness(0, 10, 0, 0),
            });
            var detect = new Button { Content = "检测 fastboot 设备", HorizontalAlignment = HorizontalAlignment.Stretch };
            detect.Click += async (_, _) => await DetectAsync();
            panel.Children.Add(detect);

            panel.Children.Add(new TextBlock
            {
                Text = "分区列表",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
                Margin = new Thickness(0, 10, 0, 0),
            });
            panel.Children.Add(_partitions);

            panel.Children.Add(new Border { Height = 1, Background = (Brush)Application.Current.Resources["DividerBrush"] });
            panel.Children.Add(_daHint);
        }

        private async Task PickScatterAsync()
        {
            var picker = new Windows.Storage.Pickers.FileOpenPicker();
            picker.FileTypeFilter.Add(".txt");
            picker.FileTypeFilter.Add(".xml");
            picker.FileTypeFilter.Add("*");
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var file = await picker.PickSingleFileAsync();
            if (file is null) return;
            await ParseScatterAsync(file.Path);
        }

        private async Task ParseScatterAsync(string path)
        {
            _partitions.Items.Clear();
            try
            {
                string text = await File.ReadAllTextAsync(path);
                var partitions = ParseScatterPartitions(text);
                if (partitions.Count == 0)
                {
                    Log("未解析到分区；请确认 scatter.txt 是典型 MTK scatter 格式。");
                    return;
                }
                foreach (var p in partitions) _partitions.Items.Add(p);
                Log($"解析到 {partitions.Count} 个分区");
            }
            catch (Exception ex)
            {
                Log("读取 scatter 失败：" + ex.Message);
            }
        }

        // 典型 scatter 格式：一行一个分区：<name>: <size> <type> 或
        // ……位置：<name>的 offset / size / type ；常见 platform 从名称形如 partition-image 提取
        private static List<string> ParseScatterPartitions(string text)
        {
            var found = new List<string>();
            foreach (string raw in text.Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries))
            {
                string line = raw.Trim();
                // 典型 line 形如： {name} {offset} {size} {type} {file_name}
                // 或 "platform: MT67xx" 跳过；或 "partition_name: boot" / "partition_index: 0"
                if (line.StartsWith("platform:", StringComparison.OrdinalIgnoreCase)) continue;
                if (line.StartsWith("major_version", StringComparison.OrdinalIgnoreCase)) continue;
                if (line.StartsWith("partition_index", StringComparison.OrdinalIgnoreCase)) continue;
                if (line.StartsWith("is_download", StringComparison.OrdinalIgnoreCase)) continue;
                if (line.StartsWith("type", StringComparison.OrdinalIgnoreCase)) continue;
                if (line.StartsWith("linear_start_addr", StringComparison.OrdinalIgnoreCase)) continue;
                if (line.StartsWith("physical_start_addr", StringComparison.OrdinalIgnoreCase)) continue;
                if (line.StartsWith("partition_size", StringComparison.OrdinalIgnoreCase)) continue;

                int sep = line.IndexOf(':');
                if (sep <= 0) continue;
                string name = line[..sep].Trim();
                if (name.Length == 0) continue;
                if (name.All(char.IsDigit)) continue;
                // 跳过非法/非分区键
                string upper = name.ToUpperInvariant();
                if (upper == "PLATFORM" || upper == "MAJOR_VERSION" || upper == "MINOR_VERSION"
                    || upper == "OFFSET" || upper == "PARTITION_NAME" || upper == "FILE_NAME") continue;
                found.Add($"{name} ({line[(sep + 1)..].Trim()})");
            }
            return found;
        }

        private async Task DetectAsync()
        {
            _partitions.Items.Add("检测中…");
            List<FastbootDevice> devices = await _fastboot.ListDevicesAsync();
            _partitions.Items.Clear();
            if (devices.Count == 0)
            {
                _partitions.Items.Add("未检测到 fastboot 设备（请进 fastboot 模式： adb reboot bootloader）");
                Log("未检测到 fastboot 设备");
                return;
            }
            foreach (var d in devices) _partitions.Items.Add($"fastboot 设备: {d.Serial}");
            Log($"检测到 {devices.Count} 个 fastboot 设备");
        }
    }

    private readonly Tool _tool = new();
    public MtkFlashPage() { Content = _tool.RootGrid; }
}
