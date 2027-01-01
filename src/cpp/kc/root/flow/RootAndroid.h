#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::RootAndroid —— Root 流程的 Android 侧辅助（等启动 / 装管理器 / 重启）
//
//  移植自 Y700Remote cold v3.2.3（.NET）：
//    · A\C.cs 的 `class c`  `A(aW, …)`：等待系统启动（10 分钟 / 2.5s 轮询）→
//      adb install -r → VERSION_DOWNGRADE / UPDATE_INCOMPATIBLE 时确认卸载重装 →
//      dumpsys versionCode 核对 → monkey 拉起；
//    · A\aV.cs 的 `av.a`：清 misc 的 boot-recovery 标记（读 1 扇区 → 清 [0,32)
//      与 [64,832) → 写 → 回读逐字节校验）→ `--reset`。
//
//  本模块自己用 kc::PlatformToolsManager 执行 `adb`（同步阻塞，跑在 worker 线程），
//  不需要 UI 参与；所有文案照原工具。
//
//  ⚠️ 与 C++ 侧上下文的差异（有意的取舍）：
//    · RootContext 没有「刷前 ADB 序列号」。原工具会要求「刷后序列号 == 刷前序列号」，
//      这里只能在发现**恰好 1 台** ADB 设备时继续；需要严格序列号校验的调用方请用
//      installManagerApkForSlot(ctx, targetSlot, expectedSerial, …) 的 4 参版本并传入
//      从 UI/RootWorker 侧记下的序列号；空串 = 不校验。
//    · RootContext 也没有 ADB 槽位事实；带 targetSlot 的版本会复核
//      `ro.boot.slot_suffix` 是否等于本次写入的目标槽（原工具的 BP.A(C,serial)）。
// ─────────────────────────────────────────────────────────────────────────────

#include "core/Types.h"
#include "kc/root/RootFlow.h"
#include "kc/root/RootTypes.h"

#include <QString>
#include <QVector>

namespace kc::root {

/// `adb devices` 的一行解析结果（纯函数，可单测）。
struct AdbDeviceEntry {
    QString serial;
    QString state; ///< device / unauthorized / offline / recovery / sideload
};

/// 解析 `adb devices` 文本（原正则 `^([^\s]+)\s+(device|unauthorized|offline|recovery|sideload)\s*$`）。
QVector<AdbDeviceEntry> parseAdbDevicesOutput(const QString& output);

/// `getprop sys.boot_completed` 输出是否为 "1"（纯函数）。
bool adbBootCompleted(const QString& getpropOutput);

/// `dumpsys package <pkg>` 输出是否含 `versionCode=<versionCode>\b`（纯函数）。
bool adbVersionCodeMatches(const QString& dumpsysOutput, int versionCode);

/// `adb install` 输出分类（纯函数）。
enum class AdbInstallOutcome {
    Success,        ///< 含 "Success"
    NeedsUninstall, ///< 含 VERSION_DOWNGRADE / UPDATE_INCOMPATIBLE（可确认后卸载重装）
    Failed,         ///< 其它失败
};
AdbInstallOutcome classifyAdbInstallOutput(const QString& output);

// ── RootFlow.h 声明的三个入口（不带序列号/目标槽，按单设备发现）─────────────
bool waitForAndroidBoot(RootContext& ctx, int timeoutMs, QString* error);
bool installManagerApk(RootContext& ctx, QString* error);
bool rebootAndWaitAndroid(RootContext& ctx, QString* error);

// ── 供各代流程使用的带参版本 ────────────────────────────────────────────────
/// 等 ADB 单设备 + `sys.boot_completed == 1`（2.5s 轮询，默认最多 10 分钟）。
/// expectedSerial 非空时要求序列号一致；managerOnly 决定超时文案。
bool waitForAndroidBootDevice(RootContext& ctx, int timeoutMs, const QString& expectedSerial,
                              bool managerOnly, QString* serial, QString* error);

/// 安装管理器 APK：等启动 →（targetSlot 非空时）复核启动槽 → install -r →
/// 版本降级/签名冲突时确认卸载重装 → versionCode 核对 → monkey 拉起。
bool installManagerApkForSlot(RootContext& ctx, const QString& targetSlot,
                              const QString& expectedSerial, QString* error);

/// 清 misc 的 boot-recovery 标记（`av.a` 的 Android 变体）：读 1 扇区 → 清
/// [0,32) 与 [64,832) → 写 → 回读逐字节校验。成功返回 true（调用方随后再
/// 请求重启；本函数不重启）。
bool clearAndroidBootFlags(RootContext& ctx, const swt::edl::PartitionInfo& miscPartition,
                           QString* error);

/// 请求重启到 Android（session.rebootToSystem）并等待系统启动完成。
bool rebootToAndroidAndWait(RootContext& ctx, QString* error);

// ── 小工具（各代流程共用）──────────────────────────────────────────────────
/// adb 参数里的路径加引号（原工具 A.b.A(path)：拒绝 " / \n / \r）。
QString quoteAdbPath(const QString& path, QString* error);

} // namespace kc::root
