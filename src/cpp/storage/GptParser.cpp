#include "storage/GptParser.h"

#include <QByteArray>
#include <QUuid>
#include <QtEndian>

#include <algorithm>
#include <array>
#include <cstring>
#include <limits>

namespace swt::edl {
namespace {

quint32 u32(QByteArrayView data, qsizetype offset)
{
    return qFromLittleEndian<quint32>(reinterpret_cast<const uchar*>(data.data() + offset));
}

quint64 u64(QByteArrayView data, qsizetype offset)
{
    return qFromLittleEndian<quint64>(reinterpret_cast<const uchar*>(data.data() + offset));
}

void put32(QByteArray* data, qsizetype offset, quint32 value)
{
    const quint32 little = qToLittleEndian(value);
    std::memcpy(data->data() + offset, &little, sizeof(little));
}

bool allZero(QByteArrayView bytes)
{
    for (const char byte : bytes) {
        if (byte != 0) return false;
    }
    return true;
}

/// CRC-32（IEEE 802.3）。与 kc::mtk::MtkGpt::crc32 同口径；EDL 核心不依赖 MTK 模块。
quint32 crc32(QByteArrayView data)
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

/// 找 GPT 头偏移。优先调用方给的扇区大小，再尝试 512/4096（4Kn 设备上调用方
/// 可能传错），避免因为扇区口径不一致而把正确的 CRC 判成错误。
qsizetype locateHeader(QByteArrayView data, quint32 sectorSize, quint32* detected)
{
    quint32 candidates[] = {sectorSize, 512U, 4096U};
    for (quint32 candidate : candidates) {
        if (candidate == 0 || data.size() < static_cast<qsizetype>(candidate) + 92) continue;
        if (data.sliced(candidate, 8) == QByteArrayView("EFI PART", 8)) {
            if (detected) *detected = candidate;
            return static_cast<qsizetype>(candidate);
        }
    }
    return -1;
}

struct HeaderFields {
    qsizetype offset = -1;
    quint32 sectorSize = 0;
    quint32 headerSize = 0;
    quint64 entryLba = 0;
    quint32 entryCount = 0;
    quint32 entrySize = 0;
    qsizetype arrayOffset = 0;
    qsizetype arrayBytes = 0;
};

bool readHeaderFields(QByteArrayView data, quint32 sectorSize, HeaderFields* out)
{
    if (!out) return false;
    quint32 detected = 0;
    const qsizetype header = locateHeader(data, sectorSize, &detected);
    if (header < 0) return false;
    const quint32 headerSize = u32(data, header + 12);
    if (headerSize < 92 || headerSize > 16384 ||
        data.size() < header + static_cast<qsizetype>(headerSize)) return false;
    const quint64 entryLba = u64(data, header + 72);
    const quint32 entryCount = u32(data, header + 80);
    quint32 entrySize = u32(data, header + 84);
    if (entryCount == 0 || entryCount > 4096 || entrySize < 128 || entrySize > 4096) return false;

    const quint64 arrayOffset = entryLba * static_cast<quint64>(detected);
    const quint64 arrayBytes = static_cast<quint64>(entryCount) * entrySize;
    if (arrayOffset > static_cast<quint64>(data.size()) ||
        arrayBytes > static_cast<quint64>(data.size()) - arrayOffset) return false;

    out->offset = header;
    out->sectorSize = detected;
    out->headerSize = headerSize;
    out->entryLba = entryLba;
    out->entryCount = entryCount;
    out->entrySize = entrySize;
    out->arrayOffset = static_cast<qsizetype>(arrayOffset);
    out->arrayBytes = static_cast<qsizetype>(arrayBytes);
    return true;
}

QString gptGuid(QByteArrayView bytes)
{
    if (bytes.size() != 16) return {};
    QByteArray rfc(bytes.data(), bytes.size());
    std::reverse(rfc.begin(), rfc.begin() + 4);
    std::reverse(rfc.begin() + 4, rfc.begin() + 6);
    std::reverse(rfc.begin() + 6, rfc.begin() + 8);
    return QUuid::fromRfc4122(rfc).toString(QUuid::WithoutBraces).toUpper();
}

QString utf16Name(QByteArrayView bytes)
{
    QString name;
    name.reserve(bytes.size() / 2);
    for (qsizetype i = 0; i + 1 < bytes.size(); i += 2) {
        const quint16 value = qFromLittleEndian<quint16>(
            reinterpret_cast<const uchar*>(bytes.data() + i));
        if (value == 0) break;
        name.append(QChar(value));
    }
    return name.trimmed();
}

QString crcWarningText(const GptCrcStatus& status)
{
    QStringList problems;
    if (!status.headerCrcOk) {
        problems.push_back(QStringLiteral("头 CRC：文件内 0x%1，计算 0x%2")
                               .arg(status.storedHeaderCrc, 8, 16, QLatin1Char('0'))
                               .arg(status.computedHeaderCrc, 8, 16, QLatin1Char('0')));
    }
    if (!status.entriesCrcOk) {
        problems.push_back(QStringLiteral("分区数组 CRC：文件内 0x%1，计算 0x%2")
                               .arg(status.storedEntriesCrc, 8, 16, QLatin1Char('0'))
                               .arg(status.computedEntriesCrc, 8, 16, QLatin1Char('0')));
    }
    return QStringLiteral("GPT CRC 不匹配（%1）；写入时会自动重算，读表结果仅供参考")
        .arg(problems.join(QStringLiteral("；")));
}

} // namespace

GptCrcStatus GptParser::checkCrcs(QByteArrayView data, quint32 sectorSize)
{
    GptCrcStatus status;
    HeaderFields fields;
    if (!readHeaderFields(data, sectorSize, &fields)) return status;
    status.structureValid = true;
    status.detectedSectorSize = fields.sectorSize;
    status.storedHeaderCrc = u32(data, fields.offset + 16);
    status.storedEntriesCrc = u32(data, fields.offset + 88);
    status.computedEntriesCrc = crc32(data.sliced(fields.arrayOffset, fields.arrayBytes));

    QByteArray header(data.data() + fields.offset, static_cast<qsizetype>(fields.headerSize));
    std::fill_n(header.begin() + 16, 4, char(0));
    status.computedHeaderCrc = crc32(header);
    status.headerCrcOk = status.storedHeaderCrc == status.computedHeaderCrc;
    status.entriesCrcOk = status.storedEntriesCrc == status.computedEntriesCrc;
    return status;
}

bool GptParser::updatePrimaryCrcs(QByteArray* data, quint32 sectorSize, QString* error)
{
    if (!data) {
        if (error) *error = QStringLiteral("GPT CRC 重算：数据为空");
        return false;
    }
    HeaderFields fields;
    if (!readHeaderFields(*data, sectorSize, &fields)) {
        if (error) *error = QStringLiteral("GPT CRC 重算：未找到有效的 EFI PART 头或分区数组越界");
        return false;
    }
    put32(data, fields.offset + 88,
          crc32(QByteArrayView(*data).sliced(fields.arrayOffset, fields.arrayBytes)));
    QByteArray header(data->constData() + fields.offset,
                      static_cast<qsizetype>(fields.headerSize));
    std::fill_n(header.begin() + 16, 4, char(0));
    put32(data, fields.offset + 16, crc32(header));
    return true;
}

bool GptParser::updateBackupRegionCrcs(QByteArray* data, quint32 sectorSize,
                                       quint64 regionStartLba, QString* error)
{
    if (!data || sectorSize == 0 || data->size() < static_cast<qsizetype>(sectorSize) ||
        data->size() % static_cast<qsizetype>(sectorSize) != 0) {
        if (error) *error = QStringLiteral("备份 GPT CRC 重算：数据长度不是扇区整数倍");
        return false;
    }
    const qsizetype header = data->size() - static_cast<qsizetype>(sectorSize);
    if (QByteArrayView(*data).sliced(header, 8) != QByteArrayView("EFI PART", 8)) {
        if (error) *error = QStringLiteral("备份 GPT CRC 重算：末尾扇区缺少 EFI PART 签名");
        return false;
    }
    const quint32 headerSize = u32(*data, header + 12);
    if (headerSize < 92 || headerSize > sectorSize) {
        if (error) *error = QStringLiteral("备份 GPT CRC 重算：头长度异常");
        return false;
    }
    const quint64 entryLba = u64(*data, header + 72);
    const quint32 entryCount = u32(*data, header + 80);
    quint32 entrySize = u32(*data, header + 84);
    if (entryCount == 0 || entryCount > 4096) {
        if (error) *error = QStringLiteral("备份 GPT CRC 重算：分区项数量异常");
        return false;
    }
    entrySize = qMax(entrySize, 128U);
    if (entryLba < regionStartLba) {
        if (error) *error = QStringLiteral("备份 GPT CRC 重算：分区数组 LBA 小于区域起点");
        return false;
    }
    const quint64 arrayOffset = (entryLba - regionStartLba) * static_cast<quint64>(sectorSize);
    const quint64 arrayBytes = static_cast<quint64>(entryCount) * entrySize;
    if (arrayOffset > static_cast<quint64>(data->size()) ||
        arrayBytes > static_cast<quint64>(data->size()) - arrayOffset) {
        if (error) *error = QStringLiteral("备份 GPT CRC 重算：分区数组越界");
        return false;
    }
    put32(data, header + 88,
          crc32(QByteArrayView(*data).sliced(static_cast<qsizetype>(arrayOffset),
                                             static_cast<qsizetype>(arrayBytes))));
    QByteArray headerCopy(data->constData() + header, static_cast<qsizetype>(headerSize));
    std::fill_n(headerCopy.begin() + 16, 4, char(0));
    put32(data, header + 16, crc32(headerCopy));
    return true;
}

bool GptParser::parse(QByteArrayView data, quint32 sectorSize, quint32 lun,
                      QVector<PartitionInfo>* partitions, QString* error,
                      QString* crcWarning)
{
    if (!partitions || sectorSize < 512 || data.size() < static_cast<qsizetype>(sectorSize * 2ULL)) {
        if (error) *error = QStringLiteral("GPT 数据长度不足");
        return false;
    }

    const qsizetype header = sectorSize;
    if (data.sliced(header, 8) != QByteArrayView("EFI PART", 8)) {
        if (error) *error = QStringLiteral("未找到 GPT 头签名");
        return false;
    }

    const quint32 headerSize = u32(data, header + 12);
    const quint64 entryLba = u64(data, header + 72);
    const quint32 entryCount = u32(data, header + 80);
    const quint32 entrySize = u32(data, header + 84);
    if (headerSize < 92 || headerSize > sectorSize || entrySize < 128 || entrySize > 4096 ||
        entryCount == 0 || entryCount > 4096) {
        if (error) *error = QStringLiteral("GPT 头字段异常");
        return false;
    }

    if (entryLba > std::numeric_limits<quint64>::max() / sectorSize) {
        if (error) *error = QStringLiteral("GPT 分区项起始地址溢出");
        return false;
    }
    const quint64 tableOffset = entryLba * sectorSize;
    const quint64 tableBytes = static_cast<quint64>(entryCount) * entrySize;
    if (tableOffset > static_cast<quint64>(data.size()) ||
        tableBytes > static_cast<quint64>(data.size()) - tableOffset) {
        if (error) *error = QStringLiteral("GPT 分区项超出已读取范围");
        return false;
    }

    partitions->clear();
    for (quint32 index = 0; index < entryCount; ++index) {
        const qsizetype offset = static_cast<qsizetype>(tableOffset + static_cast<quint64>(index) * entrySize);
        const QByteArrayView entry = data.sliced(offset, entrySize);
        if (allZero(entry.first(16))) continue;

        PartitionInfo partition;
        partition.typeGuid = gptGuid(entry.sliced(0, 16));
        partition.uniqueGuid = gptGuid(entry.sliced(16, 16));
        partition.firstLba = u64(entry, 32);
        partition.lastLba = u64(entry, 40);
        partition.attributes = u64(entry, 48);
        partition.name = utf16Name(entry.sliced(56, qMin<qsizetype>(72, entrySize - 56)));
        partition.lun = lun;
        if (partition.lastLba >= partition.firstLba) partitions->push_back(std::move(partition));
    }

    if (partitions->isEmpty()) {
        if (error) *error = QStringLiteral("GPT 中没有有效分区项");
        return false;
    }
    if (crcWarning) {
        const GptCrcStatus status = checkCrcs(data, sectorSize);
        if (status.structureValid && (!status.headerCrcOk || !status.entriesCrcOk)) {
            *crcWarning = crcWarningText(status);
        }
    }
    return true;
}

} // namespace swt::edl
