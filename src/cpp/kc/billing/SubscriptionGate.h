#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  SubscriptionGate —— 全功能订阅闸门（线程安全单例）
//
//  谁在用：
//    · MembershipService 的 30+ 个既有调用点（页面/worker 线程）；
//    · 各页面新增的动作入口；
//    · UI 外壳通过 takeBlockedNotice() 轮询「刚才被拦了什么」，弹订阅引导。
//
//  线程模型：
//    sync()/clear() 只在 UI 线程（SubscriptionService 回调）；
//    ensure() 可能在任何 worker 线程。内部用 QMutex 保护整份快照，
//    返回值/notice 都是拷贝，调用方不持有锁。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/billing/Entitlement.h"

#include <QMutex>
#include <QString>

namespace kc::billing {

class SubscriptionGate
{
public:
    static SubscriptionGate& instance();

    /// 更新快照。loggedIn=false 时无论缓存如何都拒绝（避免「缓存有权益但没登录」误放行）。
    void sync(const Entitlement& entitlement, bool loggedIn);
    /// 登出/401：清空快照与未读 notice。
    void clear();

    /// 当前是否可用（线程安全）。
    bool isActive() const;
    bool loggedIn() const;
    /// 拷贝当前快照（线程安全）。
    Entitlement snapshot() const;

    /// 功能闸门：可用返回 true；不可用记录一条 notice 并返回 false。
    /// module/action 用于 UI 文案（例如「写入指定分区」）。
    bool ensure(const QString& module, const QString& action);

    /// UI 轮询：取走最近一条被拦截记录。返回 false 表示没有新记录。
    bool takeBlockedNotice(QString* module, QString* reason, bool* loggedOut);

private:
    SubscriptionGate() = default;

    mutable QMutex m_mutex;
    /// mutable 是有意的：isActive()/ensure() 是 const，但每次检查都要把时钟水位
    /// 前推（回拨检测），水位是快照的一部分，只能在锁内原地更新。
    mutable Entitlement m_entitlement;
    bool m_loggedIn = false;

    bool m_hasNotice = false;
    QString m_noticeModule;
    QString m_noticeReason;
    bool m_noticeLoggedOut = false;
};

} // namespace kc::billing