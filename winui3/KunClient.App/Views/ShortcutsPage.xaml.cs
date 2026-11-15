// ─────────────────────────────────────────────────────────────────────────────
//  ShortcutsPage —— 快捷指令（adb shell + fastboot 顺序执行 · 失败即中止）
//    · 文本导出口径与 Qt 版快捷指令模型一致；内部走同一套 ShortcutModel 解析
//    · 执行器：StepFn 注入；adb/fastboot 失败即中止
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

public sealed partial class ShortcutsPage : Page
{
    private sealed class Tool : ToolShell
    {
        private readonly Adb _adb = new();
        private readonly Fastboot _fastboot = new();
        private readonly ListBox _list = new() { SelectionMode = SelectionMode.Single, MinHeight = 220 };

        private readonly IReadOnlyList<Shortcut> _defaults = new[]
        {
            new Shortcut("读取 GPT", new[] { "常用" }, new List<ShortcutStep> { new(ShortcutAction.Connect), new(ShortcutAction.ReadGpt) }),
            new Shortcut("等待 5 秒", new List<string>(), new List<ShortcutStep> { new(ShortcutAction.Wait, "5") }),
        };

        public Tool() : base("快捷指令", "一串步骤按顺序跑完 · 失败即中止（与 Qt ShortcutRunner 同口径）")
        {
            _adb.OnLine += line => Log("[adb] " + line);
            _fastboot.OnLine += line => Log("[fastboot] " + line);
            Loaded();
        }

        protected override void BuildLeft(StackPanel panel)
        {
            panel.Children.Add(new TextBlock
            {
                Text = "指令列表",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            panel.Children.Add(_list);
            _list.SelectionChanged += (_, _) => UpdateDetails();

            var run = new Button { Content = "运行选中指令", HorizontalAlignment = HorizontalAlignment.Stretch };
            run.Click += async (_, _) => await RunAsync();
            panel.Children.Add(run);

            var export = new Button { Content = "导出快捷指令到桌面", HorizontalAlignment = HorizontalAlignment.Stretch };
            export.Click += (_, _) => Export();
            panel.Children.Add(export);
        }

        private void Loaded()
        {
            foreach (var shortcut in _defaults)
                _list.Items.Add(shortcut.Name);
            if (_list.Items.Count > 0) _list.SelectedIndex = 0;
            UpdateDetails();
        }

        private void UpdateDetails()
        {
            string? name = _list.SelectedItem as string;
            if (name is null) return;
            Log($"已选：{name}");
        }

        private Shortcut? SelectedShortcut =>
            _defaults.FirstOrDefault(s => s.Name == (_list.SelectedItem as string));

        private async Task RunAsync()
        {
            Shortcut? shortcut = SelectedShortcut;
            if (shortcut is null) { Log("未选中指令"); return; }
            if (!await RequireLicenseAsync($"快捷指令：{shortcut.Name}")) return;

            SetBusy(true, $"运行：{shortcut.Name}");
            try
            {
                foreach (ShortcutStep step in shortcut.Steps)
                {
                    Log($"步骤：{ShortcutModel.DescribeStep(step)}");
                    string? error = await ExecuteStepAsync(step);
                    if (error is not null) { Log($"失败：{error}"); SetBusy(false, "就绪"); return; }
                }
                Log("指令完成");
            }
            finally { SetBusy(false, "就绪"); }
        }

        private async Task<string?> ExecuteStepAsync(ShortcutStep step)
        {
            if (step.Action == ShortcutAction.Connect)
            {
                if (!_adb.IsAvailable) return "未找到 adb";
                var devices = await _adb.ListDevicesAsync();
                if (devices.Count == 0) return "未检测到 adb 设备";
                Log($"设备：{devices[0].Serial}");
                return null;
            }
            if (step.Action == ShortcutAction.ReadGpt)
            {
                ProcessResult r = await _adb.ShellAsync("ls /dev/block/by-name/boot");
                return r.Ok ? null : ("读取 boot 失败：" + r.Text.Trim());
            }
            if (step.Action == ShortcutAction.Wait)
            {
                if (int.TryParse(step.Parameter, out int secs) && secs > 0)
                    await Task.Delay(secs * 1000);
                return null;
            }
            if (step.Action == ShortcutAction.Reboot)
            {
                string mode = step.Parameter?.Trim().ToLowerInvariant() ?? "";
                if (mode == "edl")
                {
                    ProcessResult r = await _adb.RawAsync(new[] { "reboot", "edl" }, TimeSpan.FromSeconds(10));
                    return r.Ok ? null : r.Text.Trim();
                }
                ProcessResult rr = await _adb.RawAsync(new[] { "reboot" }, TimeSpan.FromSeconds(10));
                return rr.Ok ? null : rr.Text.Trim();
            }
            return $"此步骤（{step.Action}）尚未接入";
        }

        private void Export()
        {
            string desk = Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory);
            string path = System.IO.Path.Combine(desk, $"kunclient-shortcuts-{DateTime.Now:yyyyMMdd-HHmmss}.txt");
            var sb = new StringBuilder();
            sb.AppendLine("KunClient 快捷指令导出");
            sb.AppendLine();
            foreach (var s in _defaults)
            {
                sb.AppendLine($"# {s.Name}");
                foreach (string line in ShortcutModel.DescribePlan(s)) sb.AppendLine("  " + line);
                sb.AppendLine("  -> " + ShortcutModel.Format(s));
                sb.AppendLine();
            }
            File.WriteAllText(path, sb.ToString(), new UTF8Encoding(false));
            Log("已导出：" + path);
        }
    }

    private readonly Tool _tool = new();
    public ShortcutsPage() { Content = _tool.RootGrid; }
}
