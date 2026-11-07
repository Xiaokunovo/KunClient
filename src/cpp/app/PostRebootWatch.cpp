#include "app/PostRebootWatch.h"

#include <QElapsedTimer>
#include <QThread>

namespace swt::edl {

QString RebootOutcome::describe(const QString& destination) const
{
    switch (kind) {
    case Kind::Reached:
        return QStringLiteral("设备已重新出现（%1），重启成功")
            .arg(destination);
    case Kind::Cancelled:
        return QStringLiteral("已停止等待设备进入%1（重启命令已提交）").arg(destination);
    case Kind::TimedOut:
        break;
    }
    // 超时 ≠ 失败：设备慢启动和「设备真的没起来」在主机侧看起来一模一样，
    // 所以这里只陈述「没观测到」，不给出「设备没起来」的断言。
    return QStringLiteral("等待 %1 秒后仍未观测到设备进入%2。"
                          "这不代表重启未成功——首次开机 / 数据校验可能更慢；"
                          "请手动确认设备状态，或重新连接后重试")
        .arg(elapsedMs / 1000)
        .arg(destination);
}

kc::DeviceType PostRebootWatch::expectedType(const QString& destination)
{
    if (destination == QStringLiteral("9008 模式")) return kc::DeviceType::Edl9008;
    if (destination == QStringLiteral("Recovery")) return kc::DeviceType::Adb;
    if (destination == QStringLiteral("FastbootD")) return kc::DeviceType::Fastboot;
    // 回系统：ADB 是最强证据；Fastboot 也算起来了（只是没开机）。
    return kc::DeviceType::Adb;
}

QString PostRebootWatch::expectedTypeText(const QString& destination)
{
    if (destination == QStringLiteral("9008 模式")) return QStringLiteral("高通 9008");
    if (destination == QStringLiteral("Recovery")) return QStringLiteral("ADB（Recovery 已启动时通常可连）");
    if (destination == QStringLiteral("FastbootD")) return QStringLiteral("Fastboot");
    return QStringLiteral("ADB 或 Fastboot");
}

RebootOutcome PostRebootWatch::await(kc::DeviceWatcher& watcher, const QString& destination,
                                     int timeoutMs, const std::function<bool()>& cancel,
                                     const std::function<void(int)>& onProgress)
{
    RebootOutcome outcome;
    QElapsedTimer timer;
    timer.start();

    // 回系统时 ADB 与 Fastboot 都算「已经离开 EDL 并成功起来了」：
    // 有些机型解锁后会停在 fastboot，报超时会让用户以为刷坏了。
    const bool systemTarget = destination == QStringLiteral("系统");
    const kc::DeviceType primary = expectedType(destination);

    while (timer.elapsed() < timeoutMs) {
        if (cancel && cancel()) {
            outcome.kind = RebootOutcome::Kind::Cancelled;
            outcome.elapsedMs = static_cast<int>(timer.elapsed());
            return outcome;
        }

        if (!watcher.findDevicesByType(primary).isEmpty()) {
            outcome.kind = RebootOutcome::Kind::Reached;
            outcome.observed = watcher.findDevicesByType(primary).first();
            outcome.elapsedMs = static_cast<int>(timer.elapsed());
            return outcome;
        }
        if (systemTarget && !watcher.findDevicesByType(kc::DeviceType::Fastboot).isEmpty()) {
            outcome.kind = RebootOutcome::Kind::Reached;
            outcome.observed = watcher.findDevicesByType(kc::DeviceType::Fastboot).first();
            outcome.elapsedMs = static_cast<int>(timer.elapsed());
            return outcome;
        }

        if (onProgress) onProgress(static_cast<int>(timer.elapsed()));
        QThread::msleep(static_cast<unsigned long>(kPollIntervalMs));
    }

    outcome.kind = RebootOutcome::Kind::TimedOut;
    outcome.elapsedMs = static_cast<int>(timer.elapsed());
    return outcome;
}

} // namespace swt::edl
