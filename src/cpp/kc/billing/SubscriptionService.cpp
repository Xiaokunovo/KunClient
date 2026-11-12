#include "kc/billing/SubscriptionService.h"

#include "kc/auth/AuthSession.h"
#include "kc/billing/SubscriptionGate.h"
#include "kc/config/AppStatePaths.h"
#include "kc/config/ClientConfig.h"
#include "kc/net/ApiClient.h"

#include <QDateTime>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonValue>
#include <QSaveFile>
#include <QTimeZone>
#include <QTimer>

#include <algorithm>
#include <cmath>
#include <utility>

// ─────────────────────────────────────────────────────────────────────────────
//  SubscriptionService 实现
//
//  分层（对应 docs/subscription-system.md §4/§5）：
//    · 网络：kc::net::ApiClient（握手 + HMAC 签名 + Bearer）。每个请求前握手；
//      SIG_REQUIRED / SIG_EXPIRED / SIG_SESSION_EXPIRED 重握手重试一次；
//      传输层瞬时失败同样只重试一次（与 AuthSession 同口径，绝不无限重试 ——
//      握手限流 30 次/小时/IP，循环重试等于把用户自己挡在门外）。
//    · 权益：entitlement 解析交给 Entitlement（纯逻辑），本类只负责「拿到 → 应用」。
//    · 闸门：applyEntitlement 同时写 AuthSession（login.dat）、subscription.dat、
//      SubscriptionGate 快照 —— 三处必须同一份结论，否则会出现「订阅页显示已订阅、
//      刷写仍提示需要订阅」。
//    · 缓存：%LOCALAPPDATA%\KunClientState\subscription.dat，QSaveFile 原子写，
//      XOR+Base64 混淆（**不是加密**，与 login.dat 同口径，挡不住会写代码的人）。
//
//  🔴 线程：本类所有方法（除 static 的 primeGateFromCache/cachePath/setDirForTest）
//     只允许 UI 线程调用。ApiClient 持有 QNetworkAccessManager，绑定创建线程。
//     worker 线程读的是 SubscriptionGate 的线程安全快照，不碰本类。
// ─────────────────────────────────────────────────────────────────────────────

namespace kc::billing {

namespace {

constexpr int kRefreshIntervalMs = 6 * 60 * 60 * 1000;   // 6 小时
constexpr char kCacheMagic[] = "KC1.";

/// 缓存目录的测试覆盖。放在文件级而不是类静态成员：头文件的私有成员保持不动。
QString& testDirOverride()
{
    static QString dir;
    return dir;
}

qint64 nowMs()
{
    return QDateTime::currentMSecsSinceEpoch();
}

// ── 落盘格式：与 AuthSession.cpp 的 login.dat 同款（固定密钥 XOR + Base64）。
//  🔴 这不是加密：密钥就写在这儿。它只保证 `notepad subscription.dat` 看不到明文，
//     真正的防护只有目录 ACL 与「本来就不存任何凭据」。缓存里只有权益快照，
//     没有 token / 密码，所以即使被还原也拿不到账号。
const QByteArray& cacheXorKey()
{
    static const QByteArray key = QByteArrayLiteral("KunClient-subscription-cache-obfuscation-key");
    return key;
}

void xorInPlace(QByteArray& data)
{
    const QByteArray& key = cacheXorKey();
    for (int i = 0; i < data.size(); ++i) {
        data[i] = static_cast<char>(data.at(i) ^ key.at(i % key.size()));
    }
}

QByteArray obfuscate(const QByteArray& plain)
{
    QByteArray out = plain;
    xorInPlace(out);
    return out.toBase64();
}

QByteArray deobfuscate(const QByteArray& encoded)
{
    QByteArray raw = QByteArray::fromBase64(encoded);
    xorInPlace(raw);
    return raw;
}

// ── JSON 助手 ────────────────────────────────────────────────────────────────

QString jsonStr(const QJsonObject& o, const char* key)
{
    const QJsonValue v = o.value(QLatin1String(key));
    return v.isString() ? v.toString() : QString();
}

int jsonInt(const QJsonObject& o, const char* key, int def = 0)
{
    const QJsonValue v = o.value(QLatin1String(key));
    if (v.isDouble()) return static_cast<int>(v.toDouble());
    if (v.isString()) {
        bool ok = false;
        const int n = v.toString().trimmed().toInt(&ok);
        if (ok) return n;
    }
    return def;
}

bool jsonBool(const QJsonObject& o, const char* key, bool def = false)
{
    const QJsonValue v = o.value(QLatin1String(key));
    return v.isBool() ? v.toBool() : def;
}

/// 解析时间值：ISO 字符串（含 SQLite 的 "yyyy-MM-dd HH:mm:ss"，UTC）或 Unix 毫秒。
qint64 timeValue(const QJsonValue& v)
{
    if (v.isDouble()) {
        const qint64 n = static_cast<qint64>(v.toDouble());
        if (n <= 0) return 0;
        return n < 100000000000LL ? n * 1000 : n;
    }
    if (!v.isString()) return 0;
    const QString s = v.toString().trimmed();
    if (s.isEmpty()) return 0;

    bool numeric = false;
    const qint64 n = s.toLongLong(&numeric);
    if (numeric) return n <= 0 ? 0 : (n < 100000000000LL ? n * 1000 : n);

    QDateTime dt = QDateTime::fromString(s, Qt::ISODateWithMs);
    if (!dt.isValid()) dt = QDateTime::fromString(s, Qt::ISODate);
    if (!dt.isValid()) {
        dt = QDateTime::fromString(s, QStringLiteral("yyyy-MM-dd HH:mm:ss"));
        if (dt.isValid()) dt.setTimeZone(QTimeZone::UTC);
    }
    if (!dt.isValid()) {
        dt = QDateTime::fromString(s, QStringLiteral("yyyy-MM-dd"));
        if (dt.isValid()) {
            dt.setTimeZone(QTimeZone::UTC);
            dt = dt.addSecs(24 * 3600 - 1);
        }
    }
    return dt.isValid() ? dt.toMSecsSinceEpoch() : 0;
}

QString isoFromMs(qint64 ms)
{
    if (ms <= 0) return QString();
    return QDateTime::fromMSecsSinceEpoch(ms, QTimeZone::UTC).toString(Qt::ISODateWithMs);
}

QString dateTextFromMs(qint64 ms)
{
    if (ms <= 0) return QString();
    return QDateTime::fromMSecsSinceEpoch(ms).toString(QStringLiteral("yyyy-MM-dd"));
}

/// 服务端 periodEnd / 到期日 → 展示文本。服务端可能回 ISO，也可能回 SQLite 格式
/// （"2026-12-09 12:00:00"）；解析不出来就原样回传，绝不猜格式造错日期。
QString dateTextFromRaw(const QString& raw)
{
    if (raw.trimmed().isEmpty()) return QString();
    const qint64 ms = timeValue(QJsonValue(raw));
    return ms > 0 ? dateTextFromMs(ms) : raw;
}

/// 统一响应信封 `{ success, message, data }`。成功返回 ok=true，data 可能是对象或数组。
struct Envelope {
    bool ok = false;
    QJsonValue data;
    QString message;
};

Envelope parseEnvelope(const QByteArray& body)
{
    Envelope env;
    const QJsonDocument doc = QJsonDocument::fromJson(body);
    if (!doc.isObject()) {
        env.message = QStringLiteral("服务器返回格式异常");
        return env;
    }
    const QJsonObject root = doc.object();
    env.message = jsonStr(root, "message");
    // 2xx 但 success=false：服务端业务拒绝（例如 TRIAL_ALREADY_USED）。
    if (!root.value(QLatin1String("success")).toBool()) {
        if (env.message.isEmpty()) env.message = QStringLiteral("请求失败，请稍后重试");
        return env;
    }
    env.ok = true;
    env.data = root.value(QLatin1String("data"));
    return env;
}

/// 从 data 里提取 entitlement 对象。`/me` 直接回 entitlement；下单/兑换/试用可能
/// 包一层 { entitlement, subscription, order } 或多字段平铺，这里都认。
QJsonObject entitlementObjectOf(const QJsonValue& data)
{
    const QJsonObject obj = data.toObject();
    if (obj.isEmpty()) return QJsonObject();
    if (obj.value(QLatin1String("entitlement")).isObject()) {
        return obj.value(QLatin1String("entitlement")).toObject();
    }
    // 平铺形态（/me 的 data 就是 entitlement 本身）。
    // 🔴 只认 licensed：下单/试用/兑换的 data 里也可能有 subscription/trial 子对象，
    //    若把那种「局部数据」当完整 entitlement 应用，licensed 会缺省成 false，
    //    等于一次兑换成功后反而把用户锁上。没有 licensed 就让调用方走 refresh()。
    if (obj.contains(QLatin1String("licensed"))) return obj;
    return QJsonObject();
}

/// 把 Entitlement 还原成「服务端 entitlement 形状」写回 AuthSession / login.dat。
/// 为什么不保留原始 JSON：applyEntitlement 的签名（头文件冻结）只接收值类型；
/// 而其它的旧调用点（AuthSession::licensed()/vipExpireAt()）还在读旧字段，
/// 所以这里顺手把 legacy 字段也补上，避免升级后旧 UI 显示空白。
QJsonObject toServerJson(const Entitlement& e)
{
    QJsonObject sub;
    sub.insert(QStringLiteral("status"), e.status);
    if (!e.planCode.isEmpty()) sub.insert(QStringLiteral("planCode"), e.planCode);
    if (!e.planName.isEmpty()) sub.insert(QStringLiteral("planName"), e.planName);
    if (e.periodStartMs > 0) {
        sub.insert(QStringLiteral("periodStart"), isoFromMs(e.periodStartMs));
    }
    if (e.periodEndMs > 0) sub.insert(QStringLiteral("periodEnd"), isoFromMs(e.periodEndMs));
    sub.insert(QStringLiteral("daysLeft"), e.daysLeft);
    if (!e.source.isEmpty()) sub.insert(QStringLiteral("source"), e.source);
    sub.insert(QStringLiteral("autoRenew"), e.autoRenew);

    QJsonObject trial;
    trial.insert(QStringLiteral("enabled"), e.trialEnabled);
    trial.insert(QStringLiteral("days"), e.trialDays);
    trial.insert(QStringLiteral("eligible"), e.trialEligible);
    trial.insert(QStringLiteral("used"), e.trialUsed);

    QJsonObject legacy;
    if (e.periodEndMs > 0) legacy.insert(QStringLiteral("vipExpireAt"), isoFromMs(e.periodEndMs));
    legacy.insert(QStringLiteral("vipLevel"),
                  (e.isActive() || e.isTrial()) ? QStringLiteral("vip") : QStringLiteral("normal"));
    legacy.insert(QStringLiteral("vipDaysLeft"), e.daysLeft);
    // 顶层旧字段也写一份：老代码/老 UI 只认顶层。
    QJsonObject o;
    o.insert(QStringLiteral("licensed"), e.licensed);
    o.insert(QStringLiteral("reason"), e.reason);
    if (e.serverNowMs > 0) o.insert(QStringLiteral("serverTime"), isoFromMs(e.serverNowMs));
    o.insert(QStringLiteral("subscription"), sub);
    o.insert(QStringLiteral("trial"), trial);
    o.insert(QStringLiteral("isStaff"), e.isStaff);
    o.insert(QStringLiteral("enforced"), e.enforced);
    o.insert(QStringLiteral("legacy"), legacy);
    if (e.periodEndMs > 0) o.insert(QStringLiteral("vipExpireAt"), isoFromMs(e.periodEndMs));
    o.insert(QStringLiteral("vipDaysLeft"), e.daysLeft);
    o.insert(QStringLiteral("vipLevel"),
             (e.isActive() || e.isTrial()) ? QStringLiteral("vip") : QStringLiteral("normal"));
    return o;
}

PlanInfo planFromJson(const QJsonObject& o)
{
    PlanInfo p;
    p.code = jsonStr(o, "code");
    p.name = jsonStr(o, "name");
    p.badge = jsonStr(o, "badge");
    p.priceCents = o.contains(QLatin1String("priceCents"))
                       ? jsonInt(o, "priceCents")
                       : jsonInt(o, "price_cents");
    p.durationDays = o.contains(QLatin1String("durationDays"))
                         ? jsonInt(o, "durationDays")
                         : jsonInt(o, "duration_days");
    p.sort = o.contains(QLatin1String("sort")) ? jsonInt(o, "sort") : jsonInt(o, "sort_order");
    p.featured = o.contains(QLatin1String("featured"))
                     ? jsonBool(o, "featured")
                     : jsonBool(o, "is_featured");
    return p;
}

OrderInfo orderFromJson(const QJsonObject& o)
{
    OrderInfo order;
    order.id = static_cast<qint64>(o.value(QLatin1String("id")).toDouble());
    order.orderNo = !jsonStr(o, "orderNo").isEmpty() ? jsonStr(o, "orderNo") : jsonStr(o, "order_no");
    order.planCode = !jsonStr(o, "planCode").isEmpty() ? jsonStr(o, "planCode")
                                                       : jsonStr(o, "plan_code");
    order.planName = !jsonStr(o, "planName").isEmpty() ? jsonStr(o, "planName")
                                                       : jsonStr(o, "plan_name");
    order.status = jsonStr(o, "status");
    order.provider = jsonStr(o, "provider");
    order.amountCents = o.contains(QLatin1String("amountCents")) ? jsonInt(o, "amountCents")
                                                                 : jsonInt(o, "amount_cents");
    order.payUrl = !jsonStr(o, "payUrl").isEmpty() ? jsonStr(o, "payUrl") : jsonStr(o, "pay_url");
    order.createdAt = !jsonStr(o, "createdAt").isEmpty() ? jsonStr(o, "createdAt")
                                                         : jsonStr(o, "created_at");
    order.paidAt = !jsonStr(o, "paidAt").isEmpty() ? jsonStr(o, "paidAt") : jsonStr(o, "paid_at");
    order.expiresAtMs = timeValue(o.value(QLatin1String("expiresAtMs")));
    if (order.expiresAtMs <= 0) order.expiresAtMs = timeValue(o.value(QLatin1String("expiresAt")));
    if (order.expiresAtMs <= 0) order.expiresAtMs = timeValue(o.value(QLatin1String("expires_at")));
    return order;
}

/// 从 data 里取订单对象：可能是 {order:{...}}，也可能就是订单本身。
OrderInfo orderFromData(const QJsonObject& data)
{
    const QJsonObject wrapped = data.value(QLatin1String("order")).toObject();
    const QJsonObject src = wrapped.isEmpty() ? data : wrapped;
    OrderInfo order = orderFromJson(src);
    // 服务端可能把支付链接放在 data 顶层（GET /pay/:token 的完整 URL）。
    if (order.payUrl.isEmpty()) {
        order.payUrl = !jsonStr(data, "payUrl").isEmpty() ? jsonStr(data, "payUrl")
                                                           : jsonStr(data, "pay_url");
    }
    return order;
}

bool isSigError(const QString& code)
{
    return code == QLatin1String("SIG_REQUIRED") || code == QLatin1String("SIG_SESSION_EXPIRED")
           || code == QLatin1String("SIG_EXPIRED") || code == QLatin1String("SIG_INVALID")
           || code == QLatin1String("SIG_REPLAY");
}

bool isAuthDead(const net::ApiResult& res)
{
    if (res.errorCode == QLatin1String("TOKEN_INVALID")
        || res.errorCode == QLatin1String("NO_TOKEN") || res.errorCode == QLatin1String("ACCOUNT_GONE")) {
        return true;
    }
    // 401 但不是签名协议问题 → token 已死（服务端 authMiddleware 拒绝）。
    return res.httpStatus == 401 && !isSigError(res.errorCode);
}

bool looksFatal(const QString& err)
{
    return err.contains(QStringLiteral("找不到服务器")) || err.contains(QStringLiteral("地址为空"));
}

QString errorText(const net::ApiResult& res)
{
    if (!res.error.trimmed().isEmpty()) return res.error;
    return QStringLiteral("请求失败，请稍后重试");
}

} // namespace

// ─────────────────────────────────────────────────────────────────────────────
//  Private：把网络层 / 定时器藏进 .cpp，头文件不用 include ApiClient / QTimer。
// ─────────────────────────────────────────────────────────────────────────────
class SubscriptionService::Private
{
public:
    std::unique_ptr<net::ApiClient> api;
    QTimer* timer = nullptr;
};

// ─────────────────────────────────────────────────────────────────────────────
//  PlanInfo / OrderInfo 展示文本（价格永远来自服务端，这里只负责排版）
// ─────────────────────────────────────────────────────────────────────────────

QString PlanInfo::priceText() const
{
    if (priceCents <= 0) return QStringLiteral("免费");
    QString yuan = QString::number(priceCents / 100.0, 'f', 2);
    if (yuan.endsWith(QStringLiteral(".00"))) yuan.chop(3);
    return QStringLiteral("￥%1").arg(yuan);
}

QString PlanInfo::monthlyEquivalentText() const
{
    // 只有多月/年付才有折算意义；月付返回空（UI 不必显示「￥28/月」这种废话）。
    const int months = (durationDays + 15) / 30;
    if (months <= 1 || priceCents <= 0) return QString();

    QString yuan = QString::number(priceCents / 100.0 / months, 'f', 2);
    if (yuan.endsWith(QStringLiteral(".00"))) yuan.chop(3);
    return QStringLiteral("￥%1/月").arg(yuan);
}

QString OrderInfo::amountText() const
{
    if (amountCents <= 0) return QString();
    QString yuan = QString::number(amountCents / 100.0, 'f', 2);
    if (yuan.endsWith(QStringLiteral(".00"))) yuan.chop(3);
    return QStringLiteral("￥%1").arg(yuan);
}

QString OrderInfo::statusLabel() const
{
    const QString s = status.trimmed().toLower();
    if (s == QLatin1String("pending")) return QStringLiteral("待支付");
    if (s == QLatin1String("paid")) return QStringLiteral("已支付");
    if (s == QLatin1String("closed")) return QStringLiteral("已关闭");
    if (s == QLatin1String("refunded")) return QStringLiteral("已退款");
    return status;
}

// ─────────────────────────────────────────────────────────────────────────────
//  生命周期
// ─────────────────────────────────────────────────────────────────────────────

SubscriptionService& SubscriptionService::instance()
{
    // 函数内静态：第一次调用必须发生在 QApplication 之后、UI 线程（构造里建 ApiClient）。
    static SubscriptionService s;
    return s;
}

SubscriptionService::SubscriptionService()
    : d(new Private)
{
    d->api = std::make_unique<net::ApiClient>();
    d->api->setBaseUrl(ClientConfig::ServerUrl());
}

SubscriptionService::~SubscriptionService()
{
    delete d;
}

// ─────────────────────────────────────────────────────────────────────────────
//  路径 / 缓存
// ─────────────────────────────────────────────────────────────────────────────

QString SubscriptionService::cachePath()
{
    const QString& dir = testDirOverride();
    if (!dir.isEmpty()) return QDir(dir).filePath(QStringLiteral("subscription.dat"));
    // AppStatePaths::Combine → %LOCALAPPDATA%\KunClientState\subscription.dat
    return AppStatePaths::Combine(QStringLiteral("subscription.dat"));
}

QString SubscriptionService::cacheDir()
{
    return QFileInfo(cachePath()).absolutePath();
}

void SubscriptionService::setDirForTest(const QString& dir)
{
    testDirOverride() = dir;
}

/// 读缓存文件（不来也不该改 m_entitlement；start()/primeGateFromCache 共用）。
/// 损坏 / 版本不对 / 解不出 JSON 一律按「没有缓存」处理 —— 宁可重新联网，
/// 也不要把解析不出的东西当权益用。
static bool readCacheFile(Entitlement* out)
{
    if (!out) return false;
    const QString path = SubscriptionService::cachePath();
    QFile file(path);
    if (!file.exists() || !file.open(QIODevice::ReadOnly)) return false;

    const QByteArray raw = file.readAll().trimmed();
    file.close();
    if (!raw.startsWith(kCacheMagic)) return false;

    const QByteArray json = deobfuscate(raw.mid(static_cast<int>(qstrlen(kCacheMagic))));
    const QJsonDocument doc = QJsonDocument::fromJson(json);
    if (!doc.isObject()) return false;

    *out = Entitlement::fromCacheJson(doc.object());
    return true;
}

void SubscriptionService::primeGateFromCache()
{
    // 🔴 只用本地文件 + AuthSession::hasToken()，绝不发网络：--cli 在
    //    QCoreApplication 下、构造 HeadlessController 之前调用它预热闸门。
    Entitlement cached;
    const bool haveCache = readCacheFile(&cached);
    const bool loggedIn = auth::AuthSession::instance().hasToken();
    // 无缓存 = 空快照（licensed=false）；有缓存但没 token 也要压成拒绝。
    SubscriptionGate::instance().sync(haveCache ? cached : Entitlement(), loggedIn);
}

bool SubscriptionService::loadCache()
{
    Entitlement cached;
    if (!readCacheFile(&cached)) return false;
    m_entitlement = cached;
    return true;
}

bool SubscriptionService::saveCache() const
{
    const QJsonObject cache = m_entitlement.toCacheJson();
    const QByteArray payload = QJsonDocument(cache).toJson(QJsonDocument::Compact);
    QByteArray content = QByteArray(kCacheMagic) + obfuscate(payload);
    content.append('\n');

    const QString path = cachePath();
    QDir().mkpath(cacheDir());

    // QSaveFile：写临时文件 + 原子 rename，断电/崩溃不会留下半截缓存。
    QSaveFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) return false;
    if (file.write(content) != content.size()) {
        file.cancelWriting();
        return false;
    }
    return file.commit();
}

// ─────────────────────────────────────────────────────────────────────────────
//  启动 / 刷新
// ─────────────────────────────────────────────────────────────────────────────

void SubscriptionService::start()
{
    if (m_started) return;
    m_started = true;

    // 1) 先用磁盘快照把闸门支起来（离线也能用），无 token 时 prime 已经压成拒绝。
    primeGateFromCache();

    // 2) 把缓存灌进 UI 状态（订阅页启动时就能显示最后已知结论）。
    loadCache();

    const bool hasToken = auth::AuthSession::instance().hasToken();
    if (hasToken) {
        // 登录响应里的 entitlement 可能比缓存新（刚登录 → 订阅中心还没刷新过），
        // 按 serverTime 取较新的一份，避免把刚领的试用显示成「未订阅」。
        applyAuthSessionEntitlement();
        SubscriptionGate::instance().sync(m_entitlement, /*loggedIn=*/true);
        scheduleTimer();
        refresh();
        loadOrders();
    } else {
        SubscriptionGate::instance().sync(m_entitlement, /*loggedIn=*/false);
    }

    // 套餐是公开接口（不需要 token），订阅页/引导弹窗随时要展示价格。
    loadPlans();
}

void SubscriptionService::syncFromSession()
{
    const QJsonObject raw = auth::AuthSession::instance().entitlement();
    if (raw.isEmpty()) return;
    // 登录响应是「刚发生」的最新事实，直接覆盖本地缓存结论并同步三处。
    applyEntitlement(Entitlement::fromJson(raw, nowMs()), /*persistCache=*/true);
}

void SubscriptionService::applyAuthSessionEntitlement()
{
    const QJsonObject raw = auth::AuthSession::instance().entitlement();
    if (raw.isEmpty()) return;

    const Entitlement fromSession = Entitlement::fromJson(raw, nowMs());
    const qint64 sessionServerNow = fromSession.serverNowMs;
    // 缓存里的 serverTime 更新 → 缓存胜出；服务端没给时间时无法比较，也保留缓存。
    if (m_entitlement.serverNowMs > 0) {
        if (sessionServerNow <= 0 || sessionServerNow < m_entitlement.serverNowMs) return;
    }
    m_entitlement = fromSession;
}

void SubscriptionService::refresh()
{
    if (m_refreshing) return;

    if (!auth::AuthSession::instance().hasToken()) {
        // 没登录不刷新（避免无意义 401），但让 UI 结束 loading 态。
        emit refreshFinished(false);
        return;
    }

    m_refreshing = true;
    m_lastRefreshRequestMs = nowMs();
    emit stateChanged();

    sendSignedGet(QStringLiteral("/api/v2/subscription/me"),
                  [this](bool ok, const QString& error, const QByteArray& body) {
        m_refreshing = false;
        if (!ok) {
            emit refreshFinished(false);
            if (!error.isEmpty()) emit errorOccurred(error);
            emit stateChanged();
            return;
        }

        const Envelope env = parseEnvelope(body);
        if (!env.ok) {
            emit refreshFinished(false);
            emit errorOccurred(env.message);
            emit stateChanged();
            return;
        }
        const QJsonObject entObj = entitlementObjectOf(env.data);
        if (entObj.isEmpty()) {
            emit refreshFinished(false);
            emit errorOccurred(QStringLiteral("权益数据格式异常，请稍后重试"));
            emit stateChanged();
            return;
        }

        applyEntitlement(Entitlement::fromJson(entObj, nowMs()), /*persistCache=*/true);
        emit refreshFinished(true);
    });
}

void SubscriptionService::loadPlans()
{
    if (m_loadingPlans) return;
    m_loadingPlans = true;
    emit plansChanged();

    sendSignedGet(QStringLiteral("/api/v2/subscription/plans"),
                  [this](bool ok, const QString& /*error*/, const QByteArray& body) {
        m_loadingPlans = false;
        if (!ok) {
            // 套餐加载失败不弹错误（离线启动很常见），订阅页会显示重试入口。
            emit plansChanged();
            return;
        }
        const Envelope env = parseEnvelope(body);
        if (!env.ok) {
            emit plansChanged();
            return;
        }

        QJsonArray arr;
        if (env.data.isArray()) {
            arr = env.data.toArray();
        } else {
            const QJsonObject obj = env.data.toObject();
            arr = obj.value(QLatin1String("plans")).toArray();
            if (arr.isEmpty()) arr = obj.value(QLatin1String("items")).toArray();
        }

        QVector<PlanInfo> plans;
        plans.reserve(arr.size());
        for (const QJsonValue& v : arr) {
            if (!v.isObject()) continue;
            PlanInfo p = planFromJson(v.toObject());
            if (p.code.isEmpty()) continue;
            plans.push_back(p);
        }
        std::sort(plans.begin(), plans.end(), [](const PlanInfo& a, const PlanInfo& b) {
            if (a.sort != b.sort) return a.sort < b.sort;
            return a.priceCents < b.priceCents;
        });
        m_plans = plans;
        emit plansChanged();
    });
}

void SubscriptionService::loadOrders()
{
    if (m_loadingOrders) return;
    if (!auth::AuthSession::instance().hasToken()) {
        m_orders.clear();
        emit ordersChanged();
        return;
    }
    m_loadingOrders = true;
    emit ordersChanged();

    sendSignedGet(QStringLiteral("/api/v2/subscription/orders?limit=20"),
                  [this](bool ok, const QString& /*error*/, const QByteArray& body) {
        m_loadingOrders = false;
        if (!ok) {
            emit ordersChanged();
            return;
        }
        const Envelope env = parseEnvelope(body);
        if (!env.ok) {
            emit ordersChanged();
            return;
        }

        QJsonArray arr;
        if (env.data.isArray()) {
            arr = env.data.toArray();
        } else {
            const QJsonObject obj = env.data.toObject();
            arr = obj.value(QLatin1String("orders")).toArray();
            if (arr.isEmpty()) arr = obj.value(QLatin1String("items")).toArray();
        }

        QVector<OrderInfo> orders;
        orders.reserve(arr.size());
        for (const QJsonValue& v : arr) {
            if (!v.isObject()) continue;
            orders.push_back(orderFromJson(v.toObject()));
        }
        m_orders = orders;
        emit ordersChanged();
    });
}

// ─────────────────────────────────────────────────────────────────────────────
//  权益应用（唯一写三处的入口）
// ─────────────────────────────────────────────────────────────────────────────

void SubscriptionService::applyEntitlement(const Entitlement& entitlement, bool persistCache)
{
    // 推进水位：本次快照至少「见过」当前时刻。
    m_entitlement = entitlement.advancedClock(nowMs());

    // 1) 写登录态（login.dat）—— 下次启动 restore() 就能拿到最新权益，
    //    不必等 /subscription/me 的几秒网络。
    auth::AuthSession::instance().updateEntitlement(toServerJson(m_entitlement), persistCache);

    // 2) 写本地权益缓存（离线兜底 / --cli 预热用）。
    if (persistCache) saveCache();

    // 3) 同步闸门快照（worker 线程从这里读）。
    SubscriptionGate::instance().sync(m_entitlement, auth::AuthSession::instance().hasToken());

    emit stateChanged();
}

// ─────────────────────────────────────────────────────────────────────────────
//  订单 / 兑换 / 试用
// ─────────────────────────────────────────────────────────────────────────────

void SubscriptionService::createOrder(const QString& planCode, OrderCallback done)
{
    const QString code = planCode.trimmed();
    if (code.isEmpty()) {
        if (done) done(false, QStringLiteral("套餐信息无效，请刷新后重试"), OrderInfo());
        return;
    }
    if (!auth::AuthSession::instance().hasToken()) {
        if (done) done(false, QStringLiteral("请先登录后再订阅"), OrderInfo());
        return;
    }

    const QJsonObject bodyObj{ { QStringLiteral("planCode"), code } };
    sendSignedPost(QStringLiteral("/api/v2/subscription/orders"),
                   QJsonDocument(bodyObj).toJson(QJsonDocument::Compact),
                   [done = std::move(done)](bool ok, const QString& error,
                                            const QByteArray& body) mutable {
        if (!ok) {
            if (done) done(false, error, OrderInfo());
            return;
        }
        const Envelope env = parseEnvelope(body);
        if (!env.ok) {
            if (done) done(false, env.message, OrderInfo());
            return;
        }
        const QJsonObject dataObj = env.data.toObject();
        // data 可能是 { order: {...}, payUrl }, 也可能直接是订单。
        OrderInfo order = orderFromData(dataObj);
        if (done) done(true, env.message, order);
    });
}

void SubscriptionService::checkOrder(qint64 orderId,
                                     std::function<void(bool, const QString&,
                                                        const QString&)> done)
{
    if (orderId <= 0) {
        if (done) done(false, QStringLiteral("订单号无效"), QString());
        return;
    }
    if (!auth::AuthSession::instance().hasToken()) {
        if (done) done(false, QStringLiteral("请先登录"), QString());
        return;
    }

    const QString path = QStringLiteral("/api/v2/subscription/orders/%1").arg(orderId);
    sendSignedGet(path, [this, done = std::move(done)](bool ok, const QString& error,
                                                       const QByteArray& body) mutable {
        if (!ok) {
            if (done) done(false, error, QString());
            return;
        }
        const Envelope env = parseEnvelope(body);
        if (!env.ok) {
            if (done) done(false, env.message, QString());
            return;
        }
        const QJsonObject dataObj = env.data.toObject();
        const QJsonObject orderObj = dataObj.value(QLatin1String("order")).isObject()
                                         ? dataObj.value(QLatin1String("order")).toObject()
                                         : dataObj;
        QString status = jsonStr(orderObj, "status");
        if (status.isEmpty()) status = jsonStr(dataObj, "status");

        // 支付成功：立刻刷新权益，不依赖用户手动点「已支付」。
        if (status == QLatin1String("paid")) {
            refresh();
            loadOrders();
        }
        if (done) done(true, env.message, status);
    });
}

void SubscriptionService::redeem(const QString& code,
                                 std::function<void(bool, const QString&, const QString&,
                                                    const QString&)> done)
{
    const QString normalized = code.trimmed();
    if (normalized.isEmpty()) {
        if (done) done(false, QStringLiteral("请输入兑换码"), QString(), QString());
        return;
    }
    if (!auth::AuthSession::instance().hasToken()) {
        if (done) done(false, QStringLiteral("请先登录后使用兑换码"), QString(), QString());
        return;
    }

    const QJsonObject bodyObj{ { QStringLiteral("code"), normalized } };
    sendSignedPost(QStringLiteral("/api/v2/subscription/redeem"),
                   QJsonDocument(bodyObj).toJson(QJsonDocument::Compact),
                   [this, done = std::move(done)](bool ok, const QString& error,
                                                   const QByteArray& body) mutable {
        if (!ok) {
            if (done) done(false, error, QString(), QString());
            return;
        }
        const Envelope env = parseEnvelope(body);
        if (!env.ok) {
            if (done) done(false, env.message, QString(), QString());
            return;
        }

        const QJsonObject dataObj = env.data.toObject();
        const QJsonObject subObj = dataObj.value(QLatin1String("subscription")).toObject();
        QString planName = !jsonStr(dataObj, "planName").isEmpty()
                               ? jsonStr(dataObj, "planName")
                               : jsonStr(subObj, "planName");
        QString periodEnd = dateTextFromRaw(jsonStr(dataObj, "periodEnd"));
        if (periodEnd.isEmpty()) periodEnd = dateTextFromRaw(jsonStr(subObj, "periodEnd"));

        // 服务端可能直接回新 entitlement；没有就主动刷新一次，让三处状态一致。
        const QJsonObject entObj = entitlementObjectOf(env.data);
        if (!entObj.isEmpty()) {
            applyEntitlement(Entitlement::fromJson(entObj, nowMs()), /*persistCache=*/true);
        } else {
            refresh();
        }
        if (planName.isEmpty()) planName = m_entitlement.planName;
        if (periodEnd.isEmpty()) periodEnd = dateTextFromMs(m_entitlement.periodEndMs);
        if (done) done(true, env.message, planName, periodEnd);
    });
}

void SubscriptionService::startTrial(std::function<void(bool, const QString&)> done)
{
    if (!auth::AuthSession::instance().hasToken()) {
        if (done) done(false, QStringLiteral("请先登录后领取试用"));
        return;
    }

    const QJsonObject bodyObj;
    sendSignedPost(QStringLiteral("/api/v2/subscription/trial"),
                   QJsonDocument(bodyObj).toJson(QJsonDocument::Compact),
                   [this, done = std::move(done)](bool ok, const QString& error,
                                                   const QByteArray& body) mutable {
        if (!ok) {
            if (done) done(false, error);
            return;
        }
        const Envelope env = parseEnvelope(body);
        if (!env.ok) {
            if (done) done(false, env.message);
            return;
        }
        const QJsonObject entObj = entitlementObjectOf(env.data);
        if (!entObj.isEmpty()) {
            applyEntitlement(Entitlement::fromJson(entObj, nowMs()), /*persistCache=*/true);
        } else {
            refresh();
        }
        if (done) {
            done(true, env.message.isEmpty() ? QStringLiteral("试用已开通") : env.message);
        }
    });
}

// ─────────────────────────────────────────────────────────────────────────────
//  登出 / 401
// ─────────────────────────────────────────────────────────────────────────────

void SubscriptionService::clearForLogout()
{
    if (d->timer) d->timer->stop();

    m_entitlement = Entitlement();
    m_plans.clear();
    m_orders.clear();
    m_refreshing = false;
    m_loadingPlans = false;
    m_loadingOrders = false;
    m_started = false;

    // 缓存里是上一位用户的权益结论，必须删掉：否则下次以另一账号登录、
    // 在网络回来之前会短暂读到别人的权益。
    QFile::remove(cachePath());

    SubscriptionGate::instance().clear();

    emit stateChanged();
    emit plansChanged();
    emit ordersChanged();
}

void SubscriptionService::onSessionInvalid()
{
    // 本地 token 已死：清登录态 + 权益 + 缓存，并通知 UI 弹登录框。
    auth::AuthSession::instance().invalidate(QStringLiteral("TOKEN_INVALID"));
    clearForLogout();
    emit loginRequired();
}

void SubscriptionService::scheduleTimer()
{
    if (!d->timer) {
        d->timer = new QTimer(this);
        d->timer->setTimerType(Qt::CoarseTimer);
        connect(d->timer, &QTimer::timeout, this, [this] {
            if (auth::AuthSession::instance().hasToken()) refresh();
        });
    }
    // 6h 一次。不立即触发：start() 已经 refresh 过一次。
    d->timer->start(kRefreshIntervalMs);
}

// ─────────────────────────────────────────────────────────────────────────────
//  签名请求（GET / POST）
//
//  与 AuthSession::sendAuthRequest 同口径：
//    ① 每个请求前握手（ApiClient 内部会复用未过期的会话）；
//    ② SIG_* → 重新握手重试一次；
//    ③ 传输层瞬时失败（httpStatus<=0）→ 原样重试一次；
//    ④ 401 / TOKEN_INVALID → onSessionInvalid()（清登录态 + 发 loginRequired）。
//  🔴 只重试一次：握手有 30 次/小时/IP 的限流，循环重试会把用户自己挡在门外。
// ─────────────────────────────────────────────────────────────────────────────

void SubscriptionService::sendSignedGet(const QString& path,
                                        std::function<void(bool, const QString&,
                                                           const QByteArray&)> done,
                                        bool retried)
{
    if (!d->api) {
        if (done) done(false, QStringLiteral("网络层未初始化"), QByteArray());
        return;
    }

    // 服务器地址允许在设置里改（自建/内网），每次请求都重读，改完不用重启。
    d->api->setBaseUrl(ClientConfig::ServerUrl());
    d->api->setAuthToken(auth::AuthSession::instance().authorizationHeader());

    d->api->handshake([this, path, done = std::move(done), retried](bool hsOk,
                                                                    const QString& hsErr) mutable {
        if (!hsOk) {
            if (done) {
                done(false, hsErr.isEmpty() ? QStringLiteral("无法连接服务器") : hsErr,
                     QByteArray());
            }
            return;
        }

        d->api->get(path, [this, path, done = std::move(done),
                           retried](const net::ApiResult& res) mutable {
            if (res.ok) {
                if (done) done(true, QString(), res.body);
                return;
            }

            // ── 签名会话问题：重握手一次再试 ──────────────────────────────
            if (!retried && isSigError(res.errorCode)) {
                sendSignedGet(path, std::move(done), /*retried=*/true);
                return;
            }

            // ── 传输层瞬时失败：原样再发一次（地址为空/域名解析失败除外）────
            if (!retried && res.httpStatus <= 0 && !res.error.isEmpty()
                && !looksFatal(res.error)) {
                sendSignedGet(path, std::move(done), /*retried=*/true);
                return;
            }

            // ── token 已死：清登录态并通知 UI ──────────────────────────────
            if (isAuthDead(res)) {
                onSessionInvalid();
                if (done) done(false, errorText(res), res.body);
                return;
            }

            if (done) done(false, errorText(res), res.body);
        });
    });
}

void SubscriptionService::sendSignedPost(const QString& path, const QByteArray& body,
                                         std::function<void(bool, const QString&,
                                                            const QByteArray&)> done,
                                         bool retried)
{
    if (!d->api) {
        if (done) done(false, QStringLiteral("网络层未初始化"), QByteArray());
        return;
    }

    d->api->setBaseUrl(ClientConfig::ServerUrl());
    d->api->setAuthToken(auth::AuthSession::instance().authorizationHeader());

    d->api->handshake([this, path, body, done = std::move(done),
                       retried](bool hsOk, const QString& hsErr) mutable {
        if (!hsOk) {
            if (done) {
                done(false, hsErr.isEmpty() ? QStringLiteral("无法连接服务器") : hsErr,
                     QByteArray());
            }
            return;
        }

        d->api->post(path, body, [this, path, body, done = std::move(done),
                                  retried](const net::ApiResult& res) mutable {
            if (res.ok) {
                if (done) done(true, QString(), res.body);
                return;
            }

            if (!retried && isSigError(res.errorCode)) {
                sendSignedPost(path, body, std::move(done), /*retried=*/true);
                return;
            }

            if (!retried && res.httpStatus <= 0 && !res.error.isEmpty()
                && !looksFatal(res.error)) {
                sendSignedPost(path, body, std::move(done), /*retried=*/true);
                return;
            }

            if (isAuthDead(res)) {
                onSessionInvalid();
                if (done) done(false, errorText(res), res.body);
                return;
            }

            if (done) done(false, errorText(res), res.body);
        });
    });
}

} // namespace kc::billing