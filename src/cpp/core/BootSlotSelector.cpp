#include "core/BootSlotSelector.h"

#include <cmath>

namespace swt::edl {
namespace {

/// GPT 属性 byte6 = bit48..55，与 Android bootctrl 的 SlotAttributes 对齐。
quint8 abFlagByte(quint64 attributes)
{
    return static_cast<quint8>((attributes >> 48) & 0xFFU);
}

int priority(quint64 attributes)
{
    return abFlagByte(attributes) & 0x03U;
}

bool isActive(quint64 attributes)
{
    return (abFlagByte(attributes) & 0x04U) != 0;
}

bool isSuccessful(quint64 attributes)
{
    return (abFlagByte(attributes) & 0x08U) != 0;
}

bool isUnbootable(quint64 attributes)
{
    return (abFlagByte(attributes) & 0x10U) != 0;
}

bool endsWithAb(const QString& name, QChar* slot)
{
    if (name.size() < 2 || name.at(name.size() - 2) != QLatin1Char('_')) return false;
    const QChar last = name.at(name.size() - 1).toLower();
    if (last == QLatin1Char('a')) {
        *slot = QLatin1Char('a');
        return true;
    }
    if (last == QLatin1Char('b')) {
        *slot = QLatin1Char('b');
        return true;
    }
    return false;
}

QString stripAbSuffix(const QString& name)
{
    QChar slot;
    if (endsWithAb(name, &slot)) return name.chopped(2);
    return name;
}

bool isKeyPartition(const QString& base)
{
    static const QStringList keys{
        QStringLiteral("boot"), QStringLiteral("system"), QStringLiteral("vendor"),
        QStringLiteral("abl"), QStringLiteral("xbl"), QStringLiteral("dtbo"),
        QStringLiteral("vbmeta"), QStringLiteral("product"), QStringLiteral("odm"),
        QStringLiteral("system_ext"), QStringLiteral("recovery"),
        QStringLiteral("modem"), QStringLiteral("dsp"),
    };
    return keys.contains(base, Qt::CaseInsensitive);
}

bool isExcludedPartition(const QString& base)
{
    return base.compare(QLatin1String("vendor_boot"), Qt::CaseInsensitive) == 0 ||
           base.compare(QLatin1String("init_boot"), Qt::CaseInsensitive) == 0;
}

struct SlotStats {
    int active = 0;
    int successful = 0;
    int unbootable = 0;
    double prioritySum = 0.0;
    int priorityCount = 0;
};

void accumulate(SlotStats* stats, quint64 attributes)
{
    if (isActive(attributes)) ++stats->active;
    if (isSuccessful(attributes)) ++stats->successful;
    if (isUnbootable(attributes)) ++stats->unbootable;
    stats->prioritySum += priority(attributes);
    ++stats->priorityCount;
}

/// 单个 LUN 内的槽位判定。与 reference slot_detect.c::detect_slot_one_lun 同口径：
/// 优先关键分区（排除 vendor_boot / init_boot），无命中时退化为全部非排除 A/B 分区。
BootSlotDecision detectOneLun(const QVector<PartitionInfo>& partitions, quint32 targetLun)
{
    BootSlotDecision result;
    int abTotal = 0;
    for (const PartitionInfo& partition : partitions) {
        if (partition.lun != targetLun) continue;
        QChar slot;
        if (endsWithAb(partition.name, &slot)) ++abTotal;
    }
    if (abTotal == 0) return result;
    result.hasAb = true;

    SlotStats a;
    SlotStats b;
    auto collect = [&](bool keyOnly) {
        for (const PartitionInfo& partition : partitions) {
            if (partition.lun != targetLun) continue;
            QChar slot;
            if (!endsWithAb(partition.name, &slot)) continue;
            const QString base = stripAbSuffix(partition.name);
            if (isExcludedPartition(base)) continue;
            if (keyOnly && !isKeyPartition(base)) continue;
            accumulate(slot == QLatin1Char('a') ? &a : &b, partition.attributes);
        }
    };
    collect(true);
    if (a.priorityCount == 0 && b.priorityCount == 0) collect(false);

    const double aPriority = a.priorityCount > 0 ? a.prioritySum / a.priorityCount : 0.0;
    const double bPriority = b.priorityCount > 0 ? b.prioritySum / b.priorityCount : 0.0;
    if (a.active != b.active) {
        result.slot = a.active > b.active ? 'a' : 'b';
        return result;
    }
    if (a.priorityCount > 0 && b.priorityCount > 0 &&
        std::fabs(aPriority - bPriority) > 0.1) {
        result.slot = aPriority > bPriority ? 'a' : 'b';
        return result;
    }
    if (a.successful != b.successful) {
        result.slot = a.successful > b.successful ? 'a' : 'b';
        return result;
    }
    if (a.unbootable != b.unbootable) {
        result.slot = a.unbootable < b.unbootable ? 'a' : 'b';
        return result;
    }
    if (a.active > 0 && b.active > 0) {
        result.slot = '?';
        return result;
    }
    if (a.active == 0 && b.active == 0) {
        result.slot = 'u';
        return result;
    }
    result.slot = '?';
    return result;
}

bool hasAnyAbPartition(const QVector<PartitionInfo>& partitions)
{
    for (const PartitionInfo& partition : partitions) {
        QChar slot;
        if (endsWithAb(partition.name, &slot)) return true;
    }
    return false;
}

/// UFS：跨 LUN 合并（a→LUN1 / b→LUN2），未决时按本次写入的分区名回退。
BootSlotDecision decideUfs(const QVector<PartitionInfo>& partitions,
                           int wroteACount, int wroteBCount)
{
    BootSlotDecision result;
    if (!hasAnyAbPartition(partitions)) {
        result.detail = QStringLiteral("UFS 无 A/B 后缀分区（单槽），跳过启动激活");
        return result;
    }
    result.hasAb = true;

    int lunA = 0;
    int lunB = 0;
    for (quint32 lun = 0; lun < 6; ++lun) {
        const BootSlotDecision one = detectOneLun(partitions, lun);
        if (!one.hasAb) continue;
        if (one.slot == 'a') ++lunA;
        else if (one.slot == 'b') ++lunB;
    }
    if (lunA > lunB && lunA > 0) {
        result.slot = 'a';
        result.bootLun = 1;
        result.detail = QStringLiteral("UFS 槽位 A（多 LUN 合并）→ LUN1");
        return result;
    }
    if (lunB > lunA && lunB > 0) {
        result.slot = 'b';
        result.bootLun = 2;
        result.detail = QStringLiteral("UFS 槽位 B（多 LUN 合并）→ LUN2");
        return result;
    }
    if (lunA > 0 && lunB > 0) {
        result.slot = '?';
    }
    if (wroteACount > wroteBCount) {
        result.bootLun = 1;
        result.detail = QStringLiteral("槽位未决，按本次写入的 _a 分区较多 → LUN1");
        return result;
    }
    if (wroteBCount > wroteACount) {
        result.bootLun = 2;
        result.detail = QStringLiteral("槽位未决，按本次写入的 _b 分区较多 → LUN2");
        return result;
    }
    if (wroteACount > 0 && wroteBCount > 0) {
        result.bootLun = 1;
        result.detail = QStringLiteral("全量刷机默认 slot_a → LUN1");
        return result;
    }
    result.detail = QStringLiteral("A/B 槽位无法判定，跳过启动激活");
    return result;
}

/// eMMC：单 LUN（LUN0）；无 A/B 后缀时不激活。
BootSlotDecision decideEmmc(const QVector<PartitionInfo>& partitions,
                            int wroteACount, int wroteBCount)
{
    BootSlotDecision result;
    if (!hasAnyAbPartition(partitions)) {
        result.detail = QStringLiteral("eMMC 无 A/B 后缀分区，跳过启动激活");
        return result;
    }
    result.hasAb = true;
    const BootSlotDecision one = detectOneLun(partitions, 0);
    if (!one.hasAb) {
        result.detail = QStringLiteral("eMMC 未识别 A/B 属性，跳过启动激活");
        return result;
    }
    char pick = one.slot;
    if (pick == 'u' || pick == '?') {
        if (wroteACount > wroteBCount) pick = 'a';
        else if (wroteBCount > wroteACount) pick = 'b';
        else if (wroteACount > 0 && wroteBCount > 0) pick = 'a';
        else {
            result.detail = QStringLiteral("eMMC 槽位未确定，跳过启动激活");
            return result;
        }
    }
    result.slot = pick;
    result.bootLun = 0;
    result.detail = QStringLiteral("eMMC 槽位 %1 → LUN0").arg(QChar(pick));
    return result;
}

} // namespace

BootSlotDecision BootSlotSelector::decide(StorageType storage,
                                          const QVector<PartitionInfo>& partitions,
                                          int wroteACount, int wroteBCount)
{
    return storage == StorageType::Emmc
        ? decideEmmc(partitions, wroteACount, wroteBCount)
        : decideUfs(partitions, wroteACount, wroteBCount);
}

} // namespace swt::edl
