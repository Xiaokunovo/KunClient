#pragma once

#include "kc/devices/DeviceWatcher.h"

#include <QString>
#include <QVector>

#include <functional>

namespace swt::edl {

/// 重启后「设备是否真的到了目标模式」的判定。
///
/// 现状：rebootDevice / rebootWithBcb / enableOemUnlock 发完 <power> 就直接
/// 拆会话，日志里只能说「命令已提交」。用户实际最想知道的是「它到底起来了吗」：
///   · 重启到系统 —— 设备应重新枚举为 ADB（或至少不再是 9008）；
///   · 重启到 9008 —— 设备应重新枚举成高通 9008（此时可直接重新连接刷机）；
///   · 重启到 Recovery / FastbootD —— 应枚举为 Fastboot。
/// 没有这一步，用户只能自己看设备管理器猜。
///
/// 🔴 判定必须区分「确认到达」/「超时未到」/「被取消」三种结局。超时**不等于**
///    失败：设备可能只是慢（首次开机 / 文件系统校验），把它报成失败会误导用户
///    去做多余的复位操作。
struct RebootOutcome {
    enum class Kind {
        Reached,    ///< 在超时内观测到目标模式
        TimedOut,   ///< 超时仍未观测到（不一定是失败）
        Cancelled,  ///< 用户主动取消
    };
    Kind kind = Kind::TimedOut;
    /// 实际观测到的设备类型（Reached 时是目标类型；TimedOut 时可能为空）。
    kc::DeviceInfo observed;
    /// 已等待的毫秒数。
    int elapsedMs = 0;

    [[nodiscard]] bool reached() const { return kind == Kind::Reached; }
    /// 给用户看的一句话结论（包含超时也不等于失败这一点）。
    [[nodiscard]] QString describe(const QString& destination) const;
};

/// 重启目标 → 期望重新枚举的设备类型。
class PostRebootWatch {
public:
    /// 默认超时。首次开机比常规重启慢得多，所以给得比较宽。
    static constexpr int kDefaultTimeoutMs = 90000;

    /// 轮询间隔（设备重新枚举 + USB 栈稳定需要时间，太快只是空转）。
    static constexpr int kPollIntervalMs = 500;

    /// 目标模式对应的期望设备类型。
    static kc::DeviceType expectedType(const QString& destination);

    /// 等待设备以期望类型重新出现。
    /// @param watcher   已 start() 的 DeviceWatcher
    /// @param destination 目标名（"系统" / "9008 模式" / "Recovery" / "FastbootD"）
    /// @param timeoutMs 总超时
    /// @param cancel    取消回调（可为空）
    /// @param onProgress 每次轮询回调（已等待毫秒，可为空）
    static RebootOutcome await(kc::DeviceWatcher& watcher, const QString& destination,
                               int timeoutMs = kDefaultTimeoutMs,
                               const std::function<bool()>& cancel = nullptr,
                               const std::function<void(int)>& onProgress = nullptr);

    /// 目标名 → 期望类型的可读描述（日志用）。
    static QString expectedTypeText(const QString& destination);
};

} // namespace swt::edl
