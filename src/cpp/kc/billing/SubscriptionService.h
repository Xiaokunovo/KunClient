#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  SubscriptionService —— 订阅中心的数据/网络层（UI 线程单例）
//
//  职责：
//    1. 启动时读本地快照、立刻同步闸门（离线也能用），再异步向服务端刷新；
//    2. 套餐 / 当前权益 / 订单 / 下单 / 轮询订单 / 兑换 / 试用；
//    3. 把服务端 entitlement 写回 AuthSession（login.dat 同步更新）；
//    4. 6 小时定时刷新；401/TOKEN_INVALID 时让登录态失效并通知 UI。
//
//  🔴 线程：内部持有 kc::net::ApiClient（QNetworkAccessManager 绑定创建线程），
//     所以 instance() 第一次调用必须发生在 QApplication 之后、UI 线程；
//     其余方法也只允许 UI 线程调用。功能闸门在 worker 线程读的是
//     SubscriptionGate 的快照，不碰本类。
//
//  缓存：%LOCALAPPDATA%\KunClientState\subscription.dat（QSaveFile 原子写，
//        XOR+Base64 混淆，与 login.dat 同口径 —— 不是加密，挡不住会写代码的人）。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/billing/Entitlement.h"

#include <QObject>
#include <QString>
#include <QVector>

#include <functional>

namespace kc::billing {

struct PlanInfo {
    QString code;
    QString name;
    QString badge;
    int priceCents = 0;
    int durationDays = 0;
    int sort = 0;
    bool featured = false;

    /// ￥28 / ￥128 这类展示文本（价格永远来自服务端）。
    QString priceText() const;
    /// 「￥10.67/月」这类折算（仅年付有价值，月付返回空）。
    QString monthlyEquivalentText() const;
};

struct OrderInfo {
    qint64 id = 0;
    QString orderNo;
    QString planCode;
    QString planName;
    QString status;      ///< pending | paid | closed | refunded
    QString provider;
    int amountCents = 0;
    QString payUrl;
    QString createdAt;
    QString paidAt;
    qint64 expiresAtMs = 0;

    QString amountText() const;
    QString statusLabel() const;
    bool isPending() const { return status == QLatin1String("pending"); }
    bool isPaid() const { return status == QLatin1String("paid"); }
};

class SubscriptionService : public QObject
{
    Q_OBJECT

public:
    static SubscriptionService& instance();

    SubscriptionService(const SubscriptionService&) = delete;
    SubscriptionService& operator=(const SubscriptionService&) = delete;
    ~SubscriptionService() override;

    /// 启动入口：恢复缓存快照 → 同步闸门 → （有 token 时）异步刷新套餐/权益/订单。
    /// 必须在 AuthSession::restore() 之后调用。
    void start();

    /// 用登录响应里已下发的 entitlement 立即同步（避免等网络的那几秒被误拦）。
    void syncFromSession();

    /// 主动刷新权益（同时更新 AuthSession 与缓存、闸门）。
    void refresh();
    void loadPlans();
    void loadOrders();

    /// 创建订单。成功回调带 order（含 payUrl）。
    using OrderCallback = std::function<void(bool ok, const QString& message, const OrderInfo& order)>;
    void createOrder(const QString& planCode, OrderCallback done);

    /// 查一次订单状态（供 CheckoutDialog 的 QTimer 轮询；服务端状态原样回传）。
    void checkOrder(qint64 orderId, std::function<void(bool ok, const QString& message,
                                                         const QString& status)> done);

    /// 兑换码（登录后使用）。
    void redeem(const QString& code,
                std::function<void(bool ok, const QString& message, const QString& planName,
                                   const QString& periodEnd)> done);

    /// 领取一次性试用。
    void startTrial(std::function<void(bool ok, const QString& message)> done);

    /// 登出 / 401：清缓存、清闸门、清订单与权益。
    void clearForLogout();

    // ── 只读状态（UI 线程）──────────────────────────────────────────────
    Entitlement entitlement() const { return m_entitlement; }
    QVector<PlanInfo> plans() const { return m_plans; }
    QVector<OrderInfo> orders() const { return m_orders; }
    bool refreshing() const { return m_refreshing; }
    bool loadingPlans() const { return m_loadingPlans; }
    bool loadingOrders() const { return m_loadingOrders; }

    /// 只读本地缓存并同步闸门（不发起任何网络请求）。
    /// 供 --cli 这种没有 QApplication / 事件循环的路径在构造 controller 前预热闸门。
    /// 需要调用方先恢复登录态（AuthSession::restore），否则按未登录处理。
    static void primeGateFromCache();

    /// 缓存路径（测试可覆盖目录，见 setDirForTest）。
    static QString cachePath();
    /// 仅单测：把缓存目录指到临时目录，传空串恢复默认。
    static void setDirForTest(const QString& dir);

signals:
    void stateChanged();          ///< 权益/试用资格变化（含 refresh 完成）
    void plansChanged();
    void ordersChanged();
    void loginRequired();         ///< token 已失效，需要重新登录
    void errorOccurred(const QString& message);
    void refreshFinished(bool ok);

private:
    SubscriptionService();

    struct Reply;
    void sendSignedGet(const QString& path, std::function<void(bool, const QString&,
                                                               const QByteArray&)> done,
                       bool retried = false);
    void sendSignedPost(const QString& path, const QByteArray& body,
                        std::function<void(bool, const QString&, const QByteArray&)> done,
                        bool retried = false);
    void applyEntitlement(const Entitlement& entitlement, bool persistCache);
    void applyAuthSessionEntitlement();
    void onSessionInvalid();
    void scheduleTimer();
    bool loadCache();
    bool saveCache() const;
    static QString cacheDir();

    Entitlement m_entitlement;
    QVector<PlanInfo> m_plans;
    QVector<OrderInfo> m_orders;

    bool m_started = false;
    bool m_refreshing = false;
    bool m_loadingPlans = false;
    bool m_loadingOrders = false;
    qint64 m_lastRefreshRequestMs = 0;

    class Private;
    Private* d = nullptr;
};

} // namespace kc::billing