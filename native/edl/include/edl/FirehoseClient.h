// swt::edl 可移植版 FirehoseClient（Qt-free）
#pragma once

#include "types.h"
#include "qtcompat.h"
#include "compatfs.h"
#include "xmlreader.h"

#include <atomic>
#include <string>
#include <vector>
#include <unordered_map>

namespace swt::edl {

struct FirehoseResponse {
    bool ack = false;
    bool nak = false;
    bool rawMode = false;
    uint64_t negotiatedPayload = 0;
    QStringList messages;
    QString xml;
};

class SerialTransport;

class FirehoseClient final {
public:
    FirehoseClient(SerialTransport& transport, std::atomic_bool& cancelled,
                   LogCallback log, ProgressCallback progress);

    bool configure(StorageType storage, std::string* error);
    bool initializeOplusVip(const QString& digestPath, const QString& signaturePath,
                            StorageType storage, std::string* error);
    void resumeOplusVip(const QString& digestPath);
    void configureMaxPayload(uint64_t bytes);
    bool ping(std::string* error, int timeoutMs = 5000);
    bool getStorageInfo(uint32_t lun, std::string* error);
    bool readToDevice(QIODevice& output, uint64_t startSector, uint64_t sectorCount,
                      uint32_t lun, uint32_t sectorSize, std::string* error,
                      const QString& label = {},
                      const QString& filename = {});
    bool readToByteArray(QByteArray* output, uint64_t startSector, uint64_t sectorCount,
                         uint32_t lun, uint32_t sectorSize, std::string* error,
                         const QString& label = {},
                         const QString& filename = {});
    bool program(QIODevice& input, uint64_t inputSize, uint64_t startSector,
                 uint64_t maximumSectors, uint32_t lun, uint32_t sectorSize,
                 std::string* error, const QString& label = {},
                 const QString& filename = {});
    bool erase(uint64_t startSector, uint64_t sectorCount, uint32_t lun,
               uint32_t sectorSize, std::string* error,
               const QString& label = {},
               const QString& filename = {});
    bool patch(uint32_t sectorSize, uint64_t byteOffset, uint32_t lun,
               uint64_t sizeInBytes, const QString& startSector,
               const QString& value, std::string* error);
    bool setBootableStorageDrive(uint32_t value, std::string* error);
    bool reboot(bool toEdl, std::string* error);

    void setProgressCallback(ProgressCallback progress) { m_progress = std::move(progress); }
    void enrichDeviceInfo(DeviceInfo* info) const;

    [[nodiscard]] uint64_t maximumPayload() const { return m_maximumPayload; }

private:
    void logQ(const QString& msg) const { if (logInfo) logInfo(msg.toStdString()); }
    bool transact(const QString& xml, FirehoseResponse* response, int timeoutMs, std::string* error);
    bool receiveResponse(FirehoseResponse* response, int timeoutMs, std::string* error);
    bool waitForVipPartitionRequest(uint64_t* requestedCapacity, int timeoutMs, std::string* error);
    bool receiveVipPartitionResult(FirehoseResponse* response, int timeoutMs, std::string* error);
    static FirehoseResponse parseResponse(const QByteArray& frame);
    bool checkAck(const FirehoseResponse& response, const QString& operation, std::string* error) const;
    bool sendVipFile(const QString& path, const QString& label, std::string* error);
    bool sendInitialVipPartition(const QString& path, std::string* error);
    void observeMessages(const QStringList& messages);

    SerialTransport& m_transport;
    std::atomic_bool& m_cancelled;
    LogCallback logInfo;
    ProgressCallback m_progress;
    uint64_t m_maximumPayload = 1024 * 1024;
    bool m_oplusVip = false;
    std::unordered_map<std::string, std::string> m_vipSignedFilenames;
    QString m_detectedSerial;
    QString m_detectedChipId;
    QString m_detectedModel;
    QString m_detectedStorageType;
    QString m_detectedStorageProduct;
    uint64_t m_detectedStorageBytes = 0;
};

} // namespace swt::edl
