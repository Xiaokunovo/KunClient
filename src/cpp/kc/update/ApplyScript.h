#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  ApplyScript —— 生成「云更新安装」用的 Windows 替换脚本（纯字符串，无副作用）
//
//  为什么要单独抽出来：这段脚本里有**唯一一处必须用 Windows 原生分隔符**的路径
//  （cmd 内建的 move / copy / start 都不认正斜杠）。2026-11-01 的线上事故正是
//  `applicationFilePath()` 返回 `E:/…/KunClient.exe` 被原样塞进脚本，导致：
//    客户端「下载完成并通过签名校验」→ 安装时 move 报「语法不正确」→
//    重试 60 次 → 回滚 → 用户看到「更新失败，已回滚到原版本」。
//  抽成纯函数后可以在单测里钉住「输出中不允许出现正斜杠路径」。
// ─────────────────────────────────────────────────────────────────────────────

#include <QDir>
#include <QString>
#include <QStringList>

namespace kc::update {

/// 生成更新替换脚本内容。两个路径都会先转成 Windows 原生分隔符。
/// 占位符替换用 QString::arg，避免脚本里的 %VAR% 被误伤。
inline QString buildApplyUpdateScript(const QString& currentExe,
                                      const QString& verifiedPackagePath)
{
    const QString oldExe = QDir::toNativeSeparators(currentExe);
    const QString newExe = QDir::toNativeSeparators(verifiedPackagePath);
    return QStringLiteral(
               "@echo off\r\n"
               "chcp 65001 >nul\r\n"
               "setlocal\r\n"
               "set \"OLD=%1\"\r\n"
               "set \"NEW=%2\"\r\n"
               "set \"BAK=%1.bak\"\r\n"
               "\r\n"
               "rem 等原进程退出（最多 30 秒）\r\n"
               "set /a tries=0\r\n"
               ":wait\r\n"
               "set /a tries+=1\r\n"
               "if %tries% gtr 60 goto fail\r\n"
               "move /y \"%OLD%\" \"%BAK%\" >nul 2>&1\r\n"
               "if errorlevel 1 (\r\n"
               "  ping -n 1 -w 500 127.0.0.1 >nul\r\n"
               "  goto wait\r\n"
               ")\r\n"
               "\r\n"
               "rem 放新文件\r\n"
               "copy /y \"%NEW%\" \"%OLD%\" >nul 2>&1\r\n"
               "if errorlevel 1 goto rollback\r\n"
               "\r\n"
               "start \"\" \"%OLD%\"\r\n"
               "del \"%NEW%\" >nul 2>&1\r\n"
               "start /b cmd /c del \"%~f0\" >nul 2>&1\r\n"
               "exit /b 0\r\n"
               "\r\n"
               ":rollback\r\n"
               "move /y \"%BAK%\" \"%OLD%\" >nul 2>&1\r\n"
               ":fail\r\n"
               "echo.\r\n"
               "echo 更新失败，已回滚到原版本。请到官网手动下载新版本。\r\n"
               "pause\r\n"
               "exit /b 1\r\n")
        .arg(oldExe, newExe);
}

/// 生成「等主程序退出 → 静默安装 → 重新拉起主程序」的等待脚本（安装版更新用）。
///
/// 为什么需要它：安装版走 Setup /S 静默升级，而安装器只在开头检查目标 exe 是否
/// 被占用（3.1.4 起会等待旧进程退出，但顺序仍是「谁先到谁先看」）。如果由主程序
/// 直接启动安装器，两边在赛跑。所以把顺序固定成：
///   ① 等主程序 PID 退出（文件解锁）
///   ② `start /wait` 跑静默安装（等安装器真正结束）
///   ③ 等文件落盘，启动新版本
/// 这同时解决另一个问题：以前装完没有任何人把程序拉起来，用户看到「程序消失」，
/// 既不知道装完没有，也不会自动回来。
/// 老客户端（3.1.2 / 3.1.3）不会用这个脚本，由安装器的「等退出 + 自动拉起」兜底。
///
/// 🔴 与 buildApplyUpdateScript 同一条红线：路径必须用 Windows 原生分隔符，
///    cmd 内建的 start / if exist 都不认正斜杠路径。
inline QString buildUpdateRelaunchScript(const QString& appExePath, qint64 appPid,
                                         const QString& setupPath, const QStringList& setupArgs)
{
    const QString appExe = QDir::toNativeSeparators(appExePath);
    const QString setupExe = QDir::toNativeSeparators(setupPath);

    // 每个参数单独加引号：/D= 可能带空格（默认安装目录就在 %LOCALAPPDATA% 下）。
    QString setupCmd = QStringLiteral("\"") + setupExe + QStringLiteral("\"");
    for (const QString& arg : setupArgs) {
        setupCmd += QStringLiteral(" \"") + arg + QStringLiteral("\"");
    }

    return QStringLiteral(
               "@echo off\r\n"
               "chcp 65001 >nul\r\n"
               "setlocal\r\n"
               "set \"APP=%1\"\r\n"
               "set \"APID=%2\"\r\n"
               ":waitapp\r\n"
               "tasklist /FI \"PID eq %APID%\" /NH 2>nul | find \"%APID%\" >nul\r\n"
               "if not errorlevel 1 (\r\n"
               "  ping -n 1 -w 300 127.0.0.1 >nul\r\n"
               "  goto waitapp\r\n"
               ")\r\n"
               "rem 主程序已退出、文件已解锁：静默安装并等它结束\r\n"
               "title KunClient 正在更新\r\n"
               "echo.\r\n"
               "echo  正在安装新版本，请稍候（不要关闭此窗口）...\r\n"
               "echo.\r\n"
               "start \"\" /wait %3\r\n"
               "rem 给落盘 / 收尾留时间，再启动新版本\r\n"
               "ping -n 4 -w 500 127.0.0.1 >nul\r\n"
               "echo  安装阶段结束，正在启动 KunClient...\r\n"
               "if exist \"%APP%\" start \"\" \"%APP%\"\r\n"
               "start /b cmd /c del \"%~f0\" >nul 2>&1\r\n"
               "exit /b 0\r\n")
        .arg(appExe)
        .arg(appPid > 0 ? appPid : 0)
        .arg(setupCmd);
}

} // namespace kc::update
