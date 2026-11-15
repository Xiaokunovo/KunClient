// ─────────────────────────────────────────────────────────────────────────────
//  DeviceToolPages —— 设备工具页（每页一个 ToolShell 派生类 + Page 容器）
//    · AppManagerPage：pm list / 卸载 / 清数据 / 强停 / 安装 APK / 备份 APK
//    · FileTransferPage：ls / pull / push（本机 ↔ 设备）
//    · CommandConsolePage：raw adb shell（在 Qt 是独立"系统Shell"页）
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

// ════════════════════ AppManagerPage ════════════════════
public sealed partial class AppManagerPage : Page
{
    private sealed class Tool : ToolShell
    {
        private readonly Adb _adb = new();
        private readonly ListBox _list = new() { SelectionMode = SelectionMode.Single, MinHeight = 220 };
        private readonly TextBlock _ver = new();
        private readonly TextBlock _path = new();
        private readonly TextBox _search = new() { PlaceholderText = "搜索包名…" };
        private readonly CheckBox _showSys = new() { Content = "含系统包" };

        public Tool() : base("应用管理", "adb pm list packages · 卸载 / 清缓存 / 强停 / 安装 APK / 备份 APK")
        {
            _adb.OnLine += line => Log(line);
            Loaded();
        }

        private void Loaded() => RefreshListAsync();

        protected override void BuildLeft(StackPanel panel)
        {
            panel.Children.Add(_search);
            _search.TextChanged += async (_, _) => await RefreshListAsync();
            _showSys.Checked += async (_, _) => await RefreshListAsync();
            panel.Children.Add(_showSys);

            var refresh = new Button { Content = "刷新包列表", HorizontalAlignment = HorizontalAlignment.Stretch };
            refresh.Click += async (_, _) => await RefreshListAsync();
            panel.Children.Add(refresh);

            panel.Children.Add(new Border { Height = 1, Background = (Brush)Application.Current.Resources["DividerBrush"] });
            panel.Children.Add(new TextBlock { Text = "包列表（*点击选中*）", FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"] });
            _list.SelectionChanged += async (_, _) => await OnSelectionChangedAsync();
            panel.Children.Add(_list);

            panel.Children.Add(new TextBlock { Text = "版本", FontSize = 11,
                Foreground = (Brush)Application.Current.Resources["TextMutedBrush"] });
            _ver.Text = "-";
            _ver.FontFamily = new FontFamily("Consolas");
            panel.Children.Add(_ver);

            panel.Children.Add(new TextBlock { Text = "路径", FontSize = 11,
                Foreground = (Brush)Application.Current.Resources["TextMutedBrush"] });
            _path.Text = "-";
            _path.FontFamily = new FontFamily("Consolas");
            _path.TextWrapping = TextWrapping.Wrap;
            panel.Children.Add(_path);

            panel.Children.Add(new Border { Height = 1, Background = (Brush)Application.Current.Resources["DividerBrush"] });

            var uninstall = new Button { Content = "卸载选中", HorizontalAlignment = HorizontalAlignment.Stretch };
            uninstall.Click += async (_, _) => await DoAsync("卸载",
                () => RequireLicenseAsync($"adb uninstall {SelectedPkg}"),
                _ => _adb.UninstallAsync(SelectedPkg));
            panel.Children.Add(uninstall);

            var clear = new Button { Content = "清除选中包数据", HorizontalAlignment = HorizontalAlignment.Stretch };
            clear.Click += async (_, _) => await DoAsync("清数据",
                () => RequireLicenseAsync($"adb shell pm clear {SelectedPkg}"),
                _ => _adb.ClearDataAsync(SelectedPkg));
            panel.Children.Add(clear);

            var stop = new Button { Content = "强制停止选中应用", HorizontalAlignment = HorizontalAlignment.Stretch };
            stop.Click += async (_, _) => await DoAsync("强制停止",
                () => Task.FromResult(true),
                _ => _adb.ForceStopAsync(SelectedPkg));
            panel.Children.Add(stop);

            var install = new Button { Content = "安装 APK…", HorizontalAlignment = HorizontalAlignment.Stretch };
            install.Click += async (_, _) => await InstallAsync();
            panel.Children.Add(install);

            var backup = new Button { Content = "备份选中 APK 到桌面", HorizontalAlignment = HorizontalAlignment.Stretch };
            backup.Click += async (_, _) => await BackupAsync();
            panel.Children.Add(backup);
        }

        private string? SelectedPkg => _list.SelectedItem as string;

        private async Task RefreshListAsync()
        {
            _list.Items.Clear();
            if (!_adb.IsAvailable) { _list.Items.Add("未找到 adb（tools/adb.exe 或 KUNCLIENT_ADB）"); Log("adb 不可用"); return; }
            _list.Items.Add("正在读取包列表…");
            bool showSystem = _showSys.IsChecked == true;
            string needle = (_search.Text ?? "").Trim().ToLowerInvariant();
            var packages = await _adb.ListPackagesAsync(showSystem);
            if (needle.Length > 0) packages = packages.Where(p => p.Contains(needle, StringComparison.OrdinalIgnoreCase)).ToList();

            _list.Items.Clear();
            if (packages.Count == 0) { _list.Items.Add("（无匹配包）"); return; }

            foreach (string p in packages) _list.Items.Add(p);
            Log($"列出 {packages.Count} 个包");
        }

        private async Task OnSelectionChangedAsync()
        {
            string? pkg = SelectedPkg;
            if (pkg is null) { _ver.Text = "-"; _path.Text = "-"; return; }
            _ver.Text = "查询中…";
            _path.Text = "查询中…";

            string ver = await _adb.GetPackageVersionAsync(pkg);
            _ver.Text = ver.Length == 0 ? "（未安装/读取不到）" : ver;

            string path = await _adb.GetPackageApkPathAsync(pkg);
            _path.Text = path.Length == 0 ? "（读取不到）" : path;
        }

        private async Task DoAsync(string name, Func<Task<bool>> licenseCheck, Func<Unit, Task<ProcessResult>> action)
        {
            string? pkg = SelectedPkg;
            if (pkg is null) { Log("未选中包"); return; }

            if (!await licenseCheck()) return;

            SetBusy(true, $"{name} {pkg}…");
            ProcessResult r = await action(new Unit());
            SetBusy(false, r.Ok ? "就绪" : "失败");
            Log(r.Ok ? $"{name} {pkg} OK" : $"{name} 失败：{r.Text.Trim()}");
            if (r.Ok && name == "卸载") await RefreshListAsync();
        }

        private readonly struct Unit { }

        private async Task InstallAsync()
        {
            var picker = new Windows.Storage.Pickers.FileOpenPicker();
            picker.FileTypeFilter.Add(".apk");
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var file = await picker.PickSingleFileAsync();
            if (file is null) return;

            if (!await RequireLicenseAsync("安装 APK")) return;
            SetBusy(true, $"安装 {System.IO.Path.GetFileName(file.Path)}…");
            ProcessResult r = await _adb.InstallAsync(file.Path);
            SetBusy(false, r.Ok ? "就绪" : "失败");
            Log(r.Ok ? "安装成功" : $"安装失败：{r.Text.Trim()}");
            await RefreshListAsync();
        }

        private async Task BackupAsync()
        {
            string? pkg = SelectedPkg;
            if (pkg is null) { Log("未选中包"); return; }
            string path = await _adb.GetPackageApkPathAsync(pkg);
            if (string.IsNullOrEmpty(path)) { Log($"pm path {pkg} 返回空，无法备份"); return; }
            if (!await RequireLicenseAsync($"adb pull {path}")) return;

            string dest = System.IO.Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory), pkg + ".apk");
            SetBusy(true, $"备份 {pkg}…");
            ProcessResult r = await _adb.PullAsync(path, dest);
            SetBusy(false, r.Ok ? "就绪" : "失败");
            Log(r.Ok ? $"已备份到 {dest}" : $"备份失败：{r.Text.Trim()}");
        }
    }

    private readonly Tool _tool = new();
    public AppManagerPage() { Content = _tool.RootGrid; }
}

// ════════════════════ FileTransferPage ════════════════════
public sealed partial class FileTransferPage : Page
{
    private sealed class Tool : ToolShell
    {
        private readonly Adb _adb = new();
        private readonly ListBox _list = new() { SelectionMode = SelectionMode.Single, MinHeight = 220 };
        private readonly TextBox _remote = new() { Text = "/sdcard", PlaceholderText = "远程目录" };
        private readonly TextBox _search = new() { PlaceholderText = "过滤文件名" };

        private readonly record struct Entry(string Name, bool IsDir);
        private readonly List<Entry> _entries = new();

        public Tool() : base("文件传输", "adb exec-out ls / pull / push（本机 ↔ 设备）")
        {
            _adb.OnLine += line => Log(line);
            Loaded();
        }

        private void Loaded() => RefreshAsync();

        protected override void BuildLeft(StackPanel panel)
        {
            panel.Children.Add(new TextBlock
            {
                Text = "远程目录",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            panel.Children.Add(_remote);
            _remote.TextChanged += async (_, _) => await RefreshAsync();

            var refresh = new Button { Content = "刷新列表", HorizontalAlignment = HorizontalAlignment.Stretch };
            refresh.Click += async (_, _) => await RefreshAsync();
            panel.Children.Add(refresh);

            panel.Children.Add(new TextBlock
            {
                Text = "过滤文件名",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            panel.Children.Add(_search);
            _search.TextChanged += (_, _) => ApplyFilter();

            panel.Children.Add(new Border { Height = 1, Background = (Brush)Application.Current.Resources["DividerBrush"] });
            _list.SelectionChanged += (_, _) => { };
            panel.Children.Add(_list);

            var pull = new Button { Content = "下载选中到桌面", HorizontalAlignment = HorizontalAlignment.Stretch };
            pull.Click += async (_, _) => await PullAsync();
            panel.Children.Add(pull);

            var push = new Button { Content = "选择本地文件传到设备…", HorizontalAlignment = HorizontalAlignment.Stretch };
            push.Click += async (_, _) => await PushAsync();
            panel.Children.Add(push);
        }

        private async Task RefreshAsync()
        {
            _list.Items.Clear();
            _entries.Clear();
            if (!_adb.IsAvailable) { _list.Items.Add("未找到 adb"); Log("adb 不可用"); return; }

            string dir = _remote.Text?.Trim() is string d && d.Length > 0 ? d : "/sdcard";
            ProcessResult r = await _adb.RawAsync(new[] { "shell", "ls", "-la", dir }, TimeSpan.FromSeconds(15));
            _list.Items.Add("读取中…");
            string needle = (_search.Text ?? "").Trim().ToLowerInvariant();

            foreach (string rawLine in r.Stdout.Split('\n'))
            {
                string line = rawLine.TrimStart();
                if (line.Length == 0) continue;
                string[] parts = line.Split(new[] { ' ' }, StringSplitOptions.RemoveEmptyEntries);
                if (parts.Length < 9) continue;
                string name = string.Join(' ', parts[8..]).Trim();
                if (name.Length == 0) continue;
                bool isDir = line.StartsWith("d", StringComparison.Ordinal);
                _entries.Add(new Entry(name, isDir));
            }

            _list.Items.Clear();
            ApplyFilter();
            Log($"列出 {_entries.Count} 项（{dir}）");
        }

        private void ApplyFilter()
        {
            string needle = (_search.Text ?? "").Trim().ToLowerInvariant();
            _list.Items.Clear();
            foreach (var e in _entries)
            {
                if (needle.Length > 0 && !e.Name.Contains(needle, StringComparison.OrdinalIgnoreCase)) continue;
                _list.Items.Add((e.IsDir ? "📁 " : "📄 ") + e.Name);
            }
            if (_list.Items.Count == 0) _list.Items.Add("（空目录/无匹配）");
        }

        private async Task PullAsync()
        {
            if (_list.SelectedItem is not string item || item.Length < 2) { Log("未选中远程文件"); return; }
            string name = item[2..];
            string dir = _remote.Text?.Trim() is string d && d.Length > 0 ? d : "/sdcard";
            string remote = (dir + "/" + name).Replace("//", "/");
            string dest = System.IO.Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory), Path.GetFileName(name));

            if (!await RequireLicenseAsync($"adb pull {remote}")) return;
            SetBusy(true, $"下载 {name}…");
            ProcessResult r = await _adb.PullAsync(remote, dest);
            SetBusy(false, r.Ok ? "就绪" : "失败");
            Log(r.Ok ? $"已下载到 {dest}" : $"下载失败：{r.Text.Trim()}");
        }

        private async Task PushAsync()
        {
            var picker = new Windows.Storage.Pickers.FileOpenPicker();
            picker.FileTypeFilter.Add("*");
            picker.SuggestedStartLocation = Windows.Storage.Pickers.PickerLocationId.Desktop;
            WinRT.Interop.InitializeWithWindow.Initialize(
                picker, WinRT.Interop.WindowNative.GetWindowHandle(((App)Microsoft.UI.Xaml.Application.Current).CurrentWindow!));
            var file = await picker.PickSingleFileAsync();
            if (file is null) return;

            string dir = _remote.Text?.Trim() is string d && d.Length > 0 ? d : "/sdcard";
            string remote = (dir + "/" + Path.GetFileName(file.Path)).Replace("//", "/");
            if (!await RequireLicenseAsync($"adb push {file.Path} {remote}")) return;
            SetBusy(true, $"推送 {Path.GetFileName(file.Path)}…");
            ProcessResult r = await _adb.PushAsync(file.Path, remote);
            SetBusy(false, r.Ok ? "就绪" : "失败");
            Log(r.Ok ? $"已推送到 {remote}" : $"推送失败：{r.Text.Trim()}");
            await RefreshAsync();
        }
    }

    private readonly Tool _tool = new();
    public FileTransferPage() { Content = _tool.RootGrid; }
}
