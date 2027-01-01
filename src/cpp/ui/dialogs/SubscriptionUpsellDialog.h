#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  SubscriptionUpsellDialog —— 功能被订阅闸门拦下时的引导窗
//
//  触发链：页面动作 → MembershipService → SubscriptionGate::ensure() 记录一条
//  notice → MainShell 每 50ms 轮询 takeBlockedNotice() → 立即弹本窗（保证点击有反馈）。
//
//  文案来源：notice 里的 reason（SubscriptionGate 从 entitlement.reason 抄过来的
//  中文原因，可直接展示）。module/action 用于补充「你刚才在哪一步被拦」。
//
//  三个出口（按用户当前状态决定显隐）：
//    · 去订阅 —— 发 upgradeRequested()，MainShell 导航到订阅页；
//    · 登录   —— 仅在未登录时出现，发 loginRequested()；
//    · 稍后   —— 直接关闭，不改变任何状态。
// ─────────────────────────────────────────────────────────────────────────────

#include "ui/dialogs/GlassDialog.h"

class QLabel;

namespace kc::ui {

class StatusPill;

class SubscriptionUpsellDialog : public GlassDialog
{
    Q_OBJECT

public:
    /// loggedOut=true 时显示「登录」按钮（点它先登录，登录成功后再回来订阅）。
    SubscriptionUpsellDialog(const QString& module, const QString& reason, bool loggedOut,
                             QWidget* parent = nullptr);
    ~SubscriptionUpsellDialog() override = default;

signals:
    void upgradeRequested();
    void loginRequested();

private:
    void buildUi(const QString& module, const QString& reason, bool loggedOut);

    QLabel* m_reason = nullptr;
    QLabel* m_step = nullptr;
    QPushButton* m_upgrade = nullptr;
    QPushButton* m_login = nullptr;
};

} // namespace kc::ui