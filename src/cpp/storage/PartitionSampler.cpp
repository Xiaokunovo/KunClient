#include "storage/PartitionSampler.h"

#include <algorithm>

namespace swt::edl {

namespace {

/// 每个采样点读多少扇区。4 个扇区足以盖住块边界的错位，又不至于让
/// 采样本身变成长读（512B 扇区下约 2 KiB）。
constexpr quint64 kProbeSectors = 4;

/// 分片边界最多取几个点：片数可能上万，全取等于整盘校验。
constexpr int kMaxBoundaryProbes = 4;

quint64 clampOffset(quint64 offset, quint64 sectorCount, quint64 sectors)
{
    if (sectorCount == 0) return 0;
    if (sectors >= sectorCount) return 0;
    return std::min(offset, sectorCount - sectors);
}

} // namespace

QVector<PartitionSampler::Probe> PartitionSampler::plan(quint64 sectorCount,
                                                        quint64 sliceSectors,
                                                        int randomProbes, quint32 seed)
{
    QVector<Probe> probes;
    if (sectorCount == 0) return probes;

    const quint64 width = std::min(kProbeSectors, sectorCount);

    // 首部：GPT 头 / 超级块 / 稀疏镜像第一段都在这里，写错是最常见的失败形态。
    probes.push_back({0, width, QStringLiteral("分区首部")});

    // 尾部：镜像补齐区与越界写入的经典位置。
    probes.push_back({clampOffset(sectorCount - width, sectorCount, width), width,
                      QStringLiteral("分区尾部")});

    // 分片边界：刷写按 payload 切片，片与片的衔接处是最容易错位的地方。
    if (sliceSectors > 0 && sliceSectors < sectorCount) {
        const quint64 boundaries = sectorCount / sliceSectors;
        if (boundaries > 0) {
            // 均匀取最多 kMaxBoundaryProbes 个边界，而不是全取。
            const quint64 stride = std::max<quint64>(1, boundaries / kMaxBoundaryProbes);
            int taken = 0;
            for (quint64 index = 1; index <= boundaries && taken < kMaxBoundaryProbes;
                 index += stride) {
                const quint64 offset = index * sliceSectors;
                if (offset >= sectorCount) break;
                probes.push_back({clampOffset(offset, sectorCount, width), width,
                                  QStringLiteral("分片边界 #%1").arg(index)});
                ++taken;
            }
        }
    }

    // 随机点：用确定性 PRNG（不引入 Qt 依赖，测试可用固定种子复现）。
    if (randomProbes > 0 && sectorCount > width) {
        quint32 state = seed != 0 ? seed : 0x9E3779B9U;
        for (int i = 0; i < randomProbes; ++i) {
            // xorshift32：够随机，且不依赖标准库实现差异。
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            const quint64 offset = static_cast<quint64>(state) % (sectorCount - width + 1);
            probes.push_back({offset, width, QStringLiteral("随机采样 #%1").arg(i + 1)});
        }
    }

    return coalesce(probes, sectorCount);
}

QVector<PartitionSampler::Probe> PartitionSampler::coalesce(const QVector<Probe>& probes,
                                                            quint64 sectorCount)
{
    QVector<Probe> sorted = probes;
    sorted.erase(std::remove_if(sorted.begin(), sorted.end(),
                                [sectorCount](const Probe& p) {
                                    return p.sectors == 0 || p.offset >= sectorCount;
                                }),
                 sorted.end());
    std::sort(sorted.begin(), sorted.end(),
              [](const Probe& a, const Probe& b) { return a.offset < b.offset; });

    QVector<Probe> merged;
    for (const Probe& probe : sorted) {
        quint64 end = std::min(probe.offset + probe.sectors, sectorCount);
        if (merged.isEmpty()) {
            merged.push_back({probe.offset, end - probe.offset, probe.reason});
            continue;
        }
        Probe& last = merged.last();
        const quint64 lastEnd = last.offset + last.sectors;
        // 相邻或重叠就并成一段：减少 Firehose 往返，且读连续区更快。
        if (probe.offset <= lastEnd) {
            if (end > lastEnd) last.sectors = end - last.offset;
        } else {
            merged.push_back({probe.offset, end - probe.offset, probe.reason});
        }
    }
    return merged;
}

quint64 PartitionSampler::coveredSectors(const QVector<Probe>& probes)
{
    quint64 total = 0;
    for (const Probe& probe : probes) total += probe.sectors;
    return total;
}

} // namespace swt::edl
