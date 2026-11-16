// ─────────────────────────────────────────────────────────────────────────────
//  CloudDriverPage —— 云端驱动下载页（需登录 + 订阅；/api/v2/packages/drivers）
//    · 签名层拉取驱动列表（name/size/updatedAt/url）
//    · 下载到桌面 → 校验文件大小与 API 返回的 size 一致（否则删除并报错）
//    · 「解压选中」：对 .zip / .7z 用 Windows 自带 bsdtar（tar.exe）解到桌面 KunDriver-<name>-<时间戳>
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Net.Http;
using System.Text;
using System.Text.Json;
using System.Threading.Tasks;
using System.Collections.Generic;
using KunClient.WinUI.Engine;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

public sealed partial class CloudDriverPage : Page
{
    private sealed class Tool : ToolShell
    {
        private sealed record DriverEntry(string Name, string Url, ulong Size);

        private readonly TextBlock _status = new();
        private readonly ListBox _list = new() { MinHeight = 260, SelectionMode = SelectionMode.Single };
        private readonly Button _downloadButton;
        private readonly Button _extractButton;
        private readonly List<DriverEntry> _entries = new();

        public Tool() : base("云端驱动", "云端固件/工具包 · 需登录 + 订阅 · bsdtar 解压（.zip/.7z）")
        {
            _status.Text = "点击「列出可用驱动」从 /api/v2/packages/drivers 拉取";
            _status.FontFamily = new FontFamily("Consolas");
            _status.TextWrapping = TextWrapping.Wrap;

            _downloadButton = new Button { Content = "下载选中到桌面", HorizontalAlignment = HorizontalAlignment.Stretch };
            _downloadButton.Click += async (_, _) => await DownloadSelectedAsync();
            _extractButton = new Button { Content = "解压选中到桌面（.zip/.7z）", HorizontalAlignment = HorizontalAlignment.Stretch, IsEnabled = false };
            _extractButton.Click += (_, _) => ExtractSelected();
            _list.SelectionChanged += (_, _) => SyncExtractButton();

            Loaded();
        }

        protected override void BuildLeft(StackPanel panel)
        {
            panel.Children.Add(_status);

            var load = new Button { Content = "列出可用驱动", HorizontalAlignment = HorizontalAlignment.Stretch };
            load.Click += async (_, _) => await LoadListAsync();
            panel.Children.Add(load);

            panel.Children.Add(new Border { Height = 1, Background = (Brush)UiTheme.Res["DividerBrush"] });
            panel.Children.Add(_list);
            panel.Children.Add(_downloadButton);
            panel.Children.Add(_extractButton);
        }

        private void Loaded() { /* 首次打开不自动拉取 —— 避免无意义触发签名请求 */ }

        private async Task LoadListAsync()
        {
            var auth = CliBridge.ReadAuth();
            if (!auth.LoggedIn) { _status.Text = "未登录。请先登录。"; Log("未登录，跳过"); return; }

            SetBusy(true, "加载中…");
            try
            {
                var (ok, error, body) = await SubscriptionService.Instance.ListCloudDriversAsync();
                if (!ok)
                {
                    _status.Text = "加载失败：" + error;
                    Log("驱动列表拉取失败：" + error);
                    _list.Items.Clear();
                    _entries.Clear();
                    return;
                }
                _entries.Clear();
                _list.Items.Clear();
                foreach (var entry in ParseItems(body))
                {
                    _entries.Add(entry);
                    _list.Items.Add(new ListBoxItem
                    {
                        Content = $"{entry.Name}   ({FormatSize(entry.Size)})",
                        Tag = entry,
                        FontFamily = new FontFamily("Consolas"),
                    });
                }
                _status.Text = $"共 {_entries.Count} 个驱动包";
                Log($"已列出 {_entries.Count} 个驱动包");
                SyncExtractButton();
            }
            catch (Exception ex)
            {
                _status.Text = "异常：" + ex.Message;
                Log("异常：" + ex.Message);
            }
            finally { SetBusy(false, "就绪"); }
        }

        private static List<DriverEntry> ParseItems(byte[] body)
        {
            var list = new List<DriverEntry>();
            try
            {
                using JsonDocument doc = JsonDocument.Parse(body);
                JsonElement root = doc.RootElement;
                bool success = root.TryGetProperty("success", out JsonElement suc) && suc.GetBoolean();
                if (!success || !root.TryGetProperty("data", out JsonElement data)) return list;

                if (data.ValueKind != JsonValueKind.Array) return list;
                foreach (JsonElement el in data.EnumerateArray())
                {
                    if (el.ValueKind != JsonValueKind.Object) continue;
                    string name = el.TryGetProperty("name", out JsonElement n) ? n.GetString() ?? "" : "";
                    string url = el.TryGetProperty("url", out JsonElement u) ? u.GetString() ?? "" : "";
                    ulong size = 0;
                    if (el.TryGetProperty("size", out JsonElement s) && s.TryGetUInt64(out ulong sz)) size = sz;
                    if (name.Length > 0) list.Add(new DriverEntry(name, url, size));
                }
            }
            catch { /* 空列表 */ }
            return list;
        }

        private void SyncExtractButton()
        {
            DriverEntry? e = Selected();
            _extractButton.IsEnabled = e is not null && IsExtractable(e.Name);
        }

        private static bool IsExtractable(string name)
        {
            // bsdtar/tar.exe 只可靠支持 .zip 和 .7z；.exe/.msi/.inf 可下载但不可"解压"，
            // 避免点到时跑一次注定失败的 tar。
            string ext = Path.GetExtension(name).ToLowerInvariant();
            return ext is ".zip" or ".7z";
        }

        private DriverEntry? Selected()
            => _list.SelectedItem is ListBoxItem { Tag: DriverEntry entry } ? entry : null;

        private async Task DownloadSelectedAsync()
        {
            DriverEntry? item = Selected();
            if (item is null) { Log("未选中驱动包"); return; }
            if (!await RequireLicenseAsync($"下载 {item.Name}")) return;

            string dest = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                Path.GetFileName(item.Name));

            SetBusy(true, $"下载 {item.Name}…");
            try
            {
                string baseUrl = ServerConfig.ServerUrl();
                using var client = new HttpClient { Timeout = TimeSpan.FromMinutes(10) };
                using var req = new HttpRequestMessage(HttpMethod.Get, baseUrl + item.Url);
                req.Headers.UserAgent.ParseAdd("KunClient/3.0.0");
                using var resp = await client.SendAsync(req, HttpCompletionOption.ResponseHeadersRead).ConfigureAwait(false);
                if (!resp.IsSuccessStatusCode) { Log($"下载失败 HTTP {(int)resp.StatusCode}"); return; }

                await using (var stream = await resp.Content.ReadAsStreamAsync().ConfigureAwait(false))
                await using (var fs = File.Create(dest))
                    await stream.CopyToAsync(fs).ConfigureAwait(false);
            }
            catch (Exception ex)
            {
                Log($"下载异常：{ex.Message}");
                try { if (File.Exists(dest)) File.Delete(dest); } catch { }
                return;
            }
            finally { SetBusy(false, "就绪"); }

            // 大小校验（防截断/损坏）
            var fi = new FileInfo(dest);
            if (item.Size > 0 && (ulong)fi.Length != item.Size)
            {
                Log($"校验失败：文件 {fi.Length:N0} 字节 ≠ API 报告的 {item.Size:N0} 字节。已删除残文件。");
                try { File.Delete(dest); } catch { }
                return;
            }
            Log($"下载完成：{dest}（{fi.Length:N0} 字节，大小校验通过）");
            SyncExtractButton();
        }

        private async void ExtractSelected()
        {
            DriverEntry? item = Selected();
            if (item is null) { Log("未选中驱动包"); return; }

            string dest = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                Path.GetFileName(item.Name));
            if (!File.Exists(dest)) { Log($"文件不存在（先下载）：{dest}"); return; }
            if (!IsExtractable(item.Name) || !await ConfirmAsync("解压", $"解压 {item.Name} 到桌面的 KunDriver-<时间戳> 目录？", "解压"))
                return;

            string outDir = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                $"KunDriver-{Path.GetFileNameWithoutExtension(item.Name)}-{DateTimeOffset.Now:yyyyMMdd-HHmmss}");
            Directory.CreateDirectory(outDir);

            SetBusy(true, $"解压 {item.Name}…");
            Log($"$ tar -xf \"{dest}\" -C \"{outDir}\"");
            try
            {
                var psi = new System.Diagnostics.ProcessStartInfo("tar.exe", $"-xf \"{dest}\" -C \"{outDir}\"")
                {
                    RedirectStandardOutput = true,
                    RedirectStandardError = true,
                    UseShellExecute = false,
                    CreateNoWindow = true,
                };
                using var p = System.Diagnostics.Process.Start(psi)!;
                string stderr = await p.StandardError.ReadToEndAsync().ConfigureAwait(false);
                await p.WaitForExitAsync().ConfigureAwait(false);
                if (p.ExitCode == 0)
                {
                    Log($"解压完成：{outDir}");
                }
                else
                {
                    Log($"解压失败（退出码 {p.ExitCode}）：{stderr.Trim()}");
                    try { Directory.Delete(outDir, recursive: true); } catch { }
                }
            }
            catch (Exception ex) { Log("解压异常：" + ex.Message); }
            finally { SetBusy(false, "就绪"); }
        }

        // ── 通用 ──────────────────────────────────────────────
        private static string FormatSize(ulong bytes)
        {
            if (bytes < 1024) return bytes + " B";
            if (bytes < 1024 * 1024) return $"{bytes / 1024.0:0.0} KB";
            if (bytes < 1024 * 1024 * 1024) return $"{bytes / 1024.0 / 1024.0:0.0} MB";
            return $"{bytes / 1024.0 / 1024.0 / 1024.0:0.00} GB";
        }
    }

    private readonly Tool _tool = new();
    public CloudDriverPage() { Content = _tool.RootGrid; }
}
