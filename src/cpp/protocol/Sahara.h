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

/// Sahara READ_DATA 请求流保护。
///
/// 异常/恶意的 BootROM 可以反复请求同一个 offset（例如永远 offset=0），让主机
/// 无限往串口写数据。这里只在「请求没有前进」时计一次异常：
///   · 同一 offset 连续重复 3 次 → 拒绝（正常设备偶发重发一次不算）；
///   · offset 倒退累计 3 次 → 拒绝（设备重启传输时允许少量回退）。
/// 只要 offset 正常前进，计数清零。
class SaharaTransferGuard final {
public:
    /// 记录一次设备请求的 [offset, length)。返回 false 表示应中止传输。
    bool accept(quint64 offset, quint64 length);

    /// 传输总超时：120s 基线 + 每 MiB 额外 2s（大 Programmer / 慢链路留余量）。
    static int totalTimeoutMs(quint64 bytes);
    /// 允许的异常请求次数上限（超过即判死）。
    static constexpr int kAnomalyLimit = 3;

private:
    quint64 m_maxOffset = 0;
    quint64 m_lastOffset = 0;
    bool m_hasOffset = false;
    int m_sameOffsetRepeats = 0;
    int m_backwardCount = 0;
};

class SaharaClient final {
public:
    SaharaClient(SerialTransport& transport, std::atomic_bool& cancelled,
                 LogCallback log, ProgressCallback progress);

    bool uploadProgrammer(const QString& filePath, DeviceInfo* deviceInfo,
                          bool querySaharaIdentity, QString* error,
                          quint32* endTransferStatus = nullptr);

    /// 多镜像 Programmer 上传（Y700 五代/无极的 8 镜像 Sahara 引导）。
    /// 设备按顺序请求 image_id/offset/length，按映射表逐个回发；
    /// programmerImageId 传完即视为引导结束（与 QSaharaServer 行为一致）。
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
    bool sendFileRange(QFile& file, quint64 offset, quint64 length,
                       quint64* sessionTransferred, quint64 sessionTotal,
                       QString* error);
    SerialTransport& m_transport;
    std::atomic_bool& m_cancelled;
    LogCallback m_log;
    ProgressCallback m_progress;
};

} // namespace swt::edl
