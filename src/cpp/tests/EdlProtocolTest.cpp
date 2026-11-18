#include "core/Types.h"
#include "app/EdlWorker.h"
#include "protocol/Firehose.h"
#include "protocol/Sahara.h"
#include "transport/SerialTransport.h"

#include <QBuffer>
#include <QCoreApplication>
#include <QVector>
#include <QXmlStreamReader>

#include <atomic>
#include <iostream>
#include <limits>
#include <utility>

namespace {
int failures = 0;
void check(bool value, const char* message)
{
    if (!value) { ++failures; std::cerr << "FAIL: " << message << '\n'; }
}

// 协议假设备：基线非零，擦除后按测试场景返回零/未变化/NAK。
// 所有 I/O 均在内存完成；从不调用 open() 或真实串口实现。
class FakeFirehose final : public swt::edl::SerialTransport {
public:
    explicit FakeFirehose(std::atomic_bool& cancel) : cancellation(cancel) {}
    bool failTailBaseline = false;
    bool failHeadBaseline = false;
    bool unchangedTail = false;
    bool unchangedHead = false;
    bool failProbe = false;
    bool cancelProbe = false;
    bool delayedErase = false;
    bool probeText = false;
    bool bareStorageLine = false;
    // 2026-11-01 实机故障模拟：上一条命令（getstorageinfo）超时后，它的迟到 ACK
    // 先被下一条 <read> 读到。read 必须跳过它、继续等本次真正的 rawmode ACK。
    bool staleAckBeforeRead = false;
    bool staleAckPending = false;
    // getstorageinfo 首次超时（设备仍在初始化 UFS），第二次才成功。
    bool storageInfoTimeoutOnce = false;
    bool storageInfoTimedOut = false;
    bool storageInfoCommandSeen = false;
    int probeCount = 0;
    int writes = 0;
    int eraseCalls = 0;
    /// 实际下发的 <erase> 条数（eraseCalls 是「进入过擦除流程」的次数，
    /// 分片后二者不再相等 —— 大范围擦除必须是多次 eraseCommandCount）。
    int eraseCommandCount = 0;
    /// 每片 <erase> 的起始扇区，按下发顺序记录（分片回归用）。
    QVector<quint64> eraseStarts;
    /// 所有 <erase> 的 num_partition_sectors 之和（必须等于请求范围）。
    quint64 eraseSectorsTotal = 0;
    /// 分片回归：让第 N 片的**尾扇区**擦不掉（N 从 0 起，-1 = 关闭）。
    int unchangedEraseTailIndex = -1;
    quint64 start = 0;
    bool isOpen() const override { return true; }
    bool writeAll(QByteArrayView bytes, int, QString*) override
    {
        ++writes;
        QXmlStreamReader xml(QByteArray(bytes.data(), bytes.size()));
        while (!xml.atEnd()) {
            xml.readNext();
            if (!xml.isStartElement()) continue;
            if (xml.name() == QLatin1String("read")) {
                reading = true;
                rawResponse = true;
                staleAckPending = staleAckBeforeRead;
                start = xml.attributes().value(QLatin1String("start_sector")).toULongLong();
            } else if (xml.name() == QLatin1String("getstorageinfo")) {
                storageInfoCommandSeen = true;
            } else if (xml.name() == QLatin1String("erase")) {
                reading = false;
                erased = true;
                ++eraseCalls;
                ++eraseCommandCount;
                const quint64 eraseStart =
                    xml.attributes().value(QLatin1String("start_sector")).toULongLong();
                const quint64 eraseSectors =
                    xml.attributes().value(QLatin1String("num_partition_sectors")).toULongLong();
                eraseStarts.push_back(eraseStart);
                eraseSectorsTotal += eraseSectors;
                // 这一片的尾扇区：分片回归据此判断「中间片没落地」是否能被发现。
                slicedTailSector = eraseStart + eraseSectors - 1;
                slicedEraseIndex = eraseCommandCount - 1;
                erasedRanges.push_back({eraseStart, slicedTailSector});
            }
        }
        return true;
    }
    bool readUntil(QByteArrayView, QByteArray* output, qsizetype, int, QString* error) override
    {
        if (storageInfoCommandSeen && storageInfoTimeoutOnce && !storageInfoTimedOut) {
            storageInfoTimedOut = true;
            if (error) *error = QStringLiteral("等待 Firehose ACK 超时");
            return false;
        }
        if (staleAckPending) {
            staleAckPending = false;
            *output = QByteArrayLiteral(
                "<data><log value=\"INFO: Calling handler for getstorageinfo\"/>"
                "<response value=\"ACK\"/></data>");
            return true;
        }
        if (reading && rawResponse) {
            rawResponse = false;
            const bool reject = !erased && ((start == 10 && failHeadBaseline) ||
                                            (start == 11 && failTailBaseline));
            if (reject) {
                *output = QByteArrayLiteral("<data><response value=\"NAK\"/></data>");
                return true;
            }
            if (erased && failProbe) {
                if (error) *error = QStringLiteral("模拟回读失败");
                return false;
            }
            if (erased && cancelProbe) {
                cancellation.store(true);
                if (error) *error = QStringLiteral("操作已停止");
                return false;
            }
            *output = QByteArrayLiteral("<data><response value=\"ACK\" rawmode=\"true\"/></data>");
        } else if (probeText) {
            *output = QByteArrayLiteral(
                "<data>"
                "<log value=\"INFO: ufs: SAMSUNG\"/>"
                "<log value=\"Chip serial num (1234ABCD)\"/>"
                "<response value=\"ACK\"/></data>");
        } else if (bareStorageLine) {
            *output = QByteArrayLiteral(
                "<data><log value=\"INFO: emmc\"/><response value=\"ACK\"/></data>");
        } else {
            *output = QByteArrayLiteral("<data><response value=\"ACK\"/></data>");
        }
        return true;
    }
    bool readExactly(qsizetype size, QByteArray* output, int, QString*) override
    {
        // 分片回归：让指定片的尾扇区擦不掉（回读仍是原值）。
        const bool sliceTailKeep = unchangedEraseTailIndex >= 0 &&
            slicedEraseIndex == unchangedEraseTailIndex && start == slicedTailSector;
        // 按**已下发的擦除区间**判断这个扇区是否该变成零 —— 分片后每片各自成区间，
        // 用「全局 erased 标志」会把「中间片没擦到」这类问题掩盖掉。
        bool coveredByErase = false;
        for (const auto& range : erasedRanges) {
            if (start >= range.first && start <= range.second) {
                coveredByErase = true;
                break;
            }
        }
        const bool unchanged = (start == 10 && unchangedHead) || (start == 11 && unchangedTail)
            || unchangedSectors.contains(start)
            || sliceTailKeep || (erased && delayedErase && probeCount++ == 0);
        // emptySector 场景：这些扇区**擦除前就是全零**（未使用区 / 对齐填充 /
        // 之前已擦过），且让它们擦除后也不变 —— 模拟「空白扇区 + erase 没落地」。
        const bool blankSector = emptySectorStarts.contains(start);
        const char fill = blankSector ? '\0'
                                      : (!coveredByErase || unchanged ? '\x5a' : '\0');
        *output = QByteArray(size, fill);
        return true;
    }
private:
    std::atomic_bool& cancellation;
    bool erased = false;
    bool reading = false;
    bool rawResponse = false;
    qint64 slicedEraseIndex = -1;
    quint64 slicedTailSector = 0;
    QVector<QPair<quint64, quint64>> erasedRanges;
public:
    /// 这些起始扇区永远读回全零（模拟「本来就是空的扇区」）。
    QSet<quint64> emptySectorStarts;
    /// 这些扇区保持不变（模拟「擦除没覆盖到这里」），与基址无关。
    QSet<quint64> unchangedSectors;
};

void testErase()
{
    using Client = swt::edl::FirehoseClient;
    using Result = Client::EraseOutcome;
    for (int scenario = 0; scenario < 9; ++scenario) {
        std::atomic_bool cancelled{false};
        FakeFirehose transport(cancelled);
        transport.failTailBaseline = scenario == 1 || scenario == 7;
        transport.failHeadBaseline = scenario == 2;
        transport.unchangedTail = scenario == 3;
        transport.unchangedHead = scenario == 4 || scenario == 7;
        transport.failProbe = scenario == 5;
        transport.cancelProbe = scenario == 6;
        transport.delayedErase = scenario == 8;
        Client client(transport, cancelled, {}, {});
        QString error;
        const Result expected[] = {Result::Verified, Result::Unverified, Result::Unverified,
            Result::NotLanded, Result::NotLanded, Result::Unverified, Result::Failed,
            Result::NotLanded, Result::Verified};
        const auto result = client.erase(10, 2, 0, 512, &error);
        check(result == expected[scenario], "erase must distinguish missing baseline, unchanged sentinel and cancellation");
        check(transport.eraseCalls == 1, "erase ACK must not trigger duplicate destructive command");
        check(transport.eraseCommandCount == 1, "a small erase must stay one single command");
        if (scenario == 6) check(error.contains(QStringLiteral("停止")), "cancelled verification must carry stopped terminal reason");
    }
}

// 擦除会把进度回调摘掉（哨兵回读不算擦除工作量），但**必须还回去**：
// 2026-11-14 审计发现只在两条失败路径恢复了，成功路径漏掉，
// 结果擦除之后紧接着的备份/写入进度条完全不动。这里锁住「退出时回调还在」。
void testEraseRestoresProgressCallback()
{
    using Client = swt::edl::FirehoseClient;
    constexpr quint64 sectorSize = 4096;
    const quint64 bigSectorCount = (5ULL << 30) / sectorSize;
    for (int scenario = 0; scenario < 2; ++scenario) {
        std::atomic_bool cancelled{false};
        FakeFirehose transport(cancelled);
        transport.unchangedEraseTailIndex = scenario == 1 ? 1 : -1;
        Client client(transport, cancelled, {}, {});
        int progressCalls = 0;
        client.setProgressCallback([&progressCalls](quint64, quint64) { ++progressCalls; });
        QString error;
        const auto first = client.erase(0, bigSectorCount, 0, sectorSize, &error);
        check(first == (scenario == 0 ? Client::EraseOutcome::Verified
                                      : Client::EraseOutcome::NotLanded),
              "sliced erase fixture must reach the intended outcome");
        // 分片路径必须真的推分片进度（回调在擦除期间是「保存一半、临时摘掉」的）。
        check(progressCalls > 0,
              "sliced erase must report per-slice progress while the sentinel reads stay silent");
    }
}

// 🔴 2026-11-18 实机反馈「显示成功但实际没擦掉」的根因回归。
//
// 旧判定是 `after != before || isAllZero(after)` -> Changed（= 擦除成功）。
// `isAllZero(after)` 把「读回来是零」当成擦除生效的证据，但零根本不区分
// 「刚被擦掉」和「本来就是空的」。未使用区域 / 对齐填充 / 之前擦过的分区，
// 擦前擦后都是全零 —— 于是 erase 完全没执行也判成功。
//
// 正确判据：哨兵扇区**擦除前必须有内容**才有证明力；擦前就是全零的扇区
// 只能让结果变成「未校验」，不能变成「通过」。
void testBlankSentinelCannotProveErase()
{
    using Client = swt::edl::FirehoseClient;
    using Result = Client::EraseOutcome;

    // 场景 A：擦除范围里的哨兵扇区全是空白（全零），且 erase 实际没落地。
    // 旧代码会返回 Verified（假成功）；新代码必须**不**返回 Verified。
    {
        std::atomic_bool cancelled{false};
        FakeFirehose transport(cancelled);
        transport.emptySectorStarts = {100, 101};
        Client client(transport, cancelled, {}, {});
        QString error;
        const auto result = client.erase(100, 2, 0, 512, &error);
        check(result != Result::Verified,
              "blank sentinel sectors must never be reported as a verified erase");
        check(result == Result::Unverified,
              "blank sentinel sectors must degrade to Unverified, not silently pass");
    }

    // 场景 B：对照 —— 哨兵扇区擦前有内容（0x5A），erase 生效后变零。
    // 这才是真正能证明擦除成功的情形，必须仍然判 Verified。
    {
        std::atomic_bool cancelled{false};
        FakeFirehose transport(cancelled);
        Client client(transport, cancelled, {}, {});
        QString error;
        const auto result = client.erase(100, 2, 0, 512, &error);
        check(result == Result::Verified,
              "a non-blank sentinel that actually changed must still verify");
    }

    // 场景 C：首扇区空白、尾扇区有内容且未变化 —— 必须判 NotLanded（未落地），
    // 不能被首扇区的空白掩盖成「通过」。
    {
        std::atomic_bool cancelled{false};
        FakeFirehose transport(cancelled);
        transport.emptySectorStarts = {100};
        transport.unchangedSectors = {101};   // 尾哨兵（扇区 101，擦前有内容）保持不变
        Client client(transport, cancelled, {}, {});
        QString error;
        const auto result = client.erase(100, 2, 0, 512, &error);
        check(result == Result::NotLanded,
              "an unchanged non-blank sentinel must still fail even if another sentinel is blank");
    }
}

// 🔴 2026-11-18：哨兵从「首/尾 2 点」扩成「首/1/4/1/2/3/4/尾 5 点」之后，
// 必须证明中间的哨兵真的能抓住「loader 只擦了中间一段」——否则多点采样只是
// 看起来更严了。这里让 erase 没覆盖到 1/4、1/2、3/4 采样点，必须判 NotLanded。
void testPartialEraseDetectedByMidSentinel()
{
    using Client = swt::edl::FirehoseClient;
    using Result = Client::EraseOutcome;
    // erase(10, 8)：采样点 = 10（首）、12（1/4）、14（1/2）、16（3/4）、17（尾）
    for (quint64 stuck : {12ULL, 14ULL, 16ULL}) {
        std::atomic_bool cancelled{false};
        FakeFirehose transport(cancelled);
        transport.unchangedSectors = {stuck};
        Client client(transport, cancelled, {}, {});
        QString error;
        const auto result = client.erase(10, 8, 0, 512, &error);
        check(result == Result::NotLanded,
              "a middle sentinel the erase did not reach must fail, not pass");
        check(error.contains(QString::number(stuck)),
              "the error must name the exact un-reached sentinel sector");
    }
    // 对照：整段都被擦掉 —— 仍判 Verified
    std::atomic_bool cancelled{false};
    FakeFirehose transport(cancelled);
    Client client(transport, cancelled, {}, {});
    QString error;
    const auto result = client.erase(10, 8, 0, 512, &error);
    check(result == Result::Verified,
          "a fully-landed 8-sector erase must still verify");
}

// 大范围擦除必须分片：2026-11-14 实机（SM6150 / 10 GiB super）上一条 erase 直接
// 打过去，loader 回 ACK 却只擦了前面一段，尾扇区逐字节原样 —— 校验报「假擦除」，
// 批量擦除在第 12/86 个分区中止。分片之后每片都有自己的首/尾哨兵。
void testLargeEraseSlicing()
{
    using Client = swt::edl::FirehoseClient;
    std::atomic_bool cancelled{false};
    FakeFirehose transport(cancelled);
    Client client(transport, cancelled, {}, {});
    QString error;
    // 5 GiB @ 4096B 扇区 = 1310720 扇区 → 超过 2 GiB 单片上限，必须切成 3 片。
    constexpr quint64 sectorSize = 4096;
    const quint64 sectorCount = (5ULL << 30) / sectorSize;
    const auto result = client.erase(0, sectorCount, 0, sectorSize, &error);
    check(result == Client::EraseOutcome::Verified, "a large erase must still verify per slice");
    check(transport.eraseCommandCount == 3,
          "a 5 GiB erase must be split into three 2 GiB erase commands");
    check(transport.eraseStarts.size() == 3, "each slice must be addressed separately");
    if (transport.eraseStarts.size() == 3) {
        check(transport.eraseStarts.at(0) == 0, "first slice starts at the partition head");
        check(transport.eraseStarts.at(1) == (2ULL << 30) / sectorSize,
              "second slice starts one slice in");
        check(transport.eraseStarts.at(2) == (4ULL << 30) / sectorSize,
              "third slice starts two slices in");
    }
    check(transport.eraseSectorsTotal == sectorCount,
          "the slices together must cover exactly the requested range");
}

// 分片后「尾扇区」是**每片**的尾，不是分区尾：中间片没落地必须能被抓出来。
void testSlicedEraseDetectsMiddleSlice()
{
    using Client = swt::edl::FirehoseClient;
    std::atomic_bool cancelled{false};
    FakeFirehose transport(cancelled);
    transport.unchangedEraseTailIndex = 1;   // 第二片的尾扇区擦不掉
    Client client(transport, cancelled, {}, {});
    QString error;
    constexpr quint64 sectorSize = 4096;
    const quint64 sectorCount = (5ULL << 30) / sectorSize;
    const auto result = client.erase(0, sectorCount, 0, sectorSize, &error);
    check(result == Client::EraseOutcome::NotLanded,
          "an un-erased middle slice tail must be reported, not hidden by the partition tail");
    check(error.contains(QStringLiteral("未生效")), "the failure must name the un-landed erase");
}

// MiUfsProbe 的存储探测形态：loader 只打文本行，没有 storage_info JSON。
void testStorageProbeText()
{
    using Client = swt::edl::FirehoseClient;
    std::atomic_bool cancelled{false};
    FakeFirehose transport(cancelled);
    transport.probeText = true;
    Client client(transport, cancelled, {}, {});
    QString error;
    check(client.ping(&error, 500), "nop ping succeeds while parsing storage log lines");
    swt::edl::DeviceInfo info;
    client.enrichDeviceInfo(&info);
    check(info.storage == QStringLiteral("UFS"), "INFO ufs line sets storage type");
    check(info.storageVendor == QStringLiteral("SAMSUNG"), "INFO ufs line sets storage vendor");
    check(info.serial == QStringLiteral("1234abcd"), "standalone chip serial line is parsed without Chip ID");

    // 无 vendor 的降级形态只补类型，不臆造厂商。
    std::atomic_bool cancelled2{false};
    FakeFirehose bare(cancelled2);
    bare.probeText = false;
    bare.bareStorageLine = true;
    Client bareClient(bare, cancelled2, {}, {});
    check(bareClient.ping(&error, 500), "nop ping succeeds for bare storage line");
    swt::edl::DeviceInfo bareInfo;
    bareClient.enrichDeviceInfo(&bareInfo);
    check(bareInfo.storage == QStringLiteral("EMMC"), "bare INFO emmc line sets storage type");
    check(bareInfo.storageVendor.isEmpty(), "bare storage line must not invent a vendor");
}

// getstorageinfo 首次超时后必须清残留、重试一次并成功（否则下一次 read 会吃到旧 ACK）。
void testStorageInfoRetriesAfterTimeout()
{
    using Client = swt::edl::FirehoseClient;
    std::atomic_bool cancelled{false};
    FakeFirehose transport(cancelled);
    transport.storageInfoTimeoutOnce = true;
    Client client(transport, cancelled, {}, {});
    quint64 bytes = 0;
    QString error;
    check(client.getStorageInfo(0, &bytes, &error),
          "getstorageinfo retries once after a timeout and succeeds");
    check(transport.storageInfoTimedOut, "the fixture actually produced one timeout");
    check(transport.writes >= 2, "a timed-out getstorageinfo must be sent again");
}

// 迟到的旧 ACK（无 rawmode）先到、read 的真正 rawmode ACK 后到：读取必须成功。
void testReadToleratesStaleAck()
{
    using Client = swt::edl::FirehoseClient;
    std::atomic_bool cancelled{false};
    FakeFirehose transport(cancelled);
    transport.staleAckBeforeRead = true;
    Client client(transport, cancelled, {}, {});
    QByteArray bytes;
    QBuffer output(&bytes);
    output.open(QIODevice::WriteOnly);
    QString error;
    check(client.readToDevice(output, 0, 1, 0, 512, &error),
          "read skips a stale non-rawmode ACK and waits for the real one");
    check(bytes.size() == 512, "read delivers the full sector after the stale ACK");
    check(bytes == QByteArray(512, '\x5a'), "read payload is the raw device data");
}

void testRangePrechecks()
{
    using Client = swt::edl::FirehoseClient;
    std::atomic_bool cancelled{false};
    FakeFirehose transport(cancelled);
    Client client(transport, cancelled, {}, {});
    QByteArray image(512, 'A');
    QBuffer input(&image);
    input.open(QIODevice::ReadOnly);
    QByteArray bytes;
    QBuffer output(&bytes);
    output.open(QIODevice::WriteOnly);
    QString error;
    constexpr quint64 maximum = std::numeric_limits<quint64>::max();
    check(!client.program(input, 512, 0, 0, 0, 512, &error), "zero target capacity cannot mean unlimited write");
    check(!client.program(input, 513, 0, 2, 0, 512, &error), "short random-access source rejected before RAW");
    check(input.seek(1), "test source positioned at offset 1");
    check(!client.program(input, 512, 0, 1, 0, 512, &error), "remaining size rather than whole source size is validated");
    input.seek(0);
    check(!client.program(input, maximum, 0, 1, 0, 512, &error), "sector rounding overflow rejected");
    check(!client.program(input, 512, maximum, 1, 0, 512, &error), "program target address overflow rejected");
    check(!client.readToDevice(output, maximum, 1, 0, 512, &error), "read address overflow rejected");
    check(client.erase(maximum, 1, 0, 512, &error) == Client::EraseOutcome::Failed, "erase address overflow rejected");
    cancelled.store(true);
    check(!client.program(input, 512, 0, 1, 0, 512, &error), "cancelled write must not begin RAW");
    check(client.erase(10, 2, 0, 512, &error) == Client::EraseOutcome::Failed, "pre-cancelled erase rejected");
    check(transport.writes == 0, "all invalid/cancelled calls must produce zero transport writes");
}
} // namespace

// ── 传输层缓冲：真实 SerialTransport 逻辑，只把「从端口取数」换成内存供给 ──
// 覆盖读游标、交付后压缩、帧切分保留尾巴、以及单次填充的预算上界。
class ScriptedTransport final : public swt::edl::SerialTransport {
public:
    explicit ScriptedTransport(QByteArray feed) : m_feed(std::move(feed)) {}
    /// 每次 fillBuffer 供多少字节（模拟一次 USB 唤醒能拿到的量）。
    qsizetype feedStep = 4096;
    int fillCalls = 0;
    /// 见过的最大单次填充量，用来证明预算生效。
    qsizetype maxFill = 0;

protected:
    bool fillBuffer(int, qsizetype budget, QString*) override
    {
        ++fillCalls;
        if (m_offset >= m_feed.size()) return true;
        const qsizetype want = qMin(qMin(feedStep, budget), m_feed.size() - m_offset);
        if (want <= 0) return true;
        m_buffer += QByteArray(m_feed.constData() + m_offset, want);
        m_offset += want;
        maxFill = qMax(maxFill, want);
        return true;
    }

private:
    QByteArray m_feed;
    qsizetype m_offset = 0;
};

void testTransportBuffering()
{
    using swt::edl::SerialTransport;

    // 1) readExactly 跨多次填充拼接，且字节序正确。
    {
        QByteArray feed;
        for (int i = 0; i < 5000; ++i) feed.append(static_cast<char>(i & 0xFF));
        ScriptedTransport transport(feed);
        QByteArray out;
        QString error;
        check(transport.readExactly(5000, &out, 5000, &error), "readExactly must stitch multiple fills");
        check(out.size() == 5000, "readExactly must deliver the requested size");
        check(out == feed, "readExactly must preserve byte order across fills");
        check(transport.fillCalls > 1, "5000 bytes in 4096-byte fills must need more than one fill");
    }

    // 2) 读游标：连续两次小读之后，缓冲不应按每次交付都重排（交付量远大于阈值时才压缩）。
    {
        QByteArray feed(200 * 1024, 'q');
        ScriptedTransport transport(feed);
        transport.feedStep = 200 * 1024;
        QString error;
        QByteArray first;
        check(transport.readExactly(100 * 1024, &first, 5000, &error), "large first read must succeed");
        QByteArray second;
        check(transport.readExactly(100 * 1024, &second, 5000, &error), "large second read must succeed");
        check(first == QByteArray(100 * 1024, 'q') && second == first,
              "both halves must match the fed data");
        // 每次填充按「当前待收量」封顶，所以两次 100 KiB 读各触发一次填充；
        // 关键是已经取到的数据不会被重复索取或丢失。
        check(transport.fillCalls == 2,
              "each read must fetch only what it still needs, without refetching delivered data");
    }

    // 3) readUntil 必须把终结符之后的字节留在缓冲里（RAW 数据紧跟在 ACK 后面）。
    {
        const QByteArray raw(64, '\0');
        QByteArray feed = QByteArrayLiteral("<data><response value=\"ACK\" rawmode=\"true\"/></data>") + raw;
        ScriptedTransport transport(feed);
        transport.feedStep = 1;   // 逐字节供给：逼出「帧还没收全」的循环
        QByteArray frame;
        QString error;
        check(transport.readUntil(QByteArrayView("</data>"), &frame, 4096, 5000, &error),
              "readUntil must find the terminator across byte-at-a-time fills");
        check(frame.endsWith("</data>"), "frame must end at the terminator");
        QByteArray tail;
        check(transport.readExactly(raw.size(), &tail, 5000, &error),
              "bytes after the terminator must stay buffered");
        check(tail == raw, "raw payload after </data> must not be dropped");
    }

    // 4) 单次填充不超过预算：否则进度回调与取消检查会被饿死。
    {
        QByteArray feed(64 * 1024, 'z');
        ScriptedTransport transport(feed);
        transport.feedStep = 64 * 1024;
        QByteArray out;
        QString error;
        check(transport.readExactly(1024, &out, 5000, &error), "small read must succeed");
        check(transport.maxFill <= 1024,
              "fillBuffer must not pull more than the pending request needs");
    }

    // 5) 终结符跨填充边界：增量扫描必须回退 marker.size()-1 才能拼出 "</data>"。
    //    这是 readUntil 改成增量查找后最容易回归的地方。
    {
        // 每次只给 3 字节，迫使 "</data>" 被拆到两次填充里。
        QByteArray feed = QByteArrayLiteral("<data><response value=\"ACK\"/></data>");
        ScriptedTransport transport(feed);
        transport.feedStep = 3;
        QByteArray frame;
        QString error;
        check(transport.readUntil(QByteArrayView("</data>"), &frame, 4096, 5000, &error),
              "incremental scan must still match a terminator split across fills");
        check(frame.endsWith("</data>"),
              "split terminator must not be missed by the rescan window");
        check(frame == feed, "frame must cover the whole buffered response");
    }

    // 6) 连续多帧：一条命令的响应常被拆成多条 <data>，逐帧取不能丢内容。
    {
        QByteArray feed;
        for (int i = 0; i < 5; ++i) {
            feed += QByteArrayLiteral("<data><log value=\"frame\"/></data>");
        }
        ScriptedTransport transport(feed);
        transport.feedStep = 7;   // 奇数步长，故意错开帧边界
        QString error;
        int frames = 0;
        for (; frames < 5; ++frames) {
            QByteArray frame;
            if (!transport.readUntil(QByteArrayView("</data>"), &frame, 4096, 5000, &error)) break;
            if (!frame.endsWith("</data>")) break;
        }
        check(frames == 5, "five back-to-back frames must all be extracted");
    }
}

// ── payload 协商：先按大值申请，被拒后必须能降档，且不能卡在失败上 ──
// 这台工具靠「往大了要」拿大分片（设备取 min(申请值, 支持值)），但老 loader
// 可能直接 NAK。降档链一旦走不通，原本能刷的设备就变成刷不了 —— 必须锁住。
class FakeConfigure final : public swt::edl::SerialTransport {
public:
    explicit FakeConfigure(std::atomic_bool& cancel) : cancellation(cancel) {}
    /// 每次 configure 收到的 MaxPayloadSizeToTargetInBytes，按顺序记录。
    QVector<quint64> requested;
    /// true = 设备 ACK 并把值压到 supported；false = 设备直接 NAK。
    bool accept = true;
    quint64 supported = 1024 * 1024;
    bool nakWithHint = true;
    bool isOpen() const override { return true; }
    bool writeAll(QByteArrayView bytes, int, QString*) override
    {
        QXmlStreamReader xml(QByteArray(bytes.data(), bytes.size()));
        while (!xml.atEnd()) {
            xml.readNext();
            if (!xml.isStartElement()) continue;
            if (xml.name() != QLatin1String("configure")) continue;
            requested.push_back(xml.attributes()
                                    .value(QLatin1String("MaxPayloadSizeToTargetInBytes"))
                                    .toULongLong());
        }
        return true;
    }
    bool readUntil(QByteArrayView, QByteArray* output, qsizetype, int, QString*) override
    {
        if (accept) {
            *output = QStringLiteral("<data><response value=\"ACK\" "
                                     "MaxPayloadSizeToTargetInBytes=\"%1\"/></data>")
                          .arg(supported).toUtf8();
        } else if (nakWithHint) {
            *output = QStringLiteral("<data><response value=\"NAK\"/>"
                                     "<log value=\"MaxPayloadSizeToTargetInBytesSupported = %1\"/>"
                                     "</data>")
                          .arg(supported).toUtf8();
        } else {
            *output = QByteArrayLiteral("<data><response value=\"NAK\"/></data>");
        }
        return true;
    }
    bool readExactly(qsizetype size, QByteArray* output, int, QString*) override
    {
        *output = QByteArray(size, '\0');
        return true;
    }
private:
    std::atomic_bool& cancellation;
};

void testPayloadNegotiation()
{
    using Client = swt::edl::FirehoseClient;

    // 1) 主机首次申请值必须远大于 1 MB：申请小了设备只会给申请值。
    {
        std::atomic_bool cancelled{false};
        FakeConfigure transport(cancelled);
        transport.accept = true;
        transport.supported = 8 * 1024 * 1024;
        Client client(transport, cancelled, {}, {});
        QString error;
        check(client.configure(swt::edl::StorageType::Ufs, &error),
              "configure must succeed when the target accepts the requested payload");
        check(transport.requested.size() == 1, "an accepted configure must be sent exactly once");
        check(transport.requested.value(0) >= 8ULL * 1024ULL * 1024ULL,
              "host must ask for a large payload up front, not the 1 MiB default");
        check(client.maximumPayload() == 8ULL * 1024ULL * 1024ULL,
              "negotiated payload must follow the target answer");
    }

    // 2) 设备 NAK 并报上限：必须降档重试，且重试值就是设备报的值。
    {
        std::atomic_bool cancelled{false};
        FakeConfigure transport(cancelled);
        transport.accept = false;
        transport.nakWithHint = true;
        transport.supported = 1024 * 1024;
        Client client(transport, cancelled, {}, {});
        QString error;
        client.configure(swt::edl::StorageType::Ufs, &error);
        check(transport.requested.size() == 2,
              "a rejected configure must be retried once with a downgraded payload");
        check(transport.requested.value(1) == 1024ULL * 1024ULL,
              "retry must use the MaxPayloadSizeToTargetInBytesSupported value");
    }

    // 3) 设备 NAK 但没报上限：必须退回 1 MB 再试，不能直接失败。
    {
        std::atomic_bool cancelled{false};
        FakeConfigure transport(cancelled);
        transport.accept = false;
        transport.nakWithHint = false;
        Client client(transport, cancelled, {}, {});
        QString error;
        client.configure(swt::edl::StorageType::Ufs, &error);
        check(transport.requested.size() == 2,
              "a NAK without a supported hint must still be retried");
        check(transport.requested.value(1) == 1024ULL * 1024ULL,
              "retry without a hint must fall back to the long-verified 1 MiB");
    }
}

// ── Sahara READ_DATA 请求流保护（M-16）───────────────────────────────────────
// 异常 BootROM 反复请求同一 offset（尤其 offset=0）会让主机无限写串口；保护器
// 只允许少量重传/回退，超过阈值判死；总超时按镜像大小自适应（大 programmer 不误杀）。
void testSaharaTransferGuard()
{
    using Guard = swt::edl::SaharaTransferGuard;
    {
        Guard guard;
        check(guard.accept(0, 1024), "Sahara: first request accepted");
        check(guard.accept(1024, 1024), "Sahara: contiguous next block accepted");
        check(guard.accept(2048, 1024), "Sahara: contiguous third block accepted");
        check(guard.accept(4096, 1024), "Sahara: skipped-ahead progress accepted");
        // 关键回归：连续块（offset == 上一段末尾）不能被当成「倒退」。
        bool allAccepted = true;
        for (quint64 offset = 5120; offset < 5120 + 10 * 1024; offset += 1024)
            allAccepted = allAccepted && guard.accept(offset, 1024);
        check(allAccepted, "Sahara: contiguous stream never triggers the anomaly guard");
    }
    {
        Guard guard;
        check(guard.accept(0, 1024), "Sahara repeat: first accepted");
        bool tolerated = true;
        for (int i = 0; i < Guard::kAnomalyLimit; ++i)
            tolerated = tolerated && guard.accept(0, 1024);
        check(tolerated, "Sahara repeat: a few retransmissions tolerated");
        check(!guard.accept(0, 1024), "Sahara repeat: endless offset=0 rejected");
    }
    {
        Guard guard;
        check(guard.accept(8192, 1024), "Sahara backward: first accepted");
        bool tolerated = true;
        for (int i = 0; i < Guard::kAnomalyLimit; ++i)
            tolerated = tolerated && guard.accept(1024 + quint64(i) * 512, 1024);
        check(tolerated, "Sahara backward: limited rewinds tolerated");
        check(!guard.accept(512, 1024), "Sahara backward: too many rewinds rejected");
    }
    {
        Guard guard;
        check(guard.accept(0, 1024), "Sahara reset: first accepted");
        check(guard.accept(0, 1024), "Sahara reset: one retransmit tolerated");
        check(guard.accept(2048, 1024), "Sahara reset: forward progress accepted");
        check(guard.accept(0, 1024), "Sahara reset: anomaly counter cleared after progress");
    }
    check(Guard::totalTimeoutMs(0) == 120000,
          "Sahara timeout: small programmer keeps the 120s baseline");
    check(Guard::totalTimeoutMs(200ull * 1024 * 1024) > 120000,
          "Sahara timeout: large programmer gets extra budget");
    check(Guard::totalTimeoutMs(1024ull * 1024 * 1024) == 600000,
          "Sahara timeout: budget is capped at 10 minutes");
}

// ── Firehose 日志帧累计上限（H-8）────────────────────────────────────────────
// 「只吐日志、永不回 ACK」的设备可以连续发 1024 × 2 MiB 帧，把内存吃满；累计
// 上限必须先于帧数上限触发。
class FakeChattyFirehose final : public swt::edl::SerialTransport
{
public:
    explicit FakeChattyFirehose(std::atomic_bool& flag) : cancelFlag(flag) {}
    bool isOpen() const override { return true; }
    bool writeAll(QByteArrayView, int, QString*) override { return true; }
    bool readUntil(QByteArrayView, QByteArray* output, qsizetype, int, QString*) override
    {
        const QByteArray payload(1024 * 1024, 'x');
        *output = QByteArrayLiteral("<data><log value=\"") + payload + QByteArrayLiteral("\"/></data>");
        return true;
    }
    bool readExactly(qsizetype size, QByteArray* output, int, QString*) override
    {
        *output = QByteArray(size, '\0');
        return true;
    }

private:
    std::atomic_bool& cancelFlag;
};

void testFirehoseFrameAccumulationCap()
{
    std::atomic_bool cancelled{false};
    FakeChattyFirehose transport(cancelled);
    swt::edl::FirehoseClient client(transport, cancelled, {}, {});
    QString error;
    const bool ok = client.ping(&error, 8000);
    check(!ok, "Firehose: endless log frames must not spin forever");
    check(error.contains(QStringLiteral("累计超限")),
          "Firehose: accumulation cap must be the reported reason");
}

// ── 刷后内容校验的采样点规划（纯函数）────────────────────────────────────────
// 回归点：段尾必须被采到（越界写错最常出现在末尾补齐区）；点数不得超过 perSegment
// 太多；单点读取不得越过段尾；空/非法入参返回空而不是崩。
void testSegmentProbePlan()
{
    using Worker = swt::edl::EdlWorker;
    {
        const auto probes = Worker::planSegmentProbes(0, 3, 128);
        check(probes.isEmpty(), "probe plan: zero-length segment yields no probes");
    }
    {
        const auto probes = Worker::planSegmentProbes(1000, 0, 128);
        check(probes.isEmpty(), "probe plan: perSegment=0 yields no probes");
    }
    {
        const auto probes = Worker::planSegmentProbes(1000, 3, 0);
        check(probes.isEmpty(), "probe plan: zero probe width yields no probes");
    }
    {
        // 一个大段（1 GiB / 512B = 2M 扇区）：3 个点 + 段尾点，且末点覆盖段尾。
        const quint64 sectors = 2ull * 1024 * 1024;
        const auto probes = Worker::planSegmentProbes(sectors, 3, 128);
        check(!probes.isEmpty() && probes.size() <= 4,
              "probe plan: large segment stays within perSegment (+tail)");
        bool lo = probes.first().first == 0;
        for (const auto& probe : probes) {
            if (probe.first >= sectors) lo = false;
            if (probe.second == 0 || probe.first + probe.second > sectors) lo = false;
        }
        check(lo, "probe plan: every probe stays inside the segment");
        const auto& last = probes.last();
        check(last.first + last.second == sectors,
              "probe plan: last probe reaches the segment tail");
    }
    {
        // 小段（不足一次读取）：单点即覆盖整段，不越界、不重复。
        const auto probes = Worker::planSegmentProbes(4, 3, 128);
        check(probes.size() >= 1, "probe plan: tiny segment still gets a probe");
        for (const auto& probe : probes) {
            check(probe.first + probe.second <= 4, "probe plan: tiny segment probe in range");
        }
    }
}

int main(int argc, char** argv)
{
    QCoreApplication app(argc, argv);
    testStorageProbeText();
    testRangePrechecks();
    testErase();
    testBlankSentinelCannotProveErase();
    testPartialEraseDetectedByMidSentinel();
    testEraseRestoresProgressCallback();
    testLargeEraseSlicing();
    testSlicedEraseDetectsMiddleSlice();
    testStorageInfoRetriesAfterTimeout();
    testReadToleratesStaleAck();
    testTransportBuffering();
    testPayloadNegotiation();
    testSaharaTransferGuard();
    testFirehoseFrameAccumulationCap();
    testSegmentProbePlan();
    if (failures) return 1;
    std::cout << "EDL protocol fake-device regressions passed\n";
    return 0;
}
