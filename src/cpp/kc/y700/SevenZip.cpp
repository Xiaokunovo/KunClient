// Y700 固件解压：7-Zip 可执行文件解析 / 安装包启动 / 解压（带进度与逐条目校验）。
// 移植自 Y700Remote（cold v3.2.3）A\aN.cs（7-Zip 安装与文件校验）与 B\BI.cs
// （`7z l -slt` 列表 → 磁盘/路径预检 → `7z x -bsp1` 解压 → 逐条目核对）。
#include "kc/y700/SevenZip.h"

#include "kc/root/Y700Resources.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QDir>
#include <QElapsedTimer>
#include <QFileInfo>
#include <QProcess>
#include <QRegularExpression>
#include <QStorageInfo>
#include <QStringList>
#include <QThread>
#include <QUuid>

#include <memory>

namespace kc::y700 {
namespace {

constexpr qint64 kDiskReserve = 1024LL * 1024 * 1024;   // 解压额外预留 1 GiB
constexpr int kListTimeoutMs = 10 * 60 * 1000;          // 列条目上限 10 分钟
constexpr int kExtractTimeoutMs = 6 * 60 * 60 * 1000;    // 解压上限 6 小时

QString bundleRoot(const QString& resourceRoot)
{
    if (!resourceRoot.trimmed().isEmpty()) return resourceRoot.trimmed();
    return QDir(QCoreApplication::applicationDirPath()).filePath(QStringLiteral("y700root"));
}

QString programFiles7z()
{
    const QString path = QStringLiteral("C:/Program Files/7-Zip/7z.exe");
    return QFileInfo::exists(path) ? path : QString();
}

bool fail(QString* error, const QString& message)
{
    if (error) *error = message;
    return false;
}

QString randomPassword()
{
    return QUuid::createUuid().toString(QUuid::WithoutBraces).remove(QLatin1Char('-'));
}

/// 用 QProcess 跑 7z 并收集合并输出。onChunk 用于解压时解析百分比。
bool run7z(const QString& exePath, const QStringList& arguments, int timeoutMs,
           std::atomic_bool* cancelled,
           const std::function<void(const QString&)>& onChunk, QString* output,
           int* exitCode, QString* error)
{
    QProcess process;
    process.setProgram(exePath);
    process.setArguments(arguments);
    process.setWorkingDirectory(QFileInfo(exePath).absolutePath());
    process.setProcessChannelMode(QProcess::MergedChannels);
    process.start();
    if (!process.waitForStarted(10000)) {
        return fail(error, QStringLiteral("无法启动 7-Zip：%1").arg(exePath));
    }
    QByteArray buffer;
    QElapsedTimer timer;
    timer.start();
    QString lastError;
    while (true) {
        if (cancelled && cancelled->load(std::memory_order_relaxed)) {
            process.kill();
            process.waitForFinished(3000);
            return fail(error, QStringLiteral("已取消解压。"));
        }
        if (timer.elapsed() > timeoutMs) {
            process.kill();
            process.waitForFinished(3000);
            return fail(error, QStringLiteral("7-Zip 操作超时。"));
        }
        if (!process.waitForReadyRead(200)) {
            if (process.state() == QProcess::NotRunning) break;
            continue;
        }
        const QByteArray chunk = process.readAll();
        buffer += chunk;
        if (onChunk && !chunk.isEmpty()) onChunk(QString::fromLocal8Bit(chunk));
    }
    process.waitForFinished(3000);
    buffer += process.readAll();
    if (output) *output = QString::fromLocal8Bit(buffer);
    if (exitCode) *exitCode = process.exitCode();
    if (process.exitStatus() != QProcess::NormalExit) {
        return fail(error, QStringLiteral("7-Zip 进程异常退出。"));
    }
    return true;
}

/// 解析 `7z l -slt -sccUTF-8` 输出。块之间空行分隔；只取含 "Path =" 的块。
bool parseListingImpl(const QString& text, QVector<SevenZipEntry>* entries, QString* error)
{
    if (!entries) return fail(error, QStringLiteral("内部错误：条目输出为空"));
    const QStringList lines = text.split(QRegularExpression(QStringLiteral("[\r\n]+")));
    SevenZipEntry current;
    bool haveCurrent = false;
    // 归档头块（"Path = <压缩包自身>" + "Type = 7z"）不是包内条目，必须跳过，
    // 否则它的绝对路径会被路径安全校验当成"包内绝对路径"而误报。
    bool archiveBlock = false;
    auto flush = [&]() {
        if (haveCurrent && !archiveBlock && !current.path.isEmpty()) {
            entries->append(current);
        }
        current = SevenZipEntry{};
        haveCurrent = false;
        archiveBlock = false;
    };
    for (const QString& raw : lines) {
        const QString line = raw.trimmed();
        if (line.isEmpty()) {
            flush();
            continue;
        }
        const int eq = line.indexOf(QLatin1Char('='));
        if (eq <= 0) continue;
        const QString key = line.left(eq).trimmed();
        const QString value = line.mid(eq + 1).trimmed();
        if (key == QStringLiteral("Type")) {
            archiveBlock = true;
        } else if (key == QStringLiteral("Path")) {
            flush();
            current.path = value;
            haveCurrent = true;
        } else if (key == QStringLiteral("Size")) {
            bool ok = false;
            const qint64 size = value.toLongLong(&ok);
            if (ok) current.size = size;
        } else if (key == QStringLiteral("Folder")) {
            if (value == QStringLiteral("+")) current.folder = true;
        } else if (key == QStringLiteral("Attributes")) {
            // 7-Zip 25/26 的 `-slt` 目录条目不输出 Folder 字段，而是
            // "Attributes = D..."；两种口径都要认。
            if (value.startsWith(QLatin1Char('D'))) current.folder = true;
        }
    }
    flush();
    if (entries->isEmpty()) {
        return fail(error, QStringLiteral("7-Zip 未列出任何条目：压缩包可能损坏。"));
    }
    return true;
}

/// 解压目标路径安全校验：相对路径、无穿越、无盘符、无非法字符。
bool isSafeArchivePathImpl(const QString& path, QString* error)
{
    if (path.isEmpty()) return true;
    QString normalized = path;
    normalized.replace(QLatin1Char('\\'), QLatin1Char('/'));
    if (normalized.startsWith(QLatin1Char('/')) || normalized.contains(QLatin1Char(':'))) {
        return fail(error, QStringLiteral("压缩包内含绝对路径条目，拒绝解压：%1").arg(path));
    }
    const QStringList segments = normalized.split(QLatin1Char('/'), Qt::SkipEmptyParts);
    static const QRegularExpression invalid(QStringLiteral("[<>:\"|?*\\x00-\\x1F]"));
    for (const QString& segment : segments) {
        if (segment == QStringLiteral("..") || segment == QStringLiteral(".")) {
            return fail(error, QStringLiteral("压缩包内含路径穿越条目，拒绝解压：%1").arg(path));
        }
        if (invalid.match(segment).hasMatch() || segment.endsWith(QLatin1Char('.'))
            || segment.endsWith(QLatin1Char(' '))) {
            return fail(error, QStringLiteral("压缩包内含非法文件名，拒绝解压：%1").arg(path));
        }
    }
    return true;
}

int percentFromChunkTail(const QString& accumulated)
{
    static const QRegularExpression re(QStringLiteral("(\\d+(?:[.,]\\d+)?)\\s*%"));
    int last = -1;
    auto it = re.globalMatch(accumulated);
    while (it.hasNext()) {
        const QRegularExpressionMatch match = it.next();
        QString digits = match.captured(1);
        digits.replace(QLatin1Char(','), QLatin1Char('.'));
        bool ok = false;
        const double value = digits.toDouble(&ok);
        if (ok) last = static_cast<int>(value);
    }
    return last < 0 ? -1 : qBound(0, last, 100);
}

} // namespace

// 公开的静态入口（单测用；实现留在匿名命名空间里，避免污染头文件之外的名字）。
bool SevenZip::parseListing(const QString& text, QVector<SevenZipEntry>* entries, QString* error)
{
    return parseListingImpl(text, entries, error);
}

bool SevenZip::isSafeArchivePath(const QString& path, QString* error)
{
    return isSafeArchivePathImpl(path, error);
}

QString SevenZip::defaultOutputDir()
{
    return QDir(QCoreApplication::applicationDirPath())
        .filePath(QStringLiteral("Y700Downloads/extracted"));
}

QString SevenZip::resolve(const QString& resourceRoot, QString* error)
{
    const QString root = bundleRoot(resourceRoot);
    // ① 随包便携版（免管理员、离线可用）：download/7zip/7z.exe + 7z.dll，
    //    按 manifest 校验（用 Y700Resources 统一口径）。
    kc::root::Y700Resources resources;
    QString resourceError;
    if (resources.load(root, &resourceError)) {
        QString verifyError;
        const QString exe = resources.resolve(QStringLiteral("download/7zip/7z.exe"),
                                              &verifyError);
        if (!exe.isEmpty()) {
            const QString dll = resources.resolve(QStringLiteral("download/7zip/7z.dll"),
                                                  &verifyError);
            if (dll.isEmpty()) {
                return fail(error, QStringLiteral("随包 7-Zip 组件缺失：%1").arg(verifyError)),
                       QString();
            }
            return exe;
        }
    }
    // ② 系统已安装的 7-Zip。
    const QString installed = programFiles7z();
    if (!installed.isEmpty()) return installed;
    // ③ 随包目录存在但 manifest 不可用（例如只拷了部分文件）：直接检查文件。
    const QString portable = QDir(root).filePath(QStringLiteral("download/7zip/7z.exe"));
    if (QFileInfo::exists(portable)
        && QFileInfo::exists(QDir(root).filePath(QStringLiteral("download/7zip/7z.dll")))) {
        return portable;
    }
    fail(error, QStringLiteral("未找到可用的 7-Zip：随包组件缺失，且系统未安装 7-Zip。"
                               "可在程序目录 y700root\\download\\7zip\\ 放 7z.exe + 7z.dll，"
                               "或点「安装 7-Zip」安装到系统。"));
    return QString();
}

bool SevenZip::launchInstaller(const QString& resourceRoot, QString* error)
{
    const QString root = bundleRoot(resourceRoot);
    kc::root::Y700Resources resources;
    QString resourceError;
    QString installer;
    if (resources.load(root, &resourceError)) {
        installer = resources.resolve(QStringLiteral("download/7z2603-x64.exe"), nullptr);
    }
    if (installer.isEmpty()) {
        const QString fallback = QDir(root).filePath(QStringLiteral("download/7z2603-x64.exe"));
        if (QFileInfo::exists(fallback)) installer = fallback;
    }
    if (installer.isEmpty()) {
        return fail(error, QStringLiteral("随包 7-Zip 安装包缺失（y700root\\download\\7z2603-x64.exe）。"));
    }
    // 原工具行为：打开安装窗口由用户点击安装（不静默安装）。
    if (!QProcess::startDetached(installer, QStringList(),
                                 QFileInfo(installer).absolutePath())) {
        return fail(error, QStringLiteral("无法打开 7-Zip 安装窗口：%1").arg(installer));
    }
    return true;
}

bool SevenZip::extract(const QString& resourceRoot, const QString& archivePath,
                       const QString& outputParentDir, std::atomic_bool* cancelled,
                       const std::function<void(int)>& onProgress,
                       const std::function<void(const QString&)>& log,
                       QString* outDir, QString* error)
{
    const QFileInfo archiveInfo(archivePath);
    if (!archiveInfo.exists() || !archiveInfo.isFile() || archiveInfo.size() <= 0) {
        return fail(error, QStringLiteral("压缩包不存在或为空：%1").arg(archivePath));
    }
    const QString sevenZip = resolve(resourceRoot, error);
    if (sevenZip.isEmpty()) return false;
    if (log) {
        log(QStringLiteral("使用 7-Zip：%1").arg(QDir::toNativeSeparators(sevenZip)));
        log(QStringLiteral("检查所选压缩包：%1").arg(QDir::toNativeSeparators(archivePath)));
    }
    if (onProgress) onProgress(0);
    const QString password = randomPassword();
    QString listing;
    int exitCode = -1;
    if (!run7z(sevenZip,
               {QStringLiteral("l"), QStringLiteral("-slt"), QStringLiteral("-sccUTF-8"),
                QLatin1String("-p") + password, QStringLiteral("--"), archivePath},
               kListTimeoutMs, cancelled, {}, &listing, &exitCode, error)) {
        return false;
    }
    if (exitCode != 0) {
        return fail(error, QStringLiteral("7-Zip 无法列出压缩包（退出码 %1），包可能损坏或加密。")
                               .arg(exitCode));
    }
    QVector<SevenZipEntry> entries;
    if (!parseListingImpl(listing, &entries, error)) return false;

    qint64 totalBytes = 0;
    QVector<SevenZipEntry> files;
    for (const SevenZipEntry& entry : entries) {
        if (!isSafeArchivePathImpl(entry.path, error)) return false;
        if (entry.folder) continue;
        totalBytes += qMax<qint64>(0, entry.size);
        files.append(entry);
    }
    if (files.isEmpty()) {
        return fail(error, QStringLiteral("压缩包里没有文件条目。"));
    }
    if (log) {
        log(QStringLiteral("压缩包共 %1 个文件，解压后约 %2 字节。")
                .arg(files.size()).arg(totalBytes));
    }

    QString parent = outputParentDir.trimmed();
    if (parent.isEmpty()) parent = defaultOutputDir();
    parent = QDir::cleanPath(parent);
    if (!QDir().mkpath(parent)) {
        return fail(error, QStringLiteral("无法创建解压目录：%1").arg(parent));
    }
    const QStorageInfo storage(parent);
    if (storage.isValid() && storage.bytesAvailable() > 0
        && storage.bytesAvailable() < totalBytes + kDiskReserve) {
        return fail(error,
                    QStringLiteral("解压磁盘空间不足：至少还需 %1 GiB 空闲。")
                        .arg((totalBytes + kDiskReserve) / 1024.0 / 1024.0 / 1024.0, 0, 'f', 1));
    }

    const QString folderName =
        QStringLiteral("解压_%1_%2")
            .arg(QDateTime::currentDateTime().toString(QStringLiteral("yyyyMMdd_HHmmss")),
                 QUuid::createUuid().toString(QUuid::WithoutBraces).left(8));
    const QString targetDir = QDir(parent).filePath(folderName);
    if (!QDir().mkpath(targetDir)) {
        return fail(error, QStringLiteral("无法创建解压目录：%1").arg(targetDir));
    }
    if (log) log(QStringLiteral("正在解压到：%1").arg(QDir::toNativeSeparators(targetDir)));

    QString accumulated;
    int lastPercent = 0;
    const auto onChunk = [&](const QString& chunk) {
        accumulated += chunk;
        if (accumulated.size() > 8192) accumulated = accumulated.right(8192);
        const int percent = percentFromChunkTail(accumulated);
        if (percent >= 0 && percent != lastPercent) {
            lastPercent = percent;
            if (onProgress) onProgress(qMin(99, percent));
        }
    };
    QString extractOutput;
    if (!run7z(sevenZip,
               {QStringLiteral("x"), QStringLiteral("-y"), QStringLiteral("-bsp1"),
                QStringLiteral("-sccUTF-8"), QLatin1String("-p") + password,
                QLatin1String("-o") + targetDir, QStringLiteral("--"), archivePath},
               kExtractTimeoutMs, cancelled, onChunk, &extractOutput, &exitCode, error)) {
        return false;
    }
    if (exitCode != 0) {
        return fail(error, QStringLiteral("7-Zip 未正常完成（退出码 %1），请检查压缩包是否完整或加密。")
                               .arg(exitCode));
    }

    // 逐条目核对：存在 + 大小一致（原工具同口径）。
    for (const SevenZipEntry& entry : files) {
        QString relative = entry.path;
        relative.replace(QLatin1Char('\\'), QLatin1Char('/'));
        const QString target = QDir(targetDir).filePath(relative);
        const QFileInfo info(target);
        if (!info.exists() || !info.isFile()) {
            return fail(error, QStringLiteral("解压结果缺失：%1").arg(entry.path));
        }
        if (entry.size >= 0 && info.size() != entry.size) {
            return fail(error, QStringLiteral("解压结果大小不符：%1（期望 %2 / 实际 %3）")
                                   .arg(entry.path).arg(entry.size).arg(info.size()));
        }
    }
    if (onProgress) onProgress(100);
    if (outDir) *outDir = QDir::toNativeSeparators(targetDir);
    if (log) log(QStringLiteral("解压完成，包内目录已保留：%1")
                     .arg(QDir::toNativeSeparators(targetDir)));
    return true;
}

} // namespace kc::y700
