#include "kc/mtk/MtkFirmware.h"

#include "kc/mtk/MtkBackup.h"
#include "kc/mtk/ScatterParser.h"
#include "oplus/OfpExtractor.h"
#include "storage/PayloadParser.h"
#include "storage/SparseImage.h"

#include <QDir>
#include <QDirIterator>
#include <QFile>
#include <QFileInfo>
#include <QHash>
#include <QSet>
#include <QTemporaryDir>
#include <QtEndian>

#include <zlib.h>

#include <algorithm>
#include <cstring>
#include <limits>

namespace kc::mtk {
namespace {

constexpr char kSparseMagic[4] = {
    static_cast<char>(0x3A), static_cast<char>(0xFF),
    static_cast<char>(0x26), static_cast<char>(0xED),
};

quint16 le16(const QByteArray& data, qsizetype offset)
{
    if (offset < 0 || offset + 2 > data.size()) return 0;
    return qFromLittleEndian<quint16>(reinterpret_cast<const uchar*>(data.constData() + offset));
}

quint32 le32(const QByteArray& data, qsizetype offset)
{
    if (offset < 0 || offset + 4 > data.size()) return 0;
    return qFromLittleEndian<quint32>(reinterpret_cast<const uchar*>(data.constData() + offset));
}

quint64 le64(const QByteArray& data, qsizetype offset)
{
    if (offset < 0 || offset + 8 > data.size()) return 0;
    return qFromLittleEndian<quint64>(reinterpret_cast<const uchar*>(data.constData() + offset));
}

QString normalizedPath(const QString& path)
{
    QString result = path;
    result.replace(QLatin1Char('\\'), QLatin1Char('/'));
    return result;
}

bool isSparseFile(const QString& path)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) return false;
    const QByteArray bytes = file.read(4);
    return bytes.size() == 4 && std::memcmp(bytes.constData(), kSparseMagic, 4) == 0;
}

QString groupOf(const QString& name)
{
    const QString lower = name.trimmed().toLower();
    if (lower == QStringLiteral("pgpt") || lower == QStringLiteral("sgpt")
        || lower == QStringLiteral("gpt")) {
        return QStringLiteral("gpt");
    }
    if (lower == QStringLiteral("preloader") || lower == QStringLiteral("preloader_a")
        || lower == QStringLiteral("preloader_b")) {
        return QStringLiteral("preloader");
    }
    if (lower == QStringLiteral("lk") || lower == QStringLiteral("bootloader")
        || lower == QStringLiteral("bootloader_a") || lower == QStringLiteral("bootloader_b")) {
        return QStringLiteral("bootloader");
    }
    const QString group = MtkBackup::groupOf(name);
    if (group == QStringLiteral("critical") || group == QStringLiteral("boot")
        || group == QStringLiteral("system") || group == QStringLiteral("modem")
        || group == QStringLiteral("userdata")) {
        return group;
    }
    return QStringLiteral("other");
}

bool isLogicalPartition(const QString& name)
{
    static const QStringList logical = {
        QStringLiteral("system"), QStringLiteral("system_ext"), QStringLiteral("vendor"),
        QStringLiteral("product"), QStringLiteral("odm"), QStringLiteral("system_dlkm"),
        QStringLiteral("vendor_dlkm"), QStringLiteral("odm_dlkm"),
    };
    const QString lower = name.trimmed().toLower();
    return logical.contains(lower) || lower.startsWith(QStringLiteral("my_"));
}

QString riskOf(const QString& name, const QString& group)
{
    if (group == QStringLiteral("preloader") || group == QStringLiteral("bootloader")
        || group == QStringLiteral("gpt") || MtkBackup::isCritical(name)) {
        return QStringLiteral("high");
    }
    if (group == QStringLiteral("boot") || group == QStringLiteral("system")
        || group == QStringLiteral("modem")) {
        return QStringLiteral("medium");
    }
    return QStringLiteral("low");
}

QString findScatterOptional(const QString& directory)
{
    QStringList candidates;
    QDirIterator it(directory, QStringList(),
                    QDir::Files | QDir::NoSymLinks, QDirIterator::Subdirectories);
    while (it.hasNext()) {
        const QString path = it.next();
        const QString name = normalizedPath(QFileInfo(path).fileName()).toLower();
        if (name.endsWith(QStringLiteral(".txt")) && name.contains(QStringLiteral("scatter"))) {
            candidates.append(path);
            if (candidates.size() > 20) break;
        }
    }
    if (candidates.isEmpty()) return {};
    std::sort(candidates.begin(), candidates.end(),
              [](const QString& a, const QString& b) {
                  const bool aPrimary = QFileInfo(a).fileName().compare(
                      QStringLiteral("scatter.txt"), Qt::CaseInsensitive) == 0;
                  const bool bPrimary = QFileInfo(b).fileName().compare(
                      QStringLiteral("scatter.txt"), Qt::CaseInsensitive) == 0;
                  if (aPrimary != bPrimary) return aPrimary;
                  return a.size() < b.size();
              });
    return candidates.first();
}

QString findPayload(const QString& directory)
{
    QDirIterator it(directory, QStringList(),
                    QDir::Files | QDir::NoSymLinks, QDirIterator::Subdirectories);
    while (it.hasNext()) {
        const QString path = it.next();
        if (QFileInfo(path).fileName().compare(QStringLiteral("payload.bin"),
                                               Qt::CaseInsensitive) == 0) {
            return path;
        }
    }
    return {};
}

QString findImage(const QString& directory, const QString& fileName, const QString& name)
{
    QStringList wanted;
    if (!fileName.trimmed().isEmpty()) wanted.append(fileName);
    wanted.append(name + QStringLiteral(".img"));
    wanted.append(name + QStringLiteral(".bin"));
    if (!fileName.trimmed().isEmpty()) wanted.append(fileName + QStringLiteral(".img"));

    const QStringList files = QDir(directory).entryList(QDir::Files | QDir::NoSymLinks);
    for (const QString& candidate : wanted) {
        if (candidate.trimmed().isEmpty()) continue;
        const QString base = normalizedPath(QFileInfo(candidate).fileName());
        if (base.isEmpty()) continue;
        const QString path = QDir(directory).absoluteFilePath(base);
        if (QFileInfo(path).isFile()) return path;
        for (const QString& file : files) {
            if (file.compare(base, Qt::CaseInsensitive) == 0) {
                return QDir(directory).absoluteFilePath(file);
            }
        }
    }
    return {};
}

bool makeFirmwareItem(const QString& imagePath, const QString& name, quint64 partitionSize,
                      quint64 start, const QString& region, bool isDownload,
                      const QString& tempDirectory, int index,
                      FirmwareItem* item, QString* error)
{
    if (!item) {
        if (error) *error = QStringLiteral("固件条目输出参数为空");
        return false;
    }
    *item = {};

    const bool sparse = isSparseFile(imagePath);
    QString image = imagePath;
    quint64 size = static_cast<quint64>(QFileInfo(imagePath).size());
    if (sparse) {
        QFile source(imagePath);
        if (!source.open(QIODevice::ReadOnly)) {
            if (error) *error = QStringLiteral("无法打开 sparse 镜像：%1").arg(imagePath);
            return false;
        }
        const QString rawName = QStringLiteral("%1_%2.raw")
            .arg(index)
            .arg(MtkBackup::safeFilename(QFileInfo(imagePath).fileName()));
        const QString raw = QDir(tempDirectory).absoluteFilePath(rawName);
        QString expandError;
        if (!swt::edl::SparseImage::expandToFile(source, raw, &expandError)) {
            if (error) {
                *error = QStringLiteral("%1 sparse 展开失败：%2").arg(name, expandError);
            }
            return false;
        }
        image = raw;
        size = static_cast<quint64>(QFileInfo(raw).size());
        item->converted = true;
    }

    item->name = name;
    item->image = image;
    item->fileSize = size;
    item->partitionSize = partitionSize;
    item->start = start;
    item->region = region;
    item->group = groupOf(name);
    item->risk = riskOf(name, item->group);
    item->isDownload = isDownload;
    item->selected = isDownload;
    item->sparse = sparse;
    if (partitionSize != 0 && size > partitionSize) {
        item->error = QStringLiteral("镜像大于分区");
    }
    return true;
}

void applyDefaults(FirmwarePackage* package)
{
    static const QStringList selectedGroups = {
        QStringLiteral("boot"), QStringLiteral("system"), QStringLiteral("modem"),
    };
    for (FirmwareItem& item : package->items) {
        item.selected = selectedGroups.contains(item.group);
    }
    if (package->sourceKind.startsWith(QStringLiteral("payload"))
        || package->sourceKind.startsWith(QStringLiteral("ofp"))) {
        for (FirmwareItem& item : package->items) {
            item.logical = isLogicalPartition(item.name);
            if (item.logical) item.selected = false;
        }
    }
}

// ── ZIP64 中央目录 ────────────────────────────────────────────────────────────
//
// kc::tools::ZipReader 刻意拒绝 ZIP64（平台工具包用不到），而 MTK 线刷包的
// super/system 镜像经常 > 4 GiB，因此这里单独实现一份流式读取：
//  · 只读中央目录，本地头只用来定位数据区；
//  · deflate 走 zlib 的 raw inflate，输出流式落盘，不把整个条目读进内存；
//  · 每个条目按 CRC-32 + 解压后长度校验，坏包不落半截文件。

struct CentralEntry {
    QString name;
    quint32 crc = 0;
    quint64 compressedSize = 0;
    quint64 uncompressedSize = 0;
    quint16 method = 0;
    quint16 flags = 0;
    quint64 localOffset = 0;
    bool isDir = false;
};

bool readCentralDirectory(QFile& file, QVector<CentralEntry>* entries, QString* error)
{
    if (!entries) {
        if (error) *error = QStringLiteral("ZIP 条目输出参数为空");
        return false;
    }
    entries->clear();
    const qint64 size = file.size();
    const qint64 back = qMin<qint64>(size, 22 + 65535);
    if (back < 22) {
        if (error) *error = QStringLiteral("ZIP 文件太短");
        return false;
    }
    QByteArray tail;
    if (!file.seek(size - back) || (tail = file.read(back)).size() != back) {
        if (error) *error = QStringLiteral("读取 ZIP 尾目录失败");
        return false;
    }

    qsizetype pos = -1;
    for (qsizetype i = tail.size() - 22; i >= 0; --i) {
        if (le32(tail, i) == 0x06054b50U) { pos = i; break; }
    }
    if (pos < 0) {
        if (error) *error = QStringLiteral("找不到 ZIP EOCD（可能不是 ZIP 或注释损坏）");
        return false;
    }
    const qint64 eocdOffset = size - back + pos;
    const quint16 diskNo = le16(tail, pos + 4);
    const quint16 cdDisk = le16(tail, pos + 6);
    const quint16 entriesDisk16 = le16(tail, pos + 8);
    const quint16 entries16 = le16(tail, pos + 10);
    const quint32 cdSize32 = le32(tail, pos + 12);
    const quint32 cdOffset32 = le32(tail, pos + 16);

    quint64 entryCount = entries16;
    quint64 cdSize = cdSize32;
    quint64 cdOffset = cdOffset32;
    const bool zip64 = entries16 == 0xFFFF || entriesDisk16 == 0xFFFF
        || diskNo == 0xFFFF || cdDisk == 0xFFFF
        || cdSize32 == 0xFFFFFFFFU || cdOffset32 == 0xFFFFFFFFU;
    if (zip64) {
        const qint64 locatorPos = eocdOffset - 20;
        if (locatorPos < 0) {
            if (error) *error = QStringLiteral("ZIP64 定位记录缺失");
            return false;
        }
        QByteArray locator;
        if (!file.seek(locatorPos) || (locator = file.read(20)).size() != 20
            || le32(locator, 0) != 0x07064b50U) {
            if (error) *error = QStringLiteral("ZIP64 定位记录无效");
            return false;
        }
        const quint64 zip64Offset = le64(locator, 8);
        QByteArray zip64Eocd;
        if (!file.seek(static_cast<qint64>(zip64Offset))
            || (zip64Eocd = file.read(56)).size() != 56
            || le32(zip64Eocd, 0) != 0x06064b50U) {
            if (error) *error = QStringLiteral("ZIP64 EOCD 无效");
            return false;
        }
        entryCount = le64(zip64Eocd, 32);
        cdSize = le64(zip64Eocd, 40);
        cdOffset = le64(zip64Eocd, 48);
    }

    if (cdOffset > static_cast<quint64>(size)
        || cdSize > static_cast<quint64>(size) - cdOffset
        || entryCount > 1000000) {
        if (error) *error = QStringLiteral("ZIP 中央目录范围异常");
        return false;
    }
    QByteArray directory;
    if (!file.seek(static_cast<qint64>(cdOffset))
        || (directory = file.read(static_cast<qint64>(cdSize))).size()
               != static_cast<qsizetype>(cdSize)) {
        if (error) *error = QStringLiteral("读取 ZIP 中央目录失败");
        return false;
    }

    qsizetype cursor = 0;
    for (quint64 i = 0; i < entryCount; ++i) {
        if (cursor + 46 > directory.size() || le32(directory, cursor) != 0x02014b50U) {
            if (error) *error = QStringLiteral("ZIP 中央目录条目 %1 损坏").arg(i);
            return false;
        }
        const quint16 flags = le16(directory, cursor + 8);
        const quint16 method = le16(directory, cursor + 10);
        const quint32 crc32Value = le32(directory, cursor + 16);
        const quint32 compressed32 = le32(directory, cursor + 20);
        const quint32 uncompressed32 = le32(directory, cursor + 24);
        const quint16 nameLength = le16(directory, cursor + 28);
        const quint16 extraLength = le16(directory, cursor + 30);
        const quint16 commentLength = le16(directory, cursor + 32);
        const quint16 diskStart16 = le16(directory, cursor + 34);
        const quint32 externalAttributes = le32(directory, cursor + 38);
        const quint32 localOffset32 = le32(directory, cursor + 42);

        const qsizetype nameOffset = cursor + 46;
        const qsizetype next = nameOffset + nameLength + extraLength + commentLength;
        if (next > directory.size()) {
            if (error) *error = QStringLiteral("ZIP 中央目录条目 %1 字符串越界").arg(i);
            return false;
        }
        const QByteArray nameBytes = directory.mid(nameOffset, nameLength);
        const QByteArray extra = directory.mid(nameOffset + nameLength, extraLength);
        QString name = QString::fromUtf8(nameBytes);
        name.replace(QLatin1Char('\\'), QLatin1Char('/'));
        if (name.isEmpty()) {
            if (error) *error = QStringLiteral("ZIP 中央目录条目 %1 名字为空").arg(i);
            return false;
        }

        quint64 compressedSize = compressed32;
        quint64 uncompressedSize = uncompressed32;
        quint64 localOffset = localOffset32;
        quint32 diskStart = diskStart16;
        qsizetype extraCursor = 0;
        while (extraCursor + 4 <= extra.size()) {
            const quint16 id = le16(extra, extraCursor);
            const quint16 length = le16(extra, extraCursor + 2);
            extraCursor += 4;
            if (extraCursor + length > extra.size()) break;
            if (id == 0x0001) {
                qsizetype p = extraCursor;
                const qsizetype end = extraCursor + length;
                if (uncompressed32 == 0xFFFFFFFFU && p + 8 <= end) {
                    uncompressedSize = le64(extra, p); p += 8;
                }
                if (compressed32 == 0xFFFFFFFFU && p + 8 <= end) {
                    compressedSize = le64(extra, p); p += 8;
                }
                if (localOffset32 == 0xFFFFFFFFU && p + 8 <= end) {
                    localOffset = le64(extra, p); p += 8;
                }
                if (diskStart16 == 0xFFFF && p + 4 <= end) {
                    diskStart = le32(extra, p); p += 4;
                }
            }
            extraCursor += length;
        }
        if (diskStart != 0) {
            if (error) *error = QStringLiteral("不支持分卷 ZIP：%1").arg(name);
            return false;
        }

        CentralEntry entry;
        entry.name = name;
        entry.crc = crc32Value;
        entry.compressedSize = compressedSize;
        entry.uncompressedSize = uncompressedSize;
        entry.method = method;
        entry.flags = flags;
        entry.localOffset = localOffset;
        entry.isDir = name.endsWith(QLatin1Char('/'))
            || (externalAttributes & 0x10U) != 0;
        entries->append(entry);
        cursor = next;
    }
    return true;
}

bool safeRelativePath(const QString& raw, QString* relative, QString* error)
{
    QString name = normalizedPath(raw);
    while (name.startsWith(QLatin1Char('/'))) name.remove(0, 1);
    if (name.isEmpty() || QDir::isAbsolutePath(name) || name.contains(QLatin1Char(':'))) {
        if (error) *error = QStringLiteral("ZIP 条目路径不安全：%1").arg(raw);
        return false;
    }
    const QStringList parts = name.split(QLatin1Char('/'), Qt::SkipEmptyParts);
    for (const QString& part : parts) {
        if (part == QStringLiteral(".") || part == QStringLiteral("..")) {
            if (error) *error = QStringLiteral("ZIP 条目包含路径穿越：%1").arg(raw);
            return false;
        }
        for (const QChar ch : part) {
            if (ch < QLatin1Char(' ') || ch == QChar(0x7F)) {
                if (error) *error = QStringLiteral("ZIP 条目包含控制字符：%1").arg(raw);
                return false;
            }
        }
    }
    if (relative) *relative = parts.join(QLatin1Char('/'));
    return true;
}

struct Inflater {
    z_stream stream{};
    bool active = false;

    ~Inflater() { if (active) inflateEnd(&stream); }

    bool start()
    {
        active = inflateInit2(&stream, -MAX_WBITS) == Z_OK;
        return active;
    }
};

bool extractZipEntries(QFile& zip, const QVector<CentralEntry>& entries,
                       const QString& destination, const QStringList& filter,
                       bool flatten, QStringList* extracted, QString* error)
{
    const auto fail = [&](const QString& message) {
        if (error) *error = message;
        return false;
    };

    for (const CentralEntry& entry : entries) {
        const QString base = normalizedPath(QFileInfo(entry.name).fileName()).toLower();
        if (!filter.isEmpty()
            && !filter.contains(base, Qt::CaseInsensitive)) {
            continue;
        }
        if (entry.isDir || base.isEmpty()) continue;

        QString relative;
        if (!safeRelativePath(entry.name, &relative, error)) return false;
        if (flatten) relative = filter.isEmpty() ? QFileInfo(entry.name).fileName() : filter.first();
        if (!safeRelativePath(relative, &relative, error)) return false;

        const QString outputPath = QDir(destination).absoluteFilePath(relative);
        if (!QDir().mkpath(QFileInfo(outputPath).absolutePath())) {
            return fail(QStringLiteral("无法创建解压目录：%1")
                            .arg(QFileInfo(outputPath).absolutePath()));
        }

        QByteArray local;
        if (!zip.seek(static_cast<qint64>(entry.localOffset))
            || (local = zip.read(30)).size() != 30
            || le32(local, 0) != 0x04034b50U) {
            return fail(QStringLiteral("ZIP 条目本地头损坏：%1").arg(entry.name));
        }
        const quint64 dataOffset = entry.localOffset + 30 + le16(local, 26) + le16(local, 28);
        if (dataOffset > static_cast<quint64>(zip.size())
            || entry.compressedSize > static_cast<quint64>(zip.size()) - dataOffset) {
            return fail(QStringLiteral("ZIP 条目数据越界：%1").arg(entry.name));
        }
        if (entry.method != 0 && entry.method != 8) {
            return fail(QStringLiteral("不支持的 ZIP 压缩方式 %1：%2")
                            .arg(entry.method).arg(entry.name));
        }
        if (!zip.seek(static_cast<qint64>(dataOffset))) {
            return fail(QStringLiteral("定位 ZIP 条目数据失败：%1").arg(entry.name));
        }

        QFile out(outputPath);
        if (!out.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
            return fail(QStringLiteral("无法写入解压文件 %1：%2")
                            .arg(QDir::toNativeSeparators(outputPath), out.errorString()));
        }

        uLong crc = crc32(0L, Z_NULL, 0);
        quint64 producedTotal = 0;
        bool ok = true;

        if (entry.method == 0) {
            QByteArray buffer(256 * 1024, Qt::Uninitialized);
            quint64 remaining = entry.compressedSize;
            while (remaining > 0) {
                const qint64 want = static_cast<qint64>(
                    qMin<quint64>(remaining, static_cast<quint64>(buffer.size())));
                const qint64 got = zip.read(buffer.data(), want);
                if (got <= 0) { ok = false; break; }
                if (out.write(buffer.constData(), got) != got) { ok = false; break; }
                crc = crc32(crc, reinterpret_cast<const Bytef*>(buffer.constData()),
                            static_cast<uInt>(got));
                producedTotal += static_cast<quint64>(got);
                remaining -= static_cast<quint64>(got);
            }
        } else {
            Inflater inflater;
            if (!inflater.start()) {
                ok = false;
            } else {
                z_stream& stream = inflater.stream;
                QByteArray input(64 * 1024, Qt::Uninitialized);
                QByteArray output(256 * 1024, Qt::Uninitialized);
                quint64 inputRemaining = entry.compressedSize;
                bool streamEnd = false;

                const auto drain = [&]() {
                    const uInt produced = static_cast<uInt>(output.size()) - stream.avail_out;
                    if (produced == 0) return true;
                    if (out.write(output.constData(), static_cast<qint64>(produced))
                        != static_cast<qint64>(produced)) {
                        return false;
                    }
                    crc = crc32(crc, reinterpret_cast<const Bytef*>(output.constData()), produced);
                    producedTotal += produced;
                    return true;
                };

                while (!streamEnd && inputRemaining > 0) {
                    const qint64 want = static_cast<qint64>(
                        qMin<quint64>(inputRemaining, static_cast<quint64>(input.size())));
                    const qint64 got = zip.read(input.data(), want);
                    if (got <= 0) { ok = false; break; }
                    stream.next_in = reinterpret_cast<Bytef*>(input.data());
                    stream.avail_in = static_cast<uInt>(got);
                    inputRemaining -= static_cast<quint64>(got);

                    while (stream.avail_in > 0 && !streamEnd) {
                        stream.next_out = reinterpret_cast<Bytef*>(output.data());
                        stream.avail_out = static_cast<uInt>(output.size());
                        const int result = inflate(&stream, Z_NO_FLUSH);
                        if (!drain()) { ok = false; break; }
                        if (result == Z_STREAM_END) {
                            streamEnd = true;
                        } else if (result != Z_OK) {
                            ok = false;
                            break;
                        }
                    }
                    if (!ok) break;
                }
                // 最后一段可能刚好把所有输入吃完，再喂一次空输入让 zlib 收尾。
                for (int guard = 0; ok && !streamEnd && guard < 8; ++guard) {
                    stream.next_in = nullptr;
                    stream.avail_in = 0;
                    stream.next_out = reinterpret_cast<Bytef*>(output.data());
                    stream.avail_out = static_cast<uInt>(output.size());
                    const int result = inflate(&stream, Z_FINISH);
                    const bool wrote = drain();
                    if (!wrote) { ok = false; break; }
                    if (result == Z_STREAM_END) {
                        streamEnd = true;
                    } else if (result == Z_BUF_ERROR) {
                        break;
                    } else if (result != Z_OK) {
                        ok = false;
                        break;
                    }
                }
                if (!streamEnd) ok = false;
            }
        }

        out.flush();
        out.close();
        if (!ok || producedTotal != entry.uncompressedSize
            || static_cast<quint32>(crc) != entry.crc) {
            QFile::remove(outputPath);
            return fail(QStringLiteral("ZIP 条目解压校验失败：%1").arg(entry.name));
        }
        if (extracted) extracted->append(relative);
    }
    return true;
}

QStringList plannedGroups(const QString& mode)
{
    if (mode == QStringLiteral("repair")) {
        return { QStringLiteral("boot"), QStringLiteral("system"), QStringLiteral("modem") };
    }
    if (mode == QStringLiteral("full")) {
        return { QStringLiteral("boot"), QStringLiteral("system"), QStringLiteral("modem"),
                 QStringLiteral("bootloader") };
    }
    return { QStringLiteral("boot"), QStringLiteral("system"), QStringLiteral("modem"),
             QStringLiteral("bootloader"), QStringLiteral("preloader"),
             QStringLiteral("critical"), QStringLiteral("other"), QStringLiteral("gpt"),
             QStringLiteral("userdata") };
}

} // namespace

QString FirmwareItem::display() const
{
    return image.isEmpty() ? QString() : QFileInfo(image).fileName();
}

bool FirmwarePackage::load(const QString& path, FirmwarePackage* package, QString* error)
{
    const auto fail = [&](const QString& message) {
        if (error) *error = message;
        return false;
    };
    if (!package) return fail(QStringLiteral("固件包输出参数为空"));
    *package = {};

    auto temp = std::make_shared<QTemporaryDir>();
    if (!temp->isValid()) {
        return fail(QStringLiteral("无法创建固件解包临时目录"));
    }
    package->tempDir = temp;

    const QFileInfo fileInfo(path);
    const QString lower = path.toLower();
    QString directory = path;
    QString sourceKind = QStringLiteral("scatter");
    QString payloadSource;
    bool payloadLazy = false;
    QVector<FirmwareItem> lazyItems;

    if (lower.endsWith(QStringLiteral(".ofp")) && fileInfo.isFile()) {
        swt::edl::OfpExtractResult result;
        QString ofpError;
        if (!swt::edl::OfpExtractor::extract(path, temp->path(), &result, &ofpError)) {
            return fail(QStringLiteral("OFP 解包失败：%1").arg(ofpError));
        }
        directory = temp->path();
        sourceKind = QStringLiteral("ofp");
    } else if (fileInfo.isFile() && lower.endsWith(QStringLiteral(".zip"))) {
        QFile zip(path);
        if (!zip.open(QIODevice::ReadOnly)) {
            return fail(QStringLiteral("无法打开 ZIP：%1").arg(zip.errorString()));
        }
        QVector<CentralEntry> entries;
        QString zipError;
        if (!readCentralDirectory(zip, &entries, &zipError)) {
            return fail(QStringLiteral("ZIP 解析失败：%1").arg(zipError));
        }
        bool hasPayload = false;
        for (const CentralEntry& entry : entries) {
            if (normalizedPath(QFileInfo(entry.name).fileName())
                    .compare(QStringLiteral("payload.bin"), Qt::CaseInsensitive) == 0) {
                hasPayload = true;
                break;
            }
        }
        QString extractError;
        if (hasPayload) {
            QStringList extracted;
            if (!extractZipEntries(zip, entries, temp->path(),
                                   { QStringLiteral("payload.bin") }, true,
                                   &extracted, &extractError)) {
                return fail(extractError);
            }
            payloadSource = QDir(temp->path()).absoluteFilePath(
                extracted.isEmpty() ? QStringLiteral("payload.bin") : extracted.first());
            payloadLazy = true;
            sourceKind = QStringLiteral("payload-lazy");
        } else {
            if (!extractZipEntries(zip, entries, temp->path(), {}, false,
                                   nullptr, &extractError)) {
                return fail(extractError);
            }
            sourceKind = QStringLiteral("zip");
        }
        directory = temp->path();
    } else if (fileInfo.isFile() && lower.endsWith(QStringLiteral(".bin"))) {
        QFile file(path);
        QByteArray magic;
        if (!file.open(QIODevice::ReadOnly) || (magic = file.read(4)).size() != 4
            || magic != QByteArray("CrAU")) {
            return fail(QStringLiteral("不支持的固件文件"));
        }
        payloadSource = path;
        payloadLazy = true;
        sourceKind = QStringLiteral("payload-lazy");
    } else if (!fileInfo.isDir()) {
        return fail(QStringLiteral("固件路径不存在：%1").arg(path));
    } else {
        const QString foundPayload = findPayload(path);
        if (!foundPayload.isEmpty()) {
            payloadSource = foundPayload;
            payloadLazy = true;
            sourceKind = QStringLiteral("payload-lazy");
        }
    }

    if (payloadLazy) {
        swt::edl::PayloadInfo info;
        QString payloadError;
        if (!swt::edl::PayloadParser::inspect(payloadSource, &info, &payloadError)) {
            return fail(QStringLiteral("payload 解析失败：%1").arg(payloadError));
        }
        if (info.partitions.isEmpty()) {
            return fail(QStringLiteral("payload 里没有识别到分区"));
        }
        for (const swt::edl::PayloadPartitionInfo& part : info.partitions) {
            FirmwareItem item;
            item.name = part.name;
            item.fileSize = part.size;
            item.group = groupOf(part.name);
            item.risk = riskOf(part.name, item.group);
            item.isDownload = true;
            item.pending = true;
            lazyItems.append(item);
        }
        package->directory = directory;
        package->items = lazyItems;
    } else {
        const QString scatterPath = findScatterOptional(directory);
        if (!scatterPath.isEmpty()) {
            const ScatterInfo scatter = ScatterParser::parseFile(scatterPath);
            if (!scatter.valid) {
                return fail(QStringLiteral("scatter 解析失败：%1")
                                .arg(scatter.errorMessage.isEmpty()
                                         ? QStringLiteral("未知错误") : scatter.errorMessage));
            }
            directory = QFileInfo(scatterPath).absolutePath();
            package->hasScatter = true;
            package->scatter = scatter;

            int index = 0;
            for (const ScatterPartition& partition : scatter.partitions) {
                if (partition.name.trimmed().isEmpty()) continue;
                const QString image = findImage(directory, partition.fileName, partition.name);
                if (image.isEmpty()) {
                    if (partition.isDownload) {
                        package->errors.append(QStringLiteral("缺少镜像：%1（%2）")
                            .arg(partition.name,
                                 partition.fileName.isEmpty() ? partition.name : partition.fileName));
                    }
                    continue;
                }
                FirmwareItem item;
                QString itemError;
                if (!makeFirmwareItem(image, partition.name, partition.size,
                                      partition.startAddress, partition.region,
                                      partition.isDownload, temp->path(), index++,
                                      &item, &itemError)) {
                    package->errors.append(itemError);
                    continue;
                }
                package->items.append(item);
            }
            if (package->items.isEmpty()) {
                package->errors.append(QStringLiteral("固件没有可识别的分区镜像"));
            }
        } else {
            sourceKind += QStringLiteral("+images");
            static const QStringList skip = {
                QStringLiteral("payload.bin"), QStringLiteral("payload_properties.txt"),
                QStringLiteral("care_map.pb"), QStringLiteral("metadata"),
                QStringLiteral("payload_metadata.bin"), QStringLiteral("scatter.txt"),
            };
            const QStringList files = QDir(directory).entryList(QDir::Files | QDir::NoSymLinks,
                                                                QDir::Name);
            int index = 0;
            for (const QString& fileName : files) {
                const QString lowerName = fileName.toLower();
                if (!lowerName.endsWith(QStringLiteral(".img"))
                    && !lowerName.endsWith(QStringLiteral(".bin"))) {
                    continue;
                }
                if (skip.contains(lowerName)) continue;
                const QString path = QDir(directory).absoluteFilePath(fileName);
                if (!QFileInfo(path).isFile()) continue;
                QString name = QFileInfo(fileName).completeBaseName();
                FirmwareItem item;
                QString itemError;
                if (!makeFirmwareItem(path, name, 0, 0, QString(), true,
                                      temp->path(), index++, &item, &itemError)) {
                    package->errors.append(itemError);
                    continue;
                }
                package->items.append(item);
            }
            if (package->items.isEmpty()) {
                package->errors.append(QStringLiteral("没有识别到 img/bin 镜像，也没有 scatter.txt"));
            }
        }
    }

    package->directory = directory;
    package->sourceKind = sourceKind;
    package->payloadSource = payloadSource;
    applyDefaults(package);
    return true;
}

bool FirmwarePackage::materialize(const QStringList& names, QString* error)
{
    const auto fail = [&](const QString& message) {
        if (error) *error = message;
        return false;
    };
    QVector<FirmwareItem*> pending;
    QStringList wanted;
    for (FirmwareItem& item : items) {
        if (!item.pending || !names.contains(item.name)) continue;
        pending.append(&item);
        if (!wanted.contains(item.name)) wanted.append(item.name);
    }
    if (pending.isEmpty()) return true;
    if (payloadSource.isEmpty()) {
        return fail(QStringLiteral("固件没有 payload 来源，无法解包"));
    }
    if (!tempDir) {
        return fail(QStringLiteral("固件临时目录不存在"));
    }
    const QString outputDir = QDir(tempDir->path()).absoluteFilePath(
        QStringLiteral("_payload_selected"));
    if (!QDir().mkpath(outputDir)) {
        return fail(QStringLiteral("无法创建 payload 解包目录：%1").arg(outputDir));
    }
    QStringList extracted;
    QString extractError;
    if (!swt::edl::PayloadParser::extract(payloadSource, outputDir, wanted,
                                          &extracted, &extractError)) {
        return fail(QStringLiteral("payload 解包失败：%1").arg(extractError));
    }

    QHash<QString, QString> byName;
    for (const QString& relative : extracted) {
        QString name = relative;
        if (name.endsWith(QStringLiteral(".img"), Qt::CaseInsensitive)) name.chop(4);
        byName.insert(name, QDir(outputDir).absoluteFilePath(relative));
    }
    for (FirmwareItem* item : pending) {
        QString path = byName.value(item->name);
        if (path.isEmpty()) {
            const QString safe = MtkBackup::safeFilename(item->name);
            path = QDir(outputDir).absoluteFilePath(safe + QStringLiteral(".img"));
            if (!QFileInfo::exists(path)) {
                path = QDir(outputDir).absoluteFilePath(safe);
            }
        }
        if (!QFileInfo::exists(path)) {
            return fail(QStringLiteral("payload 没有解出：%1").arg(item->name));
        }
        item->image = path;
        item->fileSize = static_cast<quint64>(QFileInfo(path).size());
        item->pending = false;
        item->error.clear();
    }
    return true;
}

void FirmwarePackage::selectMode(const QString& mode)
{
    const QStringList allow = plannedGroups(mode);
    for (FirmwareItem& item : items) {
        item.selected = allow.contains(item.group);
    }
}

QVector<FirmwareItem> FirmwarePackage::selectedItems() const
{
    QVector<FirmwareItem> result;
    for (const FirmwareItem& item : items) {
        if (item.selected) result.append(item);
    }
    return result;
}

QVector<FirmwareCommand> FirmwarePackage::plan(const QString& mode,
                                               bool eraseUserdata) const
{
    const QStringList allow = plannedGroups(mode);
    static const QVector<QString> groupOrder = {
        QStringLiteral("gpt"), QStringLiteral("preloader"), QStringLiteral("bootloader"),
        QStringLiteral("boot"), QStringLiteral("system"), QStringLiteral("modem"),
        QStringLiteral("critical"), QStringLiteral("userdata"), QStringLiteral("other"),
    };
    QVector<const FirmwareItem*> chosen;
    for (const FirmwareItem& item : items) {
        if (allow.contains(item.group) && !item.logical && !item.pending) {
            chosen.append(&item);
        }
    }
    std::sort(chosen.begin(), chosen.end(),
              [](const FirmwareItem* a, const FirmwareItem* b) {
                  const int ai = groupOrder.indexOf(a->group);
                  const int bi = groupOrder.indexOf(b->group);
                  if (ai != bi) return (ai < 0 ? 99 : ai) < (bi < 0 ? 99 : bi);
                  return a->name.compare(b->name, Qt::CaseInsensitive) < 0;
              });

    QVector<FirmwareCommand> commands;
    commands.reserve(chosen.size() + 3);
    for (const FirmwareItem* item : chosen) {
        FirmwareCommand command;
        command.action = QStringLiteral("write");
        command.name = item->name;
        command.file = item->image;
        command.size = item->fileSize;
        command.group = item->group;
        command.risk = item->risk;
        commands.append(command);
    }
    if (eraseUserdata
        && (mode == QStringLiteral("full") || mode == QStringLiteral("all"))) {
        for (const QString& name : { QStringLiteral("userdata"), QStringLiteral("metadata"),
                                     QStringLiteral("cache") }) {
            FirmwareCommand command;
            command.action = QStringLiteral("erase");
            command.name = name;
            commands.append(command);
        }
    }
    return commands;
}

bool FirmwarePackage::preflight(QStringList* errors, QStringList* warnings) const
{
    QStringList localErrors;
    QStringList localWarnings;
    QSet<QString> seen;

    for (const FirmwareItem& item : items) {
        if (seen.contains(item.name)) {
            localErrors.append(QStringLiteral("重复分区：%1").arg(item.name));
        }
        seen.insert(item.name);
        if (item.pending) {
            if (item.selected) {
                localErrors.append(QStringLiteral("%1 尚未从 payload 解包").arg(item.name));
            }
            continue;
        }
        if (item.image.isEmpty() || !QFileInfo::exists(item.image)) {
            localErrors.append(QStringLiteral("镜像不存在：%1")
                                   .arg(item.image.isEmpty() ? item.name : item.image));
        }
        if (item.sparse && !item.converted) {
            localErrors.append(QStringLiteral("%1 是 sparse 镜像，且未成功展开").arg(item.name));
        }
        if (item.partitionSize != 0 && item.fileSize > item.partitionSize) {
            localErrors.append(QStringLiteral("%1 镜像大于分区").arg(item.name));
        }
        if (item.logical) {
            localWarnings.append(QStringLiteral("%1 是 super 逻辑分区，不能直接 w 到 GPT 分区")
                                     .arg(item.name));
        }
        if (!item.error.isEmpty() && !localWarnings.contains(item.error)) {
            const QString message = QStringLiteral("%1：%2").arg(item.name, item.error);
            if (!localWarnings.contains(message)) localWarnings.append(message);
        }
    }

    if (errors) *errors = localErrors;
    if (warnings) *warnings = localWarnings;
    return localErrors.isEmpty();
}

void FirmwarePackage::cleanup()
{
    tempDir.reset();
}

} // namespace kc::mtk
