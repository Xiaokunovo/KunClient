#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  CheckoutDialog —— 订阅支付窗（下单 → 打开支付页 → 轮询 → 成功/超时）
//
//  流程（与 docs/subscription-system.md 第 4.1/4.2 节一致）：
//    1. 打开即调 SubscriptionService::createOrder(planCode)，拿到订单与 payUrl；
//    2. 展示套餐 / 金额 / 订单号 / 支付有效期；
//    3. 「打开支付页」走 QDesktopServices::openUrl（服务端 /pay/:token 页面），
//       「复制链接」把同一个链接放进剪贴板（支付页打不开时的兜底）；
//    4. 每 2 秒 checkOrder 一次，最多 5 分钟；「我已完成支付」立即查一次；
//    5. paid → refresh() 刷新权益、显示成功、约 1.4 秒后自动关闭；
//       closed / 超时 / 下单失败 → 明确文案 + 「重新下单」。
//
//  🔴 轮询与网络回调都捕 QPointer：用户在轮询回来之前点「稍后支付」关窗时，
//     裸 this 回调会写已析构的界面（项目里踩过的悬垂指针坑）。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/billing/SubscriptionService.h"
#include "ui/dialogs/GlassDialog.h"

class QLabel;
class QShowEvent;
class QTimer;

namespace kc::ui {

class StatusPill;

class CheckoutDialog : public GlassDialog
{
    Q_OBJECT

public:
    /// priceCents 只用于「下单还没回来」时的预估展示；真实金额以订单为准。
    CheckoutDialog(const QString& planCode, const QString& planName, int priceCents,
                   QWidget* parent = nullptr);
    ~CheckoutDialog() override;

signals:
    /// 支付成功（父页面据此刷新套餐/订单/状态卡）。
    void paymentCompleted();

protected:
    void showEvent(QShowEvent* event) override;

private:
    enum class Phase { Creating, Pending, Paid, Closed, Timeout, Failed };

    void buildUi();
    void createOrder();
    void applyOrder(const kc::billing::OrderInfo& order);
    void setPhase(Phase phase);
    void updateUi();
    void pollOnce(bool userInitiated);
    void onPaid();
    void openPayPage();
    void copyPayUrl();
    void retryOrder();

    QString phaseText() const;
    const char* phaseTone() const;
    QString amountText() const;

    QString m_planCode;
    QString m_planName;
    int m_priceCents = 0;

    Phase m_phase = Phase::Creating;
    kc::billing::OrderInfo m_order;
    QString m_failMessage;   ///< 下单失败 / 订单关闭原因
    QString m_pollError;     ///< 查询失败原因（不终止轮询）
    bool m_started = false;
    bool m_requestInFlight = false;

    qint64 m_orderCreatedMs = 0;
    /// 最长等待 5 分钟（支付页里也有倒计时，这里只是兜底）。
    static constexpr qint64 kPollWindowMs = 5LL * 60 * 1000;
    static constexpr int kPollIntervalMs = 2000;

    QTimer* m_pollTimer = nullptr;

    StatusPill* m_pill = nullptr;
    QLabel* m_state = nullptr;
    QLabel* m_planValue = nullptr;
    QLabel* m_amountValue = nullptr;
    QLabel* m_orderNoValue = nullptr;
    QLabel* m_expiryValue = nullptr;
    QLabel* m_payUrlLabel = nullptr;
    QLabel* m_hint = nullptr;

    QPushButton* m_openPay = nullptr;
    QPushButton* m_copy = nullptr;
    QPushButton* m_paidCheck = nullptr;
    QPushButton* m_retry = nullptr;
    QPushButton* m_later = nullptr;
};

} // namespace kc::ui