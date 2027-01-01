#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MtkSuperUnpacker — 内置 lpunpack（Android dynamic partitions）
//
//  不依赖外部 lpunpack.exe：直接解析 super.img 的 LP geometry / metadata，
//  把每个逻辑分区按 extent 还原成 <name>.img。支持：
//   · 512 / 4096 扇区、metadata slot 0..N（主 + 备份元数据）；
//   · LP metadata v1.0（128 字节头）与 v1.2（256 字节头）；
//   · linear / zero extent；
//   · sparse super（先展开到临时 raw，再解包）。
//
//  格式口径与 AOSP system/core/fs_mgr/liblp 一致：
//   [0x0000,0x1000) 保留区；geometry 在 0x1000（备份在 0x2000）；
//   primary metadata 在 0x3000 + slot * max_size；
//   backup metadata 在 0x3000 + max_size * slot_count + slot * max_size。
// ─────────────────────────────────────────────────────────────────────────────

#include <QString>
#include <QStringList>
#include <QVector>

#include <functional>

namespace kc::mtk {

struct LpPartitionInfo {
    QString name;
    quint64 sizeBytes = 0;
    quint32 attributes = 0;
    quint32 groupIndex = 0;
    QString group;
    quint32 extentCount = 0;
};

struct LpMetadataInfo {
    quint32 logicalBlockSize = 4096;
    quint32 metadataMaxSize = 0;
    quint32 metadataSlotCount = 0;
    quint32 metadataMajor = 0;
    quint32 metadataMinor = 0;
    QStringList groups;
    QVector<LpPartitionInfo> partitions;
};

class MtkSuperUnpacker final {
public:
    using ProgressFn = std::function<void(qint64 done, qint64 total, const QString& current)>;
    using CancelFn = std::function<bool()>;

    static bool isSparse(const QString& path);

    /// 只解析元数据（sparse super 会先展开到临时文件）。
    static bool inspect(const QString& superPath, LpMetadataInfo* info, QString* error);

    /// 解包全部逻辑分区到 outputDirectory。extracted 返回实际写出的分区名。
    static bool unpack(const QString& superPath, const QString& outputDirectory,
                       QStringList* extracted, QString* error,
                       const ProgressFn& progress = {}, const CancelFn& cancel = {});

    /// 分区名安全化（只保留字母数字 _ . -，拒绝路径穿越）。
    static QString safeName(const QString& name);
};

} // namespace kc::mtk
