#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MembershipService —— 全功能订阅闸门的「既有调用点兼容层」
//
//  历史：这个类原先是「会员等级 + 每日额度」的服务端裁决层（每次动作前向
//  POST /api/v2/app/check|consume）。2026-10 付费体系下线后变成一律放行的空壳；
//  2026-12 免费版：闸门只检查「是否已登录」，登录后所有功能开放；原先的订阅
//  权益判断已下线，保留本类与 SubscriptionGate 以复用未登录拦截通路。
//
//    ensureAllowed(module, action)   → SubscriptionGate::instance().ensure(...)
//    guardAndConsume(module, key)    → 同上（不再有额度概念，key 作为动作名）
//    consume(key)                    → 同上（兼容旧调用点；不再单独扣次）
//
//  🔴 线程：这些方法会在 worker 线程被调用（EDL / MTK / 批量 / 快捷指令…），
//     所以只读 SubscriptionGate 的线程安全快照，**不发网络、不碰 UI、不弹窗**。
//     未登录提示由 UI 外壳轮询 SubscriptionGate::takeBlockedNotice() 负责。
//
//  🔴 KC_SKIP_LICENSE=1：历史兼容开关，免费版下已无实际作用。
// ─────────────────────────────────────────────────────────────────────────────

#include <QString>

namespace kc {

class MembershipService
{
public:
    /// 当前登录用户名。保留签名以兼容既有调用点；订阅体系下账号信息归 AuthSession，
    /// 这里维持旧行为（空串）—— 避免在 worker 线程首次构造 AuthSession（它的
    /// ApiClient 必须建在 UI 线程）。
    static QString userName();

    /// 登录后同步会员身份 —— 订阅体系下无需本地缓存身份，保留为空实现。
    static void setUser(const QString& username, const QString& role,
                        const QString& signature = QString());

    /// 功能准入检查：订阅有效返回 true；否则记录一条 UI 可轮询的拦截记录并返回 false。
    static bool ensureAllowed(const QString& module, const QString& action);

    /// 准入 + 扣费：订阅制下没有每日额度，等价于 ensureAllowed(module, key)。
    static bool guardAndConsume(const QString& module, const QString& key);

    /// 旧调用点的单独扣费入口：没有额度概念，等价于一次模块化准入检查。
    static bool consume(const QString& key);
};

} // namespace kc