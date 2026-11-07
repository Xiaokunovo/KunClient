#include "storage/BackupResume.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QTemporaryDir>

#include <iostream>

namespace {

int failures = 0;
void check(bool value, const char* message)
{
    if (!value) { ++failures; std::cerr << "FAIL: " << message << '\n'; }
}

/// 单测专用临时目录。
///
/// 不用 QTemporaryDir：它在部分受限环境（含本项目 CI 的沙箱）里 mkdtemp 会
/// 失败，导致所有依赖它的用例集体假失败 —— 那种失败看起来像被测代码的问题，
/// 实际是测试脚手架的问题。这里显式建目录并返回路径，失败也能立刻看出来。
class ScopedDir {
public:
    explicit ScopedDir(const QString& tag)
    {
        const QString base = QDir::tempPath();
        for (int attempt = 0; attempt < 32 && m_path.isEmpty(); ++attempt) {
            const QString candidate =
                QDir(base).filePath(QStringLiteral("%1-%2").arg(tag).arg(attempt));
            if (QDir().mkpath(candidate)) m_path = candidate;
        }
    }
    ~ScopedDir()
    {
        if (!m_path.isEmpty()) QDir(m_path).removeRecursively();
    }
    [[nodiscard]] bool isValid() const { return !m_path.isEmpty(); }
    [[nodiscard]] QString filePath(const QString& name) const
    {
        return QDir(m_path).filePath(name);
    }
private:
    QString m_path;
};

swt::edl::BackupResumeState::Geometry geometryOf(quint64 firstLba, quint64 sectors)
{
    swt::edl::BackupResumeState::Geometry g;
    g.partition = QStringLiteral("userdata");
    g.lun = 0;
    g.firstLba = firstLba;
    g.sectorCount = sectors;
    g.sectorSize = 4096;
    return g;
}

// 区间合并是续传正确性的基础：不合并会让 sidecar 在长时间备份后膨胀到上千条，
// 而且 hasGap / nextPendingOffset 的判断会被重叠段带偏。
void testRangeMerging()
{
    using swt::edl::BackupResumeState;
    BackupResumeState state;
    const auto geo = geometryOf(0, 1000);
    state.reset(geo);

    state.markCompleted(0, 100);
    state.markCompleted(200, 100);
    check(state.completedSectors() == 200, "disjoint ranges must sum");
    check(state.nextPendingOffset() == 100, "first gap must be reported as next pending");
    check(state.hasGap(), "a hole between ranges must be detected");

    state.markCompleted(100, 100);
    check(state.ranges().size() == 1, "adjacent ranges must merge into one");
    check(state.completedSectors() == 300, "merged range must still sum correctly");
    check(state.nextPendingOffset() == 300, "contiguous prefix must advance");

    // 重叠区间不能重复计数（重读同一段是正常现象）。
    state.markCompleted(250, 100);
    check(state.completedSectors() == 350, "overlapping range must not double count");
}

void testCompletion()
{
    using swt::edl::BackupResumeState;
    BackupResumeState state;
    const auto geo = geometryOf(0, 500);
    state.reset(geo);
    check(!state.complete(), "empty state is not complete");
    state.markCompleted(0, 500);
    check(state.complete(), "covering the whole partition must report complete");
    check(state.nextPendingOffset() == 500, "pending offset must clamp to sector count");
}

// 几何指纹是防止拼错镜像的最后一道闸：换机器/刷过机后 firstLba 会变，
// 此时必须拒绝续传，而不是把旧进度套到新布局上。
void testGeometryMismatch()
{
    using swt::edl::BackupResumeState;
    ScopedDir dir(QStringLiteral("br-geo"));
    check(dir.isValid(), "temp dir must be creatable");
    const QString path = dir.filePath(QStringLiteral("userdata.img.resume"));

    BackupResumeState state;
    const auto geo = geometryOf(2048, 1000);
    state.reset(geo);
    state.markCompleted(0, 400);
    QString error;
    check(state.save(path, &error), "sidecar must be writable");

    BackupResumeState reloaded;
    check(reloaded.load(path, geo), "same geometry must be resumable");
    check(reloaded.completedSectors() == 400, "persisted progress must survive round trip");

    // firstLba 变了 => 拒绝
    BackupResumeState shifted;
    check(!shifted.load(path, geometryOf(4096, 1000)),
          "changed firstLba must invalidate the resume state");
    // 分区大小变了 => 拒绝
    BackupResumeState resized;
    check(!resized.load(path, geometryOf(2048, 2000)),
          "changed sector count must invalidate the resume state");
    // 扇区大小变了 => 拒绝
    auto other = geometryOf(2048, 1000);
    other.sectorSize = 512;
    BackupResumeState resc;
    check(!resc.load(path, other), "changed sector size must invalidate the resume state");
}

// sidecar 损坏（半写入/被截断/被人改）不能让程序拼出空洞镜像。
void testCorruptSidecar()
{
    using swt::edl::BackupResumeState;
    ScopedDir dir(QStringLiteral("br-corrupt"));
    const QString path = dir.filePath(QStringLiteral("broken.resume"));
    const auto geo = geometryOf(0, 100);

    auto write = [&](const QByteArray& body) {
        QFile f(path);
        if (!f.open(QIODevice::WriteOnly | QIODevice::Truncate)) return;
        f.write(body);
        f.close();
    };

    write(QByteArrayLiteral("{not json"));
    BackupResumeState s1;
    check(!s1.load(path, geo), "malformed json must be rejected");

    write(QByteArrayLiteral("{}"));
    BackupResumeState s2;
    check(!s2.load(path, geo), "missing version/geometry must be rejected");

    // 合法 JSON 但区间越界：越界段必须被丢弃，不能留成「已完成」。
    write(QByteArrayLiteral(
        "{\"version\":1,\"geometry\":{\"partition\":\"userdata\",\"lun\":0,"
        "\"firstLba\":0,\"sectorCount\":100,\"sectorSize\":4096},"
        "\"ranges\":[{\"start\":0,\"sectors\":50},{\"start\":90,\"sectors\":50}]}"));
    BackupResumeState s3;
    check(s3.load(path, geo), "valid envelope with out-of-range entry must still load");
    check(s3.completedSectors() == 50, "out-of-range range must be dropped, not trusted");

    check(BackupResumeState::remove(path), "remove must succeed");
    check(!QFile::exists(path), "remove must delete the sidecar");
}

// 不存在 sidecar 时不能报错，要按「全新备份」处理。
void testMissingSidecar()
{
    using swt::edl::BackupResumeState;
    ScopedDir dir(QStringLiteral("br-missing"));
    const QString path = dir.filePath(QStringLiteral("none.resume"));
    BackupResumeState state;
    check(!state.load(path, geometryOf(0, 10)), "missing sidecar must report not resumable");
    check(state.ranges().isEmpty(), "missing sidecar must leave state empty");
    check(!state.complete(), "missing sidecar must not look complete");
}

} // namespace

int main(int argc, char** argv)
{
    QCoreApplication app(argc, argv);
    testRangeMerging();
    testCompletion();
    testGeometryMismatch();
    testCorruptSidecar();
    testMissingSidecar();
    if (failures) return 1;
    std::cout << "backup resume regressions passed\n";
    return 0;
}
