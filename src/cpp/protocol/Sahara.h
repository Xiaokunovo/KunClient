#pragma once

#include "core/Types.h"

#include <QByteArray>
#include <QString>
#include <QVector>

#include <atomic>
#include <utility>

class QFile;

namespace swt::edl {

class SerialTransport;

class SaharaClient final {
public:
    SaharaClient(SerialTransport& transport, std::atomic_bool& cancelled,
                 LogCallback log, ProgressCallback progress);

    bool uploadProgrammer(const QString& filePath, DeviceInfo* deviceInfo,
                          bool querySaharaIdentity, QString* error,
                          quint32* endTransferStatus = nullptr);

    /// 多镜像 Programmer 上传（Qualcomm「签名固件」Sahara 模式，8 Elite/kaanapali 等）。
    ///
    /// 设备在 image-transfer 模式下会按顺序发 READ_DATA / READ_DATA_64 请求，
    /// 包里带 image_id；这里按映射表取对应文件、按请求的 offset/length 回发。
    /// image_id 13（DeviceProgrammer）传完即视为引导结束（与 QSaharaServer 行为
    /// 一致：目标请求 Programmer 后主机会停下，随后设备自己进入 Firehose），
    /// 若设备仍发来 END_TRANSFER 则照常回 DONE/DONE_RESPONSE。
    ///
    /// @param images     image_id → 绝对路径（例如 gen5 的 8 镜像：
    ///                   36/37/21/60/59/61/13/38；四代是单条 {13: loader.melf}）
    /// @param programmerImageId 视为"最后一个引导镜像"的 image_id（默认 13）
    bool uploadFirmwareImages(const QVector<QPair<quint32, QString>>& images,
                              DeviceInfo* deviceInfo, bool querySaharaIdentity,
                              QString* error, quint32 programmerImageId = 13);

    bool finishPendingTransfer(QString* error);

private:
    bool readPacket(QByteArray* packet, quint32* command, int timeoutMs, QString* error);
    bool readHelloPacket(QByteArray* packet, int timeoutMs, QString* error);
    bool waitForHello(QByteArray* packet, QString* error);
    bool sendHelloResponse(quint32 mode, QString* error, quint32 version = 2,
                           quint32 minimumVersion = 1);
    bool sendSwitchMode(quint32 mode, QString* error);
    bool sendResetStateMachine(QString* error);
    bool executeCommand(quint32 commandId, QByteArray* data, QString* error);
    bool readDeviceInfo(const QByteArray& hello, DeviceInfo* deviceInfo,
                        QByteArray* nextHello, QString* error);
    bool sendProgrammerRange(QFile& file, quint64 offset, quint64 length,
                             quint64* transferred, QString* error);
    /// 同 sendProgrammerRange，但进度按「全部镜像总字节」上报。
    bool sendFileRange(QFile& file, quint64 offset, quint64 length,
                       quint64* sessionTransferred, quint64 sessionTotal, QString* error);
    /// 与设备完成一次 hello/模式切换（命令态查询身份或直接进入 image transfer）。
    bool enterImageTransferMode(QByteArray* hello, DeviceInfo* deviceInfo,
                                bool querySaharaIdentity, QString* error);

    SerialTransport& m_transport;
    std::atomic_bool& m_cancelled;
    LogCallback m_log;
    ProgressCallback m_progress;
};

} // namespace swt::edl
