#include "kc/update/UpdateService.h"

#include "kc/update/ApplyScript.h"

#include "kc/auth/AuthSession.h"
#include "kc/config/AppSettings.h"
#include "kc/config/AppStatePaths.h"
#include "kc/net/ApiClient.h"
#include "kc/update/UpdateVerifier.h"
#include "kc/version.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QPair>
#include <QProcess>
#include <QStringList>
#include <QSettings>
#include <QStandardPaths>
#include <QUrl>
#include <QUrlQuery>
#include <QVersionNumber>

#ifdef Q_OS_WIN
// 安装版识别要读 HKCU 的卸载项 —— 只能走 Win32 注册表 API，
// 不能靠 QSettings（QSettings 会把 HKCU 路径重写成它自己的组织形式）。
#  ifndef NOMINMAX
#    define NOMINMAX
#  endif
#  ifndef WIN32_LEAN_AND_MEAN
#    define WIN32_LEAN_AND_MEAN
#  endif
#  include <windows.h>
#endif

namespace kc::update {

namespace {

// 版本后缀拆成可比较 token："beta-20261212" → ["beta","20261212"]，"rc1" → ["rc","1"]
QStringList versionTokens(const QString& raw)
{
    QStringList tokens;
    QString cur;
    bool lastDigit = false;
    auto flush = [&]() {
        if (!cur.isEmpty()) { tokens << cur; cur.clear(); }
    };
    for (const QChar ch : raw) {
        if (!ch.isLetterOrNumber()) { flush(); continue; }
        const bool d = ch.isDigit();
        if (!cur.isEmpty() && d != lastDigit) flush();
        cur += ch;
        lastDigit = d;
    }
    flush();
    return tokens;
}

int compareVersionTokens(const QStringList& a, const QStringList& b)
{
    const int n = qMax(a.size(), b.size());
    for (int i = 0; i < n; ++i) {
        if (i >= a.size()) return -1;
        if (i >= b.size()) return 1;
        bool oa = false, ob = false;
        const qulonglong na = a[i].toULongLong(&oa);
        const qulonglong nb = b[i].toULongLong(&ob);
        const int cmp = (oa && ob) ? (na < nb ? -1 : (na > nb ? 1 : 0))
                                   : QString::compare(a[i], b[i], Qt::CaseInsensitive);
        if (cmp < 0) return -1;
        if (cmp > 0) return 1;
    }
    return 0;
}

/// 版本号比较。用 QVersionNumber 而不是字符串比 —— "2.0.10" > "2.0.9"。
/// 2026-12-16：正式版也能收到 beta 更新（即使 beta 数字版本更低，如 3.1.7 → 1.0.0-beta-20261212）；
/// beta 之间按核心数字 + 日期/序号 token 比较；beta 只收同主线的正式版收尾，避免降级回旧 3.x。
bool isNewer(const QString& latest, const QString& current)
{
    const QString l = latest.trimmed();
    const QString c = current.trimmed();
    if (l.isEmpty() || c.isEmpty() || l == c) return false;

    auto split = [](const QString& raw) {
        QString s = raw;
        if (s.size() > 1 && (s[0] == QLatin1Char('v') || s[0] == QLatin1Char('V')) && s[1].isDigit())
            s = s.mid(1);
        int cut = 0;
        while (cut < s.size() && (s[cut].isDigit() || s[cut] == QLatin1Char('.'))) ++cut;
        return qMakePair(QVersionNumber::fromString(s.left(cut)), versionTokens(s.mid(cut)));
    };
    const auto lp = split(l);
    const auto cp = split(c);
    const bool lPre = !lp.second.isEmpty();
    const bool cPre = !cp.second.isEmpty();

    if (lPre && !cPre) return true;
    if (!lPre && cPre) {
        if (lp.first > cp.first) return lp.first.majorVersion() == cp.first.majorVersion();
        return lp.first == cp.first;
    }
    if (lp.first != cp.first) return lp.first > cp.first;
    return compareVersionTokens(lp.second, cp.second) > 0;
}

/// 从 JSON 里取字符串字段（不存在返回空）。
QString str(const QJsonObject& o, const char* key)
{
    return o.value(QLatin1String(key)).toString();
}

} // namespace

class UpdateService::Impl {
public:
    net::ApiClient* api = nullptr;
    QString currentVersion = QString::fromLatin1(kc::kVersionString);
};

UpdateService::UpdateService(QObject* parent) : QObject(parent)
{
    d = new Impl;
    d->api = new net::ApiClient(this);
}

UpdateService::~UpdateService()
{
    delete d;
}

void UpdateService::setBaseUrl(const QString& base)
{
    d->api->setBaseUrl(base);
}

void UpdateService::setCurrentVersion(const QString& version)
{
    if (!version.trimmed().isEmpty()) d->currentVersion = version.trimmed();
}

QString UpdateService::updateTempDir()
{
    const QString dir = kc::AppStatePaths::Combine(QStringLiteral("update"));
    QDir().mkpath(dir);
    return dir;
}

void UpdateService::check(std::function<void(const UpdateCheckResult&)> done)
{
    UpdateCheckResult out;
    out.currentVersion = d->currentVersion;

    // 同步登录态：服务端仅在「v2 签名 + 已登录(Bearer)」同时满足时回 verified=true
    // 并下发 downloadTicket（strict 下载守卫依赖票据）。未登录时保持空 token。
    d->api->setAuthToken(kc::auth::AuthSession::instance().authorizationHeader());

    // 先握手：版本接口虽然对旧客户端公开，但我们既然要做自动更新，
    // 就该带上签名 —— 这样服务端会回 verified=true 并（若已登录）给下载票据。
    d->api->handshake([this, done, out](bool hsOk, const QString& hsErr) mutable {
        // 握手失败**不阻断**检查更新：版本接口本身是公开的，
        // 拿不到签名只是拿不到票据，仍能查版本。
        if (!hsOk) {
            qWarning("[update] 握手失败（仍继续检查版本）：%s", qUtf8Printable(hsErr));
        }

        // 更新通道由用户显式决定：默认 stable，勾选「接收 Beta 更新」后才请求 beta。
        // 服务端不再根据客户端版本号自动向正式版用户推送测试版。
        const bool betaChannel = kc::AppSettings::load().receiveBetaUpdates;
        const QString versionPath = betaChannel
            ? QStringLiteral("/api/v2/app/version?channel=beta")
            : QStringLiteral("/api/v2/app/version?channel=stable");
        d->api->get(versionPath,
                    [this, done, out](const net::ApiResult& r) mutable {
            if (!r.ok) {
                out.ok = false;
                out.error = r.error.isEmpty()
                                ? QStringLiteral("无法连接更新服务器")
                                : r.error;
                // 服务端明确说「通道关闭」时把原因带出来
                if (!r.errorCode.isEmpty()) out.closedReason = r.errorCode;
                done(out);
                return;
            }

            const QJsonDocument doc = QJsonDocument::fromJson(r.body);
            if (!doc.isObject()) {
                out.error = QStringLiteral("服务器返回格式异常");
                done(out);
                return;
            }
            const QJsonObject root = doc.object();
            const QJsonObject data = root.value(QStringLiteral("data")).toObject();

            out.latestVersion = str(data, "version");
            out.updateEnabled = data.value(QStringLiteral("updateEnabled")).toBool(true);
            out.closedReason = str(data, "updateClosedReason");
            out.changelog = str(data, "changelog");
            out.downloadUrl = str(data, "downloadUrl");
            out.forceUpdate = data.value(QStringLiteral("forceUpdate")).toBool(false);
            // 校验数据（服务端 2.0.8 起下发；老服务端没有 → 保持空，
            // 之后 downloadAndVerify 会因为缺哈希而拒绝，这是**正确**的 fail-closed）
            out.sha256 = str(data, "sha256");
            out.signatureBase64 = str(data, "sig");

            // 分发形态：安装版走 Setup 包，便携版走单 exe。
            // 这里只看「本机是不是安装版」，不看服务端 —— 服务端不知道
            // 用户当初是装的还是解压的，只有本机能判断。
            const InstallInfo inst = detectInstallation();
            out.isInstallerEdition = inst.installed;
            // 安装包地址来自服务端 setupUrl（发版脚本会把 Setup 传上去）。
            // ⚠️ 不能用 zipUrl —— 那是旧的 7z，两者不是一回事。
            out.setupUrl = str(data, "setupUrl");
            // 🔴 安装版必须用**安装包自己**的哈希/签名。
            //    Setup 与主 exe 是两个不同文件，共用 exe 的哈希必然校验失败；
            //    服务端没给（还没上传/没签名）时保持空，让 downloadAndVerify 拒绝 ——
            //    这是正确行为：宁可不自动更新，也不能下载一个无法验证的安装器去执行。
            if (out.isInstallerEdition) {
                out.sha256 = str(data, "setupSha256");
                out.signatureBase64 = str(data, "setupSig");
                // 服务端没给 setupUrl 时推导（发版脚本固定落在 KunClient-Setup-<ver>.exe）：
                // 同名文件无论在哪台机器上派生出来都应当一致；派生失败则保持空。
                if (out.setupUrl.trimmed().isEmpty() && !out.downloadUrl.trimmed().isEmpty()) {
                    const QString dlPath = QUrl(out.downloadUrl).path();   // /assets/KunClient-3.0.1.exe
                    const int slash = dlPath.lastIndexOf(QLatin1Char('/'));
                    const QString dir = dlPath.left(slash + 1);
                    const QString name = dlPath.mid(slash + 1);
                    const QString setupName = QString(name).replace(QStringLiteral("KunClient-"),
                                                                     QStringLiteral("KunClient-Setup-"));
                    if (setupName != name && setupName.endsWith(QStringLiteral(".exe"), Qt::CaseInsensitive)) {
                        out.setupUrl = dir + setupName;
                    }
                }
            }

            // ── 校验数据缺省的自愈（2026-11-17）─────────────────────────────
            // 线上版本接口只发下载地址、不发 sha256/sig（代码注释里那套「服务端
            // 2.0.8 起下发」从来没落到 /api/app/version）。但发版脚本每轮都会把
            // <文件>.sig.json 上传为静态资源：客户端在缺哈希时直接拉这个静态文件
            // 补齐 —— 安全属性不变：sig.json 里的 ECDSA 签名仍然只有配内嵌公钥的
            // 发版私钥能签，验签走 UpdateVerifier；拉不到就照旧 fail-closed。
            const bool installerEdition = out.isInstallerEdition;
            const QString proofUrl = installerEdition ? out.setupUrl : out.downloadUrl;
            const bool proofMissing = out.sha256.trimmed().isEmpty()
                                    || out.signatureBase64.trimmed().isEmpty();
            const QString proofPath = QUrl(proofUrl).path();   // /assets/KunClient-Setup-3.0.1.exe
            if (proofMissing && !proofUrl.trimmed().isEmpty() && proofPath.startsWith(QLatin1Char('/'))) {
                d->api->get(proofPath + QStringLiteral(".sig.json"),
                            [out, done](const net::ApiResult& r) mutable {
                    if (r.ok) {
                        const QJsonDocument sigDoc = QJsonDocument::fromJson(r.body);
                        if (sigDoc.isObject()) {
                            const QJsonObject so = sigDoc.object();
                            const QString h = so.value(QStringLiteral("sha256")).toString().trimmed();
                            const QString p = so.value(QStringLiteral("sig")).toString().trimmed();
                            if (!h.isEmpty() && !p.isEmpty()) {
                                out.sha256 = h;
                                out.signatureBase64 = p;
                            }
                        }
                    }
                    out.checkedAtMs = QDateTime::currentMSecsSinceEpoch();
                    out.ok = true;
                    out.hasUpdate = !out.latestVersion.isEmpty()
                                    && isNewer(out.latestVersion, out.currentVersion);
                    done(out);
                });
                return;
            }

            // verified=true ⇔ 服务端确认「v2 签名 + 已登录」，此时才会给票据。
            // downloadTicket 为空不算错误：云端更新通道关闭时服务端不下发，
            // /assets 的 download_guard 又默认 off —— 只是 strict 档开起来时，这条
            // 下载会 403，所以票据在手时必须随下载带上，且过期就作废。
            out.verified = data.value(QStringLiteral("verified")).toBool(false);
            out.downloadTicket = str(data, "downloadTicket");
            out.ticketExpiresInSec = static_cast<qint64>(
                data.value(QStringLiteral("ticketExpiresIn")).toDouble());
            out.checkedAtMs = QDateTime::currentMSecsSinceEpoch();

            out.ok = true;
            out.hasUpdate = !out.latestVersion.isEmpty()
                            && isNewer(out.latestVersion, out.currentVersion);
            done(out);
        });
    });
}

void UpdateService::downloadAndVerify(const UpdateCheckResult& info,
                                      ProgressFn progress,
                                      std::function<void(bool, const QString&, const QString&)> done)
{
    // 安装版下载 Setup 包，便携版下载单个 exe —— 两者的**地址**也不同。
    // 这一步必须先定，后面的"有没有地址"检查才有意义。
    const bool installerEdition = info.isInstallerEdition;
    const QString sourceUrl = installerEdition ? info.setupUrl : info.downloadUrl;

    if (installerEdition && info.setupUrl.trimmed().isEmpty()) {
        // 安装版但服务端没给安装包地址：明确说明，别让用户以为"检查更新坏了"。
        done(false, QString(),
             QStringLiteral("当前是安装版，但服务器还没有对应的安装包。\n"
                            "请到官网下载安装包覆盖安装（会自动保留你的设置）。"));
        return;
    }
    if (sourceUrl.trimmed().isEmpty()) {
        done(false, QString(), QStringLiteral("服务器未提供下载地址"));
        return;
    }
    if (info.sha256.trimmed().isEmpty() || info.signatureBase64.trimmed().isEmpty()) {
        // 🔴 没有校验数据就**不下载**。这不是「降级」而是「拒绝」：
        //    下载一个无法验证的 exe 并执行，等于把 SECURITY.md 那个严重问题
        //    原样搬回来。宁可让用户手动去官网下。
        done(false, QString(),
             installerEdition
                 ? QStringLiteral("服务器未提供安装包的校验信息，无法安全地自动更新。\n"
                                  "请到官网手动下载安装包。")
                 : QStringLiteral("服务器未提供校验信息，无法安全地自动更新。\n"
                                  "请到官网手动下载新版本。"));
        return;
    }

    // ── 站内直链附带下载票据（download_guard=strict 档只认 `?t=`）────────────
    //  · 票据为空 / 按有效期×kTicketFreshRatio 已过期 → 不附：strict 档下
    //    服务端「带死票 403」与「没带票 403」结局一样，但不带失败时用户重新
    //    检查一次更新（会重新登录态 + 重发票）即可自愈，带死票反而难定位。
    //  · URL 已带 t 参数 → 以服务端 URL 为准（未来服务端可能直接发带票地址）。
    //  · 校验用的远端文件名仍从 sourceUrl 取 —— query 不参与文件名。
    QString downloadUrl = sourceUrl;
    {
        const bool ticketStale = info.ticketExpiresInSec > 0
            && QDateTime::currentMSecsSinceEpoch()
                   > info.checkedAtMs
                       + static_cast<qint64>(info.ticketExpiresInSec * 1000
                                             * UpdateCheckResult::kTicketFreshRatio);
        if (!info.downloadTicket.trimmed().isEmpty() && !ticketStale) {
            const QUrl url{sourceUrl};
            QUrlQuery query(url);
            if (!query.hasQueryItem(QStringLiteral("t"))) {
                query.addQueryItem(QStringLiteral("t"), info.downloadTicket);
                QUrl withTicket{url};
                withTicket.setQuery(query);
                downloadUrl = withTicket.toString();
            }
        }
    }

    const QString dir = updateTempDir();
    // 下载文件名按**分发形态**区分：
    //   安装版下载的是 Setup 安装包（体积更大、但能正确更新资源/卸载项/快捷方式），
    //   便携版仍下载单个 exe。
    // 两者都用 .exe 后缀 —— 安装器本身也是 exe，Windows 才肯执行它。
    const QString fileName = installerEdition
        ? QStringLiteral("KunClient-Setup-%1.exe").arg(info.latestVersion)
        : QStringLiteral("KunClient-%1.exe").arg(info.latestVersion);
    const QString target = QDir(dir).filePath(fileName);

    // 先删旧文件：同名残留会让「下载成功」变成「写了一半的旧包」。
    QFile::remove(target);

    // ── 2026-11-08 提速：改用多段并发下载 ─────────────────────────────────
    //  安装版 Setup 包约 56 MB，原来走单连接 download()，在 Cloudflare(HTTP/2) 上被
    //  多路复用压得很慢（用户反馈「云端下载太慢」）。改用 downloadChunked
    //  （HTTP/1.1 + 4 段并发 Range，实测比单连接快约 4 倍）——与 CloudDriverPage /
    //  ScreenMirrorPage 的整包下载同一套实现。它内部把阻塞下载搬到 worker 线程、
    //  progress/done 仍回 UI 线程，回调签名与 download() 完全一致，调用点无需改线程模型。
    //  ⚠️ downloadChunked 收尾时会额外投一次 progress(-1, -1) 作「结束」标记：
    //     若将来把 progress 接到进度条，received < 0 时忽略即可（不要把 -1 当前进）。
    d->api->downloadChunked(downloadUrl, target, progress,
                            [target, info, sourceUrl, done](const net::ApiResult& r) {
        if (!r.ok) {
            QFile::remove(target);
            done(false, QString(), r.error.isEmpty()
                                        ? QStringLiteral("下载失败")
                                        : r.error);
            return;
        }

        // 组装被签名的明文：version\nfile\nsha256
        // 文件名要与服务器签名时用的一致（服务器签的是远端文件名，不是本地路径）。
        // 🔴 必须用**实际下载的那个 URL** 取文件名：安装版下载的是 Setup 包，
        //    服务端签的也是 Setup 的文件名；用 downloadUrl 会得到 exe 的名字，
        //    签名校验必然失败。（这里用 sourceUrl = 票据拼接前的基串：
        //    `?t=` 不参与文件名，且票据由服务端按**文件**签发、本就与文件名解耦。）
        PackageManifest mf;
        mf.version = info.latestVersion;
        mf.file = sourceUrl.section(QLatin1Char('/'), -1).section(QLatin1Char('?'), 0, 0);
        mf.sha256 = info.sha256;
        mf.signatureBase64 = info.signatureBase64;

        const VerifyResult vr = verifyPackage(target, info.sha256,
                                              info.signatureBase64,
                                              mf.signedPayload());
        if (!vr.ok) {
            // 校验不过 → 立刻删除，绝不留下一个「可能被执行」的文件。
            QFile::remove(target);
            done(false, QString(), vr.error);
            return;
        }
        done(true, target, QString());
    });
}

bool UpdateService::applyUpdate(const QString& verifiedPackagePath, QString* error)
{
    if (!QFile::exists(verifiedPackagePath)) {
        if (error) *error = QStringLiteral("更新包不存在");
        return false;
    }

    // 当前 exe 路径。注意：替换的是**正在运行的**那个文件。
    //
    // 🔴 必须转成 Windows 原生分隔符：Qt 的 applicationFilePath() 永远返回
    //    `E:/xxx/KunClient.exe`。cmd 内建的 move/copy 不认正斜杠路径，
    //    会直接报「文件名、目录名或卷标语法不正确」→ 更新脚本重试 60 次后回滚，
    //    用户看到「更新失败，已回滚到原版本」（2026-11-01 云端更新实测事故）。
    const QString currentExe =
        QDir::toNativeSeparators(QCoreApplication::applicationFilePath());
    if (currentExe.isEmpty()) {
        if (error) *error = QStringLiteral("无法定位当前程序路径");
        return false;
    }

    // 脚本路径同样用原生分隔符：cmd /c 对正斜杠脚本路径不可靠。
    const QString scriptPath = QDir::toNativeSeparators(
        QDir(updateTempDir()).filePath(QStringLiteral("apply-update.cmd")));

    // 🔴 替换脚本的写法要点：
    //    · 必须先等本进程退出（timeout + 重试），否则文件被占用改不了；
    //    · 用 move 而不是 copy：旧文件要留作回滚底本；
    //    · 每一步都检查 errorlevel，失败就回滚并把窗口留住（让用户看到原因）；
    //    · 最后自删 —— 用 `start /b cmd /c del` 让删除动作脱离本脚本。
    const QString script = buildApplyUpdateScript(currentExe, verifiedPackagePath);

    QFile f(scriptPath);
    if (!f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        if (error) *error = QStringLiteral("无法创建更新脚本（临时目录不可写）");
        return false;
    }
    f.write(script.toUtf8());
    f.close();

    // 脱离启动：不等待、不捕获输出 —— 本进程马上要退出。
    const bool started = QProcess::startDetached(
        QStringLiteral("cmd.exe"), {QStringLiteral("/c"), scriptPath});
    if (!started) {
        if (error) *error = QStringLiteral("无法启动更新脚本");
        return false;
    }
    return true;
}

// ── 安装版识别与静默升级 ────────────────────────────────────────────────────

namespace {

/// 安装器写的卸载项（与 src/cpp/installer/installer_main.cpp 保持一致）。
constexpr auto kUninstallKey =
    "HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\KunClient";

/// 读注册表字符串值（HKCU）。不存在返回空。
QString readRegString(const QString& keyPath, const wchar_t* valueName)
{
#ifdef Q_OS_WIN
    HKEY key = nullptr;
    if (RegOpenKeyExW(HKEY_CURRENT_USER, reinterpret_cast<LPCWSTR>(keyPath.utf16()), 0,
                      KEY_QUERY_VALUE, &key) != ERROR_SUCCESS) {
        return QString();
    }
    wchar_t buffer[MAX_PATH * 2] = {};
    DWORD bytes = sizeof(buffer) - sizeof(wchar_t);
    DWORD type = 0;
    const LONG rc = RegQueryValueExW(key, valueName, nullptr, &type,
                                     reinterpret_cast<BYTE*>(buffer), &bytes);
    RegCloseKey(key);
    if (rc != ERROR_SUCCESS || (type != REG_SZ && type != REG_EXPAND_SZ)) return QString();
    return QString::fromWCharArray(buffer);
#else
    Q_UNUSED(keyPath)
    Q_UNUSED(valueName)
    return QString();
#endif
}

} // namespace

UpdateService::InstallInfo UpdateService::detectInstallation()
{
    InstallInfo info;

    // ① 首选：注册表里的卸载项（安装器正常写入时走这条）。
    const QString regDir = readRegString(QString::fromLatin1(kUninstallKey), L"InstallLocation");

    // ② 兜底：**同目录下有没有 uninstall.exe**。
    //    为什么需要兜底：注册表写入在受限环境里会失败（实测：沙箱/策略锁定的机器上
    //    RegCreateKeyExW 返回 ERROR_ACCESS_DENIED），但文件是装好的。
    //    只认注册表的话，这类机器上的"安装版"会被误判成"便携版"，
    //    于是更新时只换 exe、不更新资源 —— 正是要修的那类问题。
    //    uninstall.exe 只有安装器会生成，便携版目录里不会有，所以它是可靠的标记。
    const QDir appDir(QFileInfo(QCoreApplication::applicationFilePath()).absolutePath());
    const bool hasUninstaller = QFileInfo::exists(appDir.absoluteFilePath(
        QStringLiteral("uninstall.exe")));

    const QString dir = !regDir.trimmed().isEmpty()
                            ? regDir
                            : (hasUninstaller ? appDir.absolutePath() : QString());
    if (dir.trimmed().isEmpty()) return info;

    // 注册表里记了目录还不够：那个目录可能早被用户删了（残留项）。
    // 必须确认目录里真的躺着**我们自己**的可执行文件，才认作"安装版"。
    const QDir installDir(QDir::fromNativeSeparators(dir));
    if (!installDir.exists()) return info;

    const QString expectedExe = installDir.absoluteFilePath(
        QFileInfo(QCoreApplication::applicationFilePath()).fileName());
    if (!QFileInfo::exists(expectedExe)) return info;

    // 走到这里：要么注册表有记录，要么目录里有 uninstall.exe ——
    // 两者都说明是安装版（便携版两者皆无，上面 dir 为空时已返回）。
    // 便携版 + 假注册表残留指向同名 exe 的极端情况，按注册表认定，代价最小。
    info.installed = true;
    info.installDir = QDir::toNativeSeparators(installDir.absolutePath());
    info.registeredVersion = readRegString(QString::fromLatin1(kUninstallKey), L"DisplayVersion");
    return info;
}

bool UpdateService::applyUpdateViaSetup(const QString& verifiedSetupPath, QString* error)
{
    if (error) error->clear();
    if (!QFile::exists(verifiedSetupPath)) {
        if (error) *error = QStringLiteral("安装包不存在");
        return false;
    }

    // 🔴 静默参数：`/S` 静默、`/NOLAUNCH` 让安装器别自己启动（本类的等待脚本
    //    负责重启，否则会双开）、`/D=` 指定目录。
    //    /D= **必须是最后一个参数**（安装器约定：它吞掉后面所有内容），
    //    所以绝不能把 /S、/NOLAUNCH 拼在它后面 —— 那会把开关当成路径的一部分，
    //    结果是"静默升级没静默、还装到了奇怪目录"。
    //    /NOLAUNCH 是 3.1.4 安装器新增的；更老的安装器不认识它的情况不存在 ——
    //    安装器始终来自本次下载的新版本。
    const InstallInfo inst = detectInstallation();
    QStringList args{ QStringLiteral("/S"), QStringLiteral("/NOLAUNCH") };
    if (inst.installed && !inst.installDir.isEmpty()) {
        args << (QStringLiteral("/D=") + inst.installDir);
    }

    // 不能在这里直接启动安装器：安装器一开始就检查目标 exe 是否被占用，
    // 而此刻本进程还活着 —— 会静默失败（旧版正是这样）。改由等待脚本按固定顺序执行：
    //   等本进程退出（文件解锁）→ start /wait 跑安装 → 启动新版本。
    const QString appExe = (inst.installed && !inst.installDir.isEmpty())
        ? QDir(inst.installDir).absoluteFilePath(
              QFileInfo(QCoreApplication::applicationFilePath()).fileName())
        : QCoreApplication::applicationFilePath();
    const QString relaunchScriptPath = QDir(updateTempDir())
        .filePath(QStringLiteral("relaunch-after-setup.cmd"));
    QFile relaunch(relaunchScriptPath);
    if (!relaunch.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        if (error) {
            *error = QStringLiteral("无法创建更新脚本（临时目录不可写）");
        }
        return false;
    }
    relaunch.write(buildUpdateRelaunchScript(appExe, QCoreApplication::applicationPid(),
                                             verifiedSetupPath, args)
                       .toUtf8());
    relaunch.close();

    // 脱离启动，不等待：本进程马上要退出，脚本会先等它消失再开始安装。
    const bool started = QProcess::startDetached(
        QStringLiteral("cmd.exe"),
        {QStringLiteral("/c"), QDir::toNativeSeparators(relaunchScriptPath)});
    if (!started) {
        if (error) {
            *error = QStringLiteral("无法启动更新脚本（可能被安全软件拦截）");
        }
        return false;
    }
    return true;
}

// ── 更新结果标记（重启后确认成功 / 失败）────────────────────────────────────
//
// 为什么需要：更新会重启程序，成功与失败都发生在「另一个进程」里。
// 旧进程唯一的做法是在退出前把目标版本写下来，新进程启动时对一下版本号：
//   · 目标 == 当前 → 更新成功
//   · 目标 != 当前 → 更新没完成（安装失败 / 安装器被拦截 / 用户中途断电）
// 没有标记时，失败重启会静默回到旧版本，用户完全不知道发生过什么。

namespace {
constexpr auto kPendingTargetKey = "update/pendingTargetVersion";
}

void UpdateService::markUpdatePending(const QString& targetVersion)
{
    QSettings state(QStringLiteral("KunAwa"), QStringLiteral("KunClient"));
    state.setValue(QString::fromLatin1(kPendingTargetKey), targetVersion);
    state.sync();
}

QString UpdateService::consumeUpdatePending()
{
    QSettings state(QStringLiteral("KunAwa"), QStringLiteral("KunClient"));
    const QString target = state.value(QString::fromLatin1(kPendingTargetKey)).toString();
    if (!target.isEmpty()) {
        state.remove(QString::fromLatin1(kPendingTargetKey));
        state.sync();
    }
    return target;
}

void UpdateService::clearUpdatePending()
{
    QSettings state(QStringLiteral("KunAwa"), QStringLiteral("KunClient"));
    state.remove(QString::fromLatin1(kPendingTargetKey));
    state.sync();
}

} // namespace kc::update
