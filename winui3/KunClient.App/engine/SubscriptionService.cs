// ─────────────────────────────────────────────────────────────────────────────
//  SubscriptionService —— 订阅中心（C# 移植，对齐 Qt kc/billing）
//
//  分层：
//    · 网络：ApiClient（握手 + HMAC 签名 + Bearer + A256GCM）。每个请求前握手；
//      SIG_* / 传输层瞬时失败 各重试一次；401/TOKEN_INVALID → 清登录态。
//    · 权益：Entitlement（纯逻辑值类型），本类只负责「拿到 → 应用」。
//    · 应用：applyEntitlement 同时写 AuthSession（login.dat）与本地缓存
//      （subscription.dat）—— 两处必须同一份结论。
//    · 缓存：%LOCALAPPDATA%\KunClientState\subscription.dat（KC1. 混淆格式）。
//  线程：所有方法可被后台线程调用（无 UI 依赖）；不做定时刷新（页面按需 refresh）。
// ─────────────────────────────────────────────────────────────────────────────
using System.IO;
using System.Text;
using System.Text.Json.Nodes;
using System.Threading;

namespace KunClient.WinUI.Engine;

internal sealed class PlanInfo
{
    public string Code = string.Empty;
    public string Name = string.Empty;
    public string Badge = string.Empty;
    public long PriceCents;
    public int DurationDays;
    public int Sort;
    public bool Featured;
}

internal sealed class OrderInfo
{
    public long Id;
    public string OrderNo = string.Empty;
    public string PlanCode = string.Empty;
    public string PlanName = string.Empty;
    public string Status = string.Empty;
    public string Provider = string.Empty;
    public long AmountCents;
    public string PayUrl = string.Empty;
    public string CreatedAt = string.Empty;
    public string PaidAt = string.Empty;
    public long ExpiresAtMs;
}

internal sealed class SubscriptionService
{
    private const string CacheXorKey = "KunClient-subscription-cache-obfuscation-key";
    private const long RefreshIntervalMs = 6L * 60 * 60 * 1000;

    public static SubscriptionService Instance { get; } = new();

    private readonly ApiClient _api = new();
    private Entitlement _entitlement = new();
    private bool _started;
    private int _refreshing;
    private Timer? _refreshTimer;

    private SubscriptionService() { }

    // ── 缓存 ──────────────────────────────────────────────────

    public static string CachePath() => AppStatePaths.Combine("subscription.dat");

    private static bool ReadCacheFile(out Entitlement cached)
    {
        cached = new Entitlement();
        byte[]? bytes = AppStatePaths.ReadAll(CachePath());
        if (bytes is null) return false;

        string? json = StoredFile.Decode(bytes, CacheXorKey);
        if (json is null) return false;

        try
        {
            if (JsonNode.Parse(json) is not JsonObject o) return false;
            cached = Entitlement.FromCacheJson(o);
            return true;
        }
        catch { return false; }
    }

    /// <summary>读缓存灌进内存（启动离线可用；不触网）。</summary>
    public bool LoadCache()
    {
        if (!ReadCacheFile(out Entitlement cached)) return false;
        _entitlement = cached;
        return true;
    }

    private bool SaveCache()
    {
        byte[] content = StoredFile.Encode(_entitlement.ToCacheJson().ToJsonString(), CacheXorKey);
        return AppStatePaths.WriteAtomic(CachePath(), content);
    }

    // ── 启动 / 刷新 ───────────────────────────────────────────

    public void Start()
    {
        if (_started) return;
        _started = true;

        LoadCache();

        AuthSession auth = AuthSession.Instance;
        auth.Restore();
        if (auth.HasToken)
        {
            ApplyAuthSessionEntitlement();
            _ = RefreshAsync();
            LoadOrders();
            ScheduleRefreshTimer();
        }
    }

    /// <summary>6 小时一次的后台续期刷新（与 Qt 版 kRefreshIntervalMs 同口径）。
    /// 非 UI 线程，误触发也安全：刷新只替换内存快照，落盘走原子写。</summary>
    private void ScheduleRefreshTimer()
    {
        if (_refreshTimer is not null) return;
        _refreshTimer = new Timer(
            _ => { if (AuthSession.Instance.HasToken) _ = RefreshAsync(); },
            null, RefreshIntervalMs, RefreshIntervalMs);
    }

    private void StopRefreshTimer()
    {
        _refreshTimer?.Dispose();
        _refreshTimer = null;
    }

    /// <summary>登录响应里的 entitlement 比缓存新（刚登录），按 serverTime 取较新的一份。</summary>
    public void ApplyAuthSessionEntitlement()
    {
        JsonObject raw = AuthSession.Instance.EntitlementObject;
        if (raw.Count == 0) return;

        Entitlement fromSession = Entitlement.FromJson(raw, NowMs());
        long sessionServerNow = fromSession.ServerNowMs;
        if (_entitlement.ServerNowMs > 0)
        {
            if (sessionServerNow <= 0 || sessionServerNow < _entitlement.ServerNowMs) return;
        }
        _entitlement = fromSession;
    }

    /// <summary>登录响应/刷新成功后把权益结论同步到三处（内存 + login.dat + 缓存）。</summary>
    public void ApplyEntitlement(Entitlement entitlement, bool persistCache)
    {
        _entitlement = entitlement.AdvancedClock(NowMs());

        // 1) 写登录态（login.dat）—— 下次启动 restore() 拿到的就是最新权益
        AuthSession.Instance.UpdateEntitlement(ToServerJson(_entitlement), persistCache);

        // 2) 写本地权益缓存（离线兜底）
        if (persistCache) SaveCache();
    }

    public async Task<bool> RefreshAsync()
    {
        // 防重入：定时器 / 启动 / 登录回调可能同时触发（与 Qt 的 m_refreshing 同口径）
        if (Interlocked.CompareExchange(ref _refreshing, 1, 0) != 0) return false;
        try
        {
            AuthSession auth = AuthSession.Instance;
            if (!auth.HasToken) return false;

            var (ok, error, body) = await SendSignedGetAsync("/api/v2/subscription/me").ConfigureAwait(false);
            if (!ok) return false;

            var (envOk, data, message) = ParseEnvelope(body);
            if (!envOk) return false;

            JsonObject? entObj = EntitlementObjectOf(data);
            if (entObj is null) return false;

            ApplyEntitlement(Entitlement.FromJson(entObj, NowMs()), persistCache: true);
            return true;
        }
        finally
        {
            Interlocked.Exchange(ref _refreshing, 0);
        }
    }

    public void Refresh() => _ = RefreshAsync();

    // ── 套餐 / 订单 ───────────────────────────────────────────

    public async Task<List<PlanInfo>> LoadPlansAsync()
    {
        var (ok, _, body) = await SendSignedGetAsync("/api/v2/subscription/plans").ConfigureAwait(false);
        if (!ok) return new List<PlanInfo>();

        var (envOk, data, _) = ParseEnvelope(body);
        if (!envOk) return new List<PlanInfo>();

        JsonArray arr = ArrayOf(data);
        List<PlanInfo> plans = new();
        foreach (JsonNode? v in arr)
        {
            if (v is not JsonObject o) continue;
            PlanInfo p = PlanFromJson(o);
            if (p.Code.Length > 0) plans.Add(p);
        }
        plans.Sort((a, b) => a.Sort != b.Sort ? a.Sort.CompareTo(b.Sort) : a.PriceCents.CompareTo(b.PriceCents));
        return plans;
    }

    public async Task<List<OrderInfo>> LoadOrdersAsync()
    {
        AuthSession auth = AuthSession.Instance;
        if (!auth.HasToken) return new List<OrderInfo>();

        var (ok, _, body) = await SendSignedGetAsync("/api/v2/subscription/orders?limit=20").ConfigureAwait(false);
        if (!ok) return new List<OrderInfo>();

        var (envOk, data, _) = ParseEnvelope(body);
        if (!envOk) return new List<OrderInfo>();

        JsonArray arr = ArrayOf(data);
        List<OrderInfo> orders = new();
        foreach (JsonNode? v in arr)
        {
            if (v is JsonObject o) orders.Add(OrderFromJson(o));
        }
        return orders;
    }

    public void LoadOrders() => _ = LoadOrdersAsync();

    // ── 下单 / 兑换 / 试用 / 查询 ─────────────────────────────

    public async Task<(bool Ok, string Message, OrderInfo? Order)> CreateOrderAsync(string planCode)
    {
        string code = (planCode ?? string.Empty).Trim();
        if (code.Length == 0) return (false, "套餐信息无效，请刷新后重试", null);

        AuthSession auth = AuthSession.Instance;
        if (!auth.HasToken) return (false, "请先登录后再订阅", null);

        var (ok, error, body) = await SendSignedPostAsync("/api/v2/subscription/orders",
            new JsonObject { ["planCode"] = code }.ToJsonString()).ConfigureAwait(false);
        if (!ok) return (false, error, null);

        var (envOk, data, message) = ParseEnvelope(body);
        if (!envOk) return (false, message, null);

        OrderInfo order = OrderFromData(data as JsonObject ?? new JsonObject());
        return (true, message, order);
    }

    public async Task<(bool Ok, string Message, string PeriodEnd)> RedeemAsync(string code)
    {
        string normalized = (code ?? string.Empty).Trim();
        if (normalized.Length == 0) return (false, "请输入兑换码", string.Empty);

        AuthSession auth = AuthSession.Instance;
        if (!auth.HasToken) return (false, "请先登录后使用兑换码", string.Empty);

        var (ok, error, body) = await SendSignedPostAsync("/api/v2/subscription/redeem",
            new JsonObject { ["code"] = normalized }.ToJsonString()).ConfigureAwait(false);
        if (!ok) return (false, error, string.Empty);

        var (envOk, data, message) = ParseEnvelope(body);
        if (!envOk) return (false, message, string.Empty);

        JsonObject dataObj = data as JsonObject ?? new JsonObject();
        JsonObject subObj = dataObj["subscription"] as JsonObject ?? new JsonObject();
        string planName = JsonStr(dataObj, "planName");
        if (planName.Length == 0) planName = JsonStr(subObj, "planName");
        string periodEnd = DateTextFromRaw(JsonStr(dataObj, "periodEnd"));
        if (periodEnd.Length == 0) periodEnd = DateTextFromRaw(JsonStr(subObj, "periodEnd"));

        // 服务端可能直接回新 entitlement；没有就主动刷新一次
        JsonObject? entObj = EntitlementObjectOf(data);
        if (entObj is not null)
            ApplyEntitlement(Entitlement.FromJson(entObj, NowMs()), persistCache: true);
        else
            _ = RefreshAsync();

        if (planName.Length == 0) planName = _entitlement.PlanName;
        if (periodEnd.Length == 0) periodEnd = DateTextFromMs(_entitlement.PeriodEndMs);
        return (true, message, periodEnd);
    }

    public async Task<(bool Ok, string Message)> StartTrialAsync()
    {
        AuthSession auth = AuthSession.Instance;
        if (!auth.HasToken) return (false, "请先登录后领取试用");

        var (ok, error, body) = await SendSignedPostAsync("/api/v2/subscription/trial",
            new JsonObject().ToJsonString()).ConfigureAwait(false);
        if (!ok) return (false, error);

        var (envOk, data, message) = ParseEnvelope(body);
        if (!envOk) return (false, message);

        JsonObject? entObj = EntitlementObjectOf(data);
        if (entObj is not null)
            ApplyEntitlement(Entitlement.FromJson(entObj, NowMs()), persistCache: true);
        else
            _ = RefreshAsync();

        return (true, string.IsNullOrEmpty(message) ? "试用已开通" : message);
    }

    /// <summary>上报诊断日志：POST /api/v2/client/logs。body 是已编码好的 JSON 字节数组。</summary>
    public async Task<(bool Ok, string Error, byte[] Body)> PostDiagnosticLogsAsync(byte[] jsonBody)
    {
        string body = Encoding.UTF8.GetString(jsonBody);
        var (ok, error, bodyBytes) = await SendSignedPostAsync("/api/v2/client/logs", body).ConfigureAwait(false);
        return (ok, error, bodyBytes);
    }

    /// <summary>云驱动列表：GET /api/v2/packages/drivers。需登录访问；返回原始 JSON 字节流。</summary>
    public async Task<(bool Ok, string Error, byte[] Body)> ListCloudDriversAsync()
        => await SendSignedGetAsync("/api/v2/packages/drivers").ConfigureAwait(false);

    // ── 登出 ───────────────────────────────────────────────────

    public void ClearForLogout()
    {
        _entitlement = new Entitlement();
        _started = false;
        StopRefreshTimer();

        // 缓存里是上一位用户的权益结论，必须删掉
        try { if (File.Exists(CachePath())) File.Delete(CachePath()); } catch { }
    }

    // ── 当前结论（CliBridge 读取）──────────────────────────────

    public Entitlement Snapshot() => _entitlement;

    // ── 签名请求（GET / POST）───────────────────────────────────
    // ① 每个请求前握手；② SIG_* → 重握手重试一次；③ 传输层瞬时失败 → 重发一次；
    // ④ 401/TOKEN_INVALID → onSessionInvalid()。只重试一次：握手限流 30 次/小时/IP。

    private async Task<(bool Ok, string Error, byte[] Body)> SendSignedGetAsync(string path, bool retried = false)
    {
        // 服务器地址 / token 允许中途变化（设置改地址、登录后 token 才有），每次必须重读
        _api.SetBaseUrl(ServerConfig.ServerUrl());
        _api.SetAuthToken(AuthSession.Instance.AuthorizationHeader);

        (bool Ok, string Error) hs = await _api.HandshakeAsync().ConfigureAwait(false);
        if (!hs.Ok) return (false, string.IsNullOrEmpty(hs.Error) ? "无法连接服务器" : hs.Error, Array.Empty<byte>());

        ApiClient.ApiResult res = await _api.GetAsync(path).ConfigureAwait(false);

        if (res.Ok) return (true, string.Empty, res.Body);

        if (!retried && IsSigError(res.ErrorCode))
            return await SendSignedGetAsync(path, retried: true).ConfigureAwait(false);

        if (!retried && res.HttpStatus <= 0 && !LooksFatal(res.Error))
            return await SendSignedGetAsync(path, retried: true).ConfigureAwait(false);

        if (IsAuthDead(res))
        {
            OnSessionInvalid();
            return (false, ErrorText(res), res.Body);
        }
        return (false, ErrorText(res), res.Body);
    }

    private async Task<(bool Ok, string Error, byte[] Body)> SendSignedPostAsync(string path, string jsonBody, bool retried = false)
    {
        _api.SetBaseUrl(ServerConfig.ServerUrl());
        _api.SetAuthToken(AuthSession.Instance.AuthorizationHeader);

        (bool Ok, string Error) hs = await _api.HandshakeAsync().ConfigureAwait(false);
        if (!hs.Ok) return (false, string.IsNullOrEmpty(hs.Error) ? "无法连接服务器" : hs.Error, Array.Empty<byte>());

        ApiClient.ApiResult res = await _api.PostAsync(path, Encoding.UTF8.GetBytes(jsonBody)).ConfigureAwait(false);

        if (res.Ok) return (true, string.Empty, res.Body);

        if (!retried && IsSigError(res.ErrorCode))
            return await SendSignedPostAsync(path, jsonBody, retried: true).ConfigureAwait(false);

        if (!retried && res.HttpStatus <= 0 && !LooksFatal(res.Error))
            return await SendSignedPostAsync(path, jsonBody, retried: true).ConfigureAwait(false);

        if (IsAuthDead(res))
        {
            OnSessionInvalid();
            return (false, ErrorText(res), res.Body);
        }
        return (false, ErrorText(res), res.Body);
    }

    private static void OnSessionInvalid()
    {
        AuthSession.Instance.Invalidate();
        // 缓存是上一位登录用户的结论，清掉
        try { if (File.Exists(CachePath())) File.Delete(CachePath()); } catch { }
    }

    // ── 解析助手 ───────────────────────────────────────────────

    /// <summary>统一响应信封 { success, message, data }。</summary>
    private static (bool Ok, JsonNode? Data, string Message) ParseEnvelope(byte[] body)
    {
        try
        {
            if (JsonNode.Parse(body) is not JsonObject root)
                return (false, null, "服务器返回格式异常");

            string message = JsonStr(root, "message");
            if (!BoolOf(root, "success"))
            {
                if (message.Length == 0) message = "请求失败，请稍后重试";
                return (false, null, message);
            }
            return (true, root["data"], message);
        }
        catch
        {
            return (false, null, "服务器返回格式异常");
        }
    }

    /// <summary>从 data 里提取 entitlement 对象：直接回 entitlement，或包一层 {entitlement,…}。</summary>
    private static JsonObject? EntitlementObjectOf(JsonNode? data)
    {
        if (data is not JsonObject obj) return null;
        if (obj["entitlement"] is JsonObject wrapped) return (JsonObject)wrapped.DeepClone();
        // 平铺形态（/me 的 data 就是 entitlement）。🔴 只认 licensed，
        // 否则「局部数据」会被误当完整 entitlement 应用，等于兑换成功反而锁用户
        if (obj.ContainsKey("licensed")) return (JsonObject)obj.DeepClone();
        return null;
    }

    private static JsonArray ArrayOf(JsonNode? data)
    {
        if (data is JsonArray arr) return arr;
        if (data is JsonObject obj)
        {
            if (obj["plans"] is JsonArray plans) return plans;
            if (obj["orders"] is JsonArray orders) return orders;
            if (obj["items"] is JsonArray items) return items;
        }
        return new JsonArray();
    }

    private static PlanInfo PlanFromJson(JsonObject o)
    {
        PlanInfo p = new()
        {
            Code = JsonStr(o, "code"),
            Name = JsonStr(o, "name"),
            Badge = JsonStr(o, "badge"),
        };
        p.PriceCents = JsonInt(o, "priceCents", JsonInt(o, "price_cents"));
        p.DurationDays = JsonInt(o, "durationDays", JsonInt(o, "duration_days"));
        p.Sort = JsonInt(o, "sort", JsonInt(o, "sort_order"));
        p.Featured = BoolOf(o, "featured", BoolOf(o, "is_featured"));
        return p;
    }

    private static OrderInfo OrderFromJson(JsonObject o)
    {
        OrderInfo order = new()
        {
            Id = JsonLong(o, "id"),
            OrderNo = FirstNonEmpty(JsonStr(o, "orderNo"), JsonStr(o, "order_no")),
            PlanCode = FirstNonEmpty(JsonStr(o, "planCode"), JsonStr(o, "plan_code")),
            PlanName = FirstNonEmpty(JsonStr(o, "planName"), JsonStr(o, "plan_name")),
            Status = JsonStr(o, "status"),
            Provider = JsonStr(o, "provider"),
            AmountCents = JsonInt(o, "amountCents", JsonInt(o, "amount_cents")),
            PayUrl = FirstNonEmpty(JsonStr(o, "payUrl"), JsonStr(o, "pay_url")),
            CreatedAt = FirstNonEmpty(JsonStr(o, "createdAt"), JsonStr(o, "created_at")),
            PaidAt = FirstNonEmpty(JsonStr(o, "paidAt"), JsonStr(o, "paid_at")),
        };
        order.ExpiresAtMs = TimeValue(o["expiresAtMs"] ?? o["expiresAt"] ?? o["expires_at"]);
        return order;
    }

    private static OrderInfo OrderFromData(JsonObject data)
    {
        JsonObject wrapped = data["order"] as JsonObject ?? new JsonObject();
        JsonObject src = wrapped.Count > 0 ? wrapped : data;
        OrderInfo order = OrderFromJson(src);
        if (order.PayUrl.Length == 0)
            order.PayUrl = FirstNonEmpty(JsonStr(data, "payUrl"), JsonStr(data, "pay_url"));
        return order;
    }

    private static string FirstNonEmpty(params string[] values)
        => values.FirstOrDefault(s => s.Length > 0) ?? string.Empty;

    private static bool IsSigError(string code)
        => code is "SIG_REQUIRED" or "SIG_SESSION_EXPIRED" or "SIG_EXPIRED"
               or "SIG_INVALID" or "SIG_REPLAY";

    private static bool IsAuthDead(ApiClient.ApiResult res)
    {
        if (res.ErrorCode is "TOKEN_INVALID" or "NO_TOKEN" or "ACCOUNT_GONE") return true;
        // 401 但不是签名协议问题 → token 已死
        return res.HttpStatus == 401 && !IsSigError(res.ErrorCode);
    }

    private static bool LooksFatal(string err)
        => err.Contains("找不到服务器", StringComparison.Ordinal)
            || err.Contains("地址为空", StringComparison.Ordinal);

    private static string ErrorText(ApiClient.ApiResult res)
        => string.IsNullOrWhiteSpace(res.Error) ? "请求失败，请稍后重试" : res.Error;

    private static JsonObject ToServerJson(Entitlement e)
    {
        JsonObject sub = new()
        {
            ["status"] = e.Status,
            ["daysLeft"] = e.DaysLeft,
            ["autoRenew"] = e.AutoRenew,
        };
        if (e.PlanCode.Length > 0) sub["planCode"] = e.PlanCode;
        if (e.PlanName.Length > 0) sub["planName"] = e.PlanName;
        if (e.PeriodStartMs > 0) sub["periodStart"] = IsoFromMs(e.PeriodStartMs);
        if (e.PeriodEndMs > 0) sub["periodEnd"] = IsoFromMs(e.PeriodEndMs);
        if (e.Source.Length > 0) sub["source"] = e.Source;

        JsonObject trial = new()
        {
            ["enabled"] = e.TrialEnabled,
            ["days"] = e.TrialDays,
            ["eligible"] = e.TrialEligible,
            ["used"] = e.TrialUsed,
        };

        JsonObject legacy = new()
        {
            ["vipLevel"] = e.IsActive || e.IsTrial ? "vip" : "normal",
            ["vipDaysLeft"] = e.DaysLeft,
        };
        if (e.PeriodEndMs > 0) legacy["vipExpireAt"] = IsoFromMs(e.PeriodEndMs);

        JsonObject o = new()
        {
            ["licensed"] = e.Licensed,
            ["reason"] = e.Reason,
            ["subscription"] = sub,
            ["trial"] = trial,
            ["isStaff"] = e.IsStaff,
            ["enforced"] = e.Enforced,
            ["legacy"] = legacy,
            ["vipDaysLeft"] = e.DaysLeft,
            ["vipLevel"] = e.IsActive || e.IsTrial ? "vip" : "normal",
        };
        if (e.ServerNowMs > 0) o["serverTime"] = IsoFromMs(e.ServerNowMs);
        if (e.PeriodEndMs > 0) o["vipExpireAt"] = IsoFromMs(e.PeriodEndMs);
        return o;
    }

    // ── JSON 助手 ───────────────────────────────────────────────

    private static string JsonStr(JsonObject? o, string key)
        => o?[key] is JsonValue jv && jv.TryGetValue(out string? s) ? s ?? string.Empty : string.Empty;

    private static bool BoolOf(JsonObject? o, string key, bool def = false)
        => o?[key] is JsonValue jv && jv.TryGetValue(out bool b) ? b : def;

    private static long JsonLong(JsonObject? o, string key)
        => o?[key] is JsonValue jv && jv.TryGetValue(out double d) ? (long)d : 0;

    private static int JsonInt(JsonObject? o, string key, int def = 0)
    {
        if (o?[key] is not JsonValue jv) return def;
        if (jv.TryGetValue(out int i)) return i;
        if (jv.TryGetValue(out double d)) return (int)d;
        if (jv.TryGetValue(out string? s) && int.TryParse(s.Trim(), out int sInt)) return sInt;
        return def;
    }

    private static string IsoFromMs(long ms)
        => ms <= 0 ? string.Empty
                   : DateTimeOffset.FromUnixTimeMilliseconds(ms)
                       .UtcDateTime.ToString("yyyy-MM-ddTHH:mm:ss.fffZ");

    private static string DateTextFromMs(long ms)
        => ms <= 0 ? string.Empty
                   : DateTimeOffset.FromUnixTimeMilliseconds(ms)
                       .UtcDateTime.ToString("yyyy-MM-dd");

    private static string DateTextFromRaw(string raw)
    {
        if (string.IsNullOrWhiteSpace(raw)) return string.Empty;
        long ms = TimeValue(JsonValue.Create(raw));
        return ms > 0 ? DateTextFromMs(ms) : raw;
    }

    private static long TimeValue(JsonNode? v)
    {
        if (v is not JsonValue jv) return 0;
        if (jv.TryGetValue(out double num))
        {
            long n = (long)num;
            return n <= 0 ? 0 : (n < 100_000_000_000L ? n * 1000 : n);
        }
        if (jv.TryGetValue(out string? s))
        {
            s = s.Trim();
            if (long.TryParse(s, out long n)) return n <= 0 ? 0 : (n < 100_000_000_000L ? n * 1000 : n);
            if (DateTimeOffset.TryParse(s, out DateTimeOffset dto)) return dto.ToUnixTimeMilliseconds();
            if (DateTime.TryParseExact(s, "yyyy-MM-dd HH:mm:ss", null,
                    System.Globalization.DateTimeStyles.AssumeUniversal | System.Globalization.DateTimeStyles.AdjustToUniversal, out DateTime dt))
                return new DateTimeOffset(dt, TimeSpan.Zero).ToUnixTimeMilliseconds();
            if (DateTime.TryParseExact(s, "yyyy-MM-dd", null,
                    System.Globalization.DateTimeStyles.AssumeUniversal | System.Globalization.DateTimeStyles.AdjustToUniversal, out DateTime dOnly))
                return new DateTimeOffset(dOnly.Date.AddSeconds(86399), TimeSpan.Zero).ToUnixTimeMilliseconds();
        }
        return 0;
    }

    private static long NowMs() => DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
}
