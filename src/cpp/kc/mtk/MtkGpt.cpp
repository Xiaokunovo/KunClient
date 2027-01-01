#include "kc/mtk/MtkGpt.h"

#include "kc/security/Digest.h"

#include <QDateTime>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRandomGenerator>
#include <QSaveFile>
#include <QSet>
#include <QtEndian>

#include <algorithm>
#include <array>
#include <cstring>

namespace kc::mtk {
namespace {

constexpr char kGptSignature[8] = { 'E', 'F', 'I', ' ', 'P', 'A', 'R', 'T' };
constexpr quint32 kBasicDataGuid[16] = {
    0xEB, 0xD0, 0xA0, 0xA2, 0xB9, 0xE5, 0x44, 0x33,
    0x87, 0xC0, 0x68, 0xB6, 0xB7, 0x26, 0x99, 0xC7,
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

void write16(QByteArray& data, qsizetype offset, quint16 value)
{
    if (offset < 0 || offset + 2 > data.size()) return;
    qToLittleEndian<quint16>(value, reinterpret_cast<uchar*>(data.data() + offset));
}

void write32(QByteArray& data, qsizetype offset, quint32 value)
{
    if (offset < 0 || offset + 4 > data.size()) return;
    qToLittleEndian<quint32>(value, reinterpret_cast<uchar*>(data.data() + offset));
}

void write64(QByteArray& data, qsizetype offset, quint64 value)
{
    if (offset < 0 || offset + 8 > data.size()) return;
    qToLittleEndian<quint64>(value, reinterpret_cast<uchar*>(data.data() + offset));
}

QString nameFromRaw(const QByteArray& raw)
{
    const QByteArray trimmed = raw.left(72);
    QString name = QString::fromUtf16(reinterpret_cast<const char16_t*>(trimmed.constData()),
                                      trimmed.size() / 2);
    const qsizetype nul = name.indexOf(QChar(0));
    if (nul >= 0) name.truncate(nul);
    return name;
}

QByteArray nameToRaw(const QString& name)
{
    QByteArray raw(72, '\0');
    const QByteArray utf16(reinterpret_cast<const char*>(name.utf16()),
                           qMin<qsizetype>(name.size() * 2, 72));
    raw.replace(0, utf16.size(), utf16);
    return raw;
}

quint64 alignUp(quint64 value, quint64 alignment)
{
    if (alignment == 0) return value;
    return (value + alignment - 1) / alignment * alignment;
}

bool parseEntries(const QByteArray& raw, quint32 count, quint32 entrySize,
                  QVector<GptPartitionEntry>* entries, QString* error)
{
    if (!entries) return false;
    entries->clear();
    const quint64 need = static_cast<quint64>(count) * entrySize;
    if (need > static_cast<quint64>(raw.size())) {
        if (error) *error = QStringLiteral("GPT 分区数组长度不足：%1 < %2").arg(raw.size()).arg(need);
        return false;
    }
    for (quint32 i = 0; i < count; ++i) {
        const qsizetype offset = static_cast<qsizetype>(i) * entrySize;
        const QByteArray chunk = raw.mid(offset, static_cast<qsizetype>(entrySize));
        if (chunk.size() < 128) {
            if (error) *error = QStringLiteral("GPT 分区项 #%1 长度不足").arg(i);
            return false;
        }
        GptPartitionEntry entry;
        entry.typeGuid = chunk.mid(0, 16);
        entry.uniqueGuid = chunk.mid(16, 16);
        entry.firstLba = read64(chunk, 32);
        entry.lastLba = read64(chunk, 40);
        entry.attributes = read64(chunk, 48);
        entry.name = nameFromRaw(chunk.mid(56, 72));
        entry.index = static_cast<int>(i);
        if (entry.used()) entries->append(entry);
    }
    return true;
}

QByteArray entriesRawFor(const QVector<GptPartitionEntry>& entries,
                         quint32 count, quint32 entrySize)
{
    QByteArray raw(static_cast<qsizetype>(count) * entrySize, '\0');
    int index = 0;
    for (const GptPartitionEntry& entry : entries) {
        if (!entry.used()) continue;
        if (index >= static_cast<int>(count)) break;
        const qsizetype offset = static_cast<qsizetype>(index) * entrySize;
        raw.replace(offset, 16, entry.typeGuid.left(16).leftJustified(16, '\0'));
        raw.replace(offset + 16, 16, entry.uniqueGuid.left(16).leftJustified(16, '\0'));
        write64(raw, offset + 32, entry.firstLba);
        write64(raw, offset + 40, entry.lastLba);
        write64(raw, offset + 48, entry.attributes);
        raw.replace(offset + 56, 72, nameToRaw(entry.name));
        ++index;
    }
    return raw;
}

bool mbrOk(const QByteArray& primary, QString* reason)
{
    if (primary.size() < 512) {
        if (reason) *reason = QStringLiteral("保护 MBR 长度不足");
        return false;
    }
    if (static_cast<uchar>(primary.at(0x1FE)) != 0x55
        || static_cast<uchar>(primary.at(0x1FF)) != 0xAA) {
        if (reason) *reason = QStringLiteral("保护 MBR 缺少 55AA");
        return false;
    }
    if (static_cast<uchar>(primary.at(0x1BE + 4)) != 0xEE) {
        if (reason) *reason = QStringLiteral("保护 MBR 分区类型不是 0xEE");
        return false;
    }
    return true;
}

} // namespace

quint32 MtkGpt::crc32(const QByteArray& data)
{
    static const std::array<quint32, 256> table = [] {
        std::array<quint32, 256> values{};
        for (quint32 i = 0; i < 256; ++i) {
            quint32 crc = i;
            for (int bit = 0; bit < 8; ++bit) {
                crc = (crc & 1) ? (0xEDB88320U ^ (crc >> 1)) : (crc >> 1);
            }
            values[i] = crc;
        }
        return values;
    }();
    quint32 crc = 0xFFFFFFFFU;
    for (const char ch : data) {
        crc = table[(crc ^ static_cast<uchar>(ch)) & 0xFFU] ^ (crc >> 8);
    }
    return crc ^ 0xFFFFFFFFU;
}

QString MtkGpt::guidToString(const QByteArray& raw)
{
    if (raw.size() != 16) return {};
    const quint32 d1 = read32(raw, 0);
    const quint16 d2 = read16(raw, 4);
    const quint16 d3 = read16(raw, 6);
    return QStringLiteral("%1-%2-%3-%4-%5")
        .arg(d1, 8, 16, QLatin1Char('0'))
        .arg(d2, 4, 16, QLatin1Char('0'))
        .arg(d3, 4, 16, QLatin1Char('0'))
        .arg(QString::fromLatin1(raw.mid(8, 2).toHex().toUpper()))
        .arg(QString::fromLatin1(raw.mid(10, 6).toHex().toUpper()));
}

QByteArray MtkGpt::guidFromString(const QString& text)
{
    QString hex = text.trimmed();
    hex.remove(QLatin1Char('{'));
    hex.remove(QLatin1Char('}'));
    hex.remove(QLatin1Char('-'));
    if (hex.size() != 32) return {};
    bool ok = false;
    const quint32 d1 = hex.mid(0, 8).toUInt(&ok, 16);
    if (!ok) return {};
    const quint16 d2 = hex.mid(8, 4).toUShort(&ok, 16);
    if (!ok) return {};
    const quint16 d3 = hex.mid(12, 4).toUShort(&ok, 16);
    if (!ok) return {};
    const QByteArray tail = QByteArray::fromHex(hex.mid(16, 16).toLatin1());
    if (tail.size() != 8) return {};
    QByteArray raw(16, '\0');
    write32(raw, 0, d1);
    write16(raw, 4, d2);
    write16(raw, 6, d3);
    raw.replace(8, 8, tail);
    return raw;
}

QByteArray MtkGpt::randomGuid()
{
    std::array<quint32, 4> words{};
    for (quint32& word : words) word = QRandomGenerator::system()->generate();
    QByteArray rfc(16, '\0');
    std::memcpy(rfc.data(), words.data(), 16);
    rfc[6] = static_cast<char>((static_cast<uchar>(rfc[6]) & 0x0F) | 0x40);
    rfc[8] = static_cast<char>((static_cast<uchar>(rfc[8]) & 0x3F) | 0x80);
    QByteArray raw(16, '\0');
    raw[0] = rfc[3];
    raw[1] = rfc[2];
    raw[2] = rfc[1];
    raw[3] = rfc[0];
    raw[4] = rfc[5];
    raw[5] = rfc[4];
    raw[6] = rfc[7];
    raw[7] = rfc[6];
    raw.replace(8, 8, rfc.mid(8, 8));
    return raw;
}

QString MtkGptImage::diskGuidString() const
{
    return MtkGpt::guidToString(primary.diskGuid);
}

QVector<GptPartitionEntry> MtkGptImage::usedEntries() const
{
    QVector<GptPartitionEntry> used;
    used.reserve(entries.size());
    for (const GptPartitionEntry& entry : entries) {
        if (entry.used()) used.append(entry);
    }
    return used;
}

quint64 MtkGptImage::primaryLength() const
{
    const quint64 need = primary.entriesLba * sectorSize
        + static_cast<quint64>(primary.entryCount) * primary.entrySize;
    return alignUp(need, sectorSize);
}

quint64 MtkGptImage::backupLength() const
{
    if (backupStartLba == 0 || backupStartLba >= totalSectors) return backupRaw.size();
    return (totalSectors - backupStartLba) * sectorSize;
}

QStringList MtkGptImage::validate(bool strictMbr) const
{
    QStringList errors;
    if (sectorSize != 512 && sectorSize != 4096) {
        errors << QStringLiteral("扇区大小不是 512 / 4096");
    }
    if (totalSectors < 64) errors << QStringLiteral("磁盘总扇区数异常");
    if (primary.currentLba != 1) errors << QStringLiteral("主 GPT current_lba 不是 1");
    if (backup.currentLba != totalSectors - 1) errors << QStringLiteral("备份 GPT current_lba 与容量不匹配");
    if (primary.backupLba != totalSectors - 1) errors << QStringLiteral("主 GPT backup_lba 与容量不匹配");
    if (backup.backupLba != 1) errors << QStringLiteral("备份 GPT backup_lba 不是 1");
    if (primary.diskGuid.size() != 16 || primary.diskGuid != backup.diskGuid) {
        errors << QStringLiteral("主 / 备 GPT 磁盘 GUID 不一致");
    }
    if (primary.entryCount != backup.entryCount) errors << QStringLiteral("主 / 备 entry_count 不一致");
    if (primary.entrySize != backup.entrySize) errors << QStringLiteral("主 / 备 entry_size 不一致");
    if (primary.firstUsableLba != backup.firstUsableLba) {
        errors << QStringLiteral("主 / 备 first_usable_lba 不一致");
    }
    if (primary.lastUsableLba != backup.lastUsableLba) {
        errors << QStringLiteral("主 / 备 last_usable_lba 不一致");
    }
    if (primary.entriesCrc != backup.entriesCrc) {
        errors << QStringLiteral("主 / 备分区表项 CRC 不一致");
    }
    if (primary.firstUsableLba > primary.lastUsableLba) {
        errors << QStringLiteral("可用 LBA 范围错误");
    }
    const quint64 primaryEntriesEnd = primary.entriesLba
        + (static_cast<quint64>(primary.entryCount) * primary.entrySize + sectorSize - 1) / sectorSize;
    if (primary.firstUsableLba < primaryEntriesEnd) {
        errors << QStringLiteral("First Usable LBA 与主分区表重叠");
    }
    if (backupStartLba <= primary.lastUsableLba) {
        errors << QStringLiteral("备份分区表与可用区重叠");
    }
    if (static_cast<quint64>(primaryRaw.size()) < primaryLength()) {
        errors << QStringLiteral("主 GPT 原始数据长度不足");
    }
    if (static_cast<quint64>(backupRaw.size()) != backupLength()) {
        errors << QStringLiteral("备份 GPT 原始数据长度不足");
    }
    if (strictMbr) {
        QString reason;
        if (!mbrOk(primaryRaw, &reason)) errors << reason;
    }

    QVector<QPair<quint64, quint64>> ranges;
    QVector<QByteArray> guids;
    for (const GptPartitionEntry& entry : usedEntries()) {
        if (entry.firstLba > entry.lastLba) {
            errors << QStringLiteral("分区 %1 的 LBA 范围无效").arg(entry.name);
            continue;
        }
        if (entry.firstLba < primary.firstUsableLba || entry.lastLba > primary.lastUsableLba) {
            errors << QStringLiteral("分区 %1 超出可用范围").arg(entry.name);
        }
        if (guids.contains(entry.uniqueGuid)) {
            errors << QStringLiteral("分区 %1 的唯一 GUID 重复").arg(entry.name);
        }
        guids.append(entry.uniqueGuid);
        ranges.append({ entry.firstLba, entry.lastLba });
    }
    std::sort(ranges.begin(), ranges.end());
    for (qsizetype i = 1; i < ranges.size(); ++i) {
        if (ranges.at(i).first <= ranges.at(i - 1).second) {
            errors << QStringLiteral("分区 LBA 范围重叠（%1 / %2）")
                          .arg(ranges.at(i - 1).first).arg(ranges.at(i).first);
        }
    }
    return errors;
}

bool MtkGpt::parseHeader(const QByteArray& sector, quint32 sectorSize, GptHeader* header,
                         QString* error)
{
    if (!header || sector.size() < 92) {
        if (error) *error = QStringLiteral("GPT 头长度不足");
        return false;
    }
    if (std::memcmp(sector.constData(), kGptSignature, 8) != 0) {
        if (error) *error = QStringLiteral("GPT 签名不是 EFI PART");
        return false;
    }
    GptHeader parsed;
    parsed.revision = read32(sector, 8);
    parsed.headerSize = read32(sector, 12);
    parsed.crc = read32(sector, 16);
    parsed.currentLba = read64(sector, 24);
    parsed.backupLba = read64(sector, 32);
    parsed.firstUsableLba = read64(sector, 40);
    parsed.lastUsableLba = read64(sector, 48);
    parsed.diskGuid = sector.mid(56, 16);
    parsed.entriesLba = read64(sector, 72);
    parsed.entryCount = read32(sector, 80);
    parsed.entrySize = read32(sector, 84);
    parsed.entriesCrc = read32(sector, 88);

    if (parsed.headerSize < 92 || parsed.headerSize > sectorSize
        || parsed.headerSize > static_cast<quint32>(sector.size())) {
        if (error) *error = QStringLiteral("GPT 头大小异常：%1").arg(parsed.headerSize);
        return false;
    }
    QByteArray check = sector.left(parsed.headerSize);
    check.replace(16, 4, QByteArray(4, '\0'));
    if (crc32(check) != parsed.crc) {
        if (error) {
            *error = QStringLiteral("GPT 头 CRC32 错误：0x%1 != 0x%2")
                         .arg(crc32(check), 8, 16, QLatin1Char('0'))
                         .arg(parsed.crc, 8, 16, QLatin1Char('0'));
        }
        return false;
    }
    if (parsed.entryCount == 0 || parsed.entryCount > MaxEntryCount) {
        if (error) *error = QStringLiteral("GPT 分区表项数量异常：%1").arg(parsed.entryCount);
        return false;
    }
    if (parsed.entrySize < 128 || parsed.entrySize > MaxEntrySize
        || parsed.entrySize % 8 != 0) {
        if (error) *error = QStringLiteral("GPT 分区表项大小异常：%1").arg(parsed.entrySize);
        return false;
    }
    *header = parsed;
    return true;
}

QByteArray MtkGpt::buildHeaderSector(const GptHeader& header, quint32 sectorSize)
{
    QByteArray sector(sectorSize, '\0');
    std::memcpy(sector.data(), kGptSignature, 8);
    write32(sector, 8, header.revision);
    write32(sector, 12, header.headerSize);
    write32(sector, 16, 0);
    write32(sector, 20, 0);
    write64(sector, 24, header.currentLba);
    write64(sector, 32, header.backupLba);
    write64(sector, 40, header.firstUsableLba);
    write64(sector, 48, header.lastUsableLba);
    sector.replace(56, 16, header.diskGuid.left(16).leftJustified(16, '\0'));
    write64(sector, 72, header.entriesLba);
    write32(sector, 80, header.entryCount);
    write32(sector, 84, header.entrySize);
    write32(sector, 88, header.entriesCrc);
    const quint32 crc = crc32(sector.left(header.headerSize));
    write32(sector, 16, crc);
    return sector;
}

QByteArray MtkGpt::buildEntriesRaw(const QVector<GptPartitionEntry>& entries,
                                   quint32 entryCount, quint32 entrySize)
{
    return entriesRawFor(entries, entryCount, entrySize);
}

QByteArray MtkGpt::protectiveMbr(quint64 totalSectors)
{
    QByteArray mbr(512, '\0');
    mbr[0x1BE + 4] = static_cast<char>(0xEE);
    write32(mbr, 0x1BE + 8, 1);
    write32(mbr, 0x1BE + 12, static_cast<quint32>(
        qMin<quint64>(totalSectors > 0 ? totalSectors - 1 : 0, 0xFFFFFFFFULL)));
    mbr[0x1FE] = static_cast<char>(0x55);
    mbr[0x1FF] = static_cast<char>(0xAA);
    return mbr;
}

bool MtkGpt::fromPrimaryBlock(const QByteArray& block, quint32 sectorSize,
                              MtkGptImage* image, QString* error,
                              quint64 expectedTotalSectors)
{
    if (!image) {
        if (error) *error = QStringLiteral("GPT 输出参数为空");
        return false;
    }
    *image = {};
    if (sectorSize != 512 && sectorSize != 4096) {
        if (block.size() >= 520
            && std::memcmp(block.constData() + 512, kGptSignature, 8) == 0) {
            sectorSize = 512;
        } else if (block.size() >= 4104
                   && std::memcmp(block.constData() + 4096, kGptSignature, 8) == 0) {
            sectorSize = 4096;
        } else {
            if (error) *error = QStringLiteral("找不到 GPT 头（512 / 4096 扇区均失败）");
            return false;
        }
    }
    if (block.size() < static_cast<qsizetype>(sectorSize) * 2) {
        if (error) *error = QStringLiteral("主 GPT 数据不足");
        return false;
    }

    GptHeader primary;
    if (!parseHeader(block.mid(sectorSize, sectorSize), sectorSize, &primary, error)) return false;
    if (primary.currentLba != 1) {
        if (error) *error = QStringLiteral("主 GPT current_lba 不是 1");
        return false;
    }
    const quint64 total = expectedTotalSectors > 0 ? expectedTotalSectors
                                                   : primary.backupLba + 1;
    if (total < 64) {
        if (error) *error = QStringLiteral("GPT 备份 LBA 无效，无法推算磁盘容量");
        return false;
    }
    if (primary.backupLba != total - 1) {
        if (error) {
            *error = QStringLiteral("主 GPT backup_lba（%1）与磁盘容量（%2 扇区）不匹配")
                         .arg(primary.backupLba).arg(total);
        }
        return false;
    }

    const quint64 entriesNeed = primary.entriesLba * sectorSize
        + static_cast<quint64>(primary.entryCount) * primary.entrySize;
    if (entriesNeed > static_cast<quint64>(block.size())) {
        if (error) *error = QStringLiteral("主 GPT 分区表被截断");
        return false;
    }
    const QByteArray entriesRaw = block.mid(
        static_cast<qsizetype>(primary.entriesLba * sectorSize),
        static_cast<qsizetype>(static_cast<quint64>(primary.entryCount) * primary.entrySize));
    if (crc32(entriesRaw) != primary.entriesCrc) {
        if (error) *error = QStringLiteral("主 GPT 分区表项 CRC32 错误");
        return false;
    }
    if (!parseEntries(entriesRaw, primary.entryCount, primary.entrySize,
                      &image->entries, error)) {
        return false;
    }

    const quint64 primaryLen = alignUp(entriesNeed, sectorSize);
    if (primaryLen > static_cast<quint64>(block.size())) {
        if (error) *error = QStringLiteral("主 GPT 原始数据长度不足");
        return false;
    }

    const quint64 arraySectors = (static_cast<quint64>(primary.entryCount) * primary.entrySize
                                  + sectorSize - 1) / sectorSize;
    if (total < arraySectors + 3) {
        if (error) *error = QStringLiteral("磁盘容量过小，容纳不下 GPT 备份区");
        return false;
    }
    const quint64 backupEntriesLba = total - 1 - arraySectors;

    GptHeader backup = primary;
    backup.currentLba = total - 1;
    backup.backupLba = 1;
    backup.entriesLba = backupEntriesLba;

    const quint64 backupLen = (total - backupEntriesLba) * sectorSize;
    QByteArray backupRaw(static_cast<qsizetype>(backupLen), '\0');
    backupRaw.replace(0, entriesRaw.size(), entriesRaw);
    const QByteArray backupHeader = buildHeaderSector(backup, sectorSize);
    backup.crc = read32(backupHeader, 16);
    backupRaw.replace(static_cast<qsizetype>(arraySectors * sectorSize),
                      static_cast<qsizetype>(sectorSize), backupHeader);

    image->sectorSize = sectorSize;
    image->totalSectors = total;
    image->primary = primary;
    image->backup = backup;
    image->primaryRaw = block.left(static_cast<qsizetype>(primaryLen));
    image->backupRaw = backupRaw;
    image->primaryStartLba = 0;
    image->backupStartLba = backupEntriesLba;

    QString reason;
    if (!mbrOk(image->primaryRaw, &reason)) image->warnings << reason;
    const QStringList errors = image->validate(false);
    if (!errors.isEmpty()) {
        if (error) *error = QStringLiteral("GPT 校验失败：%1").arg(errors.join(QStringLiteral("；")));
        return false;
    }
    return true;
}

bool MtkGpt::fromBlocks(const QByteArray& primaryBlock, const QByteArray& backupBlock,
                        quint32 sectorSize, MtkGptImage* image, QString* error,
                        quint64 backupBaseLba)
{
    if (!image) {
        if (error) *error = QStringLiteral("GPT 输出参数为空");
        return false;
    }
    *image = {};
    if (sectorSize != 512 && sectorSize != 4096) {
        if (error) *error = QStringLiteral("不支持的扇区大小：%1").arg(sectorSize);
        return false;
    }
    if (primaryBlock.size() < static_cast<qsizetype>(sectorSize) * 2
        || backupBlock.size() < static_cast<qsizetype>(sectorSize) * 2) {
        if (error) *error = QStringLiteral("主 / 备 GPT 数据不足");
        return false;
    }

    GptHeader primary;
    if (!parseHeader(primaryBlock.mid(sectorSize, sectorSize), sectorSize, &primary, error)) {
        return false;
    }
    if (primary.currentLba != 1) {
        if (error) *error = QStringLiteral("主 GPT current_lba 不是 1");
        return false;
    }
    const quint64 entriesNeed = primary.entriesLba * sectorSize
        + static_cast<quint64>(primary.entryCount) * primary.entrySize;
    if (entriesNeed > static_cast<quint64>(primaryBlock.size())) {
        if (error) *error = QStringLiteral("主 GPT 分区表被截断");
        return false;
    }
    const QByteArray primaryEntries = primaryBlock.mid(
        static_cast<qsizetype>(primary.entriesLba * sectorSize),
        static_cast<qsizetype>(static_cast<quint64>(primary.entryCount) * primary.entrySize));
    if (crc32(primaryEntries) != primary.entriesCrc) {
        if (error) *error = QStringLiteral("主 GPT 分区表项 CRC32 错误");
        return false;
    }

    GptHeader backup;
    if (!parseHeader(backupBlock.right(sectorSize), sectorSize, &backup, error)) return false;
    const quint64 total = backup.currentLba + 1;
    if (primary.backupLba != total - 1) {
        if (error) *error = QStringLiteral("主 GPT backup_lba 与备份 GPT 容量不一致");
        return false;
    }
    if (backup.backupLba != 1) {
        if (error) *error = QStringLiteral("备份 GPT backup_lba 不是 1");
        return false;
    }
    if (backup.entriesLba < backupBaseLba) {
        if (error) *error = QStringLiteral("备份 GPT 分区表 LBA 小于块起点");
        return false;
    }
    const quint64 bStart = (backup.entriesLba - backupBaseLba) * sectorSize;
    const quint64 bNeed = static_cast<quint64>(backup.entryCount) * backup.entrySize;
    if (bStart + bNeed > static_cast<quint64>(backupBlock.size())) {
        if (error) *error = QStringLiteral("备份 GPT 分区表被截断");
        return false;
    }
    const QByteArray backupEntries = backupBlock.mid(
        static_cast<qsizetype>(bStart), static_cast<qsizetype>(bNeed));
    if (crc32(backupEntries) != backup.entriesCrc) {
        if (error) *error = QStringLiteral("备份 GPT 分区表项 CRC32 错误");
        return false;
    }
    if (primaryEntries != backupEntries) {
        if (error) *error = QStringLiteral("主 GPT 和备份 GPT 分区表不一致");
        return false;
    }
    if (primary.diskGuid != backup.diskGuid) {
        if (error) *error = QStringLiteral("主 GPT 和备份 GPT 磁盘 GUID 不一致");
        return false;
    }
    if (!parseEntries(primaryEntries, primary.entryCount, primary.entrySize,
                      &image->entries, error)) {
        return false;
    }

    const quint64 primaryLen = alignUp(entriesNeed, sectorSize);
    if (primaryLen > static_cast<quint64>(primaryBlock.size())) {
        if (error) *error = QStringLiteral("主 GPT 原始数据长度不足");
        return false;
    }

    image->sectorSize = sectorSize;
    image->totalSectors = total;
    image->primary = primary;
    image->backup = backup;
    image->primaryRaw = primaryBlock.left(static_cast<qsizetype>(primaryLen));
    image->backupRaw = backupBlock.mid(static_cast<qsizetype>(bStart));
    image->primaryStartLba = 0;
    image->backupStartLba = backup.entriesLba;

    QString reason;
    if (!mbrOk(image->primaryRaw, &reason)) image->warnings << reason;
    const QStringList errors = image->validate(false);
    if (!errors.isEmpty()) {
        if (error) *error = QStringLiteral("GPT 校验失败：%1").arg(errors.join(QStringLiteral("；")));
        return false;
    }
    return true;
}

bool MtkGpt::parseDiskFile(const QString& path, MtkGptImage* image, QString* error)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        if (error) *error = QStringLiteral("无法打开磁盘镜像：%1").arg(file.errorString());
        return false;
    }
    const quint64 size = static_cast<quint64>(file.size());
    if (size < 1024) {
        if (error) *error = QStringLiteral("镜像太小，不可能包含 GPT");
        return false;
    }
    for (quint32 sectorSize : { 512U, 4096U }) {
        if (size % sectorSize != 0) continue;
        const quint64 total = size / sectorSize;
        if (!file.seek(0)) continue;
        QByteArray head = file.read(qMin<qint64>(static_cast<qint64>(size),
                                                 qMax<qint64>(1024 * 1024,
                                                              static_cast<qint64>(sectorSize * 2))));
        if (head.size() < static_cast<qsizetype>(sectorSize) * 2) continue;
        GptHeader primary;
        QString headerError;
        if (!parseHeader(head.mid(sectorSize, sectorSize), sectorSize, &primary, &headerError)) {
            continue;
        }
        if (primary.backupLba != total - 1) continue;
        const quint64 entriesNeed = primary.entriesLba * sectorSize
            + static_cast<quint64>(primary.entryCount) * primary.entrySize;
        if (entriesNeed > size) continue;
        if (static_cast<quint64>(head.size()) < entriesNeed) {
            if (!file.seek(0)) continue;
            head = file.read(static_cast<qint64>(entriesNeed));
            if (static_cast<quint64>(head.size()) < entriesNeed) continue;
        }
        const quint64 tailNeed = qMax<quint64>(0x10000,
            static_cast<quint64>(primary.entryCount) * primary.entrySize + 3ULL * sectorSize);
        const quint64 tailLen = qMin<quint64>(size, alignUp(tailNeed, sectorSize));
        if (!file.seek(static_cast<qint64>(size - tailLen))) continue;
        const QByteArray tail = file.read(static_cast<qint64>(tailLen));
        if (static_cast<quint64>(tail.size()) != tailLen) continue;
        const quint64 baseLba = (size - tailLen) / sectorSize;
        QString parseError;
        if (fromBlocks(head, tail, sectorSize, image, &parseError, baseLba)) return true;
    }
    if (error) *error = QStringLiteral("无法从磁盘镜像解析 GPT（512 / 4096 扇区均失败）");
    return false;
}

bool MtkGpt::buildImage(const QVector<GptPartitionEntry>& entries, quint64 totalSectors,
                        quint32 sectorSize, const QByteArray& diskGuid,
                        quint32 entryCount, quint32 entrySize,
                        quint64 firstUsable, quint64 lastUsable,
                        MtkGptImage* image, QString* error)
{
    if (!image) {
        if (error) *error = QStringLiteral("GPT 输出参数为空");
        return false;
    }
    *image = {};
    if (sectorSize != 512 && sectorSize != 4096) {
        if (error) *error = QStringLiteral("扇区大小必须是 512 或 4096");
        return false;
    }
    if (entryCount == 0 || entryCount > MaxEntryCount
        || entrySize < 128 || entrySize > MaxEntrySize || entrySize % 8 != 0) {
        if (error) *error = QStringLiteral("GPT 分区表项参数异常");
        return false;
    }
    const quint64 arrayBytes = static_cast<quint64>(entryCount) * entrySize;
    const quint64 arraySectors = (arrayBytes + sectorSize - 1) / sectorSize;
    if (totalSectors != 0 && totalSectors < arraySectors + 4) {
        if (error) *error = QStringLiteral("磁盘总扇区数容纳不下 GPT 备份区");
        return false;
    }
    if (totalSectors == 0) {
        quint64 maxEnd = 2 + arraySectors;
        for (const GptPartitionEntry& entry : entries) {
            if (entry.used() && entry.lastLba + 1 > maxEnd) maxEnd = entry.lastLba + 1;
        }
        totalSectors = maxEnd + arraySectors + 1;
    }
    if (totalSectors < 64 || totalSectors > 0xFFFFFFFFFFFFULL) {
        if (error) *error = QStringLiteral("磁盘总扇区数异常");
        return false;
    }
    const quint64 defaultFirst = 2 + arraySectors;
    const quint64 backupEntriesLba = totalSectors - 1 - arraySectors;
    const quint64 defaultLast = backupEntriesLba - 1;
    if (firstUsable == 0) firstUsable = defaultFirst;
    if (lastUsable == 0) lastUsable = defaultLast;
    if (firstUsable < defaultFirst || firstUsable > lastUsable) {
        if (error) *error = QStringLiteral("First Usable LBA 与主 GPT 冲突");
        return false;
    }
    if (lastUsable > defaultLast) {
        if (error) *error = QStringLiteral("Last Usable LBA 与备份 GPT 冲突");
        return false;
    }

    QVector<GptPartitionEntry> normalized = entries;
    for (GptPartitionEntry& entry : normalized) {
        if (!entry.used()) continue;
        if (entry.firstLba < firstUsable || entry.lastLba > lastUsable
            || entry.firstLba > entry.lastLba) {
            if (error) {
                *error = QStringLiteral("分区 %1 超出 GPT 可用范围").arg(entry.name);
            }
            return false;
        }
        if (entry.uniqueGuid.size() != 16) entry.uniqueGuid = randomGuid();
        if (entry.typeGuid.size() != 16) {
            entry.typeGuid = QByteArray(reinterpret_cast<const char*>(kBasicDataGuid), 16);
        }
    }

    const QByteArray entriesRaw = buildEntriesRaw(normalized, entryCount, entrySize);
    const quint32 entriesCrc = crc32(entriesRaw);
    const QByteArray guid = diskGuid.size() == 16 ? diskGuid : randomGuid();

    GptHeader primary;
    primary.revision = 0x00010000;
    primary.headerSize = 92;
    primary.currentLba = 1;
    primary.backupLba = totalSectors - 1;
    primary.firstUsableLba = firstUsable;
    primary.lastUsableLba = lastUsable;
    primary.diskGuid = guid;
    primary.entriesLba = 2;
    primary.entryCount = entryCount;
    primary.entrySize = entrySize;
    primary.entriesCrc = entriesCrc;

    GptHeader backup = primary;
    backup.currentLba = totalSectors - 1;
    backup.backupLba = 1;
    backup.entriesLba = backupEntriesLba;

    const QByteArray primaryHeader = buildHeaderSector(primary, sectorSize);
    primary.crc = read32(primaryHeader, 16);
    const QByteArray backupHeader = buildHeaderSector(backup, sectorSize);
    backup.crc = read32(backupHeader, 16);

    const quint64 primaryLen = alignUp(2 * sectorSize + arrayBytes, sectorSize);
    QByteArray primaryRaw(static_cast<qsizetype>(primaryLen), '\0');
    primaryRaw.replace(0, 512, protectiveMbr(totalSectors));
    primaryRaw.replace(sectorSize, sectorSize, primaryHeader);
    primaryRaw.replace(2 * sectorSize, static_cast<qsizetype>(arrayBytes), entriesRaw);

    const quint64 backupLen = (totalSectors - backupEntriesLba) * sectorSize;
    QByteArray backupRaw(static_cast<qsizetype>(backupLen), '\0');
    backupRaw.replace(0, static_cast<qsizetype>(arrayBytes), entriesRaw);
    backupRaw.replace(static_cast<qsizetype>(arraySectors * sectorSize),
                      static_cast<qsizetype>(sectorSize), backupHeader);

    image->sectorSize = sectorSize;
    image->totalSectors = totalSectors;
    image->primary = primary;
    image->backup = backup;
    image->entries = normalized;
    image->primaryRaw = primaryRaw;
    image->backupRaw = backupRaw;
    image->primaryStartLba = 0;
    image->backupStartLba = backupEntriesLba;

    const QStringList errors = image->validate(false);
    if (!errors.isEmpty()) {
        if (error) *error = QStringLiteral("生成的 GPT 校验失败：%1").arg(errors.join(QStringLiteral("；")));
        return false;
    }
    return true;
}

bool MtkGpt::buildFromLayout(const QVector<GptPartitionInput>& partitions,
                             quint64 totalSectors, quint32 sectorSize,
                             const QByteArray& diskGuid, MtkGptImage* image,
                             QString* error)
{
    if (sectorSize != 512 && sectorSize != 4096) {
        if (error) *error = QStringLiteral("扇区大小必须是 512 或 4096");
        return false;
    }
    const quint64 arraySectors = (static_cast<quint64>(DefaultEntryCount) * DefaultEntrySize
                                  + sectorSize - 1) / sectorSize;
    const quint64 firstUsable = 2 + arraySectors;

    QVector<GptPartitionEntry> entries;
    QSet<QString> seen;
    for (const GptPartitionInput& part : partitions) {
        const QString name = part.name.trimmed();
        if (name.isEmpty() || part.start == 0 || part.size == 0) continue;
        const QString lower = name.toLower();
        if (lower == QStringLiteral("pgpt") || lower == QStringLiteral("sgpt")
            || lower == QStringLiteral("gpt")) {
            continue;
        }
        const QString region = part.region.toUpper();
        if (!region.isEmpty() && !region.contains(QStringLiteral("USER"))
            && !region.contains(QStringLiteral("LU0"))) {
            continue;  // boot / rpmb / gp 区不放进 user GPT
        }
        if (seen.contains(name)) {
            if (error) *error = QStringLiteral("scatter 分区重复：%1").arg(name);
            return false;
        }
        seen.insert(name);
        if (part.start % sectorSize != 0 || part.size % sectorSize != 0) {
            if (error) {
                *error = QStringLiteral("分区 %1 的地址或大小未按 %2 字节扇区对齐")
                             .arg(name).arg(sectorSize);
            }
            return false;
        }
        const quint64 firstLba = part.start / sectorSize;
        const quint64 lastLba = firstLba + part.size / sectorSize - 1;
        if (firstLba < firstUsable) {
            if (error) *error = QStringLiteral("分区 %1 与 GPT 区重叠").arg(name);
            return false;
        }
        GptPartitionEntry entry;
        entry.typeGuid = QByteArray(reinterpret_cast<const char*>(kBasicDataGuid), 16);
        entry.uniqueGuid = randomGuid();
        entry.firstLba = firstLba;
        entry.lastLba = lastLba;
        entry.name = name;
        entries.append(entry);
    }
    if (entries.isEmpty()) {
        if (error) *error = QStringLiteral("scatter 没有可生成 GPT 的分区");
        return false;
    }
    std::sort(entries.begin(), entries.end(),
              [](const GptPartitionEntry& a, const GptPartitionEntry& b) {
                  return a.firstLba < b.firstLba;
              });
    if (totalSectors == 0) {
        quint64 maxEnd = 0;
        for (const GptPartitionEntry& entry : entries) {
            if (entry.lastLba + 1 > maxEnd) maxEnd = entry.lastLba + 1;
        }
        totalSectors = maxEnd + arraySectors + 1;
    }
    if (totalSectors < arraySectors + 4) {
        if (error) *error = QStringLiteral("磁盘容量容纳不下 GPT 备份区");
        return false;
    }
    const quint64 backupEntriesLba = totalSectors - 1 - arraySectors;
    const quint64 lastUsable = backupEntriesLba - 1;
    for (const GptPartitionEntry& entry : entries) {
        if (entry.lastLba > lastUsable) {
            if (error) *error = QStringLiteral("分区 %1 超出磁盘容量").arg(entry.name);
            return false;
        }
    }
    return buildImage(entries, totalSectors, sectorSize, diskGuid,
                      DefaultEntryCount, DefaultEntrySize,
                      firstUsable, lastUsable, image, error);
}

bool MtkGpt::saveDirectory(const MtkGptImage& image, const QString& directory, QString* error)
{
    if (!QDir().mkpath(directory)) {
        if (error) *error = QStringLiteral("无法创建 GPT 备份目录：%1").arg(directory);
        return false;
    }
    const QString primaryPath = QDir(directory).absoluteFilePath(QStringLiteral("pgpt.bin"));
    const QString backupPath = QDir(directory).absoluteFilePath(QStringLiteral("sgpt.bin"));
    {
        QSaveFile out(primaryPath);
        if (!out.open(QIODevice::WriteOnly) || out.write(image.primaryRaw) != image.primaryRaw.size()
            || !out.commit()) {
            if (error) *error = QStringLiteral("写入 pgpt.bin 失败：%1").arg(out.errorString());
            return false;
        }
    }
    {
        QSaveFile out(backupPath);
        if (!out.open(QIODevice::WriteOnly) || out.write(image.backupRaw) != image.backupRaw.size()
            || !out.commit()) {
            if (error) *error = QStringLiteral("写入 sgpt.bin 失败：%1").arg(out.errorString());
            return false;
        }
    }

    QJsonObject summary;
    summary.insert(QStringLiteral("sector_size"), static_cast<qint64>(image.sectorSize));
    summary.insert(QStringLiteral("total_sectors"), static_cast<qint64>(image.totalSectors));
    summary.insert(QStringLiteral("disk_size"), static_cast<qint64>(image.diskSize()));
    summary.insert(QStringLiteral("disk_guid"), image.diskGuidString());
    summary.insert(QStringLiteral("primary_lba"), static_cast<qint64>(image.primary.currentLba));
    summary.insert(QStringLiteral("backup_lba"), static_cast<qint64>(image.backup.currentLba));
    summary.insert(QStringLiteral("first_usable_lba"), static_cast<qint64>(image.primary.firstUsableLba));
    summary.insert(QStringLiteral("last_usable_lba"), static_cast<qint64>(image.primary.lastUsableLba));
    summary.insert(QStringLiteral("entry_count"), static_cast<qint64>(image.primary.entryCount));
    summary.insert(QStringLiteral("entry_size"), static_cast<qint64>(image.primary.entrySize));
    summary.insert(QStringLiteral("partitions"), static_cast<qint64>(image.usedEntries().size()));
    QJsonArray warnings;
    for (const QString& warning : image.warnings) warnings.append(warning);
    summary.insert(QStringLiteral("warnings"), warnings);

    QJsonArray partitions;
    for (const GptPartitionEntry& entry : image.usedEntries()) {
        QJsonObject part;
        part.insert(QStringLiteral("name"), entry.name);
        part.insert(QStringLiteral("type_guid"), guidToString(entry.typeGuid));
        part.insert(QStringLiteral("unique_guid"), guidToString(entry.uniqueGuid));
        part.insert(QStringLiteral("first_lba"), static_cast<qint64>(entry.firstLba));
        part.insert(QStringLiteral("last_lba"), static_cast<qint64>(entry.lastLba));
        part.insert(QStringLiteral("size"), static_cast<qint64>(entry.sectorCount() * image.sectorSize));
        part.insert(QStringLiteral("attributes"), static_cast<qint64>(entry.attributes));
        partitions.append(part);
    }
    summary.insert(QStringLiteral("partition_list"), partitions);

    QJsonObject meta;
    meta.insert(QStringLiteral("format"), QStringLiteral("MTK9400_GPT_BACKUP"));
    meta.insert(QStringLiteral("version"), 1);
    meta.insert(QStringLiteral("created"),
                QDateTime::currentDateTime().toString(QStringLiteral("yyyy-MM-dd HH:mm:ss")));
    meta.insert(QStringLiteral("sector_size"), static_cast<qint64>(image.sectorSize));
    meta.insert(QStringLiteral("total_sectors"), static_cast<qint64>(image.totalSectors));
    meta.insert(QStringLiteral("disk_size"), static_cast<qint64>(image.diskSize()));
    meta.insert(QStringLiteral("disk_guid"), image.diskGuidString());
    meta.insert(QStringLiteral("primary_sha256"),
                QString::fromLatin1(kc::crypto::hashBytes(image.primaryRaw, kc::crypto::HashAlgo::Sha256).toHex()));
    meta.insert(QStringLiteral("backup_sha256"),
                QString::fromLatin1(kc::crypto::hashBytes(image.backupRaw, kc::crypto::HashAlgo::Sha256).toHex()));
    meta.insert(QStringLiteral("primary_length"), static_cast<qint64>(image.primaryRaw.size()));
    meta.insert(QStringLiteral("backup_length"), static_cast<qint64>(image.backupRaw.size()));
    meta.insert(QStringLiteral("summary"), summary);

    QSaveFile out(QDir(directory).absoluteFilePath(QStringLiteral("gpt.json")));
    if (!out.open(QIODevice::WriteOnly)
        || out.write(QJsonDocument(meta).toJson(QJsonDocument::Indented)) < 0
        || !out.commit()) {
        if (error) *error = QStringLiteral("写入 gpt.json 失败：%1").arg(out.errorString());
        return false;
    }
    return true;
}

bool MtkGpt::loadDirectory(const QString& directory, MtkGptImage* image, QString* error)
{
    const QString metaPath = QDir(directory).absoluteFilePath(QStringLiteral("gpt.json"));
    const QString primaryPath = QDir(directory).absoluteFilePath(QStringLiteral("pgpt.bin"));
    const QString backupPath = QDir(directory).absoluteFilePath(QStringLiteral("sgpt.bin"));
    QFile metaFile(metaPath);
    QFile primaryFile(primaryPath);
    QFile backupFile(backupPath);
    if (!metaFile.open(QIODevice::ReadOnly) || !primaryFile.open(QIODevice::ReadOnly)
        || !backupFile.open(QIODevice::ReadOnly)) {
        if (error) *error = QStringLiteral("GPT 备份目录缺少 gpt.json / pgpt.bin / sgpt.bin");
        return false;
    }
    QJsonParseError parseError;
    const QJsonDocument doc = QJsonDocument::fromJson(metaFile.readAll(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !doc.isObject()) {
        if (error) *error = QStringLiteral("gpt.json 不是合法 JSON：%1").arg(parseError.errorString());
        return false;
    }
    const QJsonObject meta = doc.object();
    if (meta.value(QStringLiteral("format")).toString() != QStringLiteral("MTK9400_GPT_BACKUP")
        || meta.value(QStringLiteral("version")).toInt() != 1) {
        if (error) *error = QStringLiteral("不是受支持的 GPT 备份格式");
        return false;
    }
    const QByteArray primary = primaryFile.readAll();
    const QByteArray backup = backupFile.readAll();
    const QString primaryHash = QString::fromLatin1(
        kc::crypto::hashBytes(primary, kc::crypto::HashAlgo::Sha256).toHex());
    const QString backupHash = QString::fromLatin1(
        kc::crypto::hashBytes(backup, kc::crypto::HashAlgo::Sha256).toHex());
    if (primaryHash.compare(meta.value(QStringLiteral("primary_sha256")).toString(),
                            Qt::CaseInsensitive) != 0) {
        if (error) *error = QStringLiteral("pgpt.bin SHA256 校验失败");
        return false;
    }
    if (backupHash.compare(meta.value(QStringLiteral("backup_sha256")).toString(),
                           Qt::CaseInsensitive) != 0) {
        if (error) *error = QStringLiteral("sgpt.bin SHA256 校验失败");
        return false;
    }
    if (primary.size() != meta.value(QStringLiteral("primary_length")).toInt()
        || backup.size() != meta.value(QStringLiteral("backup_length")).toInt()) {
        if (error) *error = QStringLiteral("GPT 备份长度与元数据不一致");
        return false;
    }
    const quint32 sectorSize = static_cast<quint32>(meta.value(QStringLiteral("sector_size")).toInt());
    if (sectorSize != 512 && sectorSize != 4096) {
        if (error) *error = QStringLiteral("GPT 备份的扇区大小无效");
        return false;
    }
    GptHeader backupHeader;
    if (!parseHeader(backup.right(static_cast<qsizetype>(sectorSize)), sectorSize,
                     &backupHeader, error)) {
        return false;
    }
    if (!fromBlocks(primary, backup, sectorSize, image, error, backupHeader.entriesLba)) {
        return false;
    }
    const quint64 metaTotal = static_cast<quint64>(
        meta.value(QStringLiteral("total_sectors")).toDouble());
    if (metaTotal != 0 && metaTotal != image->totalSectors) {
        if (error) *error = QStringLiteral("GPT 备份容量与元数据不一致");
        return false;
    }
    return true;
}

QString MtkGpt::summaryText(const MtkGptImage& image)
{
    QString text = QStringLiteral(
        "扇区：%1 B\n容量：%2 扇区（%3）\n磁盘 GUID：%4\n"
        "主 GPT：LBA %5 / 备份 GPT：LBA %6\n可用 LBA：%7 – %8\n分区：%9 个")
        .arg(image.sectorSize)
        .arg(image.totalSectors)
        .arg(image.diskSize())
        .arg(image.diskGuidString())
        .arg(image.primary.currentLba)
        .arg(image.backup.currentLba)
        .arg(image.primary.firstUsableLba)
        .arg(image.primary.lastUsableLba)
        .arg(image.usedEntries().size());
    if (!image.warnings.isEmpty()) {
        text += QStringLiteral("\n警告：%1").arg(image.warnings.join(QStringLiteral("；")));
    }
    return text;
}

} // namespace kc::mtk
