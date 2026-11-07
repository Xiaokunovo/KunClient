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

} // namespace kc::update
