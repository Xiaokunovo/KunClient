// ─────────────────────────────────────────────────────────────────────────────
//  BatchFlashPage —— 多设备顺序刷机（USB 都进 fastboot 模式才能连续刷）
//    · fastboot devices -l 列出所有 fastboot 设备
//    · 选 ROM 目录（含 boot.img / dtbo.img 等 — 与 FastbootFlash 同口径）
//    · 按列表逐个写入，失败即停（防止刷一半设备砖了）
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Linq;
using System.Threading.Tasks;
using KunClient.WinUI.Engine;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

public sealed partial class BatchFlashPage : Page
{
    private sealed class Tool : ToolShell
    {
        private readonly Fastboot _fastboot = new();
        private readonly ListBox _devices = new() { MinHeight = 180, SelectionMode = SelectionMode.Multiple };
        private readonly TextBox _romDirBox = new() { IsReadOnly = true, PlaceholderText = "选择 ROM 目录…" };
        private readonly ListBox _partitions = new() { MinHeight = 120, SelectionMode = SelectionMode.Multiple };

        public Tool() : base("批量刷机", "多个 fastboot 设备按顺序依次刷入 boot/init_boot/vendor_boot/dtbo/system")
        {
            _fastboot.OnLine += line => Log("[fastboot] " + line);
        }

        protected override void BuildLeft(StackPanel panel)
        {
            panel.Children.Add(new TextBlock
            {
                Text = "已检测到的 fastboot 设备（多选后批量刷入）",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            _devices.Items.Add("（未检测，点击下方按钮）");
            panel.Children.Add(_devices);

            var detect = new Button { Content = "检测 fastboot 设备", HorizontalAlignment = HorizontalAlignment.Stretch };
            detect.Click += async (_, _) => await DetectAsync();
            panel.Children.Add(detect);

            panel.Children.Add(new TextBlock
            {
                Text = "ROM 目录（含 .img 的官方刷机包）",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
                Margin = new Thickness(0, 10, 0, 0),
            });
            panel.Children.Add(_romDirBox);
            var browse = new Button { Content = "选择目录…", HorizontalAlignment = HorizontalAlignment.Stretch };
            browse.Click += async (_, _) => await PickRomDirAsync();
            panel.Children.Add(browse);

            panel.Children.Add(new TextBlock
            {
                Text = "要刷入的镜像（可多选）",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
                Margin = new Thickness(0, 10, 0, 0),
            });
            panel.Children.Add(_partitions);

            var flash = new Button
            {
                Content = "按顺序依次刷入",
                Background = (Brush)Application.Current.Resources["AccentBrush"],
                Foreground = (Brush)Application.Current.Resources["AccentTextBrush"],
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Margin = new Thickness(0, 10, 0, 0),
            };
            flash.Click += async (_, _) => await FlashAllAsync();
            panel.Children.Add(flash);
        }

        private async Task DetectAsync()
        {
            _devices.Items.Clear();
            _devices.Items.Add("检测中…");
            var devices = await _fastboot.ListDevicesAsync();
            _devices.Items.Clear();
            if (devices.Count == 0)
            {
                _devices.Items.Add("（未检测到 fastboot 设备；进 fastboot 模式：adb reboot bootloader）");
                Log("未找到 fastboot 设备");
                return;
            }
            foreach (var d in devices) _devices.Items.Add($"{d.Serial} (fastboot)");
            Log($"检测到 {devices.Count} 个 fastboot 设备");
        }

        private async Task PickRomDirAsync()
        {
            var picker = new Windows.Storage.Pickers.FolderPicker();
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            picker.FileTypeFilter.Add("*");
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var folder = await picker.PickSingleFolderAsync();
            if (folder is null) return;

            _romDirBox.Text = folder.Path;
            string[] candidates = { "boot.img", "init_boot.img", "vendor_boot.img", "dtbo.img", "recovery.img", "system.img", "vbmeta.img" };
            _partitions.Items.Clear();
            foreach (string name in candidates)
            {
                string candidate = System.IO.Path.Combine(folder.Path, name);
                if (File.Exists(candidate))
                {
                    var size = new FileInfo(candidate).Length / 1024.0 / 1024.0;
                    _partitions.Items.Add($"{name,-18} ({size:0.0} MB)");
                }
            }
            if (_partitions.Items.Count == 0) Log($"目录 {System.IO.Path.GetFileName(folder.Path)} 下没有匹配镜像");
            else Log($"找到 {_partitions.Items.Count} 个镜像");
        }

        private string? NameOf(string item)
        {
            int paren = item.IndexOf('(');
            if (paren < 0) return null;
            return item[..paren].Trim();
        }

        private async Task FlashAllAsync()
        {
            if (_devices.SelectedItems.Count == 0) { Log("未选中设备"); return; }
            if (_partitions.SelectedItems.Count == 0) { Log("未选中镜像"); return; }
            if (string.IsNullOrWhiteSpace(_romDirBox.Text)) { Log("未选 ROM 目录"); return; }
            if (!await RequireLicenseAsync("批量 fastboot 刷机")) return;

            string dir = _romDirBox.Text;
            string[] images = _partitions.SelectedItems
                .Cast<string>()
                .Select(NameOf)
                .Where(n => n is not null)
                .Cast<string>()
                .ToArray();

            var devicesSelected = _devices.SelectedItems.Cast<string>().ToArray();
            string report = $"即将向 {devicesSelected.Length} 台设备依次刷入 {images.Length} 个镜像";
            if (!await ConfirmAsync("确认", report + "。会擦除并重写分区，继续？", "开始")) return;

            SetBusy(true, "刷入中…");
            int success = 0, fail = 0;
            try
            {
                foreach (string deviceLine in devicesSelected)
                {
                    string serial = deviceLine.Split(' ', 2)[0];
                    Log($"══ 设备 {serial} ══");

                    foreach (string image in images)
                    {
                        string partition;
                        if (image.Equals("init_boot.img", StringComparison.OrdinalIgnoreCase)) partition = "init_boot";
                        else if (image.Equals("vendor_boot.img", StringComparison.OrdinalIgnoreCase)) partition = "vendor_boot";
                        else partition = System.IO.Path.GetFileNameWithoutExtension(image);

                        Log($"  fastboot flash {partition} {image}");
                        ProcessResult r = await _fastboot.FlashAsync(partition, System.IO.Path.Combine(dir, image));
                        if (r.Ok) { success++; Log($"  {partition} OK"); }
                        else { fail++; Log($"  {partition} 失败：{r.Text.Trim()}"); return; }
                    }
                    Log($"  设备 {serial} 完成（成功 {success}，失败 {fail}）");
                }
            }
            finally { SetBusy(false, "就绪"); }
            Log($"批量刷入结束：成功 {success}, 失败 {fail}");
        }
    }

    private readonly Tool _tool = new();
    public BatchFlashPage() { Content = _tool.RootGrid; }
}
