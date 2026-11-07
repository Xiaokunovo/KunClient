#pragma once

#include <QByteArray>
#include <QString>
#include <QVector>

namespace swt::edl {

/// 已完成的扇区区间 [start, start+sectors)。
///
/// 备份大分区（userdata / super 动辄数十 GB）遇到断线、拔线、设备休眠时，
/// 原来只能整段重来。断点续传的前提是「知道已经落了哪些字节」——而分区内
/// 的读取进度不一定是连续的（失败可能发生在中途，用户也可能只想续一段），
/// 所以这里用区间集合而不是单一偏移量。
///
/// 🔴 start 一律是**相对分区起点的偏移**，不是绝对 LBA。绝对坐标在不同机器
///    上会随分区布局漂移，写进 sidecar 后跨设备复用就会静默拼错镜像。
struct SectorRange {
    quint64 start = 0;
    quint64 sectors = 0;

    [[nodiscard]] quint64 end() const { return start + sectors; }
    [[nodiscard]] bool valid() const { return sectors > 0 && end() > start; }
    [[nodiscard]] bool contains(quint64 offset) const
    {
        return valid() && offset >= start && offset < end();
    }
};

/// 一份备份任务的续传状态：目标分区几何 + 已完成区间 + 落盘文件。
///
/// 设计约束（都来自真实故障场景）：
///  · 状态必须能在进程崩溃后恢复，所以只依赖磁盘上的 sidecar 文件，不靠内存；
///  · sidecar 里要带分区几何指纹（LUN / 起始扇区 / 扇区数 / 扇区大小），
///    几何一变就必须判定为「不是同一个备份」，否则会拼出错误镜像；
///  · 已完成区间要合并相邻段，避免长时间备份后区间表膨胀到几百条。
class BackupResumeState {
public:
    /// 分区几何指纹：任一项不同都说明目标已变（刷过机 / 换了 LUN），不可续传。
    struct Geometry {
        QString partition;
        quint32 lun = 0;
        quint64 firstLba = 0;
        quint64 sectorCount = 0;
        quint32 sectorSize = 0;

        [[nodiscard]] bool matches(const Geometry& other) const
        {
            return partition == other.partition && lun == other.lun
                && firstLba == other.firstLba && sectorCount == other.sectorCount
                && sectorSize == other.sectorSize;
        }
        [[nodiscard]] bool valid() const
        {
            return !partition.isEmpty() && sectorCount > 0 && sectorSize > 0;
        }
    };

    /// sidecar 路径：备份文件旁边加 .resume 后缀。
    static QString sidecarPath(const QString& imagePath);

    /// 从 sidecar 读取。文件不存在 / 损坏 / 几何不匹配一律返回 false 并清空。
    /// 返回 true 表示可以续传，此时 ranges() 是已验证的已完成区间。
    bool load(const QString& sidecarPath, const Geometry& expected);

    /// 写入 sidecar。调用方应在每个分片落盘后调用（内部用 QSaveFile 保证原子性）。
    bool save(const QString& sidecarPath, QString* error) const;

    /// 删除 sidecar（备份完成或用户放弃续传时）。
    static bool remove(const QString& sidecarPath);

    void reset(const Geometry& geometry);
    /// 标记 [offset, offset+sectors) 已完成。offset 是**相对分区起点**的扇区偏移。
    void markCompleted(quint64 offset, quint64 sectors);
    /// 已完成的扇区总数（区间合并后累加）。
    [[nodiscard]] quint64 completedSectors() const;
    /// 下一个待读位置 —— 返回**相对分区起点**的扇区偏移。
    /// 只有前缀连续完成时才有意义；中间有洞时返回第一个洞。
    [[nodiscard]] quint64 nextPendingOffset() const;
    /// 是否存在「中间有洞」的情况（此时不能简单地从 nextPendingOffset 续到底）。
    [[nodiscard]] bool hasGap() const;
    [[nodiscard]] bool complete() const;

    [[nodiscard]] const Geometry& geometry() const { return m_geometry; }
    [[nodiscard]] const QVector<SectorRange>& ranges() const { return m_ranges; }

private:
    void mergeRanges();

    Geometry m_geometry;
    QVector<SectorRange> m_ranges;
};

} // namespace swt::edl
