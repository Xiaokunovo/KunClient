using System;
using System.Text.Json;
using System.Collections.Generic;
using System.Linq;
using System.Threading.Tasks;

namespace KunClient.WinUI.Engine;

/// <summary>
/// Bridge — 纯进程内调用 KunClientBridge.dll（原 Qt 加密路径：HTTPS + AES-GCM + 签名）。
/// 不再需要 spawn CLI 子进程；登录/订阅/下单/兑换/试用全部在 GUI 进程内完成。
/// </summary>
public static class CliBridge
{
    public sealed record AuthSnapshot(
        bool LoggedIn, string UserName, string Role, string VipLevel,
        string VipLevelLabel, string VipExpireAt, bool Licensed, string Reason);

    public sealed record SubSnapshot(
        bool LoggedIn, string UserName, string Role, string VipLevel,
        string VipLevelLabel, string VipExpireAt, bool Licensed, string Reason,
        string Status, string PlanCode, string PlanName, int DaysLeft,
        string PeriodEnd, bool TrialEligible, bool TrialUsed, bool IsTrial, bool IsActive);

    /// <summary>Native 导出的 `authState` JSON。</summary>
    private static JsonElement? ReadJson(string json)
    {
        json = json.Trim();
        if (!json.StartsWith('{')) return null;
        try { return JsonDocument.Parse(json).RootElement; }
        catch { return null; }
    }

    public static AuthSnapshot? ReadAuth()
    {
        try
        {
            var line = ReadJson(Native.AuthState());
            if (line is null) return null;
            return new AuthSnapshot(
                LoggedIn: line.Value.GetProperty("loggedIn").GetBoolean(),
                UserName: line.Value.GetProperty("userName").GetString() ?? "",
                Role: line.Value.GetProperty("role").GetString() ?? "",
                VipLevel: line.Value.GetProperty("vipLevel").GetString() ?? "",
                VipLevelLabel: line.Value.GetProperty("vipLevelLabel").GetString() ?? "",
                VipExpireAt: line.Value.GetProperty("vipExpireAt").GetString() ?? "",
                Licensed: line.Value.GetProperty("licensed").GetBoolean(),
                Reason: line.Value.GetProperty("reason").GetString() ?? "");
        }
        catch { return null; }
    }

    public static SubSnapshot? ReadSubscription()
    {
        try
        {
            var line = ReadJson(Native.SubState());
            if (line is null) return null;
            return new SubSnapshot(
                LoggedIn: line.Value.GetProperty("loggedIn").GetBoolean(),
                UserName: line.Value.GetProperty("userName").GetString() ?? "",
                Role: line.Value.GetProperty("role").GetString() ?? "",
                VipLevel: line.Value.GetProperty("vipLevel").GetString() ?? "",
                VipLevelLabel: line.Value.GetProperty("vipLevelLabel").GetString() ?? "",
                VipExpireAt: line.Value.GetProperty("vipExpireAt").GetString() ?? "",
                Licensed: line.Value.GetProperty("licensed").GetBoolean(),
                Reason: line.Value.GetProperty("reason").GetString() ?? "",
                Status: line.Value.GetProperty("status").GetString() ?? "",
                PlanCode: line.Value.GetProperty("planCode").GetString() ?? "",
                PlanName: line.Value.GetProperty("planName").GetString() ?? "",
                DaysLeft: line.Value.GetProperty("daysLeft").GetInt32(),
                PeriodEnd: line.Value.GetProperty("periodEnd").GetString() ?? "",
                TrialEligible: line.Value.GetProperty("trialEligible").GetBoolean(),
                TrialUsed: line.Value.GetProperty("trialUsed").GetBoolean(),
                IsTrial: line.Value.GetProperty("isTrial").GetBoolean(),
                IsActive: line.Value.GetProperty("isActive").GetBoolean());
        }
        catch { return null; }
    }

    public static (bool Ok, string Message, string Outcome, string Code, string UserName, string Role)
        Login(string user, string password, bool remember)
    {
        try
        {
            var line = ReadJson(Native.AuthLogin(user, password, remember));
            if (line is null) return (false, "_bridge_error", "unknown", "", "", "");
            return (
                Ok: line.Value.GetProperty("ok").GetBoolean(),
                Message: line.Value.GetProperty("message").GetString() ?? "",
                Outcome: line.Value.GetProperty("outcome").GetString() ?? "unknown",
                Code: line.Value.GetProperty("code").GetString() ?? "",
                UserName: line.Value.GetProperty("userName").GetString() ?? "",
                Role: line.Value.GetProperty("role").GetString() ?? "");
        }
        catch (Exception ex)
        {
            return (false, ex.Message, "exception", "", "", "");
        }
    }

    public static (bool Ok, string Message, string PlanName, string PeriodEnd)
        Redeem(string code)
    {
        try
        {
            var line = ReadJson(Native.SubRedeem(code));
            if (line is null) return (false, "_bridge_error", "", "");
            return (
                Ok: line.Value.GetProperty("ok").GetBoolean(),
                Message: line.Value.GetProperty("message").GetString() ?? "",
                PlanName: line.Value.GetProperty("planName").GetString() ?? "",
                PeriodEnd: line.Value.GetProperty("periodEnd").GetString() ?? "");
        }
        catch (Exception ex)
        {
            return (false, ex.Message, "", "");
        }
    }

    public static (bool Ok, string Message) StartTrial()
    {
        try
        {
            var line = ReadJson(Native.SubTrial());
            if (line is null) return (false, "_bridge_error");
            return (
                Ok: line.Value.GetProperty("ok").GetBoolean(),
                Message: line.Value.GetProperty("message").GetString() ?? "");
        }
        catch (Exception ex)
        {
            return (false, ex.Message);
        }
    }

    public static void Logout() => Native.AuthLogout();
}
