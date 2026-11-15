using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;
using KunClient.WinUI.Engine;

namespace KunClient.WinUI.Views;

/// <summary>
/// 订阅页：复用现成 Qt 订阅中心缓存（离线态 + 上一次登录时服务端下发的权益），
/// 通过 KunClientBridge.dll（C ABI）原地调用，<b>无需启动 CLI 子进程</b>。
/// </summary>
public sealed partial class SubscriptionPage : Page
{
    public SubscriptionPage()
    {
        InitializeComponent();
        _ = RefreshAsync();
    }

    private async Task RefreshAsync()
    {
        StateLine.Text = "正在读取订阅状态…";
        var snap = await Task.Run(() => CliBridge.ReadSubscription());
        if (snap is null)
        {
            StateLine.Text = "本地桥不可用（请确认 KunClientBridge.dll 已随应用部署）";
            PlanLine.Text = "";
            ExtrasLine.Text = "";
            PlansInfo.Text = "";
            return;
        }

        var licensedOrActive = snap.Licensed || snap.IsActive;
        StateLine.Text = licensedOrActive
            ? $"已授权 · {(string.IsNullOrEmpty(snap.PlanName) ? snap.VipLevelLabel : snap.PlanName)}"
            : "未订阅";
        PlanLine.Text = licensedOrActive
            ? $"到期：{(string.IsNullOrEmpty(snap.PeriodEnd) ? (string.IsNullOrEmpty(snap.VipExpireAt) ? "长期" : snap.VipExpireAt) : snap.PeriodEnd)} · 状态：{snap.Status}"
            : "订阅后解锁云端固件下载、驱动库与诊断上报";
        ExtrasLine.Text = $"用户：{snap.UserName}（{snap.Role}） · 角色权威：{snap.VipLevelLabel} · 天数：{snap.DaysLeft}";
        PlansInfo.Text = snap.PlanName.Length > 0
            ? $"计划：{snap.PlanName}（{snap.PlanCode}） · {(snap.PeriodEnd.Length > 0 ? $"到期：{snap.PeriodEnd}" : "未到期 / 试用")}"
            : "准入状态由服务端决定；请先完成开通（README §9）或联系客服。";
    }

    private async void RefreshButton_Click(object sender, RoutedEventArgs e)
    {
        RefreshButton.IsEnabled = false;
        try { await RefreshAsync(); }
        finally { RefreshButton.IsEnabled = true; }
    }

    private async void RedeemButton_Click(object sender, RoutedEventArgs e)
    {
        RedeemButton.IsEnabled = false;
        RedeemButton.Content = "兑换中…";
        try
        {
            var code = RedeemCodeBox.Text?.Trim() ?? "";
            if (string.IsNullOrEmpty(code))
            {
                RedeemHint.Text = "请输入兑换码";
                return;
            }

            var result = await Task.Run(() => CliBridge.Redeem(code));
            RedeemHint.Text = result.Ok
                ? $"兑换成功：{result.Message}（套餐：{result.PlanName}）"
                : $"兑换失败：{result.Message}";
            await RefreshAsync();
        }
        catch (Exception ex)
        {
            RedeemHint.Text = $"异常：{ex.Message}";
        }
        finally
        {
            RedeemButton.IsEnabled = true;
            RedeemButton.Content = "兑换";
        }
    }
}
