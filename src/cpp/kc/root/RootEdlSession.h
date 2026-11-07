#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::RootEdlSession —— Root 流程专用的 9008/EDL 会话
//
//  为什么不用 ui 页那套 EdlWorker：Root 流程是一条**固定顺序的长事务**
//  （连接 → 读 GPT → 读若干分区 → 本地生成 → 写并逐项回读 → 改 GPT/切槽 →
//  重启），而且只服务一个机型族；用 QObject 信号驱动的通用 worker 反而要把
//  顺序打散。这里直接持有 SerialTransport / SaharaClient / FirehoseClient，
//  同步调用（由 RootWorker 在独立线程里跑）。
//
//  与原工具 Y700Remote 的差异（有意为之）：
//    · 不调用外部 fh_loader.exe / QSaharaServer.exe，改用本项目已有的
//      Sahara/Firehose 协议栈；
//    · 「写 + 完整回读」用本类的 writePartitionVerified()：写完扇区后整分区
//      回读，SHA256 必须与待写数据（含尾部补零）一致；
//    · 五代/无极的 8 镜像引导走 Sahara 多镜像模式（image_id 由设备请求）。
// ─────────────────────────────────────────────────────────────────────────────

#include "core/Types.h"

#include <QByteArray>
#include <QHash>
#include <QPair>
#include <QString>
#include <QVector>

#include <atomic>
#include <memory>

namespace swt::edl {
class FirehoseClient;
class SerialTransport;
} // namespace swt::edl

namespace kc::root {

class RootEdlSession {
public:
    struct Config {
        QString portName;   ///< "COM3"
        /// Sahara 镜像映射（image_id → 绝对路径）。
        /// 四代：[{13, <res>/loader.melf}]；五代/无极：由 qsahara_device_programmer.xml
        /// 解析出的 8 条（36/37/21/60/59/61/13/38）。
        QVector<QPair<quint32, QString>> saharaImages;
        swt::edl::StorageType storage = swt::edl::StorageType::Ufs;
    };

    RootEdlSession(std::atomic_bool& cancelled, swt::edl::LogCallback log,
                   swt::edl::ProgressCallback progress);
    ~RootEdlSession();

    RootEdlSession(const RootEdlSession&) = delete;
    RootEdlSession& operator=(const RootEdlSession&) = delete;

    /// 打开端口 →（必要时）Sahara 多镜像引导 → Firehose ping/configure →
    /// getstorageinfo。成功后 isConnected() 为 true。
    bool connect(const Config& config, swt::edl::DeviceInfo* info, QString* error);

    /// 逐 LUN 读 GPT（LUN 0..5），合并成一份分区表。可重复调用。
    bool readGpt(QVector<swt::edl::PartitionInfo>* partitions, QString* error);
    [[nodiscard]] const QVector<swt::edl::PartitionInfo>& gpt() const { return m_partitions; }
    /// 精确名字查找（区分 _a/_b；找不到返回 nullptr）。
    [[nodiscard]] const swt::edl::PartitionInfo* findPartition(const QString& name) const;

    /// 整分区读（按 GPT 的 firstLba/sectorCount）。
    bool readPartition(const QString& name, QByteArray* out, QString* error);
    bool readPartition(const swt::edl::PartitionInfo& partition, QByteArray* out, QString* error);

    /// 任意区域读（扇区）。
    bool readRegion(quint64 startSector, quint64 sectorCount, quint32 lun,
                    QByteArray* out, QString* error);

    /// 整分区写 + **完整回读 SHA256** 校验：
    ///   · data 允许短于分区（尾部按 0x00 补齐后再比较）；
    ///   · data 不允许超过分区容量；
    ///   · 写后回读整个分区，SHA256(padded data) 必须等于 SHA256(readback)。
    bool writePartitionVerified(const swt::edl::PartitionInfo& partition,
                                const QByteArray& data, QString* error,
                                const QString& label = QString());

    /// 任意区域写 + 回读校验（扇区对齐；data 尾部补零到扇区边界）。
    bool writeRegionVerified(quint64 startSector, const QByteArray& data, quint32 lun,
                             QString* error, const QString& label = QString());

    /// 设置活动启动槽（1=A，2=B；Firehose setBootableStorageDrive）。
    bool setActiveSlot(int oneBasedSlot, QString* error);

    /// 请求重启到 Android（Firehose reboot，不等待重启完成）。
    bool rebootToSystem(QString* error);

    /// 主动断开（不发重启）。
    void close();
    [[nodiscard]] bool isConnected() const;
    [[nodiscard]] quint32 sectorSize() const;

    [[nodiscard]] const swt::edl::DeviceInfo& deviceInfo() const { return m_deviceInfo; }

private:
    bool uploadSaharaImages(QString* error);
    bool startFirehose(QString* error);
    bool readLunGpt(quint32 lun, QVector<swt::edl::PartitionInfo>* out, QString* error);
    bool padToPartition(const swt::edl::PartitionInfo& partition, const QByteArray& data,
                        QByteArray* padded, QString* error) const;

    std::atomic_bool& m_cancelled;
    swt::edl::LogCallback m_log;
    swt::edl::ProgressCallback m_progress;
    std::unique_ptr<swt::edl::SerialTransport> m_transport;
    std::unique_ptr<swt::edl::FirehoseClient> m_firehose;
    swt::edl::DeviceInfo m_deviceInfo;
    QVector<swt::edl::PartitionInfo> m_partitions;
    QHash<quint32, quint64> m_lunSectors;
    swt::edl::StorageType m_storage = swt::edl::StorageType::Ufs;
};

} // namespace kc::root
