#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MtkWorker — MTK 会话的**专用线程宿主**
//
//  为什么需要它（2026-10-13 架构结论）：
//   · QSerialPort 有线程亲和性 → 会话不能跨 QThreadPool 线程复用；
//   · 但 DA 引导（SEND_DA/JUMP_DA/BOOT_TO，几分钟量级）**绝不能每分区重做一次**。
//  两者一起逼出唯一正解：**一个长驻工作线程持有一个已引导的会话**，
//  UI 只往它投递作业（queued slot），取消走原子标志。
//
//  线程契约：
//   · 本对象 moveToThread(专用 QThread)；所有 slot 都在该线程执行；
//   · requestCancel() 是唯一允许从别的线程直接调的方法（原子标志）；
//   · 会话在 worker 线程创建、使用、销毁（closeSession 必须在同线程调）。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/mtk/MtkTypes.h"

#include <QAtomicInt>
#include <QByteArray>
#include <QMetaType>
#include <QObject>
#include <QString>
#include <QVector>

#include <cstdint>

namespace kc::mtk {

class MtkDeviceSession;

/// 一个刷写 / 读回作业（一个分区）。
struct MtkJob {
    int row = -1;             // 表格行号（回填状态用；-1 = 无 UI 上下文）
    QString name;             // 分区名
    QString filePath;         // 写：源镜像；读：目标文件（由页面算好）
    quint64 addr = 0;         // 存储偏移（scatter 的 physical_start_addr）
    quint64 size = 0;         // 写：分区容量（须容纳 512 补齐）；读/擦除：操作字节数
    QString region;           // EMMC_USER / EMMC_BOOT_1 / UFS_LU0 …
    StorageType storage = StorageType::None;
};

class MtkWorker : public QObject {
    Q_OBJECT

public:
    explicit MtkWorker(QObject* parent = nullptr);
    ~MtkWorker() override;

    /// 线程安全：UI 线程直接调，worker 在长循环里轮询。
    void requestCancel() { m_cancel.storeRelease(1); }

public slots:
    /// 打开 BROM 口 → 握手 → 读 HW code → 引导 DA（daPath 为空则只连不引导）。
    void openAndBoot(const QString& comPort, const QString& daPath, const QString& preloaderPath);

    /// 引导 DA（若尚未引导）—— 供「连接」与「下载」之间的显式步骤。
    void bootDa(const QString& daPath, const QString& preloaderPath);

    /// 实验开关：走 XML（文本）DA 而不是 XFlash（二进制 DA）引导。
    /// 整条 XML DA 路径没有真机验证过，默认关闭；失败后设备必须重新拔插回 BROM。
    /// 通过 QueuedConnection 注入 worker 队列，同队列 FIFO 保证在引导动作之前生效。
    void setExperimentalXmlDa(bool enabled);

    void writeJobs(const QVector<kc::mtk::MtkJob>& jobs);
    void readJobs(const QVector<kc::mtk::MtkJob>& jobs);

    /// 擦除（DA FORMAT）。整分区擦除时 addr/size 取 scatter 里的起始地址与大小；
    /// 与写入一样走 DA 高速通道，**不可回滚** —— 调用方必须先让用户确认。
    void formatJobs(const QVector<kc::mtk::MtkJob>& jobs);

    /// 释放会话（必须在 worker 线程执行）。
    void closeSession();

    /// 读设备分区表：从 LBA0 起读 1 MiB，交给 UI 用 GptParser 解析。
    /// 与 writeJobs 同一条 DA 通道；失败会按会话可用性决定是否释放会话。
    /// storageType 是 static_cast<quint32>(StorageType)：
    ///   · 0（None）= 未知 → `resolveReadStorage()`：先 probeStorageType() 被动探测，
    ///     探测不出再 detectStorageByRead() 试读反证（先 UFS LBA0、被拒换 eMMC），
    ///     都失败才明确报错要求用户手选 —— 仍然绝不静默猜 eMMC；
    ///   · 其余值权威 —— 来自 UI 的「存储」下拉框，探测都不会覆盖它。
    ///
    /// 2.3.1 之前这里写着「试读反证结构上走不通（第一枪打空会话即死）」——那是
    /// readToDevice() 无差别毒化会话的时代。现在 DA 干净拒绝（status≠0 但通道完好）
    /// 不再毒化会话，试读第二枪打得出去，见 MtkXflash.cpp 的 resolveReadStorage()。
    void readGpt(quint32 lun, quint32 sectorSize, quint32 storageType);

    /// DA SHUTDOWN：让设备重启回系统（不经过 BROM 复位）。
    void shutdownDevice();

signals:
    void logLine(const QString& level, const QString& message);
    void progressChanged(qint64 done, qint64 total);
    void rowStatus(int row, const QString& text);
    void connectionResult(bool ok, uint16_t hwCode, const QString& comPort, const QString& message);
    void daResult(bool ok, const QString& message);
    void jobsFinished(bool ok, const QString& message);

    /// 每次 readGpt 调用**恰好**发一次（成功一次、失败一次，不会一个调用发多次）。
    void gptRead(bool ok, quint32 lun, quint32 sectorSize,
                 const QByteArray& data, const QString& message);

private:
    bool cancelled() const { return m_cancel.loadAcquire() != 0; }
    void resetCancel() { m_cancel.storeRelease(0); }

    /// 确保会话 + DA 已就绪（否则按已记住的路径引导一次）。
    bool ensureReady(QString* error);
    void releaseFailedSession();

    /// 两条 DA 引导路径的唯一分叉点：m_experimentalXmlDa 为真时走
    /// MtkDeviceSession::bootDaXml()（文本 DA，实验性、未真机验证），
    /// 否则走 bootDa()（XFlash 二进制 DA）。
    bool bootDaInternal(QString* error);

    MtkDeviceSession* m_session = nullptr;
    QString m_comPort;
    QString m_daPath;
    QString m_preloaderPath;
    bool m_daReady = false;
    bool m_experimentalXmlDa = false;
    QAtomicInt m_cancel{0};
};

} // namespace kc::mtk

Q_DECLARE_METATYPE(kc::mtk::MtkJob)
Q_DECLARE_METATYPE(QVector<kc::mtk::MtkJob>)
