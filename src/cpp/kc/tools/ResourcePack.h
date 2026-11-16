#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  ResourcePack —「资源包」（platform-tools + scrcpy）的一键就位
//
//  为什么有这个文件：
//   · 首页「就绪检查」发现 platform-tools / scrcpy 缺失时，用户此前**没有**就地补齐
//     的入口 —— platform-tools 只能重新运行安装包，scrcpy 得再跑去「投屏」页点下载。
//     现在两处共用同一套「找本地 → 缺了从云端拉」实现，首页一个「下载资源包」
//     按钮就能把两个都补齐。
//   · 投屏页原先的 findScrcpyExe / findLocalScrcpy / downloadScrcpyFromCloud 是
//     匿名命名空间 / 成员函数里的私有副本，与本文件语义完全重复，已收敛到这里。
//
//  线程模型：下面所有函数都是**阻塞**的（ChunkedDownloader 内部局部 QEventLoop +
//  ZipReader 解压），只允许在 worker 线程调用；GUI 线程碰控件一律 runOnUi。
//
//  下载来源（全部实测在线，全部免签名 / 免登录）：
//    platform-tools：① 程序目录随包（本地复制）
//                    ② {ServerUrl}/api/v2/tools/<name>   （逐文件，下载量最小）
//                    ③ {ServerUrl}/assets/tools.zip      （CDN 边缘缓存）
//                    ④ {ServerUrl}/api/v2/packages/tools/file（整包二进制 API）
//    scrcpy：        ① 程序目录 / 缓存目录随包或历史下载
//                    ② {ServerUrl}/assets/scrcpy.zip     （CF 边缘缓存，首选）
//                    ③ {ServerUrl}/api/v2/packages/scrcpy（base64 JSON 兜底）
// ─────────────────────────────────────────────────────────────────────────────

#include <QString>

#include <functional>

namespace kc::tools {

/// 下载进度回调：(已下载字节, 总字节)；总长未知时 total 为 -1。
using ResourcePackProgressFn = std::function<void(qint64 received, qint64 total)>;

/// 缓存目录（跨会话保留）= ResolveCache("scrcpy", "scrcpy", "scrcpy.exe")。
QString scrcpyCacheDir();

/// 递归找 scrcpy.exe（C# Directory.GetFiles(AllDirectories) 等价）。找不到返回空。
QString findScrcpyExe(const QString& dir);

/// 本地就位的 scrcpy.exe。查找顺序（纯文件系统探测）：
///   ① 缓存目录 —— 历史云端下载 / 老版本装好的
///   ② exe/scrcpy —— 分发包把 scrcpy 解压在程序目录旁的 scrcpy/
///   ③ exe/resources/scrcpy —— 安装版把资源收进 resources 子目录的布局
///   ④ exe 根目录递归 —— 兼容老用户把 scrcpy 直接解压在程序目录任意位置
/// 四个都没有返回空 —— 才轮到云端下载。
QString findLocalScrcpy();

/// 从云端下载 scrcpy 并解压到 destDir。
/// 顺序：① 静态 zip /assets/scrcpy.zip（CF 边缘缓存、无 base64 膨胀，首选）
///      ② base64 JSON /api/v2/packages/scrcpy（老服务端 / 静态目录没放 zip 时兜底）
/// 🔴 阻塞方法。失败返回 false 并填 *error（中文，可直接展示）。
bool downloadScrcpyToDir(const QString& destDir, QString* error,
                         const ResourcePackProgressFn& onProgress = nullptr);

/// 找本地 scrcpy；找不到 → 下载到缓存目录，解压后再探测一次。
/// 成功返回 true，*outPath（可空）得到 scrcpy.exe 全路径。
/// 🔴 阻塞方法。
bool ensureScrcpy(QString* outPath, QString* error,
                  const ResourcePackProgressFn& onProgress = nullptr);

/// 平台工具（adb.exe / fastboot.exe / AdbWinApi.dll / AdbWinUsbApi.dll 四件套）：
/// 随包本地复制优先 → 云端兜底。PlatformToolsManager::ensureToolsExist 的薄封装。
/// 🔴 阻塞方法。
bool ensurePlatformTools(QString* error, const ResourcePackProgressFn& onProgress = nullptr,
                         const std::function<void(const QString&)>& log = nullptr);

struct ResourcePackResult
{
    bool toolsOk = false;        ///< 结束后 platform-tools 四件套是否齐全
    bool scrcpyOk = false;       ///< 结束后 scrcpy 是否就位
    bool toolsAttempted = false; ///< 本轮是否尝试补了平台工具（false = 本来就齐全）
    bool scrcpyAttempted = false;///< 本轮是否尝试补了 scrcpy
    QString error;               ///< 第一个失败的说明（两项都 OK 时为空）
};

/// 一次补齐：缺什么下什么。两个都齐 —— 什么都不下载，直接返回（tools/scrcpyOk=true）。
/// 🔴 阻塞方法。
ResourcePackResult ensureResourcePack(const ResourcePackProgressFn& onProgress = nullptr,
                                      const std::function<void(const QString&)>& log = nullptr);

} // namespace kc::tools
