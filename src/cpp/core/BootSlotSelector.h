#pragma once

#include "core/Types.h"

#include <QString>

namespace swt::edl {

/// 刷机末尾的启动激活决策（移植自 MultiFlash-Tool / SakuraEDL 的
/// `slot_detect.c`）。只读设备 GPT 分区表，不直接下发任何 Firehose 命令。
///
/// 安全策略与原实现一致：
///   · 没有 `*_a` / `*_b` 后缀分区 → 不发 setbootablestoragedrive（单槽机型强行
///     指定 LUN 0 会导致 UFS 机型刷完无法开机）；
///   · UFS 由各 LUN 的 A/B 属性合并判断当前槽，a → LUN1、b → LUN2；
///   · 槽位未决时按本次写入的 `_a` / `_b` 条目数回退；
///   · eMMC 单盘固定 LUN0，同样先判有无 A/B。
struct BootSlotDecision {
    bool hasAb = false;
    /// 'a' / 'b'：明确槽位；'u'：有 A/B 但无 active；'?'：冲突或未决；'n'：无 A/B。
    char slot = 'n';
    /// 需要激活的 LUN；-1 = 跳过激活。eMMC 有 A/B 时为 0。
    int bootLun = -1;
    /// 给用户看的判定依据（中文）。
    QString detail;
};

class BootSlotSelector final {
public:
    static BootSlotDecision decide(StorageType storage,
                                   const QVector<PartitionInfo>& partitions,
                                   int wroteACount, int wroteBCount);
};

} // namespace swt::edl
