#include "kc/billing/SubscriptionGate.h"

// ─────────────────────────────────────────────────────────────────────────────
//  SubscriptionGate 实现
//
//  🔴 这里是 worker 线程（EDL / MTK / 批量 / 快捷指令…）与 UI 线程的唯一交点：
//     · sync()/clear() 只在 UI 线程（SubscriptionService 回调）；
//     · ensure() 在任何线程；只做纯内存判断，**绝不**发网络、绝不碰 UI。
//     · 锁内绝不回调外部代码（notice 只是拷贝），避免死锁。
//
//  未登录一律拒绝：缓存里可能还留着上次登录的权益，但「没登录」状态下放行
//  等于把订阅闸门变成摆设。loggedIn 由 SubscriptionService 按 AuthSession::hasToken()
//  传入（primeGateFromCache / start / refresh 都会同步）。
// ─────────────────────────────────────────────────────────────────────────────

#include <QDateTime>
#include <QMutexLocker>

#include <algorithm>

namespace kc::billing {

namespace {

qint64 nowMs()
{
    return QDateTime::currentMSecsSinceEpoch();
}

} // namespace

SubscriptionGate& SubscriptionGate::instance()
{
    static SubscriptionGate s;
    return s;
}

void SubscriptionGate::sync(const Entitlement& entitlement, bool loggedIn)
{
    QMutexLocker locker(&m_mutex);
    // 快照带本次检查的水位：用 effectiveNow（而非 0）起步，避免刚同步完
    // 就因为历史水位比 fetchedAt 高而误判回拨。fromJson/fromCacheJson 已经把
    // lastSeen 设成合适值，这里只做一次前推。
    m_entitlement = entitlement.advancedClock(nowMs());
    m_loggedIn = loggedIn;

    // 权益变可用时，之前排队的 notice 已过时：UI 若此时才轮询到，会弹一个
    // 「请订阅」的框而实际上已经订阅成功。清掉。
    if (m_loggedIn && m_entitlement.activeAt(nowMs())) {
        m_hasNotice = false;
        m_noticeModule.clear();
        m_noticeReason.clear();
        m_noticeLoggedOut = false;
    }
}

void SubscriptionGate::clear()
{
    QMutexLocker locker(&m_mutex);
    m_entitlement = Entitlement();
    m_loggedIn = false;
    m_hasNotice = false;
    m_noticeModule.clear();
    m_noticeReason.clear();
    m_noticeLoggedOut = false;
}

bool SubscriptionGate::isActive() const
{
    QMutexLocker locker(&m_mutex);
    if (!m_loggedIn) return false;
    const qint64 now = nowMs();
    // 每次检查都推进水位：回拨检测需要一个「见过的最晚时刻」。
    const Entitlement checked = m_entitlement.advancedClock(now);
    const bool active = checked.activeAt(now);
    m_entitlement.lastSeenLocalMs = checked.lastSeenLocalMs;
    return active;
}

bool SubscriptionGate::loggedIn() const
{
    QMutexLocker locker(&m_mutex);
    return m_loggedIn;
}

Entitlement SubscriptionGate::snapshot() const
{
    QMutexLocker locker(&m_mutex);
    Entitlement copy = m_entitlement;
    // 拷贝也要带最新水位：UI 拿它做展示/再次判断时口径一致。
    copy.lastSeenLocalMs = std::max(copy.lastSeenLocalMs, nowMs());
    return copy;
}

bool SubscriptionGate::ensure(const QString& module, const QString& action)
{
    QMutexLocker locker(&m_mutex);

    const qint64 now = nowMs();
    const Entitlement checked = m_entitlement.advancedClock(now);
    m_entitlement.lastSeenLocalMs = checked.lastSeenLocalMs;

    if (m_loggedIn && checked.activeAt(now)) return true;

    // ── 记录一条可被 UI 轮询的拦截记录 ─────────────────────────────────────
    // module/action 都来自调用点常量，量级很小，直接存拷贝。
    // reason 的优先级：未登录 > 服务端 reason > 本地时间类文案。
    m_hasNotice = true;
    m_noticeModule = module;
    m_noticeLoggedOut = !m_loggedIn;

    if (!m_loggedIn) {
        m_noticeReason = QStringLiteral("请先登录后再使用该功能");
    } else if (!checked.licensed && !checked.reason.trimmed().isEmpty()) {
        m_noticeReason = checked.reason.trimmed();
    } else if (checked.isActive() || checked.isTrial()) {
        // 订阅期内却被拦：只可能是到期 + 宽限已过，或时钟回拨不可信。
        if (now + Entitlement::kClockRollbackToleranceMs < checked.lastSeenLocalMs) {
            m_noticeReason = QStringLiteral("检测到系统时间异常，请联网刷新订阅状态后再试");
        } else {
            m_noticeReason = QStringLiteral("订阅已到期，请续费后使用");
        }
    } else if (checked.status == QLatin1String("expired")) {
        m_noticeReason = QStringLiteral("订阅已过期，请续费后使用");
    } else if (checked.trialUsed) {
        m_noticeReason = QStringLiteral("试用已结束，订阅后可使用该功能");
    } else {
        m_noticeReason = QStringLiteral("该功能需要订阅后使用");
    }

    Q_UNUSED(action); // 目前只记录 module；action 预留给更细的 UI 文案，避免无谓分配。
    return false;
}

bool SubscriptionGate::takeBlockedNotice(QString* module, QString* reason, bool* loggedOut)
{
    QMutexLocker locker(&m_mutex);
    if (!m_hasNotice) return false;

    if (module) *module = m_noticeModule;
    if (reason) *reason = m_noticeReason;
    if (loggedOut) *loggedOut = m_noticeLoggedOut;

    m_hasNotice = false;
    m_noticeModule.clear();
    m_noticeReason.clear();
    m_noticeLoggedOut = false;
    return true;
}

} // namespace kc::billing