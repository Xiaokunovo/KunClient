// swt::edl 可移植版 SaharaClient（Qt-free）
#pragma once

#include "types.h"

#include <atomic>
#include <fstream>
#include <string>
#include <vector>

namespace swt::edl {

class SerialTransport;

class SaharaClient final {
public:
    SaharaClient(SerialTransport& transport, std::atomic_bool& cancelled,
                 LogCallback log, ProgressCallback progress);

    bool uploadProgrammer(const std::string& filePath, DeviceInfo* deviceInfo,
                          bool querySaharaIdentity, std::string* error,
                          uint32_t* endTransferStatus = nullptr);
    bool finishPendingTransfer(std::string* error);

private:
    bool readPacket(std::vector<uint8_t>* packet, uint32_t* command, int timeoutMs, std::string* error);
    bool readHelloPacket(std::vector<uint8_t>* packet, int timeoutMs, std::string* error);
    bool waitForHello(std::vector<uint8_t>* packet, std::string* error);
    bool sendHelloResponse(uint32_t mode, std::string* error, uint32_t version = 2,
                           uint32_t minimumVersion = 1);
    bool sendSwitchMode(uint32_t mode, std::string* error);
    bool sendResetStateMachine(std::string* error);
    bool executeCommand(uint32_t commandId, std::vector<uint8_t>* data, std::string* error);
    bool readDeviceInfo(const std::vector<uint8_t>& hello, DeviceInfo* deviceInfo,
                        std::vector<uint8_t>* nextHello, std::string* error);
    bool sendProgrammerRange(std::ifstream& file, uint64_t offset, uint64_t length,
                             uint64_t* transferred, std::string* error);

    SerialTransport& m_transport;
    std::atomic_bool& m_cancelled;
    LogCallback m_log;
    ProgressCallback m_progress;
};

} // namespace swt::edl
