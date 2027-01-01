#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::RootFlow —— 三代「一键免解 Root / 恢复原版」流程入口
//
//  RootWorker（Lead 维护）负责：参数校验 → 建会话 → 建 Stage 目录 → 建
//  Y700Resources → 调这里的某个 run* → 清理/汇总结果。各 run* 实现只做
//  「本代特有的读分区 → 生成镜像 → 确认 → 写+回读 → 切槽 → 重启」。
//
//  写文件的约定（避免多人抢同一文件）：每个 run* 的实现放在各自独立的 .cpp，
//  由各自的 cmake/root-*-sources.cmake 引入，不要互相 include 内部结构。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/root/RootTypes.h"
#include "core/Types.h"
#include "storage/GptParser.h"

#include <QString>
#include <QVector>

#include <atomic>

namespace kc::root {

class RootEdlSession;
class Y700Resources;

/// 流程执行上下文（由 RootWorker 填好）。
struct RootContext {
    RootRequest request;
    Y700Resources* resources = nullptr;
    RootEdlSession* session = nullptr;
    RootCallbacks callbacks;
    RootResult* result = nullptr;
    std::atomic_bool* cancelled = nullptr;
    QString stageDir;                  ///< 本次会话工作目录（已创建）
    RootManagerProfile profile;        ///< 已解析的管理器 profile（RestoreOriginal 时 kind=None）
};

/// 四代 TB322FC：现场动态 Root（读 boot/init_boot/vbmeta/abl → 修补 + AVB 重签 → 按槽写入）。
bool runFourthDynamicRoot(RootContext& ctx, QString* error);

/// 四代 TB322FC：一键恢复原版（写回配套原厂 boot/init_boot/vbmeta；不装管理器）。
bool runRestoreOriginal(RootContext& ctx, QString* error);

/// 五代 TB323FU：LKM（efisp + 所选槽 init_boot）。
bool runGen5Root(RootContext& ctx, QString* error);

/// 无极 TB324ZC：ABL + efisp + 所选槽 init_boot。
bool runWujiRoot(RootContext& ctx, QString* error);

// ── 跨代共用小工具（实现放在 RootAndroid.cpp，任何 flow 都可以调用）──────────
/// 轮询 ADB，直到目标设备启动完成（sys.boot_completed == 1）或超时。
bool waitForAndroidBoot(RootContext& ctx, int timeoutMs, QString* error);

/// 用 adb 安装管理器 APK（已连接/等待设备、失败重试、签名冲突识别）。
bool installManagerApk(RootContext& ctx, QString* error);

/// 请求重启进入 Android，并等待系统启动完成（含原工具的 misc 清标记逻辑由调用方做）。
bool rebootAndWaitAndroid(RootContext& ctx, QString* error);

} // namespace kc::root
