#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  EnvReportService —— 环境检测的「采集 + 上报」层（2026-11-02 重写）
//
//  移植自 tests/src/KunClient.App/Services/{EnvInspector,EnvReportService}.cs。
//  与原 C# 版的**根本区别**：C# 是「检测 → 上报 → 本地/服务端封禁」的一条龙，
//  本类只做**前两段**，第三段一行都没有 —— 处置权完全在服务端。
//
//  🔴 红线（MEMORY-server.md「环境检测的误封红线」，2026-10-24 线上实测）：
//     · 「系统代理指向 127.0.0.1」**不等于**抓包。Clash(7897) / v2rayN(10808) / SS
//       这类 VPN 客户端**全都这么干**。线上 7 天里 4 个用户被记 mid、1 个被自动封
//       3 天，全部是 VPN 用户。所以 proxy_intercept 的判据改成
//       「**必须有抓包工具进程同时在跑**」（见 collect() 里的注释）。
//     · 配置类信号（known_tool / proxy_intercept）在服务端单独出现**不计数**，
//       必须配合硬信号才累计。客户端不重复实现这条 —— 但采集侧也不能因为
//       「反正服务端有守卫」就放宽，误报会进流水干扰人工判断。
//     · 封 IP 的代价是整个 NAT 出口（公司 / 学校 / 热点）。
//
//  ── 本类**不做**什么（都是刻意的）────────────────────────────────────────
//     · 不封号、不踢人、不退出程序、不改登录态 —— 一行都没有。
//     · 不因检测失败影响刷机：所有公开方法都吞异常 / 返回 false，绝不抛。
//     · 不落盘任何检测结果（设置页要展示的话由调用方自己接回调缓存）。
//     · 不采集任何**用户内容**：只读进程名 / 注册表代理项 / 证书 Subject。
//       不读文件内容、不读密码、不读浏览记录、不传用户名。
//
//  ── 网络契约（server.js:5516-5586，逐字段对齐）──────────────────────────
//    ① POST /api/v2/client/env/challenge-anon
//       → { success:true, data:{ nonce, puzzle:"a op b" } }   op ∈ + - *
//    ② POST /api/v2/client/env/anonymous
//       body { nonce, payload:"<JSON 字符串>", sig, answer }
//       → { success:true, data:{ accepted, results } }
//    payload ≤ 4000 字符；服务端只读 parsed.build / parsed.signals[].{signal,detail}。
//    🔴 sig 是**真的** HMAC-SHA256 hex（server.js:5570-5575 会 timingSafeEqual），
//       不是「随便填一个」—— 发假 sig 每个用户都记一条 bad_hmac(mid)。
//    🔴 answer 答错 = challenge_fail(**high**)，匿名路径下 high 会**封 IP**。
//       所以算不出答案时宁可不发（服务端对空 answer 不判）。
//
//  ⚠️ 能力边界：客户端侧密钥必然可被提取，它不是安全边界。它挡的是
//     「随手改包 / 伪造上报 / 回放旧包」以及「客户端与服务端版本失配」。
//     专业逆向者会直接把这段 NOP 掉 —— 别拿它去承诺防破解。
// ─────────────────────────────────────────────────────────────────────────────

#include <QJsonObject>
#include <QObject>
#include <QString>
#include <QStringList>

#include <functional>

class QTimer;

namespace kc::net {
class ApiClient;
struct ApiResult;
}

namespace kc::security {

/// 一条环境信号。`key` 必须与服务端 ENV_SIGNAL_LEVEL 的键**逐字一致**，
/// 否则服务端会当未知信号降级成 low（只记录）—— 那等于这条检测白做了。
///
/// 🔴 字段名是 key 不是 signal：`signal` / `signals` / `slots` / `emit` 都是 Qt 的
///    关键字宏，任何先包含 Qt 头的 TU 拿它当标识符就是语法错误
///    （2026-10-24 在 C# 移植时踩过，报错是莫名其妙的 `expected unqualified-id`）。
struct EnvSignal {
    QString key;
    QString detail;

    EnvSignal() = default;
    EnvSignal(QString k, QString d = QString()) : key(std::move(k)), detail(std::move(d)) {}
};

/// 一次上报的结果。**只用于展示**，任何分支都不影响刷机流程。
struct EnvReportResult {
    /// 上报动作本身是否完成（拿到服务端 200）。false 不代表有安全问题，
    /// 只代表「这次没报上去」—— 网络不通 / 服务端没这个接口都是正常情况。
    bool reported = false;
    /// 本次采集到的信号条数（0 = 环境干净，不会发请求）。
    int signalCount = 0;
    /// 服务端明确拒收的原因（accepted=false 时的 reason，如 nonce_invalid）。
    QString reason;
    /// 没上报成功时，给**开发者/设置页**看的中文原因（不弹窗、不打扰用户）。
    QString skipReason;

    bool ok() const { return reported; }
};

/// 环境检测 + 匿名上报。
///
/// ⚠️ 非线程安全：内部持 ApiClient（QNetworkAccessManager 绑定创建它的线程），
///    所以 reportAnonymous() 必须在 **UI 线程**调用。collect() 是纯本地计算，
///    可以丢线程池 —— 但本类不替调用方做这个决定（编排留给上层）。
class EnvReportService : public QObject {
    Q_OBJECT

public:
    explicit EnvReportService(QObject* parent = nullptr);
    ~EnvReportService() override;

    /// 服务端根地址（如 https://kunawa.cn）。空 = 用 kc::ClientConfig::ServerUrl()。
    void setBaseUrl(const QString& base);

    // ── 采集（纯本地，不联网，不抛异常）─────────────────────────────────

    /// 采集当前环境信号。**每一步都吞异常** —— 权限不足 / 注册表读不到 /
    /// 进程枚举被拦，一律降级为「没查到」，绝不让检测把主程序带崩。
    /// 返回的 key 全部在 knownSignals() 白名单里。
    QList<EnvSignal> collect() const;

    /// 与 collect() 完全同一份实现，但**不依赖任何对象状态**（static）。
    ///
    /// 存在的唯一理由：把采集丢到线程池时，worker **绝不能碰 QObject**
    /// （QPointer 跨线程读本身也不是线程安全的）。有了它，worker 里只需要
    /// 调一个纯函数，主对象随时可以在 UI 线程被销毁而不影响正在跑的采集。
    /// collect() 在有测试注入时走注入的 collector，否则就转发到这里。
    static QList<EnvSignal> collectEnvironment();

    /// 客户端认可的信号名白名单（与服务端 ENV_SIGNAL_LEVEL 的键同步）。
    /// 用途：拼错的键在客户端就拦下，不发上去被服务端降级成 low（静默失效）。
    static QStringList knownSignals();

    /// 是否值得上报：只数「服务端分级为 mid/high」的那几条。
    /// low 级信号（vm / debugger…）本类根本不采集，这里再兜一道 —— 采集侧
    /// 将来加字段时不会因为「有一条就发」把噪声送到服务端。
    static bool hasReportableSignal(const QList<EnvSignal>& list);

    // ── 上报（异步，UI 线程）────────────────────────────────────────────

    /// 匿名上报一次（免登录）。**只有命中 mid/high 信号时才会真的发请求**。
    ///
    /// 失败**一律静默**：网络不通、服务端是旧版没有这个接口、限流 429 ——
    /// 都只写进 result.skipReason，不弹窗、不重试、不影响调用方。
    /// 回调在 UI 线程执行，且**恰好调用一次**。
    ///
    /// 等价于 `reportSignals(collect(), done)`。
    void reportAnonymous(std::function<void(const EnvReportResult&)> done);

    /// 用**已经采集好的**信号上报一次（把「采集」与「上报」两段拆开）。
    ///
    /// 为什么需要这个入口：collect() 是**阻塞**的（进程快照 + 注册表 + 证书库枚举），
    /// 而 reportSignals() 必须在 **UI 线程**跑（内部 ApiClient 的 QNAM 有线程亲和性）。
    /// 上层要把这两段分别放到线程池 / 回到 UI 线程时，只有 reportAnonymous() 这一条
    /// 合并入口是做不到的 —— 只能在 worker 上替它挡掉所有异常，或者拿
    /// setCollectorForTest() 这个**单测钩子**去改生产行为（都不该）。
    ///
    /// 语义与 reportAnonymous() 逐条一致：没有值得上报的信号就**不发请求**；
    /// 失败一律静默；回调在 UI 线程**恰好一次**；与 reportAnonymous() 共用同一个
    /// 「上一轮还在飞行中」闸门（复检与手动检测撞车时返回 skipReason）。
    void reportSignals(const QList<EnvSignal>& list,
                       std::function<void(const EnvReportResult&)> done);

    // ── 协议层（公开给单测，也是「逐字段对齐」的唯一出处）──────────────

    /// 拼 payload **原文**。键序固定（服务端拿这串原文验签，不是重新 stringify）。
    /// 🔴 只有 build / signals 两个键：服务端匿名分支只读这两个
    ///    （instanceId 只在登录版 /env/report 里被读，匿名版完全不读 → 不采）。
    static QByteArray buildPayload(const QString& build, const QList<EnvSignal>& list);

    /// sig = hex(HMAC-SHA256(key, nonce + "|" + payload))。
    /// 返回空串表示失败（调用方据此**放弃上报**，绝不发半成品）。
    static QString signPayload(const QString& nonce, const QByteArray& payload);

    /// 解防伪题 "a op b" → "<结果><盐>"。解析失败返回空串
    /// （服务端对空 answer **不判** challenge_fail，这是刻意的容错口径）。
    static QString solvePuzzle(const QString& puzzle);

    /// 当前客户端版本串（payload 的 build 字段，服务端截到 40 字符）。
    static QString buildVersion();

    // ── 测试钩子 ────────────────────────────────────────────────────────

    /// 仅单测：替换采集结果，避免真的去扫进程 / 读注册表。
    void setCollectorForTest(std::function<QList<EnvSignal>()> collector);

private:
    /// ① 取 nonce + puzzle → ② 解答案 → ③ 拼 payload + 签名 → ④ 发送。
    void sendReport(const QList<EnvSignal>& list,
                    std::function<void(const EnvReportResult&)> done);

    /// 确保签名会话可用后再执行 next。**复用有效会话**，不每次都握手。
    ///
    /// 为什么必须复用：服务端 handshake 限流 **30 次/小时/IP**（server.js:759
    /// `makeLimiter(30, 60 * 60 * 1000)`），而握手会话本身有有效期
    /// （server.js:592 `SIG_SESSION_TTL`）。复检每 10 分钟一次 = 6 次/小时，
    /// 若每次都重握，光复检就吃掉五分之一的额度；用户再打开几个云功能页面
    /// （它们各有自己的 ApiClient，也各握一次手）就会把整机打到 429 ——
    /// 那时**所有**云端功能一起失败，而用户看到的只是「网络错误」。
    /// 所以：会话还新鲜（ApiClient::hasFreshSession()，含 5 分钟安全余量）就直接用，
    /// 过期/被服务端判失效才重握。有效期以 ApiClient 记录的真实时刻为准，
    /// 本类不再另记一份（服务端重启后 sid 全部失效，本地记的过期时间推断不到）。
    void withSignatureSession(std::function<void(bool ok)> next);

    kc::net::ApiClient* m_api = nullptr;
    QString m_base;
    std::function<QList<EnvSignal>()> m_collector;   ///< 仅测试用
    bool m_inFlight = false;                          ///< 防重复上报（复检 + 手动可撞车）
};

} // namespace kc::security
