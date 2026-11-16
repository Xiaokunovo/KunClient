using System;
using System.Threading.Tasks;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using KunClient.WinUI.Engine;

namespace KunClient.WinUI.Views;

/// <summary>
/// 登录页（与 Qt 旧版登录框同构）：密码 / 密钥 / 邮箱验证码三种模式，
/// 品牌头 + 状态横幅 + 页脚时钟。协议层走原生 C#：
///   · 密码：POST /api/v2/login
///   · 密钥：POST /api/v2/auth/key-login
///   · 邮箱：先 POST /api/v2/auth/send-code 发验证码，再 POST /api/v2/auth/code-login
/// </summary>
public sealed partial class LoginPage : Page
{
    private enum Mode { Password, Key, Email }

    private Mode _mode = Mode.Password;
    private bool _busy;
    private DispatcherTimer? _footerTimer;
    private DispatcherTimer? _codeTimer;
    private int _codeSecondsLeft;

    public LoginPage()
    {
        InitializeComponent();
        var logo = new Microsoft.UI.Xaml.Media.Imaging.BitmapImage(
            new Uri(System.IO.Path.Combine(AppContext.BaseDirectory, "Assets", "logo.png"), UriKind.Absolute));
        LoginLogo.Source = logo;
        LoggedInLogo.Source = logo;
        RestoreRememberState();
        SetMode(Mode.Password);
        StartFooterClock();
        _ = RefreshStateAsync();
    }

    // ── 页脚时钟（Ver:x.y.z · by 小坤ovo · HH:mm:ss）────────────────────────
    private void StartFooterClock()
    {
        FooterText.Text = FooterLine();
        _footerTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(1) };
        _footerTimer.Tick += (_, _) => FooterText.Text = FooterLine();
        _footerTimer.Start();
    }

    private static string FooterLine()
        => $"Ver:{CliBridge.CurrentVersion} · by 小坤ovo · {DateTime.Now:HH:mm:ss}";

    // ── 记住两项（与 Qt kKeyRemember/kKeyAutoLogin/kKeyLastUser 同键同语义）───────
    private void RestoreRememberState()
    {
        bool remember = SettingsStore.GetBool("login/remember", true);
        bool autoLogin = SettingsStore.GetBool("login/autoLogin", false);
        RememberCheck.IsChecked = remember;
        AutoLoginCheck.IsChecked = remember && autoLogin;
        RememberCheck.Checked += (_, _) => SyncAutoLoginEnabled();
        RememberCheck.Unchecked += (_, _) => SyncAutoLoginEnabled();
        if (remember)
            UsernameBox.Text = SettingsStore.GetString("login/lastUser", string.Empty) ?? string.Empty;
        SyncAutoLoginEnabled();
    }

    private void SyncAutoLoginEnabled()
    {
        bool on = RememberCheck.IsChecked == true;
        AutoLoginCheck.IsEnabled = on;
        if (!on) AutoLoginCheck.IsChecked = false;
    }

    private void PersistRememberState()
    {
        bool remember = RememberCheck.IsChecked == true;
        SettingsStore.Set("login/remember", remember);
        SettingsStore.Set("login/autoLogin", AutoLoginCheck.IsChecked == true);
        if (remember)
            SettingsStore.Set("login/lastUser", (UsernameBox.Text ?? string.Empty).Trim());
    }

    // ── 模式切换（密码 / 密钥 / 邮箱）─────────────────────────────────────────
    private void TabPassword_Click(object sender, RoutedEventArgs e) => SetMode(Mode.Password);
    private void TabKey_Click(object sender, RoutedEventArgs e) => SetMode(Mode.Key);
    private void TabEmail_Click(object sender, RoutedEventArgs e) => SetMode(Mode.Email);

    private void SetMode(Mode mode)
    {
        _mode = mode;
        ModeTitle.Text = mode switch
        {
            Mode.Key => "密钥登录",
            Mode.Email => "邮箱登录",
            _ => "欢迎回来",
        };
        ModeSubtitle.Text = mode switch
        {
            Mode.Key => "输入密钥即可自动登录",
            Mode.Email => "使用邮箱验证码快速登录",
            _ => "登录你的账户以继续使用",
        };

        PasswordPage.Visibility = mode == Mode.Password ? Visibility.Visible : Visibility.Collapsed;
        KeyPage.Visibility = mode == Mode.Key ? Visibility.Visible : Visibility.Collapsed;
        EmailPage.Visibility = mode == Mode.Email ? Visibility.Visible : Visibility.Collapsed;

        ApplyTab(TabPasswordBorder, TabPassword, mode == Mode.Password);
        ApplyTab(TabKeyBorder, TabKey, mode == Mode.Key);
        ApplyTab(TabEmailBorder, TabEmail, mode == Mode.Email);

        PrimaryButton.Content = mode switch
        {
            Mode.Key => "密钥登录",
            Mode.Email => "邮箱登录",
            _ => "登 录",
        };
        ClearStatus();
    }

    private static void ApplyTab(Border border, Button button, bool active)
    {
        border.BorderBrush = active
            ? (Brush)UiTheme.Res["AccentBrush"]
            : new SolidColorBrush(Microsoft.UI.Colors.Transparent);
        button.FontWeight = active
            ? Microsoft.UI.Text.FontWeights.SemiBold
            : Microsoft.UI.Text.FontWeights.Normal;
    }

    // ── 状态横幅（ok / error）──────────────────────────────────────────────
    private void ShowStatus(string text, bool ok)
    {
        StatusBanner.Background = (Brush)UiTheme.Res[ok ? "OkBgBrush" : "ErrBgBrush"];
        StatusBanner.BorderBrush = (Brush)UiTheme.Res[ok ? "OkBorderBrush" : "ErrBorderBrush"];
        StatusText.Foreground = (Brush)UiTheme.Res[ok ? "OkTextBrush" : "ErrTextBrush"];
        StatusText.Text = text;
        StatusBanner.Visibility = Visibility.Visible;
    }

    private void ClearStatus()
    {
        StatusText.Text = string.Empty;
        StatusBanner.Visibility = Visibility.Collapsed;
    }

    // ── 登录状态刷新（已登录 ↔ 未登录视图互换）───────────────────────────────
    private async Task RefreshStateAsync()
    {
        CliBridge.AuthSnapshot? snap = null;
        try { snap = await Task.Run(() => CliBridge.ReadAuth()); }
        catch (Exception ex) {
            ShowStatus(string.IsNullOrWhiteSpace(ex?.Message)
                ? "无法读取登录状态（请重启客户端后重试）"
                : "读取登录状态失败：" + ex.Message.Trim(), ok: false);
            return;
        }
        if (snap is null || !snap.LoggedIn)
        {
            LoginCard.Visibility = Visibility.Visible;
            LoggedInCard.Visibility = Visibility.Collapsed;
            return;
        }

        LoginCard.Visibility = Visibility.Collapsed;
        LoggedInCard.Visibility = Visibility.Visible;
        LoggedInSummary.Text = $"已登录 · {snap.UserName}（{snap.RoleLabel} / {snap.VipLevelLabel}）";
        LoggedInVip.Text = $"VIP：{snap.VipLevelLabel}（{(string.IsNullOrEmpty(snap.VipExpireAt) ? "长期" : snap.VipExpireAt)}）· 已授权：{(snap.Licensed ? "是" : "否")}";
    }

    // ── 发送验证码（成功即开始 60s 倒计时）──────────────────────────────────
    private async void SendCodeButton_Click(object sender, RoutedEventArgs e)
    {
        string mail = (EmailBox.Text ?? string.Empty).Trim();
        if (mail.Length == 0 || !mail.Contains('@') || mail.EndsWith("@", StringComparison.Ordinal))
        {
            ShowStatus("请输入正确的邮箱", ok: false);
            EmailBox.Focus(FocusState.Programmatic);
            return;
        }

        SendCodeButton.IsEnabled = false;
        SendCodeButton.Content = "发送中…";
        ClearStatus();
        try
        {
            var (ok, message) = await Task.Run(() => CliBridge.RequestEmailCode(mail));
            if (ok)
            {
                ShowStatus("验证码已发送，请查收邮箱", ok: true);
                StartCodeCountdown();
            }
            else
            {
                ShowStatus(message, ok: false);
                SendCodeButton.IsEnabled = true;
                SendCodeButton.Content = "发送验证码";
            }
        }
        catch (Exception ex)
        {
            ShowStatus(string.IsNullOrWhiteSpace(ex?.Message)
                ? "登录失败：网络异常或服务暂不可用（请检查网络/代理后重试）"
                : "异常：" + ex.Message.Trim(), ok: false);
            SendCodeButton.IsEnabled = true;
            SendCodeButton.Content = "发送验证码";
        }
    }

    private void StartCodeCountdown()
    {
        _codeTimer?.Stop();
        _codeSecondsLeft = 60;
        SendCodeButton.IsEnabled = false;
        SendCodeButton.Content = "60s 后重发";
        _codeTimer = new DispatcherTimer { Interval = TimeSpan.FromSeconds(1) };
        _codeTimer.Tick += (_, _) =>
        {
            _codeSecondsLeft--;
            if (_codeSecondsLeft <= 0)
            {
                _codeTimer?.Stop();
                SendCodeButton.IsEnabled = true;
                SendCodeButton.Content = "重新发送";
                return;
            }
            SendCodeButton.Content = $"{_codeSecondsLeft}s 后重发";
        };
        _codeTimer.Start();
    }

    // ── 忘记密码（Qt 同口径：内联提示，不弹窗）────────────────────────────────
    private void ForgotButton_Click(object sender, RoutedEventArgs e)
    {
        string name = (UsernameBox.Text ?? string.Empty).Trim();
        if (name.Length == 0)
        {
            ShowStatus("请先填用户名，再点「忘记密码？」", ok: false);
            UsernameBox.Focus(FocusState.Programmatic);
            return;
        }
        ShowStatus("请到官网控制台重置密码，重置后用新密码登录", ok: true);
    }

    // ── 回车键链（用户名 → 密码 → 提交；其余页 Enter 直接提交）─────────────────
    private void UsernameBox_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == Windows.System.VirtualKey.Enter) { PasswordBox.Focus(FocusState.Programmatic); e.Handled = true; }
    }

    private void PasswordBox_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == Windows.System.VirtualKey.Enter) _ = SubmitAsync();
    }

    private void KeyBox_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == Windows.System.VirtualKey.Enter) _ = SubmitAsync();
    }

    private void EmailBox_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == Windows.System.VirtualKey.Enter) { CodeBox.Focus(FocusState.Programmatic); e.Handled = true; }
    }

    private void CodeBox_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == Windows.System.VirtualKey.Enter) _ = SubmitAsync();
    }

    // ── 提交 ─────────────────────────────────────────────────────────────────
    private async void PrimaryButton_Click(object sender, RoutedEventArgs e) => await SubmitAsync();

    private async Task SubmitAsync()
    {
        if (_busy) return;
        _busy = true;
        PrimaryButton.IsEnabled = false;
        PrimaryButton.Content = "正在登录…";
        ClearStatus();

        try
        {
            bool remember = RememberCheck.IsChecked == true;
            (bool Ok, string Message, string Outcome, string Code, string UserName, string Role) result;

            // 🔴 UI 控件的值必须在 UI 线程取好再进 Task.Run：
            //    WinUI 对象有线程亲和性，线程池里读 TextBox.Text/PasswordBox.Password
            //    会抛 RPC_E_WRONG_THREAD (0x8001010E，消息为空)，表现为「网络异常」横幅。
            string userText = (UsernameBox.Text ?? string.Empty).Trim();
            string passText = PasswordBox.Password;
            string keyText = KeyBox.Text ?? string.Empty;
            string emailText = (EmailBox.Text ?? string.Empty).Trim();
            string codeText = (CodeBox.Text ?? string.Empty).Trim();

            if (_mode == Mode.Password)
                result = await Task.Run(() => CliBridge.Login(userText, passText, remember));
            else if (_mode == Mode.Key)
                result = await Task.Run(() => CliBridge.LoginWithKey(keyText, remember));
            else
                result = await Task.Run(() => CliBridge.LoginWithEmailCode(emailText, codeText, remember));

            if (result.Ok)
            {
                PersistRememberState();
                ShowStatus($"登录成功 · 欢迎回来，{result.UserName}（{AuthSession.RoleLabelOf(result.Role)}）", ok: true);
                PasswordBox.Password = string.Empty;
                await RefreshStateAsync();
                NotifyAppAuthChanged();   // 触发网关解锁
            }
            else
            {
                ShowStatus($"登录失败（{result.Outcome}）：{result.Message}", ok: false);
            }
        }
        catch (Exception ex)
        {
            ShowStatus(string.IsNullOrWhiteSpace(ex?.Message)
                ? "登录失败：网络异常或服务暂不可用（请检查网络/代理后重试）"
                : "异常：" + ex.Message.Trim(), ok: false);
        }
        finally
        {
            _busy = false;
            PrimaryButton.IsEnabled = true;
            PrimaryButton.Content = _mode switch
            {
                Mode.Key => "密钥登录",
                Mode.Email => "邮箱登录",
                _ => "登 录",
            };
        }
    }

    private void EnterAppButton_Click(object sender, RoutedEventArgs e) => NotifyAppAuthChanged();   // 已登录 → 退出登录门，进入主页

    private async void LogoutButton_Click(object sender, RoutedEventArgs e)
    {
        try
        {
            await Task.Run(() => CliBridge.Logout());
            LogoutStatus.Text = "已退出登录（下次回来就是未登录状态）";
        }
        catch (Exception ex)
        {
            LogoutStatus.Text = "退出异常：" + ex.Message;
        }

        await RefreshStateAsync();
        NotifyAppAuthChanged();   // 退出即回到登录门
    }

    private static void NotifyAppAuthChanged()
    {
        if (Application.Current is KunClient.WinUI.App app &&
            app.CurrentWindow is KunClient.WinUI.MainWindow main)
        {
            main.NotifyAuthChanged();
        }
    }
}
