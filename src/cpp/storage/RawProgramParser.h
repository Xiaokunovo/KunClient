#pragma once

#include <QString>
#include <QStringList>
#include <QVector>

namespace swt::edl {

struct RawProgramEntry {
    QString xmlPath;
    QString filename;
    QString sourcePath;
    QString label;
    QString startSectorExpression;
    quint32 lun = 0;
    quint32 sectorSize = 0;
    quint64 startSector = 0;
    quint64 sectorCount = 0;
    quint64 fileSectorOffset = 0;
    qint64 sourceSizeAtPreflight = -1; // Worker 预检快照；不允许执行时静默少写
    bool sparse = false;
    bool startSectorResolved = true;
    bool dynamicSuper = false;
};

struct RawProgramPlan {
    QStringList xmlPaths;
    QVector<RawProgramEntry> entries;
    /// rawprogram 里 `filename` 为空、只声明了 LUN / start_sector / 扇区数的条目。
    ///
    /// 这类条目的语义是「**擦除**这一段」，不是「往这里写镜像」（高通标准包里
    /// cdt / persist / misc / modemst1 等就长这样）。它们**不能**进 `entries`：
    /// 刷写路径（inspect / flashXml / dry-run / 计划规模统计）全都把 entries 当作
    /// 「有源镜像要写」的清单逐条消耗，混进去会被当成"镜像缺失"或写零填充。
    ///
    /// 2026-11-14 之前这些条目**直接被丢弃**，只在 warnings 里留一句
    /// 「跳过 N 个擦除条目」并让用户「去分区表勾选」—— 而刷空盘时设备上根本
    /// 没有分区表可勾，用户于是找不到这些分区（实机反馈「有分区无法选择」）。
    QVector<RawProgramEntry> eraseOnlyEntries;
    QStringList warnings;
    quint64 totalSourceBytes = 0;
    int superEntryCount = 0;
    int dynamicSuperCount = 0;

    [[nodiscard]] bool hasSplitSuper() const
    {
        return superEntryCount > 1 || dynamicSuperCount > 0;
    }
};

class RawProgramParser final {
public:
    static bool parse(const QStringList& xmlPaths, RawProgramPlan* plan, QString* error);
    // 仅检查源包；动态起点与真实 LUN 容量必须连接设备后另行确认。
    /// 从刷机包目录自动发现 rawprogram XML（「自动选择」按钮用）。
    ///
    /// 查找顺序：目录本身 → 一级子目录（`IMAGES` / `images` 优先，其余按名字序）。
    /// 命中即返回该目录下的全部 `rawprogram*.xml`（标准与非标准**都返回**，由调用方
    /// 决定要不要混选），并按文件名排序。找不到时返回空并写 `error`。
    static QStringList discover(const QString& directory, QString* usedDirectory, QString* error);

    static bool inspect(const RawProgramPlan& plan, quint32 expectedSectorSize,
                        QStringList* details, QString* error);
};

} // namespace swt::edl
