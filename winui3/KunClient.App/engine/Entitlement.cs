// ─────────────────────────────────────────────────────────────────────────────
//  Entitlement —— 订阅权益值快照（对齐 Qt kc/billing/Entitlement.{h,cpp}）
//  口径（与服务端 entitlementOf() 逐字对应）：
//    licensed     服务端最终结论；false 时 reason 是可直接展示的中文
//    subscription 当前订阅（none / trialing / active / expired）
//    trial        试用资格 / 是否用过
//  🔴 旧字段（vipExpireAt / vipLevel / vipDaysLeft，可能在顶层或 legacy 子对象）
//     只作展示补全（planName / periodEnd / daysLeft），**绝不参与放行判断**。
//  🔴 到期 + 72h 离线宽限：`now < periodEnd + 72h`，恰好在边界的那一毫秒判过期。
//  🔴 时钟回拨：now 比 lastSeenLocalMs 回退 > 5min → activeAt() 直接 false。
// ─────────────────────────────────────────────────────────────────────────────
using System.Globalization;
using System.Text.Json.Nodes;

namespace KunClient.WinUI.Engine;

internal sealed class Entitlement
{
    public const long OfflineGraceMs = 72L * 3600 * 1000;
    public const long ClockRollbackToleranceMs = 5L * 60 * 1000;
    private const long DayMs = 24L * 3600 * 1000;

    public bool Licensed;
    public string Reason = string.Empty;

    // ── subscription ──────────────────────────────────────────
    public string Status = "none";          // none | trialing | active | expired
    public string PlanCode = string.Empty;
    public string PlanName = string.Empty;
    public long PeriodStartMs;
    public long PeriodEndMs;
    public int DaysLeft;
    public string Source = string.Empty;
    public bool AutoRenew;

    // ── trial ─────────────────────────────────────────────────
    public bool TrialEnabled;
    public int TrialDays;
    public bool TrialEligible;
    public bool TrialUsed;

    public bool IsStaff;
    /// <summary>服务端是否仍在强制订阅。false = 紧急回滚（按已授权放行）。缺失按 true。</summary>
    public bool Enforced = true;

    // ── 时间戳（本地毫秒）─────────────────────────────────────
    public long ServerNowMs;                 // 服务端 serverTime；0 = 未知
    public long FetchedAtMs;                 // 本次快照拉取时刻（本地钟）
    public long LastSeenLocalMs;             // 历史见过的最大本地时刻（时钟回拨检测）

    public bool IsTrial => Status == "trialing";
    public bool IsActive => Status == "active";

    // ── JSON 取值助手 ──────────────────────────────────────────

    private static string StrOf(JsonObject? o, string key)
        => o?[key] is JsonValue jv && jv.TryGetValue(out string? s) ? s ?? string.Empty : string.Empty;

    private static bool BoolOf(JsonObject? o, string key, bool def = false)
    {
        JsonNode? v = o?[key];
        return v is JsonValue jv && jv.TryGetValue(out bool b) ? b : def;
    }

    private static int IntOf(JsonObject? o, string key, int def = 0)
    {
        JsonNode? v = o?[key];
        if (v is JsonValue jv)
        {
            if (jv.TryGetValue(out int i)) return i;
            if (jv.TryGetValue(out double d)) return (int)d;
            if (jv.TryGetValue(out string? s) && int.TryParse(s.Trim(), out int sInt)) return sInt;
        }
        return def;
    }

    /// <summary>解析服务端时间。支持 ISO 8601 / SQLite "yyyy-MM-dd HH:mm:ss"（UTC）/
    /// 只有日期（→ 当天 23:59:59 UTC）/ 数值（Unix 毫秒，<1e12 按秒理解）。</summary>
    private static long TimeOf(JsonNode? v)
    {
        if (v is JsonValue jv)
        {
            if (jv.TryGetValue(out double num))
            {
                long n = (long)num;
                if (n <= 0) return 0;
                return n < 100_000_000_000L ? n * 1000 : n;
            }
            if (jv.TryGetValue(out string? raw))
            {
                string s = raw.Trim();
                if (s.Length == 0) return 0;
                if (long.TryParse(s, NumberStyles.Integer, CultureInfo.InvariantCulture, out long n))
                {
                    if (n <= 0) return 0;
                    return n < 100_000_000_000L ? n * 1000 : n;
                }
                // ISO 8601（含 Z / 毫秒）
                if (DateTimeOffset.TryParse(s, CultureInfo.InvariantCulture,
                        DateTimeStyles.AssumeUniversal | DateTimeStyles.AdjustToUniversal,
                        out DateTimeOffset dto))
                    return dto.ToUnixTimeMilliseconds();
                // SQLite datetime('now')：UTC，无时区后缀
                if (DateTime.TryParseExact(s, "yyyy-MM-dd HH:mm:ss", CultureInfo.InvariantCulture,
                        DateTimeStyles.AssumeUniversal | DateTimeStyles.AdjustToUniversal, out DateTime dt))
                    return new DateTimeOffset(dt, TimeSpan.Zero).ToUnixTimeMilliseconds();
                // 只有日期：当天结束（23:59:59 UTC）
                if (DateTime.TryParseExact(s, "yyyy-MM-dd", CultureInfo.InvariantCulture,
                        DateTimeStyles.AssumeUniversal | DateTimeStyles.AdjustToUniversal, out DateTime dOnly))
                    return new DateTimeOffset(dOnly.Date.AddSeconds(24 * 3600 - 1), TimeSpan.Zero)
                        .ToUnixTimeMilliseconds();
            }
        }
        return 0;
    }

    private static long TimeOf(JsonObject? o, string key) => TimeOf(o?[key]);

    /// <summary>剩余天数：服务端给了用服务端的；缺省按 periodEnd 向上取整。</summary>
    private static int DaysLeftFrom(long periodEndMs, long serverNowMs, long fetchedAtMs, int serverDaysLeft)
    {
        if (serverDaysLeft > 0) return serverDaysLeft;
        if (periodEndMs <= 0) return 0;
        long reference = serverNowMs > 0 ? serverNowMs : fetchedAtMs;
        if (reference <= 0) return 0;
        long diff = periodEndMs - reference;
        if (diff <= 0) return 0;
        return (int)((diff + DayMs - 1) / DayMs);
    }

    private static string NormalizedStatus(string raw, bool licensed)
    {
        string s = (raw ?? string.Empty).Trim().ToLowerInvariant();
        if (s is "trialing" or "trial") return "trialing";
        if (s == "active") return "active";
        if (s == "expired") return "expired";
        if (s is "none" or "") return "none";
        // 未知枚举：licenses 也不放行（不认得的不该当 active）
        _ = licensed;
        return "none";
    }

    private static string LegacyLevelLabel(string level)
    {
        string l = (level ?? string.Empty).Trim().ToLowerInvariant();
        return l switch { "vip" => "高级会员", "svip" => "特权会员", "normal" => "普通用户", _ => string.Empty };
    }

    // ── fromJson —— 服务端 entitlement 对象 → 值快照 ────────────

    public static Entitlement FromJson(JsonObject entitlement, long fetchedAtLocalMs)
    {
        Entitlement e = new()
        {
            FetchedAtMs = Math.Max(fetchedAtLocalMs, 0),
            LastSeenLocalMs = Math.Max(fetchedAtLocalMs, 0),
        };

        // licensed 缺失按 false：服务端没给结论就别放行（区别于展示层缺省 true）
        e.Licensed = BoolOf(entitlement, "licensed");
        e.Reason = StrOf(entitlement, "reason");
        e.IsStaff = BoolOf(entitlement, "isStaff");
        e.Enforced = BoolOf(entitlement, "enforced", true);
        e.ServerNowMs = TimeOf(entitlement, "serverTime");

        // 旧字段（只作展示，不参与放行）：两个来源都认
        var legacy = entitlement["legacy"] as JsonObject;
        string legacyLevel = StrOf(legacy, "vipLevel");
        if (legacyLevel.Length == 0) legacyLevel = StrOf(entitlement, "vipLevel");
        long legacyExpire = TimeOf(legacy, "vipExpireAt");
        if (legacyExpire <= 0) legacyExpire = TimeOf(entitlement, "vipExpireAt");
        int legacyDays = IntOf(legacy, "vipDaysLeft", -1);
        if (legacyDays < 0) legacyDays = IntOf(entitlement, "vipDaysLeft");

        // subscription 块
        var subVal = entitlement["subscription"];
        if (subVal is JsonObject sub)
        {
            e.Status = NormalizedStatus(StrOf(sub, "status"), e.Licensed);
            e.PlanCode = StrOf(sub, "planCode");
            e.PlanName = StrOf(sub, "planName");
            e.PeriodStartMs = TimeOf(sub, "periodStart");
            e.PeriodEndMs = TimeOf(sub, "periodEnd");
            e.DaysLeft = DaysLeftFrom(e.PeriodEndMs, e.ServerNowMs, e.FetchedAtMs, IntOf(sub, "daysLeft"));
            e.Source = StrOf(sub, "source");
            e.AutoRenew = BoolOf(sub, "autoRenew");
        }
        else
        {
            e.Status = "none";
            e.PeriodEndMs = legacyExpire;
            e.PlanName = LegacyLevelLabel(legacyLevel);
            e.DaysLeft = legacyDays >= 0
                ? legacyDays
                : DaysLeftFrom(legacyExpire, e.ServerNowMs, e.FetchedAtMs, 0);
            if (legacyExpire > 0) e.Source = "legacy";
        }

        // trial 块
        var trial = entitlement["trial"] as JsonObject;
        e.TrialEnabled = BoolOf(trial, "enabled");
        e.TrialDays = IntOf(trial, "days");
        e.TrialEligible = BoolOf(trial, "eligible");
        e.TrialUsed = BoolOf(trial, "used");

        return e;
    }

    // ── fromCacheJson —— 本地 subscription.dat → 值快照 ─────────

    public static Entitlement FromCacheJson(JsonObject o)
    {
        // 🔴 缓存是离线兜底：任何字段缺失按不可用处理（不猜、不放宽）
        Entitlement e = new()
        {
            Licensed = BoolOf(o, "licensed"),
            Reason = StrOf(o, "reason"),
            IsStaff = BoolOf(o, "isStaff"),
            Enforced = BoolOf(o, "enforced", true),
            Status = NormalizedStatus(StrOf(o, "status"), BoolOf(o, "licensed")),
            PlanCode = StrOf(o, "planCode"),
            PlanName = StrOf(o, "planName"),
            PeriodStartMs = TimeOf(o, "periodStartMs"),
            PeriodEndMs = TimeOf(o, "periodEndMs"),
            DaysLeft = IntOf(o, "daysLeft"),
            Source = StrOf(o, "source"),
            AutoRenew = BoolOf(o, "autoRenew"),
            TrialEnabled = BoolOf(o, "trialEnabled"),
            TrialDays = IntOf(o, "trialDays"),
            TrialEligible = BoolOf(o, "trialEligible"),
            TrialUsed = BoolOf(o, "trialUsed"),
            ServerNowMs = TimeOf(o, "serverNowMs"),
            FetchedAtMs = TimeOf(o, "fetchedAtMs"),
            LastSeenLocalMs = TimeOf(o, "lastSeenLocalMs"),
        };
        if (e.LastSeenLocalMs < e.FetchedAtMs) e.LastSeenLocalMs = e.FetchedAtMs;
        return e;
    }

    // ── toCacheJson —— 序列化到本地缓存（不含任何凭据）───────────

    public JsonObject ToCacheJson() => new()
    {
        ["v"] = 1,
        ["licensed"] = Licensed,
        ["reason"] = Reason,
        ["isStaff"] = IsStaff,
        ["enforced"] = Enforced,

        ["status"] = Status,
        ["planCode"] = PlanCode,
        ["planName"] = PlanName,
        ["periodStartMs"] = PeriodStartMs,
        ["periodEndMs"] = PeriodEndMs,
        ["daysLeft"] = DaysLeft,
        ["source"] = Source,
        ["autoRenew"] = AutoRenew,

        ["trialEnabled"] = TrialEnabled,
        ["trialDays"] = TrialDays,
        ["trialEligible"] = TrialEligible,
        ["trialUsed"] = TrialUsed,

        ["serverNowMs"] = ServerNowMs,
        ["fetchedAtMs"] = FetchedAtMs,
        ["lastSeenLocalMs"] = LastSeenLocalMs,
    };

    // ── 时间判定 ──────────────────────────────────────────────

    public long EffectiveNowMs(long nowLocalMs) => Math.Max(nowLocalMs, LastSeenLocalMs);

    public Entitlement AdvancedClock(long nowLocalMs)
    {
        Entitlement e = (Entitlement)MemberwiseClone();
        e.LastSeenLocalMs = Math.Max(e.LastSeenLocalMs, nowLocalMs);
        return e;
    }

    public bool ActiveAt(long nowLocalMs)
    {
        if (!Licensed) return false;
        if (!Enforced) return true;   // 服务端紧急回滚：licensed=true 即放行
        if (IsStaff) return true;     // 管理员 / 开发者免订阅

        long now = EffectiveNowMs(nowLocalMs);
        if (nowLocalMs + ClockRollbackToleranceMs < LastSeenLocalMs) return false;

        if (!IsActive && !IsTrial) return false;

        if (PeriodEndMs <= 0) return true;  // 服务端没给到期时间时不误伤
        return now < PeriodEndMs + OfflineGraceMs;
    }
}
