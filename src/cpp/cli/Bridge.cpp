// ─────────────────────────────────────────────────────────────────────────────
//  KunClient-Bridge —— C-ABI 共享库（WinUI 3 用 P/Invoke 调用）
//
//  复用现有 Qt 登录/订阅路径，不重写任何加密/协议代码；
//  所有导出函数收一个调用方缓冲区 + 容量，返回 UTF-8 JSON。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/auth/AuthSession.h"
#include "kc/auth/MembershipService.h"
#include "kc/billing/Entitlement.h"
#include "kc/billing/SubscriptionGate.h"
#include "kc/billing/SubscriptionService.h"

#include <QCoreApplication>
#include <QJsonDocument>
#include <QJsonObject>
#include <QString>
#include <QEventLoop>
#include <QObject>

#include <cstring>
#include <cstdio>
#include <new>

namespace {

constexpr int kBuf = 4096;  // 调用方单次缓冲（多数事件只用到 ~1 KB）

void copyJson(const QJsonObject& obj, char* out, int outBufSize)
{
    const QByteArray bytes =
        QJsonDocument(obj).toJson(QJsonDocument::Compact);
    const int need = static_cast<int>(bytes.size());
    if (need + 1 > outBufSize) {
        std::snprintf(out, outBufSize,
                      "{\"ok\":false,\"error\":\"BUFFER_TOO_SMALL\",\"need\":%d}",
                      need + 1);
        return;
    }
    std::memcpy(out, bytes.constData(), bytes.size());
    out[bytes.size()] = '\0';
}

void requireApp()
{
    // 静态单文件/无 main 时 QCoreApplication 可能根本没启动：由导出函数补起
    if (QCoreApplication::instance() == nullptr) {
        static int argc = 0;
        static char** argv = nullptr;
        static QCoreApplication* app [[maybe_unused]] = nullptr;
        if (!app) {
            app = new QCoreApplication(argc, argv);
        }
        // 订阅闸门缓存预热（AuthSession::restore 内部已触发，但静态构造顺序不可靠）
        kc::auth::AuthSession::instance().restore();
        kc::billing::SubscriptionService::primeGateFromCache();
    }
}

QJsonObject authMeJson()
{
    const auto& session = kc::auth::AuthSession::instance();
    QJsonObject o;
    o.insert(QStringLiteral("event"),      QStringLiteral("authState"));
    o.insert(QStringLiteral("loggedIn"),   session.isLoggedIn());
    o.insert(QStringLiteral("userName"),   session.username());
    o.insert(QStringLiteral("role"),       session.role());
    o.insert(QStringLiteral("vipLevel"),   session.vipLevel());
    o.insert(QStringLiteral("vipLevelLabel"), session.vipLevelLabel());
    o.insert(QStringLiteral("vipExpireAt"), session.vipExpireAt());
    o.insert(QStringLiteral("licensed"),   session.licensed());
    o.insert(QStringLiteral("reason"),     session.entitlementReason());
    return o;
}

QJsonObject subStateJson()
{
    const auto& session = kc::auth::AuthSession::instance();
    const auto ent = kc::billing::SubscriptionService::instance().entitlement();
    QJsonObject o;
    o.insert(QStringLiteral("event"),         QStringLiteral("subState"));
    o.insert(QStringLiteral("loggedIn"),      session.isLoggedIn());
    o.insert(QStringLiteral("userName"),      session.username());
    o.insert(QStringLiteral("role"),          session.role());
    o.insert(QStringLiteral("vipLevel"),      session.vipLevel());
    o.insert(QStringLiteral("vipLevelLabel"), session.vipLevelLabel());
    o.insert(QStringLiteral("vipExpireAt"),   session.vipExpireAt());
    o.insert(QStringLiteral("licensed"),      session.licensed());
    o.insert(QStringLiteral("reason"),        session.entitlementReason());
    o.insert(QStringLiteral("status"),        ent.status);
    o.insert(QStringLiteral("planCode"),      ent.planCode);
    o.insert(QStringLiteral("planName"),      ent.planName);
    o.insert(QStringLiteral("daysLeft"),      ent.daysLeft);
    o.insert(QStringLiteral("periodEnd"),     ent.periodEndMs > 0
        ? QString::number(ent.periodEndMs) : QString());
    o.insert(QStringLiteral("trialEligible"), ent.trialEligible);
    o.insert(QStringLiteral("trialUsed"),     ent.trialUsed);
    o.insert(QStringLiteral("isTrial"),       ent.isTrial());
    o.insert(QStringLiteral("isActive"),      ent.isActive());
    return o;
}

} // namespace


// ═════════════════════════════════════════════════════════════════════════
//  导出 C ABI：kc_auth_state / kc_sub_state / kc_auth_login …
// ═════════════════════════════════════════════════════════════════════════

extern "C" {

/// 查询当前登录态 —— 离线缓存口径（不触发网络）。
__declspec(dllexport) void kc_auth_state_json(char* out, int outBufSize)
{
    if (!out || outBufSize <= 0) return;
    requireApp();
    copyJson(authMeJson(), out, outBufSize);
}

/// 查询订阅状态 —— 离线缓存口径。
__declspec(dllexport) void kc_sub_state_json(char* out, int outBufSize)
{
    if (!out || outBufSize <= 0) return;
    requireApp();
    copyJson(subStateJson(), out, outBufSize);
}

/// 登录 —— 同步返回（GUI 调用点用 QFuture/QThread 封装异步，不阻塞 UI）。
__declspec(dllexport) void kc_auth_login(
    const char* user, const char* password, bool remember,
    char* out, int outBufSize)
{
    if (!out || outBufSize <= 0) return;
    requireApp();

    const QString qUser = QString::fromUtf8(user ? user : "");
    const QString qPass  = QString::fromUtf8(password ? password : "");

    QEventLoop loop;
    QJsonObject o;
    bool done = false;

    kc::auth::AuthSession::instance().login(
        qUser, qPass, remember,
        [out, outBufSize, &loop, &done, &o](const kc::auth::LoginResult& result) {
            o.insert(QStringLiteral("event"),   QStringLiteral("authResult"));
            o.insert(QStringLiteral("ok"),      result.ok());
            o.insert(QStringLiteral("outcome"), result.isAuthRejection() ? QStringLiteral("rejected") :
                                                result.isNetworkFailure() ? QStringLiteral("network") : QStringLiteral("unknown"));
            o.insert(QStringLiteral("code"),    result.code);
            o.insert(QStringLiteral("message"), result.message);
            o.insert(QStringLiteral("userName"),result.username);
            o.insert(QStringLiteral("role"),    result.role);
            done = true;
            if (loop.isRunning()) loop.quit();
        });

    if (!done)
        loop.exec();

    copyJson(o, out, outBufSize);
}

/// 登出。
__declspec(dllexport) void kc_auth_logout()
{
    requireApp();
    kc::auth::AuthSession::instance().invalidate();
}

/// 兑换码 —— 同步返回。
__declspec(dllexport) void kc_sub_redeem(
    const char* code, char* out, int outBufSize)
{
    if (!out || outBufSize <= 0) return;
    requireApp();

    const QString qCode = QString::fromUtf8(code ? code : "");
    if (qCode.isEmpty()) {
        copyJson(QJsonObject{{"event", "subRedeem"},
                             {"ok", false},
                             {"message", QStringLiteral("code 不能为空")}},
                  out, outBufSize);
        return;
    }

    QEventLoop loop;
    QJsonObject o;
    bool done = false;

    kc::billing::SubscriptionService::instance().redeem(
        qCode,
        [out, outBufSize, &loop, &done, &o](bool ok, const QString& message,
                                            const QString& planName,
                                            const QString& periodEnd) {
            o.insert(QStringLiteral("event"),     QStringLiteral("subRedeem"));
            o.insert(QStringLiteral("ok"),        ok);
            o.insert(QStringLiteral("message"),   message);
            o.insert(QStringLiteral("planName"),  planName);
            o.insert(QStringLiteral("periodEnd"), periodEnd);
            done = true;
            if (loop.isRunning()) loop.quit();
        });

    if (!done)
        loop.exec();

    copyJson(o, out, outBufSize);
}

/// 试用。
__declspec(dllexport) void kc_sub_trial(char* out, int outBufSize)
{
    if (!out || outBufSize <= 0) return;
    requireApp();

    QEventLoop loop;
    QJsonObject o;
    bool done = false;

    kc::billing::SubscriptionService::instance().startTrial(
        [out, outBufSize, &loop, &done, &o](bool ok, const QString& message) {
            o.insert(QStringLiteral("event"),   QStringLiteral("subTrial"));
            o.insert(QStringLiteral("ok"),      ok);
            o.insert(QStringLiteral("message"), message);
            done = true;
            if (loop.isRunning()) loop.quit();
        });

    if (!done)
        loop.exec();

    copyJson(o, out, outBufSize);
}

/// 下单。
__declspec(dllexport) void kc_sub_order(
    const char* planCode, char* out, int outBufSize)
{
    if (!out || outBufSize <= 0) return;
    requireApp();

    const QString qPlan = QString::fromUtf8(planCode ? planCode : "");

    QEventLoop loop;
    QJsonObject o;
    bool done = false;

    kc::billing::SubscriptionService::instance().createOrder(
        qPlan,
        [out, outBufSize, &loop, &done, &o](bool ok, const QString& message,
                                            const kc::billing::OrderInfo& order) {
            o.insert(QStringLiteral("event"),      QStringLiteral("subOrder"));
            o.insert(QStringLiteral("ok"),         ok);
            o.insert(QStringLiteral("message"),    message);
            o.insert(QStringLiteral("planCode"),   order.planCode);
            o.insert(QStringLiteral("planName"),   order.planName);
            o.insert(QStringLiteral("orderId"),    static_cast<double>(order.id));
            o.insert(QStringLiteral("orderNo"),    order.orderNo);
            o.insert(QStringLiteral("payUrl"),     order.payUrl);
            o.insert(QStringLiteral("amountCents"), static_cast<double>(order.amountCents));
            done = true;
            if (loop.isRunning()) loop.quit();
        });

    if (!done)
        loop.exec();

    copyJson(o, out, outBufSize);
}

} // extern "C"
