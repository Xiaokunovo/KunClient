#include "kc/tools/ResourcePack.h"

#include "kc/tools/PlatformToolsManager.h"
#include "kc/tools/ZipReader.h"
#include "kc/config/AppStatePaths.h"
#include "kc/config/ClientConfig.h"
#include "kc/net/ChunkedDownloader.h"
#include "kc/version.h"

#include <QCoreApplication>
#include <QDir>
#include <QDirIterator>
#include <QFile>
#include <QJsonDocument>
#include <QJsonObject>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QNetworkRequest>
#include <QEventLoop>
#include <QUrl>

namespace kc::tools {

QString scrcpyCacheDir()
{
    return kc::AppStatePaths::ResolveCache(QStringLiteral("scrcpy"), QStringLiteral("scrcpy"),
                                           QStringLiteral("scrcpy.exe"));
}

QString findScrcpyExe(const QString& dir)
{
    if (!QDir(dir).exists()) return {};
    QDirIterator it(dir, { QStringLiteral("scrcpy.exe") }, QDir::Files,
                    QDirIterator::Subdirectories);
    return it.hasNext() ? it.next() : QString();
}

QString findLocalScrcpy()
{
    const QString cacheDir = scrcpyCacheDir();
    QString found = findScrcpyExe(cacheDir);
    if (!found.isEmpty()) return found;

    const QString appDir = QCoreApplication::applicationDirPath();
    found = findScrcpyExe(QDir(appDir).filePath(QStringLiteral("scrcpy")));
    if (!found.isEmpty()) return found;

    found = findScrcpyExe(QDir(appDir).filePath(QStringLiteral("resources/scrcpy")));
    if (!found.isEmpty()) return found;

    return findScrcpyExe(appDir);
}

/// 从云端下载 scrcpy 并解压到 destDir。
///
/// ── 2026-11-04 提速：优先走静态 zip，JSON 端点只作兜底 ──────────────────────
/// 实测（kunawa.cn，同一时刻、同一网络）：
///   · /assets/scrcpy.zip          11.3 MB，cf-cache-status: HIT，360 KB/s
///   · /api/v2/packages/scrcpy     15.0 MB（base64 膨胀 33%），DYNAMIC，170 KB/s
/// 慢的原因有两条，都跟客户端无关：
///   ① base64 让字节数多 33%；
///   ② JSON 端点 cf-cache-status 是 DYNAMIC —— Cloudflare **不缓存**它，
///      每个用户每次下载都回源，等于所有人挤源站带宽。
/// 静态 zip 走 CF 边缘缓存，且没有膨胀，所以快一倍多。默认先试静态，失败再回落 JSON
/// （老服务端 / 静态目录没放 zip 时仍能下载）。
///
/// 2026-11-05 加速：静态 zip 改走 ChunkedDownloader（HTTP/1.1 + 并发 Range），
/// 约 11.3 MB 单连接被 CF 的 H2 多路复用压到 ~200 KB/s，并发后 ~500 KB/s。
/// 🔴 阻塞调用：只允许在 worker 线程跑。
bool downloadScrcpyToDir(const QString& destDir, QString* error,
                         const ResourcePackProgressFn& onProgress)
{
    const QString base = kc::ClientConfig::ServerUrl();
    if (base.isEmpty()) {
        if (error) *error = QStringLiteral("未配置服务器地址");
        return false;
    }

    QByteArray zipBytes;

    // ── ① 静态 zip（首选：CF 边缘缓存 + 无 base64 膨胀）────────────────────
    {
        const QString zipTmp = QDir(destDir).filePath(QStringLiteral(".scrcpy-cloud.zip"));
        const QByteArray ua = QByteArray("KunClient/") + kc::kVersionString;
        const auto r = kc::net::ChunkedDownloader::download(
            base + QStringLiteral("/assets/scrcpy.zip"), zipTmp, /*parallel=*/8,
            /*minChunkBytes=*/1 << 20, ua,
            /*progress=*/onProgress,
            /*cancelled=*/nullptr);
        if (r.ok) {
            QFile f(zipTmp);
            if (f.open(QIODevice::ReadOnly)) {
                zipBytes = f.readAll();
                // 校验是 zip 头（PK\x03\x04）；否则不是有效压缩包，回退到 ② base64。
                if (zipBytes.size() < 4 || !zipBytes.startsWith("PK")) zipBytes.clear();
            }
            QFile::remove(zipTmp);
        }
    }

    // ── ② base64 JSON 兜底（老服务端 / 静态目录没有 zip 时）────────────────
    if (zipBytes.isEmpty()) {
        QNetworkAccessManager nam;
        QNetworkRequest req{QUrl(base + QStringLiteral("/api/v2/packages/scrcpy"))};
        req.setAttribute(QNetworkRequest::RedirectPolicyAttribute,
                         QNetworkRequest::NoLessSafeRedirectPolicy);
        req.setRawHeader("User-Agent", QByteArray("KunClient/") + kc::kVersionString);

        QNetworkReply* reply = nam.get(req);
        QEventLoop loop;
        QObject::connect(reply, &QNetworkReply::finished, &loop, &QEventLoop::quit);
        loop.exec();

        const int status = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        const QNetworkReply::NetworkError netErr = reply->error();
        const QString netErrText = reply->errorString();
        const QByteArray body = reply->readAll();
        reply->deleteLater();

        if (netErr != QNetworkReply::NoError || status < 200 || status >= 300) {
            if (error) *error = QStringLiteral("下载失败（HTTP %1）：%2").arg(status).arg(netErrText);
            return false;
        }

        const QJsonDocument doc = QJsonDocument::fromJson(body);
        if (!doc.isObject()) {
            if (error) *error = QStringLiteral("服务器返回格式异常");
            return false;
        }
        const QJsonObject root = doc.object();
        if (!root.value(QStringLiteral("success")).toBool()) {
            if (error) *error = root.value(QStringLiteral("message"))
                                    .toString(QStringLiteral("服务器返回失败"));
            return false;
        }
        const QByteArray b64 = root.value(QStringLiteral("data")).toString().toLatin1();
        if (b64.isEmpty()) {
            if (error) *error = QStringLiteral("服务器没有下发 scrcpy 包");
            return false;
        }
        zipBytes = QByteArray::fromBase64(b64);
        if (zipBytes.isEmpty()) {
            if (error) *error = QStringLiteral("scrcpy 包解码失败（base64 损坏）");
            return false;
        }
    }

    // ── ③ 解压到目标目录（ZipReader 已带 zip-slip 防护与 CRC 校验）────────
    QDir().mkpath(destDir);
    kc::tools::ZipReader reader;
    QString zipError;
    if (!reader.open(zipBytes, &zipError)) {
        if (error) *error = QStringLiteral("scrcpy 包解析失败：%1").arg(zipError);
        return false;
    }
    if (reader.extractTo(destDir, QStringList(), &zipError) < 0) {
        if (error) *error = QStringLiteral("scrcpy 包解压失败：%1").arg(zipError);
        return false;
    }
    return true;
}

bool ensureScrcpy(QString* outPath, QString* error, const ResourcePackProgressFn& onProgress)
{
    QString found = findLocalScrcpy();
    if (!found.isEmpty()) {
        if (outPath) *outPath = found;
        return true;
    }

    if (!downloadScrcpyToDir(scrcpyCacheDir(), error, onProgress)) return false;

    found = findLocalScrcpy();
    if (found.isEmpty()) {
        if (error) *error = QStringLiteral("scrcpy 包已下载解压，但目录里没找到 scrcpy.exe");
        return false;
    }
    if (outPath) *outPath = found;
    return true;
}

bool ensurePlatformTools(QString* error, const ResourcePackProgressFn& onProgress,
                         const std::function<void(const QString&)>& log)
{
    kc::PlatformToolsManager tools(log);
    const bool ok = tools.ensureToolsExist(onProgress);
    if (!ok && error) {
        *error = QStringLiteral("平台工具补齐失败（随包复制 / 逐文件 / 整包云端下载均不可用）");
    }
    return ok;
}

ResourcePackResult ensureResourcePack(const ResourcePackProgressFn& onProgress,
                                      const std::function<void(const QString&)>& log)
{
    ResourcePackResult result;

    // ── ① 平台工具 ──────────────────────────────────────────────────────
    if (kc::PlatformToolsManager::platformToolsReady(nullptr)) {
        result.toolsOk = true;
    } else {
        result.toolsAttempted = true;
        QString toolsError;
        result.toolsOk = ensurePlatformTools(&toolsError, onProgress, log);
        if (!result.toolsOk && result.error.isEmpty()) result.error = toolsError;
    }

    // ── ② scrcpy ────────────────────────────────────────────────────────
    QString scrcpyPath;
    if (!findLocalScrcpy().isEmpty()) {
        result.scrcpyOk = true;
    } else {
        result.scrcpyAttempted = true;
        QString scrcpyError;
        result.scrcpyOk = ensureScrcpy(&scrcpyPath, &scrcpyError, onProgress);
        if (!result.scrcpyOk && result.error.isEmpty()) result.error = scrcpyError;
    }

    return result;
}

} // namespace kc::tools
