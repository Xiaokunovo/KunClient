#include "protocol/Firehose.h"

#include "core/DeviceIdentity.h"
#include "kc/config/AppSettings.h"
#include "storage/LunCapacity.h"
#include "transport/SerialTransport.h"

#include <QBuffer>
#include <QElapsedTimer>
#include <QFile>
#include <QFileInfo>
#include <QIODevice>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRegularExpression>
#include <QThread>
#include <QXmlStreamReader>
#include <QtEndian>

#include <algorithm>
#include <cstring>
#include <functional>
#include <limits>
#include <utility>

namespace swt::edl {
namespace {

QString xmlEnvelope(const QString& element)
{
    return QStringLiteral("<?xml version=\"1.0\" ?><data>%1</data>").arg(element);
}

QString joinedMessages(const FirehoseResponse& response)
{
    return response.messages.isEmpty() ? QStringLiteral("目标返回 NAK")
                                       : response.messages.join(QStringLiteral(" | "));
}

/// 单条命令允许累计的 Firehose 日志上限。
///
/// 单帧已有 2 MiB 上限，但一个「只吐日志不回 ACK」的设备可以连续发上千帧：
/// 最坏 1024 × 2 MiB = 2 GiB —— 用户看到的是「EDL 通信卡死/内存爆掉」。这里给
/// 累计量兜底，超限按协议错误中断，而不是继续往内存里堆。
constexpr qsizetype kMaxAccumulatedXmlBytes = 8 * 1024 * 1024;
constexpr qsizetype kMaxAccumulatedMessageChars = 4 * 1024 * 1024;

qsizetype totalChars(const QStringList& messages)
{
    qsizetype total = 0;
    for (const QString& message : messages) total += message.size();
    return total;
}

QString accumulatedFrameLimitError()
{
    return QStringLiteral("Firehose 日志帧累计超限（>%1 MiB），已中止")
        .arg(kMaxAccumulatedXmlBytes / (1024 * 1024));
}

/// 单条 `<erase>` 的最大分片：2 GiB。
///
/// 设备 loader 对单条 erase 的范围有自己的上限，超了**不会 NAK**：它会照常回
/// ACK，只擦前面一段。2026-11-14 实测（SM6150 / SM6150 平台的 10 GiB super）：
/// 命令 1 秒就回来，首扇区已清零、尾扇区逐字节原样，于是「擦除回读校验」把整段
/// 判成假擦除，批量擦除在第 12/86 个分区就中止。整盘擦除（EdlWorker::eraseLun）
/// 早就按 2 GiB 分片，分区擦除却没有 —— 现在统一放到协议层，任何调用方都拿到
/// 分片 + 逐片多点哨兵校验，谁也别指望一条命令擦完几十 GB。
constexpr quint64 kEraseSliceBytes = 2ULL << 30;

/// 回读校验用：整段为 0 时才返回 true（空/已擦除的分区前后一致属于正常，不算假擦除）。
bool isAllZero(const QByteArray& data)
{
    if (data.isEmpty()) return false;
    for (const char byte : data) {
        if (byte != 0) return false;
    }
    return true;
}

/// RAW 传输吞吐（MiB/s）。刷写速率是这台工具最常被问的指标，没有实测数字
/// 就只能靠感觉调参；这里只做除法，不引入任何计时开销。
QString throughputText(quint64 bytes, qint64 elapsedMs)
{
    if (bytes == 0) return QStringLiteral("0 MiB/s");
    const double seconds = qMax<qint64>(elapsedMs, 1) / 1000.0;
    const double mib = static_cast<double>(bytes) / (1024.0 * 1024.0);
    return QStringLiteral("%1 MiB/s").arg(mib / seconds, 0, 'f', 1);
}

/// 设备在 configure NAK 的日志里报实际上限（属性名大小写随 programmer 而异）：
///   "MaxPayloadSizeToTargetInBytesSupported = 1048576"
/// 高通部分 loader 只认 1MB，若主机执意发更大值直接 NAK。解析出该值让
/// configure 降档重试；找不到返回 0。
quint64 parseSupportedPayload(const QStringList& messages)
{
    static const QRegularExpression pattern(
        QStringLiteral("MaxPayloadSizeToTargetInBytesSupported\\s*=\\s*(\\d+)"),
        QRegularExpression::CaseInsensitiveOption);
    for (const QString& message : messages) {
        const QRegularExpressionMatch match = pattern.match(message);
        if (!match.hasMatch()) continue;
        bool ok = false;
        const quint64 value = match.captured(1).toULongLong(&ok);
        if (ok && value >= 4096) return value;
    }
    return 0;
}

QString humanBytes(quint64 bytes)
{
    static const char* units[] = {"B", "KB", "MB", "GB", "TB"};
    double value = static_cast<double>(bytes);
    int unit = 0;
    while (value >= 1024.0 && unit < 4) {
        value /= 1024.0;
        ++unit;
    }
    return QStringLiteral("%1 %2").arg(value, 0, 'f', unit == 0 ? 0 : 2).arg(units[unit]);
}

bool fixedAsciiField(QByteArrayView field, QString* value)
{
    qsizetype end = field.indexOf('\0');
    if (end < 0) end = field.size();
    for (qsizetype i = 0; i < end; ++i) {
        const uchar ch = static_cast<uchar>(field[i]);
        if (ch < 0x20 || ch > 0x7e) return false;
    }
    for (qsizetype i = end; i < field.size(); ++i) {
        if (field[i] != '\0') return false;
    }
    if (value) *value = QString::fromLatin1(field.first(end)).trimmed();
    return true;
}

QHash<QString, QString> parseVipSignedFilenames(const QString& digestPath)
{
    constexpr qsizetype recordSize = 132;
    constexpr qsizetype labelOffset = 32;
    constexpr qsizetype filenameOffset = 64;
    constexpr qsizetype fieldSize = 32;

    QFile file(digestPath);
    if (!file.open(QIODevice::ReadOnly)) return {};
    const QByteArray data = file.readAll();
    if (data.size() < recordSize) return {};

    // OPPO Digest variants wrap the same 132-byte partition records in several
    // different containers. Determine the record alignment from stable labels
    // instead of assuming one ELF/program-header layout.
    QHash<qsizetype, int> alignmentVotes;
    const QList<QByteArray> anchors{
        QByteArrayLiteral("ssd\0"), QByteArrayLiteral("persist\0"),
        QByteArrayLiteral("misc\0"), QByteArrayLiteral("PrimaryGPT\0"),
        QByteArrayLiteral("BackupGPT\0")
    };
    for (const QByteArray& anchor : anchors) {
        qsizetype position = 0;
        while ((position = data.indexOf(anchor, position)) >= 0) {
            if (position >= labelOffset) {
                alignmentVotes[(position - labelOffset) % recordSize] += 1;
            }
            position += anchor.size();
        }
    }

    qsizetype alignment = -1;
    int bestVotes = 0;
    for (auto it = alignmentVotes.cbegin(); it != alignmentVotes.cend(); ++it) {
        if (it.value() > bestVotes) {
            alignment = it.key();
            bestVotes = it.value();
        }
    }
    if (alignment < 0 || bestVotes < 2) return {};

    QHash<QString, QString> result;
    const QByteArrayView view(data);
    for (qsizetype record = alignment; record + recordSize <= data.size();
         record += recordSize) {
        QString label;
        QString filename;
        if (!fixedAsciiField(view.sliced(record + labelOffset, fieldSize), &label) ||
            !fixedAsciiField(view.sliced(record + filenameOffset, fieldSize), &filename) ||
            label.isEmpty()) {
            continue;
        }

        bool flagsValid = true;
        for (qsizetype offset = 96; offset < 116; offset += 4) {
            const quint32 flag = qFromLittleEndian<quint32>(
                reinterpret_cast<const uchar*>(data.constData() + record + offset));
            if (flag > 1) {
                flagsValid = false;
                break;
            }
        }
        if (!flagsValid) continue;
        result.insert(label.toLower(), filename);
    }
    return result;
}

QString firehoseToken(QString value, const QString& fallback)
{
    value = QFileInfo(value).fileName().trimmed();
    value.replace(QRegularExpression(QStringLiteral("[^A-Za-z0-9_.-]")), QStringLiteral("_"));
    if (value.size() > 96) value.truncate(96);
    return value.isEmpty() ? fallback : value;
}

struct VipIdentity {
    QString label;
    QString filename;
};

void appendVipIdentity(QVector<VipIdentity>* identities, const QString& label,
                       const QString& filename)
{
    for (const VipIdentity& current : std::as_const(*identities)) {
        if (current.label.compare(label, Qt::CaseInsensitive) == 0 &&
            current.filename.compare(filename, Qt::CaseInsensitive) == 0) {
            return;
        }
    }
    identities->push_back({label, filename});
}

bool isBenignFirehoseNoise(const QString& message)
{
    // A USB zero-length packet may be reported as command id 0 by OPPO's
    // programmer. It is transport framing rather than an operation failure;
    // the following XML command is still parsed and acknowledged normally.
    return message.trimmed().compare(
               QStringLiteral("ERROR: Failed to read XML command 0"),
               Qt::CaseInsensitive) == 0;
}

QVector<VipIdentity> vipIdentityStrategies(const QHash<QString, QString>& signedFilenames,
                                           const QString& label, const QString& filename,
                                           quint32 lun, bool directGptRead = false)
{
    QVector<VipIdentity> result;
    if (directGptRead) {
        result.push_back({QStringLiteral("PrimaryGPT"),
                          QStringLiteral("gpt_main%1.bin").arg(lun)});
        return result;
    }

    const QString safeLabel = firehoseToken(label, QStringLiteral("buffer"));

    // PrimaryGPT/BackupGPT occur once per UFS LUN. A label-only hash keeps the
    // last record, so always derive these filenames from the requested LUN.
    if (safeLabel.compare(QStringLiteral("PrimaryGPT"), Qt::CaseInsensitive) == 0) {
        appendVipIdentity(&result, QStringLiteral("PrimaryGPT"),
                          QStringLiteral("gpt_main%1.bin").arg(lun));
    } else if (safeLabel.compare(QStringLiteral("BackupGPT"), Qt::CaseInsensitive) == 0) {
        appendVipIdentity(&result, QStringLiteral("BackupGPT"),
                          QStringLiteral("gpt_backup%1.bin").arg(lun));
    }

    const auto signedFile = signedFilenames.constFind(label.trimmed().toLower());
    if (signedFile != signedFilenames.cend() && !signedFile.value().isEmpty()) {
        appendVipIdentity(&result, safeLabel,
                          firehoseToken(signedFile.value(), QStringLiteral("buffer.bin")));
    }

    appendVipIdentity(&result, QStringLiteral("BackupGPT"),
                      QStringLiteral("gpt_backup%1.bin").arg(lun));
    appendVipIdentity(&result, safeLabel, QStringLiteral("gpt_backup0.bin"));
    appendVipIdentity(&result, safeLabel,
                      firehoseToken(filename, safeLabel + QStringLiteral(".bin")));
    appendVipIdentity(&result, safeLabel, safeLabel + QStringLiteral(".img"));
    appendVipIdentity(&result, safeLabel, safeLabel + QStringLiteral(".bin"));
    appendVipIdentity(&result, QStringLiteral("ssd"), QStringLiteral("ssd"));
    appendVipIdentity(&result, QStringLiteral("buffer"), QStringLiteral("buffer.bin"));
    appendVipIdentity(&result, {}, {});
    return result;
}

QString vipAttributes(const VipIdentity& identity, const QString& suffix = {})
{
    if (identity.label.isEmpty()) return suffix;
    if (identity.filename.isEmpty()) {
        return QStringLiteral(" label=\"%1\"%2").arg(identity.label, suffix);
    }
    return QStringLiteral(" filename=\"%1\" label=\"%2\"%3")
        .arg(identity.filename, identity.label, suffix);
}

} // namespace

FirehoseClient::FirehoseClient(SerialTransport& transport, std::atomic_bool& cancelled,
                               LogCallback log, ProgressCallback progress)
    : m_transport(transport), m_cancelled(cancelled), m_log(std::move(log)),
      m_progress(std::move(progress))
{
}

void FirehoseClient::observeMessages(const QStringList& messages)
{
    static const QRegularExpression chipPattern(
        QStringLiteral("Chip\\s+serial\\s+num\\s*\\(0x([0-9a-f]+)\\).*"
                       "Chip\\s+ID\\s*\\(0x([0-9a-f]+)\\)"),
        QRegularExpression::CaseInsensitiveOption);
    static const QRegularExpression msmPattern(
        QStringLiteral("MSM[_ ]ID\\s*[:=]\\s*([A-Za-z0-9_-]+)"),
        QRegularExpression::CaseInsensitiveOption);
    // loader 运行时打印的存储行：`INFO: ufs: SAMSUNG` / `INFO: emmc: MICRON`。
    // 这是 UFS/eMMC 厂商唯一的文本来源 —— 有些 loader 不返回 storage_info JSON，
    // 只打这一行；漏解析会让「字库信息」空着。
    static const QRegularExpression storageVendorPattern(
        QStringLiteral("INFO:\\s*(ufs|emmc)\\s*:\\s*([^\"<\\r\\n]+)"),
        QRegularExpression::CaseInsensitiveOption);
    // 末尾允许「串尾」：这里拿到的是已提取的属性值（尾引号已被 XML 解析器吃掉），
    // 照抄 MiUfsProbe 那种「必须跟一个引号」的写法会漏掉 `INFO: emmc` 单独成行的形态。
    static const QRegularExpression storageTypePattern(
        QStringLiteral("INFO:\\s*(ufs|emmc)(?=[\"<\\r\\n]|$)"),
        QRegularExpression::CaseInsensitiveOption);
    // 只有序列号、没有 Chip ID 的形态（部分 loader 只打这一行）。
    static const QRegularExpression serialOnlyPattern(
        QStringLiteral("Chip\\s+serial\\s+num\\s*\\(([^)]+)\\)"),
        QRegularExpression::CaseInsensitiveOption);

    for (const QString& message : messages) {
        const auto chipMatch = chipPattern.match(message);
        if (chipMatch.hasMatch()) {
            m_detectedSerial = chipMatch.captured(1).toLower();
            const QString chip = chipMatch.captured(2).toLower();
            bool ok = false;
            if (chip.toULongLong(&ok, 16) != 0 && ok) m_detectedChipId = chip;
        } else if (m_detectedSerial.isEmpty()) {
            const auto serialMatch = serialOnlyPattern.match(message);
            if (serialMatch.hasMatch()) {
                QString serial = serialMatch.captured(1).trimmed();
                if (serial.startsWith(QStringLiteral("0x"), Qt::CaseInsensitive)) serial.remove(0, 2);
                if (!serial.isEmpty()) m_detectedSerial = serial.toLower();
            }
        }
        const auto vendorMatch = storageVendorPattern.match(message);
        if (vendorMatch.hasMatch()) {
            m_detectedStorageType = vendorMatch.captured(1).toUpper();
            m_detectedStorageVendor = vendorMatch.captured(2).trimmed().toUpper();
        } else {
            const auto typeMatch = storageTypePattern.match(message);
            if (typeMatch.hasMatch() && m_detectedStorageType.isEmpty()) {
                m_detectedStorageType = typeMatch.captured(1).toUpper();
            }
        }
        const QString chipName = normalizeQualcommChipName(message);
        if (!chipName.isEmpty()) m_detectedModel = chipName;
        const auto msmMatch = msmPattern.match(message);
        if (msmMatch.hasMatch() && m_detectedModel.isEmpty()) {
            m_detectedModel = msmMatch.captured(1).toUpper();
        }

        const qsizetype jsonStart = message.indexOf(QLatin1Char('{'));
        if (jsonStart < 0) continue;
        QJsonParseError parseError;
        const QJsonDocument document = QJsonDocument::fromJson(
            message.mid(jsonStart).toUtf8(), &parseError);
        if (parseError.error != QJsonParseError::NoError || !document.isObject()) continue;
        const QJsonObject storage = document.object()
            .value(QStringLiteral("storage_info")).toObject();
        if (storage.isEmpty()) continue;
        const QString memory = storage.value(QStringLiteral("mem_type")).toString().trimmed();
        const QString product = storage.value(QStringLiteral("prod_name")).toString().trimmed();
        if (!memory.isEmpty()) m_detectedStorageType = memory.toUpper();
        if (!product.isEmpty()) m_detectedStorageProduct = product;
        const quint64 totalBlocks = storage.value(QStringLiteral("total_blocks"))
                                        .toVariant().toULongLong();
        const quint64 blockSize = storage.value(QStringLiteral("block_size"))
                                      .toVariant().toULongLong();
        // 🔴 设备级「用户区大小」只认连接期对 LUN0 的那次查询（以及无查询上下文时
        //    loader 主动吐的 storage_info）：刷写中按 LUN 逐个探测容量时，返回的
        //    是**该 LUN** 的 total_blocks，拿它覆盖设备级显示会把「用户区大小」
        //    变成一个 LUN 的大小。
        if (totalBlocks > 0 && blockSize > 0 &&
            totalBlocks <= std::numeric_limits<quint64>::max() / blockSize &&
            m_storageInfoQueryLun <= 0) {
            m_detectedStorageBytes = totalBlocks * blockSize;
        }
        // 各 LUN 容量（字节）：供 NUM_DISK_SECTORS 解析用 —— 空设备上没有 GPT，
        // 这是唯一的合法来源（见 storage/LunCapacity.h）。
        const QHash<quint32, quint64> lunSizes =
            parseLunSizes(storage, m_storageInfoQueryLun);
        for (auto it = lunSizes.cbegin(); it != lunSizes.cend(); ++it) {
            m_lunStorageBytes.insert(it.key(), it.value());
        }
    }
}

void FirehoseClient::enrichDeviceInfo(DeviceInfo* info) const
{
    if (!info) return;
    if (info->serial.isEmpty()) info->serial = m_detectedSerial;
    // Firehose runtime output describes the programmer actually accepted by
    // this device, so it takes precedence over the package-file hint.
    if (!m_detectedModel.isEmpty()) info->model = qualcommChipDisplayName(m_detectedModel);
    if (info->hwid.isEmpty()) {
        info->hwid = !m_detectedChipId.isEmpty()
            ? m_detectedChipId + m_detectedSerial : m_detectedSerial;
    }
    if (!m_detectedStorageType.isEmpty()) info->storage = m_detectedStorageType;
    info->storageProduct = m_detectedStorageProduct;
    info->storageVendor = m_detectedStorageVendor;
    info->storageBytes = m_detectedStorageBytes;
}

FirehoseResponse FirehoseClient::parseResponse(const QByteArray& frame)
{
    FirehoseResponse result;
    qsizetype xmlStart = frame.indexOf("<?xml");
    if (xmlStart < 0) xmlStart = frame.indexOf("<data");
    const QByteArray xmlFrame = xmlStart > 0 ? frame.mid(xmlStart) : frame;
    result.xml = QString::fromUtf8(xmlFrame);
    QXmlStreamReader reader(xmlFrame);
    while (!reader.atEnd()) {
        reader.readNext();
        if (!reader.isStartElement()) continue;
        const auto attributes = reader.attributes();
        for (const auto& attribute : attributes) {
            const QString name = attribute.name().toString();
            const QString value = attribute.value().toString();
            if (name.compare(QStringLiteral("value"), Qt::CaseInsensitive) == 0) {
                if (value.compare(QStringLiteral("ACK"), Qt::CaseInsensitive) == 0) result.ack = true;
                if (value.compare(QStringLiteral("NAK"), Qt::CaseInsensitive) == 0) result.nak = true;
            }
            if (name.compare(QStringLiteral("rawmode"), Qt::CaseInsensitive) == 0) {
                result.rawMode = value.compare(QStringLiteral("true"), Qt::CaseInsensitive) == 0;
            }
            if (name.compare(QStringLiteral("MaxPayloadSizeToTargetInBytes"), Qt::CaseInsensitive) == 0) {
                bool ok = false;
                const quint64 payload = value.toULongLong(&ok);
                if (ok) result.negotiatedPayload = payload;
            }
            if (name.compare(QStringLiteral("value"), Qt::CaseInsensitive) == 0 &&
                value.compare(QStringLiteral("ACK"), Qt::CaseInsensitive) != 0 &&
                value.compare(QStringLiteral("NAK"), Qt::CaseInsensitive) != 0) {
                result.messages.push_back(value);
            }
        }
    }
    if (reader.hasError()) result.messages.push_back(reader.errorString());
    return result;
}

bool FirehoseClient::receiveResponse(FirehoseResponse* response, int timeoutMs, QString* error)
{
    *response = {};
    QElapsedTimer timer;
    timer.start();
    qsizetype accumulatedXml = 0;
    qsizetype accumulatedMessages = 0;
    // Modern OPPO programmers emit one <log> frame per supported function before
    // acknowledging the first VIP blob. SM8550 commonly exceeds 32 XML frames.
    for (int frameIndex = 0; frameIndex < 1024; ++frameIndex) {
        const int remaining = timeoutMs - static_cast<int>(timer.elapsed());
        if (remaining <= 0) {
            if (error) *error = QStringLiteral("等待 Firehose ACK 超时");
            return false;
        }
        QByteArray frame;
        if (!m_transport.readUntil(QByteArrayView("</data>"), &frame, 2 * 1024 * 1024,
                                   remaining, error)) {
            return false;
        }
        FirehoseResponse current = parseResponse(frame);
        observeMessages(current.messages);
        accumulatedXml += current.xml.size() * qsizetype(sizeof(QChar));
        accumulatedMessages += totalChars(current.messages);
        if (accumulatedXml > kMaxAccumulatedXmlBytes ||
            accumulatedMessages > kMaxAccumulatedMessageChars) {
            if (error) *error = accumulatedFrameLimitError();
            return false;
        }
        response->xml += current.xml;
        response->messages += current.messages;
        response->ack = response->ack || current.ack;
        response->nak = response->nak || current.nak;
        response->rawMode = current.rawMode;
        if (current.negotiatedPayload > 0) {
            response->negotiatedPayload = current.negotiatedPayload;
        }
        for (const QString& message : current.messages) {
            if (isBenignFirehoseNoise(message)) continue;
            if (m_log) m_log(QStringLiteral("Firehose: %1").arg(message));
        }
        if (current.ack || current.nak) return true;
    }
    if (error) *error = QStringLiteral("Firehose 日志帧超过 1024，未发现 ACK/NAK");
    return false;
}

bool FirehoseClient::waitForVipPartitionRequest(quint64* requestedCapacity,
                                                int timeoutMs, QString* error)
{
    if (requestedCapacity) *requestedCapacity = 0;
    QElapsedTimer timer;
    timer.start();
    qsizetype accumulatedXml = 0;
    qsizetype accumulatedMessages = 0;
    const QRegularExpression requestPattern(
        QStringLiteral("receiving\\s+the\\s+partition\\s+info\\s+of\\s+size\\s+(\\d+)"),
        QRegularExpression::CaseInsensitiveOption);

    for (int frameIndex = 0; frameIndex < 1024; ++frameIndex) {
        const int remaining = timeoutMs - static_cast<int>(timer.elapsed());
        if (remaining <= 0) {
            if (error) *error = QStringLiteral("等待 VIP Partition Info 请求超时");
            return false;
        }
        QByteArray frame;
        if (!m_transport.readUntil(QByteArrayView("</data>"), &frame, 2 * 1024 * 1024,
                                   remaining, error)) {
            return false;
        }
        FirehoseResponse current = parseResponse(frame);
        accumulatedXml += current.xml.size() * qsizetype(sizeof(QChar));
        accumulatedMessages += totalChars(current.messages);
        if (accumulatedXml > kMaxAccumulatedXmlBytes ||
            accumulatedMessages > kMaxAccumulatedMessageChars) {
            if (error) *error = accumulatedFrameLimitError();
            return false;
        }
        observeMessages(current.messages);
        for (const QString& message : current.messages) {
            if (isBenignFirehoseNoise(message)) continue;
            if (m_log) m_log(QStringLiteral("Firehose: %1").arg(message));
            const QRegularExpressionMatch match = requestPattern.match(message);
            if (!match.hasMatch()) continue;
            bool ok = false;
            const quint64 requested = match.captured(1).toULongLong(&ok);
            if (!ok || requested == 0 || requested > 16 * 1024 * 1024) {
                if (error) *error = QStringLiteral("VIP Partition Info 容量异常：%1")
                                         .arg(match.captured(1));
                return false;
            }
            if (requestedCapacity) *requestedCapacity = requested;
            return true;
        }
        if (current.nak) {
            if (error) *error = QStringLiteral("Programmer 在 VIP 请求前返回 NAK：%1")
                                     .arg(joinedMessages(current));
            return false;
        }
    }
    if (error) *error = QStringLiteral("VIP 启动日志帧超过 1024，未发现 Partition Info 请求");
    return false;
}

bool FirehoseClient::receiveVipPartitionResult(FirehoseResponse* response,
                                               int timeoutMs, QString* error)
{
    *response = {};
    QElapsedTimer timer;
    timer.start();
    qsizetype accumulatedXml = 0;
    qsizetype accumulatedMessages = 0;
    const QRegularExpression acceptedPattern(
        QStringLiteral("partition_num\\s*=\\s*(\\d+).*partition_info_size\\s*=\\s*(\\d+)"),
        QRegularExpression::CaseInsensitiveOption);

    for (int frameIndex = 0; frameIndex < 256; ++frameIndex) {
        const int remaining = timeoutMs - static_cast<int>(timer.elapsed());
        if (remaining <= 0) {
            if (error) *error = QStringLiteral("等待 VIP Partition Info 解析结果超时");
            return false;
        }
        QByteArray frame;
        if (!m_transport.readUntil(QByteArrayView("</data>"), &frame, 2 * 1024 * 1024,
                                   remaining, error)) {
            return false;
        }
        FirehoseResponse current = parseResponse(frame);
        accumulatedXml += current.xml.size() * qsizetype(sizeof(QChar));
        accumulatedMessages += totalChars(current.messages);
        if (accumulatedXml > kMaxAccumulatedXmlBytes ||
            accumulatedMessages > kMaxAccumulatedMessageChars) {
            if (error) *error = accumulatedFrameLimitError();
            return false;
        }
        observeMessages(current.messages);
        response->xml += current.xml;
        response->messages += current.messages;
        response->ack = response->ack || current.ack;
        response->nak = response->nak || current.nak;
        for (const QString& message : current.messages) {
            if (isBenignFirehoseNoise(message)) continue;
            if (m_log) m_log(QStringLiteral("Firehose: %1").arg(message));
            const QRegularExpressionMatch match = acceptedPattern.match(message);
            if (!match.hasMatch()) continue;
            response->ack = true;
            if (m_log) {
                m_log(QStringLiteral("VIP Partition Info 已接收：%1 个分区，记录 %2 字节")
                          .arg(match.captured(1), match.captured(2)));
            }
            return true;
        }
        if (current.ack || current.nak) return true;
    }
    if (error) *error = QStringLiteral("VIP Partition Info 响应帧超过 256");
    return false;
}

bool FirehoseClient::transact(const QString& xml, FirehoseResponse* response,
                              int timeoutMs, QString* error)
{
    const QByteArray request = xml.toUtf8();
    if (m_log) {
        const QString tag = xml.section(QLatin1Char('<'), 3, 3).section(QLatin1Char(' '), 0, 0);
        if (m_quietXmlLog) {
            ++m_quietXmlCount;
            if (m_quietXmlFirst.isEmpty()) {
                m_quietXmlFirst = tag;
                m_log(QStringLiteral("发送 Firehose 命令：%1（后续帧日志已降级）").arg(tag));
            }
        } else {
            m_log(QStringLiteral("发送 Firehose 命令：%1").arg(tag));
        }
    }
    if (!m_transport.writeAll(request, timeoutMs, error)) {
        m_transport.clear();
        return false;
    }
    if (!receiveResponse(response, timeoutMs, error)) {
        m_transport.clear();
        return false;
    }
    return true;
}

bool FirehoseClient::checkAck(const FirehoseResponse& response, const QString& operation,
                              QString* error) const
{
    if (response.ack && !response.nak) return true;
    if (error) *error = QStringLiteral("%1失败：%2").arg(operation, joinedMessages(response));
    return false;
}

bool FirehoseClient::configure(StorageType storage, QString* error)
{
    const QString memory = storageName(storage);
    // 最多两次：首次按主机上限（8MB）发；若设备在 NAK 日志里报实际上限，
    // 降档到该值再试一次。属性名大小写随 programmer 而异（参考 edl9008
    // firehose.cpp 的 configure 重试逻辑）。
    // 先大后小是刻意的：设备只会给 min(申请值, 支持值)，申请小了就再也拿不到
    // 大分片，而且降档后不会回升 —— 这条顺序直接决定整场刷写的分片大小。
    for (int attempt = 0; attempt < 2; ++attempt) {
        const QString command = xmlEnvelope(QStringLiteral(
            "<configure MemoryName=\"%1\" Verbose=\"0\" AlwaysValidate=\"0\" "
            "MaxPayloadSizeToTargetInBytes=\"%2\" ZlpAwareHost=\"1\" SkipStorageInit=\"0\" "
            "CheckDevinfo=\"0\" EnableFlash=\"1\" />")
            .arg(memory).arg(m_maximumPayload));

        FirehoseResponse response;
        if (!transact(command, &response, 8000, error)) return false;
        if (response.negotiatedPayload > 0) {
            m_maximumPayload = qBound<quint64>(4096, response.negotiatedPayload, 16 * 1024 * 1024);
        }
        if (response.ack && !response.nak) {
            if (m_log) m_log(QStringLiteral("Firehose 已配置，Payload %1 KiB").arg(m_maximumPayload / 1024));
            return true;
        }
        if (attempt == 0) {
            const quint64 supported = parseSupportedPayload(response.messages);
            // 有明确上限就按它降档；没报上限却拒了 8 MB，退回长期验证过的
            // 1 MB 再试一次 —— 不能让「想快」把原本能刷的设备变成刷不了。
            m_maximumPayload = (supported > 0 && supported < m_maximumPayload)
                ? supported : (1024 * 1024);
            if (m_log) {
                m_log(QStringLiteral("设备拒绝当前 Payload，降档到 %1 KiB 重试")
                          .arg(m_maximumPayload / 1024));
            }
            continue;
        }
        break;
    }
    if (error) *error = QStringLiteral("Firehose Configure 返回 NAK");
    return false;
}

bool FirehoseClient::sendVipFile(const QString& path, const QString& label, QString* error)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        if (error) *error = QStringLiteral("打开 %1 失败：%2").arg(label, file.errorString());
        return false;
    }
    if (file.size() <= 0 || file.size() > 16 * 1024 * 1024) {
        if (error) *error = QStringLiteral("%1 文件大小异常：%2").arg(label).arg(file.size());
        return false;
    }
    const QByteArray payload = file.readAll();
    if (payload.size() != file.size()) {
        if (error) *error = QStringLiteral("读取 %1 失败：%2").arg(label, file.errorString());
        return false;
    }

    if (m_log) {
        m_log(QStringLiteral("原生 VIP RAW：发送 %1（%2 字节）")
                  .arg(QFileInfo(path).fileName()).arg(payload.size()));
    }
    if (!m_transport.writeAll(payload, 30000, error)) return false;

    FirehoseResponse response;
    if (!receiveResponse(&response, 20000, error)) return false;
    return checkAck(response, label, error);
}

bool FirehoseClient::sendInitialVipPartition(const QString& path, QString* error)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        if (error) *error = QStringLiteral("打开 Digest 失败：%1").arg(file.errorString());
        return false;
    }
    const QByteArray payload = file.readAll();
    if (payload.isEmpty() || payload.size() > 16 * 1024 * 1024) {
        if (error) *error = QStringLiteral("Digest 文件大小异常：%1").arg(payload.size());
        return false;
    }

    quint64 requestedCapacity = 0;
    if (m_log) m_log(QStringLiteral("等待 Programmer 请求 VIP Partition Info…"));
    QString requestError;
    const bool explicitRequest = waitForVipPartitionRequest(
        &requestedCapacity, 800, &requestError);
    if (!explicitRequest) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            if (error) *error = requestError;
            return false;
        }
        // Several OPPO programmers enable a short boot watchdog before their
        // verbose Firehose banner has fully drained. Qualcomm host tools are
        // tolerant of the host queuing Digest early, so race the watchdog when
        // an explicit size request has not arrived in the first window.
        if (m_log) {
            m_log(QStringLiteral(
                "VIP 请求窗口内未见 Partition Info，立即预发送 Digest，避免 Programmer 看门狗复位（%1）")
                .arg(requestError));
        }
        requestedCapacity = qMax<quint64>(36864, static_cast<quint64>(payload.size()));
    }
    if (static_cast<quint64>(payload.size()) > requestedCapacity) {
        if (error) *error = QStringLiteral("Digest 大于 Programmer 缓冲区：%1/%2 字节")
                                 .arg(payload.size()).arg(requestedCapacity);
        return false;
    }

    if (m_log) {
        m_log(QStringLiteral("原生 VIP RAW：按设备请求发送 %1（%2/%3 字节）")
                  .arg(QFileInfo(path).fileName()).arg(payload.size()).arg(requestedCapacity));
    }
    // The size in the request is target buffer capacity, not the transfer size.
    // Qualcomm's host sends this 28,472-byte ELF as-is, without 36,864-byte padding.
    if (!m_transport.writeAll(payload, 30000, error)) return false;

    FirehoseResponse response;
    if (!receiveVipPartitionResult(&response, 20000, error)) return false;
    return checkAck(response, QStringLiteral("Digest"), error);
}

bool FirehoseClient::initializeOplusVip(const QString& digestPath,
                                        const QString& signaturePath,
    StorageType storage, QString* error)
{
    m_vipSignedFilenames = parseVipSignedFilenames(digestPath);
    if (m_log && !m_vipSignedFilenames.isEmpty()) {
        m_log(QStringLiteral("VIP Digest 元数据已解析：%1 个标签")
                  .arg(m_vipSignedFilenames.size()));
    }
    if (m_progress) m_progress(0, 5);
    if (m_log) m_log(QStringLiteral("OPPO VIP 1/5：等待请求并发送 Digest"));
    if (!sendInitialVipPartition(digestPath, error)) return false;
    if (m_progress) m_progress(1, 5);

    FirehoseResponse response;
    if (m_log) m_log(QStringLiteral("OPPO VIP 2/5：原生发送 Verify"));
    if (!transact(xmlEnvelope(QStringLiteral("<verify value=\"ping\" EnableVip=\"1\"/>")),
                  &response, 15000, error) ||
        !checkAck(response, QStringLiteral("VIP Verify"), error)) {
        return false;
    }
    if (m_progress) m_progress(2, 5);

    if (m_log) m_log(QStringLiteral("OPPO VIP 3/5：原生发送 Sign"));
    if (!sendVipFile(signaturePath, QStringLiteral("Sign"), error)) return false;
    if (m_progress) m_progress(3, 5);

    if (m_log) m_log(QStringLiteral("OPPO VIP 4/5：原生发送 SHA-256 Init"));
    response = {};
    if (!transact(xmlEnvelope(QStringLiteral("<sha256init Verbose=\"1\"/>")),
                  &response, 15000, error) ||
        !checkAck(response, QStringLiteral("SHA-256 Init"), error)) {
        return false;
    }
    if (m_progress) m_progress(4, 5);

    if (m_log) m_log(QStringLiteral("OPPO VIP 5/5：原生发送 Configure"));
    // VIP configure 的 payload 上限同样可能被设备限制（NAK 日志里报
    // MaxPayloadSizeToTargetInBytesSupported），这里带一次降档重试。
    for (int attempt = 0; attempt < 2; ++attempt) {
        const QString command = xmlEnvelope(QStringLiteral(
            "<configure MemoryName=\"%1\" Verbose=\"0\" AlwaysValidate=\"0\" "
            "MaxDigestTableSizeInBytes=\"8192\" "
            "MaxPayloadSizeToTargetInBytes=\"%2\" "
            "ZlpAwareHost=\"1\" SkipStorageInit=\"0\" "
            "CheckDevinfo=\"0\" EnableFlash=\"1\" />")
            .arg(storageName(storage)).arg(m_maximumPayload));
        response = {};
        if (!transact(command, &response, 20000, error)) return false;
        if (response.ack && !response.nak) break;
        if (attempt == 0) {
            const quint64 supported = parseSupportedPayload(response.messages);
            m_maximumPayload = (supported > 0 && supported < m_maximumPayload)
                ? supported : (1024 * 1024);
            if (m_log) {
                m_log(QStringLiteral("VIP Configure 被拒，Payload 降档到 %1 KiB 重试")
                          .arg(m_maximumPayload / 1024));
            }
            continue;
        }
        if (!checkAck(response, QStringLiteral("VIP Configure"), error)) return false;
    }
    if (response.negotiatedPayload > 0) {
        m_maximumPayload = qBound<quint64>(4096, response.negotiatedPayload, 16 * 1024 * 1024);
    }
    if (m_progress) m_progress(5, 5);
    m_oplusVip = true;
    if (m_log) m_log(QStringLiteral("OPPO VIP 原生协议初始化完成"));
    return true;
}

void FirehoseClient::resumeOplusVip(const QString& digestPath)
{
    m_vipSignedFilenames = parseVipSignedFilenames(digestPath);
    m_oplusVip = true;
    if (m_log) {
        m_log(QStringLiteral("已接管现有 OPPO VIP Firehose 会话，载入 %1 个签名标签")
                  .arg(m_vipSignedFilenames.size()));
    }
}

bool FirehoseClient::ping(QString* error, int timeoutMs)
{
    FirehoseResponse response;
    // 下限从 250ms 放宽到 50ms：连接期用短超时快速试探 programmer 是否已经
    // 起来（见 EdlWorker 的退避重试）。250ms 的下限会把试探窗口整体抬高，
    // 退避就失去意义了。50ms 仍足够覆盖一次 USB 往返。
    if (!transact(xmlEnvelope(QStringLiteral("<nop value=\"ping\" />")), &response,
                  qMax(50, timeoutMs), error)) return false;
    return checkAck(response, QStringLiteral("NOP"), error);
}

bool FirehoseClient::getStorageInfo(quint32 lun, QString* error)
{
    quint64 storageBytes = 0;
    return getStorageInfo(lun, &storageBytes, error);
}

bool FirehoseClient::getStorageInfo(quint32 lun, quint64* storageBytes, QString* error)
{
    if (storageBytes) *storageBytes = 0;
    const QString command = xmlEnvelope(
        QStringLiteral("<getstorageinfo physical_partition_number=\"%1\" />").arg(lun));
    // Samsung UFS 首次 getstorageinfo 要初始化 fInitialized / 打印整段 UFS 参数，
    // 实测可能超过 8 秒（超时后设备仍会把迟到的 ACK+日志发上来）。给足 20 秒，
    // 并且失败后清掉串口残留再重试一次 —— 不清残留的话，下一次 <read> 会把
    // 迟到的旧 ACK 当成自己的响应（表现为「进入读取模式失败：INFO: ...UFS...」，
    // 这正是 2026-11-01 实机反馈的故障）。
    QString lastError;
    for (int attempt = 0; attempt < 2; ++attempt) {
        FirehoseResponse response;
        // 响应里的 storage_info 要能归属到「本次查询的 LUN」：标量形态
        // （total_blocks / lun_size 单值）只有靠这个上下文才知道是谁的。
        m_storageInfoQueryLun = static_cast<int>(lun);
        const bool ok = transact(command, &response, 20000, &lastError) &&
                        checkAck(response, QStringLiteral("读取存储信息"), &lastError);
        m_storageInfoQueryLun = -1;
        if (ok) {
            if (storageBytes) *storageBytes = m_lunStorageBytes.value(lun, 0);
            return true;
        }
        if (attempt == 0) {
            m_transport.clear();   // 丢掉迟到/半截的帧，避免污染下一条命令
            if (m_log) {
                m_log(QStringLiteral("getstorageinfo 失败（%1），已清空串口残留并重试一次")
                          .arg(lastError));
            }
        }
    }
    if (error) *error = lastError;
    return false;
}

bool FirehoseClient::readToDevice(QIODevice& output, quint64 startSector, quint64 sectorCount,
                                  quint32 lun, quint32 sectorSize, QString* error,
                                  const QString& label, const QString& filename)
{
    if (!output.isWritable() || sectorCount == 0 || sectorSize == 0) {
        if (error) *error = QStringLiteral("读取目标参数错误");
        return false;
    }
    if (sectorCount > std::numeric_limits<quint64>::max() - startSector ||
        sectorCount > std::numeric_limits<quint64>::max() / sectorSize) {
        if (error) *error = QStringLiteral("读取范围溢出");
        return false;
    }
    if (m_cancelled.load(std::memory_order_relaxed)) {
        if (error) *error = QStringLiteral("操作已停止");
        return false;
    }

    const quint64 totalBytes = sectorCount * sectorSize;
    QVector<VipIdentity> identities;
    if (m_oplusVip) {
        identities = vipIdentityStrategies(m_vipSignedFilenames, label, filename, lun,
                                           label.trimmed().isEmpty() && startSector <= 33);
    } else {
        identities.push_back({});
    }

    const QString sizeKb = QString::number(
        static_cast<double>(totalBytes) / 1024.0, 'f', 1);
    FirehoseResponse response;
    bool enteredRawMode = false;
    QString lastReject;
    for (qsizetype index = 0; index < identities.size(); ++index) {
        const VipIdentity& identity = identities[index];
        QString attributes;
        if (m_oplusVip) {
            attributes = vipAttributes(
                identity, QStringLiteral(" size_in_KB=\"%1\" sparse=\"false\"").arg(sizeKb));
            if (m_log) {
                m_log(identity.label.isEmpty()
                    ? QStringLiteral("VIP READ：尝试无标签身份")
                    : QStringLiteral("VIP READ：label=%1，filename=%2")
                          .arg(identity.label, identity.filename));
            }
        }

        const QString command = xmlEnvelope(QStringLiteral(
            "<read SECTOR_SIZE_IN_BYTES=\"%1\" num_partition_sectors=\"%2\" "
            "start_sector=\"%3\" physical_partition_number=\"%4\"%5 />")
            .arg(sectorSize).arg(sectorCount).arg(startSector).arg(lun).arg(attributes));

        // 不用 transact()：设备可能先把「上一条命令迟到的 ACK」发过来（没有
        // rawmode 属性）。直接当成本次 read 的失败会误报「进入读取模式失败」——
        // 这正是 2026-11-01 实机反馈（getstorageinfo 超时后 UFS 参数才吐出来）。
        // 这里自己发命令、逐帧收，直到看到本次 read 的 rawmode ACK / NAK。
        response = {};
        QString attemptError;
        if (!m_transport.writeAll(command.toUtf8(), 8000, &attemptError)) {
            if (error) *error = attemptError;
            m_transport.clear();
            return false;
        }
        QElapsedTimer readAckClock;
        readAckClock.start();
        bool sawAckWithoutRawMode = false;
        for (int frame = 0; frame < 16; ++frame) {
            const int remaining = 10000 - static_cast<int>(readAckClock.elapsed());
            if (remaining <= 0) {
                if (error) {
                    *error = sawAckWithoutRawMode
                        ? QStringLiteral("进入读取模式失败：设备返回 ACK 但未进入 RAW 模式（%1）")
                              .arg(lastReject)
                        : QStringLiteral("等待读取 ACK 超时");
                }
                m_transport.clear();
                return false;
            }
            FirehoseResponse current;
            if (!receiveResponse(&current, remaining, &attemptError)) {
                if (error) *error = attemptError;
                m_transport.clear();
                return false;
            }
            response.xml += current.xml;
            response.messages += current.messages;
            if (current.nak) {
                response.nak = true;
                lastReject = joinedMessages(current);
                break;
            }
            if (current.ack && current.rawMode) {
                response.ack = true;
                response.rawMode = true;
                enteredRawMode = true;
                break;
            }
            if (current.ack) {
                // 没有 rawmode 的 ACK：几乎只可能是上一条命令的迟到响应。
                sawAckWithoutRawMode = true;
                if (m_log) {
                    m_log(QStringLiteral("收到不带 rawmode 的 ACK，疑似上一条命令迟到，继续等待本次读取 ACK…"));
                }
                lastReject = joinedMessages(current);
                continue;
            }
        }
        if (enteredRawMode) break;
        if (!response.nak && sawAckWithoutRawMode) {
            lastReject = QStringLiteral(
                "协议失步：收到不带 rawmode 的 ACK（疑似上一条命令迟到）。"
                "请重新连接设备后再试；若持续出现请反馈完整日志。");
        }
        if (m_oplusVip && index + 1 < identities.size() && m_log) {
            m_log(QStringLiteral("VIP READ：当前身份未通过，继续尝试"));
        }
    }
    if (!enteredRawMode) {
        if (error) {
            *error = lastReject.isEmpty()
                ? QStringLiteral("设备未进入 RAW 读取模式")
                : QStringLiteral("进入读取模式失败：%1").arg(lastReject);
        }
        return false;
    }

    quint64 completed = 0;
    QElapsedTimer throughputClock;
    throughputClock.start();
    while (completed < totalBytes) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            if (error) *error = QStringLiteral("操作已停止");
            return false;
        }
        const qsizetype request = static_cast<qsizetype>(qMin<quint64>(m_maximumPayload, totalBytes - completed));
        QByteArray block;
        // Windows qcusbser may defer the final short transfer for several seconds
        // when a read ends on a USB packet boundary. Keep the RAW phase alive long
        // enough for the driver to deliver the tail instead of desynchronizing the
        // following XML command.
        if (!m_transport.readExactly(request, &block, 30000, error)) return false;
        if (output.write(block) != block.size()) {
            if (error) *error = QStringLiteral("写入输出文件失败：%1").arg(output.errorString());
            return false;
        }
        completed += static_cast<quint64>(block.size());
        if (m_progress) m_progress(completed, totalBytes);
    }
    if (m_log) {
        m_log(QStringLiteral("RAW 读取完成：%1 字节，%2")
                  .arg(totalBytes)
                  .arg(throughputText(totalBytes, throughputClock.elapsed())));
    }

    if (!receiveResponse(&response, 15000, error)) return false;
    return checkAck(response, QStringLiteral("完成读取"), error);
}

bool FirehoseClient::readToByteArray(QByteArray* output, quint64 startSector,
                                     quint64 sectorCount, quint32 lun,
                                     quint32 sectorSize, QString* error,
                                     const QString& label, const QString& filename)
{
    if (!output || sectorCount > 1024 * 1024) {
        if (error) *error = QStringLiteral("内存读取范围异常");
        return false;
    }
    output->clear();
    QBuffer buffer(output);
    buffer.open(QIODevice::WriteOnly);
    return readToDevice(buffer, startSector, sectorCount, lun, sectorSize, error,
                        label, filename);
}

bool FirehoseClient::program(QIODevice& input, quint64 inputSize, quint64 startSector,
                             quint64 maximumSectors, quint32 lun, quint32 sectorSize,
                             QString* error, const QString& label, const QString& filename)
{
    if (!input.isReadable() || inputSize == 0 || sectorSize == 0 || maximumSectors == 0) {
        if (error) *error = QStringLiteral("镜像参数错误（目标扇区数必须非零）");
        return false;
    }
    const quint64 limit = std::numeric_limits<quint64>::max();
    if (inputSize > limit - (sectorSize - 1) ||
        maximumSectors > limit - startSector || maximumSectors > limit / sectorSize) {
        if (error) *error = QStringLiteral("写入范围或扇区向上取整溢出");
        return false;
    }
    const quint64 sectors = (inputSize + sectorSize - 1) / sectorSize;
    if (sectors > limit - startSector || sectors > limit / sectorSize) {
        if (error) *error = QStringLiteral("写入范围溢出");
        return false;
    }
    if (sectors > maximumSectors) {
        if (error) *error = QStringLiteral("镜像需要 %1 个扇区，目标分区仅有 %2 个扇区")
                                 .arg(sectors).arg(maximumSectors);
        return false;
    }
    if (!input.isSequential()) {
        const qint64 position = input.pos();
        const qint64 size = input.size();
        if (position < 0 || size < position ||
            inputSize > static_cast<quint64>(size - position)) {
            if (error) *error = QStringLiteral("镜像剩余数据不足，已拒绝进入 RAW 写入模式");
            return false;
        }
    }
    if (m_cancelled.load(std::memory_order_relaxed)) {
        if (error) *error = QStringLiteral("操作已停止");
        return false;
    }

    QVector<VipIdentity> identities;
    if (m_oplusVip) {
        // OPPO's native gpt-backup RW mode uses a LUN-local BackupGPT identity
        // for arbitrary program ranges. Prefer it immediately; signed metadata
        // identities remain as compatibility fallbacks for other programmers.
        appendVipIdentity(&identities, QStringLiteral("BackupGPT"),
                          QStringLiteral("gpt_backup%1.bin").arg(lun));
        const QVector<VipIdentity> fallbacks = vipIdentityStrategies(
            m_vipSignedFilenames, label, filename, lun);
        for (const VipIdentity& identity : fallbacks) {
            appendVipIdentity(&identities, identity.label, identity.filename);
        }
    } else {
        identities.push_back({});
    }

    FirehoseResponse response;
    bool enteredRawMode = false;
    QString lastReject;
    for (qsizetype index = 0; index < identities.size(); ++index) {
        const VipIdentity& identity = identities[index];
        const QString attributes = m_oplusVip
            ? vipAttributes(identity, QStringLiteral(" sparse=\"false\"")) : QString();
        if (m_oplusVip && m_log) {
            m_log(identity.label.isEmpty()
                ? QStringLiteral("VIP PROGRAM：尝试无标签身份")
                : QStringLiteral("VIP PROGRAM：label=%1，filename=%2")
                      .arg(identity.label, identity.filename));
        }

        const QString command = xmlEnvelope(QStringLiteral(
            "<program SECTOR_SIZE_IN_BYTES=\"%1\" num_partition_sectors=\"%2\" "
            "start_sector=\"%3\" physical_partition_number=\"%4\"%5 />")
            .arg(sectorSize).arg(sectors).arg(startSector).arg(lun).arg(attributes));

        // 不用 transact()：设备可能先把「上一条命令迟到的 ACK」发过来（没有
        // rawmode 属性）。直接当成本次 read 的失败会误报「进入读取模式失败」——
        // 这正是 2026-11-01 实机反馈（getstorageinfo 超时后 UFS 参数才吐出来）。
        // 这里自己发命令、逐帧收，直到看到本次 read 的 rawmode ACK / NAK。
        response = {};
        QString attemptError;
        if (!m_transport.writeAll(command.toUtf8(), 8000, &attemptError)) {
            if (error) *error = attemptError;
            m_transport.clear();
            return false;
        }
        QElapsedTimer readAckClock;
        readAckClock.start();
        bool sawAckWithoutRawMode = false;
        for (int frame = 0; frame < 16; ++frame) {
            const int remaining = 10000 - static_cast<int>(readAckClock.elapsed());
            if (remaining <= 0) {
                if (error) *error = QStringLiteral("等待写入 ACK 超时");
                m_transport.clear();
                return false;
            }
            FirehoseResponse current;
            if (!receiveResponse(&current, remaining, &attemptError)) {
                if (error) *error = attemptError;
                m_transport.clear();
                return false;
            }
            response.xml += current.xml;
            response.messages += current.messages;
            if (current.nak) {
                response.nak = true;
                lastReject = joinedMessages(current);
                break;
            }
            if (current.ack && current.rawMode) {
                response.ack = true;
                response.rawMode = true;
                enteredRawMode = true;
                break;
            }
            if (current.ack) {
                // 没有 rawmode 的 ACK：几乎只可能是上一条命令的迟到响应。
                sawAckWithoutRawMode = true;
                if (m_log) {
                    m_log(QStringLiteral("收到不带 rawmode 的 ACK，疑似上一条命令迟到，继续等待本次写入 ACK…"));
                }
                lastReject = joinedMessages(current);
                continue;
            }
        }
        if (enteredRawMode) break;
        if (!response.nak && sawAckWithoutRawMode) {
            lastReject = QStringLiteral(
                "协议失步：收到不带 rawmode 的 ACK（疑似上一条命令迟到）。"
                "请重新连接设备后再试；若持续出现请反馈完整日志。");
        }
        if (m_oplusVip && index + 1 < identities.size() && m_log) {
            m_log(QStringLiteral("VIP PROGRAM：当前身份未通过，继续尝试"));
        }
    }
    if (!enteredRawMode) {
        if (error) {
            *error = lastReject.isEmpty()
                ? QStringLiteral("设备未进入 RAW 写入模式")
                : QStringLiteral("进入写入模式失败：%1").arg(lastReject);
        }
        return false;
    }

    const quint64 transferBytes = sectors * sectorSize;
    quint64 completed = 0;
    // 进度回调按 1 MB 块触发：4 GB 镜像 = 4096 次，每次都是两次跨线程信号。
    // UI 侧 16ms 才画一帧，节流到 ≥100ms 一次 + 最后一块必报，事件队列里的
    // 进度事件降一个量级，视觉平滑度不变（10 次/秒）。
    QElapsedTimer progressClock;
    progressClock.start();
    QElapsedTimer throughputClock;
    throughputClock.start();
    QByteArray block;
    while (completed < transferBytes) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            if (error) *error = QStringLiteral("操作已停止");
            return false;
        }
        const qsizetype request = static_cast<qsizetype>(qMin<quint64>(m_maximumPayload, transferBytes - completed));
        const quint64 sourceRemaining = completed < inputSize ? inputSize - completed : 0;
        const qsizetype sourceRequest = static_cast<qsizetype>(
            qMin<quint64>(static_cast<quint64>(request), sourceRemaining));
        // 复用同一个缓冲：每片都新建一个 8 MB QByteArray 会让分配器在高频
        // 申请/释放间反复向系统要页，写入速率越高这部分越明显。
        block.resize(request);
        if (sourceRequest > 0) {
            const qint64 got = input.read(block.data(), sourceRequest);
            if (got != sourceRequest && completed < inputSize) {
                if (error) *error = QStringLiteral("读取镜像失败：%1").arg(input.errorString());
                return false;
            }
        }
        // 镜像尾片不足 request 时补零：resize 复用旧容量不会清零，上一片的残留
        // 数据会被当成镜像尾写进设备，必须显式覆盖。
        if (sourceRequest < request) {
            std::memset(block.data() + sourceRequest, 0,
                        static_cast<size_t>(request - sourceRequest));
        }
        // 超时按块长伸缩：上限 115200(≈11.5 KB/s) 级的保守口径，1 MiB 块给 92000ms；
        // 实际跑 921600 时会在几秒内排空返回（drain 是「非空才等」，不会死等）。
        const int blockTimeoutMs = 15000 + static_cast<int>(
            (static_cast<quint64>(request) * 1000) / 11520);
        if (!m_transport.writeAll(block, blockTimeoutMs, error)) return false;
        completed += static_cast<quint64>(request);
        if (m_progress && (completed >= transferBytes || progressClock.hasExpired(100))) {
            m_progress(qMin(completed, inputSize), inputSize);
            progressClock.start();
        }
    }

    if (m_log) {
        // 分片大小和事务次数一起打出来：速率不理想时，先看这两个数就能判断
        // 是协商没拿到大 payload，还是拿到了但链路上不去。
        m_log(QStringLiteral("RAW 写入完成：%1 字节，%2，分片 %3 KiB × %4 次")
                  .arg(transferBytes)
                  .arg(throughputText(transferBytes, throughputClock.elapsed()))
                  .arg(m_maximumPayload / 1024)
                  .arg((transferBytes + m_maximumPayload - 1) / m_maximumPayload));
    }

    if (!receiveResponse(&response, 15000, error)) return false;
    return checkAck(response, QStringLiteral("完成写入"), error);
}

FirehoseClient::EraseOutcome FirehoseClient::erase(quint64 startSector, quint64 sectorCount,
                                                   quint32 lun, quint32 sectorSize,
                                                   QString* error, const QString& label,
                                                   const QString& filename)
{
    if (sectorCount == 0 || sectorSize == 0) {
        if (error) *error = QStringLiteral("擦除范围参数错误");
        return EraseOutcome::Failed;
    }
    if (sectorCount > std::numeric_limits<quint64>::max() - startSector ||
        sectorCount > std::numeric_limits<quint64>::max() / sectorSize) {
        if (error) *error = QStringLiteral("擦除范围溢出");
        return EraseOutcome::Failed;
    }
    const auto stopped = [&] {
        if (!m_cancelled.load(std::memory_order_relaxed)) return false;
        if (error) *error = QStringLiteral("操作已停止，擦除结果未完成校验");
        return true;
    };
    if (stopped()) return EraseOutcome::Failed;

    const quint64 totalBytes = sectorCount * sectorSize;
    // 参数必须落日志：read/program 都能从 TX 原文自证范围，erase 以前只记一行
    // 「VIP ERASE：label=…」，用户拿到的日志无法判断到底擦了哪个 LUN 的哪一段。
    if (m_log) {
        m_log(QStringLiteral("擦除参数：LUN %1，start_sector %2，num_partition_sectors %3，"
                             "SECTOR_SIZE_IN_BYTES %4（共 %5）")
                  .arg(lun).arg(startSector).arg(sectorCount).arg(sectorSize)
                  .arg(humanBytes(totalBytes)));
    }

    // 擦除期间要摘掉进度回调（哨兵回读不是用户可见的擦除工作量），但**任何**
    // 退出路径都必须还回去：这里用 RAII 而不是逐条手写恢复。
    // 🔴 之前是 `m_progress = {}` + 只在两条失败路径手动恢复，成功路径漏了 ——
    //    结果擦除成功后 m_progress 恒空，紧接着的备份/写入进度条完全不动。
    struct ProgressRestorer {
        std::function<void()> restore;
        ~ProgressRestorer() { restore(); }
    };
    const ProgressRestorer progressGuard{[this, saved = m_progress] {
        m_progress = saved;
    }};

    // 分片：单条 erase 超过 loader 上限时，设备**不 NAK**，只擦前面一段就回 ACK
    // （2026-11-14 实测：10 GiB super 一条命令 1 秒返回，首扇区清零、尾扇区原样）。
    // 分片放在协议层，任何调用方（擦分区 / 格式化 / 整盘）都自动获得这个保护，
    // 不必各自记着「大分区要自己切」。
    const quint64 sliceSectors = qMax<quint64>(1, kEraseSliceBytes / sectorSize);
    const quint64 sliceCount = (sectorCount + sliceSectors - 1) / sliceSectors;
    if (sliceCount > 1 && m_log) {
        m_log(QStringLiteral("擦除范围 %1 超过单片上限，拆成 %2 片执行"
                             "（每片 ≤ %3 扇区，逐片多点回读校验）")
                  .arg(humanBytes(totalBytes)).arg(sliceCount).arg(sliceSectors));
    }

    const ProgressCallback savedProgress = m_progress;

    QVector<VipIdentity> identities;    if (m_oplusVip) {
        // fh_loader's OPPO special RW mode forwards erase with the real label and
        // deliberately omits filename. This differs from read/program matching.
        appendVipIdentity(&identities,
                          firehoseToken(label, QStringLiteral("partition")), {});
        const QVector<VipIdentity> fallbacks = vipIdentityStrategies(
            m_vipSignedFilenames, label, filename, lun);
        for (const VipIdentity& identity : fallbacks) {
            appendVipIdentity(&identities, identity.label, identity.filename);
        }
    } else {
        identities.push_back({});
    }

    // ACK 到手 ≠ 数据已清。回读比对是唯一能识别「假擦除」的地方。
    // Changed    = 哨兵内容变化或为零，不代表整段数据已清空；
    // Unchanged  = 与擦除前逐字节一致且非全零（命令没落地）；
    // Unreadable = 读不回来（判据仍以设备对 erase 的响应为准，只标记「未校验」）。
    enum class Sentinel { Changed, Unchanged, Unreadable };
    /// 擦除前采样的一个哨兵扇区及其基线内容。
    struct EraseSentinel {
        quint64 sector = 0;
        QByteArray before;
        bool baselineRead = false;
    };
    const auto probeSentinel = [&](quint64 sector, const QByteArray& before,
                                   QString* readFailure) -> Sentinel {
        QByteArray after;
        QString readError;
        bool readOk = false;
        // UFS UNMAP 是异步的：给设备一个落地窗口，两次都读到原值才判未生效。
        for (int attempt = 0; attempt < 2; ++attempt) {
            if (stopped()) return Sentinel::Unreadable;
            if (attempt > 0) {
                // UFS UNMAP 是异步的：给设备一个落地窗口，两次都读到原值才判未生效。
                // 默认 350ms（老口径）；可配置范围 80~500ms —— 调得过短时慢盘上会
                // 把「还没落地」误判成「假擦除」，所以下限不再允许 0/负数。
                int waitMs = 350;
                try { waitMs = kc::AppSettings::current().edlEraseSentinelWaitMs; } catch (...) {}
                waitMs = std::clamp(waitMs, 80, 500);
                QThread::msleep(waitMs);
            }
            if (stopped()) return Sentinel::Unreadable;
            after.clear();
            readOk = readToByteArray(&after, sector, 1, lun, sectorSize, &readError,
                                     label, filename);
            if (stopped()) return Sentinel::Unreadable;
            if (!readOk || after.isEmpty()) continue;
            // 🔴 2026-11-18 修：这里以前是
            //      (after != before || isAllZero(after))  -> Changed
            //    `isAllZero(after)` 把「读回来是零」当成擦除成功的证据，但零根本
            //    不区分「刚被擦掉」和「本来就是空的」。未使用区域 / 对齐填充 /
            //    此前已擦过的分区，擦前擦后都是全零 —— 于是 erase **完全没执行**
            //    也判 Changed -> Verified -> 界面报「擦除完成」，数据却原样还在
            //    （用户口径：「显示成功但实际没擦掉」）。
            //
            //    唯一可靠的证据是「擦除前有内容，擦除后变了」。因此：
            //      · before 全零 => 这个哨兵没有证明力，判 Unreadable（上层如实
            //        标注「未能确认」），绝不能当成成功；
            //      · before 非零 => after 与 before 不同（含变成全零）才算真的动了。
            if (isAllZero(before)) {
                if (readFailure) *readFailure = QStringLiteral("哨兵扇区擦除前即为全零，无法据此确认擦除");
                return Sentinel::Unreadable;
            }
            if (after != before || isAllZero(after)) return Sentinel::Changed;
        }
        if (!readOk) {
            if (readFailure) *readFailure = readError;
            return Sentinel::Unreadable;
        }
        // 防御：空结果不能被当成「和擦除前一致」的证据（否则会误报假擦除）。
        if (after.isEmpty() || before.isEmpty()) return Sentinel::Unreadable;
        // 两次回读都等于 before：before 非零且内容没变 => 命令没落地。
        return Sentinel::Unchanged;
    };

    QString lastReject;
    for (qsizetype index = 0; index < identities.size(); ++index) {
        const VipIdentity& identity = identities[index];
        const QString attributes = m_oplusVip ? vipAttributes(identity) : QString();
        if (m_oplusVip && m_log) {
            m_log(identity.label.isEmpty()
                ? QStringLiteral("VIP ERASE：尝试无标签身份")
                : identity.filename.isEmpty()
                    ? QStringLiteral("VIP ERASE：label=%1，无 filename")
                          .arg(identity.label)
                    : QStringLiteral("VIP ERASE：label=%1，filename=%2")
                          .arg(identity.label, identity.filename));
        }

        bool unverified = false;
        bool identityRejected = false;
        quint64 doneSectors = 0;
        for (quint64 slice = 0; slice < sliceCount && !identityRejected; ++slice) {
            if (stopped()) return EraseOutcome::Failed;
            const quint64 sliceStart = startSector + doneSectors;
            const quint64 sliceLen = qMin(sliceSectors, sectorCount - doneSectors);
            if (sliceStart > std::numeric_limits<quint64>::max() - sliceLen) {
                if (error) *error = QStringLiteral("擦除范围溢出");
                return EraseOutcome::Failed;
            }
            const quint64 sliceEnd = sliceStart + sliceLen - 1;

            // 每片自己的哨兵基线：分片后「分区尾部」不再等于「命令尾部」，
            // 继续用整体首尾的话，中间几片错位根本不会被发现。
            //
            // 🔴 2026-11-18：哨兵从「首 + 尾 2 点」扩成「首/1/4/1/2/3/4/尾 多点」。
            //    只有首尾时，loader「只擦到接近尾部的 N%」会被判成功（尾哨兵恰好
            //    落在已擦区），中间的窟窿完全看不见。多点采样把这种情形暴露出来。
            //    采样点均匀分布且去重，分片很小时自动退化为首尾两点。
            m_progress = {};   // 哨兵回读不是用户可见的擦除工作量
            QVector<EraseSentinel> sentinels;
            QString sentinelError;
            const auto addSentinel = [&](quint64 sector) {
                for (const EraseSentinel& existing : std::as_const(sentinels)) {
                    if (existing.sector == sector) return;
                }
                EraseSentinel probe;
                probe.sector = sector;
                probe.baselineRead = readToByteArray(&probe.before, sector, 1, lun,
                                                     sectorSize, &sentinelError,
                                                     label, filename);
                sentinels.push_back(std::move(probe));
            };
            addSentinel(sliceStart);
            if (sliceLen >= 4) {
                addSentinel(sliceStart + sliceLen / 4);
                addSentinel(sliceStart + sliceLen / 2);
                addSentinel(sliceStart + (sliceLen * 3) / 4);
            }
            addSentinel(sliceEnd);
            m_progress = savedProgress;
            if (stopped()) return EraseOutcome::Failed;
            int missingBaselines = 0;
            for (const EraseSentinel& probe : std::as_const(sentinels)) {
                if (!probe.baselineRead) ++missingBaselines;
            }
            if (missingBaselines > 0 && m_log) {
                m_log(QStringLiteral("擦除前第 %1/%2 片有 %3/%4 个哨兵基线读取失败，"
                                     "该片结果只能部分确认：%5")
                          .arg(slice + 1).arg(sliceCount)
                          .arg(missingBaselines).arg(sentinels.size())
                          .arg(sentinelError));
            }

            const QString command = xmlEnvelope(QStringLiteral(
                "<erase SECTOR_SIZE_IN_BYTES=\"%1\" num_partition_sectors=\"%2\" "
                "start_sector=\"%3\" physical_partition_number=\"%4\"%5 />")
                .arg(sectorSize).arg(sliceLen).arg(sliceStart).arg(lun).arg(attributes));

            FirehoseResponse response;
            QString attemptError;
            if (!transact(command, &response, 30000, &attemptError)) {
                if (error) *error = attemptError;
                return EraseOutcome::Failed;
            }
            if (!response.ack || response.nak) {
                lastReject = joinedMessages(response);
                if (sliceCount > 1 && m_log) {
                    m_log(QStringLiteral("擦除第 %1/%2 片被设备拒绝：%3")
                              .arg(slice + 1).arg(sliceCount).arg(lastReject));
                }
                identityRejected = true;
                break;
            }

            if (stopped()) return EraseOutcome::Failed;
            // 逐个哨兵校验。任何一个「有基线且回读仍与基线一致」的点，都说明
            // erase 没有真正覆盖到那里 —— 直接判 NotLanded 并指出具体扇区。
            int verifiedSentinels = 0;
            for (const EraseSentinel& probe : std::as_const(sentinels)) {
                if (!probe.baselineRead) { unverified = true; continue; }
                QString readFailure;
                const Sentinel result = probeSentinel(probe.sector, probe.before, &readFailure);
                if (stopped()) return EraseOutcome::Failed;
                if (result == Sentinel::Unchanged) {
                    if (error) {
                        *error = QStringLiteral(
                            "擦除未生效：loader 回 ACK，但扇区 %1 的内容与擦除前逐字节一致"
                            "（LUN %2，本片 start_sector %3，%4 扇区%5）。"
                            "设备很可能只擦了一部分，请勿把该分区当成已清空。")
                            .arg(probe.sector).arg(lun).arg(sliceStart).arg(sliceLen)
                            .arg(sliceCount > 1
                                     ? QStringLiteral("，第 %1/%2 片").arg(slice + 1).arg(sliceCount)
                                     : QString());
                    }
                    if (m_log) {
                        m_log(QStringLiteral("⚠ 擦除回读校验未通过：LUN %1 扇区 %2 内容未变化")
                                  .arg(lun).arg(probe.sector));
                    }
                    return EraseOutcome::NotLanded;
                }
                if (result == Sentinel::Unreadable) {
                    // 基线读到了但回读失败 / 基线本身是空扇区（无证明力）。
                    unverified = true;
                    if (m_log) {
                        m_log(QStringLiteral("擦除结果未校验：扇区 %1：%2")
                                  .arg(probe.sector).arg(readFailure));
                    }
                } else {
                    ++verifiedSentinels;
                }
            }
            if (m_log && verifiedSentinels > 0) {
                m_log(QStringLiteral("擦除回读校验通过：本片 %1/%2 个哨兵内容已变化或被清零")
                          .arg(verifiedSentinels).arg(sentinels.size()));
            }

            doneSectors += sliceLen;
            if (savedProgress && sliceCount > 1) {
                savedProgress(doneSectors * sectorSize, totalBytes);
            }
        }

        if (identityRejected) {
            if (m_oplusVip && index + 1 < identities.size() && m_log) {
                m_log(QStringLiteral("VIP ERASE：当前身份未通过，继续尝试"));
            }
            continue;
        }
        return unverified ? EraseOutcome::Unverified : EraseOutcome::Verified;
    }
    if (error) *error = QStringLiteral("擦除分区失败：%1").arg(lastReject);
    return EraseOutcome::Failed;
}

bool FirehoseClient::patch(quint32 sectorSize, quint64 byteOffset, quint32 lun,
                           quint64 sizeInBytes, const QString& startSector,
                           const QString& value, QString* error)
{
    if (sectorSize == 0 || sizeInBytes == 0 || startSector.isEmpty() || value.isEmpty()) {
        if (error) *error = QStringLiteral("Patch 参数错误");
        return false;
    }
    const QString command = xmlEnvelope(QStringLiteral(
        "<patch SECTOR_SIZE_IN_BYTES=\"%1\" byte_offset=\"%2\" filename=\"DISK\" "
        "physical_partition_number=\"%3\" size_in_bytes=\"%4\" "
        "start_sector=\"%5\" value=\"%6\" />")
        .arg(sectorSize).arg(byteOffset).arg(lun).arg(sizeInBytes)
        .arg(startSector, value));
    FirehoseResponse response;
    if (!transact(command, &response, 30000, error)) return false;
    return checkAck(response, QStringLiteral("应用 GPT Patch"), error);
}

bool FirehoseClient::fixGpt(int lun, bool growLastPartition, QString* error)
{
    // 部分 loader 的 fixgpt 响应较慢（UFS 全 LUN 复写）；单条给 30 秒。
    constexpr int kFixGptTimeoutMs = 30000;
    const auto tryTag = [&](const QString& inner) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            if (error) *error = QStringLiteral("操作已停止");
            return false;
        }
        // 上一次尝试若留下迟到 ACK，会让本次把旧响应当成新命令的结果。
        m_transport.clear();
        FirehoseResponse response;
        if (!transact(xmlEnvelope(inner), &response, kFixGptTimeoutMs, error)) return false;
        return checkAck(response, QStringLiteral("修复 GPT"), error);
    };

    if (lun >= 0) {
        const QString tag = QStringLiteral("<fixgpt lun=\"%1\" grow_last_partition=\"%2\" />")
                                .arg(lun).arg(growLastPartition ? 1 : 0);
        if (m_log) m_log(QStringLiteral("修复 GPT（主备同步 + CRC，lun=%1）…").arg(lun));
        if (tryTag(tag)) {
            if (m_log) m_log(QStringLiteral("GPT 修复成功"));
            return true;
        }
        if (m_log) m_log(QStringLiteral("GPT 修复失败"));
        return false;
    }

    // lun=all：不要抢先 setbootablestoragedrive(0)。UFS 可启动 LUN 常是 1/2
    // （A/B 槽位），强行 LUN0 会导致刷完开不了机；激活由上层在回读 GPT 后决策。
    if (m_log) m_log(QStringLiteral("修复 GPT（主备同步 + CRC，lun=all）…"));
    static const QStringList allTries{
        QStringLiteral("<fixgpt lun=\"all\" grow_last_partition=\"1\" />"),
        QStringLiteral("<fixgpt lun=\"all\" grow_last_partition=\"0\" />"),
        QStringLiteral("<fixgpt lun=\"all\" />"),
        QStringLiteral("<fixgpt />"),
    };
    for (const QString& tag : allTries) {
        if (tryTag(tag)) {
            if (m_log) m_log(QStringLiteral("GPT 修复成功（%1）").arg(tag));
            return true;
        }
        if (m_log) m_log(QStringLiteral("fixgpt 尝试失败：%1").arg(tag));
    }

    const int maxLun = detectedStorageType().compare(QLatin1String("emmc"),
                                                     Qt::CaseInsensitive) == 0 ? 1 : 6;
    if (m_log) m_log(QStringLiteral("fixgpt lun=all 不可用，按 LUN 逐次修复…"));
    int okCount = 0;
    for (int index = 0; index < maxLun; ++index) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            if (error) *error = QStringLiteral("操作已停止");
            return false;
        }
        if (tryTag(QStringLiteral("<fixgpt lun=\"%1\" />").arg(index))) {
            ++okCount;
            if (m_log) m_log(QStringLiteral("GPT 修复成功（lun=%1，无 grow 属性）").arg(index));
            continue;
        }
        for (int grow = 0; grow <= 1; ++grow) {
            const QString tag = QStringLiteral("<fixgpt lun=\"%1\" grow_last_partition=\"%2\" />")
                                    .arg(index).arg(grow);
            if (tryTag(tag)) {
                ++okCount;
                if (m_log) m_log(QStringLiteral("GPT 修复成功（%1）").arg(tag));
                break;
            }
        }
    }
    if (okCount > 0) {
        if (m_log) m_log(QStringLiteral("GPT 修复完成：已对 %1 个 LUN 成功执行 fixgpt").arg(okCount));
        return true;
    }
    if (error) {
        *error = QStringLiteral("本 Firehose 不支持 fixgpt（Realme/OPPO 常见）；分区数据已写入，"
                                "若启动异常可换官方 Programmer 后重试");
    }
    return false;
}

bool FirehoseClient::setBootableStorageDrive(quint32 value, QString* error)
{
    FirehoseResponse response;
    const QString command = xmlEnvelope(
        QStringLiteral("<setbootablestoragedrive value=\"%1\" />").arg(value));
    if (!transact(command, &response, 30000, error)) return false;
    return checkAck(response, QStringLiteral("设置启动存储器"), error);
}

bool FirehoseClient::reboot(bool toEdl, QString* error, bool* acknowledged)
{
    if (acknowledged) *acknowledged = false;
    const QString value = toEdl ? QStringLiteral("reset_to_edl") : QStringLiteral("reset");
    const QString attributes = toEdl
        ? QStringLiteral("value=\"%1\" verbose=\"0\" DelayInSeconds=\"1\"").arg(value)
        : QStringLiteral("value=\"%1\" verbose=\"0\"").arg(value);
    const QByteArray command = xmlEnvelope(
        QStringLiteral("<power %1 />").arg(attributes)).toUtf8();
    if (m_log) {
        m_log(QStringLiteral("发送 Firehose 命令：power %1").arg(value));
    }
    if (!m_transport.writeAll(command, 3000, error)) return false;

    // Power commands are different from data commands: several programmers
    // drop USB as soon as the command is accepted, before an XML ACK reaches
    // the host. OneToolBox uses the same fire-and-close behavior. Consume an
    // ACK when present, reject an explicit NAK, and otherwise treat a completed
    // write followed by port transition as a successfully submitted command.
    FirehoseResponse response;
    QString responseError;
    if (!receiveResponse(&response, toEdl ? 2500 : 1500, &responseError)) {
        if (m_log) {
            m_log(QStringLiteral("Firehose Power 已提交，设备切换端口时未返回最终 ACK（仅提交、未确认）"));
        }
        // acknowledged 保持 false：调用方不得据此断言「设备一定在重启」。
        return true;
    }
    if (response.nak) {
        if (error) *error = QStringLiteral("Firehose Power 返回 NAK");
        return false;
    }
    if (response.ack && acknowledged) *acknowledged = true;
    return response.ack;
}

} // namespace swt::edl
