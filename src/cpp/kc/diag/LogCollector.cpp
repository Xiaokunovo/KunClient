#include "kc/diag/LogCollector.h"

#include "kc/diag/SessionLog.h"

#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>

namespace kc::diag {
namespace {

constexpr int kMaxNoteLength = 500;

} // namespace

QVector<LogFileItem> collectRecentLogs(const QString& dir, int maxFiles, qint64 maxTotalBytes)
{
    QVector<LogFileItem> out;
    if (maxFiles <= 0 || maxTotalBytes <= 0) return out;

    const QString d = dir.isEmpty() ? SessionLog::logDir() : dir;
    const QDir qdir(d);
    if (!qdir.exists()) return out;

    // 文件名即日期（session-YYYYMMDD.log）→ Name 排序 = 时间升序。
    const QFileInfoList infos =
        qdir.entryInfoList({ QStringLiteral("session-*.log") }, QDir::Files, QDir::Name);

    qint64 total = 0;
    for (int i = infos.size() - 1; i >= 0 && out.size() < maxFiles; --i) {
        const QFileInfo& fi = infos.at(i);
        const qint64 size = fi.size();
        if (size <= 0) continue;

        // 🔴 先按**文件大小**判预算，再决定读不读 —— 不要先 readAll() 再判。
        //    单个日志文件上限是 8MB（SessionLog 的封顶），而这里的总量预算可能只有
        //    2MB：先整包读进内存再发现超预算，等于凭空拷了一份 8MB 的临时副本，
        //    多份日志叠加时就是几十 MB 的无谓峰值（32 位进程/低配机上是真实 OOM 风险）。
        if (!out.isEmpty() && total + size > maxTotalBytes) break;

        QFile f(fi.absoluteFilePath());
        if (!f.open(QIODevice::ReadOnly)) continue;

        // 只有「第一个（= 最新的）文件本身就超总预算」这一种情况会走到这里。
        // 此时**只读尾部** maxTotalBytes：日志价值在最近的部分，而全量读进来
        // 既浪费内存，最终也还是会被上层裁掉同样的字节。
        QByteArray content;
        if (out.isEmpty() && size > maxTotalBytes) {
            if (!f.seek(size - maxTotalBytes)) continue;
            content = f.read(maxTotalBytes);
        } else {
            content = f.readAll();
        }
        if (content.isEmpty()) continue;

        total += content.size();
        // 头部插入 → 最终顺序仍是时间升序（旧 → 新），开发者按顺序看。
        out.prepend({ fi.fileName(), content });
    }
    return out;
}

QJsonObject buildPayload(const QVector<LogFileItem>& files, const QString& build,
                         const QJsonObject& meta, const QString& note)
{
    QJsonObject root;
    root.insert(QStringLiteral("build"), build.left(40));
    root.insert(QStringLiteral("note"), note.left(kMaxNoteLength));
    root.insert(QStringLiteral("meta"), meta);

    QJsonArray arr;
    for (const LogFileItem& item : files) {
        QJsonObject fo;
        fo.insert(QStringLiteral("name"), item.name.left(64));
        fo.insert(QStringLiteral("size"), item.content.size());
        fo.insert(QStringLiteral("content"),
                  QString::fromLatin1(item.content.toBase64()));
        arr.append(fo);
    }
    root.insert(QStringLiteral("files"), arr);
    return root;
}

} // namespace kc::diag
