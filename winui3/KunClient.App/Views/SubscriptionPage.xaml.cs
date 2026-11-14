using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KunClient.WinUI.Views;

/// <summary>订阅（mock 序列；真 API 接入见批次 API 引擎桥）。</summary>
public sealed partial class SubscriptionPage : Page
{
    private static readonly string[] Plans = { "未订阅", "试用（剩 30 天）", "月付 · 2026-12-30", "年付 · 2027-11-30" };
    private int _planIndex;

    public SubscriptionPage()
    {
        InitializeComponent();
        RenderMockState();
    }

    private void RenderMockState()
    {
        CurrentPlanText.Text = Plans[_planIndex];
        ExpireText.Text = _planIndex == 0 ? "未激活" : "2026-12-30";
    }

    private void RefreshButton_Click(object sender, RoutedEventArgs e) => RenderMockState();

    private void BuyMonthlyButton_Click(object sender, RoutedEventArgs e){ _planIndex = 2; RenderMockState(); }
    private void BuyYearlyButton_Click(object sender, RoutedEventArgs e){ _planIndex = 3; RenderMockState(); }

    private void RedeemButton_Click(object sender, RoutedEventArgs e)
    {
        var code = (RedeemCodeBox.Text ?? "").Trim();
        if (string.IsNullOrEmpty(code))
        {
            RedeemHint.Text = "请输入兑换码";
            return;
        }

        // Mock：任何非空兑换码生效。真引擎链接：POST /api/subscription/redeem。
        _planIndex = 2;
        RenderMockState();
        RedeemHint.Text = $"兑换成功：{code}（月付 30 天已充值，模拟）";
    }
}
