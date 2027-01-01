#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::FourthPlan —— 四代 TB322FC「现场动态 Root」的计划构建（原工具 BJ.A）
//
//  输入：某个目标槽现场回读的 8 个分区镜像（boot / init_boot / vbmeta /
//        vbmeta_system / abl / recovery / dtbo / vendor_boot；OS4 移植再加 pvmfw）、
//        管理器 profile、可选的「原系统签名上下文」（Bb）。
//  输出：待写分区（无后缀名）→ Stage 内产物路径 + SHA256，以及 boot 是否改变、
//        ABL 分路（OS4 原样 / legacy 不写 / 其余写 test-abl.bin）。
//
//  权威规范：docs/root/SPEC-FLOWS.md §2.4 与 docs/root/SPEC-AVB.md §2–§5。
//  全部步骤都在本地完成（不碰 EDL 会话），任何一项校验失败即抛中文错误。
//
//  🔴 关键安全闸：
//    · 现有 vbmeta 公钥必须是 OEM 或 AOSP 测试密钥之一，且自身签名有效；
//    · 所有 hash/chain 描述符必须与现场分区内容一致；
//    · ABL 分路必须命中 OS4 / legacy / dynamic_trust / BK / Bk / 平台证明之一；
//    · 重签后必须再验一遍新 vbmeta（test 密钥 + 描述符 + chain + boot 内嵌 vbmeta）。
// ─────────────────────────────────────────────────────────────────────────────

#include "core/Types.h"
#include "kc/root/RootTypes.h"

#include <QByteArray>
#include <QHash>
#include <QString>
#include <QStringList>
#include <QVector>

#include <functional>

namespace kc::root {

class Y700Resources;

/// 原系统签名上下文（原工具 Bb）：只有能读到 ADB 事实时才存在。
struct FourthStockSigning {
    bool present = false;
    bool legacy = false;      ///< firmware < 1.5.10.183（原 ABL 保留）
    QString firmware;         ///< "1.5.10.229" 等
};

struct FourthPlanInput {
    QString slot;                               ///< "a" / "b"
    QHash<QString, QByteArray> images;          ///< 无后缀分区名 → 整分区镜像
    QHash<QString, quint64> partitionBytes;     ///< 无后缀分区名 → 分区字节数（Count*4096）
    RootManagerProfile profile;
    FourthStockSigning stock;
    bool adbFactsAvailable = false;             ///< 是否读到过 ADB 事实
    bool identitySupported = false;             ///< ADB 侧已确认 TB322FC
    std::function<void(const QString&)> log;
};

struct FourthPlanResult {
    QString slot;
    QHash<QString, QString> filePaths;  ///< 分区名 → Stage 内产物路径
    QHash<QString, QString> hashes;     ///< 分区名 → SHA256(产物)
    QStringList writtenParts;           ///< 实际要写的分区名（无后缀，固定顺序）
    bool bootChanged = false;
    bool os4 = false;
    bool legacy = false;
    bool ablWritten = false;
    QString ablSource;                  ///< "device" / "test-abl" / ""
    bool apatchPatched = false;
};

/// 构建一个槽的待写镜像（BJ.A 语义）。产物写入 stageDir，文件名 root_<slot>_<name>.bin。
bool buildFourthPlan(const FourthPlanInput& input, Y700Resources& resources,
                     const QString& stageDir, FourthPlanResult* result, QString* error);

/// A/B 同系统校验（原工具只比较 vbmeta_system_a/b 的 SHA256）。
bool verifyFourthSameSystem(const QByteArray& vbmetaSystemA, const QByteArray& vbmetaSystemB,
                            QString* error);

/// `.358` 布局锚点校验（15 个分区；userdata 只校验 Lun/Start，Count 允许随容量变化）。
bool verifyFourthLayoutAnchors(const QVector<swt::edl::PartitionInfo>& partitions,
                               QString* error);

/// 四代每目标槽需要现场回读的分区（无后缀名，固定顺序）。
QStringList fourthSlotPartitions();

/// 四代必需分区（含槽后缀）：每目标槽 8 个 + misc。
QStringList fourthRequiredGptPartitions();

} // namespace kc::root
