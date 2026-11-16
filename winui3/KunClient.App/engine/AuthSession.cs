// ─────────────────────────────────────────────────────────────────────────────
//  AuthSession —— 登录态（token / 用户信息 / 权益）（C# 移植，对齐 Qt kc/auth）
//
//  落盘：%LOCALAPPDATA%\KunClientState\login.dat（KC1. 混淆格式，与 Qt 双向兼容）
//    明文 JSON = {username,token,role,signature,entitlement,expiresAtMs,savedAtMs,password:""}
//    🔴 绝不存密码；password 字段恒空（老版本 C# 会写进去，这里整份覆盖掉）。
//    🔴 这不是加密（固定 XOR + Base64）。防护只有目录 ACL + 不存密码。
//
//  登录流程：handshake（拿 sid/secret）→ POST /api/v2/login（签名+加密）→
//            解析 data.token/username/role/entitlement/expiresIn → 落盘（remember=true）。
//  失败分类：Network / BadCredentials(401) / Banned(403 BANNED) / TwoFactor(403 2FA) /
//            RateLimited(429) / ServerBusy(5xx) / Protocol(SIG_* 或响应异常) / Unknown。
//  重试：SIG_* → 重握手 + 重试一次；传输层瞬时失败（httpStatus<=0）→ 重发一次。
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Text;
using System.Text.Json.Nodes;

namespace KunClient.WinUI.Engine;

internal enum LoginOutcome { Ok, Invalid, BadCredentials, Banned, TwoFactor, RateLimited, ServerBusy, Protocol, Network, Unknown }

internal sealed class LoginResult
{
    public LoginOutcome Outcome = LoginOutcome.Invalid;
    public string Message = string.Empty;
    public string Code = string.Empty;

    // 成功侧
    public string Username = string.Empty;
    public string Role = string.Empty;

    // Banned 侧
    public string BannedUntil = string.Empty;
    public bool Permanent;
    public string AppealStatus = string.Empty;

    // TwoFactor 侧
    public string TwoFactorTicket = string.Empty;
    public string MaskedEmail = string.Empty;

    public bool Ok => Outcome == LoginOutcome.Ok;
    public bool IsAuthRejection => Outcome is LoginOutcome.BadCredentials
        or LoginOutcome.Banned or LoginOutcome.TwoFactor;
    public bool IsNetworkFailure => Outcome == LoginOutcome.Network;
}

internal sealed class AuthSession
{
    private const string LoginXorKey = "KunClient-login-state-obfuscation-key";
    private const long LoginInFlightTimeoutMs = 60_000;
    private const string RoleUser = "普通用户";
    private const string RoleAdmin = "管理员";
    private const string RoleDeveloper = "开发者";

    public static AuthSession Instance { get; } = new();

    private readonly ApiClient _api = new();
    // 订阅/权益刷新回写用**同一个**请求入口（与 Qt 共享 ApiClient 的会话与加密密钥）

    private string _username = string.Empty;
    private string _token = string.Empty;
    private string _role = string.Empty;
    private string _signature = string.Empty;
    private JsonObject _entitlement = new();
    private long _expiresAtMs;

    private bool _loginInFlight;
    private long _loginStartedMs;
    private long _loginGeneration;

    private AuthSession()
    {
        _api.SetBaseUrl(ServerConfig.ServerUrl());
    }

    // ── 状态 ───────────────────────────────────────────────────────────────

    public bool HasToken => _token.Length > 0;

    public bool IsLoggedIn
    {
        get
        {
            if (_token.Length == 0) return false;
            // 到期时间过期只引导重新登录，不拒绝本来会成功的请求（授权永远在服务端）
            if (_expiresAtMs <= 0) return true;
            return _expiresAtMs > DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        }
    }

    public string AuthorizationHeader => _token.Length == 0 ? string.Empty : "Bearer " + _token;

    public string Username => _username;
    public string Role => _role;
    public string Signature => _signature;

    public string RoleLabel() => RoleLabelOf(_role);

    public string VipLevel() => JsonStr(_entitlement, "vipLevel");

    public string VipLevelLabel()
    {
        string level = VipLevel().Trim().ToLowerInvariant();
        return level switch
        {
            "normal" => RoleUser,
            "vip" => "高级会员",
            "svip" => "特权会员",
            _ => string.Empty,
        };
    }

    public string VipExpireAt() => JsonStr(_entitlement, "vipExpireAt");

    /// <summary>展示层：licensed 字段缺失按 true（服务端没结论就别拦展示，授权交给 401）。</summary>
    public bool Licensed()
    {
        JsonNode? v = _entitlement["licensed"];
        return v is JsonValue jv && jv.TryGetValue(out bool b) ? b : true;
    }

    public string EntitlementReason() => JsonStr(_entitlement, "reason");

    public JsonObject EntitlementObject => (JsonObject)_entitlement.DeepClone();

    public long ExpiresAtMs => _expiresAtMs;

    public void UpdateEntitlement(JsonObject entitlement, bool persist)
    {
        // 只替换权益对象；token/用户信息/到期不动——否则一次订阅刷新会写半截登录态
        _entitlement = (JsonObject)entitlement.DeepClone();
        if (persist) SaveToDisk();
    }

    // ── 登录 / 登出 ────────────────────────────────────────────────────────

    public LoginResult Login(string username, string password, bool remember)
        => LoginCoreAsync("/api/v2/login", new JsonObject
        {
            ["username"] = (username ?? string.Empty).Trim(),
            ["password"] = password ?? string.Empty,
            ["app"] = "client",
        }, string.IsNullOrWhiteSpace(username) || string.IsNullOrEmpty(password) ? "请输入用户名和密码" : null,
           remember, generation: ++_loginGeneration)
        .GetAwaiter().GetResult();

    /// <summary>密钥登录（/api/v2/auth/key-login）。key 形如 KUN-XXXX-XXXX-XXXX，Trim 后原样发送。</summary>
    public LoginResult LoginWithKey(string key, bool remember)
        => LoginCoreAsync("/api/v2/auth/key-login", new JsonObject
        {
            ["key"] = (key ?? string.Empty).Trim(),
            ["app"] = "client",
        }, string.IsNullOrWhiteSpace(key) ? "请输入密钥" : null,
           remember, generation: ++_loginGeneration)
        .GetAwaiter().GetResult();

    /// <summary>邮箱验证码登录（/api/v2/auth/code-login）。先从 /api/v2/auth/send-code 拿验证码。</summary>
    public LoginResult LoginWithEmailCode(string email, string code, bool remember)
        => LoginCoreAsync("/api/v2/auth/code-login", new JsonObject
        {
            ["email"] = (email ?? string.Empty).Trim(),
            ["code"] = (code ?? string.Empty).Trim(),
            ["app"] = "client",
        }, string.IsNullOrWhiteSpace(email) || string.IsNullOrWhiteSpace(code) ? "请输入邮箱和验证码" : null,
           remember, generation: ++_loginGeneration)
        .GetAwaiter().GetResult();

    /// <summary>发送邮箱登录验证码（/api/v2/auth/send-code，type=login）。成功返回 ok + 空 Error。</summary>
    public async Task<(bool Ok, string Error)> RequestEmailCodeAsync(string email)
    {
        string mail = (email ?? string.Empty).Trim();
        if (mail.Length == 0 || !mail.Contains('@') || mail.EndsWith("@", StringComparison.Ordinal))
            return (false, "请输入正确的邮箱");

        try
        {
            _api.SetBaseUrl(ServerConfig.ServerUrl());
            var (hsOk, hsErr) = await _api.HandshakeAsync().ConfigureAwait(false);
            if (!hsOk) return (false, string.IsNullOrEmpty(hsErr) ? "无法连接服务器" : hsErr);

            byte[] body = Encoding.UTF8.GetBytes(new JsonObject
            {
                ["email"] = mail,
                ["type"] = "login",
                ["app"] = "client",
            }.ToJsonString());

            ApiClient.ApiResult res = await _api.PostAsync("/api/v2/auth/send-code", body).ConfigureAwait(false);
            if (res.Ok) return (true, string.Empty);
            return (false, string.IsNullOrEmpty(res.Error) ? "验证码发送失败，请稍后重试" : res.Error);
        }
        catch (Exception ex) { return (false, ex.Message); }
    }

    private async Task<LoginResult> LoginCoreAsync(string path, JsonObject body,
        string? invalidMessage, bool remember, long generation, bool retried = false)
    {
        // ── 本地校验：不发请求就知道结果的，别浪费一次网络往返 ──
        if (invalidMessage is not null)
            return new LoginResult { Outcome = LoginOutcome.Invalid, Message = invalidMessage };

        // 防重复提交（登录按钮/回车连点）
        if (_loginInFlight && DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() - _loginStartedMs < LoginInFlightTimeoutMs)
            return new LoginResult { Outcome = LoginOutcome.Invalid, Message = "正在登录，请稍候" };

        _loginInFlight = true;
        _loginStartedMs = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();

        // 服务器地址可能在设置里改过，每次登录都重读
        _api.SetBaseUrl(ServerConfig.ServerUrl());

        return await SendAuthRequestAsync(path, body, remember, generation, retried)
            .ConfigureAwait(false);
    }

    private async Task<LoginResult> SendAuthRequestAsync(string path, JsonObject body,
        bool remember, long generation, bool retried)
    {
        bool Stale() => generation != _loginGeneration;

        // 先握手再登录（这些端点在服务端 SIG_REQUIRED_PATHS 里）
        var (hsOk, hsErr) = await _api.HandshakeAsync().ConfigureAwait(false);
        if (Stale()) return new LoginResult { Outcome = LoginOutcome.Unknown };
        if (!hsOk)
        {
            _loginInFlight = false;
            return new LoginResult
            {
                Outcome = LoginOutcome.Network,
                Message = string.IsNullOrEmpty(hsErr) ? "无法连接服务器" : hsErr,
            };
        }

        byte[] bodyBytes = Encoding.UTF8.GetBytes(body.ToJsonString());
        ApiClient.ApiResult res = await _api.PostAsync(path, bodyBytes).ConfigureAwait(false);
        if (Stale()) return new LoginResult { Outcome = LoginOutcome.Unknown };

        if (res.Ok)
        {
            LoginResult r = ParseSuccessBody(res.Body, out JsonObject? data);
            if (r.Ok)
            {
                _loginInFlight = false;
                ApplyLogin(r, data, remember);
                return r;
            }
            // 200 但 data 不完整 —— 当协议错误处理
            _loginInFlight = false;
            return r;
        }

        // ── 签名会话问题：重握手一次再试 ──
        if (!retried && IsSigError(res.ErrorCode))
        {
            return await SendAuthRequestAsync(path, body, remember, generation, retried: true)
                .ConfigureAwait(false);
        }

        // ── 传输层瞬时失败（httpStatus<=0：「Connection closed」/超时）：重发一次 ──
        if (!retried && res.HttpStatus <= 0 && !IsFatal(res.Error))
        {
            return await SendAuthRequestAsync(path, body, remember, generation, retried: true)
                .ConfigureAwait(false);
        }

        _loginInFlight = false;
        LoginResult classified = ClassifyFailure(res);
        // 服务端明确说 token 死了：清掉本地残留（C# 早期踩过「显示已登录、全 401」的坑）
        if (res.ErrorCode is "TOKEN_INVALID" or "ACCOUNT_GONE" or "NO_TOKEN")
            Logout();
        return classified;
    }

    private static bool IsSigError(string code)
        => code is "SIG_REQUIRED" or "SIG_SESSION_EXPIRED" or "SIG_EXPIRED"
               or "SIG_INVALID" or "SIG_REPLAY";

    private static bool IsFatal(string err)
        => err.Contains("找不到服务器", StringComparison.Ordinal)
            || err.Contains("地址为空", StringComparison.Ordinal);

    // ── 结果解析 ─────────────────────────────────────────────

    private static LoginResult ParseSuccessBody(byte[] body, out JsonObject? dataOut)
    {
        LoginResult r = new() { Outcome = LoginOutcome.Protocol };

        JsonNode? node;
        try { node = JsonNode.Parse(body); } catch { node = null; }
        if (node is not JsonObject root)
        {
            r.Message = "服务器返回格式异常";
            dataOut = null;
            return r;
        }

        // 2xx 但 success=false：理论上不会发生，当「业务拒绝」处理
        if (BoolOf(root, "success") != true)
        {
            r.Outcome = LoginOutcome.Unknown;
            r.Message = JsonStr(root, "message");
            if (r.Message.Length == 0) r.Message = "登录失败，请稍后重试";
            r.Code = JsonStr(root, "code");
            dataOut = null;
            return r;
        }

        JsonObject data = root["data"] as JsonObject ?? new JsonObject();
        string token = JsonStr(data, "token");
        string user = JsonStr(data, "username");

        // token/username 缺一个都不能算登录成功
        if (token.Length == 0 || user.Length == 0)
        {
            r.Message = "服务端返回数据不完整，请稍后重试";
            dataOut = null;
            return r;
        }

        r.Outcome = LoginOutcome.Ok;
        r.Message = "登录成功";
        r.Username = user;
        r.Role = JsonStr(data, "role");
        dataOut = data;
        return r;
    }

    private static LoginResult ClassifyFailure(ApiClient.ApiResult res)
    {
        LoginResult r = new() { Code = res.ErrorCode };
        string serverMsg = res.Error;

        // 传输层：连不上 / 超时 / DNS 失败（httpStatus 通常为 0）
        if (res.HttpStatus <= 0)
        {
            r.Outcome = LoginOutcome.Network;
            r.Message = serverMsg.Length > 0 ? serverMsg : "无法连接服务器，请检查网络后重试";
            return r;
        }

        // 协议层：签名会话问题。必须单独分类，否则会被误报成「密码错误」
        if (IsSigError(r.Code))
        {
            r.Outcome = LoginOutcome.Protocol;
            r.Message = serverMsg.Length > 0 ? serverMsg : "客户端与服务器的通信协议不匹配，请升级到最新版本";
            return r;
        }

        // 403 业务拒绝：封禁 / 2FA（带业务字段，必须一起带出去）
        if (res.HttpStatus == 403)
        {
            JsonObject root = new();
            try { if (JsonNode.Parse(res.Body) is JsonObject o) root = o; } catch { /* 兜底 */ }
            JsonObject data = root["data"] as JsonObject ?? new JsonObject();

            if (r.Code == "BANNED")
            {
                r.Outcome = LoginOutcome.Banned;
                r.Message = serverMsg.Length > 0 ? serverMsg : "账号已被封禁，暂无法登录";
                r.BannedUntil = JsonStr(root, "until");
                r.Permanent = BoolOf(root, "permanent") ?? false;
                if (root["appeal"] is JsonObject appeal) r.AppealStatus = JsonStr(appeal, "status");
                return r;
            }
            if (r.Code == "2FA_REQUIRED")
            {
                r.Outcome = LoginOutcome.TwoFactor;
                r.Message = serverMsg.Length > 0 ? serverMsg : "账号已开启登录双重验证，请输入验证码";
                r.TwoFactorTicket = JsonStr(data, "ticket");
                r.MaskedEmail = JsonStr(data, "maskedEmail");
                return r;
            }
            r.Outcome = LoginOutcome.Unknown;
            r.Message = serverMsg.Length > 0 ? serverMsg : "服务器拒绝了这次登录";
            return r;
        }

        // 401：凭据问题
        if (res.HttpStatus == 401)
        {
            r.Outcome = LoginOutcome.BadCredentials;
            r.Message = serverMsg.Length > 0 ? serverMsg : "用户名或密码错误";
            return r;
        }

        // 429：防撞库限流
        if (res.HttpStatus == 429)
        {
            r.Outcome = LoginOutcome.RateLimited;
            r.Message = serverMsg.Length > 0 ? serverMsg : "登录尝试过于频繁，请稍后再试";
            return r;
        }

        // 5xx：服务端故障
        if (res.HttpStatus >= 500)
        {
            r.Outcome = LoginOutcome.ServerBusy;
            r.Message = serverMsg.Length > 0 ? serverMsg : "服务器繁忙，请稍后重试";
            return r;
        }

        r.Outcome = LoginOutcome.Unknown;
        r.Message = serverMsg.Length > 0 ? serverMsg : $"登录失败（HTTP {res.HttpStatus}）";
        return r;
    }

    // ── 应用结果 / 落盘 ─────────────────────────────────────

    private void ApplyLogin(LoginResult result, JsonObject? data, bool remember)
    {
        _username = result.Username;
        _role = result.Role;
        _token = JsonStr(data, "token");
        _signature = JsonStr(data, "signature");
        _entitlement = data?["entitlement"] as JsonObject ?? new JsonObject();

        // expiresIn 是秒（服务端下发 86400）；缺失/非正数按 24h 兜底
        long expiresIn = 86400;
        if (data?["expiresIn"] is JsonValue exp && exp.TryGetValue(out double sec) && sec > 0)
            expiresIn = (long)sec;
        _expiresAtMs = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() + expiresIn * 1000;

        if (remember) SaveToDisk();
        else RemoveAllFiles();  // 不勾「记住」：磁盘上不留任何东西（含旧凭据）
    }

    private bool SaveToDisk()
    {
        if (_token.Length == 0) return false;   // 没有 token 别写（防半截登录态落盘）

        JsonObject o = new()
        {
            ["username"] = _username,
            ["token"] = _token,
            ["role"] = _role,
            ["signature"] = _signature,
            ["entitlement"] = (JsonObject)_entitlement.DeepClone(),
            ["expiresAtMs"] = (double)_expiresAtMs,
            ["savedAtMs"] = (double)DateTimeOffset.UtcNow.ToUnixTimeMilliseconds(),
            ["password"] = string.Empty,   // 🔴 恒空：覆盖掉老版本 C# 写进去的密码
        };

        byte[] content = StoredFile.Encode(o.ToJsonString(), LoginXorKey);
        return AppStatePaths.WriteAtomic(StoragePath(), content);
    }

    public static string StoragePath() => AppStatePaths.Combine("login.dat");

    private static void RemoveAllFiles()
    {
        // 三个位置都要删（新 + 旧缓存目录 + 更早历史目录），否则凭据会「复活」
        foreach (string p in new[] { StoragePath(), AppStatePaths.Legacy("login.dat"), AppStatePaths.Legacy2("login.dat") })
        {
            try { if (File.Exists(p)) File.Delete(p); } catch { /* 删不掉不该让退出登录报错 */ }
        }
    }

    public bool Restore()
    {
        // 已有内存态就不覆盖
        if (_token.Length > 0) return true;

        foreach (string candidate in new[] { StoragePath(), AppStatePaths.Legacy("login.dat"), AppStatePaths.Legacy2("login.dat") })
        {
            byte[]? bytes = AppStatePaths.ReadAll(candidate);
            if (bytes is null) continue;

            string? json = StoredFile.Decode(bytes, LoginXorKey);
            if (json is null) continue;

            JsonObject o;
            try { if (JsonNode.Parse(json) is not JsonObject parsed) continue; o = parsed; }
            catch { continue; }

            string token = JsonStr(o, "token");
            if (token.Length == 0) continue;

            _username = JsonStr(o, "username");
            _token = token;
            _role = JsonStr(o, "role");
            _signature = JsonStr(o, "signature");
            _entitlement = o["entitlement"] as JsonObject ?? new JsonObject();

            long expiresAt = 0;
            if (o["expiresAtMs"] is JsonValue exp && exp.TryGetValue(out double ms) && ms > 0)
                expiresAt = (long)ms;
            _expiresAtMs = expiresAt;

            // 从旧目录读到 → 顺手搬到新目录（旧目录会被退出清理删掉）
            if (!string.Equals(candidate, StoragePath(), StringComparison.OrdinalIgnoreCase))
            {
                SaveToDisk();
                try { if (File.Exists(candidate)) File.Delete(candidate); } catch { }
            }
            return true;
        }
        return false;
    }

    public void Logout()
    {
        // 服务端没有登出接口（JWT 自包含、无法吊销）—— 纯本地动作
        _username = string.Empty;
        _token = string.Empty;
        _role = string.Empty;
        _signature = string.Empty;
        _entitlement = new JsonObject();
        _expiresAtMs = 0;
        _loginInFlight = false;
        ++_loginGeneration;   // 让还在途中的登录回调作废
        RemoveAllFiles();
    }

    public void Invalidate() => Logout();

    // ── JSON 助手 ──────────────────────────────────────────────

    internal static string JsonStr(JsonObject? o, string key)
        => o?[key] is JsonValue jv && jv.TryGetValue(out string? s) ? s ?? string.Empty : string.Empty;

    internal static bool? BoolOf(JsonObject? o, string key)
        => o?[key] is JsonValue jv && jv.TryGetValue(out bool b) ? b : null;

    internal static string RoleLabelOf(string role)
    {
        string r = (role ?? string.Empty).Trim().ToLowerInvariant();
        return r switch
        {
            "user" => RoleUser,
            "admin" => RoleAdmin,
            "developer" => RoleDeveloper,
            _ => role ?? string.Empty,
        };
    }
}
