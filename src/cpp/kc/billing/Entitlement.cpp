#include "kc/billing/Entitlement.h"

// ─────────────────────────────────────────────────────────────────────────────
//  Entitlement 实现 —— 纯逻辑，无网络、无 UI、无全局状态。
//
//  口径（与 docs/subscription-system.md 第 3 节、服务端 subscription.js 的
//  entitlementOf() 逐字对应）：
//    licensed     服务端最终结论；false 时 reason 是可直接展示的中文
//    subscription 当前订阅（none / trialing / active / expired）
//    trial        试用资格 / 是否用过
//
//  🔴 旧字段（vipExpireAt / vipLevel / vipDaysLeft，可能在顶层或 legacy 子对象里）
//     只用来把「展示字段」补全（planName / periodEnd / daysLeft），
//     **绝不参与放行判断** —— 放行只看 licensed + subscription 状态 + periodEnd。
//     新服务端会为迁移用户补出 subscription 块，旧客户端登录响应里的
//     licensed=true 但无 subscription 时，本客户端按「不可用」保守处理。
//
//  🔴 到期宽限 72h 的边界：`now < periodEnd + kOfflineGraceMs`，
//     正好等于边界的那一毫秒判为**过期**（严格小于）。
//
//  🔴 时钟回拨：本地 now 比 lastSeenLocalMs 回退超过 5 分钟 → 判不可信，
//     activeAt() 直接失败（要求联网刷新）；effectiveNowMs() 不回退而是取
//     max(now, lastSeen)，保证所有基于时间的展示不会「倒流」。
//     刷新拿到新快照时 lastSeen 会重置为本次 fetchedAt（文档 §7：联网刷新一次即可恢复）。
// ─────────────────────────────────────────────────────────────────────────────

#include <QDateTime>
#include <QJsonValue>
#include <QStringList>
#include <QTimeZone>

#include <algorithm>
#include <cmath>

namespace kc::billing {

namespace {

constexpr qint64 kDayMs = 24LL * 3600 * 1000;

// ── JSON 取值助手：类型不对一律回落到默认值（不让 toString/ toDouble 造出怪值）──

QString strOf(const QJsonObject& o, const char* key)
{
    const QJsonValue v = o.value(QLatin1String(key));
    return v.isString() ? v.toString() : QString();
}

bool boolOf(const QJsonObject& o, const char* key, bool def = false)
{
    const QJsonValue v = o.value(QLatin1String(key));
    return v.isBool() ? v.toBool() : def;
}

int intOf(const QJsonObject& o, const char* key, int def = 0)
{
    const QJsonValue v = o.value(QLatin1String(key));
    if (v.isDouble()) return static_cast<int>(v.toDouble());
    if (v.isString()) {
        bool ok = false;
        const int n = v.toString().trimmed().toInt(&ok);
        if (ok) return n;
    }
    return def;
}

/// 解析服务端时间。支持：
///   · ISO 8601（"2026-11-09T12:00:00.000Z"，服务端 entitlement.serverTime 的格式）
///   · SQLite datetime('now') 的 "yyyy-MM-dd HH:mm:ss"（UTC，无时区后缀）
///   · 只有日期 "yyyy-MM-dd"（旧 vipExpireAt 的格式）→ 当天 23:59:59 UTC
///   · 数值（Unix 毫秒）
/// 解析不出来返回 0（= 未知），**绝不**用本地当前时间冒充。
qint64 timeOf(const QJsonValue& v)
{
    if (v.isDouble()) {
        // 服务端约定是毫秒；小于 1e12 的按秒理解（兼容老接口回秒级时间戳）。
        const qint64 n = static_cast<qint64>(v.toDouble());
        if (n <= 0) return 0;
        return n < 100000000000LL ? n * 1000 : n;
    }
    if (!v.isString()) return 0;

    const QString s = v.toString().trimmed();
    if (s.isEmpty()) return 0;

    // 纯数字字符串也当时间戳（有些 JSON 库把 long 序列化成字符串）。
    bool numeric = false;
    const qint64 n = s.toLongLong(&numeric);
    if (numeric) return n <= 0 ? 0 : (n < 100000000000LL ? n * 1000 : n);

    QDateTime dt = QDateTime::fromString(s, Qt::ISODateWithMs);
    if (!dt.isValid()) dt = QDateTime::fromString(s, Qt::ISODate);
    if (!dt.isValid()) {
        // SQLite datetime('now') 是 UTC，但没有 Z 后缀，必须显式声明时区，
        // 否则 QDateTime 会按本机时区解释 —— 用户时区一变，到期时间就漂 8 小时。
        dt = QDateTime::fromString(s, QStringLiteral("yyyy-MM-dd HH:mm:ss"));
        if (dt.isValid()) dt.setTimeZone(QTimeZone::UTC);
    }
    if (!dt.isValid()) {
        // 只有日期：当成当天结束（23:59:59 UTC），与旧 C# 的「当天有效」口径一致。
        dt = QDateTime::fromString(s, QStringLiteral("yyyy-MM-dd"));
        if (dt.isValid()) {
            dt.setTimeZone(QTimeZone::UTC);
            dt = dt.addSecs(24 * 3600 - 1);
        }
    }
    return dt.isValid() ? dt.toMSecsSinceEpoch() : 0;
}

qint64 timeOf(const QJsonObject& o, const char* key)
{
    return timeOf(o.value(QLatin1String(key)));
}

/// 「剩余天数」：服务端给了就用服务端的；缺省时按 periodEnd - 参考时刻向上取整。
/// 参考时刻优先 serverTime（不受本机时钟影响），否则 fetchedAt。
int daysLeftFrom(qint64 periodEndMs, qint64 serverNowMs, qint64 fetchedAtMs, int serverDaysLeft)
{
    if (serverDaysLeft > 0) return serverDaysLeft;
    if (periodEndMs <= 0) return 0;
    const qint64 ref = serverNowMs > 0 ? serverNowMs : fetchedAtMs;
    if (ref <= 0) return 0;
    const qint64 diff = periodEndMs - ref;
    if (diff <= 0) return 0;
    return static_cast<int>((diff + kDayMs - 1) / kDayMs);
}

/// 归一化 status。服务端只会给 none/trialing/active/expired；
/// 其它值（大小写、未知枚举）一律按 none，避免「不认识的 status 被当 active」。
QString normalizedStatus(const QString& raw, bool licensed)
{
    const QString s = raw.trimmed().toLower();
    if (s == QLatin1String("trialing") || s == QLatin1String("trial")) return QStringLiteral("trialing");
    if (s == QLatin1String("active")) return QStringLiteral("active");
    if (s == QLatin1String("expired")) return QStringLiteral("expired");
    if (s == QLatin1String("none") || s.isEmpty()) return QStringLiteral("none");
    // 未知枚举：licensed=true 时宁可按 none 保守（不认得的 status 不放行），
    // licensed=false 时同样按 none 展示（UI 会优先展示 reason）。
    Q_UNUSED(licensed);
    return QStringLiteral("none");
}

/// 旧 vipLevel → 展示名（与服务端 VIP_LEVEL_LABEL 同源）。
QString legacyLevelLabel(const QString& level)
{
    const QString l = level.trimmed().toLower();
    if (l == QLatin1String("vip")) return QStringLiteral("高级会员");
    if (l == QLatin1String("svip")) return QStringLiteral("特权会员");
    if (l == QLatin1String("normal")) return QStringLiteral("普通用户");
    return QString();
}

} // namespace

// ─────────────────────────────────────────────────────────────────────────────
//  fromJson —— 服务端 entitlement 对象 → 值快照
// ─────────────────────────────────────────────────────────────────────────────
Entitlement Entitlement::fromJson(const QJsonObject& entitlement, qint64 fetchedAtLocalMs)
{
    Entitlement e;
    // fetchedAt 是本机钟；lastSeen 从这里起步（之后每次闸门检查都会前推水位）。
    e.fetchedAtMs = fetchedAtLocalMs > 0 ? fetchedAtLocalMs : 0;
    e.lastSeenLocalMs = e.fetchedAtMs;

    // ── 顶层裁决字段 ────────────────────────────────────────────────────────
    // licensed 缺失时**按 false**：服务端没给结论就别放行（与 AuthSession::licensed()
    // 的「缺省 true」不同 —— 那是展示层，这里是授权层）。
    e.licensed = boolOf(entitlement, "licensed", false);
    e.reason = strOf(entitlement, "reason");
    e.isStaff = boolOf(entitlement, "isStaff", false);
    // 缺失按 true（保守）：老服务端没有这个字段 = 仍在强制订阅。
    e.enforced = boolOf(entitlement, "enforced", true);
    e.serverNowMs = timeOf(entitlement, "serverTime");

    // ── 旧字段（只作展示，不参与放行）──────────────────────────────────────
    // 两个来源都认：新服务端的 legacy 子对象，以及旧服务端/旧 login.dat 的顶层字段。
    const QJsonObject legacy = entitlement.value(QLatin1String("legacy")).toObject();
    const QString legacyLevel = !strOf(legacy, "vipLevel").isEmpty()
                                    ? strOf(legacy, "vipLevel")
                                    : strOf(entitlement, "vipLevel");
    const qint64 legacyExpireMs = timeOf(legacy, "vipExpireAt") > 0
                                      ? timeOf(legacy, "vipExpireAt")
                                      : timeOf(entitlement, "vipExpireAt");
    int legacyDaysLeft = intOf(legacy, "vipDaysLeft", -1);
    if (legacyDaysLeft < 0) legacyDaysLeft = intOf(entitlement, "vipDaysLeft", 0);

    // ── subscription 块 ────────────────────────────────────────────────────
    const QJsonValue subVal = entitlement.value(QLatin1String("subscription"));
    const QJsonObject sub = subVal.toObject();
    if (subVal.isObject()) {
        e.status = normalizedStatus(strOf(sub, "status"), e.licensed);
        e.planCode = strOf(sub, "planCode");
        e.planName = strOf(sub, "planName");
        e.periodStartMs = timeOf(sub, "periodStart");
        e.periodEndMs = timeOf(sub, "periodEnd");
        e.daysLeft = daysLeftFrom(e.periodEndMs, e.serverNowMs, e.fetchedAtMs,
                                  intOf(sub, "daysLeft", 0));
        e.source = strOf(sub, "source");
        e.autoRenew = boolOf(sub, "autoRenew", false);
    } else {
        // 没有 subscription 块：状态保守为 none（放行只看 licensed + status，见头注释）。
        e.status = QStringLiteral("none");
        // 旧字段只用来补展示：planName / periodEnd / daysLeft 让 UI 至少能显示
        // 「旧会员到期日」，但 licensed 与 status 仍然是「没有有效订阅」。
        e.periodEndMs = legacyExpireMs;
        e.planName = legacyLevelLabel(legacyLevel);
        e.daysLeft = legacyDaysLeft > 0
                         ? legacyDaysLeft
                         : daysLeftFrom(legacyExpireMs, e.serverNowMs, e.fetchedAtMs, 0);
        if (legacyExpireMs > 0) e.source = QStringLiteral("legacy");
    }

    // ── trial 块 ───────────────────────────────────────────────────────────
    const QJsonObject trial = entitlement.value(QLatin1String("trial")).toObject();
    e.trialEnabled = boolOf(trial, "enabled", false);
    e.trialDays = intOf(trial, "days", 0);
    e.trialEligible = boolOf(trial, "eligible", false);
    e.trialUsed = boolOf(trial, "used", false);

    return e;
}

// ─────────────────────────────────────────────────────────────────────────────
//  fromCacheJson —— 本地 subscription.dat → 值快照（缺字段按保守值）
// ─────────────────────────────────────────────────────────────────────────────
Entitlement Entitlement::fromCacheJson(const QJsonObject& object)
{
    Entitlement e;

    // 🔴 缓存是「离线兜底」，任何字段缺失都按不可用处理 —— 不猜、不放宽。
    e.licensed = boolOf(object, "licensed", false);
    e.reason = strOf(object, "reason");
    e.isStaff = boolOf(object, "isStaff", false);
    e.enforced = boolOf(object, "enforced", true);

    e.status = normalizedStatus(strOf(object, "status"), e.licensed);
    e.planCode = strOf(object, "planCode");
    e.planName = strOf(object, "planName");
    e.periodStartMs = timeOf(object, "periodStartMs");
    e.periodEndMs = timeOf(object, "periodEndMs");
    e.daysLeft = intOf(object, "daysLeft", 0);
    e.source = strOf(object, "source");
    e.autoRenew = boolOf(object, "autoRenew", false);

    e.trialEnabled = boolOf(object, "trialEnabled", false);
    e.trialDays = intOf(object, "trialDays", 0);
    e.trialEligible = boolOf(object, "trialEligible", false);
    e.trialUsed = boolOf(object, "trialUsed", false);

    e.serverNowMs = timeOf(object, "serverNowMs");
    e.fetchedAtMs = timeOf(object, "fetchedAtMs");
    e.lastSeenLocalMs = timeOf(object, "lastSeenLocalMs");
    // 水位不该比拉取时刻早（老缓存只写了 fetchedAt 时用它兜底），
    // 否则「回拨检测」会把一次正常重启误判成回拨。
    if (e.lastSeenLocalMs < e.fetchedAtMs) e.lastSeenLocalMs = e.fetchedAtMs;

    return e;
}

// ─────────────────────────────────────────────────────────────────────────────
//  toCacheJson —— 序列化到本地缓存（不含 token / 密码 / 任何凭据）
// ─────────────────────────────────────────────────────────────────────────────
QJsonObject Entitlement::toCacheJson() const
{
    QJsonObject o;
    o.insert(QStringLiteral("v"), 1);
    o.insert(QStringLiteral("licensed"), licensed);
    o.insert(QStringLiteral("reason"), reason);
    o.insert(QStringLiteral("isStaff"), isStaff);
    o.insert(QStringLiteral("enforced"), enforced);

    o.insert(QStringLiteral("status"), status);
    o.insert(QStringLiteral("planCode"), planCode);
    o.insert(QStringLiteral("planName"), planName);
    o.insert(QStringLiteral("periodStartMs"), static_cast<double>(periodStartMs));
    o.insert(QStringLiteral("periodEndMs"), static_cast<double>(periodEndMs));
    o.insert(QStringLiteral("daysLeft"), daysLeft);
    o.insert(QStringLiteral("source"), source);
    o.insert(QStringLiteral("autoRenew"), autoRenew);

    o.insert(QStringLiteral("trialEnabled"), trialEnabled);
    o.insert(QStringLiteral("trialDays"), trialDays);
    o.insert(QStringLiteral("trialEligible"), trialEligible);
    o.insert(QStringLiteral("trialUsed"), trialUsed);

    o.insert(QStringLiteral("serverNowMs"), static_cast<double>(serverNowMs));
    o.insert(QStringLiteral("fetchedAtMs"), static_cast<double>(fetchedAtMs));
    o.insert(QStringLiteral("lastSeenLocalMs"), static_cast<double>(lastSeenLocalMs));
    return o;
}

// ─────────────────────────────────────────────────────────────────────────────
//  时间判定
// ─────────────────────────────────────────────────────────────────────────────

qint64 Entitlement::effectiveNowMs(qint64 nowLocalMs) const
{
    // 不回退：时钟被往回拨时，用历史水位顶住，避免「到期时间跟着倒流」。
    return std::max(nowLocalMs, lastSeenLocalMs);
}

Entitlement Entitlement::advancedClock(qint64 nowLocalMs) const
{
    Entitlement e = *this;
    // 水位只前进不后退。回拨期间继续调用也不会把水位拉低 —— 直到联网刷新
    // 拿到新快照（fromJson 会把 lastSeen 重置为本次 fetchedAt）。
    e.lastSeenLocalMs = std::max(e.lastSeenLocalMs, nowLocalMs);
    return e;
}

bool Entitlement::activeAt(qint64 nowLocalMs) const
{
    // 服务端没放行 → 一切免谈（reason 由服务端给，可直接展示）。
    if (!licensed) return false;

    // 服务端紧急回滚（subscription_enforced=0）：licensed=true 且可能没有
    // subscription 块，此时按「已授权」放行；UI 显示「订阅校验已关闭」。
    if (!enforced) return true;

    // 管理员 / 开发者：免订阅，不受订阅限制 —— 服务端会给 licensed=true，
    // 这里不再要求 subscription 状态（对应文档 §1 的「例外」与 §3 的判定顺序）。
    // 服务端仍可用 licensed=false 全局拒绝（例如 tool_expire 到期）。
    if (isStaff) return true;

    // 时钟回拨 > 5min：快照的时间不可信，保守失败，等联网刷新。
    // 用 effectiveNowMs 而不是 nowLocalMs 做时间轴，保证「回拨期间不倒退」。
    const qint64 now = effectiveNowMs(nowLocalMs);
    if (nowLocalMs + kClockRollbackToleranceMs < lastSeenLocalMs) return false;

    if (!isActive() && !isTrial()) return false;

    // 到期 + 72h 离线宽限（严格小于：恰好在边界那一刻已过期）。
    if (periodEndMs <= 0) {
        // 服务端说有效但没给到期时间（异常 / 滚动续期接口尚未回填）：
        // 不拿 0+72h 去判成过期（那会把正常用户锁死），本机无法判断就交给服务端。
        return true;
    }
    return now < periodEndMs + kOfflineGraceMs;
}

// ─────────────────────────────────────────────────────────────────────────────
//  UI 文案
// ─────────────────────────────────────────────────────────────────────────────

QString Entitlement::statusLabel() const
{
    if (isStaff) return QStringLiteral("免订阅");
    if (!licensed) {
        if (isActive()) return QStringLiteral("订阅已过期");
        if (status == QLatin1String("expired")) return QStringLiteral("订阅已过期");
        if (trialUsed) return QStringLiteral("未订阅");
        return QStringLiteral("未订阅");
    }
    if (!enforced) return QStringLiteral("订阅校验已关闭");
    if (isTrial()) return QStringLiteral("试用中");
    if (isActive()) return QStringLiteral("订阅中");
    // licensed=true 但没有有效订阅（服务端紧急回滚 / 作者字段缺失等）：
    // 闸门按 activeAt 处理，标签只说「已授权」不冒充订阅。
    return QStringLiteral("已授权");
}

QString Entitlement::detailLabel() const
{
    if (isStaff) return QStringLiteral("免订阅，不受限制");

    if (!licensed) {
        return reason.isEmpty() ? QStringLiteral("该功能需要订阅后使用") : reason;
    }
    if (!enforced) return QStringLiteral("服务端已关闭订阅校验，所有功能免费开放");

    const auto endDate = [this]() -> QString {
        if (periodEndMs <= 0) return QString();
        return QDateTime::fromMSecsSinceEpoch(periodEndMs).toString(QStringLiteral("yyyy-MM-dd"));
    };
    const QString end = endDate();

    if (isTrial()) {
        QString s = QStringLiteral("试用中");
        if (daysLeft > 0) s += QStringLiteral("，剩余 %1 天").arg(daysLeft);
        if (!end.isEmpty()) s += QStringLiteral("，到期 %1").arg(end);
        return s;
    }
    if (isActive()) {
        QString s = planName.isEmpty() ? QStringLiteral("订阅有效") : planName;
        if (daysLeft > 0) s += QStringLiteral("，剩余 %1 天").arg(daysLeft);
        if (!end.isEmpty()) s += QStringLiteral("，到期 %1").arg(end);
        return s;
    }
    return QStringLiteral("已授权");
}

} // namespace kc::billing