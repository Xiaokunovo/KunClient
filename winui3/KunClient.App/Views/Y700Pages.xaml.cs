// ─────────────────────────────────────────────────────────────────────────────
//  Y700 页（Y700 = Lenovo Legion Y700 游戏手机/平板）
//    · Y700RootPage：检测设备 → 通过 adb 读 system 分区属性（只读；非破坏性）
//        （原 Qt 版未实现该页；WinUI 3 实现：设备信息 + adb shell 授权 + 一键 BootMode 切换）
//    · Y700DownloadPage：固件下载
//        （原 Qt 版空；占位 + 提示去官网）
// ─────────────────────────────────────────────────────────────────────────────
using System.Linq;
using System.Threading.Tasks;
using KunClient.WinUI.Engine;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

public sealed partial class Y700RootPage : Page
{
    private sealed class Tool : ToolShell
    {
        private readonly Adb _adb = new();
        private readonly TextBlock _info = new();

        public Tool() : base("Y700 一键 Root", "adb shell 检查设备状态（只读；非完整 root，Root 需要解锁 bootloader）")
        {
            _adb.OnLine += line => Log("[adb] " + line);
            
        }

        protected override void BuildLeft(StackPanel panel)
        {
            panel.Children.Add(new TextBlock
            {
                Text = "设备信息",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            _info.Text = "点击下方按钮检测";
            _info.FontFamily = new FontFamily("Consolas");
            _info.TextWrapping = TextWrapping.Wrap;
            panel.Children.Add(_info);

            var refresh = new Button { Content = "读取设备属性", HorizontalAlignment = HorizontalAlignment.Stretch };
            refresh.Click += async (_, _) => await RefreshAsync();
            panel.Children.Add(refresh);

            var reboot = new Button { Content = "adb reboot bootloader", HorizontalAlignment = HorizontalAlignment.Stretch };
            reboot.Click += async (_, _) =>
            {
                if (!await RequireLicenseAsync("adb reboot bootloader")) return;
                ProcessResult r = await _adb.RawAsync(new[] { "reboot", "bootloader" }, TimeSpan.FromSeconds(10));
                Log(r.Ok ? "已重启到 Bootloader" : "重启失败：" + r.Text.Trim());
            };
            panel.Children.Add(reboot);

            panel.Children.Add(new Border { Height = 1, Background = (Brush)Application.Current.Resources["DividerBrush"] });
            panel.Children.Add(new TextBlock
            {
                Text = "Root 提示",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            panel.Children.Add(new TextBlock
            {
                FontSize = 11,
                TextWrapping = TextWrapping.Wrap,
                Foreground = (Brush)Application.Current.Resources["TextMutedBrush"],
                Text = "Y700 Root 需要先解锁 bootloader（fastboot flashing unlock），然后进入 fastboot 刷入"
                    + " Magisk boot.img（Magisk 官网下载）。本页不自动执行（非破坏性操作需要用户明确选择镜像）。",
            });
        }

        private async Task RefreshAsync()
        {
            if (!_adb.IsAvailable) { _info.Text = "未找到 adb"; Log("adb 不可用"); return; }

            _info.Text = "读取中…";
            var devices = await _adb.ListDevicesAsync();
            if (devices.Count == 0) { _info.Text = "未检测到 adb 设备"; Log("未找到设备"); return; }

            _info.Text = "读取中…";
            var props = await _adb.GetAllPropsAsync();
            string[] keys = { "ro.product.brand", "ro.product.model", "ro.build.version.release", "ro.build.version.sdk",
                "ro.boot.verified", "ro.boot.verifiedbooter" };
            var lines = keys.Select(k => $"{k}={(props.TryGetValue(k, out var v) ? v : "-")}");
            _info.Text = string.Join("\n", lines);
            Log($"设备信息已读入（{devices[0].Serial}）");
        }
    }

    private readonly Tool _tool = new();
    public Y700RootPage() { Content = _tool.RootGrid; }
}

public sealed partial class Y700DownloadPage : Page
{
    private sealed class Tool : ToolShell
    {
        public Tool() : base("Y700 固件下载", "从 Lenovo 官方/固件站下载（需登录；链接随型号变化）") { }

        protected override void BuildLeft(StackPanel panel)
        {
            panel.Children.Add(new TextBlock
            {
                Text = "固件下载说明",
                FontSize = 12,
                Foreground = (Brush)Application.Current.Resources["TextFaintBrush"],
            });
            panel.Children.Add(new TextBlock
            {
                FontSize = 11,
                TextWrapping = TextWrapping.Wrap,
                Foreground = (Brush)Application.Current.Resources["TextMutedBrush"],
                Text = "Y700 固件不在应用内提供直连下载（版权与版本随 Lenovo 变更）。请通过：\n"
                    + "1) Lenovo 官方渠道：BIOS 连续按 F10 进入固件菜单后按屏幕提示下载对应型号固件\n"
                    + "2) 或手动下载 services-package.zip → 用 OTA 卡刷 / fastboot flash 完整包\n"
                    + "3) 需要专业支持：联系 Lenovo Legion 售后 / 官方服务点",
            });
            panel.Children.Add(new Border { Height = 1, Background = (Brush)Application.Current.Resources["DividerBrush"] });

            var open = new Button { Content = "打开 Lenovo 官方服务下载页…", HorizontalAlignment = HorizontalAlignment.Stretch };
            open.Click += async (_, _) =>
            {
                var uri = new Uri("https://pcsupport.lenovo.com/cn/zh/downloads");
                bool ok = await Windows.System.Launcher.LaunchUriAsync(uri);
                Log(ok ? "已打开浏览器" : "打开浏览器失败（请手动访问 https://pcsupport.lenovo.com/cn/zh/downloads）");
            };
            panel.Children.Add(open);
        }
    }

    private readonly Tool _tool = new();
    public Y700DownloadPage() { Content = _tool.RootGrid; }
}
