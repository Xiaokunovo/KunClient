#pragma once

#include "core/Types.h"
#include "storage/BackupResume.h"

#include <QObject>
#include <QHash>
#include <QPair>
#include <QSet>
#include <QStringList>

#include <atomic>
#include <memory>

namespace swt::edl {

class FirehoseClient;
class SerialTransport;

} // namespace swt::edl

class QFile;
class QIODevice;

namespace swt::edl {

class EdlWorker final : public QObject {
    Q_OBJECT

public:
    explicit EdlWorker(QObject* parent = nullptr);
    ~EdlWorker() override;

    /// 单段采样点规划（纯函数，单测覆盖）：在一个 `segmentSectors` 长的写入段里
    /// 均匀挑最多 perSegment 个起点，每点最多读 maxProbeSectors 扇区且不越过段尾。
    /// 返回 (起始扇区偏移, 扇区数) 列表；segmentSectors==0 或 perSegment<=0 返回空。
    static QVector<QPair<quint64, quint64>> planSegmentProbes(quint64 segmentSectors,
                                                              int perSegment,
                                                              quint64 maxProbeSectors);

public slots:
    void connectDevice(const QString& portName, const QString& programmerPath,
                       StorageType storage, const OplusVipPackage& vipPackage);
    void disconnectDevice();
    void readPartitionTable();
    void readSystemVersionInfo();
    void backupPartition(const PartitionInfo& partition, const QString& outputPath);
    void backupPartitions(const QVector<PartitionInfo>& partitions,
                          const QString& outputDirectory, bool generateXml);
    void flashPartition(const PartitionInfo& partition, const QString& imagePath);
    void flashPartitions(const QVector<PartitionInfo>& partitions,
                         const QStringList& imagePaths, bool allowProtected = false);
    void flashXml(const QStringList& xmlPaths, bool allowProtected = false,
                  bool keepUserData = false);
    void erasePartition(const PartitionInfo& partition);
    void erasePartitions(const QVector<PartitionInfo>& partitions,
                         bool allowProtected = false);
    /// 写 BCB 到 misc 分区后 reset —— bcbCommand 取 "boot-recovery" /
    /// "boot-fastboot"（MainWindow 重启菜单的 Recovery / FastbootD 入口）。
    void rebootWithBcb(const QString& bcbCommand);
    /// 通用恢复出厂：擦除 userdata + metadata（仅这两个，不动其余分区）。
    void factoryReset();
    /// 强开 OEM 解锁：devinfo 分区偏移 0x1F4 的字节 0x00→0x01 后重启到系统。
    /// 2024+ 机型可能因 AR fuse 已烧写而无效（调用方负责事先警示）。
    void enableOemUnlock();
    /// 备份基带相关分区（modem / modemst1 / modemst2 / fsg / fsc / bluetooth，
    /// A/B 槽位全收）到指定目录。
    void backupBasebandPartitions(const QString& outputDirectory);
    /// 逐 LUN getstorageinfo：上报存储类型、产品型号与各 LUN 容量（字库信息）。
    void readStorageInfo();
    /// 整盘擦除指定 LUN（0 扇区起擦到容量末尾，含分区表，分片执行 + 回读校验）。
    void eraseLun(quint32 lun);
    /// 格式化指定 LUN：**保留分区表**（主 GPT 头部 + 备份 GPT），只清掉中间的数据区。
    ///
    /// 与 eraseLun 的差别只在破坏半径：eraseLun 清完设备读不到分区，必须重写 GPT
    /// 或按 XML 绝对扇区刷；formatDisk 清完分区结构还在，直接刷包即可。
    void formatDisk(quint32 lun);

    /// 检查 misc 分区里是否残留 BCB（boot-recovery / boot-fastboot）标记。
    ///
    /// 为什么需要：BCB 是**先写 misc 再发 reboot** 的两步动作。第二步失败
    /// （设备提前断开 / 端口被占）时，misc 里已经留了标记，下一次开机设备会
    /// 直接进 Recovery —— 用户此时完全不知道原因，只会觉得「刷完开不了机」。
    /// 所以连上设备后主动查一次并明确提示，同时提供一键清除。
    void checkResidualBcb();

    /// 清除 misc 里残留的 BCB 标记（只清 BCB 区，不动分区其余内容）。
    void clearResidualBcb();

    /// 采样校验分区：按 PartitionSampler 的计划读少量扇区回比对。
    ///
    /// 🔴 这**不是**完整校验：只能证明「采样点一致」，不能证明整盘正确。
    ///    结果字符串必须带明确的覆盖比例，UI 不许把它显示成「校验通过」。
    /// @param expectedDigest 由调用方提供的期望内容摘要（可选；为空时只做连通性回读）
    void verifyPartitionSampled(const PartitionInfo& partition, int randomProbes);
    /// 把选定的 GPT 文件（gpt_mainN.bin）写入 LUN 起始扇区。
    void writeGptFile(const QString& path, quint32 lun);
    /// 从 LUN 起始扇区读回 GPT 并存为 .bin 文件。
    void readGptFile(const QString& path, quint32 lun);
    void rebootDevice(bool toEdl = false);
    void requestStop();

signals:
    void logMessage(const QString& message);
    /// TMF 风格操作行（2026-10-18）：先打一行「写入 boot（1/12）....」，完成后在
    /// 同一处补 OK / Error 并带上耗时。对应 LogView 的 beginOperation / appendOperation。
    /// 为什么单开信号而不复用 logMessage：LogView 需要一个「开始 → 收尾」的配对
    /// （耗时是它自己按配对算的），纯文本行里塞不进这个状态。
    void logOperationBegin(const QString& body);
    void logOperationEnd(const QString& body, bool ok);
    void stateChanged(swt::edl::SessionState state, const QString& detail);
    void progressChanged(quint64 completed, quint64 total);
    void overallProgressChanged(quint64 completed, quint64 total);
    void deviceInfoChanged(const swt::edl::DeviceInfo& info);
    void partitionsReady(const QVector<swt::edl::PartitionInfo>& partitions);
    /// 扫描完成但设备上没有任何 GPT（空盘 / 分区表被清 / LUN 尚未分区）。
    /// 这不是通信失败：Firehose 会话保持可用，UI 应提示「可直接按 rawprogram
    /// XML 刷写」并允许一键流程继续。reason 是各 LUN 失败原因的汇总。
    void partitionTableUnavailable(const QString& reason);
    void operationFinished(bool success, const QString& message);

private:
    bool ensureReady(const QString& operation);
    void setState(SessionState state, const QString& detail = {});
    void fail(const QString& message, bool closeTransport = true);
    void finish(const QString& message);
    void restoreProgressCallback();
    quint32 sectorSize() const;
    /// 按归一化名（忽略 _a/_b 槽位）找分区；找不到返回 nullptr。
    const PartitionInfo* findPartition(const QStringList& names) const;
    /// 从当前 GPT 分区表里挑出归一化名命中预设名单的分区（A/B 两槽位全收）。
    QVector<PartitionInfo> matchPartitionsByPreset(const QStringList& preset) const;
    /// 解析某 LUN 的总扇区数（NUM_DISK_SECTORS 的分母）。
    /// 优先用读分区表时从 GPT 备份头拿到的值；该 LUN 没有有效 GPT（空设备 /
    /// 分区表损坏 / 还没读过分区表）时向 loader 逐 LUN 问一次 getstorageinfo。
    /// 两条路都拿不到返回 false：需要 NUM_DISK_SECTORS 的动态表达式必须中止；
    /// 绝对起始扇区可由调用方跳过容量校验继续写入（不允许把 0 当容量）。
    bool resolveLunCapacity(quint32 lun, quint64* sectors);
    /// 刷机末尾启动激活前的「安全模式回读 GPT」：只读各 LUN 主 GPT 到内存并解析，
    /// 不发信号、不改状态机、不写缓存（与刷机前缓存严格隔离）。
    bool readGptForActivation(QVector<PartitionInfo>* output) const;
    /// 读分区表期间给「GPT 读不出来的 LUN」补一次容量探测（只在还没有 GPT
    /// 容量时发问，成功才记日志，失败静默 —— 刷写时会给出明确错误）。
    void harvestLunCapacity(quint32 lun);
    /// 擦除前校验 GPT 给出的 [firstLba, firstLba+sectorCount) 是否落在该 LUN 的
    /// 真实容量内。GPT 主/备不一致或被截断时 lastLba 可能指向别的分区甚至越界，
    /// 而 loader 对越界 erase 仍可能回 ACK —— 擦错范围在日志里看不出来，所以这里
    /// fail-closed：容量拿不到或范围越界一律拒绝执行。
    bool validateEraseRange(const PartitionInfo& partition, QString* error);
    /// 批量版：一次性校验完再动手（擦到一半发现越界会留下半成品状态）。
    bool validateEraseRanges(const QVector<PartitionInfo>& partitions, QString* error);
    /// 擦除循环本体（进度 + 逐分区 + 假擦除判定 + 汇总）。入参已校验过范围。
    void runErasePartitions(const QVector<PartitionInfo>& partitions);
    /// 回读循环本体（进度 + 逐分区落盘 + 可选 XML 生成）。
    void runBackupPartitions(const QVector<PartitionInfo>& partitions,
                             const QString& outputDirectory, bool generateXml);
    /// flashXml 写完后的内部自动校验（off/sample/full）。只读不改状态机，
    /// 结果以文本返回并由调用方写入日志/完成消息（计入历史）。
    /// 刷写过程中记录下来的「设备扇区 ← 源镜像偏移」映射。
    struct WrittenSegment {
        quint32 lun = 0;
        quint64 startSector = 0;   ///< 设备绝对扇区
        quint64 byteCount = 0;
        quint32 sectorSize = 0;
        /// 源镜像路径；空 = 该段没有可比对的内容（FILL图案 / 运行时生成），跳过比对。
        QString sourcePath;
        quint64 fileOffset = 0;
        QString label;
    };
    void recordWrittenSegment(quint32 lun, quint64 startSector, quint64 byteCount,
                              quint32 sectorSize, const QString& sourcePath,
                              quint64 fileOffset, const QString& label);
    /// 刷后自动校验入口：按 edlPostFlashVerify 决定强度；有源镜像映射时走内容
    /// 比对，没有时才退化为「仅验证可读性」。返回给人看的结论文本。
    QString runPostFlashVerify(bool full);
    /// 内容比对实现（被 runPostFlashVerify 调用）：按记录的映射抽样回读，
    /// 与源镜像同偏移字节逐字节比对；只读、不改状态机。
    QString runPostFlashContentVerify(bool full);
    /// 通信类错误判定（超时/失步）：出现即中止回读，不再继续错帧。
    static bool isCommunicationError(const QString& text);
    /// 按区间分片回读单个分区，每片落盘后更新续传记录。
    /// 中断时半成品文件与 sidecar 都保留，下次调用从断点继续。
    bool readPartitionWithResume(QFile& output, BackupResumeState& resume,
                                 const PartitionInfo& partition, quint64 alreadyBytes,
                                 quint64* writtenSectors, QString* error);
    /// 重启类命令成功后统一收尾：拆 Firehose 会话、清设备态、置 Disconnected。
    void closeSessionAfterReboot(const QString& destination, bool acknowledged);
    bool programFileRange(QFile& input, quint64 fileOffset, quint64 byteCount,
                          quint64 targetStartSector, quint32 lun, quint32 xmlSectorSize,
                          const QString& label, const QString& filename,
                          quint64* completed, quint64 total, QString* error);
    bool programDeviceRange(QIODevice& input, quint64 byteCount,
                            quint64 targetStartSector, quint32 lun,
                            quint32 xmlSectorSize, const QString& label,
                            const QString& filename, quint64* completed,
                            quint64 total, QString* error);
    bool programFillRange(quint32 fillValue, quint64 byteCount,
                          quint64 targetStartSector, quint32 lun, quint32 xmlSectorSize,
                          const QString& label, const QString& filename,
                          quint64* completed, quint64 total, QString* error);

    std::atomic_bool m_cancelled{false};
    bool m_busy = false;
    StorageType m_storage = StorageType::Ufs;
    DeviceInfo m_deviceInfo;
    std::unique_ptr<SerialTransport> m_transport;
    std::unique_ptr<FirehoseClient> m_firehose;
    QHash<quint32, quint64> m_lunSectorCounts;
    /// 已经问过且拿不到容量的 LUN：避免空盘上每个 XML 条目都重发一次
    /// getstorageinfo（每次失败要等两轮 20s 超时）。重新读分区表 / 重连 /
    /// 显式读取存储信息时清空，给设备恢复的机会。
    QSet<quint32> m_lunCapacityUnavailable;
    QVector<PartitionInfo> m_currentPartitions;
    QVector<WrittenSegment> m_writtenSegments;
};

} // namespace swt::edl
