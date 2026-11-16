#include "edl/FirehoseClient.h"

#include "edl/DeviceIdentity.h"
#include "edl/PartitionProtection.h"
#include "edl/SparseImage.h"
#include "edl/SerialTransport.h"
#include "edl/jsonreader.h"
#include "edl/xmlreader.h"
#include "edl/compatfs.h"

#include <algorithm>
#include <cctype>
#include <cstdio>
#include <cstring>
#include <limits>
#include <regex>
#include <unordered_map>
#include <utility>

namespace swt::edl {
namespace {

constexpr size_t kMaxPayload = 16 * 1024 * 1024;
constexpr size_t kMinPayload = 4096;
constexpr size_t kVipFileMax = 16 * 1024 * 1024;

QString xmlEnvelope(const QString& element)
{
    return QString("<?xml version=\"1.0\" ?><data>") + element + "</data>";
}

std::string joinStrings(const QStringList& parts, const char* sep)
{
    std::string out;
    for (const QString& p : parts) {
        if (!out.empty()) out += sep;
        out += p.str();
    }
    return out;
}

std::string joinedMessages(const FirehoseResponse& response)
{
    return response.messages.empty() ? std::string("没有详细 NAK 消息") : joinStrings(response.messages, " | ");
}

bool fixedAsciiField(const std::vector<uint8_t>& field, QString* value)
{
    size_t end = field.size();
    for (size_t i = 0; i < field.size(); ++i) { if (field[i] == 0) { end = i; break; } }
    for (size_t i = 0; i < end; ++i) {
        uint8_t ch = field[i];
        if (ch < 0x20 || ch > 0x7e) return false;
    }
    for (size_t i = end; i < field.size(); ++i) { if (field[i] != 0) return false; }
    if (value) *value = QString(std::string(field.begin(), field.begin() + end)).trimmed();
    return true;
}

std::unordered_map<std::string, std::string> parseVipSignedFilenames(const QString& digestPath)
{
    constexpr size_t recordSize = 132;
    constexpr size_t labelOffset = 32;
    constexpr size_t filenameOffset = 64;
    constexpr size_t fieldSize = 32;

    QFile file(digestPath);
    if (!file.open(QIODevice::ReadOnly)) return {};
    const std::string blob = file.readAll().str();
    const std::vector<uint8_t> data(blob.begin(), blob.end());
    if (data.size() < recordSize) return {};

    // OPPO Digest variants wrap the same 132-byte partition records in several
    // different containers. Determine the record alignment from stable labels
    // instead of assuming one ELF/program-header layout.
    std::unordered_map<size_t, int> alignmentVotes;
    const std::string anchors[] = {"ssd\0", "persist\0", "misc\0", "PrimaryGPT\0", "BackupGPT\0"};
    for (const std::string& anchor : anchors) {
        size_t position = 0;
        while ((position = std::string_view(reinterpret_cast<const char*>(data.data()), data.size()).find(anchor, position)) != std::string_view::npos) {
            if (position >= labelOffset) {
                alignmentVotes[(position - labelOffset) % recordSize] += 1;
            }
            position += anchor.size();
        }
    }

    ssize_t alignment = -1;
    int bestVotes = 0;
    for (const auto& [offset, votes] : alignmentVotes) {
        if (votes > bestVotes) { alignment = static_cast<ssize_t>(offset); bestVotes = votes; }
    }
    if (alignment < 0 || bestVotes < 2) return {};

    std::unordered_map<std::string, std::string> result;
    for (size_t record = static_cast<size_t>(alignment); record + recordSize <= data.size(); record += recordSize) {
        std::vector<uint8_t> labelField(data.begin() + record + labelOffset,
                                        data.begin() + record + labelOffset + fieldSize);
        std::vector<uint8_t> nameField(data.begin() + record + filenameOffset,
                                       data.begin() + record + filenameOffset + fieldSize);
        QString label, filename;
        if (!fixedAsciiField(labelField, &label) || !fixedAsciiField(nameField, &filename) || label.isEmpty()) {
            continue;
        }
        bool flagsValid = true;
        for (size_t offset = 96; offset < 116; offset += 4) {
            uint32_t flag = 0;
            std::memcpy(&flag, data.data() + record + offset, 4);
            flag = qFromLittleEndian(flag);
            if (flag > 1) { flagsValid = false; break; }
        }
        if (!flagsValid) continue;
        result.emplace(label.toLower().toStdString(), filename.toStdString());
    }
    return result;
}

QString firehoseToken(QString value, const QString& fallback)
{
    value = QFileInfo(value).fileName().trimmed();
    std::string s = value.toStdString();
    for (char& c : s) {
        if (!(std::isalnum((unsigned char)c) || c == '_' || c == '.' || c == '-')) c = '_';
    }
    if (s.size() > 96) s.resize(96);
    if (s.empty()) s = fallback.toStdString();
    return QString(s);
}

struct VipIdentity {
    QString label;
    QString filename;
};

void appendVipIdentity(std::vector<VipIdentity>* identities, const QString& label,
                       const QString& filename)
{
    for (const VipIdentity& current : *identities) {
        if (current.label.compare(label, Qt::CaseInsensitive) == 0 &&
            current.filename.compare(filename, Qt::CaseInsensitive) == 0) {
            return;
        }
    }
    identities->push_back({label, filename});
}

std::vector<VipIdentity> vipIdentityStrategies(const std::unordered_map<std::string, std::string>& signedFilenames,
                                               const QString& label, const QString& filename,
                                               uint32_t lun, bool directGptRead = false)
{
    std::vector<VipIdentity> result;
    if (directGptRead) {
        result.push_back({"PrimaryGPT", QStringLiteral("gpt_main%1.bin").arg(lun)});
        return result;
    }

    const QString safeLabel = firehoseToken(label, "buffer");

    // PrimaryGPT/BackupGPT occur once per UFS LUN. A label-only hash keeps the
    // last record, so always derive these filenames from the requested LUN.
    if (safeLabel.compare("PrimaryGPT", Qt::CaseInsensitive) == 0) {
        appendVipIdentity(&result, "PrimaryGPT", QStringLiteral("gpt_main%1.bin").arg(lun));
    } else if (safeLabel.compare("BackupGPT", Qt::CaseInsensitive) == 0) {
        appendVipIdentity(&result, "BackupGPT", QStringLiteral("gpt_backup%1.bin").arg(lun));
    }

    const auto signedFile = signedFilenames.find(label.trimmed().toLower().toStdString());
    if (signedFile != signedFilenames.end() && !signedFile->second.empty()) {
        appendVipIdentity(&result, safeLabel,
                          firehoseToken(QString(signedFile->second), "buffer.bin"));
    }

    appendVipIdentity(&result, "BackupGPT", QStringLiteral("gpt_backup%1.bin").arg(lun));
    appendVipIdentity(&result, safeLabel, "gpt_backup0.bin");
    appendVipIdentity(&result, safeLabel, firehoseToken(filename, safeLabel + ".bin"));
    appendVipIdentity(&result, safeLabel, safeLabel + ".img");
    appendVipIdentity(&result, safeLabel, safeLabel + ".bin");
    appendVipIdentity(&result, "ssd", "ssd");
    appendVipIdentity(&result, "buffer", "buffer.bin");
    appendVipIdentity(&result, {}, {});
    return result;
}

QString vipAttributes(const VipIdentity& identity, const QString& suffix = {})
{
    if (identity.label.isEmpty()) return suffix;
    if (identity.filename.isEmpty()) {
        return QString(" label=\"%1\"%2").arg(identity.label).arg(suffix);
    }
    return QString(" filename=\"%1\" label=\"%2\"%3")
        .arg(identity.filename).arg(identity.label).arg(suffix);
}

bool isBenignFirehoseNoise(const QString& message)
{
    // A USB zero-length packet may be reported as command id 0 by OPPO's
    // programmer. It is transport framing rather than an operation failure;
    // the following XML command is still parsed and acknowledged normally.
    return message.trimmed().compare(
               "ERROR: Failed to read XML command 0",
               Qt::CaseInsensitive) == 0;
}

} // namespace

// ─── 可配置策略：最大载荷 ───────────────────────────────────────────────────
void FirehoseClient::configureMaxPayload(uint64_t bytes)
{
    m_maximumPayload = bytes < kMinPayload ? kMinPayload : (bytes > kMaxPayload ? kMaxPayload : bytes);
}

FirehoseClient::FirehoseClient(SerialTransport& transport, std::atomic_bool& cancelled,
                               LogCallback log, ProgressCallback progress)
    : m_transport(transport), m_cancelled(cancelled), logInfo(std::move(log)),
      m_progress(std::move(progress))
{
}

void FirehoseClient::observeMessages(const QStringList& messages)
{
    static const std::regex chipPattern(
        "Chip\\s+serial\\s+num\\s*\\(0x([0-9a-f]+)\\).*Chip\\s+ID\\s*\\(0x([0-9a-f]+)\\)",
        std::regex::icase);
    static const std::regex msmPattern(
        "MSM[_ ]ID\\s*[:=]\\s*([A-Za-z0-9_-]+)",
        std::regex::icase);

    for (const QString& message : messages) {
        const std::string msg = message.toStdString();
        std::smatch chipMatch;
        if (std::regex_search(msg, chipMatch, chipPattern)) {
            m_detectedSerial = QString(chipMatch[1].str()).toLower();
            const QString chip = QString(chipMatch[2].str()).toLower();
            bool ok = false;
            uint64_t parsed = 0;
            try { parsed = std::stoull(chip.toStdString(), nullptr, 16); ok = parsed != 0; } catch (...) {}
            if (ok) m_detectedChipId = chip;
        }
        std::string chipNameStandalone = normalizeQualcommChipName(message.toStdString());
        if (!chipNameStandalone.empty()) m_detectedModel = QString(chipNameStandalone);
        std::smatch msmMatch;
        if (std::regex_search(msg, msmMatch, msmPattern) && m_detectedModel.isEmpty()) {
            std::string up = msmMatch[1].str();
            for (char& c : up) c = (char)std::toupper((unsigned char)c);
            m_detectedModel = QString(up);
        }

        const size_t jsonStart = msg.find('{');
        if (jsonStart == std::string::npos) continue;
        QJsonValue root;
        std::string jsonText = msg.substr(jsonStart);
        QJsonParseError parseError;
        QJsonDocument doc = QJsonDocument::fromJson(jsonText, &parseError);
        if (parseError.error != 0 || !doc.isObject()) continue;
        QJsonObject obj = doc.object();
        if (!obj.contains("storage_info")) continue;
        QJsonObject storage = obj.value("storage_info").toObject();
        if (storage.isEmpty()) continue;
        const QString memory = storage.value("mem_type").toString().trimmed();
        const QString product = storage.value("prod_name").toString().trimmed();
        if (!memory.isEmpty()) m_detectedStorageType = memory.toUpper();
        if (!product.isEmpty()) m_detectedStorageProduct = product;
        bool totalOk = false, blockOk = false;
        QString totalText = storage.value("total_blocks").toString().trimmed();
        QString blockText = storage.value("block_size").toString().trimmed();
        const uint64_t totalBlocks = totalText.toULongLong(&totalOk);
        const uint64_t blockSize = blockText.toULongLong(&blockOk);
        if (totalOk && blockOk && totalBlocks > 0 && blockSize > 0 &&
            totalBlocks <= std::numeric_limits<uint64_t>::max() / blockSize) {
            m_detectedStorageBytes = totalBlocks * blockSize;
        }
    }
}

void FirehoseClient::enrichDeviceInfo(DeviceInfo* info) const
{
    if (!info) return;
    if (info->serial.empty()) info->serial = m_detectedSerial.toStdString();
    if (!m_detectedModel.isEmpty()) info->model = qualcommChipDisplayName(m_detectedModel.toStdString());
    if (info->hwid.empty()) {
        info->hwid = !m_detectedChipId.isEmpty()
            ? m_detectedChipId.toStdString() + m_detectedSerial.toStdString()
            : m_detectedSerial.toStdString();
    }
    if (!m_detectedStorageType.isEmpty()) info->storage = m_detectedStorageType.toStdString();
    info->storageProduct = m_detectedStorageProduct.toStdString();
    info->storageBytes = m_detectedStorageBytes;
}

FirehoseResponse FirehoseClient::parseResponse(const QByteArray& frame)
{
    FirehoseResponse result;
    const std::string raw = frame.str();
    size_t xmlStart = raw.find("<?xml");
    if (xmlStart == std::string::npos) xmlStart = raw.find("<data");
    const std::string xmlFrame = (xmlStart == std::string::npos ? raw : raw.substr(xmlStart));
    result.xml = QString(xmlFrame);

    QXmlStreamReader reader{ QString(xmlFrame) };
    while (!reader.atEnd()) {
        reader.readNext();
        if (!reader.isStartElement()) continue;
        const QXmlStreamAttributes attrs = reader.attributes();
        const QString ackValue = attrs.value("value");
        if (ackValue.compare("ACK", Qt::CaseInsensitive) == 0) result.ack = true;
        if (ackValue.compare("NAK", Qt::CaseInsensitive) == 0) result.nak = true;
        const QString rawMode = attrs.value("rawmode");
        if (rawMode.compare("true", Qt::CaseInsensitive) == 0) result.rawMode = true;
        const QString payloadText = attrs.value("MaxPayloadSizeToTargetInBytes");
        bool payloadOk = false;
        const uint64_t payload = payloadText.toULongLong(&payloadOk);
        if (payloadOk) result.negotiatedPayload = payload;
        if (ackValue.compare("ACK", Qt::CaseInsensitive) != 0 &&
            ackValue.compare("NAK", Qt::CaseInsensitive) != 0 && !ackValue.isEmpty()) {
            result.messages.push_back(ackValue);
        }
    }
    return result;
}

bool FirehoseClient::receiveResponse(FirehoseResponse* response, int timeoutMs, std::string* error)
{
    *response = {};
    QElapsedTimer timer;
    timer.start();
    // Modern OPPO programmers emit one <log> frame per supported function before
    // acknowledging the first VIP blob. SM8550 commonly exceeds 32 XML frames.
    for (int frameIndex = 0; frameIndex < 1024; ++frameIndex) {
        const int64_t remaining = timeoutMs - timer.elapsed();
        if (remaining <= 0) {
            if (error) *error = "等待 Firehose ACK 超时";
            return false;
        }
        QByteArray frame;
        if (!m_transport.readUntil(std::vector<uint8_t>{'<','/','d','a','t','a','>'}, &frame, 2 * 1024 * 1024,
                                   static_cast<int>(remaining), error)) {
            return false;
        }
        FirehoseResponse current = parseResponse(frame);
        observeMessages(current.messages);
        response->xml = response->xml + current.xml;
        for (const QString& m : current.messages) response->messages.push_back(m);
        response->ack = response->ack || current.ack;
        response->nak = response->nak || current.nak;
        response->rawMode = current.rawMode;
        if (current.negotiatedPayload > 0) {
            response->negotiatedPayload = current.negotiatedPayload;
        }
        for (const QString& message : current.messages) {
            if (isBenignFirehoseNoise(message)) continue;
            if (logInfo) logQ(QStringLiteral("Firehose: ") + message);
        }
        if (current.ack || current.nak) return true;
    }
    if (error) *error = "Firehose 帧序列超过 1024 帧仍未收到 ACK/NAK";
    return false;
}

bool FirehoseClient::waitForVipPartitionRequest(uint64_t* requestedCapacity,
                                                int timeoutMs, std::string* error)
{
    if (requestedCapacity) *requestedCapacity = 0;
    QElapsedTimer timer;
    timer.start();
    static const std::regex requestPattern(
        "receiving\\s+the\\s+partition\\s+info\\s+of\\s+size\\s+(\\d+)",
        std::regex::icase);

    for (int frameIndex = 0; frameIndex < 1024; ++frameIndex) {
        const int64_t remaining = timeoutMs - timer.elapsed();
        if (remaining <= 0) {
            if (error) *error = "等待 VIP Partition Info 超时";
            return false;
        }
        QByteArray frame;
        if (!m_transport.readUntil(std::vector<uint8_t>{'<','/','d','a','t','a','>'}, &frame, 2 * 1024 * 1024,
                                   static_cast<int>(remaining), error)) {
            return false;
        }
        FirehoseResponse current = parseResponse(frame);
        observeMessages(current.messages);
        for (const QString& message : current.messages) {
            if (isBenignFirehoseNoise(message)) continue;
            if (logInfo) logQ(QStringLiteral("Firehose: ") + message);
            std::smatch match;
            std::string msg = message.toStdString();
            if (!std::regex_search(msg, match, requestPattern)) continue;
            bool ok = false;
            uint64_t requested = 0;
            try { requested = std::stoull(match[1].str()); ok = true; } catch (...) {}
            if (!ok || requested == 0 || requested > 16 * 1024 * 1024) {
                if (error) *error = "VIP Partition Info 请求格式错误：" + match[1].str();
                return false;
            }
            if (requestedCapacity) *requestedCapacity = requested;
            return true;
        }
        if (current.nak) {
            if (error) *error = "Programmer 在 VIP 握手前回复 NAK：" + joinedMessages(current);
            return false;
        }
    }
    if (error) *error = "VIP 协议帧序列超过 1024 帧仍未收到 Partition Info 请求";
    return false;
}

bool FirehoseClient::receiveVipPartitionResult(FirehoseResponse* response,
                                               int timeoutMs, std::string* error)
{
    *response = {};
    QElapsedTimer timer;
    timer.start();
    static const std::regex acceptedPattern(
        "partition_num\\s*=\\s*(\\d+).*partition_info_size\\s*=\\s*(\\d+)",
        std::regex::icase);

    for (int frameIndex = 0; frameIndex < 256; ++frameIndex) {
        const int64_t remaining = timeoutMs - timer.elapsed();
        if (remaining <= 0) {
            if (error) *error = "等待 VIP Partition Info 响应超时";
            return false;
        }
        QByteArray frame;
        if (!m_transport.readUntil(std::vector<uint8_t>{'<','/','d','a','t','a','>'}, &frame, 2 * 1024 * 1024,
                                   static_cast<int>(remaining), error)) {
            return false;
        }
        FirehoseResponse current = parseResponse(frame);
        observeMessages(current.messages);
        response->xml += current.xml;
        for (const QString& m : current.messages) response->messages.push_back(m);
        response->ack = response->ack || current.ack;
        response->nak = response->nak || current.nak;
        for (const QString& message : current.messages) {
            if (isBenignFirehoseNoise(message)) continue;
            if (logInfo) logQ(QStringLiteral("Firehose: ") + message);
            std::string msg = message.toStdString();
            std::smatch match;
            if (!std::regex_search(msg, match, acceptedPattern)) continue;
            response->ack = true;
            if (logInfo) {
                logQ(QString("VIP Partition Info 已接受：%1 块，%2 字节")
                          .arg(match[1].str().c_str()).arg(match[2].str().c_str()));
            }
            return true;
        }
        if (current.ack || current.nak) return true;
    }
    if (error) *error = "VIP Partition Info 响应帧超过 256 帧仍未返回";
    return false;
}

bool FirehoseClient::transact(const QString& xml, FirehoseResponse* response,
                              int timeoutMs, std::string* error)
{
    const QByteArray request = xml.toUtf8();
    size_t tagStart = xml.str().find('<');
    size_t tagEnd = tagStart == std::string::npos ? std::string::npos : xml.str().find(' ', tagStart + 1);
    std::string tag = (tagStart == std::string::npos || tagEnd == std::string::npos)
        ? "" : xml.str().substr(tagStart + 1, tagEnd - tagStart - 1);
    if (logInfo) logInfo("发送 Firehose 指令：" + tag);
    if (!m_transport.writeAll(request.str(), timeoutMs, error)) return false;
    return receiveResponse(response, timeoutMs, error);
}

bool FirehoseClient::checkAck(const FirehoseResponse& response, const QString& operation,
                              std::string* error) const
{
    if (response.ack && !response.nak) return true;
    if (error) {
        *error = operation.toStdString() + "失败：" + joinedMessages(response);
    }
    return false;
}

bool FirehoseClient::configure(StorageType storage, std::string* error)
{
    const QString memory = storageName(storage);
    for (int attempt = 0; attempt < 2; ++attempt) {
        const QString command = xmlEnvelope(QString(
            "<configure MemoryName=\"%1\" Verbose=\"0\" AlwaysValidate=\"0\" "
            "MaxPayloadSizeToTargetInBytes=\"%2\" ZlpAwareHost=\"1\" SkipStorageInit=\"0\" "
            "CheckDevinfo=\"0\" EnableFlash=\"1\" />")
            .arg(memory).arg(m_maximumPayload));

        FirehoseResponse response;
        if (!transact(command, &response, 8000, error)) return false;
        if (response.negotiatedPayload > 0) {
            m_maximumPayload = std::clamp<uint64_t>(response.negotiatedPayload, 4096, 16 * 1024 * 1024);
        }
        if (response.ack && !response.nak) {
            if (logInfo) logQ(QString("Firehose 已配置：Payload %1 KiB").arg(m_maximumPayload / 1024));
            return true;
        }
    }
    if (error) *error = "Firehose Configure 被回复 NAK";
    return false;
}

bool FirehoseClient::sendVipFile(const QString& path, const QString& label, std::string* error)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        if (error) *error = "打开 " + label.toStdString() + " 失败";
        return false;
    }
    const int64_t fileSize = file.size();
    if (fileSize <= 0 || fileSize > static_cast<int64_t>(kVipFileMax)) {
        if (error) *error = label.toStdString() + " 文件大小异常：" + std::to_string(fileSize);
        return false;
    }
    const QByteArray payload = file.readAll();
    if (static_cast<int64_t>(payload.size()) != fileSize) {
        if (error) *error = "读取 " + label.toStdString() + " 失败";
        return false;
    }

    if (logInfo) {
        logQ(QString("VIP RAW 写入：%1，%2 字节")
                  .arg(QFileInfo(path).fileName()).arg(payload.size()));
    }
    if (!m_transport.writeAll(payload.str(), 30000, error)) return false;

    FirehoseResponse response;
    if (!receiveResponse(&response, 20000, error)) return false;
    return checkAck(response, label, error);
}

bool FirehoseClient::sendInitialVipPartition(const QString& path, std::string* error)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        if (error) *error = "打开 Digest 失败";
        return false;
    }
    const QByteArray payload = file.readAll();
    if (payload.isEmpty() || payload.size() > kVipFileMax) {
        if (error) *error = "Digest 文件大小异常：" + std::to_string(payload.size());
        return false;
    }

    uint64_t requestedCapacity = 0;
    if (logInfo) logInfo("等待 Programmer 发出 VIP Partition Info 请求…");
    std::string requestError;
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
        if (logInfo) {
            logInfo("VIP 请求窗口未收到 Partition Info，继续上传 Digest（Programmer 可能已触发迷你队列）。请求错误：" + requestError);
        }
        requestedCapacity = std::max<uint64_t>(36864, static_cast<uint64_t>(payload.size()));
    }
    if (static_cast<uint64_t>(payload.size()) > requestedCapacity) {
        if (error) {
            *error = "Digest 超出 Programmer 请求容量：" + std::to_string(payload.size()) +
                     "/" + std::to_string(requestedCapacity) + " 字节";
        }
        return false;
    }

    if (logInfo) {
        logQ(QString("VIP RAW 传输至设备：%1 字节（请求 %2 字节）")
                  .arg(payload.size()).arg(requestedCapacity));
    }
    // The size in the request is target buffer capacity, not the transfer size.
    // Qualcomm's host sends this 28,472-byte ELF as-is, without 36,864-byte padding.
    if (!m_transport.writeAll(payload.str(), 30000, error)) return false;

    FirehoseResponse response;
    if (!receiveVipPartitionResult(&response, 20000, error)) return false;
    return checkAck(response, "Digest", error);
}

bool FirehoseClient::initializeOplusVip(const QString& digestPath,
                                        const QString& signaturePath,
    StorageType storage, std::string* error)
{
    m_vipSignedFilenames = parseVipSignedFilenames(digestPath);
    if (logInfo && !m_vipSignedFilenames.empty()) {
        logQ(QString("VIP Digest 组件签名已识别：%1 项").arg(m_vipSignedFilenames.size()));
    }
    if (m_progress) m_progress(0, 5);
    if (logInfo) logInfo("OPPO VIP 1/5：等待设备发起 Digest 请求");
    if (!sendInitialVipPartition(digestPath, error)) return false;
    if (m_progress) m_progress(1, 5);

    FirehoseResponse response;
    if (logInfo) logInfo("OPPO VIP 2/5：发送 Verify");
    if (!transact(xmlEnvelope("<verify value=\"ping\" EnableVip=\"1\"/>"),
                  &response, 15000, error) ||
        !checkAck(response, "VIP Verify", error)) {
        return false;
    }
    if (m_progress) m_progress(2, 5);

    if (logInfo) logInfo("OPPO VIP 3/5：发送 Sign");
    if (!sendVipFile(signaturePath, "Sign", error)) return false;
    if (m_progress) m_progress(3, 5);

    if (logInfo) logInfo("OPPO VIP 4/5：发送 SHA-256 Init");
    response = {};
    if (!transact(xmlEnvelope("<sha256init Verbose=\"1\"/>"),
                  &response, 15000, error) ||
        !checkAck(response, "SHA-256 Init", error)) {
        return false;
    }
    if (m_progress) m_progress(4, 5);

    if (logInfo) logInfo("OPPO VIP 5/5：发送 Configure");
    const QString command = xmlEnvelope(QString(
        "<configure MemoryName=\"%1\" Verbose=\"0\" AlwaysValidate=\"0\" "
        "MaxDigestTableSizeInBytes=\"8192\" "
        "MaxPayloadSizeToTargetInBytes=\"1048576\" "
        "ZlpAwareHost=\"1\" SkipStorageInit=\"0\" "
        "CheckDevinfo=\"0\" EnableFlash=\"1\" />").arg(storageName(storage)));
    response = {};
    if (!transact(command, &response, 20000, error) ||
        !checkAck(response, "VIP Configure", error)) {
        return false;
    }
    if (response.negotiatedPayload > 0) {
        m_maximumPayload = std::clamp<uint64_t>(response.negotiatedPayload, 4096, 16 * 1024 * 1024);
    }
    if (m_progress) m_progress(5, 5);
    m_oplusVip = true;
    if (logInfo) logInfo("OPPO VIP 流程完成，设备已进入烧录模式");
    return true;
}

void FirehoseClient::resumeOplusVip(const QString& digestPath)
{
    m_vipSignedFilenames = parseVipSignedFilenames(digestPath);
    m_oplusVip = true;
    if (logInfo) {
        logQ(QString("OPPO VIP 会话已恢复：识别 %1 项签名").arg(m_vipSignedFilenames.size()));
    }
}

bool FirehoseClient::ping(std::string* error, int timeoutMs)
{
    FirehoseResponse response;
    if (!transact(xmlEnvelope("<nop value=\"ping\" />"), &response,
                  std::max(250, timeoutMs), error)) return false;
    return checkAck(response, "NOP", error);
}

bool FirehoseClient::getStorageInfo(uint32_t lun, std::string* error)
{
    FirehoseResponse response;
    const QString command = xmlEnvelope(QString("<getstorageinfo physical_partition_number=\"%1\" />").arg(lun));
    if (!transact(command, &response, 8000, error)) return false;
    return checkAck(response, "获取存储信息", error);
}

bool FirehoseClient::readToDevice(QIODevice& output, uint64_t startSector, uint64_t sectorCount,
                                  uint32_t lun, uint32_t sectorSize, std::string* error,
                                  const QString& label, const QString& filename)
{
    if (!output.isWritable() || sectorCount == 0 || sectorSize == 0) {
        if (error) *error = "读取目标无效";
        return false;
    }
    if (sectorCount > std::numeric_limits<uint64_t>::max() / sectorSize) {
        if (error) *error = "读取范围越界";
        return false;
    }

    const uint64_t totalBytes = sectorCount * sectorSize;
    std::vector<VipIdentity> identities;
    if (m_oplusVip) {
        identities = vipIdentityStrategies(m_vipSignedFilenames, label, filename, lun,
                                           label.trimmed().isEmpty() && startSector <= 33);
    } else {
        identities.push_back({});
    }

    const double totalKiB = static_cast<double>(totalBytes) / 1024.0;
    char sizeBuf[32];
    std::snprintf(sizeBuf, sizeof(sizeBuf), "%.1f", totalKiB);
    const QString sizeKb = QString(sizeBuf);
    FirehoseResponse response;
    bool enteredRawMode = false;
    std::string lastReject;
    for (size_t index = 0; index < identities.size(); ++index) {
        const VipIdentity& identity = identities[index];
        QString attributes;
        if (m_oplusVip) {
            attributes = vipAttributes(
                identity, QString(" size_in_KB=\"%1\" sparse=\"false\"").arg(sizeKb));
            if (logInfo) {
                logQ(identity.label.isEmpty()
                    ? QString("VIP READ 使用默认身份")
                    : QString("VIP READ label=%1 filename=%2")
                          .arg(identity.label).arg(identity.filename));
            }
        }

        const QString command = xmlEnvelope(QString(
            "<read SECTOR_SIZE_IN_BYTES=\"%1\" num_partition_sectors=\"%2\" "
            "start_sector=\"%3\" physical_partition_number=\"%4\"%5 />")
            .arg(sectorSize).arg(sectorCount).arg(startSector).arg(lun).arg(attributes));

        response = {};
        std::string attemptError;
        if (!transact(command, &response, 8000, &attemptError)) {
            if (error) *error = attemptError;
            return false;
        }
        if (response.ack && !response.nak && response.rawMode) {
            enteredRawMode = true;
            break;
        }
        lastReject = joinedMessages(response);
        if (m_oplusVip && index + 1 < identities.size() && logInfo) {
            logQ(QStringLiteral("VIP READ 不被程序员接受，尝试下一种身份策略"));
        }
    }
    if (!enteredRawMode) {
        if (error) {
            *error = lastReject.empty()
                ? std::string("设备未进入 RAW 读取模式")
                : std::string("未进入读取模式：") + lastReject;
        }
        return false;
    }

    uint64_t completed = 0;
    while (completed < totalBytes) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            if (error) *error = "操作已取消";
            return false;
        }
        const size_t request = static_cast<size_t>(std::min<uint64_t>(m_maximumPayload, totalBytes - completed));
        QByteArray block;
        // Windows qcusbser may defer the final short transfer for several seconds
        // when a read ends on a USB packet boundary. Keep the RAW phase alive long
        // enough for the driver to deliver the tail instead of desynchronizing the
        // following XML command.
        if (!m_transport.readExactly(request, &block, 30000, error)) return false;
        if (output.write(block) != static_cast<qint64>(block.size())) {
            if (error) *error = "写入输出失败";
            return false;
        }
        completed += static_cast<uint64_t>(block.size());
        if (m_progress) m_progress(completed, totalBytes);
    }

    if (!receiveResponse(&response, 15000, error)) return false;
    return checkAck(response, "读取完成", error);
}

bool FirehoseClient::readToByteArray(QByteArray* output, uint64_t startSector,
                                     uint64_t sectorCount, uint32_t lun,
                                     uint32_t sectorSize, std::string* error,
                                     const QString& label, const QString& filename)
{
    if (!output || sectorCount > 1024 * 1024) {
        if (error) *error = "读取范围无效";
        return false;
    }
    output->clear();
    QBuffer buffer(output);
    return readToDevice(buffer, startSector, sectorCount, lun, sectorSize, error,
                        label, filename);
}

bool FirehoseClient::program(QIODevice& input, uint64_t inputSize, uint64_t startSector,
                             uint64_t maximumSectors, uint32_t lun, uint32_t sectorSize,
                             std::string* error, const QString& label, const QString& filename)
{
    if (!input.isReadable() || inputSize == 0 || sectorSize == 0) {
        if (error) *error = "输入无效";
        return false;
    }
    const uint64_t sectors = (inputSize + sectorSize - 1) / sectorSize;
    if (maximumSectors > 0 && sectors > maximumSectors) {
        if (error) *error = "需要 " + std::to_string(sectors) + " 个扇区，但只能写入 " + std::to_string(maximumSectors) + " 个";
        return false;
    }

    std::vector<VipIdentity> identities;
    if (m_oplusVip) {
        // OPPO's native gpt-backup RW mode uses a LUN-local BackupGPT identity
        // for arbitrary program ranges. Prefer it immediately; signed metadata
        // identities remain as compatibility fallbacks for other programmers.
        appendVipIdentity(&identities, "BackupGPT", QStringLiteral("gpt_backup%1.bin").arg(lun));
        const std::vector<VipIdentity> fallbacks = vipIdentityStrategies(
            m_vipSignedFilenames, label, filename, lun);
        for (const VipIdentity& identity : fallbacks) {
            appendVipIdentity(&identities, identity.label, identity.filename);
        }
    } else {
        identities.push_back({});
    }

    FirehoseResponse response;
    bool enteredRawMode = false;
    std::string lastReject;
    for (size_t index = 0; index < identities.size(); ++index) {
        const VipIdentity& identity = identities[index];
        const QString attributes = m_oplusVip
            ? vipAttributes(identity, " sparse=\"false\"") : QString();
        if (m_oplusVip && logInfo) {
            logQ(identity.label.isEmpty()
                ? QString("VIP PROGRAM 使用默认身份")
                : QString("VIP PROGRAM label=%1 filename=%2")
                      .arg(identity.label).arg(identity.filename));
        }

        const QString command = xmlEnvelope(QString(
            "<program SECTOR_SIZE_IN_BYTES=\"%1\" num_partition_sectors=\"%2\" "
            "start_sector=\"%3\" physical_partition_number=\"%4\"%5 />")
            .arg(sectorSize).arg(sectors).arg(startSector).arg(lun).arg(attributes));

        response = {};
        std::string attemptError;
        if (!transact(command, &response, 8000, &attemptError)) {
            if (error) *error = attemptError;
            return false;
        }
        if (response.ack && !response.nak && response.rawMode) {
            enteredRawMode = true;
            break;
        }
        lastReject = joinedMessages(response);
        if (m_oplusVip && index + 1 < identities.size() && logInfo) {
            logQ(QStringLiteral("VIP PROGRAM 不被程序员接受，尝试下一种身份策略"));
        }
    }
    if (!enteredRawMode) {
        if (error) {
            *error = lastReject.empty()
                ? std::string("设备未进入 RAW 写入模式")
                : std::string("未进入写入模式：") + lastReject;
        }
        return false;
    }

    const uint64_t transferBytes = sectors * sectorSize;
    uint64_t completed = 0;
    while (completed < transferBytes) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            if (error) *error = "操作已取消";
            return false;
        }
        const size_t request = static_cast<size_t>(std::min<uint64_t>(m_maximumPayload, transferBytes - completed));
        const uint64_t sourceRemaining = completed < inputSize ? inputSize - completed : 0;
        const size_t sourceRequest = static_cast<size_t>(
            std::min<uint64_t>(static_cast<uint64_t>(request), sourceRemaining));
        QByteArray block = sourceRequest > 0 ? input.read(sourceRequest) : QByteArray{};
        if (block.size() != sourceRequest && completed < inputSize) {
            if (error) *error = "读取输入失败";
            return false;
        }
        if (block.size() < request) {
            block.append(request - block.size(), '\0');
        }
        std::string rawBlock = block.str();
        if (!m_transport.writeAll(rawBlock, 15000, error)) return false;
        completed += static_cast<uint64_t>(block.size());
        if (m_progress) m_progress(std::min(completed, inputSize), inputSize);
    }

    if (!receiveResponse(&response, 15000, error)) return false;
    return checkAck(response, "写入完成", error);
}

bool FirehoseClient::erase(uint64_t startSector, uint64_t sectorCount, uint32_t lun,
                           uint32_t sectorSize, std::string* error,
                           const QString& label, const QString& filename)
{
    if (sectorCount == 0 || sectorSize == 0) {
        if (error) *error = "擦除范围无效";
        return false;
    }

    std::vector<VipIdentity> identities;
    if (m_oplusVip) {
        // fh_loader's OPPO special RW mode forwards erase with the real label and
        // deliberately omits filename. This differs from read/program matching.
        appendVipIdentity(&identities, firehoseToken(label, "partition"), {});
        const std::vector<VipIdentity> fallbacks = vipIdentityStrategies(
            m_vipSignedFilenames, label, filename, lun);
        for (const VipIdentity& identity : fallbacks) {
            appendVipIdentity(&identities, identity.label, identity.filename);
        }
    } else {
        identities.push_back({});
    }

    std::string lastReject;
    for (size_t index = 0; index < identities.size(); ++index) {
        const VipIdentity& identity = identities[index];
        const QString attributes = m_oplusVip ? vipAttributes(identity) : QString();
        if (m_oplusVip && logInfo) {
            logQ(identity.label.isEmpty()
                ? QString("VIP ERASE 使用默认身份")
                : identity.filename.isEmpty()
                    ? QString("VIP ERASE label=%1（无文件名）").arg(identity.label)
                    : QString("VIP ERASE label=%1 filename=%2")
                          .arg(identity.label).arg(identity.filename));
        }
        const QString command = xmlEnvelope(QString(
            "<erase SECTOR_SIZE_IN_BYTES=\"%1\" num_partition_sectors=\"%2\" "
            "start_sector=\"%3\" physical_partition_number=\"%4\"%5 />")
            .arg(sectorSize).arg(sectorCount).arg(startSector).arg(lun).arg(attributes));

        FirehoseResponse response;
        std::string attemptError;
        if (!transact(command, &response, 30000, &attemptError)) {
            if (error) *error = attemptError;
            return false;
        }
        if (response.ack && !response.nak) return true;
        lastReject = joinedMessages(response);
        if (m_oplusVip && index + 1 < identities.size() && logInfo) {
            logQ(QStringLiteral("VIP ERASE 不被程序员接受，尝试下一种身份策略"));
        }
    }
    if (error) *error = "擦除失败：" + lastReject;
    return false;
}

bool FirehoseClient::patch(uint32_t sectorSize, uint64_t byteOffset, uint32_t lun,
                           uint64_t sizeInBytes, const QString& startSector,
                           const QString& value, std::string* error)
{
    if (sectorSize == 0 || sizeInBytes == 0 || startSector.isEmpty() || value.isEmpty()) {
        if (error) *error = "Patch 参数无效";
        return false;
    }
    const QString command = xmlEnvelope(QString(
        "<patch SECTOR_SIZE_IN_BYTES=\"%1\" byte_offset=\"%2\" filename=\"DISK\" "
        "physical_partition_number=\"%3\" size_in_bytes=\"%4\" "
        "start_sector=\"%5\" value=\"%6\" />")
        .arg(sectorSize).arg(byteOffset).arg(lun).arg(sizeInBytes)
        .arg(startSector).arg(value));
    FirehoseResponse response;
    if (!transact(command, &response, 30000, error)) return false;
    return checkAck(response, "应用 GPT Patch", error);
}

bool FirehoseClient::setBootableStorageDrive(uint32_t value, std::string* error)
{
    FirehoseResponse response;
    const QString command = xmlEnvelope(
        QString("<setbootablestoragedrive value=\"%1\" />").arg(value));
    if (!transact(command, &response, 30000, error)) return false;
    return checkAck(response, "设置可引导存储", error);
}

bool FirehoseClient::reboot(bool toEdl, std::string* error)
{
    const QString value = toEdl ? "reset_to_edl" : "reset";
    const QString attributes = toEdl
        ? QString("value=\"%1\" verbose=\"0\" DelayInSeconds=\"1\"").arg(value)
        : QString("value=\"%1\" verbose=\"0\"").arg(value);
    const QByteArray command = xmlEnvelope(
        QString("<power %1 />").arg(attributes)).toUtf8();
    if (logInfo) {
        logQ(QString("发送 Firehose 指令：power %1").arg(value));
    }
    if (!m_transport.writeAll(command.str(), 3000, error)) return false;

    FirehoseResponse response;
    if (!receiveResponse(&response, 5000, error)) return false;
    return checkAck(response, "重启", error);
}

} // namespace swt::edl
