using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace KunClient.WinUI.Views;

/// <summary>登录（mock 序列；真 API 接入见 BatchAPI 引擎桥）。</summary>
public sealed partial class LoginPage : Page
{
    public static bool IsLoggedIn { get; private set; }
    public static string Account { get; private set; } = "";

    public LoginPage()
    {
        InitializeComponent();
        UpdateHint();
    }

    private void UpdateHint()
    {
        LoginStatus.Text = IsLoggedIn ? $"当前已登录：{Account}" : "";
    }

    private void LoginButton_Click(object sender, RoutedEventArgs e)
    {
        var user = (UsernameBox.Text ?? "").Trim();
        if (string.IsNullOrEmpty(user) || string.IsNullOrEmpty(PasswordBox.Password))
        {
            LoginStatus.Text = "请输入用户名和密码";
            return;
        }

        // Mock 接入点：同步调用 /api/login（成功后写入 secure storage）。
        // 真引擎链接：kc_engine_api_login(baseUrl, user, password)。此处先 mock 通。
        IsLoggedIn = true;
        Account = user;
        LoginStatus.Text = $"欢迎回来，{user} 👋（登录状态：已登录）";
    }
}
