#include "app/PostRebootWatch.h"

#include <QCoreApplication>

#include <iostream>

namespace {

int failures = 0;
void check(bool value, const char* message)
{
    if (!value) { ++failures; std::cerr << "FAIL: " << message << '\n'; }
}

using swt::edl::PostRebootWatch;
using swt::edl::RebootOutcome;

// 目标 → 期望设备类型的映射必须准确：映射错了会让「确认」给出相反结论。
void testExpectedTypeMapping()
{
    check(PostRebootWatch::expectedType(QStringLiteral("9008 模式")) == kc::DeviceType::Edl9008,
          "9008 target must expect an EDL device");
    check(PostRebootWatch::expectedType(QStringLiteral("FastbootD")) == kc::DeviceType::Fastboot,
          "FastbootD target must expect a fastboot device");
    // Recovery 起来后通常能连 ADB（recovery 自带 adbd）。
    check(PostRebootWatch::expectedType(QStringLiteral("Recovery")) == kc::DeviceType::Adb,
          "Recovery target must expect an ADB device");
    check(PostRebootWatch::expectedType(QStringLiteral("系统")) == kc::DeviceType::Adb,
          "system target must expect an ADB device");
}

// 描述文本必须把「超时 ≠ 失败」说清楚。这是整套逻辑里最容易被误解的一句，
// 写成「重启失败」会让用户去拔电池做多余操作。
void testTimeoutDescriptionIsHonest()
{
    RebootOutcome timedOut;
    timedOut.kind = RebootOutcome::Kind::TimedOut;
    timedOut.elapsedMs = 30000;
    const QString text = timedOut.describe(QStringLiteral("系统"));
    check(text.contains(QStringLiteral("30")), "timeout text must report how long it waited");
    check(text.contains(QStringLiteral("不代表重启未成功")),
          "timeout text must state that a timeout is not proof of failure");
    // 文案里不能出现「重启失败」这种断言：超时时主机侧根本无从判断设备状态。
    check(!text.contains(QStringLiteral("重启失败")),
          "timeout text must not claim the reboot failed");
}

void testReachedAndCancelled()
{
    RebootOutcome reached;
    reached.kind = RebootOutcome::Kind::Reached;
    check(reached.reached(), "reached outcome must report reached");
    check(reached.describe(QStringLiteral("9008 模式")).contains(QStringLiteral("成功")),
          "reached text must say the reboot succeeded");

    RebootOutcome cancelled;
    cancelled.kind = RebootOutcome::Kind::Cancelled;
    cancelled.elapsedMs = 1200;
    check(!cancelled.reached(), "cancelled outcome must not report reached");
    check(cancelled.describe(QStringLiteral("系统")).contains(QStringLiteral("已停止")),
          "cancelled text must say waiting stopped");
}

// 期望类型的可读文本不能为空 —— 它会直接进日志，空字符串会让日志出现空洞。
void testExpectedTypeText()
{
    for (const QString& target : {QStringLiteral("系统"), QStringLiteral("9008 模式"),
                                  QStringLiteral("Recovery"), QStringLiteral("FastbootD")}) {
        check(!PostRebootWatch::expectedTypeText(target).isEmpty(),
              "expected-type text must never be empty");
    }
    // 未知目标要给出一个不误导的兜底描述，而不是空。
    check(!PostRebootWatch::expectedTypeText(QStringLiteral("未知目标")).isEmpty(),
          "unknown target must still produce non-empty text");
}

// 取消回调必须能立刻终止等待：否则用户点了停止，UI 还要卡满 90 秒。
// 用一个恒返回 true 的 cancel，并验证它在极短时间内返回。
void testCancelIsHonoredImmediately()
{
    kc::DeviceWatcher watcher;
    bool sawProgress = false;
    const RebootOutcome outcome = PostRebootWatch::await(
        watcher, QStringLiteral("系统"), 90000,
        [] { return true; },
        [&sawProgress](int) { sawProgress = true; });
    check(outcome.kind == RebootOutcome::Kind::Cancelled,
          "an always-true cancel must yield a cancelled outcome");
    check(outcome.elapsedMs < 1000,
          "cancellation must not wait for the full timeout");
    check(!sawProgress, "no poll progress should be reported when cancelled immediately");
}

// 超时必须按时收手，不能比声明的时间长太多（否则 UI 卡死）。
void testTimeoutBoundsWaiting()
{
    kc::DeviceWatcher watcher;
    constexpr int kTimeoutMs = 1200;
    const RebootOutcome outcome = PostRebootWatch::await(
        watcher, QStringLiteral("系统"), kTimeoutMs);
    // 这台机器上通常没有 USB 设备可枚举，所以结局是超时；但即使有设备，
    // 也不该超过「超时 + 一个轮询间隔」。
    check(outcome.elapsedMs <= kTimeoutMs + PostRebootWatch::kPollIntervalMs + 200,
          "await must respect the requested timeout bound");
    check(outcome.kind != RebootOutcome::Kind::Cancelled,
          "without a cancel callback the outcome must not be cancelled");
}

} // namespace

int main(int argc, char** argv)
{
    QCoreApplication app(argc, argv);
    testExpectedTypeMapping();
    testTimeoutDescriptionIsHonest();
    testReachedAndCancelled();
    testExpectedTypeText();
    testCancelIsHonoredImmediately();
    testTimeoutBoundsWaiting();
    if (failures) return 1;
    std::cout << "post-reboot watch regressions passed\n";
    return 0;
}
