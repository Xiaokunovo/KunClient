// ChunkedDownloader 手动验证工具（需要网络，不进 ctest 默认集合）
//   chunk-dl-test <url> <outPath> <parallel> [minChunkBytes]
#include "kc/net/ChunkedDownloader.h"

#include <QCoreApplication>
#include <QElapsedTimer>
#include <QFileInfo>
#include <QTextStream>

int main(int argc, char** argv)
{
    QCoreApplication app(argc, argv);
    QTextStream out(stdout);
    const QStringList args = app.arguments();
    if (args.size() < 4) {
        out << "usage: chunk-dl-test <url> <outPath> <parallel> [minChunk]\n";
        return 2;
    }
    const QString url = args.at(1);
    const QString path = args.at(2);
    const int parallel = args.at(3).toInt();
    const qint64 minChunk = args.size() > 4 ? args.at(4).toLongLong() : 1024 * 1024;

    QElapsedTimer timer;
    timer.start();
    qint64 lastReport = 0;
    const auto result = kc::net::ChunkedDownloader::download(
        url, path, parallel, minChunk, QByteArrayLiteral("KunClient/2.1.4"),
        [&out, &lastReport, &timer](qint64 got, qint64 total) {
            if (got - lastReport < 512 * 1024 && got != total) return;
            lastReport = got;
            const qint64 ms = timer.elapsed();
            const double kbps = ms > 0 ? (got / 1024.0) / (ms / 1000.0) : 0.0;
            out << QStringLiteral("progress %1/%2 KB  %3 KB/s\n")
                       .arg(got / 1024).arg(total / 1024).arg(kbps, 0, 'f', 0);
            out.flush();
        },
        nullptr);
    const qint64 ms = timer.elapsed();
    const double kbps = ms > 0 ? (result.bytes / 1024.0) / (ms / 1000.0) : 0.0;
    out << QStringLiteral("ok=%1 bytes=%2 segments=%3 usedRange=%4 elapsed=%5ms speed=%6 KB/s err=%7\n")
               .arg(result.ok ? 1 : 0).arg(result.bytes).arg(result.segments)
               .arg(result.usedRange ? 1 : 0).arg(ms).arg(kbps, 0, 'f', 0).arg(result.error);
    out.flush();
    if (!result.ok) return 1;
    out << QStringLiteral("size-on-disk=%1\n").arg(QFileInfo(path).size());
    return 0;
}
