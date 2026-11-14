using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Net.Http;
using System.Text;
using System.Text.Json;
using System.Threading.Tasks;

namespace KunClient.WinUI.Engine;

/// <summary>
/// CLI ↔ WinUI3 桥：通过 `KunClient.exe --cli` 的 stdin/stdout NDJSON 协议
/// 拿到现有 GUI 的真实登录态与订阅状态（零协议重写、零加密混写）。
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

    /// <summary>解析 CLI 的路径（按优先级）。</summary>
    public static string? ResolveCliPath()
    {
        foreach (var env in new[] { "KC_CLI_PATH", "KC_CLI_EXE" })
        {
            var v = Environment.GetEnvironmentVariable(env);
            if (!string.IsNullOrWhiteSpace(v))
            {
                if (File.Exists(v)) return v;
                if (File.Exists(v + ".exe")) return v + ".exe";
            }
        }

        // 从 own 向上走，找到含 ../src/cpp/dist/KunClient.exe 的目录（dev 场景）
        var own = AppContext.BaseDirectory;
        var dir = new DirectoryInfo(own);
        for (int i = 0; i < 10; i++)
        {
            dir = dir.Parent;
            if (dir is null) break;
            var candidate = Path.Combine(dir.FullName, "src", "cpp", "dist", "KunClient.exe");
            if (File.Exists(candidate)) return candidate;
        }

        return null;
    }

    // ── 原子请求：发送一组命令 + quit，读取 stdout 的全部行 ───────────────
    private const int TimeoutMs = 6000;

    private sealed record Result(string Stdout, string Stderr, int ExitCode);

    private static Result Run(string cliPath, string stdin, int timeoutMs = TimeoutMs)
    {
        var psi = new ProcessStartInfo(cliPath, "--cli")
        {
            UseShellExecute = false,
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            RedirectStandardError = true,
            CreateNoWindow = true,
        };
        psi.Environment["KC_SKIP_LICENSE"] = "0";

        using var p = new Process { StartInfo = psi };
        try
        {
            p.Start();
            p.StandardInput.Write(stdin);
            p.StandardInput.Close();
            var stdout = p.StandardOutput.ReadToEnd();
            var stderr = p.StandardError.ReadToEnd();
            p.WaitForExit(timeoutMs);
            return new Result(stdout, stderr, p.HasExited ? p.ExitCode : -1);
        }
        catch (Exception ex)
        {
            return new Result("", ex.Message, -1);
        }
    }

    private static IEnumerable<JsonDocument> ReadLines(string stdout)
    {
        foreach (var raw in stdout.Split('\n', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
        {
            JsonDocument? doc = null;
            try { doc = JsonDocument.Parse(raw); }
            catch { /* 非 JSON 行（ready 等）— 忽略 */ }
            if (doc is not null) yield return doc;
        }
    }

    private static JsonElement? FirstEvent(IEnumerable<JsonDocument> docs, string eventName)
    {
        foreach (var d in docs)
            if (d.RootElement.TryGetProperty("event", out var ev) && ev.GetString() == eventName)
                return d.RootElement;
        return null;
    }

    public static AuthSnapshot? ReadAuth()
    {
        var cli = ResolveCliPath();
        if (cli is null) return null;
        var r = Run(cli, "{\"cmd\":\"auth-me\"}\n{\"cmd\":\"quit\"}\n");
        var line = FirstEvent(ReadLines(r.Stdout), "authState");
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

    public static SubSnapshot? ReadSubscription()
    {
        var cli = ResolveCliPath();
        if (cli is null) return null;
        var r = Run(cli, "{\"cmd\":\"sub-state\"}\n{\"cmd\":\"quit\"}\n");
        var line = FirstEvent(ReadLines(r.Stdout), "subState");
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

    public static (bool Ok, string Message, string Outcome, string Code, string UserName, string Role)
        Login(string user, string password, bool remember)
    {
        var cli = ResolveCliPath();
        if (cli is null) return (false, "CLI 未找到", "unknown", "", "", "");

        var input = JsonSerializer.Serialize(new { cmd = "auth-login", user, password, remember })
            + "\n";
        var r = Run(cli, input);
        var line = FirstEvent(ReadLines(r.Stdout), "authResult");
        if (line is null) return (false, r.Stderr.Trim(), "unknown", "", "", "");
        return (
            Ok: line.Value.GetProperty("ok").GetBoolean(),
            Message: line.Value.GetProperty("message").GetString() ?? "",
            Outcome: line.Value.GetProperty("outcome").GetString() ?? "unknown",
            Code: line.Value.GetProperty("code").GetString() ?? "",
            UserName: line.Value.GetProperty("userName").GetString() ?? "",
            Role: line.Value.GetProperty("role").GetString() ?? ""
        );
    }

    public static (bool Ok, string Message, string PlanName, string PeriodEnd)
        Redeem(string code)
    {
        var cli = ResolveCliPath();
        if (cli is null) return (false, "CLI 未找到", "", "");
        var input = JsonSerializer.Serialize(new { cmd = "sub-redeem", code }) + "\n";
        var r = Run(cli, input);
        var line = FirstEvent(ReadLines(r.Stdout), "subRedeem");
        if (line is null) return (false, r.Stderr.Trim(), "", "");
        return (
            Ok: line.Value.GetProperty("ok").GetBoolean(),
            Message: line.Value.GetProperty("message").GetString() ?? "",
            PlanName: line.Value.GetProperty("planName").GetString() ?? "",
            PeriodEnd: line.Value.GetProperty("periodEnd").GetString() ?? "");
    }

    public static (bool Ok, string Message) StartTrial()
    {
        var cli = ResolveCliPath();
        if (cli is null) return (false, "CLI 未找到");
        var r = Run(cli, "{\"cmd\":\"sub-trial\"}\n");
        var line = FirstEvent(ReadLines(r.Stdout), "subTrial");
        if (line is null) return (false, r.Stderr.Trim());
        return (
            Ok: line.Value.GetProperty("ok").GetBoolean(),
            Message: line.Value.GetProperty("message").GetString() ?? "");
    }

    public static void Logout()
    {
        var cli = ResolveCliPath();
        if (cli is null) return;
        Run(cli, "{\"cmd\":\"auth-logout\"}\n{\"cmd\":\"quit\"}\n");
    }

    // ── HTTP 支路（供将来换链时直接用，不依赖 CLI）──────────────────────
    public static async Task<(bool Ok, string Body)> HttpGetAsync(string url)
    {
        try
        {
            using var http = new HttpClient { Timeout = TimeSpan.FromSeconds(10) };
            return (true, await http.GetStringAsync(url));
        }
        catch (Exception ex)
        {
            return (false, ex.Message);
        }
    }
}
