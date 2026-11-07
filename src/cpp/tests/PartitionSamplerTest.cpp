#include "storage/PartitionSampler.h"

#include <QCoreApplication>

#include <iostream>

namespace {

int failures = 0;
void check(bool value, const char* message)
{
    if (!value) { ++failures; std::cerr << "FAIL: " << message << '\n'; }
}

using swt::edl::PartitionSampler;

// 采样必须覆盖首尾：这两处是写入错误最集中的位置，漏掉等于没校验。
void testHeadAndTail()
{
    const auto probes = PartitionSampler::plan(100000, 4096, 0);
    check(!probes.isEmpty(), "plan must not be empty for a non-empty partition");

    bool hasHead = false;
    bool hasTail = false;
    for (const auto& p : probes) {
        if (p.offset == 0) hasHead = true;
        if (p.offset + p.sectors >= 100000) hasTail = true;
    }
    check(hasHead, "first sector must always be sampled");
    check(hasTail, "last sector must always be sampled");
}

// 采样不能退化成整盘校验，否则它就失去意义了。
void testCoverageIsSmall()
{
    const quint64 sectors = 1000000;
    const auto probes = PartitionSampler::plan(sectors, 4096, 3);
    const quint64 covered = PartitionSampler::coveredSectors(probes);
    check(covered > 0, "coverage must be positive");
    check(covered < sectors / 100,
          "sampled coverage must stay far below the whole partition");
}

// 空分区与单扇区分区不能崩，也不能产生越界采样点。
void testDegenerateInputs()
{
    check(PartitionSampler::plan(0, 4096, 3).isEmpty(), "empty partition must yield no probes");

    const auto single = PartitionSampler::plan(1, 4096, 3);
    check(!single.isEmpty(), "single-sector partition must still be sampled");
    for (const auto& p : single) {
        check(p.offset == 0, "single-sector probe must sit at offset 0");
        check(p.sectors == 1, "single-sector probe must not exceed the partition");
    }
}

// 所有采样点必须落在分区范围内 —— 越界读取会让 Firehose 读到隔壁分区，
// 校验结果就变成「拿别人的数据比自己」，永远误报。
void testNoProbeEscapesPartition()
{
    const quint64 sectors = 12345;
    for (quint64 slice : {quint64(1), quint64(7), quint64(512), quint64(4096), quint64(999999)}) {
        const auto probes = PartitionSampler::plan(sectors, slice, 5, 12345);
        for (const auto& p : probes) {
            check(p.offset < sectors, "probe offset must stay inside the partition");
            check(p.offset + p.sectors <= sectors,
                  "probe must not read past the partition end");
            check(p.sectors > 0, "probe must cover at least one sector");
        }
    }
}

// 合并后不能有重叠段：重叠说明都算了两次，覆盖比例会被高估。
void testCoalesceHasNoOverlap()
{
    const auto probes = PartitionSampler::plan(500000, 1024, 6, 99);
    quint64 previousEnd = 0;
    for (const auto& p : probes) {
        check(p.offset >= previousEnd, "coalesced probes must not overlap");
        previousEnd = p.offset + p.sectors;
    }
}

// 固定种子必须复现同一套采样点，否则失败重跑时无法复现同一个校验结论。
void testDeterministicWithSeed()
{
    const auto a = PartitionSampler::plan(200000, 2048, 4, 4242);
    const auto b = PartitionSampler::plan(200000, 2048, 4, 4242);
    check(a.size() == b.size(), "same seed must produce the same probe count");
    for (qsizetype i = 0; i < qMin(a.size(), b.size()); ++i) {
        check(a[i].offset == b[i].offset, "same seed must produce identical offsets");
    }
}

// 分片边界采样：片长把分区整除时，边界点必须出现在片与片的衔接处。
void testSliceBoundaries()
{
    const quint64 sectors = 10000;
    const quint64 slice = 1000;   // 10 片
    const auto probes = PartitionSampler::plan(sectors, slice, 0);
    bool sawBoundary = false;
    for (const auto& p : probes) {
        if (p.offset != 0 && p.offset % slice == 0) sawBoundary = true;
    }
    check(sawBoundary, "slice boundaries must be sampled");
}

} // namespace

int main(int argc, char** argv)
{
    QCoreApplication app(argc, argv);
    testHeadAndTail();
    testCoverageIsSmall();
    testDegenerateInputs();
    testNoProbeEscapesPartition();
    testCoalesceHasNoOverlap();
    testDeterministicWithSeed();
    testSliceBoundaries();
    if (failures) return 1;
    std::cout << "partition sampler regressions passed\n";
    return 0;
}
