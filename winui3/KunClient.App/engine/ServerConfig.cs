// ─────────────────────────────────────────────────────────────────────────────
//  ServerConfig —— 服务器地址解析（对齐 Qt kc/config/ClientConfig.{h,cpp}）
//    优先级：环境变量 KUNCLIENT_SERVER_URL → 状态目录配置 → 旧目录配置 →
//            本地配置（exe 同目录）→ 内嵌默认值（本工程无 Qt 资源，固定 kunawa.cn）
//    约束：https only（http 只允许本机/内网）；自定义域名需 KUNCLIENT_ALLOW_CUSTOM_SERVER=1；
//          官方域名白名单：kunawa.cn（含子域）+ localhost 系。
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Text.Json;

namespace KunClient.WinUI.Engine;

internal static class ServerConfig
{
    private const string EnvVar = "KUNCLIENT_SERVER_URL";
    private const string EnvAllowCustom = "KUNCLIENT_ALLOW_CUSTOM_SERVER";
    private const string ConfigFileName = "KunClient.config.json";
    private const string LocalConfigFileName = "KunClient.config.local.json";
    private const string DefaultServerUrl = "https://kunawa.cn";

    public static string ServerUrl()
    {
        string v = ResolveServerUrl();
        return string.IsNullOrEmpty(v) ? DefaultServerUrl : v;
    }

    private static string ResolveServerUrl()
    {
        string v = Accept(Environment.GetEnvironmentVariable(EnvVar));
        if (v.Length > 0) return v;

        string[] files =
        {
            Path.Combine(AppStatePaths.Root(), ConfigFileName),
            AppStatePaths.Legacy(ConfigFileName),
            Path.Combine(AppContext.BaseDirectory, LocalConfigFileName),
            Path.Combine(AppContext.BaseDirectory, ConfigFileName),
        };
        foreach (string file in files)
        {
            v = Accept(ReadServerUrl(file));
            if (v.Length > 0) return v;
        }
        return string.Empty;
    }

    private static string ReadServerUrl(string file)
    {
        try
        {
            if (!File.Exists(file)) return string.Empty;
            using JsonDocument doc = JsonDocument.Parse(File.ReadAllText(file));
            if (doc.RootElement.ValueKind == JsonValueKind.Object &&
                doc.RootElement.TryGetProperty("serverUrl", out JsonElement el) &&
                el.ValueKind == JsonValueKind.String)
                return el.GetString() ?? string.Empty;
            return string.Empty;
        }
        catch { return string.Empty; } // 配置损坏时回落下一优先级
    }

    private static string Accept(string? url)
    {
        string v = Normalize(url);
        if (v.Length == 0) return string.Empty;
        if (IsTrustedHost(v)) return v;
        if (CustomServerAllowed()) return v;
        return string.Empty;
    }

    private static string Normalize(string? url)
    {
        string v = url?.Trim() ?? string.Empty;
        if (v.Length == 0) return string.Empty;
        while (v.EndsWith("/", StringComparison.Ordinal)) v = v.Substring(0, v.Length - 1);

        // 只写了域名时补 https://（不补 http：明文会把凭据摆进共享网络）
        if (!v.StartsWith("http://", StringComparison.OrdinalIgnoreCase) &&
            !v.StartsWith("https://", StringComparison.OrdinalIgnoreCase))
            v = "https://" + v;

        if (IsInsecureRemote(v)) return string.Empty;
        return v;
    }

    private static bool IsInsecureRemote(string url)
    {
        if (!url.StartsWith("http://", StringComparison.OrdinalIgnoreCase)) return false;
        string? host = HostOf(url);
        return host is null || !IsLocalHost(host);
    }

    private static string? HostOf(string url)
    {
        if (!Uri.TryCreate(url, UriKind.Absolute, out Uri? uri)) return null;
        string host = uri.Host.ToLowerInvariant();
        if (host.StartsWith('[') && host.EndsWith(']')) host = host.Substring(1, host.Length - 2);
        return host;
    }

    private static bool IsTrustedHost(string url)
    {
        string? host = HostOf(url);
        if (string.IsNullOrEmpty(host)) return false;

        // 官方域名（含子域）；避免「kunawa.cn.evil.com」后缀伪造，必须整串或点分边界比较
        if (host == "kunawa.cn" || host.EndsWith(".kunawa.cn", StringComparison.Ordinal))
            return true;

        return IsLocalHost(host);
    }

    private static bool CustomServerAllowed()
    {
        string v = Environment.GetEnvironmentVariable(EnvAllowCustom) ?? string.Empty;
        return v == "1" || v.Equals("true", StringComparison.OrdinalIgnoreCase);
    }

    private static bool IsLocalHost(string host)
    {
        if (host is "localhost" or "127.0.0.1" or "::1" or "0.0.0.0") return true;
        if (host.EndsWith(".local", StringComparison.Ordinal) ||
            host.EndsWith(".lan", StringComparison.Ordinal) ||
            host.EndsWith(".internal", StringComparison.Ordinal)) return true;

        string[] parts = host.Split('.');
        if (parts.Length == 4 &&
            int.TryParse(parts[0], out int a) &&
            int.TryParse(parts[1], out int b))
        {
            if (a == 10) return true;                          // 10.0.0.0/8
            if (a == 192 && b == 168) return true;             // 192.168.0.0/16
            if (a == 172 && b >= 16 && b <= 31) return true;   // 172.16.0.0/12
            if (a == 169 && b == 254) return true;             // 169.254.0.0/16
        }
        return false;
    }
}
