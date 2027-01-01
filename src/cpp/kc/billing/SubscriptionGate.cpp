#include "kc/billing/SubscriptionGate.h"

// ─────────────────────────────────────────────────────────────────────────────
//  SubscriptionGate 实现
//
//  🔴 这里是 worker 线程（EDL / MTK / 批量 / 快捷指令…）与 UI 线程的唯一交点：
//     · sync()/clear() 只在 UI 线程（SubscriptionService 回调）；
//     · ensure() 在任何线程；只做纯内存判断，**绝不**发网络、绝不碰 UI。
//     · 锁内绝不回调外部代码（notice 只是拷贝），避免死锁。
//
//  免费版（2026-12）：账号登录仍然必填，但登录后不再检查订阅/权益，全部功能开放。
//  这里保留闸门对象只是复用既有的「未登录拦截 + UI 提示」通路；登录状态由
//  SubscriptionService 按 AuthSession::hasToken() 传入（primeGateFromCache / start / refresh）。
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

    // 免费版：登录后一切可用，之前因未登录排队的 notice 已过时，直接清掉。
    if (m_loggedIn) {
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
    // 免费版口径：闸门是否「开着」只取决于是否已登录。
    return m_loggedIn;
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

    // 免费版：已登录账号直接放行，不再读取订阅 / 到期 / 宽限 / 时钟水位。
    if (m_loggedIn) return true;

    // 未登录仍拦：登录窗口是唯一账号入口，保留真实登录校验。
    m_hasNotice = true;
    m_noticeModule = module;
    m_noticeLoggedOut = true;
    m_noticeReason = QStringLiteral("请先登录后再使用该功能");

    Q_UNUSED(action);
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