#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  Entitlement —— 一次「订阅权益」的只读快照（纯值类型，不依赖网络/UI）
//
//  为什么要抽成值类型：
//    · 服务端登录响应、/subscription/me、本地缓存三处都会产出它；
//    · 功能闸门在 worker 线程读、UI 线程写，必须是可拷贝的不可变快照；
//    · 到期/宽限/时钟回拨这些判定最容易写错，集中在这里才能单测。
//
//  口径（与服务端 subscription.js 的 entitlement 字段逐字对应）：
//    licensed      服务端最终结论（false 时 reason 是可直接展示的中文）
//    subscription  当前订阅（status: none|trialing|active|expired）
//    trial         试用资格/是否用过
//  兼容：旧字段 vipExpireAt / vipLevel / vipDaysLeft 仍会被解析，但**只作展示**，
//  是否放行只看 licensed + subscription 状态。
// ─────────────────────────────────────────────────────────────────────────────

#include <QJsonObject>
#include <QString>

namespace kc::billing {

class Entitlement
{
public:
    /// 到期后仍允许离线使用的宽限（网络故障/时区误差兜底）。
    static constexpr qint64 kOfflineGraceMs = 72LL * 3600 * 1000;
    /// 本地时钟相对「上次见过的时间」回退超过该值 → 视为不可信。
    static constexpr qint64 kClockRollbackToleranceMs = 5LL * 60 * 1000;

    bool licensed = false;
    QString reason;

    // ── subscription ────────────────────────────────────────────────────────
    QString status = QStringLiteral("none");   ///< none | trialing | active | expired
    QString planCode;
    QString planName;
    qint64 periodStartMs = 0;
    qint64 periodEndMs = 0;
    int daysLeft = 0;
    QString source;
    bool autoRenew = false;

    // ── trial ───────────────────────────────────────────────────────────────
    bool trialEnabled = false;
    int trialDays = 0;
    bool trialEligible = false;
    bool trialUsed = false;

    bool isStaff = false;
    /// 服务端是否仍在强制订阅（subscription_enforced）。false = 紧急回滚：
    /// 服务端 licensed=true 但可能没有 subscription 块，客户端按「已授权」放行。
    /// 缺失按 true（保守）。
    bool enforced = true;

    // ── 时间戳（本地毫秒）─────────────────────────────────────────────────
    qint64 serverNowMs = 0;       ///< 服务端返回的 serverTime（0 = 未知）
    qint64 fetchedAtMs = 0;       ///< 本次快照拉取时刻（本地钟）
    qint64 lastSeenLocalMs = 0;   ///< 历史见过的最大本地时刻（时钟回拨检测）

    /// 从服务端 entitlement 对象解析。fetchedAtLocalMs 传 QDateTime::currentMSecsSinceEpoch()。
    static Entitlement fromJson(const QJsonObject& entitlement, qint64 fetchedAtLocalMs);

    /// 从本地缓存 JSON 恢复（字段缺失按保守值处理）。
    static Entitlement fromCacheJson(const QJsonObject& object);

    /// 缓存序列化（不含 token / 密码）。
    QJsonObject toCacheJson() const;

    /// 是否允许使用（服务端 licensed + 订阅期内 + 72h 宽限 + 时钟回拨保护）。
    bool activeAt(qint64 nowLocalMs) const;

    /// 时钟回拨后的「有效当前时间」：不回退，取 max(now, lastSeen)。
    qint64 effectiveNowMs(qint64 nowLocalMs) const;

    /// 克隆并推进时钟水位（每次检查都调用，返回新快照）。
    Entitlement advancedClock(qint64 nowLocalMs) const;

    /// 给 UI 用的一行状态：未登录由服务端 licensed=false 表达。
    QString statusLabel() const;
    QString detailLabel() const;
    bool isTrial() const { return status == QLatin1String("trialing"); }
    bool isActive() const { return status == QLatin1String("active"); }
};

} // namespace kc::billing