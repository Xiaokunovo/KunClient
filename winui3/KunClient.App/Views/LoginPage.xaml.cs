using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using KunClient.WinUI.Engine;

namespace KunClient.WinUI.Views;

/// <summary>
/// 登录页：复用现成 Qt 登录栈（不重写签名 / AES-GCM / 会话持久化），
/// 由 原生 C# 协议层（AES-GCM / HMAC 签名 / KC1. 会话）原地完成，无需子进程、无需 DLL。
/// </summary>
public sealed partial class LoginPage : Page
{
    public LoginPage()
    {
        InitializeComponent();
        _ = RefreshStateAsync();
    }

    private async Task RefreshStateAsync()
    {
        StateLine.Text = "正在读取登录状态…";
        var snap = await Task.Run(() => CliBridge.ReadAuth());
        if (snap is null || !snap.LoggedIn)
        {
            StateLine.Text = "未登录";
            LoginButton.Visibility = Visibility.Visible;
            LogoutButton.Visibility = Visibility.Collapsed;
            LoginStatus.Text = snap is null
                ? "登录状态暂不可用，请稍后重试"
                : "请输入账号密码登录";
            return;
        }

        StateLine.Text = $"已登录 · {snap.UserName}（{snap.Role} / {snap.VipLevelLabel}）";
        LoginButton.Visibility = Visibility.Collapsed;
        LogoutButton.Visibility = Visibility.Visible;
        LoginStatus.Text = $"VIP：{snap.VipLevelLabel}（{(string.IsNullOrEmpty(snap.VipExpireAt) ? "长期" : snap.VipExpireAt)}）· 已授权：{(snap.Licensed ? "是" : "否")}";
    }

    private async void LoginButton_Click(object sender, RoutedEventArgs e)
    {
        LoginButton.IsEnabled = false;
        LoginButton.Content = "登录中…";
        try
        {
            var (ok, message, outcome, code, userName, role) =
                await Task.Run(() => CliBridge.Login(
                    UsernameBox.Text?.Trim() ?? "",
                    PasswordBox.Password,
                    RememberCheck.IsChecked == true));
            LoginStatus.Text = ok
                ? $"登录成功 · 欢迎回来，{userName}（{role}）"
                : $"登录失败（{outcome}）：{message}";
            await RefreshStateAsync();
        }
        catch (Exception ex)
        {
            LoginStatus.Text = $"异常：{ex.Message}";
        }
        finally
        {
            LoginButton.IsEnabled = true;
            LoginButton.Content = "登录";
        }
    }

    private async void LogoutButton_Click(object sender, RoutedEventArgs e)
    {
        await Task.Run(() => CliBridge.Logout());
        await RefreshStateAsync();
        LoginStatus.Text = "本地登录态已清除（下次刷新就是未登录）";
    }
}
