// ─────────────────────────────────────────────────────────────────────────────
//  CloudDriverPage —— 云端驱动下载页（需登录 + 订阅；经 /api/v2/packages/drivers）
//    · 调后端签名接口列驱动包；展示列表；下载到桌面
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Linq;
using System.Net.Http;
using System.Text;
using System.Text.Json;
using System.Threading.Tasks;
using KunClient.WinUI.Engine;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace KunClient.WinUI.Views;

public sealed partial class CloudDriverPage : Page
{
    private sealed class Tool : ToolShell
    {
        private readonly TextBlock _status = new();
        private readonly ListBox _list = new() { MinHeight = 260, SelectionMode = SelectionMode.Single };

        public Tool() : base("云端驱动", "云端固件/工具包 · 需登录 + 订阅")
        {
            Loaded();
        }

        protected override void BuildLeft(StackPanel panel)
        {
            _status.Text = "点击「列出可用驱动」从 /api/v2/packages/drivers 拉取";
            _status.FontFamily = new FontFamily("Consolas");
            _status.TextWrapping = TextWrapping.Wrap;
            panel.Children.Add(_status);

            var load = new Button { Content = "列出可用驱动", HorizontalAlignment = HorizontalAlignment.Stretch };
            load.Click += async (_, _) => await LoadListAsync();
            panel.Children.Add(load);

            panel.Children.Add(_list);

            var download = new Button { Content = "下载选中到桌面", HorizontalAlignment = HorizontalAlignment.Stretch };
            download.Click += async (_, _) => await DownloadSelectedAsync();
            panel.Children.Add(download);
        }

        private void Loaded() { /* 第一次打开不自动拉取——避免无意义触发签名请求 */ }

        private async Task LoadListAsync()
        {
            var auth = CliBridge.ReadAuth();
            if (!auth.LoggedIn) { _status.Text = "未登录。请先登录。"; Log("未登录"); return; }

            SetBusy(true, "加载中…");
            try
            {
                var (ok, error, body) = await SubscriptionService.Instance.ListCloudDriversAsync().ConfigureAwait(false);
                if (!ok)
                {
                    _status.Text = "加载失败：" + error;
                    Log("驱动列表拉取失败：" + error);
                    return;
                }
                _list.Items.Clear();
                Dictionary<string, string> urlMap = ParseItems(body, out int count);
                _status.Text = $"共 {count} 个驱动包";
                foreach (var pair in urlMap)
                {
                    // 只显示 name;放到 Tag 供下载用
                    var item = new ListBoxItem { Content = pair.Key, Tag = pair.Value, FontFamily = new FontFamily("Consolas") };
                    _list.Items.Add(item);
                }
                Log($"已列出 {count} 个驱动包");
            }
            catch (Exception ex)
            {
                _status.Text = "异常：" + ex.Message;
                Log("异常：" + ex.Message);
            }
            finally { SetBusy(false, "就绪"); }
        }

        private static Dictionary<string, string> ParseItems(byte[] body, out int count)
        {
            var map = new Dictionary<string, string>();
            count = 0;
            try
            {
                using JsonDocument doc = JsonDocument.Parse(body);
                JsonElement root = doc.RootElement;
                bool success = root.TryGetProperty("success", out JsonElement suc) && suc.GetBoolean();
                if (!success) return map;
                if (!root.TryGetProperty("data", out JsonElement data)) return map;

                if (data.ValueKind == JsonValueKind.Array)
                {
                    foreach (JsonElement el in data.EnumerateArray())
                    {
                        if (el.ValueKind != JsonValueKind.Object) continue;
                        string name = el.TryGetProperty("name", out JsonElement n) ? n.GetString() ?? "?" : "?";
                        string url  = el.TryGetProperty("url",  out JsonElement u) ? u.GetString() ?? "" : "";
                        if (!string.IsNullOrWhiteSpace(name))
                        {
                            map[name] = url;
                            count++;
                        }
                    }
                }
            }
            catch { /* 返回空 */ }
            return map;
        }

        private async Task DownloadSelectedAsync()
        {
            if (_list.SelectedItem is not ListBoxItem selected) { Log("未选中驱动包"); return; }
            string name = selected.Content?.ToString() ?? "";
            string url = selected.Tag as string ?? "";
            if (string.IsNullOrWhiteSpace(url)) { Log("选中项没有下载链接"); return; }
            if (!await RequireLicenseAsync($"下载 {name}")) return;

            string dest = System.IO.Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory),
                System.IO.Path.GetFileName(url));

            SetBusy(true, $"下载 {name}…");
            try
            {
                using var client = new HttpClient { Timeout = TimeSpan.FromMinutes(10) };
                // 浏览器端点在 sign-required 路径外；下载走公开 assets，不加 Sign 也够
                // 但这里 URL 是站内路径 /assets/drivers/xxx — 必须拼回 baseUrl
                string baseUrl = ServerConfig.ServerUrl();
                using var req = new HttpRequestMessage(HttpMethod.Get, baseUrl + url);
                req.Headers.UserAgent.ParseAdd("KunClient/2.4.0");
                using var resp = await client.SendAsync(req, HttpCompletionOption.ResponseHeadersRead).ConfigureAwait(false);
                if (!resp.IsSuccessStatusCode)
                {
                    Log($"下载失败 HTTP {(int)resp.StatusCode}");
                    return;
                }
                await using (var stream = await resp.Content.ReadAsStreamAsync().ConfigureAwait(false))
                await using (var fs = File.Create(dest))
                    await stream.CopyToAsync(fs).ConfigureAwait(false);
                Log($"已下载：{dest}");
            }
            catch (Exception ex)
            {
                Log($"下载异常：{ex.Message}");
            }
            finally { SetBusy(false, "就绪"); }
        }
    }

    private readonly Tool _tool = new();
    public CloudDriverPage() { Content = _tool.RootGrid; }
}
