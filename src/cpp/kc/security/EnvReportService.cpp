#include "kc/security/EnvReportService.h"

#include "kc/config/ClientConfig.h"
#include "kc/net/ApiClient.h"
#include "kc/security/Sha256.h"
#include "kc/version.h"

#include <QDateTime>
#include <QDir>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRandomGenerator>
#include <QTimer>

#include <algorithm>
#include <functional>
#include <utility>

#ifdef Q_OS_WIN
#  include <windows.h>
// 证书库：中间人根证书检测要读 Root 存储（只读 Subject/Issuer，不碰私钥）。
#  include <wincrypt.h>
// 进程枚举（抓包工具检测）：Toolhelp32 快照。与 PlatformToolsManager 同口径。
#  include <tlhelp32.h>
#endif

namespace kc::security {

namespace {

// ═══════════════════════════════════════════════════════════════════════════
//  与服务端逐字一致的常量（server.js:2437-2451）
//
//  🔴 这两组值**必须**与服务端保持一致，改服务端必须同步改这里：
//     不一致的后果不是「报错」，而是：
//       · 种子不一致 → 全体用户 bad_hmac(mid) → 熔断兜住不封号，但功能全废
//       · 盐不一致   → 全体用户 challenge_fail(**high**) → 熔断兜住，功能全废
//     服务端两处都有熔断（envBreakerTripped），所以不会造成批量封号事故，
//     但「环境检测」会静默失效 —— 比崩溃更难发现。
//
//  为什么拆成乱序片段 + 索引表（而不是直接写整串）：服务端注释写的是
//  「2027 轮换」，客户端侧同样按片段存放 —— 让「照着数组从上往下抄」
//  这种最低成本的提取方式失效。⚠️ 这不是加密：它挡不住会读代码的人，
//  真正的价值只是抬高门槛 + 让字符串扫描工具少命中一条。
// ═══════════════════════════════════════════════════════════════════════════

/// HMAC 密钥的种子片段 / 拼合顺序（server.js:2437-2438 的 ENV_REPORT_SEED_*）。
constexpr const char* kSeedStore[] = { "t-En", "ort-", "KunC", "-Sig", "lien", "2027", "nKey", "vRep" };
constexpr int kSeedOrder[] = { 2, 4, 0, 7, 1, 5, 3, 6 };

/// 防伪题答案盐值的片段 / 拼合顺序（server.js:2449-2450 的 ENV_PUZZLE_SALT_*）。
constexpr const char* kSaltStore[] = { "-En", "reh", "Kun", "-Fi", "v20", "ose", "27" };
constexpr int kSaltOrder[] = { 2, 3, 1, 5, 0, 4, 6 };

/// 按索引表把片段拼成整串。**按 kOrder 的顺序取，不是数组存放顺序** ——
/// 写成「把 Store 直接 join」会拼出乱码，症状同上（全员签名失败）。
QByteArray joinByOrder(const char* const* store, const int* order, int count)
{
    QByteArray out;
    for (int i = 0; i < count; ++i) out += QByteArray(store[order[i]]);
    return out;
}

/// 上报签名密钥 = SHA-256(种子串)。**惰性 + 缓存**：每次上报都重算一次没必要。
QByteArray reportKey()
{
    static const QByteArray key = kc::crypto::sha256(
        joinByOrder(kSeedStore, kSeedOrder, int(std::size(kSeedOrder))));
    return key;
}

/// 防伪题答案盐值（运行期拼出，不以完整字面量出现）。
QString puzzleSalt()
{
    static const QString salt = QString::fromLatin1(
        joinByOrder(kSaltStore, kSaltOrder, int(std::size(kSaltOrder))));
    return salt;
}

// ═══════════════════════════════════════════════════════════════════════════
//  采集名单
//
//  🔴 名单纪律（每一条都关系到会不会误封用户）：
//    1. 只放**具体进程名**，一律小写、整名比较（不做子串匹配）。
//       子串匹配的教训是现成的：C# 版曾用 `ida` 命中 **AIDA64**
//       （刷机用户常装的硬件检测工具）、`stream` 命中直播软件。
//       这些在 LOW 级只是噪声，但 known_tool 现在是 MID —— 误报会进流水，
//       干扰人工复核，也会被服务端的「组合判据」当成一条证据。
//    2. **抓包类绝不与逆向类重叠**：同一个进程若两边都在，一次采集会同时
//       报 known_tool 与 intercept_tool 两条，服务端按种类去重会少算一类
//       （mitmComboHit 用 COUNT(DISTINCT signal)），把「两个不同证据」
//       变成「一条证据算两次」，反而让判据失真。
//    3. 宁缺毋滥：不确定的一律不加。漏采的代价是「这次没留痕」，
//       误采的代价是「正常用户被记一笔」—— 两者不对称。
// ═══════════════════════════════════════════════════════════════════════════

/// 抓包 / 中间人工具进程名（→ intercept_tool）。
///
/// 这份名单是 proxy_intercept 的**前置条件**：只有命中这里的进程在跑，
/// 才允许报「系统代理指向本机」（见 collect() 里 proxy_intercept 那段）。
/// 所以名单本身要**宽**一点（漏一个 = 漏一次抓包），但每个都必须是
/// 抓包工具自己的进程名，不能是通用词。
constexpr const char* kInterceptTools[] = {
    // HTTPS 抓包三巨头
    "fiddler.exe", "fiddlereverywhere.exe", "charles.exe", "charlesproxy.exe",
    "wireshark.exe", "tshark.exe", "dumpcap.exe",
    // 命令行 / 自建代理
    "mitmproxy.exe", "mitmdump.exe", "mitmweb.exe",
    "proxifier.exe", "proxyman.exe", "reqable.exe", "whistle.exe", "anyproxy.exe",
    // 安全测试
    "burpsuite.exe", "burp.exe", "tcpdump.exe", "ettercap.exe", "bettercap.exe",
    // Windows 抓包 / 嗅探
    "netmon.exe", "microsoftnetworkmonitor.exe", "httpdebugger.exe",
    "smartsniff.exe", "networkminer.exe", "packetmon.exe", "netsniffer.exe",
    "sniffpass.exe", "justniffer.exe", "intercepter-ng.exe",
};

/// 逆向 / 内存 / PE 分析工具进程名（→ known_tool，MID 但服务端单条不计数）。
///
/// 按 Lead 的口径**刻意收窄**：只留「确定是逆向工具、且刷机用户不会无故常开」
/// 的那几个。x64dbg / IDA / Frida / Process Hacker / Cheat Engine 是主力，
/// 其余（PE 浏览器、反编译器）在刷机场景里几乎不会出现，留着只会增加误报面。
constexpr const char* kKnownTools[] = {
    "x64dbg.exe", "x32dbg.exe", "x96dbg.exe",
    "ida.exe", "ida64.exe", "idaq.exe", "idaq64.exe", "idag.exe", "idag64.exe",
    "frida.exe", "frida-server.exe", "frida-helper.exe",
    "cheatengine.exe", "cheatengine-x86_64.exe", "cheatengine-i386.exe",
    "processhacker.exe", "systeminformer.exe",
};

/// 中间人根证书的特征词（小写，匹配证书 Subject / Issuer）。
///
/// 🔴 这是整套中间人判据里**最硬**的一条：要解 HTTPS，必须把工具的 CA 装进
///    系统信任库，否则只会得到一串证书错误。装了 = 这台机器上有人主动接受了
///    「让某个程序冒充任意网站」。所以它不需要配合别的信号（服务端 combo 会算一类）。
///
/// ⚠️ 只读 Subject / Issuer 做子串匹配，**不读私钥、不做任何写入**。
///    `do_not_trust` / `do not trust` 是 mitmproxy 自签证书的固定标记。
constexpr const char* kMitmCaMarkers[] = {
    "mitmproxy", "charles", "fiddler", "do_not_trust", "do not trust",
    "portswigger", "burp", "httptoolkit", "http toolkit", "anyproxy",
    "whistle", "reqable", "proxyman", "opensslproxy", "caido",
};

/// 中间人工具常用的监听端口。**只用于 detail 文案，不单独作为命中条件** ——
/// 8080 / 3128 同时也是公司代理的默认端口，单看端口必然误伤。
constexpr int kMitmPorts[] = { 8888, 8889, 8080, 8081, 9090, 3128, 8000, 1080, 9000, 888, 7777 };

/// 进程名快照（小写，仅 basename）。失败返回空表 —— 调用方按「没查到」处理。
///
/// 为什么用 Toolhelp 而不是 WMI：WMI 在部分机器上会抛（C# 版注释里明确记过），
/// 而且要起 COM；Toolhelp 是 kernel32 的一条快照，快、无依赖、失败也只是返回
/// INVALID_HANDLE_VALUE。
///
/// 🔴 这里只拿**名字**，不拿路径、不拿命令行：判据只需要「这个进程在不在」，
///    拿路径属于扩大采集面（路径里可能带用户名）。
QStringList runningProcessNames()
{
    QStringList names;
#ifdef Q_OS_WIN
    const HANDLE snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
    if (snap == INVALID_HANDLE_VALUE) return names;
    PROCESSENTRY32W pe;
    pe.dwSize = sizeof(pe);
    if (Process32FirstW(snap, &pe)) {
        do {
            const QString name = QString::fromWCharArray(pe.szExeFile).toLower();
            if (!name.isEmpty()) names.append(name);
        } while (Process32NextW(snap, &pe));
    }
    CloseHandle(snap);
#endif
    return names;
}

/// 名单里有没有进程在跑。返回命中的那个进程名（用于 detail），没有返回空串。
///
/// **整名比较**（不是 contains）：见名单上方的名单纪律第 1 条。
QString matchProcess(const QStringList& running, const char* const* list, int count)
{
    for (int i = 0; i < count; ++i) {
        const QString needle = QString::fromLatin1(list[i]);
        if (running.contains(needle)) return needle;
    }
    return QString();
}

#ifdef Q_OS_WIN

/// 读注册表里的系统代理设置（WinINET，即 IE / Chrome / 大多数 .NET 程序走的那份）。
/// 返回 false = 没开代理 / 读不到。输出 enabled / server 原串。
bool readProxySetting(bool* enabled, QString* server)
{
    HKEY key = nullptr;
    if (RegOpenKeyExW(HKEY_CURRENT_USER,
                      L"Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings",
                      0, KEY_QUERY_VALUE, &key) != ERROR_SUCCESS)
        return false;

    bool ok = false;
    DWORD enable = 0;
    DWORD size = sizeof(enable);
    DWORD type = 0;
    if (RegQueryValueExW(key, L"ProxyEnable", nullptr, &type,
                         reinterpret_cast<LPBYTE>(&enable), &size) == ERROR_SUCCESS
        && type == REG_DWORD) {
        *enabled = (enable != 0);

        wchar_t buf[2048] = { 0 };
        DWORD bytes = sizeof(buf) - sizeof(wchar_t);
        DWORD sType = 0;
        if (RegQueryValueExW(key, L"ProxyServer", nullptr, &sType,
                             reinterpret_cast<LPBYTE>(buf), &bytes) == ERROR_SUCCESS
            && (sType == REG_SZ || sType == REG_EXPAND_SZ)) {
            *server = QString::fromWCharArray(buf).trimmed();
        }
        ok = true;
    }
    RegCloseKey(key);
    return ok;
}

/// 枚举 Root 证书存储（CurrentUser + LocalMachine），匹配中间人 CA 特征词。
///
/// 🔴 只读 Subject / Issuer，不读私钥、不写任何东西。
///    LocalMachine 读不到是常态（普通用户权限），catch 掉当「没查到」。
bool mitmRootCaHit(QString* detail)
{
    const LPCWSTR stores[] = { L"ROOT", L"ROOT" };
    const DWORD locs[] = { CERT_SYSTEM_STORE_CURRENT_USER, CERT_SYSTEM_STORE_LOCAL_MACHINE };

    for (int i = 0; i < 2; ++i) {
        const HCERTSTORE store = CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W, 0, 0,
            locs[i] | CERT_STORE_READONLY_FLAG | CERT_STORE_OPEN_EXISTING_FLAG, stores[i]);
        if (!store) continue;   // 权限不足 / 存储不存在 —— 跳过，不是错误

        PCCERT_CONTEXT ctx = nullptr;
        while ((ctx = CertEnumCertificatesInStore(store, ctx)) != nullptr) {
            // 取 Subject + Issuer 的名字串（CERT_NAME_SIMPLE_DISPLAY_TYPE 是
            // 「人类可读的简短名」，比整段 RDN 串更适合做子串匹配）。
            const DWORD subjectLen = CertGetNameStringW(ctx, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0,
                                                        nullptr, nullptr, 0);
            const DWORD issuerLen = CertGetNameStringW(ctx, CERT_NAME_SIMPLE_DISPLAY_TYPE,
                                                       CERT_NAME_ISSUER_FLAG, nullptr, nullptr, 0);
            QString subject;
            if (subjectLen > 1) {
                QVarLengthArray<wchar_t, 512> buf(static_cast<qsizetype>(subjectLen));
                if (CertGetNameStringW(ctx, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, nullptr,
                                       buf.data(), subjectLen) > 1)
                    subject = QString::fromWCharArray(buf.data());
            }
            QString issuer;
            if (issuerLen > 1) {
                QVarLengthArray<wchar_t, 512> buf(static_cast<qsizetype>(issuerLen));
                if (CertGetNameStringW(ctx, CERT_NAME_SIMPLE_DISPLAY_TYPE, CERT_NAME_ISSUER_FLAG,
                                       nullptr, buf.data(), issuerLen) > 1)
                    issuer = QString::fromWCharArray(buf.data());
            }

            const QString text = (subject + QLatin1Char(' ') + issuer).toLower();
            for (const char* marker : kMitmCaMarkers) {
                if (!text.contains(QString::fromLatin1(marker))) continue;
                // 截断：服务端 detail 会截到 200，这里先收到 80 左右，
                // 免得把一长串 RDN 塞进 payload（payload 总量还有 4000 上限）。
                QString shown = subject.trimmed();
                if (shown.isEmpty()) shown = issuer.trimmed();
                if (shown.size() > 80) shown = shown.left(80);
                *detail = QString::fromUtf8("信任库存在中间人根证书（%1）: %2")
                              .arg(QString::fromLatin1(marker), shown);
                CertFreeCertificateContext(ctx);
                CertCloseStore(store, 0);
                return true;
            }
        }
        CertCloseStore(store, 0);
    }
    return false;
}

#endif // Q_OS_WIN

/// 从代理串里取 (host, port)。支持 "127.0.0.1:8888" 与
/// "http=127.0.0.1:8888;https=127.0.0.1:8888" 两种形态。
/// 返回 false = 这一段的形态认不出来（跳过）。
bool parseProxyEndpoint(const QString& raw, QString* host, int* port)
{
    QString seg = raw.trimmed();
    if (seg.isEmpty()) return false;
    const int eq = seg.indexOf(QLatin1Char('='));   // 丢掉 "http=" 这类协议前缀
    if (eq >= 0) seg = seg.mid(eq + 1).trimmed();
    if (seg.isEmpty()) return false;
    const int slashes = seg.indexOf(QStringLiteral("//"));   // 去 "http://"
    if (slashes >= 0) seg = seg.mid(slashes + 2);

    // ⚠️ LastIndexOf：IPv6 字面量（[::1]:8888）里也带冒号。
    const int colon = seg.lastIndexOf(QLatin1Char(':'));
    *host = (colon > 0 ? seg.left(colon) : seg).trimmed().remove(QLatin1Char('['))
                                                      .remove(QLatin1Char(']'))
                                                      .toLower();
    bool okPort = false;
    *port = colon > 0 ? seg.mid(colon + 1).toInt(&okPort) : 0;
    if (!okPort) *port = 0;
    return !host->isEmpty();
}

} // namespace

// ═══════════════════════════════════════════════════════════════════════════
//  构造 / 配置
// ═══════════════════════════════════════════════════════════════════════════

EnvReportService::EnvReportService(QObject* parent) : QObject(parent)
{
    // 🔴 构造**不联网**：ApiClient 只是 QNetworkAccessManager 的壳，
    //    真正发请求要等 reportAnonymous()。项目红线：构造函数里不发网络请求。
    m_api = new kc::net::ApiClient(this);
    m_api->setBaseUrl(kc::ClientConfig::ServerUrl());
}

EnvReportService::~EnvReportService() = default;

void EnvReportService::setBaseUrl(const QString& base)
{
    m_base = base;
    if (m_api) m_api->setBaseUrl(base.isEmpty() ? kc::ClientConfig::ServerUrl() : base);
}

void EnvReportService::setCollectorForTest(std::function<QList<EnvSignal>()> collector)
{
    m_collector = std::move(collector);
}

// ═══════════════════════════════════════════════════════════════════════════
//  采集
// ═══════════════════════════════════════════════════════════════════════════

QList<EnvSignal> EnvReportService::collect() const
{
    if (m_collector) return m_collector();
    return collectEnvironment();
}

QList<EnvSignal> EnvReportService::collectEnvironment()
{
    QList<EnvSignal> list;

    // 进程快照只取一次，两个名单共用 —— 省一次遍历（C# 版曾取三次）。
    const QStringList running = runningProcessNames();

    // ── MID：抓包 / 中间人工具进程 ─────────────────────────────────────
    const QString interceptHit = matchProcess(
        running, kInterceptTools, int(std::size(kInterceptTools)));
    if (!interceptHit.isEmpty()) {
        list.append(EnvSignal(QStringLiteral("intercept_tool"),
                              QString::fromUtf8("抓包/中间人工具进程: ") + interceptHit));
    }

    // ── MID：系统代理被指向本机 ────────────────────────────────────────
    //
    // 🔴🔴 这是整个文件最重要的一段，改动前务必读完 MEMORY-server.md 的红线。
    //
    //    「系统代理指向 127.0.0.1」**不等于抓包**。Clash Verge(7897) / v2rayN(10808)
    //    / Shadowsocks 这类**正常 VPN 客户端全部**这么干 —— 它们就是在本机起一个
    //    代理端口，然后把系统代理指过去。2026-10-24 线上实测：7 天内 4 个用户被记
    //    mid、其中 1 个被自动封 3 天，**全部是开 VPN 的普通用户**。
    //
    //    所以判据改成：**必须同时有抓包工具进程在跑**才报这一条。
    //    只改代理不跑工具的场景，交给 root_ca_injected 兜住（要解 HTTPS 必须有 CA）。
    //
    //    另一个独立判据「端口落在中间人常用端口」也**刻意不用**：8080 / 3128 同时
    //    是公司 / 学校 HTTP 代理的默认端口，单看端口会误伤一整片办公网用户。
    //    端口只进 detail 文案，供人工复核参考。
#ifdef Q_OS_WIN
    bool proxyEnabled = false;
    QString proxyServer;
    if (readProxySetting(&proxyEnabled, &proxyServer) && proxyEnabled && !proxyServer.isEmpty()) {
        // ⚠️ 前置条件：必须有抓包工具进程。没有 → 直接不报（VPN 用户在这里被救下）。
        if (!interceptHit.isEmpty()) {
            // 逐段解析，只为了拿到 detail 里的具体端点；命中与否只看「指向本机」。
            for (const QString& part : proxyServer.split(QLatin1Char(';'))) {
                QString host;
                int port = 0;
                if (!parseProxyEndpoint(part, &host, &port)) continue;
                const bool loopback = (host == QLatin1String("127.0.0.1")
                                       || host == QLatin1String("localhost")
                                       || host == QLatin1String("::1")
                                       || host == QLatin1String("0.0.0.0"));
                if (!loopback) continue;

                QString detail = QString::fromUtf8("系统代理指向本机（%1），且抓包工具 %2 正在运行")
                                     .arg(part.trimmed(), interceptHit);
                // 端口只作为「人工复核线索」写进 detail，不参与命中判定。
                if (port > 0) {
                    const bool mitmPort = std::any_of(
                        std::begin(kMitmPorts), std::end(kMitmPorts),
                        [port](int p) { return p == port; });
                    if (mitmPort)
                        detail += QString::fromUtf8("（端口也是中间人常用端口）");
                }
                list.append(EnvSignal(QStringLiteral("proxy_intercept"), detail));
                break;   // 一条就够，不按端点条数重复报
            }
        }
    }
#endif

    // ── MID：信任库里的中间人根证书 ────────────────────────────────────
    // 不需要配合别的信号：装了中间人 CA 本身就是「主动接受被冒充」的证据。
#ifdef Q_OS_WIN
    {
        QString caDetail;
        if (mitmRootCaHit(&caDetail))
            list.append(EnvSignal(QStringLiteral("root_ca_injected"), caDetail));
    }
#endif

    // ── MID：逆向 / 内存分析工具进程 ───────────────────────────────────
    // 服务端有 MID_NEEDS_COMPANY 守卫：这条单独出现**不计数**，只记流水。
    // 所以它误报的代价是「多一条流水」，不是「直接封号」；但名单仍按
    // Lead 的口径收到最小（只留确定是逆向工具的那几个）。
    const QString knownHit = matchProcess(running, kKnownTools, int(std::size(kKnownTools)));
    if (!knownHit.isEmpty()) {
        list.append(EnvSignal(QStringLiteral("known_tool"),
                              QString::fromUtf8("进程: ") + knownHit));
    }

    return list;
}

QStringList EnvReportService::knownSignals()
{
    // 与服务端 ENV_SIGNAL_LEVEL（server.js:1673-1704）的键同步。
    // 本类只产生下面这四个；其余键列出来是为了「白名单 = 服务端全集」，
    // 将来加采集项时能一眼看出有没有拼错。
    return {
        // 本类会产生
        QStringLiteral("intercept_tool"),
        QStringLiteral("proxy_intercept"),
        QStringLiteral("root_ca_injected"),
        QStringLiteral("known_tool"),
        // 服务端定义、本类**刻意不产生**（见头文件 / 报告的「主动没做」清单）
        QStringLiteral("integrity_fail"),
        QStringLiteral("inline_hook"),
        QStringLiteral("injected_module"),
        QStringLiteral("debug_bypassed"),
        QStringLiteral("debugger"),
        QStringLiteral("vm"),
        QStringLiteral("suspicious_module"),
        QStringLiteral("remote_session"),
        QStringLiteral("multi_instance"),
        QStringLiteral("challenge_fail"),
        QStringLiteral("nonce_invalid"),
        QStringLiteral("bad_hmac"),
    };
}

bool EnvReportService::hasReportableSignal(const QList<EnvSignal>& list)
{
    // 只数 mid/high 的那几条。low 级（vm / debugger / suspicious_module /
    // remote_session）本类不采集；这里再兜一道，是为了将来有人加采集项时
    // 不会因为「有一条就发」把噪声送到服务端（匿名通道限流 10 次/10 分钟/IP）。
    static const QStringList reportable = {
        QStringLiteral("intercept_tool"),
        QStringLiteral("proxy_intercept"),
        QStringLiteral("root_ca_injected"),
        QStringLiteral("known_tool"),
        QStringLiteral("integrity_fail"),
        QStringLiteral("inline_hook"),
        QStringLiteral("injected_module"),
        QStringLiteral("debug_bypassed"),
    };
    for (const EnvSignal& s : list) {
        if (reportable.contains(s.key)) return true;
    }
    return false;
}

// ═══════════════════════════════════════════════════════════════════════════
//  协议层
// ═══════════════════════════════════════════════════════════════════════════

QString EnvReportService::buildVersion()
{
    return QString::fromLatin1(kc::kVersionString);
}

QByteArray EnvReportService::buildPayload(const QString& build, const QList<EnvSignal>& list)
{
    // 手工拼串而**不是** QJsonDocument::toJson —— 因为服务端拿这串**原文**验签
    // （server.js:5444 `envSign(nonce, payload)`，不是重新 stringify 再验）。
    // 让键序 / 空格 / 转义完全由这里定死，是消除「全体签名失败」这类系统性
    // 失配最省事的办法（服务端那段长注释说的就是这个）。
    //
    // 键序固定：build → signals；signal 项内固定：signal → detail。
    // 服务端只读 parsed.build 与 parsed.signals[].{signal,detail}，别的一律不加。
    auto escape = [](const QString& s) -> QString {
        QString out = s;
        out.replace(QLatin1Char('\\'), QStringLiteral("\\\\"));
        out.replace(QLatin1Char('"'), QStringLiteral("\\\""));
        out.replace(QLatin1Char('\r'), QString());
        out.replace(QLatin1Char('\n'), QStringLiteral(" "));
        out.replace(QLatin1Char('\t'), QStringLiteral(" "));
        return out;
    };

    QString json = QStringLiteral("{\"build\":\"") + escape(build) + QStringLiteral("\",\"signals\":[");
    for (int i = 0; i < list.size(); ++i) {
        if (i > 0) json += QLatin1Char(',');
        json += QStringLiteral("{\"signal\":\"") + escape(list[i].key)
                + QStringLiteral("\",\"detail\":\"") + escape(list[i].detail)
                + QStringLiteral("\"}");
    }
    json += QStringLiteral("]}");
    return json.toUtf8();
}

QString EnvReportService::signPayload(const QString& nonce, const QByteArray& payload)
{
    // sig = hex(HMAC-SHA256(key, nonce + "|" + payload))  —— server.js:2443-2445。
    // 🔴 分隔符是 '|'，两边都要逐字一致；少一个字符就是全员 bad_hmac。
    const QByteArray key = reportKey();
    if (key.size() != 32) return QString();   // 摘要没算出来 → 放弃上报（见下）

    const QByteArray mac = kc::crypto::hmacSha256(key, nonce.toUtf8() + '|' + payload);
    if (mac.size() != 32) return QString();

    const QString hex = QString::fromLatin1(mac.toHex());
    // 🔴 自检：服务端用 /^[0-9a-f]{64}$/ 先验格式，不合格式直接判 bad_hmac。
    //    这里主动挡一道 —— **绝不把半成品 sig 发出去**，宁可不报。
    if (hex.size() != 64) return QString();
    return hex;
}

QString EnvReportService::solvePuzzle(const QString& puzzle)
{
    // puzzle 形如 "a op b"，op ∈ + - *（server.js:5527-5532）。
    const QStringList parts = puzzle.trimmed().split(QLatin1Char(' '), Qt::SkipEmptyParts);
    if (parts.size() != 3) return QString();

    bool okA = false;
    bool okB = false;
    const qint64 a = parts[0].toLongLong(&okA);
    const qint64 b = parts[2].toLongLong(&okB);
    if (!okA || !okB) return QString();

    const QString op = parts[1];
    qint64 r = 0;
    if (op == QLatin1String("+")) {
        r = a + b;
    } else if (op == QLatin1String("-")) {
        r = a - b;
    } else if (op == QLatin1String("*")) {
        r = a * b;
    } else {
        return QString();   // 认不出的运算符 → 空答案（服务端不判）
    }

    // 🔴 数字转字符串的口径必须与 JS 的 `String(r) + SALT` 完全一致，否则
    //    答案对不上 → challenge_fail(**high**) → 匿名路径下会封 IP。三个坑：
    //    ① **负数**：a,b ∈ [2,999]，所以 `-` 能减出负数。JS 是 "-997"，
    //       QString::number 也是 "-997"（都带负号、都不带前导零）—— 一致。
    //    ② **前导零**：JS 的 Number→String 永远不补零（"0" 不是 "00"）；
    //       QString::number 同样不补。所以**绝不能**自己 pad 成定长。
    //    ③ **溢出**：`*` 最大 999×999=998001，qint64 远远够；JS 侧是 double，
    //       在这个量级上也是精确整数 —— 两边一致。
    return QString::number(r) + puzzleSalt();
}

// ═══════════════════════════════════════════════════════════════════════════
//  上报
// ═══════════════════════════════════════════════════════════════════════════

void EnvReportService::reportAnonymous(std::function<void(const EnvReportResult&)> done)
{
    // 采集与上报拆成两段（见头文件 reportSignals 的说明）：这里只负责「采集」，
    // 后面全部走同一个入口，保证两条路径的语义**逐条一致**。
    QList<EnvSignal> list;
    try {
        list = collect();
    } catch (...) {
        // collect() 内部已经逐段吞异常了，这里是最后一道保险：
        // 环境检测是附加功能，任何异常都不许冒到调用方。
        EnvReportResult pre;
        pre.skipReason = QString::fromUtf8("环境采集失败");
        if (done) done(pre);
        return;
    }
    reportSignals(list, std::move(done));
}

void EnvReportService::reportSignals(const QList<EnvSignal>& list,
                                     std::function<void(const EnvReportResult&)> done)
{
    // 🔴 m_inFlight 的置位 / 清除**必须都在 UI 线程**：上层是先在线程池里跑
    //    collect()、再回 UI 线程调本方法，所以这个函数本身就是 UI 线程的边界。
    //    若有人把本方法也丢到 worker 上，标志位会与 UI 线程的复检定时器竞态
    //    （表现为「复检偶尔被永久卡住，所有后续上报都返回『上一次检测还没结束』」）。
    EnvReportResult pre;
    if (m_inFlight) {
        pre.skipReason = QString::fromUtf8("上一次检测还没结束");
        if (done) done(pre);
        return;
    }

    // 没有值得报的信号 → **不发请求**。
    // 匿名通道限流 10 次/10 分钟/IP，为「环境干净」这件事占一次额度没有意义。
    pre.signalCount = int(list.size());

    if (list.isEmpty()) {
        pre.skipReason = QString::fromUtf8("环境正常，无需上报");
        if (done) done(pre);
        return;
    }
    if (!hasReportableSignal(list)) {
        pre.skipReason = QString::fromUtf8("只有弱信号，按约定不上报");
        if (done) done(pre);
        return;
    }

    m_inFlight = true;
    sendReport(list, std::move(done));
}

void EnvReportService::sendReport(const QList<EnvSignal>& list,
                                  std::function<void(const EnvReportResult&)> done)
{
    const int signalCount = int(list.size());

    // ── 超时闸门（Lead 的硬要求：单次运行必须有超时，别在后台挂着）────────
    // 为什么不能只靠 QNAM 自己的超时：Qt 6 的 QNetworkRequest::transferTimeout
    // 默认是 -1 = **不限**，连接挂住就会一直挂着。这里给「取题 + 上报」两段
    // 一共 20 秒，超时就把这次当成「没成功」收掉，不重试、不弹窗。
    // 父对象是本对象：本对象先析构时定时器随之销毁。
    auto* deadline = new QTimer(this);
    deadline->setSingleShot(true);

    // 结束闸门：三条路径（超时 / 任一步失败 / 成功）都会调它，但**只有第一个生效**。
    //   · 防止「超时已经收尾、网络回调才回来」导致调用方收到两次结果；
    //   · 顺便把定时器停掉，否则一次成功的上报会在 20 秒后白发一次 timeout。
    // 用 shared_ptr 持有状态：lambda 会随 ApiClient 的 connect 存续到回调之后，
    // 裸捕获局部变量会悬垂。
    struct Gate {
        bool done = false;
        QTimer* timer = nullptr;
    };
    auto gate = std::make_shared<Gate>();
    gate->timer = deadline;

    auto finish = std::make_shared<std::function<void(const EnvReportResult&)>>(
        [this, gate, done = std::move(done)](const EnvReportResult& r) {
            if (gate->done) return;   // 已经收尾过了（超时 vs 网络回调撞车）
            gate->done = true;
            if (gate->timer) gate->timer->stop();   // 成功 / 失败都要停表
            m_inFlight = false;
            if (done) done(r);
        });
    connect(deadline, &QTimer::timeout, this, [finish, signalCount] {
        EnvReportResult r;
        r.signalCount = signalCount;
        r.skipReason = QString::fromUtf8("检测超时，本次跳过");
        (*finish)(r);
    });
    deadline->start(20 * 1000);

    // ── ⓪ 先保证有签名会话 ──────────────────────────────────────────────
    // 🔴 这两个「匿名」端点**也在 SIG_REQUIRED_PATHS 里**（server.js:625-628）——
    //    「匿名」指的是不需要**用户登录**，不是不需要**客户端签名**。
    //    不握手直接 POST 会被 sigGuard 拦成 401 SIG_REQUIRED，表现为
    //    「取校验题失败」，而且静默跳过 → 用户永远上报不上去，还查不出原因。
    //
    //    ⚠️ 但**不是每次都重握**：见 withSignatureSession() 的注释（handshake
    //    限流 30 次/小时/IP，而会话有 24 小时）。这里只负责「要有会话」。
    withSignatureSession([this, list, signalCount, finish](bool hsOk) {
        if (!hsOk) {
            EnvReportResult r;
            r.signalCount = signalCount;
            r.skipReason = QString::fromUtf8("握手失败，本次跳过");
            (*finish)(r);
            return;
        }

    // ── ① 取一次性 nonce + 防伪题 ──────────────────────────────────────
    // 匿名端点按 **IP** 绑定 nonce（server.js:5530），所以「换个账号回放同一份包」
    // 会直接失效（服务端判 nonce_invalid 只落流水，不处置 —— 匿名场景封谁去）。
    m_api->post(QStringLiteral("/api/v2/client/env/challenge-anon"), QByteArray("{}"),
                [this, list, signalCount, finish](const kc::net::ApiResult& res) {
        EnvReportResult r;
        r.signalCount = signalCount;

        if (!res.ok) {
            // 静默：网络不通 / 旧版服务端没有这个接口 / 429 限流 —— 都不是错误。
            r.skipReason = res.httpStatus == 429
                               ? QString::fromUtf8("服务端限流，本次跳过")
                               : QString::fromUtf8("取校验题失败，本次跳过");
            (*finish)(r);
            return;
        }

        const QJsonDocument doc = QJsonDocument::fromJson(res.body);
        const QJsonObject root = doc.isObject() ? doc.object() : QJsonObject();
        const QJsonObject data = root.value(QStringLiteral("data")).toObject();
        const QString nonce = data.value(QStringLiteral("nonce")).toString();
        const QString puzzle = data.value(QStringLiteral("puzzle")).toString();

        if (nonce.isEmpty()) {
            r.skipReason = QString::fromUtf8("服务端未下发 nonce");
            (*finish)(r);
            return;
        }

        // ── ② 解防伪题 ────────────────────────────────────────────────
        // 🔴 算不出来时 answer 留空 —— 服务端对**空** answer 不判 challenge_fail
        //    （server.js:5566 的 `if (answer && ...)`）。这条容错是给老客户端留的，
        //    我们正好也用上：宁可少一次防伪校验，也绝不因为客户端小 bug
        //    让用户吃一条 challenge_fail(high) → 匿名路径下那是要封 IP 的。
        const QString answer = solvePuzzle(puzzle);

        // ── ③ 拼 payload + 签名 ───────────────────────────────────────
        const QByteArray payload = buildPayload(buildVersion(), list);
        if (payload.size() > 4000) {
            // 服务端硬上限（server.js:5543），超了直接 400。
            // 正常情况到不了（每条 detail 都收在 200 以内、最多 4 条），
            // 真到了说明采集侧写坏了 —— 静默放弃，不发半成品。
            r.skipReason = QString::fromUtf8("上报内容过长，本次跳过");
            (*finish)(r);
            return;
        }

        const QString sig = signPayload(nonce, payload);
        if (sig.isEmpty()) {
            // 🔴 签名失败**绝不发**：服务端会判 bad_hmac(mid) 并落一条流水。
            //    宁可这次不报，也不要给用户的环境档案里添一条「疑似被篡改」。
            r.skipReason = QString::fromUtf8("本地签名失败，本次跳过");
            (*finish)(r);
            return;
        }

        QJsonObject body;
        body.insert(QStringLiteral("nonce"), nonce);
        body.insert(QStringLiteral("payload"), QString::fromUtf8(payload));
        body.insert(QStringLiteral("sig"), sig);
        // answer 为空时不带这个键 —— 与「老客户端不发 answer」同一口径。
        if (!answer.isEmpty()) body.insert(QStringLiteral("answer"), answer);

        // ── ④ 发送 ────────────────────────────────────────────────────
        m_api->post(QStringLiteral("/api/v2/client/env/anonymous"),
                    QJsonDocument(body).toJson(QJsonDocument::Compact),
                    [finish, signalCount](const kc::net::ApiResult& res2) {
            EnvReportResult r2;
            r2.signalCount = signalCount;

            if (!res2.ok) {
                // 静默：400 / 401 / 429 / 网络错误都只记原因，不弹窗不重试。
                r2.skipReason = res2.httpStatus == 429
                                    ? QString::fromUtf8("服务端限流，本次跳过")
                                    : QString::fromUtf8("上报未成功，本次跳过");
                (*finish)(r2);
                return;
            }

            const QJsonDocument doc2 = QJsonDocument::fromJson(res2.body);
            const QJsonObject root2 = doc2.isObject() ? doc2.object() : QJsonObject();
            const QJsonObject data2 = root2.value(QStringLiteral("data")).toObject();

            r2.reported = true;
            // accepted=false 时 reason 只有 nonce_invalid 一种（重放/过期）。
            // 🔴 这里**只记录原因**：不做任何「被拒绝就怎样」的处置 ——
            //    处置权完全在服务端，客户端连提示弹窗都不该弹（失败静默）。
            if (!data2.value(QStringLiteral("accepted")).toBool()) {
                r2.reason = data2.value(QStringLiteral("reason")).toString();
            }
            (*finish)(r2);
        });
    });
    });   // ← withSignatureSession(...) 收尾
}

void EnvReportService::withSignatureSession(std::function<void(bool ok)> next)
{
    // 会话还新鲜（含 ApiClient 自己的 5 分钟安全余量）就直接用 —— 见头文件的限流账：
    // handshake 30 次/小时/IP，会话有保质期，没必要每次都重握。
    // ⚠️ 这里**不再**自行记一份「24 小时有效期」：服务端会话 TTL 可能缩短、服务端
    //    重启后所有 sid 立即失效 —— 本地记的过期时间对两者都是瞎的，只会让后续
    //    上报静默撞 SIG_SESSION_EXPIRED，直到本地时间走完（最长 24 小时）。
    //    换成 hasFreshSession()（对照 ApiClient 记录的真实过期时刻），错了也只是
    //    多握一次手（限流 30 次/小时，够用），绝不会把死会话当活的用。
    if (m_api->hasFreshSession()) {
        next(true);
        return;
    }

    m_api->handshake([next = std::move(next)](bool hsOk, const QString&) {
        next(hsOk);
    });
}

} // namespace kc::security
