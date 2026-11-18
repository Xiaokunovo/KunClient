#pragma once

#include <string>

// ─────────────────────────────────────────────────────────────────────────────
//  cmdline —— 安装器命令行解析（纯函数，无 Win32 依赖，可单测）
//
//  参数口径（Windows 安装器的通用约定，用户在 README 里看到的就是这一套）：
//
//    无参数              简易安装向导（默认路径 / 可选桌面快捷方式 / 安装按钮）
//    /S  /SILENT         静默安装（自动更新调这个），不弹任何窗口
//    /D=<路径>           指定安装目录。**必须是最后一个参数**，且 `/D=` 后一直到
//                        行尾都算路径（路径里可以有空格、甚至可以有 `/`）。
//                        这是 NSIS/Inno 沿用多年的约定，用户/脚本都按这个写。
//    /UNINSTALL          卸载（删安装目录、快捷方式、HKCU 注册表项；保留用户数据）
//    /DESKTOP /NODESKTOP 是否创建桌面快捷方式（默认 /DESKTOP）
//    /NOSTARTMENU        不创建开始菜单快捷方式（默认创建）
//    /ALLUSERS           预留：装到 Program Files 并提权（**当前未实现**，明确报错）
//    /FROMTEMP           内部使用：卸载器已把自己搬到 %TEMP%，不需要再搬一次
//    /NOLAUNCH           内部使用：静默升级装完后不要自动启动程序
//                        （新客户端自己用等待脚本负责重启，避免双开）
//    /HELP  /?           打印用法
//
//  为什么 `/D=` 必须最后：路径本身可以含空格，没有引号约定时只能靠「读到行尾」
//  界定。这也意味着 `/D=C:\a /S` 会把 `\a /S` 整段当路径 —— 这是与 NSIS 一致的
//  行为（NSIS 文档明确写 `/D` 必须最后），不是 bug。
//
//  解析器不做任何 I/O，也不看系统状态，所以能被单测穷举（见 InstallerTest.cpp）。
// ─────────────────────────────────────────────────────────────────────────────

namespace kc::installer {

enum class Mode {
    Wizard,    ///< 无参数：简易界面
    Uninstall, ///< /UNINSTALL：卸载
    Help,      ///< /HELP /?：用法
};
//  注意：静默**不是** Mode 的一个值。`/S` 与安装/卸载是两个正交的维度
//  （`/S` = 静默安装，`/UNINSTALL /S` = 静默卸载），所以它记在 Options::silent。

struct Options {
    Mode mode = Mode::Wizard;
    /// `/D=` 指定的安装目录（UTF-8）。空 = 用默认 `%LOCALAPPDATA%\Programs\KunClient`。
    std::string installDir;
    bool desktopShortcut = true;
    bool startMenuShortcut = true;
    /// `/S` 或 `/SILENT` 出现过。**与 mode 正交**：
    /// `/S` 单用 = 静默安装；`/UNINSTALL /S` = 静默卸载。所以这里独立记一个
    /// 布尔，而不是把 mode 直接改成 Silent —— 否则「卸载 + 静默」无从表达。
    bool silent = false;
    /// `/FROMTEMP`：卸载器已经把自己复制到 %TEMP% 并重新启动过，不要再来一次。
    /// 内部参数，不写进用户文档（会出现在任务管理器命令行里，能看懂就够了）。
    bool fromTemp = false;
    /// `/NOLAUNCH`：静默升级成功后**不要**自动启动 KunClient。
    /// 新客户端用等待脚本自己拉起新版本（脚本还要负责确认版本/清理），
    /// 如果安装器也启动一次就会双开。旧客户端不传这个参数，靠安装器兜底拉起。
    bool noLaunch = false;
    /// 解析失败的原因（中文）。非空时应该显示用法并退出，**不要**继续安装。
    std::string error;
};

/// 解析命令行（**不含** argv[0]，即传入 argc-1 / argv+1）。
/// 未知参数一律报错 —— 静默安装是自动更新调用的，参数写错时「装作没事继续装」
/// 会把用户的机器装成半截，不如直接失败。
Options parseCommandLine(int argc, const char* const* argv);

/// 卸载器识别的参数：只需知道是不是 `/UNINSTALL`（卸载 stub 只有一个功能）。
bool isUninstallInvocation(int argc, const char* const* argv);

} // namespace kc::installer
