#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  SubscriptionDialog —— 订阅操作窗（2026-11 订阅体系）
//
//  历史：这里原来是 ui/pages/SubscriptionPage（侧栏「订阅」整页）。2026-11 用户要求
//  「客户端把订阅页面删掉，把剩余时间放到右下角实时更新」——所以整页没了，
//  但**续费 / 兑换 / 试用 / 订单**这些动作不能跟着消失：没有它们，用户付了钱也没法续期。
//  因此把原页面内容整体搬进一个模态窗，由状态栏右下角的订阅读数点击唤起。
//
//  窗内回答四个问题（顺序即信息层级）：
//    1. 「我现在的订阅是什么状态」—— 状态卡（药丸 / 套餐 / 到期 / 剩余天数）；
//    2. 「有哪些套餐、多少钱」—— 月付 / 年付套餐卡（价格只来自服务端 plans()）；
//    3. 「怎么马上用上」—— 试用卡（仅 trialEligible）/ 兑换码卡；
//    4. 「我买过什么」—— 订单卡（最近 20 条）。
//
//  🔴 三条约束（与改版前一致）：
//    · 数据唯一来源是 kc::billing::SubscriptionService（UI 线程单例），本窗不自己
//      发请求、不算权益，只做展示与动作入口；状态一律来自 entitlement()；
//    · 不写死任何颜色，全部走 app.qss 的 objectName 与主题令牌；
//    · 卡片统一用 ui/widgets/UiKit.h 的 Card，按钮统一用 setButtonRole()。
//
//  登录：本窗不复制 SettingsPage 那套 LoginDialog 接线（三页签 + 申诉 + 验证码倒计时
//  有 60 行），只发 loginRequested()，由 MainShell 转给 SettingsPage::openLoginDialog()。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/billing/SubscriptionService.h"
#include "ui/dialogs/GlassDialog.h"
#include "ui/widgets/UiKit.h"   // ButtonRole（makeActionButton 的签名需要完整枚举类型）

class QHBoxLayout;
class QLabel;
class QLineEdit;
class QPushButton;
class QVBoxLayout;

namespace kc::ui {

class Card;
class NotificationBar;
class StatusPill;

class SubscriptionDialog : public GlassDialog
{
    Q_OBJECT

public:
    explicit SubscriptionDialog(QWidget* parent = nullptr);
    ~SubscriptionDialog() override;

    /// 打开即向服务端拉一次（套餐 / 权益 / 订单都是能变的数据）。
    void reloadFromServer();

signals:
    /// 用户点了「登录」。外壳接 SettingsPage::openLoginDialog()（复用同一套登录流）。
    void loginRequested();

private:
    void buildUi();

    // ── 刷新（数据 → 控件）─────────────────────────────────────────────────
    void refreshAll();
    void refreshStatus();
    void refreshPlanCards();
    void refreshTrial();
    void refreshOrders();
    void refreshRedeemState();

    // ── 动作 ──────────────────────────────────────────────────────────────
    void openCheckout(const QString& planCode);
    void openCurrentPlanCheckout();
    void startTrial();
    void redeem();

    // ── 小工具 ────────────────────────────────────────────────────────────
    /// 未登录时统一走「先登录」：发信号 + 窗内提示，返回 false 让调用方收手。
    bool requireLogin(const QString& action);
    void setRedeemStatus(const QString& text, const char* state);
    QString planDurationText(const int durationDays) const;
    QPushButton* makeActionButton(const QString& text, ButtonRole role, bool small,
                                  const char* slotHint = nullptr);

    NotificationBar* m_notify = nullptr;

    // 状态卡
    Card* m_statusCard = nullptr;
    StatusPill* m_statePill = nullptr;
    QLabel* m_stateTitle = nullptr;
    QLabel* m_stateText = nullptr;
    QLabel* m_planNameValue = nullptr;
    QLabel* m_expireValue = nullptr;
    QLabel* m_daysValue = nullptr;
    QPushButton* m_loginBtn = nullptr;
    QPushButton* m_buyBtn = nullptr;
    QPushButton* m_renewBtn = nullptr;
    QPushButton* m_refreshBtn = nullptr;

    // 套餐区
    QWidget* m_plansHost = nullptr;
    QHBoxLayout* m_plansRow = nullptr;

    // 试用卡
    Card* m_trialCard = nullptr;
    QLabel* m_trialText = nullptr;
    QPushButton* m_trialBtn = nullptr;
    QLabel* m_trialStatus = nullptr;

    // 兑换码卡
    QLineEdit* m_redeemInput = nullptr;
    QPushButton* m_redeemBtn = nullptr;
    QLabel* m_redeemStatus = nullptr;

    // 订单卡
    QVBoxLayout* m_ordersBody = nullptr;
    QLabel* m_ordersEmpty = nullptr;
};

} // namespace kc::ui