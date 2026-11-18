#include "kc/net/ChunkedDownloader.h"

#include <QEventLoop>
#include <QFile>
#include <QFileInfo>
#include <QMutex>
#include <QMutexLocker>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QNetworkRequest>
#include <QPair>
#include <QSaveFile>
#include <QTimer>
#include <QUrl>
#include <QVector>

#include <atomic>
#include <memory>

namespace kc::net {
namespace {

struct SegmentResult
{
    bool ok = false;
    qint64 bytes = 0;
    QString error;
};

QNetworkRequest makeRequest(const QString& url, const QByteArray& userAgent)
{
    QNetworkRequest req{QUrl(url)};
    // 强制 HTTP/1.1：kunawa.cn 由 Cloudflare 前置，走 HTTP/2 时 Qt 会把多个
    // Range 分段请求**多路复用**到同一条连接上，并发等于没并发（实测 4 段≈单连接）。
    // 关掉 H2 后每个分段才是独立 TCP 连接，才能把服务端带宽吃满。
    req.setAttribute(QNetworkRequest::Http2AllowedAttribute, false);
    req.setAttribute(QNetworkRequest::RedirectPolicyAttribute,
                     QNetworkRequest::NoLessSafeRedirectPolicy);
    if (!userAgent.isEmpty()) req.setRawHeader("User-Agent", userAgent);
    return req;
}

/// 探测总长度：Range: bytes=0-0 → Content-Range: bytes 0-0/<total>
/// 用独立的 QNAM：同一个 QNAM 先探再下会让后者 finished 永不触发（实测）。
qint64 probeTotalLength(const QString& url, const QByteArray& userAgent, bool* rangeSupported)
{
    if (rangeSupported) *rangeSupported = false;
    QNetworkAccessManager probeNam;
    QNetworkRequest req = makeRequest(url, userAgent);
    req.setRawHeader("Range", "bytes=0-0");
    QNetworkReply* reply = probeNam.get(req);
    QEventLoop loop;
    QObject::connect(reply, &QNetworkReply::finished, &loop, &QEventLoop::quit);
    loop.exec();
    const int status = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
    const QNetworkReply::NetworkError netErr = reply->error();
    const QString contentRange = QString::fromLatin1(reply->rawHeader("Content-Range"));
    reply->readAll();
    reply->deleteLater();
    if (netErr != QNetworkReply::NoError || status != 206
        || !contentRange.contains(QLatin1Char('/'))) return -1;
    bool okNum = false;
    const qint64 n = contentRange.section(QLatin1Char('/'), 1).trimmed().toLongLong(&okNum);
    if (!okNum || n <= 0) return -1;
    if (rangeSupported) *rangeSupported = true;
    return n;
}

ChunkedDownloader::Result downloadWhole(const QString& url, const QString& localPath,
                                        const QByteArray& userAgent,
                                        const ChunkedDownloader::ProgressFn& progress,
                                        const ChunkedDownloader::CancelFn& cancelled)
{
    ChunkedDownloader::Result result;
    QNetworkAccessManager nam;
    QNetworkReply* reply = nam.get(makeRequest(url, userAgent));
    QEventLoop loop;
    QSaveFile out(localPath);
    QString writeError;
    if (!out.open(QIODevice::WriteOnly)) {
        reply->abort(); reply->deleteLater();
        result.error = QStringLiteral("无法写入目标文件：%1").arg(localPath);
        return result;
    }
    QObject::connect(reply, &QNetworkReply::readyRead, reply, [reply, &out, &writeError] {
        if (!writeError.isEmpty()) return;
        const QByteArray chunk = reply->readAll();
        if (out.write(chunk) != chunk.size()) writeError = out.errorString();
    });
    QObject::connect(reply, &QNetworkReply::downloadProgress, reply,
                     [&progress](qint64 got, qint64 tot) { if (progress) progress(got, tot); });
    QObject::connect(reply, &QNetworkReply::finished, &loop, &QEventLoop::quit);
    loop.exec();
    const QByteArray rest = reply->readAll();
    if (!rest.isEmpty() && out.write(rest) != rest.size()) writeError = out.errorString();
    const int status = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
    const QNetworkReply::NetworkError netErr = reply->error();
    const QString netErrText = reply->errorString();
    reply->deleteLater();
    if (!writeError.isEmpty()) { out.cancelWriting();
        result.error = QStringLiteral("写入失败：%1").arg(writeError); return result; }
    if (cancelled && cancelled()) { out.cancelWriting();
        result.error = QStringLiteral("已取消"); return result; }
    if (netErr != QNetworkReply::NoError || status < 200 || status >= 300) {
        out.cancelWriting();
        result.error = QStringLiteral("下载失败（HTTP %1）：%2").arg(status).arg(netErrText);
        return result; }
    if (!out.commit()) { result.error = QStringLiteral("保存文件失败：%1").arg(out.errorString());
        return result; }
    result.ok = true;
    result.bytes = QFileInfo(localPath).size();
    result.segments = 1;
    result.usedRange = false;
    return result;
}

} // namespace

ChunkedDownloader::Result ChunkedDownloader::download(const QString& url,
                                                      const QString& localPath,
                                                      int parallel,
                                                      qint64 minChunkBytes,
                                                      const QByteArray& userAgent,
                                                      const ProgressFn& progress,
                                                      const CancelFn& cancelled)
{
    Result result;
    bool rangeSupported = false;
    const qint64 total = probeTotalLength(url, userAgent, &rangeSupported);
    const bool wantParallel = parallel > 1 && rangeSupported && total >= minChunkBytes;
    if (!wantParallel) return downloadWhole(url, localPath, userAgent, progress, cancelled);

    const int n = qBound(2, parallel, 8);
    const qint64 per = (total + n - 1) / n;
    QVector<QPair<qint64, qint64>> ranges;
    ranges.reserve(n);
    for (int i = 0; i < n; ++i) {
        const qint64 from = i * per;
        if (from >= total) break;
        ranges.append({from, qMin(total - 1, from + per - 1)});
    }

    struct Shared
    {
        QVector<SegmentResult> segs;
        std::atomic<qint64> received{0};
        std::atomic<int> done{0};
        std::atomic<bool> failed{false};
        QString firstError;
        QMutex mutex;
    };
    auto shared = std::make_shared<Shared>();
    shared->segs.resize(ranges.size());

    QNetworkAccessManager nam;
    QVector<QNetworkReply*> replies;
    QVector<QFile*> files;
    replies.reserve(ranges.size());
    files.reserve(ranges.size());

    for (int i = 0; i < ranges.size(); ++i) {
        const QString partPath = localPath + QStringLiteral(".part%1").arg(i);
        QNetworkRequest req = makeRequest(url, userAgent);
        req.setRawHeader("Range", QStringLiteral("bytes=%1-%2")
                                      .arg(ranges[i].first).arg(ranges[i].second).toUtf8());
        auto* file = new QFile(partPath);
        if (!file->open(QIODevice::WriteOnly | QIODevice::Truncate)) {
            delete file;
            shared->failed = true;
            shared->firstError = QStringLiteral("无法写入临时文件：%1").arg(partPath);
            break;
        }
        files.append(file);
        QNetworkReply* reply = nam.get(req);
        replies.append(reply);
        QObject::connect(reply, &QNetworkReply::readyRead, reply, [reply, file] {
            file->write(reply->readAll());
        });
        QObject::connect(reply, &QNetworkReply::finished, reply,
                         [reply, file, i, shared, total, &progress] {
            file->write(reply->readAll());
            file->flush();
            const qint64 got = file->size();
            file->close();
            SegmentResult sr;
            sr.bytes = got;
            const int status = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
            const QNetworkReply::NetworkError netErr = reply->error();
            if (netErr != QNetworkReply::NoError)
                sr.error = QStringLiteral("分段 %1 下载失败：%2").arg(i).arg(reply->errorString());
            else if (status != 206)
                sr.error = QStringLiteral("分段 %1 未按 Range 响应（HTTP %2）").arg(i).arg(status);
            else
                sr.ok = true;
            reply->deleteLater();
            QMutexLocker lock(&shared->mutex);
            shared->segs[i] = sr;
            shared->received += got;
            ++shared->done;
            if (!sr.ok && !shared->failed.exchange(true)) shared->firstError = sr.error;
            if (progress) progress(shared->received.load(), total);
        });
    }

    QEventLoop loop;
    QTimer poll;
    // 每 120ms 按「当前已写入字节」推进一次进度。
    // 🔴 2026-11-18：以前只在**每个分段完成**时投一次 progress，8 段并发时进度条
    //    只有 8 次跳变（0→12%→25%…），看着像卡死。这里在同一个 worker 线程里读
    //    各分段文件大小求和，得到真正平滑的进度（写和读同线程，无竞态）。
    QObject::connect(&poll, &QTimer::timeout, &loop,
                     [&loop, shared, &cancelled, &files, &progress, total,
                      want = ranges.size()] {
                         if (shared->done.load() >= want) { loop.quit(); return; }
                         if (shared->failed.load()) { loop.quit(); return; }
                         if (cancelled && cancelled()) { loop.quit(); return; }
                         if (progress && total > 0) {
                             qint64 got = 0;
                             for (QFile* f : files) {
                                 if (!f) continue;
                                 f->flush();          // 让 size() 反映最新写入
                                 got += f->size();
                             }
                             if (got > total) got = total;
                             progress(got, total);
                         }
                     });
    poll.start(120);
    if (shared->done.load() < ranges.size() && !shared->failed.load()
        && !(cancelled && cancelled())) loop.exec();
    poll.stop();
    for (QFile* f : files) delete f;

    const bool wasCancelled = cancelled && cancelled();
    if (shared->failed.load() || wasCancelled) {
        for (QNetworkReply* r : replies) r->abort();
        for (int i = 0; i < ranges.size(); ++i)
            QFile::remove(localPath + QStringLiteral(".part%1").arg(i));
        result.error = wasCancelled ? QStringLiteral("已取消") : shared->firstError;
        return result;
    }

    QSaveFile out(localPath);
    if (!out.open(QIODevice::WriteOnly)) {
        for (int i = 0; i < ranges.size(); ++i)
            QFile::remove(localPath + QStringLiteral(".part%1").arg(i));
        result.error = QStringLiteral("无法写入目标文件：%1").arg(localPath);
        return result;
    }
    qint64 written = 0;
    for (int i = 0; i < ranges.size(); ++i) {
        QFile part(localPath + QStringLiteral(".part%1").arg(i));
        if (!part.open(QIODevice::ReadOnly)) {
            out.cancelWriting();
            for (int j = 0; j < ranges.size(); ++j)
                QFile::remove(localPath + QStringLiteral(".part%1").arg(j));
            result.error = QStringLiteral("临时分段缺失：%1").arg(i);
            return result;
        }
        while (!part.atEnd()) {
            const QByteArray chunk = part.read(1 << 20);
            if (chunk.isEmpty()) break;
            if (out.write(chunk) != chunk.size()) {
                out.cancelWriting();
                part.close();
                for (int j = 0; j < ranges.size(); ++j)
                    QFile::remove(localPath + QStringLiteral(".part%1").arg(j));
                result.error = QStringLiteral("拼接写入失败：%1").arg(out.errorString());
                return result;
            }
            written += chunk.size();
        }
        part.close();
    }
    if (!out.commit()) {
        for (int i = 0; i < ranges.size(); ++i)
            QFile::remove(localPath + QStringLiteral(".part%1").arg(i));
        result.error = QStringLiteral("保存文件失败：%1").arg(out.errorString());
        return result;
    }
    for (int i = 0; i < ranges.size(); ++i)
        QFile::remove(localPath + QStringLiteral(".part%1").arg(i));
    if (written != total) {
        result.error = QStringLiteral("拼接后长度不符（期望 %1，实际 %2）").arg(total).arg(written);
        return result;
    }
    result.ok = true;
    result.bytes = written;
    result.segments = ranges.size();
    result.usedRange = true;
    return result;
}

} // namespace kc::net
