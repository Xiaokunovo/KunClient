#include "kc/auth/AuthSession.h"
#include "kc/auth/MembershipService.h"
#include "kc/billing/Entitlement.h"
#include "kc/billing/SubscriptionGate.h"
#include "kc/billing/SubscriptionService.h"
#include "kc/security/AesGcm.h"

#include <QDateTime>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRandomGenerator>
#include <QTemporaryDir>
#include <QTimeZone>
#include <QtTest>

using namespace kc;
using namespace kc::auth;
using namespace kc::billing;

namespace {

constexpr qint64 kDayMs = 24LL * 3600 * 1000;
constexpr qint64 kHourMs = 3600LL * 1000;

qint64 nowMs()
{
    return QDateTime::currentMSecsSinceEpoch();
}

qint64 isoMs(const char* text)
{
    return QDateTime::fromString(QString::fromUtf8(text), Qt::ISODateWithMs).toMSecsSinceEpoch();
}

QString isoOf(qint64 ms)
{
    return QDateTime::fromMSecsSinceEpoch(ms, QTimeZone::UTC).toString(Qt::ISODateWithMs);
}

QJsonObject parseJson(const char* text)
{
    return QJsonDocument::fromJson(QByteArray(text)).object();
}

/// 与 SubscriptionService.cpp 的 kCacheMagic / cacheXorKey 保持一致。
/// 这是测试用的「写缓存」工具：生产端只写不读外部构造的文件，
/// 但 primeGateFromCache 的单测必须先把缓存摆到磁盘上。
constexpr char kCacheMagic[] = "KC1.";
const QByteArray& cacheKey()
{
    static const QByteArray key = QByteArrayLiteral("KunClient-subscription-cache-obfuscation-key");
    return key;
}

/// 与 AuthSession.cpp 的 kFileMagic / xorKey 保持一致（伪造 login.dat 用）。
const QByteArray& loginKey()
{
    static const QByteArray key = QByteArrayLiteral("KunClient-login-state-obfuscation-key");
    return key;
}

QByteArray xorWith(const QByteArray& data, const QByteArray& key)
{
    QByteArray out = data;
    for (int i = 0; i < out.size(); ++i) {
        out[i] = static_cast<char>(out.at(i) ^ key.at(i % key.size()));
    }
    return out;
}

bool writeEncoded(const QString& path, const QJsonObject& obj, const QByteArray& key,
                  const QByteArray& magic)
{
    QDir().mkpath(QFileInfo(path).absolutePath());
    const QByteArray payload = QJsonDocument(obj).toJson(QJsonDocument::Compact);
    QByteArray content = magic + xorWith(payload, key).toBase64();
    content.append('\n');
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) return false;
    return file.write(content) == content.size();
}

bool writeSubscriptionCache(const QString& dir, const Entitlement& ent)
{
    return writeEncoded(QDir(dir).filePath(QStringLiteral("subscription.dat")),
                        ent.toCacheJson(), cacheKey(), QByteArray(kCacheMagic));
}

bool writeLoginDat(const QString& dir, const QString& token, qint64 expiresAtMs)
{
    QJsonObject o;
    o.insert(QStringLiteral("username"), QStringLiteral("tester"));
    o.insert(QStringLiteral("token"), token);
    o.insert(QStringLiteral("role"), QStringLiteral("user"));
    o.insert(QStringLiteral("signature"), QString());
    o.insert(QStringLiteral("entitlement"), QJsonObject());
    o.insert(QStringLiteral("expiresAtMs"), static_cast<double>(expiresAtMs));
    o.insert(QStringLiteral("savedAtMs"), static_cast<double>(nowMs()));
    return writeEncoded(QDir(dir).filePath(QStringLiteral("login.dat")), o, loginKey(),
                        QByteArray("KC1."));
}

/// 一份「有效订阅」快照：从此刻起 30 天。
Entitlement activeEntitlement(qint64 now, const QString& planCode = QStringLiteral("monthly"))
{
    Entitlement e;
    e.licensed = true;
    e.status = QStringLiteral("active");
    e.planCode = planCode;
    e.planName = QStringLiteral("月度订阅");
    e.periodStartMs = now - kDayMs;
    e.periodEndMs = now + 30 * kDayMs;
    e.daysLeft = 30;
    e.source = QStringLiteral("order");
    e.autoRenew = false;
    e.fetchedAtMs = now;
    e.lastSeenLocalMs = now;
    return e;
}

Entitlement trialEntitlement(qint64 now)
{
    Entitlement e = activeEntitlement(now);
    e.status = QStringLiteral("trialing");
    e.source = QStringLiteral("trial");
    e.periodEndMs = now + 7 * kDayMs;
    e.daysLeft = 7;
    return e;
}

} // namespace

class SubscriptionTests : public QObject
{
    Q_OBJECT

private slots:
    void init();
    void cleanup();

    // ── Entitlement ────────────────────────────────────────────────────────
    void parseFullEntitlement();
    void parseMissingLicensedIsConservative();
    void enforcedRollbackAllows();
    void legacyFieldsAreDisplayOnly();
    void expiryBoundaryAndStatuses();
    void clockRollbackIsConservative();
    void cacheRoundTrip();
    void corruptCacheFallsBack();
    void labels();

    // ── SubscriptionGate ───────────────────────────────────────────────────
    void gateStates();
    void gateNotice();
    void gateStaffAndTrial();
    void gateLoggedOutAlwaysBlocks();

    // ── MembershipService ──────────────────────────────────────────────────
    void membershipForwardsGate();
    void membershipSkipLicenseEnv();

    // ── AuthSession::updateEntitlement ─────────────────────────────────────
    void authSessionUpdateEntitlement();

    // ── SubscriptionService::primeGateFromCache ────────────────────────────
    void primeGateCacheWithoutTokenBlocks();
    void primeGateCacheWithTokenAllows();

    // ── 展示文本 ───────────────────────────────────────────────────────────
    void planAndOrderText();

    // ── API 报文体加密（AesGcm）────────────────────────────────────────────
    void hkdfRfc5869Case1();
    void aesGcmNistVectorAndRoundTrip();
    void aesGcmRejectsTamperAndWrongAad();
};

void SubscriptionTests::init()
{
    // 每个用例从干净的全局状态开始：闸门单例 + AuthSession 单例都可能被上个用例改过。
    SubscriptionGate::instance().clear();
    AuthSession::instance().logout();
    AuthSession::setDirForTest(QString());
    SubscriptionService::setDirForTest(QString());
    qunsetenv("KC_SKIP_LICENSE");
}

void SubscriptionTests::cleanup()
{
    qunsetenv("KC_SKIP_LICENSE");
    SubscriptionGate::instance().clear();
    AuthSession::instance().logout();
    AuthSession::setDirForTest(QString());
    SubscriptionService::setDirForTest(QString());
}

// ─────────────────────────────────────────────────────────────────────────────
//  Entitlement
// ─────────────────────────────────────────────────────────────────────────────

void SubscriptionTests::parseFullEntitlement()
{
    const qint64 serverNow = isoMs("2026-11-09T12:00:00.000Z");
    const qint64 periodStart = isoMs("2026-11-09T00:00:00.000Z");
    const qint64 periodEnd = isoMs("2026-12-09T00:00:00.000Z");
    const qint64 fetchedAt = serverNow + 1234; // 与服务端时间有偏差也要能解析

    const QJsonObject obj = parseJson(R"json({
        "licensed": true,
        "reason": "",
        "serverTime": "2026-11-09T12:00:00.000Z",
        "subscription": {
            "status": "active", "planCode": "monthly", "planName": "月度订阅",
            "periodStart": "2026-11-09T00:00:00.000Z",
            "periodEnd": "2026-12-09T00:00:00.000Z",
            "daysLeft": 30, "source": "order", "autoRenew": false
        },
        "trial": { "enabled": true, "days": 7, "eligible": false, "used": true },
        "isStaff": false,
        "legacy": { "vipExpireAt": "2026-12-09T00:00:00.000Z", "vipLevel": "vip", "vipDaysLeft": 30 }
    })json");

    const Entitlement e = Entitlement::fromJson(obj, fetchedAt);
    QVERIFY(e.licensed);
    QVERIFY(e.reason.isEmpty());
    QCOMPARE(e.status, QStringLiteral("active"));
    QCOMPARE(e.planCode, QStringLiteral("monthly"));
    QCOMPARE(e.planName, QStringLiteral("月度订阅"));
    QCOMPARE(e.periodStartMs, periodStart);
    QCOMPARE(e.periodEndMs, periodEnd);
    QCOMPARE(e.daysLeft, 30);
    QCOMPARE(e.source, QStringLiteral("order"));
    QCOMPARE(e.autoRenew, false);
    QVERIFY(e.trialEnabled);
    QCOMPARE(e.trialDays, 7);
    QVERIFY(!e.trialEligible);
    QVERIFY(e.trialUsed);
    QVERIFY(!e.isStaff);
    QCOMPARE(e.serverNowMs, serverNow);
    QCOMPARE(e.fetchedAtMs, fetchedAt);
    QCOMPARE(e.lastSeenLocalMs, fetchedAt);

    QVERIFY(e.isActive());
    QVERIFY(!e.isTrial());
    QVERIFY(e.activeAt(fetchedAt));
    // 正常时间流逝（本地钟没回拨）→ 有效。
    QVERIFY(e.activeAt(fetchedAt + kHourMs));
    QVERIFY(e.statusLabel().contains(QStringLiteral("订阅")));
    QVERIFY(e.detailLabel().contains(QStringLiteral("月度订阅")));
}

void SubscriptionTests::parseMissingLicensedIsConservative()
{
    // 授权层与服务端「字段缺失按 true」的展示口径不同：没有结论一律不放行。
    QVERIFY(!Entitlement::fromJson(QJsonObject(), nowMs()).licensed);

    // licensed=true 但没有任何 subscription → status=none，不因 licensed 单独放行。
    const Entitlement e = Entitlement::fromJson(parseJson(R"json({
        "licensed": true
    })json"), nowMs());
    QVERIFY(e.licensed);
    QCOMPARE(e.status, QStringLiteral("none"));
    QVERIFY(!e.activeAt(nowMs()));
    QVERIFY(!e.activeAt(e.fetchedAtMs));
}

void SubscriptionTests::enforcedRollbackAllows()
{
    // 服务端紧急回滚（subscription_enforced=0）：licensed=true、可能没有 subscription 块；
    // 客户端必须按已授权放行，否则回滚开关在客户端侧等于没生效。
    const Entitlement e = Entitlement::fromJson(parseJson(R"json({
        "licensed": true, "enforced": false
    })json"), nowMs());
    QVERIFY(e.licensed);
    QVERIFY(!e.enforced);
    QCOMPARE(e.status, QStringLiteral("none"));
    QVERIFY(e.activeAt(nowMs()));
    QCOMPARE(e.statusLabel(), QStringLiteral("订阅校验已关闭"));

    // 缓存往返也必须保留该字段（重启离线后回滚仍生效）。
    const Entitlement cached = Entitlement::fromCacheJson(e.toCacheJson());
    QVERIFY(cached.licensed);
    QVERIFY(!cached.enforced);
    QVERIFY(cached.activeAt(nowMs()));

    // 老服务端没有 enforced 字段 → 按仍在强制订阅处理，保持保守拦截。
    const Entitlement legacy = Entitlement::fromJson(parseJson(R"json({
        "licensed": true
    })json"), nowMs());
    QVERIFY(legacy.enforced);
    QVERIFY(!legacy.activeAt(nowMs()));
}

void SubscriptionTests::legacyFieldsAreDisplayOnly()
{
    const qint64 expire = nowMs() + 20 * kDayMs;
    const QJsonObject obj = parseJson(QStringLiteral(R"json({
        "licensed": true,
        "vipExpireAt": "%1",
        "vipLevel": "vip",
        "vipDaysLeft": 20
    })json").arg(isoOf(expire)).toUtf8());

    const Entitlement e = Entitlement::fromJson(obj, nowMs());
    QVERIFY(e.licensed);
    // 旧字段只补展示：planName / periodEnd 有了，但 status 仍是 none → 放行判断不通过。
    QCOMPARE(e.status, QStringLiteral("none"));
    QCOMPARE(e.planName, QStringLiteral("高级会员"));
    QCOMPARE(e.periodEndMs, expire);
    QCOMPARE(e.daysLeft, 20);
    QCOMPARE(e.source, QStringLiteral("legacy"));
    QVERIFY(!e.activeAt(nowMs()));
    QVERIFY(!e.statusLabel().isEmpty());
}

void SubscriptionTests::expiryBoundaryAndStatuses()
{
    const qint64 now = nowMs();

    Entitlement e = activeEntitlement(now);
    const qint64 end = e.periodEndMs;

    // 72h 宽限：边界前 1ms 仍可用，正好边界判过期（严格小于）。
    QVERIFY(e.activeAt(end + Entitlement::kOfflineGraceMs - 1));
    QVERIFY(!e.activeAt(end + Entitlement::kOfflineGraceMs));
    QVERIFY(!e.activeAt(end + Entitlement::kOfflineGraceMs + 1));

    // 未到期的 trialing 同样放行。
    Entitlement trial = trialEntitlement(now);
    QVERIFY(trial.activeAt(now));
    QVERIFY(trial.isTrial());
    QVERIFY(trial.activeAt(trial.periodEndMs + Entitlement::kOfflineGraceMs - 1));

    // licensed=false：即便时间和状态都好看也不放行。
    Entitlement denied = activeEntitlement(now);
    denied.licensed = false;
    denied.reason = QStringLiteral("账号已被停用");
    QVERIFY(!denied.activeAt(now));

    // 状态不是 active/trialing（expired / none）不放行。
    Entitlement expired = activeEntitlement(now);
    expired.status = QStringLiteral("expired");
    QVERIFY(!expired.activeAt(now));
    Entitlement none = activeEntitlement(now);
    none.status = QStringLiteral("none");
    QVERIFY(!none.activeAt(now));

    // 未知 status 归一化成 none（不能因为「不认识」被误当 active）。
    Entitlement weird = Entitlement::fromJson(parseJson(R"json({
        "licensed": true,
        "subscription": { "status": "PAUSED", "periodEnd": "2099-01-01T00:00:00.000Z" }
    })json"), now);
    QCOMPARE(weird.status, QStringLiteral("none"));
    QVERIFY(!weird.activeAt(now));

    // 作者（isStaff）：服务端给 licensed=true，客户端不再要求 subscription 状态。
    Entitlement staff;
    staff.licensed = true;
    staff.isStaff = true;
    staff.status = QStringLiteral("none");
    QVERIFY(staff.activeAt(now));
    staff.licensed = false;
    QVERIFY(!staff.activeAt(now));

    // 服务端说有效但没给到期时间：本地无法判断，交给服务端（避免 0+72h 被误判过期）。
    Entitlement noEnd = activeEntitlement(now);
    noEnd.periodEndMs = 0;
    QVERIFY(noEnd.activeAt(now));
}

void SubscriptionTests::clockRollbackIsConservative()
{
    const qint64 fetchedAt = nowMs();
    const qint64 end = fetchedAt + 10 * kDayMs;
    const QJsonObject obj = parseJson(QStringLiteral(R"json({
        "licensed": true,
        "serverTime": "%1",
        "subscription": { "status": "active", "planCode": "monthly", "planName": "月度订阅",
                          "periodEnd": "%2", "daysLeft": 10, "source": "order" }
    })json").arg(isoOf(fetchedAt), isoOf(end)).toUtf8());

    const Entitlement e = Entitlement::fromJson(obj, fetchedAt);
    QCOMPARE(e.lastSeenLocalMs, fetchedAt);

    // 正常前进：有效。
    QVERIFY(e.activeAt(fetchedAt + 1000));

    // 回拨 10 分钟（> 5 分钟容差）→ 不可信，activeAt 保守失败。
    const qint64 rolledBack = fetchedAt - 10 * 60 * 1000;
    QVERIFY(!e.activeAt(rolledBack));
    // 但「有效当前时间」不倒退：取 max(now, lastSeen)。
    QCOMPARE(e.effectiveNowMs(rolledBack), fetchedAt);

    // 推进水位：回拨期间也不会把 lastSeen 拉低。
    const Entitlement advanced = e.advancedClock(rolledBack);
    QCOMPARE(advanced.lastSeenLocalMs, fetchedAt);

    // 回拨在容差内（4 分钟）→ 按 lastSeen 判断，仍然有效（不因为小抖动锁死用户）。
    const qint64 smallRollback = fetchedAt - 4 * 60 * 1000;
    QVERIFY(e.activeAt(smallRollback));

    // 前进后水位跟着走。
    const Entitlement later = e.advancedClock(fetchedAt + kHourMs);
    QCOMPARE(later.lastSeenLocalMs, fetchedAt + kHourMs);
    QVERIFY(later.activeAt(fetchedAt + kHourMs));
}

void SubscriptionTests::cacheRoundTrip()
{
    const qint64 now = nowMs();
    Entitlement e = activeEntitlement(now);
    e.serverNowMs = now - 500;
    e.trialEnabled = true;
    e.trialDays = 7;
    e.trialEligible = true;
    e.trialUsed = false;
    e.isStaff = false;

    const QJsonObject cached = e.toCacheJson();
    QVERIFY(!cached.contains(QStringLiteral("token"))); // 缓存里绝不能有凭据
    QVERIFY(!cached.contains(QStringLiteral("password")));

    const Entitlement back = Entitlement::fromCacheJson(cached);
    QCOMPARE(back.licensed, e.licensed);
    QCOMPARE(back.reason, e.reason);
    QCOMPARE(back.status, e.status);
    QCOMPARE(back.planCode, e.planCode);
    QCOMPARE(back.planName, e.planName);
    QCOMPARE(back.periodStartMs, e.periodStartMs);
    QCOMPARE(back.periodEndMs, e.periodEndMs);
    QCOMPARE(back.daysLeft, e.daysLeft);
    QCOMPARE(back.source, e.source);
    QCOMPARE(back.autoRenew, e.autoRenew);
    QCOMPARE(back.trialEnabled, e.trialEnabled);
    QCOMPARE(back.trialEligible, e.trialEligible);
    QCOMPARE(back.trialUsed, e.trialUsed);
    QCOMPARE(back.serverNowMs, e.serverNowMs);
    QCOMPARE(back.fetchedAtMs, e.fetchedAtMs);
    QCOMPARE(back.lastSeenLocalMs, e.lastSeenLocalMs);
    QVERIFY(back.activeAt(now));
}

void SubscriptionTests::corruptCacheFallsBack()
{
    // 空对象：全部保守值，绝不放行。
    const Entitlement empty = Entitlement::fromCacheJson(QJsonObject());
    QVERIFY(!empty.licensed);
    QCOMPARE(empty.status, QStringLiteral("none"));
    QCOMPARE(empty.periodEndMs, 0);
    QVERIFY(!empty.activeAt(nowMs()));
    QVERIFY(!empty.statusLabel().isEmpty());
    QVERIFY(!empty.detailLabel().isEmpty());

    // 字段类型全错：不得崩溃、不得造出可用权益。
    const QJsonObject garbage = parseJson(R"json({
        "licensed": "yes", "status": 42, "periodEndMs": "not-a-time",
        "daysLeft": {}, "trialEligible": []
    })json");
    const Entitlement g = Entitlement::fromCacheJson(garbage);
    QVERIFY(!g.licensed);
    QVERIFY(!g.activeAt(nowMs()));

    // 有 licensed=true 但没状态/到期：仍不放行（避免手改缓存直接解锁）。
    const QJsonObject half = parseJson(R"json({ "licensed": true })json");
    const Entitlement h = Entitlement::fromCacheJson(half);
    QVERIFY(h.licensed);
    QVERIFY(!h.activeAt(nowMs()));
}

void SubscriptionTests::labels()
{
    const qint64 now = nowMs();

    Entitlement active = activeEntitlement(now);
    QCOMPARE(active.statusLabel(), QStringLiteral("订阅中"));
    QVERIFY(active.detailLabel().contains(QStringLiteral("剩余 30 天")));
    QVERIFY(active.detailLabel().contains(QStringLiteral("到期")));

    Entitlement trial = trialEntitlement(now);
    QCOMPARE(trial.statusLabel(), QStringLiteral("试用中"));
    QVERIFY(trial.detailLabel().contains(QStringLiteral("试用")));

    Entitlement expired = activeEntitlement(now);
    expired.licensed = false;
    expired.status = QStringLiteral("expired");
    expired.reason = QStringLiteral("订阅已到期，请续费");
    QCOMPARE(expired.statusLabel(), QStringLiteral("订阅已过期"));
    QCOMPARE(expired.detailLabel(), expired.reason);

    Entitlement unsubscribed;
    QCOMPARE(unsubscribed.statusLabel(), QStringLiteral("未订阅"));
    QVERIFY(!unsubscribed.detailLabel().isEmpty());

    Entitlement staff;
    staff.licensed = true;
    staff.isStaff = true;
    QCOMPARE(staff.statusLabel(), QStringLiteral("作者账号"));
    QVERIFY(staff.detailLabel().contains(QStringLiteral("不受订阅限制")));

    // licensed=true 但没有有效订阅（例如服务端紧急回滚）：标签不能冒充「订阅中」。
    Entitlement licensedOnly;
    licensedOnly.licensed = true;
    licensedOnly.status = QStringLiteral("none");
    QCOMPARE(licensedOnly.statusLabel(), QStringLiteral("已授权"));
}

// ─────────────────────────────────────────────────────────────────────────────
//  SubscriptionGate
// ─────────────────────────────────────────────────────────────────────────────

void SubscriptionTests::gateStates()
{
    SubscriptionGate& gate = SubscriptionGate::instance();
    gate.clear();
    QVERIFY(!gate.isActive());
    QVERIFY(!gate.loggedIn());
    QVERIFY(!gate.snapshot().licensed);

    const Entitlement active = activeEntitlement(nowMs());
    gate.sync(active, /*loggedIn=*/true);
    QVERIFY(gate.loggedIn());
    QVERIFY(gate.isActive());
    QVERIFY(gate.snapshot().licensed);
    QVERIFY(gate.ensure(QStringLiteral("EDL"), QStringLiteral("写入分区")));

    // 快照是拷贝：外部改动不能影响闸门内部状态。
    Entitlement copy = gate.snapshot();
    copy.licensed = false;
    QVERIFY(gate.isActive());

    // 过期（超过 72h 宽限）→ 拒绝。
    Entitlement expired = activeEntitlement(nowMs());
    expired.periodEndMs = nowMs() - Entitlement::kOfflineGraceMs - 1000;
    gate.sync(expired, true);
    QVERIFY(!gate.isActive());
    QVERIFY(!gate.ensure(QStringLiteral("MTK"), QStringLiteral("刷写")));

    // 试用 → 放行。
    gate.sync(trialEntitlement(nowMs()), true);
    QVERIFY(gate.isActive());

    // clear 之后一切归零。
    gate.clear();
    QVERIFY(!gate.isActive());
    QVERIFY(!gate.loggedIn());
    QVERIFY(!gate.ensure(QStringLiteral("x"), QStringLiteral("y")));
}

void SubscriptionTests::gateNotice()
{
    SubscriptionGate& gate = SubscriptionGate::instance();
    gate.clear();
    QVERIFY(!gate.ensure(QStringLiteral("EDL"), QStringLiteral("写入分区")));

    QString module, reason;
    bool loggedOut = false;
    QVERIFY(gate.takeBlockedNotice(&module, &reason, &loggedOut));
    QCOMPARE(module, QStringLiteral("EDL"));
    QVERIFY(!reason.isEmpty());
    QVERIFY(loggedOut); // 未登录

    // 取走一次就没了。
    QVERIFY(!gate.takeBlockedNotice(&module, &reason, &loggedOut));

    // 已登录但未订阅：notice.loggedOut=false，reason 非空。
    Entitlement none;
    none.licensed = true;
    none.status = QStringLiteral("none");
    gate.sync(none, /*loggedIn=*/true);
    QVERIFY(!gate.ensure(QStringLiteral("批量"), QStringLiteral("开始")));
    QVERIFY(gate.takeBlockedNotice(&module, &reason, &loggedOut));
    QCOMPARE(module, QStringLiteral("批量"));
    QVERIFY(!loggedOut);
    QVERIFY(!reason.isEmpty());

    // 权益恢复后，排队中的旧 notice 应当失效（避免「刚订阅成功却弹请订阅」）。
    QVERIFY(!gate.ensure(QStringLiteral("EDL"), QStringLiteral("写入")));
    gate.sync(activeEntitlement(nowMs()), true);
    QVERIFY(!gate.takeBlockedNotice(&module, &reason, &loggedOut));
}

void SubscriptionTests::gateStaffAndTrial()
{
    SubscriptionGate& gate = SubscriptionGate::instance();
    gate.clear();

    Entitlement staff;
    staff.licensed = true;
    staff.isStaff = true;
    staff.status = QStringLiteral("none");
    gate.sync(staff, true);
    QVERIFY(gate.isActive());
    QVERIFY(gate.ensure(QStringLiteral("命令行"), QStringLiteral("执行")));

    // 服务端拒绝的 staff（licensed=false）仍然被拦。
    staff.licensed = false;
    staff.reason = QStringLiteral("工具授权已到期");
    gate.sync(staff, true);
    QVERIFY(!gate.isActive());
    QVERIFY(!gate.ensure(QStringLiteral("命令行"), QStringLiteral("执行")));
    QString module, reason;
    bool loggedOut = false;
    QVERIFY(gate.takeBlockedNotice(&module, &reason, &loggedOut));
    QCOMPARE(reason, QStringLiteral("工具授权已到期"));
}

void SubscriptionTests::gateLoggedOutAlwaysBlocks()
{
    SubscriptionGate& gate = SubscriptionGate::instance();
    gate.clear();

    // 即使缓存里有完美权益，只要没登录就拒绝（防止「缓存有权益但没登录」误放行）。
    const Entitlement active = activeEntitlement(nowMs());
    gate.sync(active, /*loggedIn=*/false);
    QVERIFY(gate.loggedIn() == false);
    QVERIFY(!gate.isActive());
    QVERIFY(!gate.ensure(QStringLiteral("EDL"), QStringLiteral("写入")));

    QString module, reason;
    bool loggedOut = false;
    QVERIFY(gate.takeBlockedNotice(&module, &reason, &loggedOut));
    QVERIFY(loggedOut);
}

// ─────────────────────────────────────────────────────────────────────────────
//  MembershipService
// ─────────────────────────────────────────────────────────────────────────────

void SubscriptionTests::membershipForwardsGate()
{
    SubscriptionGate& gate = SubscriptionGate::instance();

    gate.clear();
    QVERIFY(!MembershipService::ensureAllowed(QStringLiteral("EDL"), QStringLiteral("写入")));
    QVERIFY(!MembershipService::guardAndConsume(QStringLiteral("EDL"), QStringLiteral("写入")));
    QVERIFY(!MembershipService::consume(QStringLiteral("edl.flash")));
    // 每个拒绝都要留下 notice 给 UI 轮询。
    QString module, reason;
    bool loggedOut = false;
    QVERIFY(gate.takeBlockedNotice(&module, &reason, &loggedOut));

    gate.sync(activeEntitlement(nowMs()), true);
    QVERIFY(MembershipService::ensureAllowed(QStringLiteral("EDL"), QStringLiteral("写入")));
    QVERIFY(MembershipService::guardAndConsume(QStringLiteral("EDL"), QStringLiteral("写入")));
    QVERIFY(MembershipService::consume(QStringLiteral("edl.flash")));

    // 既有签名保留：userName 仍为空串，setUser 是空实现但不崩。
    QCOMPARE(MembershipService::userName(), QString());
    MembershipService::setUser(QStringLiteral("u"), QStringLiteral("admin"));
    QCOMPARE(MembershipService::userName(), QString());
}

void SubscriptionTests::membershipSkipLicenseEnv()
{
    SubscriptionGate::instance().clear(); // 闸门未登录、无权益
    QVERIFY(!MembershipService::ensureAllowed(QStringLiteral("EDL"), QStringLiteral("写入")));

    qputenv("KC_SKIP_LICENSE", "1");
    QVERIFY(MembershipService::ensureAllowed(QStringLiteral("EDL"), QStringLiteral("写入")));
    QVERIFY(MembershipService::guardAndConsume(QStringLiteral("EDL"), QStringLiteral("写入")));
    QVERIFY(MembershipService::consume(QStringLiteral("edl.flash")));

    // 只认精确值 "1"：常见笔误不能悄悄放行。
    qputenv("KC_SKIP_LICENSE", "true");
    QVERIFY(!MembershipService::ensureAllowed(QStringLiteral("EDL"), QStringLiteral("写入")));

    qputenv("KC_SKIP_LICENSE", "0");
    QVERIFY(!MembershipService::ensureAllowed(QStringLiteral("EDL"), QStringLiteral("写入")));
}

// ─────────────────────────────────────────────────────────────────────────────
//  AuthSession::updateEntitlement
// ─────────────────────────────────────────────────────────────────────────────

void SubscriptionTests::authSessionUpdateEntitlement()
{
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    AuthSession::setDirForTest(dir.path());
    AuthSession& session = AuthSession::instance();
    session.logout();
    QVERIFY(!session.hasToken());

    const QJsonObject ent = parseJson(R"json({ "licensed": true, "reason": "", "vipLevel": "vip" })json");

    // 没有 token：只更新内存，绝不落盘（saveToDisk 自己会拒绝半截登录态）。
    session.updateEntitlement(ent, /*persist=*/true);
    QCOMPARE(session.entitlement().value(QStringLiteral("licensed")).toBool(), true);
    QVERIFY(!QFile::exists(AuthSession::storagePath()));

    // 有 token（从伪造的 login.dat restore）→ persist=true 会重写 login.dat。
    QVERIFY(writeLoginDat(dir.path(), QStringLiteral("test-token"),
                          nowMs() + 24 * kHourMs));
    // restore() 只读磁盘，不覆盖已有内存 token；上面已 logout，内存为空。
    QVERIFY(session.restore());
    QVERIFY(session.hasToken());
    QCOMPARE(session.currentToken(), QStringLiteral("test-token"));

    const QString loginPath = AuthSession::storagePath();
    QVERIFY(QFile::remove(loginPath));
    QVERIFY(!QFile::exists(loginPath));

    session.updateEntitlement(ent, /*persist=*/true);
    QVERIFY(QFile::exists(loginPath));
    QVERIFY(session.entitlement() == ent);

    // persist=false：只进内存，不落盘。
    QVERIFY(QFile::remove(loginPath));
    const QJsonObject ent2 = parseJson(R"json({ "licensed": false, "reason": "已过期" })json");
    session.updateEntitlement(ent2, /*persist=*/false);
    QVERIFY(session.entitlement() == ent2);
    QVERIFY(!QFile::exists(loginPath));

    // 其它登录态字段不受影响（只改 entitlement）。
    QCOMPARE(session.currentToken(), QStringLiteral("test-token"));
    QCOMPARE(session.username(), QStringLiteral("tester"));
}

// ─────────────────────────────────────────────────────────────────────────────
//  SubscriptionService::primeGateFromCache
// ─────────────────────────────────────────────────────────────────────────────

void SubscriptionTests::primeGateCacheWithoutTokenBlocks()
{
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    SubscriptionService::setDirForTest(dir.path());
    AuthSession::setDirForTest(dir.path());

    // 缓存里是一份完全有效的订阅，但没有 token（没登录 / 刚登出）。
    QVERIFY(writeSubscriptionCache(dir.path(), activeEntitlement(nowMs())));
    AuthSession::instance().logout();
    QVERIFY(!AuthSession::instance().hasToken());

    SubscriptionGate::instance().clear();
    SubscriptionService::primeGateFromCache();

    QVERIFY(!SubscriptionGate::instance().loggedIn());
    QVERIFY(!SubscriptionGate::instance().isActive());
    QVERIFY(!MembershipService::ensureAllowed(QStringLiteral("EDL"), QStringLiteral("写入")));

    QString module, reason;
    bool loggedOut = false;
    QVERIFY(SubscriptionGate::instance().takeBlockedNotice(&module, &reason, &loggedOut));
    QVERIFY(loggedOut);
}

void SubscriptionTests::primeGateCacheWithTokenAllows()
{
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    SubscriptionService::setDirForTest(dir.path());
    AuthSession::setDirForTest(dir.path());

    QVERIFY(writeSubscriptionCache(dir.path(), activeEntitlement(nowMs())));
    // init()/cleanup() 已经 logout 过，内存里没有 token；先落一份 login.dat 再 restore。
    QVERIFY(writeLoginDat(dir.path(), QStringLiteral("test-token"), nowMs() + 24 * kHourMs));
    QVERIFY(AuthSession::instance().restore());
    QVERIFY(AuthSession::instance().hasToken());

    SubscriptionGate::instance().clear();
    SubscriptionService::primeGateFromCache();

    QVERIFY(SubscriptionGate::instance().loggedIn());
    QVERIFY(SubscriptionGate::instance().isActive());
    QVERIFY(MembershipService::ensureAllowed(QStringLiteral("EDL"), QStringLiteral("写入")));

    // 缓存里的到期时间仍被尊重：把缓存换成已过期快照后不再放行。
    Entitlement expired = activeEntitlement(nowMs());
    expired.periodEndMs = nowMs() - Entitlement::kOfflineGraceMs - kDayMs;
    QVERIFY(writeSubscriptionCache(dir.path(), expired));
    SubscriptionService::primeGateFromCache();
    QVERIFY(!SubscriptionGate::instance().isActive());
    QVERIFY(!MembershipService::ensureAllowed(QStringLiteral("EDL"), QStringLiteral("写入")));
}

// ─────────────────────────────────────────────────────────────────────────────
//  展示文本
// ─────────────────────────────────────────────────────────────────────────────

void SubscriptionTests::planAndOrderText()
{
    PlanInfo monthly;
    monthly.code = QStringLiteral("monthly");
    monthly.priceCents = 2800;
    monthly.durationDays = 30;
    QCOMPARE(monthly.priceText(), QStringLiteral("￥28"));
    QVERIFY(monthly.monthlyEquivalentText().isEmpty()); // 月付不显示折算

    PlanInfo yearly;
    yearly.code = QStringLiteral("yearly");
    yearly.priceCents = 12800;
    yearly.durationDays = 365;
    QCOMPARE(yearly.priceText(), QStringLiteral("￥128"));
    QCOMPARE(yearly.monthlyEquivalentText(), QStringLiteral("￥10.67/月"));

    OrderInfo pending;
    pending.status = QStringLiteral("pending");
    pending.amountCents = 2800;
    QCOMPARE(pending.statusLabel(), QStringLiteral("待支付"));
    QCOMPARE(pending.amountText(), QStringLiteral("￥28"));
    QVERIFY(pending.isPending() && !pending.isPaid());

    OrderInfo paid;
    paid.status = QStringLiteral("paid");
    QCOMPARE(paid.statusLabel(), QStringLiteral("已支付"));
    QVERIFY(paid.isPaid());
}

// ─────────────────────────────────────────────────────────────────────────────
//  API 报文体加密（AesGcm）
// ─────────────────────────────────────────────────────────────────────────────

void SubscriptionTests::hkdfRfc5869Case1()
{
    // RFC 5869 A.1：HKDF-SHA256 / IKM 22B / salt 13B / info 10B / L=42
    const QByteArray ikm = QByteArray::fromHex(
        "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b");
    const QByteArray salt = QByteArray::fromHex("000102030405060708090a0b0c");
    const QByteArray info = QByteArray::fromHex("f0f1f2f3f4f5f6f7f8f9");
    const QByteArray okm = kc::crypto::hkdfSha256(ikm, salt, info, 42);
    QCOMPARE(okm.toHex(), QByteArray("3cb25f25faacd57a90434f64d0362f2a"
                                     "2d2d0a90cf1a5a4c5db02d56ecc4c5bf"
                                     "34007208d5b887185865"));
}

void SubscriptionTests::aesGcmNistVectorAndRoundTrip()
{
    const QByteArray key(32, '\0');
    const QByteArray iv(12, '\0');
    QByteArray sealed;
    QString error;

    // NIST AES-256-GCM：零 key / 零 IV / 16 字节零明文 / 无 AAD
    QVERIFY2(kc::crypto::aesGcmEncrypt(key, iv, QByteArray(16, '\0'), QByteArray(),
                                       &sealed, &error),
             qPrintable(error));
    QCOMPARE(sealed.left(16).toHex(), QByteArray("cea7403d4d606b6e074ec5d3baf39d18"));
    QCOMPARE(sealed.right(16).toHex(), QByteArray("d0d1c8a799996bf0265b98b5d48ab919"));

    QByteArray opened;
    QVERIFY2(kc::crypto::aesGcmDecrypt(key, iv, sealed, QByteArray(), &opened, &error),
             qPrintable(error));
    QCOMPARE(opened, QByteArray(16, '\0'));

    // 空明文：tag 仍必须正确（协议允许 POST body 为空信封）
    QVERIFY2(kc::crypto::aesGcmEncrypt(key, iv, QByteArray(), QByteArray(), &sealed, &error),
             qPrintable(error));
    QCOMPARE(sealed.toHex(), QByteArray("530f8afbc74536b9a963b4f1c4cb738b"));

    // 实际协议口径：随机 IV + AAD + 中文/JSON 明文往返
    QByteArray realIv;
    const quint64 hi = QRandomGenerator::system()->generate64();
    realIv.append(reinterpret_cast<const char*>(&hi), sizeof(hi));
    realIv.append(reinterpret_cast<const char*>(&hi), 4);
    const QByteArray plaintext = QStringLiteral("{\"success\":true,\"message\":\"中文\"}")
                                     .toUtf8();
    QVERIFY2(kc::crypto::aesGcmEncrypt(key, realIv, plaintext,
                                       QByteArrayLiteral("KunClient-ENC-v1"),
                                       &sealed, &error),
             qPrintable(error));
    QVERIFY2(kc::crypto::aesGcmDecrypt(key, realIv, sealed,
                                       QByteArrayLiteral("KunClient-ENC-v1"),
                                       &opened, &error),
             qPrintable(error));
    QCOMPARE(opened, plaintext);
}

void SubscriptionTests::aesGcmRejectsTamperAndWrongAad()
{
    const QByteArray key(32, '\x42');
    const QByteArray iv(12, '\x17');
    const QByteArray aad = QByteArrayLiteral("KunClient-ENC-v1");
    const QByteArray plaintext = QByteArrayLiteral("{\"code\":\"KS-TEST\"}");
    QByteArray sealed;
    QString error;
    QVERIFY2(kc::crypto::aesGcmEncrypt(key, iv, plaintext, aad, &sealed, &error),
             qPrintable(error));

    QByteArray tampered = sealed;
    tampered[0] = static_cast<char>(tampered.at(0) ^ 0x01);
    QByteArray opened;
    QVERIFY(!kc::crypto::aesGcmDecrypt(key, iv, tampered, aad, &opened, &error));

    QVERIFY(!kc::crypto::aesGcmDecrypt(key, iv, sealed,
                                       QByteArrayLiteral("KunClient-ENC-v2"),
                                       &opened, &error));
    QVERIFY(!kc::crypto::aesGcmDecrypt(QByteArray(32, '\x43'), iv, sealed, aad,
                                       &opened, &error));
}

QTEST_GUILESS_MAIN(SubscriptionTests)
#include "SubscriptionTests.moc"