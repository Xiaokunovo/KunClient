#include "kc/mtk/MtkSuperUnpacker.h"

#include "kc/security/Digest.h"
#include "storage/SparseImage.h"

#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QSet>
#include <QTemporaryDir>
#include <QtEndian>

#include <cstring>
#include <limits>

namespace kc::mtk {
namespace {

constexpr quint32 kGeometryMagic = 0x616C4467;
constexpr quint32 kHeaderMagic = 0x414C5030;
constexpr quint64 kPartitionReservedBytes = 4096;
// AOSP liblp 布局：
//   [0x0000, 0x1000) 保留区
//   [0x1000, 0x2000) 主 geometry
//   [0x2000, 0x3000) 备份 geometry
//   [0x3000, …)      主 metadata slot × N，随后备份 metadata slot × N
constexpr quint64 kMetadataBase = kPartitionReservedBytes * 3;
constexpr quint32 kMaxMetadataSize = 16 * 1024 * 1024;

struct LpGeometry {
    quint32 magic = 0;
    quint32 structSize = 0;
    quint32 metadataMaxSize = 0;
    quint32 metadataSlotCount = 0;
    quint32 logicalBlockSize = 0;
};

struct LpExtent {
    quint64 numSectors = 0;
    quint32 targetType = 0;
    quint64 targetData = 0;
    quint32 targetSource = 0;
};

struct LpPartition {
    QString name;
    quint32 attributes = 0;
    quint32 firstExtentIndex = 0;
    quint32 numExtents = 0;
    quint32 groupIndex = 0;
};

struct LpGroup {
    QString name;
    quint32 flags = 0;
    quint64 maximumSize = 0;
};

struct LpBlockDevice {
    quint64 firstLogicalSector = 0;
    quint32 alignment = 0;
    quint32 alignmentOffset = 0;
    quint64 size = 0;
    QString partitionName;
    quint32 flags = 0;
};

struct LpMetadata {
    LpGeometry geometry;
    quint32 major = 0;
    quint32 minor = 0;
    QVector<LpPartition> partitions;
    QVector<LpExtent> extents;
    QVector<LpGroup> groups;
    QVector<LpBlockDevice> blockDevices;
};

quint16 read16(const QByteArray& data, qsizetype offset)
{
    if (offset < 0 || offset + 2 > data.size()) return 0;
    return qFromLittleEndian<quint16>(reinterpret_cast<const uchar*>(data.constData() + offset));
}

quint32 read32(const QByteArray& data, qsizetype offset)
{
    if (offset < 0 || offset + 4 > data.size()) return 0;
    return qFromLittleEndian<quint32>(reinterpret_cast<const uchar*>(data.constData() + offset));
}

quint64 read64(const QByteArray& data, qsizetype offset)
{
    if (offset < 0 || offset + 8 > data.size()) return 0;
    return qFromLittleEndian<quint64>(reinterpret_cast<const uchar*>(data.constData() + offset));
}

QString fixedName(const QByteArray& raw)
{
    QString name = QString::fromUtf16(reinterpret_cast<const char16_t*>(raw.constData()),
                                      raw.size() / 2);
    const qsizetype nul = name.indexOf(QChar(0));
    if (nul >= 0) name.truncate(nul);
    return name;
}

bool readAt(QFile& file, quint64 offset, qint64 length, QByteArray* out, QString* error)
{
    if (!out || length < 0 || offset > static_cast<quint64>(file.size())) {
        if (error) *error = QStringLiteral("super 读取范围越界");
        return false;
    }
    if (!file.seek(static_cast<qint64>(offset))) {
        if (error) *error = QStringLiteral("super 定位失败：%1").arg(file.errorString());
        return false;
    }
    *out = file.read(length);
    if (out->size() != length) {
        if (error) *error = QStringLiteral("super 读取不足：需要 %1 字节，实际 %2")
                                .arg(length).arg(out->size());
        return false;
    }
    return true;
}

bool parseGeometry(const QByteArray& bytes, LpGeometry* geometry, QString* error)
{
    if (!geometry || bytes.size() < 52) {
        if (error) *error = QStringLiteral("super geometry 长度不足");
        return false;
    }
    LpGeometry geo;
    geo.magic = read32(bytes, 0);
    geo.structSize = read32(bytes, 4);
    geo.metadataMaxSize = read32(bytes, 40);
    geo.metadataSlotCount = read32(bytes, 44);
    geo.logicalBlockSize = read32(bytes, 48);
    if (geo.magic != kGeometryMagic) {
        if (error) *error = QStringLiteral("super geometry magic 不正确");
        return false;
    }
    if (geo.structSize < 52 || geo.structSize > 4096) {
        if (error) *error = QStringLiteral("super geometry 结构大小异常");
        return false;
    }
    if (geo.metadataMaxSize == 0 || geo.metadataMaxSize > kMaxMetadataSize) {
        if (error) *error = QStringLiteral("super metadata 区大小异常：%1").arg(geo.metadataMaxSize);
        return false;
    }
    if (geo.metadataSlotCount == 0 || geo.metadataSlotCount > 4) {
        if (error) *error = QStringLiteral("super metadata slot 数异常：%1").arg(geo.metadataSlotCount);
        return false;
    }
    if (geo.logicalBlockSize < 512 || geo.logicalBlockSize > 65536
        || (geo.logicalBlockSize & (geo.logicalBlockSize - 1)) != 0) {
        if (error) *error = QStringLiteral("super logical block size 异常：%1").arg(geo.logicalBlockSize);
        return false;
    }
    QByteArray check = bytes.left(static_cast<qsizetype>(geo.structSize));
    const QByteArray stored = check.mid(8, 32);
    check.replace(8, 32, QByteArray(32, '\0'));
    const QByteArray digest = kc::crypto::hashBytes(check, kc::crypto::HashAlgo::Sha256);
    if (stored != QByteArray(32, '\0') && stored != digest) {
        if (error) *error = QStringLiteral("super geometry SHA256 校验失败");
        return false;
    }
    *geometry = geo;
    return true;
}

bool parseMetadataBlock(const QByteArray& block, const LpGeometry& geometry,
                        LpMetadata* metadata, QString* error)
{
    if (!metadata || block.size() < 128) {
        if (error) *error = QStringLiteral("super metadata 长度不足");
        return false;
    }
    if (read32(block, 0) != kHeaderMagic) {
        if (error) *error = QStringLiteral("super metadata magic 不正确");
        return false;
    }
    const quint32 major = read16(block, 4);
    const quint32 minor = read16(block, 6);
    const quint32 headerSize = read32(block, 8);
    const quint32 tablesSize = read32(block, 44);
    if (major != 1 || minor > 2) {
        if (error) *error = QStringLiteral("不支持的 LP metadata 版本：%1.%2").arg(major).arg(minor);
        return false;
    }
    if (headerSize < 128 || headerSize > 256 || headerSize > static_cast<quint32>(block.size())) {
        if (error) *error = QStringLiteral("LP metadata 头大小异常：%1").arg(headerSize);
        return false;
    }
    if (tablesSize > geometry.metadataMaxSize
        || static_cast<quint64>(tablesSize) + headerSize > static_cast<quint64>(block.size())) {
        if (error) *error = QStringLiteral("LP metadata 表长度越界");
        return false;
    }

    QByteArray headerCheck = block.left(static_cast<qsizetype>(headerSize));
    const QByteArray storedHeader = headerCheck.mid(12, 32);
    headerCheck.replace(12, 32, QByteArray(32, '\0'));
    const QByteArray headerDigest = kc::crypto::hashBytes(headerCheck, kc::crypto::HashAlgo::Sha256);
    if (storedHeader != headerDigest) {
        if (error) *error = QStringLiteral("LP metadata 头 SHA256 校验失败");
        return false;
    }
    const QByteArray tables = block.mid(static_cast<qsizetype>(headerSize),
                                        static_cast<qsizetype>(tablesSize));
    const QByteArray storedTables = block.mid(48, 32);
    const QByteArray tablesDigest = kc::crypto::hashBytes(tables, kc::crypto::HashAlgo::Sha256);
    if (storedTables != tablesDigest) {
        if (error) *error = QStringLiteral("LP metadata 表 SHA256 校验失败");
        return false;
    }

    struct Descriptor {
        quint32 offset = 0;
        quint32 count = 0;
        quint32 entrySize = 0;
    };
    Descriptor desc[4];
    for (int i = 0; i < 4; ++i) {
        desc[i].offset = read32(block, 80 + i * 12);
        desc[i].count = read32(block, 84 + i * 12);
        desc[i].entrySize = read32(block, 88 + i * 12);
    }
    const quint32 expected[4] = { 52, 24, 48, 64 };
    for (int i = 0; i < 4; ++i) {
        if (desc[i].entrySize < expected[i] || desc[i].entrySize % 4 != 0) {
            if (error) *error = QStringLiteral("LP metadata 表项大小异常：%1").arg(desc[i].entrySize);
            return false;
        }
        const quint64 need = static_cast<quint64>(desc[i].offset)
            + static_cast<quint64>(desc[i].count) * desc[i].entrySize;
        if (need > tablesSize) {
            if (error) *error = QStringLiteral("LP metadata 表项越界");
            return false;
        }
    }

    LpMetadata parsed;
    parsed.geometry = geometry;
    parsed.major = major;
    parsed.minor = minor;
    for (quint32 i = 0; i < desc[0].count; ++i) {
        const qsizetype offset = desc[0].offset + static_cast<qsizetype>(i) * desc[0].entrySize;
        LpPartition part;
        part.name = fixedName(tables.mid(offset, 36));
        part.attributes = read32(tables, offset + 36);
        part.firstExtentIndex = read32(tables, offset + 40);
        part.numExtents = read32(tables, offset + 44);
        part.groupIndex = read32(tables, offset + 48);
        parsed.partitions.append(part);
    }
    for (quint32 i = 0; i < desc[1].count; ++i) {
        const qsizetype offset = desc[1].offset + static_cast<qsizetype>(i) * desc[1].entrySize;
        LpExtent extent;
        extent.numSectors = read64(tables, offset);
        extent.targetType = read32(tables, offset + 8);
        extent.targetData = read64(tables, offset + 12);
        extent.targetSource = read32(tables, offset + 20);
        parsed.extents.append(extent);
    }
    for (quint32 i = 0; i < desc[2].count; ++i) {
        const qsizetype offset = desc[2].offset + static_cast<qsizetype>(i) * desc[2].entrySize;
        LpGroup group;
        group.name = fixedName(tables.mid(offset, 36));
        group.flags = read32(tables, offset + 36);
        group.maximumSize = read64(tables, offset + 40);
        parsed.groups.append(group);
    }
    for (quint32 i = 0; i < desc[3].count; ++i) {
        const qsizetype offset = desc[3].offset + static_cast<qsizetype>(i) * desc[3].entrySize;
        LpBlockDevice device;
        device.firstLogicalSector = read64(tables, offset);
        device.alignment = read32(tables, offset + 8);
        device.alignmentOffset = read32(tables, offset + 12);
        device.size = read64(tables, offset + 16);
        device.partitionName = fixedName(tables.mid(offset + 24, 36));
        device.flags = read32(tables, offset + 60);
        parsed.blockDevices.append(device);
    }
    if (parsed.partitions.isEmpty()) {
        if (error) *error = QStringLiteral("LP metadata 没有任何逻辑分区");
        return false;
    }
    if (parsed.blockDevices.isEmpty()) {
        if (error) *error = QStringLiteral("LP metadata 没有 block device");
        return false;
    }
    for (const LpPartition& part : parsed.partitions) {
        if (part.firstExtentIndex > parsed.extents.size()
            || static_cast<quint64>(part.firstExtentIndex) + part.numExtents > static_cast<quint64>(parsed.extents.size())) {
            if (error) *error = QStringLiteral("分区 %1 的 extent 索引越界").arg(part.name);
            return false;
        }
        if (!parsed.groups.isEmpty() && part.groupIndex >= parsed.groups.size()) {
            if (error) *error = QStringLiteral("分区 %1 的 group 索引越界").arg(part.name);
            return false;
        }
    }
    *metadata = parsed;
    return true;
}

bool loadMetadata(QFile& raw, LpMetadata* metadata, QString* error)
{
    QByteArray geometryBytes;
    if (!readAt(raw, 0x1000, 52, &geometryBytes, error)) return false;
    LpGeometry geometry;
    if (!parseGeometry(geometryBytes, &geometry, error)) return false;

    QString lastError;
    for (quint32 slot = 0; slot < geometry.metadataSlotCount; ++slot) {
        const quint64 primary = kMetadataBase
            + static_cast<quint64>(geometry.metadataMaxSize) * slot;
        const quint64 backup = kMetadataBase
            + static_cast<quint64>(geometry.metadataMaxSize) * (geometry.metadataSlotCount + slot);
        for (quint64 offset : { primary, backup }) {
            QByteArray block;
            QString readError;
            if (!readAt(raw, offset, geometry.metadataMaxSize, &block, &readError)) {
                lastError = readError;
                continue;
            }
            QString parseError;
            if (parseMetadataBlock(block, geometry, metadata, &parseError)) return true;
            lastError = parseError;
        }
    }
    if (error) {
        *error = lastError.isEmpty() ? QStringLiteral("super metadata 解析失败") : lastError;
    }
    return false;
}

bool openRawSuper(const QString& superPath, QTemporaryDir* tempDir, QFile* raw,
                  QString* error)
{
    QFile source(superPath);
    if (!source.open(QIODevice::ReadOnly)) {
        if (error) *error = QStringLiteral("无法打开 super 镜像：%1").arg(source.errorString());
        return false;
    }
    QString rawPath = superPath;
    if (swt::edl::SparseImage::hasSparseMagic(source)) {
        if (!tempDir->isValid()) {
            if (error) *error = QStringLiteral("无法创建 sparse 展开临时目录");
            return false;
        }
        rawPath = tempDir->filePath(QStringLiteral("super.raw"));
        if (!swt::edl::SparseImage::expandToFile(source, rawPath, error)) return false;
        source.close();
    }
    raw->setFileName(rawPath);
    if (!raw->open(QIODevice::ReadOnly)) {
        if (error) *error = QStringLiteral("无法打开 raw super：%1").arg(raw->errorString());
        return false;
    }
    return true;
}

quint64 partitionSize(const LpMetadata& metadata, const LpPartition& part)
{
    quint64 total = 0;
    for (quint32 i = 0; i < part.numExtents; ++i) {
        total += metadata.extents.at(part.firstExtentIndex + i).numSectors * 512ULL;
    }
    return total;
}

} // namespace

bool MtkSuperUnpacker::isSparse(const QString& path)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) return false;
    return swt::edl::SparseImage::hasSparseMagic(file);
}

QString MtkSuperUnpacker::safeName(const QString& name)
{
    QString safe;
    safe.reserve(name.size());
    for (const QChar ch : name) {
        const bool ok = (ch >= QLatin1Char('A') && ch <= QLatin1Char('Z'))
            || (ch >= QLatin1Char('a') && ch <= QLatin1Char('z'))
            || (ch >= QLatin1Char('0') && ch <= QLatin1Char('9'))
            || ch == QLatin1Char('_') || ch == QLatin1Char('.') || ch == QLatin1Char('-');
        safe.append(ok ? ch : QLatin1Char('_'));
    }
    safe = safe.trimmed();
    if (safe.isEmpty() || safe == QStringLiteral(".") || safe == QStringLiteral("..")) {
        return QStringLiteral("partition");
    }
    return safe;
}

bool MtkSuperUnpacker::inspect(const QString& superPath, LpMetadataInfo* info, QString* error)
{
    if (!info) {
        if (error) *error = QStringLiteral("super 信息输出参数为空");
        return false;
    }
    *info = {};
    QTemporaryDir tempDir;
    QFile raw;
    if (!openRawSuper(superPath, &tempDir, &raw, error)) return false;

    LpMetadata metadata;
    if (!loadMetadata(raw, &metadata, error)) return false;

    info->logicalBlockSize = metadata.geometry.logicalBlockSize;
    info->metadataMaxSize = metadata.geometry.metadataMaxSize;
    info->metadataSlotCount = metadata.geometry.metadataSlotCount;
    info->metadataMajor = metadata.major;
    info->metadataMinor = metadata.minor;
    for (const LpGroup& group : metadata.groups) info->groups.append(group.name);
    for (const LpPartition& part : metadata.partitions) {
        LpPartitionInfo partInfo;
        partInfo.name = part.name;
        partInfo.sizeBytes = partitionSize(metadata, part);
        partInfo.attributes = part.attributes;
        partInfo.groupIndex = part.groupIndex;
        partInfo.group = part.groupIndex < metadata.groups.size()
            ? metadata.groups.at(part.groupIndex).name : QString();
        partInfo.extentCount = part.numExtents;
        info->partitions.append(partInfo);
    }
    return true;
}

bool MtkSuperUnpacker::unpack(const QString& superPath, const QString& outputDirectory,
                              QStringList* extracted, QString* error,
                              const ProgressFn& progress, const CancelFn& cancel)
{
    if (extracted) extracted->clear();
    if (!QDir().mkpath(outputDirectory)) {
        if (error) *error = QStringLiteral("无法创建输出目录：%1").arg(outputDirectory);
        return false;
    }
    QTemporaryDir tempDir;
    QFile raw;
    if (!openRawSuper(superPath, &tempDir, &raw, error)) return false;

    LpMetadata metadata;
    if (!loadMetadata(raw, &metadata, error)) return false;

    quint64 total = 0;
    for (const LpPartition& part : metadata.partitions) total += partitionSize(metadata, part);
    quint64 done = 0;

    QSet<QString> names;
    for (const LpPartition& part : metadata.partitions) {
        if (cancel && cancel()) {
            if (error) *error = QStringLiteral("已取消");
            return false;
        }
        const QString safe = safeName(part.name);
        if (names.contains(safe)) {
            if (error) *error = QStringLiteral("逻辑分区名冲突：%1").arg(part.name);
            return false;
        }
        names.insert(safe);
        const QString outputPath = QDir(outputDirectory).absoluteFilePath(safe + QStringLiteral(".img"));
        QFile out(outputPath);
        if (!out.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
            if (error) *error = QStringLiteral("无法创建 %1：%2").arg(outputPath, out.errorString());
            return false;
        }

        constexpr qint64 kBufferBytes = 4 * 1024 * 1024;
        QByteArray zeroes(kBufferBytes, '\0');
        bool failed = false;
        QString failure;
        for (quint32 i = 0; i < part.numExtents && !failed; ++i) {
            const LpExtent& extent = metadata.extents.at(part.firstExtentIndex + i);
            quint64 bytes = extent.numSectors * 512ULL;
            if (extent.targetType == 1) {  // LP_TARGET_TYPE_ZERO
                while (bytes > 0) {
                    if (cancel && cancel()) {
                        failed = true;
                        failure = QStringLiteral("已取消");
                        break;
                    }
                    const qsizetype want = static_cast<qsizetype>(
                        qMin<quint64>(bytes, static_cast<quint64>(kBufferBytes)));
                    if (out.write(zeroes.constData(), want) != want) {
                        failed = true;
                        failure = QStringLiteral("写入 %1 失败：%2").arg(safe, out.errorString());
                        break;
                    }
                    bytes -= static_cast<quint64>(want);
                    done += static_cast<quint64>(want);
                    if (progress) progress(static_cast<qint64>(done), static_cast<qint64>(total), part.name);
                }
                continue;
            }
            if (extent.targetType != 0) {  // LP_TARGET_TYPE_LINEAR
                failed = true;
                failure = QStringLiteral("分区 %1 含未知 extent 类型 %2").arg(safe).arg(extent.targetType);
                break;
            }
            if (extent.targetSource >= static_cast<quint32>(metadata.blockDevices.size())) {
                failed = true;
                failure = QStringLiteral("分区 %1 的 extent 目标设备越界").arg(safe);
                break;
            }
            const LpBlockDevice& device = metadata.blockDevices.at(extent.targetSource);
            const quint64 sourceSector = device.firstLogicalSector + extent.targetData;
            if (sourceSector > std::numeric_limits<quint64>::max() / 512ULL) {
                failed = true;
                failure = QStringLiteral("分区 %1 的 extent 偏移溢出").arg(safe);
                break;
            }
            const quint64 sourceOffset = sourceSector * 512ULL;
            if (sourceOffset > static_cast<quint64>(raw.size())
                || bytes > static_cast<quint64>(raw.size()) - sourceOffset) {
                failed = true;
                failure = QStringLiteral("分区 %1 的 extent 超出 super 文件").arg(safe);
                break;
            }
            if (!raw.seek(static_cast<qint64>(sourceOffset))) {
                failed = true;
                failure = QStringLiteral("定位 super 数据失败：%1").arg(raw.errorString());
                break;
            }
            while (bytes > 0) {
                if (cancel && cancel()) {
                    failed = true;
                    failure = QStringLiteral("已取消");
                    break;
                }
                const qsizetype want = static_cast<qsizetype>(
                    qMin<quint64>(bytes, static_cast<quint64>(kBufferBytes)));
                const QByteArray chunk = raw.read(want);
                if (chunk.size() != want || out.write(chunk) != want) {
                    failed = true;
                    failure = QStringLiteral("复制 %1 数据失败（磁盘空间不足？）").arg(safe);
                    break;
                }
                bytes -= static_cast<quint64>(want);
                done += static_cast<quint64>(want);
                if (progress) progress(static_cast<qint64>(done), static_cast<qint64>(total), part.name);
            }
        }
        if (failed) {
            out.close();
            QFile::remove(outputPath);
            if (error) *error = failure;
            return false;
        }
        if (!out.flush()) {
            out.close();
            QFile::remove(outputPath);
            if (error) *error = QStringLiteral("刷新 %1 失败：%2").arg(safe, out.errorString());
            return false;
        }
        out.close();
        if (extracted) extracted->append(safe);
    }
    if (progress) progress(static_cast<qint64>(total), static_cast<qint64>(total), QString());
    return true;
}

} // namespace kc::mtk
