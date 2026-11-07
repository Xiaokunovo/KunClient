#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::y700::SevenZip —— 固件压缩包解压（移植自 Y700Remote A\aN.cs / B\BI.cs）
//
//  原工具两条路：
//    ① 安装系统 7-Zip 26.03（%ProgramFiles%\7-Zip，管理员安装 + 文件 SHA256 校验）；
//    ② 解压：`7z l -slt -sccUTF-8 -p<随机> -- <包>` 先列出全部条目算总大小/做磁盘
//       空间预检与路径安全校验，再 `7z x -y -bsp1 -sccUTF-8 -p<随机> -o<输出目录> -- <包>`
//       解压（-bsp1 让进度以 "NN%" 输出），最后逐条目核对「存在 + 大小一致」。
//
//  本移植：优先用**随包便携版** 7z.exe + 7z.dll（resources/y700root/download/7zip，
//  免管理员、离线可用，manifest 校验）；找不到才回退 %ProgramFiles%\7-Zip\7z.exe。
//  「安装 7-Zip」按钮仍保留：打开随包的 7z2603-x64.exe 安装窗口，由用户点击安装。
//
//  ⚠️ 阻塞式（等 7z 进程 + 读输出），必须在后台线程调用。
// ─────────────────────────────────────────────────────────────────────────────

#include <QString>

#include <QString>
#include <QVector>

#include <atomic>
#include <functional>

namespace kc::y700 {

/// `7z l -slt -sccUTF-8` 解析出的一个条目（单测与解压流程共用）。
struct SevenZipEntry {
    QString path;      ///< 包内相对路径（原样，未规范化）
    qint64 size = 0;   ///< 文件字节数；目录为 0
    bool folder = false;
};

class SevenZip {
public:
    /// 解析 `7z l -slt` 输出（单测可直接喂文本）。
    static bool parseListing(const QString& text, QVector<SevenZipEntry>* entries,
                             QString* error);

    /// 包内相对路径安全校验：拒绝绝对路径 / 盘符 / `..` / 非法字符。
    static bool isSafeArchivePath(const QString& path, QString* error);

    /// 解析可用的 7z.exe：
    ///   随包 <资源根>/download/7zip/7z.exe（连同 7z.dll 校验）
    ///   → %ProgramFiles%\7-Zip\7z.exe（存在即可）。
    /// 失败返回空串 + error。
    static QString resolve(const QString& resourceRoot, QString* error);

    /// 打开随包 7-Zip 26.03 安装窗口（用户点击安装；不静默安装）。
    static bool launchInstaller(const QString& resourceRoot, QString* error);

    /// 解压压缩包到 outputParentDir 下新建的「解压_<时间>_<guid8>」目录。
    ///   · 先列条目：算总大小（磁盘至少再留 1 GiB）、拒绝路径穿越/非法名；
    ///   · 解压：-bsp1 输出百分比 → onProgress(0..100)；
    ///   · 完成后逐条目核对存在 + 大小一致，任一不符报错；
    ///   · outDir 返回实际解压目录。
    static bool extract(const QString& resourceRoot, const QString& archivePath,
                        const QString& outputParentDir, std::atomic_bool* cancelled,
                        const std::function<void(int)>& onProgress,
                        const std::function<void(const QString&)>& log,
                        QString* outDir, QString* error);

    /// 默认解压父目录：<exe 目录>\Y700Downloads\extracted。
    static QString defaultOutputDir();
};

} // namespace kc::y700
