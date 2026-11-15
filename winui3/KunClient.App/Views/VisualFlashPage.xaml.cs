// ─────────────────────────────────────────────────────────────────────────────
//  VisualFlashPage —— 可视刷写（Qt VisualFlashPage 移植）
//    · adb root → dd 读磁盘头 → 纯 C# GPT 解析（512/4096）：分区表可视化
//    · 备份 GPT / 恢复 GPT / 生成 rawprogram0.xml / 导出选中分区
//    · 刷入选中分区：选本地镜像文件，逐个 fastboot flash
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Linq;
using System.Text;
using System.Threading.Tasks;
using System.Collections.Generic;
using System.Xml.Linq;
using KunClient.WinUI.Engine;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

public sealed partial class VisualFlashPage : Page
{
    private sealed class Tool : ToolShell
    {
        private readonly ListBox _list = new()
        {
            SelectionMode = SelectionMode.Multiple,
            MinHeight = 300,
            FontFamily = new FontFamily("Consolas"),
            FontSize = 12,
        };

        private readonly TextBlock _deviceInfo = new() { FontSize = 11, TextWrapping = TextWrapping.Wrap };
        private readonly TextBlock _gptInfo = new() { FontSize = 11, TextWrapping = TextWrapping.Wrap };
        private readonly TextBlock _progressText = new() { FontSize = 11, Text = "就绪" };

        private string? _disk;
        private int _sectorSize = 512;
        private byte[]? _gptHead;
        private IReadOnlyList<GptEntryInfo> _partitions = new List<GptEntryInfo>();

        public Tool() : base("可视刷写", "adb root 读 GPT · 分区表可视化 · 备份/恢复 GPT · rawprogram 导出 · fastboot 逐分区刷入")
        {
            _deviceInfo.Text = "设备：未检测";
            _gptInfo.Text = "GPT：未读取";
        }

        protected override void BuildLeft(StackPanel panel)
        {
            panel.Children.Add(_deviceInfo);
            panel.Children.Add(_gptInfo);

            var read = new Button
            {
                Content = "读取 GPT（adb root + dd）",
                Background = (Brush)Application.Current.Resources["AccentBrush"],
                Foreground = (Brush)Application.Current.Resources["AccentTextBrush"],
                HorizontalAlignment = HorizontalAlignment.Stretch,
            };
            read.Click += async (_, _) => await ReadGptAsync();
            panel.Children.Add(read);

            panel.Children.Add(new TextBlock
            {
                Text = "分区（Ctrl+多选）",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
                Margin = new Thickness(0, 8, 0, 0),
            });
            panel.Children.Add(_list);

            panel.Children.Add(new Border { Height = 1, Background = (Brush)Application.Current.Resources["DividerBrush"] });
            panel.Children.Add(new TextBlock
            {
                Text = "GPT 操作",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            var backup = new Button { Content = "备份 GPT 到 .bin", HorizontalAlignment = HorizontalAlignment.Stretch };
            backup.Click += (_, _) => BackupGptAsync();
            panel.Children.Add(backup);
            var restore = new Button { Content = "用备份恢复 GPT…", HorizontalAlignment = HorizontalAlignment.Stretch };
            restore.Click += (_, _) => _ = RestoreGptAsync();
            panel.Children.Add(restore);
            var rawprogram = new Button { Content = "生成 rawprogram0.xml", HorizontalAlignment = HorizontalAlignment.Stretch };
            rawprogram.Click += (_, _) => GenerateRawprogramAsync();
            panel.Children.Add(rawprogram);

            panel.Children.Add(new Border { Height = 1, Background = (Brush)Application.Current.Resources["DividerBrush"] });
            panel.Children.Add(new TextBlock
            {
                Text = "分区导出 / 刷入",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            var pull = new Button { Content = "导出选中分区到目录…", HorizontalAlignment = HorizontalAlignment.Stretch };
            pull.Click += (_, _) => _ = ExportSelectedAsync();
            panel.Children.Add(pull);
            var reboot = new Button { Content = "adb reboot bootloader（进 fastboot）", HorizontalAlignment = HorizontalAlignment.Stretch };
            reboot.Click += async (_, _) =>
            {
                var adb = new Adb();
                if (!adb.IsAvailable) { Log("未找到 adb"); return; }
                ProcessResult r = await adb.RawAsync(new[] { "reboot", "bootloader" }, TimeSpan.FromSeconds(10));
                Log(r.Ok ? "已重启到 bootloader" : "重启失败：" + r.Text.Trim());
            };
            panel.Children.Add(reboot);
            var flash = new Button { Content = "刷入选中分区（选镜像目录）", HorizontalAlignment = HorizontalAlignment.Stretch };
            flash.Click += (_, _) => _ = FlashSelectedAsync();
            panel.Children.Add(flash);

            panel.Children.Add(new Border { Height = 1, Background = (Brush)Application.Current.Resources["DividerBrush"] });
            panel.Children.Add(_progressText);
        }

        private async Task ReadGptAsync()
        {
            _list.Items.Clear();
            _partitions = new List<GptEntryInfo>();
            _gptHead = null;

            var adb = new Adb();
            if (!adb.IsAvailable) { Log("未找到 adb（tools/adb.exe 或 KUNCLIENT_ADB）"); return; }

            SetBusy(true, "读取 GPT…");
            try
            {
                var gpt = new GptAdb(adb, line => Log(line));

                var detect = await gpt.DetectDiskAsync();
                _disk = detect?.Disk;
                if (_disk is null)
                {
                    Log("无法定位整盘节点。请确认设备已 root 且 /dev/block/by-name/ 可读。");
                    _deviceInfo.Text = "设备：未识别磁盘";
                    return;
                }
                _deviceInfo.Text = $"设备：{_disk}";

                byte[]? head = await gpt.ReadHeadAsync(_disk);
                if (head is null) { Log("读取磁盘头失败（需要 root/su）"); return; }

                int ss = GptParser.SniffSectorSize(head);
                if (ss == 0) { Log("没有在头里找到 “EFI PART” 签名——可能不是 GPT 磁盘或读取偏移错误"); return; }
                _sectorSize = ss;
                _gptHead = head;
                Log($"[GPT] 扇区大小：{ss}");

                List<GptEntryInfo> entries = GptParser.ParseGpt(head, ss);
                _partitions = entries;
                _gptInfo.Text = $"GPT：{entries.Count} 个分区（扇区 {_sectorSize}）";
                foreach (GptEntryInfo e in entries)
                    _list.Items.Add($"{e.Name,-24} LBA {e.FirstLba,-10} size {FormatSize((long)e.SizeBytes)}");
                Log($"[GPT] 解析到 {entries.Count} 个分区");
            }
            catch (Exception ex)
            {
                Log("读取 GPT 失败：" + ex.Message);
            }
            finally { SetBusy(false, "就绪"); }
        }

        private async void BackupGptAsync()
        {
            if (_gptHead is null) { Log("请先读取 GPT"); return; }
            var picker = new Windows.Storage.Pickers.FileSavePicker
            {
                SuggestedFileName = "gpt-backup.bin",
                DefaultFileExtension = ".bin",
            };
            picker.FileTypeChoices.Add("分区表备份", new List<string> { ".bin" });
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var file = await picker.PickSaveFileAsync();
            if (file is null) return;

            await File.WriteAllBytesAsync(file.Path, _gptHead);
            Log($"[GPT] 已备份到 {file.Path}");
        }

        private async Task RestoreGptAsync()
        {
            var picker = new Windows.Storage.Pickers.FileOpenPicker();
            picker.FileTypeFilter.Add(".bin");
            picker.FileTypeFilter.Add("*");
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var file = await picker.PickSingleFileAsync();
            if (file is null) return;

            byte[] data = await File.ReadAllBytesAsync(file.Path);
            if (!await ConfirmAsync("恢复 GPT",
                $"将用 {file.Path} 覆盖 {System.IO.Path.GetFileName(file.Path)} 的磁盘头（约 24 KB）。\n这是破坏性操作。", "恢复"))
                return;
            if (!await RequireLicenseAsync("恢复 GPT")) return;
            if (_disk is null) { Log("请先读取一次 GPT（需要磁盘节点）"); return; }

            var adb = new Adb();
            var gpt = new GptAdb(adb, line => Log(line));
            SetBusy(true, "恢复 GPT…");
            try { bool ok = await gpt.WriteHeadAsync(_disk, data, _sectorSize); Log(ok ? "[GPT] 恢复完成" : "[GPT] 恢复失败"); }
            finally { SetBusy(false, "就绪"); }
        }

        private async void GenerateRawprogramAsync()
        {
            if (_partitions.Count == 0) { Log("请先读取 GPT"); return; }

            var xml = new XDocument(
                new XElement("data",
                    new XElement("program",
                        new XAttribute("size_in_KB", 10 * 1024),
                        new XAttribute("physical_partition_number", 0),
                        new XAttribute("partofsinglelun", "true"),
                        new XAttribute("SECTOR_SIZE_IN_BYTES", _sectorSize),
                        new XAttribute("file_sector_offset", 0),
                        new XAttribute("num_partition_sectors", 33),
                        new XAttribute("part_name", "PrimaryGPT"),
                        new XAttribute("filename", "gpt_main0.bin"),
                        new XAttribute("label", "PrimaryGPT")),
                    _partitions.Where(p => !p.Name.StartsWith("PrimaryGPT", StringComparison.OrdinalIgnoreCase))
                        .Select(p => new XElement("program",
                            new XAttribute("size_in_KB", ((p.LastLba - p.FirstLba + 1) * (ulong)_sectorSize / 1024).ToString()),
                            new XAttribute("physical_partition_number", 0),
                            new XAttribute("partofsinglelun", "true"),
                            new XAttribute("SECTOR_SIZE_IN_BYTES", _sectorSize),
                            new XAttribute("file_sector_offset", p.FirstLba),
                            new XAttribute("num_partition_sectors", p.LastLba - p.FirstLba + 1),
                            new XAttribute("part_name", "0"),
                            new XAttribute("filename", p.Name + ".bin"),
                            new XAttribute("label", p.Name)))));

            var picker = new Windows.Storage.Pickers.FileSavePicker
            {
                SuggestedFileName = "rawprogram0.xml",
                DefaultFileExtension = ".xml",
            };
            picker.FileTypeChoices.Add("rawprogram", new List<string> { ".xml" });
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var file = await picker.PickSaveFileAsync();
            if (file is null) return;

            await File.WriteAllTextAsync(file.Path, xml.ToString(), new UTF8Encoding(false));
            Log($"[GPT] rawprogram 已生成：{file.Path}");
        }

        private async Task ExportSelectedAsync()
        {
            List<GptEntryInfo> targets = SelectedPartitions();
            if (targets.Count == 0) { Log("未选中分区"); return; }
            if (_disk is null) { Log("请先读取 GPT"); return; }

            var picker = new Windows.Storage.Pickers.FolderPicker();
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            picker.FileTypeFilter.Add("*");
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var folder = await picker.PickSingleFolderAsync();
            if (folder is null) return;

            var adb = new Adb();
            var gpt = new GptAdb(adb, line => Log(line));
            int idx = 0;
            foreach (GptEntryInfo p in targets)
            {
                idx++;
                SetProgress(idx * 100 / targets.Count);
                string dest = System.IO.Path.Combine(folder.Path, p.Name + ".img");
                Log($"[GPT] 导出 {p.Name} → {dest}");
                bool ok = await gpt.PullPartitionAsync(_disk, p, dest, _sectorSize);
                if (!ok) { Log($"[GPT] {p.Name} 导出失败，终止"); return; }
            }
            Log("[GPT] 导出完成");
        }

        private async Task FlashSelectedAsync()
        {
            List<GptEntryInfo> targets = SelectedPartitions();
            if (targets.Count == 0) { Log("未选中分区"); return; }

            var picker = new Windows.Storage.Pickers.FolderPicker();
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            picker.FileTypeFilter.Add("*");
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var folder = await picker.PickSingleFolderAsync();
            if (folder is null) return;

            if (!await RequireLicenseAsync($"fastboot 逐分区刷入 {targets.Count} 个分区")) return;

            var fastboot = new Fastboot();
            List<FastbootDevice> devices = await fastboot.ListDevicesAsync();
            if (devices.Count == 0) { Log("未检测到 fastboot 设备（先 adb reboot bootloader）"); return; }

            int idx = 0;
            foreach (GptEntryInfo p in targets)
            {
                idx++;
                string img = System.IO.Path.Combine(folder.Path, p.Name + ".img");
                if (!File.Exists(img))
                {
                    // 再试 <name>.bin（有些包用 .bin）
                    string alt = System.IO.Path.Combine(folder.Path, p.Name + ".bin");
                    if (File.Exists(alt)) img = alt; else { Log($"  跳过 {p.Name}：目录没有同名镜像"); continue; }
                }
                Log($"$ fastboot flash {p.Name} {Path.GetFileName(img)}");
                ProcessResult r = await fastboot.FlashAsync(p.Name, img, TimeSpan.FromMinutes(30));
                if (r.Ok) Log($"  {p.Name} OK");
                else { Log($"  {p.Name} 失败：" + r.Text.Trim()); return; }
                SetProgress(idx * 100 / targets.Count);
            }
            Log("[可视刷写] 刷入完成");
        }

        private List<GptEntryInfo> SelectedPartitions()
        {
            return _list.SelectedItems.Cast<string>()
                .Select(s => s.Split(' ', StringSplitOptions.RemoveEmptyEntries)[0])
                .Select(name => _partitions.FirstOrDefault(p =>
                    string.Equals(p.Name, name, StringComparison.OrdinalIgnoreCase)))
                .Where(p => p is not null)
                .Cast<GptEntryInfo>()
                .ToList();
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
    public VisualFlashPage() { Content = _tool.RootGrid; }
}
