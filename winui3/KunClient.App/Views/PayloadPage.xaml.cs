// ─────────────────────────────────────────────────────────────────────────────
//  PayloadPage —— OTA payload.bin 解析 + 分区提取（Qt PayloadPage 移植）
//    · 支持 CrAU（标准 OTA DeltaArchiveManifest）：inspect 列分区，Extract 按 manifest 重建
//      REPLACE/ZERO/DISCARD 完整；REPLACE_BZ/XZ/ZSTD 解压走 Windows 自带 bsdtar
//    · 增量包（SOURCE_COPY/BSDIFF 等）只列出来、提取时报错说明原因（不做半吊子）
//    · 非 CrAU 时回落 PayloadConverter 头扫描脚本（flash_all.sh 骨架）
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Linq;
using System.Text;
using System.Threading.Tasks;
using System.Collections.Generic;
using KunClient.WinUI.Engine;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

public sealed partial class PayloadPage : Page
{
    private sealed class Tool : ToolShell
    {
        private readonly TextBox _payloadBox = new() { PlaceholderText = "payload.bin / .zip 解包后的 payload.bin", IsReadOnly = true };
        private readonly ListBox _partitions = new() { SelectionMode = SelectionMode.Multiple, MinHeight = 300, FontFamily = new FontFamily("Consolas"), FontSize = 12 };
        private readonly TextBox _saveDirBox = new() { PlaceholderText = "提取目录（默认：payload.bin 同目录/extracted）", IsReadOnly = true };
        private readonly TextBlock _info = new() { FontSize = 11, Foreground = (Brush)Application.Current.Resources["TextMutedBrush"] };

        private string? _payload;
        private string? _saveDir;
        private IReadOnlyList<PayloadPartitionInfo> _partitionInfos = new List<PayloadPartitionInfo>();

        public Tool() : base("Payload", "OTA payload.bin 解析与分区提取 · 全本地（bsdtar 解压，Win10+ 自带）") { }

        protected override void BuildLeft(StackPanel panel)
        {
            var payloadRow = new Grid { ColumnSpacing = 6 };
            payloadRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            payloadRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            _payloadBox.VerticalAlignment = VerticalAlignment.Center;
            payloadRow.Children.Add(_payloadBox);
            Grid.SetColumn(_payloadBox, 0);
            var browse = new Button { Content = "选择…", VerticalAlignment = VerticalAlignment.Center };
            browse.Click += async (_, _) => await PickAsync();
            payloadRow.Children.Add(browse);
            Grid.SetColumn(browse, 1);
            panel.Children.Add(payloadRow);

            var parse = new Button { Content = "解析 payload（manifest）", HorizontalAlignment = HorizontalAlignment.Stretch };
            parse.Click += async (_, _) => await ParseAsync();
            panel.Children.Add(parse);

            _info.Text = "未解析";
            panel.Children.Add(_info);

            panel.Children.Add(new Border { Height = 1, Background = (Brush)Application.Current.Resources["DividerBrush"] });
            panel.Children.Add(new TextBlock
            {
                Text = "分区列表（Ctrl+多选后提取）",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            panel.Children.Add(_partitions);

            var saveRow = new Grid { ColumnSpacing = 6 };
            saveRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            saveRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            saveRow.Children.Add(_saveDirBox);
            var save = new Button { Content = "另存目录…", VerticalAlignment = VerticalAlignment.Center };
            save.Click += async (_, _) => await PickSaveDirAsync();
            saveRow.Children.Add(save);
            Grid.SetColumn(save, 1);
            panel.Children.Add(saveRow);

            var extractSelected = new Button { Content = "提取选中分区", HorizontalAlignment = HorizontalAlignment.Stretch };
            extractSelected.Click += async (_, _) => await ExtractAsync(selectedOnly: true);
            panel.Children.Add(extractSelected);

            var extractAll = new Button
            {
                Content = "提取全部",
                Background = (Brush)Application.Current.Resources["AccentBrush"],
                Foreground = (Brush)Application.Current.Resources["AccentTextBrush"],
                HorizontalAlignment = HorizontalAlignment.Stretch,
            };
            extractAll.Click += async (_, _) => await ExtractAsync(selectedOnly: false);
            panel.Children.Add(extractAll);
        }

        private async Task PickAsync()
        {
            var picker = new Windows.Storage.Pickers.FileOpenPicker();
            picker.FileTypeFilter.Add(".bin");
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var file = await picker.PickSingleFileAsync();
            if (file is null) return;
            _payload = file.Path;
            _payloadBox.Text = file.Path;
            _saveDir = null;
            _saveDirBox.Text = "";
            Log($"选择 payload：{System.IO.Path.GetFileName(file.Path)}（{FormatSize(new FileInfo(file.Path).Length)}）");
        }

        private async Task ParseAsync()
        {
            string? path = _payload;
            if (string.IsNullOrWhiteSpace(path) || !File.Exists(path)) { Log("请选择有效的 payload.bin"); return; }

            _partitions.Items.Clear();
            _partitionInfos = new List<PayloadPartitionInfo>();
            SetBusy(true, "解析中…");
            try
            {
                if (!PayloadParser.IsCrAu(path))
                {
                    // 回退：头扫描 + 脚本骨架（与 Qt 「非 CrAU」分支对齐）
                    string outDir = System.IO.Path.Combine(Path.GetDirectoryName(path)!, "extracted");
                    Directory.CreateDirectory(outDir);
                    if (PayloadConverter.TryHeaderFallback(path, outDir, out string? err))
                        Log($"[Payload] 非 CrAU 包：已生成 flash_all.sh（{outDir}）。分区名仅供参考，未拿到 offset/length。");
                    else
                        Log("[Payload] 解析失败：" + err);
                    _info.Text = "非 CrAU 包（已回落头扫描）";
                    _partitions.Items.Add("（非标准 OTA，无分区表）");
                    return;
                }

                var sw = System.Diagnostics.Stopwatch.StartNew();
                bool ok = PayloadParser.Inspect(path, out PayloadInfo? info, out string? error);
                if (!ok || info is null) { Log("[Payload] 解析失败：" + error); _info.Text = "解析失败"; return; }

                _partitionInfos = info.Partitions;
                foreach (PayloadPartitionInfo p in info.Partitions)
                    _partitions.Items.Add($"{p.Name,-28} {FormatSize((long)p.Size),10}  ({p.OperationCount} ops)");

                _info.Text = $"文件: {System.IO.Path.GetFileName(path)}   分区数: {info.Partitions.Count}   总大小: {FormatSize((long)info.FileSize)}";
                Log($"[Payload] 解析完成：{info.Partitions.Count} 个分区，manifest {info.ManifestSize} 字节，数据区起点 0x{info.DataOffset:X}（{sw.ElapsedMilliseconds} ms）");
                foreach (PayloadPartitionInfo p in info.Partitions)
                    Log($"  · {p.Name}  {FormatSize((long)p.Size)}  ({p.OperationCount} 个操作)");
            }
            finally { SetBusy(false, "就绪"); }
        }

        private async Task PickSaveDirAsync()
        {
            var picker = new Windows.Storage.Pickers.FolderPicker();
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            picker.FileTypeFilter.Add("*");
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var folder = await picker.PickSingleFolderAsync();
            if (folder is null) return;
            _saveDir = folder.Path;
            _saveDirBox.Text = folder.Path;
            Log($"提取目录：{folder.Path}");
        }

        private async Task ExtractAsync(bool selectedOnly)
        {
            string? path = _payload;
            if (string.IsNullOrWhiteSpace(path) || !File.Exists(path)) { Log("请先解析 payload"); return; }
            if (_partitionInfos.Count == 0) { Log("请先解析 payload"); return; }

            List<string> names;
            if (selectedOnly)
            {
                names = _partitions.SelectedItems.Cast<string>()
                    .Select(s => s.Split(new[] { ' ' }, StringSplitOptions.RemoveEmptyEntries)[0])
                    .ToList();
                if (names.Count == 0) { Log("未选中分区"); return; }
            }
            else names = _partitionInfos.Select(p => p.Name).ToList();

            string outDir = _saveDir ?? System.IO.Path.Combine(Path.GetDirectoryName(path)!, "extracted");
            Directory.CreateDirectory(outDir);
            if (!await RequireLicenseAsync($"Payload 提取（{names.Count} 个分区）")) return;

            SetBusy(true, $"提取 {names.Count} 个分区…");
            try
            {
                var progress = new Progress<(int Percent, string Message)>(p =>
                    SetBusy(true, $"{p.Message}（{p.Percent}%）"));

                List<string> extractedNames = new List<string>();
                string? extractError = null;
                bool ok = await Task.Run(() => PayloadParser.Extract(path, outDir, names,
                    out extractedNames, out extractError, progress, cancel: null));
                if (ok)
                {
                    FlashHistory.Append("payload", "提取 " + (extractedNames?.Count ?? 0) + " 个分区 -> " + outDir, "ok");
                    Log($"[Payload] 提取完成：{extractedNames?.Count ?? 0} 个分区 → {outDir}");
                    if (extractedNames is not null)
                        foreach (string e in extractedNames) Log($"  · {System.IO.Path.Combine(outDir, e)}");
                }
                else
                {
                    Log("[Payload] 提取失败：" + extractError);
                    FlashHistory.Append("payload", $"提取 {names.Count} 个分区失败", "fail");
                }
            }
            finally { SetBusy(false, "就绪"); }
        }

        private static string FormatSize(long bytes)
        {
            if (bytes < 1024) return bytes + " B";
            if (bytes < 1024 * 1024) return $"{bytes / 1024.0:0.0} KB";
            if (bytes < 1024L * 1024 * 1024) return $"{bytes / 1024.0 / 1024.0:0.0} MB";
            return $"{bytes / 1024.0 / 1024.0 / 1024.0:0.00} GB";
        }
    }

    private readonly Tool _tool = new();
    public PayloadPage() { Content = _tool.RootGrid; }
}
