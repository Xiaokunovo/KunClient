#include "edl/SaharaClient.h"

#include "edl/DeviceIdentity.h"
#include "edl/SerialTransport.h"

#include <algorithm>
#include <chrono>
#include <cstring>
#include <cstdio>
#include <filesystem>
#include <thread>

namespace swt::edl {
namespace {

constexpr uint32_t SaharaHello = 0x01;
constexpr uint32_t SaharaHelloResponse = 0x02;
constexpr uint32_t SaharaReadData = 0x03;
constexpr uint32_t SaharaEndTransfer = 0x04;
constexpr uint32_t SaharaDone = 0x05;
constexpr uint32_t SaharaDoneResponse = 0x06;
constexpr uint32_t SaharaCommandReady = 0x0b;
constexpr uint32_t SaharaSwitchMode = 0x0c;
constexpr uint32_t SaharaExecuteRequest = 0x0d;
constexpr uint32_t SaharaExecuteResponse = 0x0e;
constexpr uint32_t SaharaExecuteData = 0x0f;
constexpr uint32_t SaharaReadData64 = 0x12;
constexpr uint32_t SaharaResetStateMachine = 0x13;

constexpr uint32_t SerialNumberRead = 0x01;
constexpr uint32_t MsmHardwareIdRead = 0x02;
constexpr uint32_t OemPkHashRead = 0x03;
constexpr uint32_t SblSoftwareVersionRead = 0x07;
constexpr uint32_t ChipIdV3Read = 0x0a;

uint32_t readU32(const std::vector<uint8_t>& data, size_t offset)
{
    return static_cast<uint32_t>(data[offset])
        | (static_cast<uint32_t>(data[offset + 1]) << 8)
        | (static_cast<uint32_t>(data[offset + 2]) << 16)
        | (static_cast<uint32_t>(data[offset + 3]) << 24);
}

uint64_t readU64(const std::vector<uint8_t>& data, size_t offset)
{
    return static_cast<uint64_t>(data[offset])
        | (static_cast<uint64_t>(data[offset + 1]) << 8)
        | (static_cast<uint64_t>(data[offset + 2]) << 16)
        | (static_cast<uint64_t>(data[offset + 3]) << 24)
        | (static_cast<uint64_t>(data[offset + 4]) << 32)
        | (static_cast<uint64_t>(data[offset + 5]) << 40)
        | (static_cast<uint64_t>(data[offset + 6]) << 48)
        | (static_cast<uint64_t>(data[offset + 7]) << 56);
}

void appendU32(std::vector<uint8_t>& data, uint32_t value)
{
    uint8_t le[4] = {
        static_cast<uint8_t>(value),
        static_cast<uint8_t>(value >> 8),
        static_cast<uint8_t>(value >> 16),
        static_cast<uint8_t>(value >> 24),
    };
    data.insert(data.end(), le, le + 4);
}

std::string hexBytes(const uint8_t* data, size_t size)
{
    static const char* hex = "0123456789ABCDEF";
    std::string out;
    out.reserve(size * 2);
    for (size_t i = 0; i < size; ++i) {
        out += hex[(data[i] >> 4) & 0x0F];
        out += hex[data[i] & 0x0F];
    }
    return out;
}

std::string vendorName(uint32_t oemId)
{
    switch (oemId) {
    case 0x0072: return "Xiaomi";
    case 0x0050:
    case 0x0051:
    case 0x0052: return "OPLUS";
    case 0x0001: return "Qualcomm";
    case 0x0017: return "Samsung";
    case 0x0019: return "LG";
    case 0x001a: return "Motorola";
    case 0x001b: return "Lenovo";
    case 0x001e: return "Huawei";
    case 0x0021: return "ZTE";
    case 0x0022: return "Sony";
    case 0x0023: return "ASUS";
    case 0x0025: return "vivo";
    case 0x0030: return "Nokia";
    case 0x0031: return "Google";
    default: {
        char buf[32];
        std::snprintf(buf, sizeof(buf), "OEM 0x%04X", oemId);
        return buf;
    }
    }
}

std::string saharaStatusText(uint32_t status)
{
    switch (status) {
    case 0x01: return "INVALID_CMD";
    case 0x02: return "PROTOCOL_MISMATCH";
    case 0x05: return "INVALID_PACKET_SIZE";
    case 0x06: return "UNEXPECTED_IMAGE_ID";
    case 0x07: return "INVALID_HEADER_SIZE";
    case 0x08: return "INVALID_DATA_SIZE";
    case 0x09: return "INVALID_IMAGE_TYPE";
    case 0x0c: return "GENERAL_TX_RX_ERROR";
    case 0x14: return "INVALID_ELF_HEADER";
    case 0x16: return "TIMEOUT_RX";
    case 0x17: return "TIMEOUT_TX";
    case 0x21: return "HASH_TABLE_AUTH_FAILURE（Programmer 密钥与设备不匹配）";
    case 0x22: return "HASH_VERIFICATION_FAILURE（Programmer 签名校验失败）";
    case 0x23: return "HASH_TABLE_NOT_FOUND（Programmer 缺少签名表）";
    default: return "UNKNOWN_STATUS";
    }
}

} // namespace

SaharaClient::SaharaClient(SerialTransport& transport, std::atomic_bool& cancelled,
                           LogCallback log, ProgressCallback progress)
    : m_transport(transport), m_cancelled(cancelled), m_log(std::move(log)),
      m_progress(std::move(progress))
{
}

bool SaharaClient::readPacket(std::vector<uint8_t>* packet, uint32_t* command, int timeoutMs, std::string* error)
{
    std::vector<uint8_t> header;
    if (!m_transport.readExactly(8, &header, timeoutMs, error)) return false;

    const uint32_t packetCommand = readU32(header, 0);
    const uint32_t packetLength = readU32(header, 4);
    if (packetLength < 8 || packetLength > 1024 * 1024) {
        if (error) *error = "Sahara 包长度异常：" + std::to_string(packetLength);
        return false;
    }

    std::vector<uint8_t> body;
    if (packetLength > 8 &&
        !m_transport.readExactly(packetLength - 8, &body, timeoutMs, error)) {
        return false;
    }

    packet->assign(header.begin(), header.end());
    packet->insert(packet->end(), body.begin(), body.end());
    *command = packetCommand;
    return true;
}

bool SaharaClient::readHelloPacket(std::vector<uint8_t>* packet, int timeoutMs, std::string* error)
{
    if (!packet || timeoutMs <= 0) {
        if (error) *error = "Sahara Hello 读取参数异常";
        return false;
    }

    packet->clear();
    int64_t start = std::chrono::duration_cast<std::chrono::milliseconds>(
        std::chrono::steady_clock::now().time_since_epoch()).count();
    size_t skippedBytes = 0;
    std::string receiveError;

    while (std::chrono::duration_cast<std::chrono::milliseconds>(
               std::chrono::steady_clock::now().time_since_epoch()).count() - start < timeoutMs) {
        int64_t now = std::chrono::duration_cast<std::chrono::milliseconds>(
            std::chrono::steady_clock::now().time_since_epoch()).count();
        const int remaining = static_cast<int>(timeoutMs - (now - start));
        std::vector<uint8_t> header;
        if (!m_transport.peekExactly(8, &header, std::max(1, remaining), &receiveError)) {
            if (error) *error = receiveError;
            return false;
        }

        const uint32_t command = readU32(header, 0);
        const uint32_t length = readU32(header, 4);
        if (command == SaharaHello && length >= 48 && length <= 4096) {
            int64_t now2 = std::chrono::duration_cast<std::chrono::milliseconds>(
                std::chrono::steady_clock::now().time_since_epoch()).count();
            const int packetRemaining = static_cast<int>(timeoutMs - (now2 - start));
            if (packetRemaining > 0 &&
                m_transport.readExactly(length, packet, packetRemaining, &receiveError)) {
                return true;
            }
            if (error) *error = receiveError;
            return false;
        }

        std::vector<uint8_t> discarded;
        if (!m_transport.readExactly(1, &discarded, std::max(1, remaining), &receiveError)) {
            if (error) *error = receiveError;
            return false;
        }
        ++skippedBytes;
        if (skippedBytes >= 64 * 1024) {
            if (error) *error = "Sahara Hello 同步丢弃超过 64 KiB";
            return false;
        }
    }

    if (error) *error = "等待 Sahara Hello 超时（已丢弃 " + std::to_string(skippedBytes) + " 字节）";
    return false;
}

bool SaharaClient::sendHelloResponse(uint32_t mode, std::string* error, uint32_t version,
                                     uint32_t minimumVersion)
{
    std::vector<uint8_t> response;
    response.reserve(48);
    appendU32(response, SaharaHelloResponse);
    appendU32(response, 48);
    appendU32(response, version);
    appendU32(response, minimumVersion);
    appendU32(response, 0);
    appendU32(response, mode);
    for (uint32_t i = 0; i < 6; ++i) {
        appendU32(response, mode == 3 ? i + 1 : 0);
    }
    return m_transport.writeAll(response, 3000, error);
}

bool SaharaClient::executeCommand(uint32_t commandId, std::vector<uint8_t>* data, std::string* error)
{
    if (!data) {
        if (error) *error = "Sahara 执行参数为空";
        return false;
    }

    std::vector<uint8_t> request;
    request.reserve(12);
    appendU32(request, SaharaExecuteRequest);
    appendU32(request, 12);
    appendU32(request, commandId);
    if (!m_transport.writeAll(request, 1500, error)) return false;

    std::vector<uint8_t> response;
    uint32_t responseCommand = 0;
    if (!readPacket(&response, &responseCommand, 1200, error)) return false;
    if (responseCommand != SaharaExecuteResponse || response.size() < 16) {
        if (error) {
            *error = "Sahara EXECUTE 0x" + std::to_string(commandId) + " 收到错误响应：" + std::to_string(responseCommand);
        }
        return false;
    }
    const uint32_t responseId = readU32(response, 8);
    const uint32_t dataLength = readU32(response, 12);
    if (responseId != commandId || dataLength == 0 || dataLength > 1024 * 1024) {
        if (error) {
            *error = "Sahara EXECUTE 0x" + std::to_string(commandId) + " 响应字段异常：" + std::to_string(dataLength);
        }
        return false;
    }

    std::vector<uint8_t> dataRequest;
    dataRequest.reserve(12);
    appendU32(dataRequest, SaharaExecuteData);
    appendU32(dataRequest, 12);
    appendU32(dataRequest, commandId);
    if (!m_transport.writeAll(dataRequest, 1500, error)) return false;
    return m_transport.readExactly(dataLength, data, 1800, error);
}

bool SaharaClient::readDeviceInfo(const std::vector<uint8_t>& hello, DeviceInfo* deviceInfo,
                                  std::vector<uint8_t>* nextHello, std::string* error)
{
    if (!deviceInfo || !nextHello || hello.size() < 48) {
        if (error) *error = "Sahara Hello 设备信息参数异常";
        return false;
    }

    const uint32_t deviceVersion = readU32(hello, 8);
    const uint32_t negotiatedVersion = std::clamp<uint32_t>(deviceVersion, 1, 3);
    deviceInfo->saharaVersion = std::to_string(deviceVersion);
    if (m_log) m_log("Sahara 版本 " + std::to_string(deviceVersion) + "，切换命令模式读取设备信息");
    if (!sendHelloResponse(3, error, negotiatedVersion, negotiatedVersion)) return false;

    std::vector<uint8_t> packet;
    uint32_t command = 0;
    if (!readPacket(&packet, &command, 1800, error) || command != SaharaCommandReady) {
        if (error && command != SaharaCommandReady && !packet.empty()) {
            *error = "Sahara 命令模式等待 CMD_READY，收到：" + std::to_string(command);
        }
        return false;
    }

    const bool version3 = deviceVersion >= 3;
    auto query = [this](uint32_t commandId) {
        std::vector<uint8_t> result;
        std::string commandError;
        if (!executeCommand(commandId, &result, &commandError)) {
            if (m_log) {
                char buf[32]; std::snprintf(buf, sizeof(buf), "0x%x", commandId);
                m_log(std::string("[Sahara][DEBUG] 查询 ") + buf + " 失败：" + commandError);
            }
            result.clear();
        }
        return result;
    };

    const std::vector<uint8_t> serial = query(SerialNumberRead);
    if (serial.size() >= 4) {
        char buf[16]; std::snprintf(buf, sizeof(buf), "%08X", readU32(serial, 0));
        deviceInfo->serial = buf;
    }

    uint32_t oemId = 0;
    if (version3) {
        const std::vector<uint8_t> chip = query(ChipIdV3Read);
        if (chip.size() >= 46) {
            const uint32_t msmId = readU32(chip, 36);
            const uint16_t modelId = static_cast<uint16_t>(chip[42]) |
                                     (static_cast<uint16_t>(chip[43]) << 8);
            char buf[16]; std::snprintf(buf, sizeof(buf), "%08X", msmId);
            deviceInfo->msmId = buf;
            oemId = static_cast<uint16_t>(chip[40]) | (static_cast<uint16_t>(chip[41]) << 8);
            if (oemId == 0) oemId = static_cast<uint16_t>(chip[44]) | (static_cast<uint16_t>(chip[45]) << 8);
            char hwid[64]; std::snprintf(hwid, sizeof(hwid), "%08X%04X%04X", msmId, oemId, modelId);
            deviceInfo->hwid = hwid;
        } else {
            const std::vector<uint8_t> hardware = query(MsmHardwareIdRead);
            if (hardware.size() >= 8) {
                const uint64_t hw = readU64(hardware, 0);
                char hwid[24]; std::snprintf(hwid, sizeof(hwid), "%016llX", (unsigned long long)hw);
                std::string hardwareId = hwid;
                deviceInfo->hwid = hardwareId;
                deviceInfo->msmId = hardwareId.substr(0, 8);
                try {
                    oemId = static_cast<uint32_t>(std::stoul(hardwareId.substr(8, 4), nullptr, 16));
                } catch (...) { oemId = 0; }
            }
        }
    } else {
        const std::vector<uint8_t> hardware = query(MsmHardwareIdRead);
        if (hardware.size() >= 8) {
            const uint64_t hw = readU64(hardware, 0);
            char hwid[24]; std::snprintf(hwid, sizeof(hwid), "%016llX", (unsigned long long)hw);
            std::string hardwareId = hwid;
            deviceInfo->hwid = hardwareId;
            deviceInfo->msmId = hardwareId.substr(0, 8);
            try {
                oemId = static_cast<uint32_t>(std::stoul(hardwareId.substr(8, 4), nullptr, 16));
            } catch (...) { oemId = 0; }
        }
    }

    if (!deviceInfo->msmId.empty()) {
        std::string chip = qualcommChipFromMsmId(deviceInfo->msmId);
        deviceInfo->model = chip.empty() ? deviceInfo->msmId : qualcommChipDisplayName(chip);
    }
    if (oemId != 0) deviceInfo->brand = vendorName(oemId);

    const std::vector<uint8_t> pkHash = query(OemPkHashRead);
    if (pkHash.size() >= 32) {
        deviceInfo->pkHash = hexBytes(pkHash.data(), 32);
    }
    const std::vector<uint8_t> sblVersion = query(SblSoftwareVersionRead);
    if (sblVersion.size() >= 4) {
        char buf[16]; std::snprintf(buf, sizeof(buf), "%08X", readU32(sblVersion, 0));
        deviceInfo->sblVersion = buf;
    }

    std::string switchError;
    if (!sendSwitchMode(version3 ? 3U : 0U, &switchError)) {
        if (error) *error = switchError;
        return false;
    }
    if (readHelloPacket(nextHello, 2500, error)) {
        return true;
    }

    nextHello->clear();
    if (!sendSwitchMode(0, &switchError)) {
        if (error) *error = switchError;
        return false;
    }
    if (readHelloPacket(nextHello, 2500, error)) {
        return true;
    }
    if (error && error->empty()) *error = "Sahara 命令模式切换后未收到新 Hello";
    return false;
}

bool SaharaClient::sendSwitchMode(uint32_t mode, std::string* error)
{
    std::vector<uint8_t> packet;
    packet.reserve(12);
    appendU32(packet, SaharaSwitchMode);
    appendU32(packet, 12);
    appendU32(packet, mode);
    return m_transport.writeAll(packet, 3000, error);
}

bool SaharaClient::sendResetStateMachine(std::string* error)
{
    std::vector<uint8_t> packet;
    packet.reserve(8);
    appendU32(packet, SaharaResetStateMachine);
    appendU32(packet, 8);
    return m_transport.writeAll(packet, 3000, error);
}

bool SaharaClient::waitForHello(std::vector<uint8_t>* packet, std::string* error)
{
    // 主动握手先尝试
    std::string receiveError;
    if (readHelloPacket(packet, 600, &receiveError)) {
        return true;
    }

    for (int attempt = 0; attempt < 3; ++attempt) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            if (error) *error = "操作已取消";
            return false;
        }
        if (m_log) m_log("Sahara 唤醒 " + std::to_string(attempt + 1) + "/3：切换命令模式并重置状态机");

        std::string writeError;
        if (!sendHelloResponse(3, &writeError)) { receiveError = writeError; continue; }
        std::this_thread::sleep_for(std::chrono::milliseconds(40));
        if (!sendSwitchMode(0, &writeError)) { receiveError = writeError; continue; }
        std::this_thread::sleep_for(std::chrono::milliseconds(40));
        const int switchTimeout = attempt == 0 ? 1200 : 2200;
        if (readHelloPacket(packet, switchTimeout, &receiveError)) {
            return true;
        }

        if (!sendResetStateMachine(&writeError)) { receiveError = writeError; continue; }
        std::this_thread::sleep_for(std::chrono::milliseconds(60));
        const int resetTimeout = attempt == 0 ? 1200 : 2500;
        if (readHelloPacket(packet, resetTimeout, &receiveError)) {
            return true;
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(attempt == 0 ? 80 : 180));
    }

    if (error) *error = "Sahara 状态机唤醒后仍未收到 Hello：" + receiveError;
    return false;
}

bool SaharaClient::sendProgrammerRange(std::ifstream& file, uint64_t offset, uint64_t length,
                                       uint64_t* transferred, std::string* error)
{
    file.seekg(0, std::ios::end);
    const std::streamoff total = file.tellg();
    if (total < 0) { if (error) *error = "文件大小读取失败"; return false; }
    if (offset > static_cast<uint64_t>(total) ||
        length > static_cast<uint64_t>(total) - offset) {
        if (error) {
            *error = "设备请求的 Programmer 范围越界：offset=" + std::to_string(offset) +
                     ", length=" + std::to_string(length);
        }
        return false;
    }

    file.seekg(static_cast<std::streamoff>(offset));
    if (!file) { if (error) *error = "定位 Programmer 失败"; return false; }

    uint64_t remaining = length;
    while (remaining > 0) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            if (error) *error = "操作已取消";
            return false;
        }
        const uint64_t request = std::min<uint64_t>(remaining, 1024 * 1024);
        std::vector<uint8_t> block(static_cast<size_t>(request));
        file.read(reinterpret_cast<char*>(block.data()), static_cast<std::streamsize>(request));
        if (!file) { if (error) *error = "读取 Programmer 失败"; return false; }
        if (!m_transport.writeAll(block, 10000, error)) return false;
        remaining -= request;
        *transferred += request;
        if (m_progress) m_progress(std::min(*transferred, static_cast<uint64_t>(total)), static_cast<uint64_t>(total));
    }
    return true;
}

bool SaharaClient::uploadProgrammer(const std::string& filePath, DeviceInfo* deviceInfo,
                                    bool querySaharaIdentity, std::string* error,
                                    uint32_t* endTransferStatus)
{
    if (endTransferStatus) *endTransferStatus = 0;
    std::ifstream programmer(filePath, std::ios::binary);
    if (!programmer) {
        if (error) *error = "打开 Programmer 失败";
        return false;
    }
    programmer.seekg(0, std::ios::end);
    const std::streamoff size = programmer.tellg();
    if (size <= 0) {
        if (error) *error = "Programmer 文件为空";
        return false;
    }

    if (m_log) m_log("等待 Sahara Hello 设备连接…");
    std::vector<uint8_t> packet;
    uint32_t command = SaharaHello;
    if (!waitForHello(&packet, error)) return false;

    std::vector<uint8_t> imageHello = packet;
    if (querySaharaIdentity) {
        std::string infoError;
        if (!readDeviceInfo(packet, deviceInfo, &imageHello, &infoError)) {
            if (m_log) m_log("Sahara 设备信息读取未完整完成，恢复映像传输模式：" + infoError);
            if (!waitForHello(&imageHello, error)) return false;
        }
    } else {
        const uint32_t version = readU32(packet, 8);
        if (deviceInfo) deviceInfo->saharaVersion = std::to_string(version);
        if (m_log) m_log("Sahara 版本 " + std::to_string(version) + "，VIP 模式跳过静态查询，直接上传 Programmer");
    }
    packet = imageHello;

    if (m_log && deviceInfo &&
        (!deviceInfo->serial.empty() || !deviceInfo->hwid.empty())) {
        const std::string version = deviceInfo->saharaVersion.empty() ? "未知" : deviceInfo->saharaVersion;
        const std::string identity = deviceInfo->hwid.empty() ? deviceInfo->serial : deviceInfo->hwid;
        m_log("Sahara 设备信息 · 版本 " + version + " · 身份 " + identity);
    } else if (m_log && deviceInfo && querySaharaIdentity) {
        m_log("Sahara 版本 " + (deviceInfo->saharaVersion.empty() ? std::string("未知") : deviceInfo->saharaVersion) + "，身份查询未返回有效字段");
    }

    if (m_log) {
        char buf[24]; std::snprintf(buf, sizeof(buf), "0x%02X", readU32(packet, 8));
        m_log(std::string("Sahara 版本 ") + buf + " · 发送 Hello Response");
    }
    if (!sendHelloResponse(0, error)) return false;

    uint64_t transferred = 0;
    for (;;) {
        if (!readPacket(&packet, &command, 10000, error)) return false;
        if (command == SaharaReadData) {
            if (packet.size() < 20) {
                if (error) *error = "Sahara READ_DATA 包尺寸异常";
                return false;
            }
            const uint64_t offset = readU32(packet, 12);
            const uint64_t length = readU32(packet, 16);
            if (!sendProgrammerRange(programmer, offset, length, &transferred, error)) return false;
            continue;
        }
        if (command == SaharaReadData64) {
            if (packet.size() < 32) {
                if (error) *error = "Sahara READ_DATA_64 包尺寸异常";
                return false;
            }
            const uint64_t offset = readU64(packet, 16);
            const uint64_t length = readU64(packet, 24);
            if (!sendProgrammerRange(programmer, offset, length, &transferred, error)) return false;
            continue;
        }
        if (command == SaharaEndTransfer) {
            if (packet.size() < 16) {
                if (error) *error = "Sahara END_TRANSFER 包尺寸异常";
                return false;
            }
            const uint32_t status = readU32(packet, 12);
            if (status != 0) {
                if (endTransferStatus) *endTransferStatus = status;
                if (error) {
                    *error = "Programmer 传输失败，Sahara 状态：" + std::to_string(status) + " / " + saharaStatusText(status);
                }
                return false;
            }

            std::vector<uint8_t> done;
            appendU32(done, SaharaDone);
            appendU32(done, 8);
            if (!m_transport.writeAll(done, 3000, error)) return false;

            if (!readPacket(&packet, &command, 5000, error)) return false;
            if (command != SaharaDoneResponse) {
                if (error) *error = "期待 Sahara DONE_RESPONSE 收到 " + std::to_string(command);
                return false;
            }
            const uint64_t total = static_cast<uint64_t>(size);
            if (m_progress) m_progress(total, total);
            if (m_log) m_log("Programmer 传输完成");
            return true;
        }

        if (error) *error = "未处理的 Sahara 命令：" + std::to_string(command);
        return false;
    }
}

bool SaharaClient::finishPendingTransfer(std::string* error)
{
    std::vector<uint8_t> packet;
    uint32_t command = 0;
    if (!readPacket(&packet, &command, 2500, error)) return false;
    if (command != SaharaEndTransfer || packet.size() < 16) {
        if (error) *error = "等待 Sahara END_TRANSFER 收到 " + std::to_string(command);
        return false;
    }
    const uint32_t status = readU32(packet, 12);
    if (status != 0) {
        if (error) *error = "Sahara END_TRANSFER 状态错误：" + std::to_string(status);
        return false;
    }

    std::vector<uint8_t> done;
    appendU32(done, SaharaDone);
    appendU32(done, 8);
    if (!m_transport.writeAll(done, 3000, error)) return false;
    if (!readPacket(&packet, &command, 5000, error)) return false;
    if (command != SaharaDoneResponse) {
        if (error) *error = "等待 Sahara DONE_RESPONSE 收到 " + std::to_string(command);
        return false;
    }
    if (m_log) m_log("待发送 Programmer 完成，Sahara DONE 应答正确");
    return true;
}

} // namespace swt::edl
