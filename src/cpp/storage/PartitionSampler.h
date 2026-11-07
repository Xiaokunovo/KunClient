#pragma once

#include <QByteArray>
#include <QString>
#include <QVector>

namespace swt::edl {

/// 采样校验计划：挑哪些扇区去比对，以及为什么这样挑。
///
/// 背景：刷写完成后做整盘回读校验，代价是**再读一遍全部分区**。对 userdata /
/// super 这类几十 GB 的分区，用户等到的是「刷完了再等二十分钟」。而绝大多数
/// 写入错误不是随机散布的，而是集中在特定位置：
///   · 分区首部（GPT 头 / 文件系统超级块 / 稀疏镜像的第一段）；
///   · 分区尾部（尾块常是镜像补齐区，越界写错的经典位置）；
///   · 分片边界（按 payload 切片写入时，每片的衔接处最容易错位）。
/// 采样校验用几秒给出「像不像写对了」，代价是**不能证明整盘正确**。
/// 因此结果必须区分「全部命中」与「完整校验通过」，调用方不许混淆。
class PartitionSampler {
public:
    /// 单个采样点。
    struct Probe {
        /// 相对分区起点的扇区偏移。
        quint64 offset = 0;
        /// 采样扇区数（连续）。
        quint64 sectors = 1;
        /// 为什么选这个点（写进日志，让用户知道校验覆盖了什么）。
        QString reason;
    };

    /// 构造采样计划。
    /// @param sectorCount     分区总扇区数
    /// @param sliceSectors    刷写时的分片长度（用于在片边界取样）
    /// @param randomProbes    额外随机采样点数量（0 = 只取首尾与边界）
    /// @param seed            随机种子（测试用固定种子，保证可复现）
    static QVector<Probe> plan(quint64 sectorCount, quint64 sliceSectors,
                               int randomProbes = 3, quint32 seed = 0);

    /// 把采样计划压成实际要读的扇区区间（相邻/重叠的合并，减少 Firehose 往返）。
    /// 返回的每段都是相对分区起点的偏移。
    static QVector<Probe> coalesce(const QVector<Probe>& probes, quint64 sectorCount);

    /// 采样点覆盖的扇区总数（用于报告「本次校验覆盖了多少比例」）。
    static quint64 coveredSectors(const QVector<Probe>& probes);
};

} // namespace swt::edl
