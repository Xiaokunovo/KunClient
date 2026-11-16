using System;

namespace KunClient.WinUI.Engine;

/// <summary>
/// Bridge — 登录 / 订阅 / 兑换 / 试用的原生 C# 实现（对齐 Qt kc 层）。
/// 2026-11 批次 7：不再依赖 KunClientBridge.dll —— AES-GCM / HKDF / HMAC / 签名 /
/// KC1. 落盘全部在 C# 里原地完成（与 Qt 版字节级兼容，同一份 login.dat 双端可读）。
/// </summary>
public static class CliBridge
{
    /// <summary>当前应用版本（汇报给服务器；对应 kc::version 的 kVersionString）</summary>
    public const string CurrentVersion = "3.0.0";

    public sealed record AuthSnapshot(
        bool LoggedIn, string UserName, string Role, string VipLevel,
        string VipLevelLabel, string VipExpireAt, bool Licensed, string Reason,
        string Signature, string RoleLabel = "");

    public sealed record SubSnapshot(
        bool LoggedIn, string UserName, string Role, string VipLevel,
        string VipLevelLabel, string VipExpireAt, bool Licensed, string Reason,
        string Status, string PlanCode, string PlanName, int DaysLeft,
        string PeriodEnd, bool TrialEligible, bool TrialUsed, bool IsTrial, bool IsActive,
        string RoleLabel = "");

    private static long NowMs() => DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();

    public static AuthSnapshot ReadAuth()
    {
        AuthSession auth = AuthSession.Instance;
        auth.Restore();

        bool loggedIn = auth.IsLoggedIn;
        return new AuthSnapshot(
            LoggedIn: loggedIn,
            UserName: loggedIn ? auth.Username : string.Empty,
            Role: loggedIn ? auth.Role : string.Empty,
            VipLevel: loggedIn ? auth.VipLevel() : string.Empty,
            VipLevelLabel: loggedIn ? auth.VipLevelLabel() : string.Empty,
            VipExpireAt: loggedIn ? auth.VipExpireAt() : string.Empty,
            Licensed: loggedIn && auth.Licensed(),
            Reason: loggedIn ? auth.EntitlementReason() : string.Empty,
            Signature: loggedIn ? auth.Signature : string.Empty,
            RoleLabel: loggedIn ? auth.RoleLabel() : string.Empty);
    }

    public static SubSnapshot ReadSubscription()
    {
        AuthSession auth = AuthSession.Instance;
        auth.Restore();
        SubscriptionService sub = SubscriptionService.Instance;
        sub.Start();           // 读本地缓存离线可用；有 token 时后台刷新进行中，不阻塞调用方

        Entitlement ent = sub.Snapshot();
        bool loggedIn = auth.IsLoggedIn;

        // 服务端可能给了 ISO 日期（periodEnd）或只有 periodEndMs —— 统一成日期展示
        string periodEnd = PeriodEndText(ent);
        return new SubSnapshot(
            LoggedIn: loggedIn,
            UserName: loggedIn ? auth.Username : string.Empty,
            Role: loggedIn ? auth.Role : string.Empty,
            VipLevel: loggedIn ? auth.VipLevel() : string.Empty,
            VipLevelLabel: loggedIn ? auth.VipLevelLabel() : string.Empty,
            VipExpireAt: loggedIn ? auth.VipExpireAt() : string.Empty,
            Licensed: loggedIn && (ent.Licensed || auth.Licensed()),
            Reason: loggedIn ? (ent.Reason.Length > 0 ? ent.Reason : auth.EntitlementReason()) : string.Empty,
            Status: ent.Status,
            PlanCode: ent.PlanCode,
            PlanName: ent.PlanName,
            DaysLeft: ent.DaysLeft,
            PeriodEnd: periodEnd,
            TrialEligible: ent.TrialEligible,
            TrialUsed: ent.TrialUsed,
            IsTrial: ent.IsTrial,
            IsActive: ent.IsActive,
            RoleLabel: loggedIn ? auth.RoleLabel() : string.Empty);
    }

    private static string PeriodEndText(Entitlement ent)
    {
        if (ent.PeriodEndMs <= 0) return string.Empty;
        return DateTimeOffset.FromUnixTimeMilliseconds(ent.PeriodEndMs)
            .UtcDateTime.ToString("yyyy-MM-dd");
    }

    public static (bool Ok, string Message, string Outcome, string Code, string UserName, string Role)
        Login(string user, string password, bool remember)
    {
        LoginResult r;
        try
        {
            r = AuthSession.Instance.Login(user, password, remember);
        }
        catch (Exception ex)
        {
            return (false, ex.Message, "exception", string.Empty, string.Empty, string.Empty);
        }

        string outcome = r.IsAuthRejection ? "rejected" : r.IsNetworkFailure ? "network" : "unknown";
        return (r.Ok, r.Message, outcome, r.Code, r.Username, r.Role);
    }

    public static (bool Ok, string Message, string Outcome, string Code, string UserName, string Role)
        LoginWithKey(string key, bool remember)
    {
        LoginResult r;
        try { r = AuthSession.Instance.LoginWithKey(key, remember); }
        catch (Exception ex) { return (false, ex.Message, "exception", string.Empty, string.Empty, string.Empty); }

        string outcome = r.IsAuthRejection ? "rejected" : r.IsNetworkFailure ? "network" : "unknown";
        return (r.Ok, r.Message, outcome, r.Code, r.Username, r.Role);
    }

    public static (bool Ok, string Message, string Outcome, string Code, string UserName, string Role)
        LoginWithEmailCode(string email, string code, bool remember)
    {
        LoginResult r;
        try { r = AuthSession.Instance.LoginWithEmailCode(email, code, remember); }
        catch (Exception ex) { return (false, ex.Message, "exception", string.Empty, string.Empty, string.Empty); }

        string outcome = r.IsAuthRejection ? "rejected" : r.IsNetworkFailure ? "network" : "unknown";
        return (r.Ok, r.Message, outcome, r.Code, r.Username, r.Role);
    }

    public static (bool Ok, string Message) RequestEmailCode(string email)
    {
        try
        {
            var t = AuthSession.Instance.RequestEmailCodeAsync(email);
            var (ok, err) = t.GetAwaiter().GetResult();
            return (ok, ok ? string.Empty : err);
        }
        catch (Exception ex) { return (false, ex.Message); }
    }

    public static (bool Ok, string Message, string PlanName, string PeriodEnd)
        Redeem(string code)
    {
        try
        {
            var t = SubscriptionService.Instance.RedeemAsync(code);
            var (ok, message, periodEnd) = t.GetAwaiter().GetResult();
            string planName = SubscriptionService.Instance.Snapshot().PlanName;
            return (ok, message, planName, periodEnd);
        }
        catch (Exception ex)
        {
            return (false, ex.Message, string.Empty, string.Empty);
        }
    }

    public static (bool Ok, string Message) StartTrial()
    {
        try
        {
            var (ok, message) = SubscriptionService.Instance.StartTrialAsync().GetAwaiter().GetResult();
            return (ok, message);
        }
        catch (Exception ex)
        {
            return (false, ex.Message);
        }
    }

    public static void Logout()
    {
        AuthSession.Instance.Logout();
        SubscriptionService.Instance.ClearForLogout();
    }
}
