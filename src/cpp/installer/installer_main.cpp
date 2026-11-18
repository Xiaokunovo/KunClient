// ═════════════════════════════════════════════════════════════════════════════
//  KunClient 安装器 / 卸载器（原生 Win32，不依赖 Qt）
//
//  为什么不用 NSIS / 7z：
//    · 用户明确要求「不要用 7z」（任何形式）。
//    · 本机的 makensis.exe 会被杀软在写入时删除，NSIS 这条路走不通。
//    · 要求「真单文件」：安装器本身不得依赖任何第三方 DLL，所以不能挂 Qt。
//  于是安装器是一个纯 Win32 程序，payload 用 zstd 压缩后**追加到本 exe 末尾**。
//  zstd 由 libzstd.a 静态链入（MSYS2 自带，见 CMake 里的查找逻辑）。
//
// ── 内嵌 payload 容器格式（详细规格在 payload_embed.h 的 §1/§2）──────────────
//    [ stub 的 PE 镜像 ][ 容器 ][ footer 24B ]
//    容器 = "KCINST01" | u32 version | u32 fileCount | u32 flags | u32 reserved
//           | fileCount × TOC{u32 pathLen, u32 reserved, u64 rawSize,
//                              u64 packedSize, u64 dataOffset}
//           | 路径表（UTF-8，`/` 分隔，首尾相接、无 NUL）
//           | 数据区（每个文件一段独立 zstd 帧）
//    footer = "KCINSTF1" | u64 payloadOffset | u64 payloadSize
//    全小端、无对齐填充；文件按路径字节序升序（打包结果可复现）。
//
// ── 命令行（详见 cmdline.h 的表格）──────────────────────────────────────────
//    无参数                 简易安装向导
//    /S  /SILENT            静默安装（自动更新调这个），不弹任何窗口
//    /D=<路径>              指定安装目录，**必须是最后一个参数**
//    /UNINSTALL             卸载（删安装目录 / 快捷方式 / HKCU 注册表项）
//    /DESKTOP /NODESKTOP    是否创建桌面快捷方式（默认创建）
//    /NOSTARTMENU           不创建开始菜单快捷方式
//    /HELP  /?              用法
//  安装位置默认 %LOCALAPPDATA%\Programs\KunClient —— **永不提权**：
//  只写 HKCU，全程没有 UAC 提示。这是「双击即装」的前提。
//
// ── 🔴 zip-slip（目录穿越）防护 ────────────────────────────────────────────
//  容器是不可信输入。解压前**全量**校验每条路径（payload_embed.h §3）：
//    ① 拒绝绝对路径与 UNC（以 `/` 或 `\` 开头 —— UNC 就是两个反斜杠开头）；
//    ② 拒绝盘符 / 任何 `:`（含 NTFS 备用数据流 `a.txt:bs`）；
//    ③ 拒绝 `..` 与 `.` 段 —— Windows 上 `/` 和 `\` **都是**分隔符，所以先统一
//       再按段判定；只查 `/` 的实现会被 `..\..\evil` 绕过，这是此类安装器最经典
//       的漏洞（zip-slip / CVE-2020-… 一类的根源）；
//    ④ 拒绝空段（`a//b`、`a/`）与段尾的点/空格（`".. "` 会被 Win32 裁成 `..`）；
//    ⑤ 拒绝保留设备名（CON/NUL/COM1…）；
//    ⑥ 拒绝控制字符与 `<>"|?*`。
//  落地时还有第二道**物理**防线：目标路径必须是「安装根 + 分隔符」开头（大小写
//  不敏感比较），并且逐级建目录时拒绝已存在的重解析点（junction/符号链接）——
//  否则别人预先在安装目录里放一个指向 C:\Windows 的 junction 就能骗我们写出去。
//  且有任意一条路径不合法 → **整包拒绝，一个文件都不写**（不是跳过错的那条）。
//
// ── 卸载边界 ────────────────────────────────────────────────────────────────
//  只删「安装目录 + 两个快捷方式 + HKCU 的卸载项」。用户配置一律保留：
//    %LOCALAPPDATA%\KunClientState（登录态/设置/日志）
//    %LOCALAPPDATA%\KunClient、%APPDATA%\KunClient（历史配置，仅兼容读取）
//  删除安装目录前还会校验「这确实是 KunClient 的安装目录」（存在 KunClient.exe
//  或 uninstall.exe），避免注册表里 InstallLocation 被改坏时误删无关目录。
// ═════════════════════════════════════════════════════════════════════════════

#include "cmdline.h"
#include "payload_embed.h"

#ifndef WIN32_LEAN_AND_MEAN
#  define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#  define NOMINMAX
#endif
#ifndef _WIN32_WINNT
#  define _WIN32_WINNT 0x0A00 // Win10+；SHGetKnownFolderPath / RegDeleteTreeW 需要
#endif
#include <windows.h>

#include <commctrl.h>
#include <objbase.h>
#include <process.h>
#include <shellapi.h>
#include <shlobj.h>
#include <shlwapi.h>

#include <algorithm>
#include <cstdio>
#include <cwchar>
#include <string>
#include <vector>

#ifndef KC_SETUP_VERSION
#  define KC_SETUP_VERSION "0.0.0"
#endif

// ── 为什么安装器自己就是卸载器 ────────────────────────────────────────────────
//  安装目录里必须有一个 uninstall.exe（UninstallString 指向它）。两个选择：
//    a) 再编一个「只做卸载」的 exe —— 等于把同一套删除逻辑/自我保护写两遍，只改
//       了一边就是事故；
//    b) **把安装器自己减掉 payload 再复制成 uninstall.exe** —— 一份代码、一份
//       行为，卸载器天然知道怎么搬走自己再删目录。
//  选 b。没有 payload 的副本约 500 KB（安装包本体 30 MB 不会白躺在用户目录里），
//  而且它靠**自己的文件名**判断默认行为：叫 uninstall.exe 时无参数即卸载。
//  这就避免了「双击卸载器弹出安装向导」这种荒唐事。

namespace {

using kc::installer::Mode;
using kc::installer::Options;
using kc::installer::ProgressSink;

// ── 常量 ────────────────────────────────────────────────────────────────────

constexpr wchar_t kAppName[] = L"KunClient";
constexpr wchar_t kAppExe[] = L"KunClient.exe";
constexpr wchar_t kUninstallExe[] = L"uninstall.exe";
constexpr wchar_t kPublisher[] = L"KunAwa";
constexpr wchar_t kUninstallKey[] =
    L"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\KunClient";
/// 静默模式下失败/成功都不弹窗，但要留日志（排障全靠它）。
constexpr wchar_t kLogFileName[] = L"KunClient-Setup.log";

// 控件 ID（窗口消息用）。
enum : int {
    IDC_DIR_LABEL = 1001,
    IDC_DIR_EDIT,
    IDC_BROWSE,
    IDC_DESKTOP,
    IDC_STARTMENU,
    IDC_RUN,
    IDC_PROGRESS,
    IDC_STATUS,
    IDC_INSTALL,
    IDC_CANCEL,
};

// 自绘消息（工作线程 → UI 线程）。
constexpr UINT WM_APP_PROGRESS = WM_APP + 1;
constexpr UINT WM_APP_FINISHED = WM_APP + 2;

// ── 小工具 ──────────────────────────────────────────────────────────────────

std::wstring joinPath(const std::wstring& left, const std::wstring& right)
{
    if (left.empty()) return right;
    std::wstring result = left;
    if (result.back() != L'\\' && result.back() != L'/') result.push_back(L'\\');
    result += right;
    return result;
}

/// 归一化用户给的目录：**统一成 Windows 原生分隔符**并去掉尾部分隔符。
///
/// 🔴 正斜杠必须转成反斜杠，这不是洁癖：
///   · `%LOCALAPPDATA%` 之类的路径我们从 Win32 拿到的是 `\`，而用户从别处
///     复制来的（Git Bash / 资源管理器地址栏 / 脚本）常常是 `E:/foo`。
///   · 混合分隔符会让注册表里的 `InstallLocation` 变成 `E:/foo`，而
///     `UninstallString` 因为是拼出来的就是 `E:/foo\uninstall.exe` —— 同一条
///     记录里两种分隔符并存，人看着困惑，脚本按前缀匹配时更容易出错。
///     （这个坑与 kc/update/UpdateService.cpp 里「cmd 不认正斜杠路径」是同一类，
///      那边栽过一次真实事故。）
///   · 顺带把 `\\` 折叠、`.` 段交给系统解析（fullPathW 那步）。
std::wstring normalizeDirPath(std::wstring path)
{
    for (wchar_t& ch : path) {
        if (ch == L'/') ch = L'\\';
    }
    // 折叠连续分隔符（`E:\\foo` / `E:\\\\foo`）。注意保留开头的 `\\`（UNC）。
    const bool unc = path.size() >= 2 && path[0] == L'\\' && path[1] == L'\\';
    std::wstring collapsed;
    collapsed.reserve(path.size());
    for (wchar_t ch : path) {
        if (ch == L'\\' && !collapsed.empty() && collapsed.back() == L'\\') continue;
        collapsed.push_back(ch);
    }
    if (unc && collapsed.size() >= 2 && collapsed[1] == L'\\') {
        // 上面折叠把 UNC 的开头 `\\` 也折成了一个 `\`，补回来。
        collapsed.insert(collapsed.begin(), L'\\');
    }

    while (collapsed.size() > 3 && collapsed.back() == L'\\') collapsed.pop_back();
    // 保留 "C:\" 这种根路径的尾分隔符。
    if (collapsed.size() == 2 && collapsed[1] == L':') collapsed.push_back(L'\\');
    return collapsed;
}

bool fileExists(const std::wstring& path)
{
    const DWORD attributes = GetFileAttributesW(path.c_str());
    return attributes != INVALID_FILE_ATTRIBUTES && (attributes & FILE_ATTRIBUTE_DIRECTORY) == 0;
}

std::wstring toUtf16(const std::string& utf8)
{
    std::wstring out;
    if (!kc::installer::utf8ToWide(utf8, &out)) return {};
    return out;
}

std::string toUtf8(const std::wstring& wide)
{
    std::string out;
    if (!kc::installer::wideToUtf8(wide, &out)) return {};
    return out;
}

/// 已知文件夹（FOLDERID_*）。失败返回空串 —— 调用方必须处理（文件夹重定向、
/// 受限 token 等场景都可能失败）。
std::wstring knownFolder(REFKNOWNFOLDERID id)
{
    PWSTR raw = nullptr;
    if (FAILED(SHGetKnownFolderPath(id, KF_FLAG_CREATE, nullptr, &raw)) || raw == nullptr) {
        return {};
    }
    std::wstring result(raw);
    CoTaskMemFree(raw);
    return normalizeDirPath(result);
}

std::wstring localAppDataDir()
{
    return knownFolder(FOLDERID_LocalAppData);
}

/// %XXX% 展开（包 SHGetKnownFolderPath 的兜底通道）。空/失败返回空串。
std::wstring expandEnv(const std::wstring& pattern)
{
    const DWORD size = ExpandEnvironmentStringsW(pattern.c_str(), nullptr, 0);
    if (size <= 1) return {};
    std::wstring buffer(size, L'\0');
    const DWORD written = ExpandEnvironmentStringsW(pattern.c_str(), buffer.data(), static_cast<DWORD>(buffer.size()));
    if (written == 0) return {};
    if (!buffer.empty() && buffer.back() == L'\0') buffer.pop_back();
    return normalizeDirPath(buffer);
}

/// 开始菜单 Programs 目录。knownFolder 失败时用 %APPDATA% 兜底（Windows 固定布局）。
std::wstring programsFolder()
{
    std::wstring programs = knownFolder(FOLDERID_Programs);
    if (!programs.empty()) return programs;
    programs = expandEnv(L"%APPDATA%\\Microsoft\\Windows\\Start Menu\\Programs");
    return programs;
}

/// 桌面目录。knownFolder 失败时用 %USERPROFILE%\Desktop 兜底。
std::wstring desktopFolder()
{
    std::wstring desktop = knownFolder(FOLDERID_Desktop);
    if (!desktop.empty()) return desktop;
    desktop = expandEnv(L"%USERPROFILE%\\Desktop");
    return desktop;
}

std::wstring defaultInstallDir()
{
    const std::wstring local = localAppDataDir();
    if (local.empty()) return {}; // 调用方报错：绝不猜一个可能不可写的位置
    return joinPath(joinPath(local, L"Programs"), kAppName);
}

std::wstring exePath()
{
    std::wstring buffer(MAX_PATH, L'\0');
    for (;;) {
        const DWORD written =
            GetModuleFileNameW(nullptr, buffer.data(), static_cast<DWORD>(buffer.size()));
        if (written == 0) return {};
        if (written < buffer.size()) {
            buffer.resize(written);
            return buffer;
        }
        // 路径比缓冲区长：翻倍重试（MAX_PATH 不是硬上限）。
        buffer.resize(buffer.size() * 2);
    }
}

std::wstring directoryOf(const std::wstring& path)
{
    const std::wstring::size_type slash = path.find_last_of(L"\\/");
    if (slash == std::wstring::npos) return {};
    return path.substr(0, slash);
}

std::wstring tempDir()
{
    wchar_t buffer[MAX_PATH + 1] = {};
    const DWORD written = GetTempPathW(MAX_PATH, buffer);
    if (written == 0 || written > MAX_PATH) return L".";
    return normalizeDirPath(std::wstring(buffer, written));
}

/// 追加日志到 %TEMP%\KunClient-Setup.log。
/// 静默安装（自动更新）出问题时，用户能看到的就是这个文件 —— 所以它必须
/// **不依赖任何前置条件**：目录不存在就跳过写，绝不因为写日志失败而中止安装。
void logLine(const std::wstring& text)
{
    const std::wstring path = joinPath(tempDir(), kLogFileName);
    HANDLE handle = CreateFileW(path.c_str(), FILE_APPEND_DATA,
                                FILE_SHARE_READ | FILE_SHARE_WRITE, nullptr, OPEN_ALWAYS,
                                FILE_ATTRIBUTE_NORMAL, nullptr);
    if (handle == INVALID_HANDLE_VALUE) return;

    SYSTEMTIME now{};
    GetLocalTime(&now);
    wchar_t stamp[64] = {};
    swprintf(stamp, 64, L"[%04u-%02u-%02u %02u:%02u:%02u] ", now.wYear, now.wMonth,
             now.wDay, now.wHour, now.wMinute, now.wSecond);

    std::wstring line = std::wstring(stamp) + text + L"\r\n";
    const std::string utf8 = toUtf8(line);
    // 日志按 UTF-8 落盘：用户机器上是中文路径/中文错误消息，ANSI 会变乱码。
    if (!utf8.empty()) {
        DWORD written = 0;
        WriteFile(handle, utf8.data(), static_cast<DWORD>(utf8.size()), &written, nullptr);
    }
    CloseHandle(handle);
}

/// 记录错误（日志 + 可选弹窗）。静默模式下**不弹窗** —— 自动更新在后台跑，
/// 弹个框出来反而像病毒。
void reportError(const std::wstring& message, bool silent)
{
    logLine(std::wstring(L"错误: ") + message);
    if (silent) return;
    MessageBoxW(nullptr, message.c_str(), L"KunClient 安装程序", MB_ICONERROR | MB_OK);
}

// ── 进程检查 ────────────────────────────────────────────────────────────────

/// 目标程序是否正在运行（决定能不能覆盖文件）。
/// 用「以写权限打开 exe」来判断：比枚举进程可靠（同名进程可能是别的目录的），
/// 而且正好回答了真正关心的问题 —— 这个文件能不能被替换。
bool isFileLocked(const std::wstring& path)
{
    if (!fileExists(path)) return false;
    HANDLE handle = CreateFileW(path.c_str(), GENERIC_WRITE, 0, nullptr, OPEN_EXISTING,
                                FILE_ATTRIBUTE_NORMAL, nullptr);
    if (handle == INVALID_HANDLE_VALUE) {
        const DWORD code = GetLastError();
        // 拒绝访问（权限）不等于被占用，别误报成「请关闭程序」。
        return code == ERROR_SHARING_VIOLATION || code == ERROR_LOCK_VIOLATION;
    }
    CloseHandle(handle);
    return false;
}

// ── 递归删除 ────────────────────────────────────────────────────────────────

/// 递归删除目录。**绝不跟随重解析点**：遇到 junction / 符号链接时只删链接本身
/// （RemoveDirectoryW 对链接就是删链接），不枚举进去 —— 否则一个指向 C:\Windows
/// 的 junction 会让我们把系统目录当子树删掉。
bool removeTree(const std::wstring& path, std::wstring* error)
{
    const DWORD attributes = GetFileAttributesW(path.c_str());
    if (attributes == INVALID_FILE_ATTRIBUTES) {
        const DWORD code = GetLastError();
        if (code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND) return true;
        if (error) *error = L"无法读取路径属性：" + path;
        return false;
    }

    if ((attributes & FILE_ATTRIBUTE_DIRECTORY) == 0) {
        // 只读文件要先去掉只读位，否则 DeleteFile 会失败。
        SetFileAttributesW(path.c_str(), attributes & ~FILE_ATTRIBUTE_READONLY);
        if (DeleteFileW(path.c_str()) == 0 && GetLastError() != ERROR_FILE_NOT_FOUND) {
            if (error) *error = L"无法删除文件：" + path;
            return false;
        }
        return true;
    }

    // 重解析点：只删链接本身，绝不递归。
    if ((attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
        if (RemoveDirectoryW(path.c_str()) == 0 && GetLastError() != ERROR_FILE_NOT_FOUND) {
            if (error) *error = L"无法删除目录链接：" + path;
            return false;
        }
        return true;
    }

    const std::wstring pattern = joinPath(path, L"*");
    WIN32_FIND_DATAW findData{};
    HANDLE find = FindFirstFileW(pattern.c_str(), &findData);
    if (find != INVALID_HANDLE_VALUE) {
        bool failed = false;
        std::wstring failure;
        do {
            const std::wstring name = findData.cFileName;
            if (name == L"." || name == L"..") continue;
            const std::wstring child = joinPath(path, name);
            if (!removeTree(child, &failure)) {
                failed = true;
                break;
            }
        } while (FindNextFileW(find, &findData) != 0);
        FindClose(find);
        if (failed) {
            if (error) *error = failure;
            return false;
        }
    }

    if (RemoveDirectoryW(path.c_str()) == 0 && GetLastError() != ERROR_FILE_NOT_FOUND) {
        if (error) *error = L"无法删除目录：" + path;
        return false;
    }
    return true;
}

// ── 注册表（HKCU，免提权）───────────────────────────────────────────────────

bool writeRegistryString(HKEY root, const std::wstring& subKey, const wchar_t* name,
                         const std::wstring& value)
{
    HKEY key = nullptr;
    if (RegCreateKeyExW(root, subKey.c_str(), 0, nullptr, 0, KEY_SET_VALUE, nullptr, &key,
                        nullptr)
        != ERROR_SUCCESS) {
        return false;
    }
    const DWORD bytes = static_cast<DWORD>((value.size() + 1) * sizeof(wchar_t));
    const LONG result = RegSetValueExW(key, name, 0, REG_SZ,
                                       reinterpret_cast<const BYTE*>(value.c_str()), bytes);
    RegCloseKey(key);
    return result == ERROR_SUCCESS;
}

bool writeRegistryDword(HKEY root, const std::wstring& subKey, const wchar_t* name,
                        DWORD value)
{
    HKEY key = nullptr;
    if (RegCreateKeyExW(root, subKey.c_str(), 0, nullptr, 0, KEY_SET_VALUE, nullptr, &key,
                        nullptr)
        != ERROR_SUCCESS) {
        return false;
    }
    const LONG result = RegSetValueExW(key, name, 0, REG_DWORD,
                                       reinterpret_cast<const BYTE*>(&value), sizeof(value));
    RegCloseKey(key);
    return result == ERROR_SUCCESS;
}

/// 写「应用和功能」里能看到的卸载项。全部落在 HKCU —— 所以**不会**弹 UAC，
/// 也不需要管理员权限（HKLM 版本才需要）。
bool writeUninstallEntries(const std::wstring& installDir, std::uint64_t estimatedBytes,
                           std::wstring* error)
{
    const std::wstring exe = joinPath(installDir, kAppExe);
    const std::wstring uninstall = joinPath(installDir, kUninstallExe);
    // 带引号的命令行：路径里几乎一定含空格（%LOCALAPPDATA%\Programs 还好，
    // 但自定义目录常见空格），不加引号会被 CreateProcess 按空格切断。
    const std::wstring uninstallCmd = L"\"" + uninstall + L"\" /UNINSTALL";
    const std::wstring quietCmd = L"\"" + uninstall + L"\" /UNINSTALL /S";

    SYSTEMTIME now{};
    GetLocalTime(&now);
    wchar_t installDate[16] = {};
    swprintf(installDate, 16, L"%04u%02u%02u", now.wYear, now.wMonth, now.wDay);

    bool ok = true;
    ok = writeRegistryString(HKEY_CURRENT_USER, kUninstallKey, L"DisplayName", kAppName) && ok;
    ok = writeRegistryString(HKEY_CURRENT_USER, kUninstallKey, L"DisplayVersion",
                             L"" KC_SETUP_VERSION) && ok;
    ok = writeRegistryString(HKEY_CURRENT_USER, kUninstallKey, L"Publisher", kPublisher) && ok;
    ok = writeRegistryString(HKEY_CURRENT_USER, kUninstallKey, L"InstallLocation",
                             installDir) && ok;
    ok = writeRegistryString(HKEY_CURRENT_USER, kUninstallKey, L"UninstallString",
                             uninstallCmd) && ok;
    ok = writeRegistryString(HKEY_CURRENT_USER, kUninstallKey, L"QuietUninstallString",
                             quietCmd) && ok;
    ok = writeRegistryString(HKEY_CURRENT_USER, kUninstallKey, L"DisplayIcon", exe) && ok;
    ok = writeRegistryString(HKEY_CURRENT_USER, kUninstallKey, L"InstallDate",
                             installDate) && ok;
    ok = writeRegistryDword(HKEY_CURRENT_USER, kUninstallKey, L"NoModify", 1) && ok;
    ok = writeRegistryDword(HKEY_CURRENT_USER, kUninstallKey, L"NoRepair", 1) && ok;
    if (estimatedBytes > 0) {
        const DWORD kb = static_cast<DWORD>(
            std::min<std::uint64_t>(estimatedBytes / 1024, 0xFFFFFFFFull));
        ok = writeRegistryDword(HKEY_CURRENT_USER, kUninstallKey, L"EstimatedSize", kb) && ok;
    }
    if (!ok && error) *error = L"写入注册表失败（HKCU\\...\\Uninstall\\KunClient）";
    return ok;
}

/// 从注册表读安装目录（卸载时没给 /D= 就用它）。
std::wstring readInstallLocation()
{
    HKEY key = nullptr;
    if (RegOpenKeyExW(HKEY_CURRENT_USER, kUninstallKey, 0, KEY_QUERY_VALUE, &key)
        != ERROR_SUCCESS) {
        return {};
    }
    wchar_t buffer[MAX_PATH * 2] = {};
    DWORD bytes = sizeof(buffer) - sizeof(wchar_t);
    DWORD type = 0;
    const LONG result = RegQueryValueExW(key, L"InstallLocation", nullptr, &type,
                                         reinterpret_cast<BYTE*>(buffer), &bytes);
    RegCloseKey(key);
    if (result != ERROR_SUCCESS || type != REG_SZ) return {};
    return normalizeDirPath(std::wstring(buffer));
}

void removeUninstallEntries()
{
    // RegDeleteTree 递归删整棵子树（Win Vista+）。失败不致命：卸载的主体是文件，
    // 留一个空注册表项最多是「应用和功能」里多一行，不该让卸载失败。
    RegDeleteTreeW(HKEY_CURRENT_USER, kUninstallKey);
}

// ── 快捷方式 ────────────────────────────────────────────────────────────────

/// 把 .lnk 完整写一遍。任何一步失败都返回带 stage 与 HRESULT 的原因字符串；
/// 成功返回空串。
std::wstring createShortcut(const std::wstring& lnkPath, const std::wstring& target,
                            const std::wstring& workingDir, const std::wstring& description)
{
    const auto hexHr = [](HRESULT hr) {
        wchar_t buf[16] = {};
        swprintf(buf, 16, L"0x%08X",
                 static_cast<unsigned>(static_cast<unsigned long long>(hr) & 0xffffffffull));
        return std::wstring(buf);
    };
    const auto fail = [&hexHr](const wchar_t* stage, HRESULT hr) -> std::wstring {
        return std::wstring(stage) + L" 失败（" + hexHr(hr) + L"）";
    };

    IShellLinkW* link = nullptr;
    HRESULT hr = CoCreateInstance(CLSID_ShellLink, nullptr, CLSCTX_INPROC_SERVER,
                                  IID_IShellLinkW, reinterpret_cast<void**>(&link));
    if (FAILED(hr) || link == nullptr) return fail(L"CoCreateInstance(ShellLink)", hr);

    hr = link->SetPath(target.c_str());
    if (FAILED(hr)) { link->Release(); return fail(L"SetPath", hr); }
    hr = link->SetWorkingDirectory(workingDir.c_str());
    if (FAILED(hr)) { link->Release(); return fail(L"SetWorkingDirectory", hr); }
    hr = link->SetDescription(description.c_str());
    if (FAILED(hr)) { link->Release(); return fail(L"SetDescription", hr); }
    hr = link->SetIconLocation(target.c_str(), 0);
    if (FAILED(hr)) { link->Release(); return fail(L"SetIconLocation", hr); }
    hr = link->SetShowCmd(SW_SHOWNORMAL);
    if (FAILED(hr)) { link->Release(); return fail(L"SetShowCmd", hr); }

    IPersistFile* file = nullptr;
    hr = link->QueryInterface(IID_IPersistFile, reinterpret_cast<void**>(&file));
    if (FAILED(hr) || file == nullptr) {
        link->Release();
        return fail(L"QueryInterface(IPersistFile)", hr);
    }
    hr = file->Save(lnkPath.c_str(), TRUE);
    file->Release();
    link->Release();
    if (FAILED(hr)) return fail(L"Save", hr);
    return {};
}

/// 开始菜单快捷方式路径：<Programs>\KunClient.lnk（Programs 解析失败走 %APPDATA% 兜底）
std::wstring startMenuLinkPath()
{
    const std::wstring programs = programsFolder();
    if (programs.empty()) return {};
    return joinPath(programs, std::wstring(kAppName) + L".lnk");
}

std::wstring desktopLinkPath()
{
    const std::wstring desktop = desktopFolder();
    if (desktop.empty()) return {};
    return joinPath(desktop, std::wstring(kAppName) + L".lnk");
}

/// 快捷方式创建失败**不算**安装失败：目标机器上文件夹可能被组策略重定向甚至
/// 不可写，但程序本体已经装好了，用户从安装目录也能启动。
/// 返回问题摘要：全部成功则空；否则每行一条是人类可读的失败项——
/// 驱动 installThread 在 GUI 完成时弹出警告（静默模式只进日志）。
std::wstring createShortcuts(const std::wstring& installDir, bool desktop, bool startMenu)
{
    const std::wstring exe = joinPath(installDir, kAppExe);
    const std::wstring workingDir = installDir;
    const wchar_t* const description = L"KunClient 刷机工具";
    std::wstring problems;

    const auto one = [&](bool wanted, const wchar_t* what, std::wstring (*pathFn)()) {
        if (!wanted) return;
        const std::wstring lnk = pathFn();
        if (lnk.empty()) {
            problems += what + std::wstring(L"：无法定位目录（SHGetKnownFolderPath 与环境变量兜底都失败）\n");
            logLine(std::wstring(L"警告: ") + what + L" 目录解析失败");
            return;
        }
        std::wstring why = createShortcut(lnk, exe, workingDir, description);
        if (!why.empty()) {
            // 瞬态占用（杀软/索引服务锁住 .lnk）常见——再试一次
            Sleep(250);
            why = createShortcut(lnk, exe, workingDir, description);
        }
        if (why.empty()) {
            logLine(std::wstring(L"创建快捷方式: ") + lnk);
            return;
        }
        problems += what + std::wstring(L"：") + why + L"\n";
        logLine(std::wstring(L"警告: ") + what + L" " + why);
    };

    one(startMenu, L"开始菜单快捷方式", &startMenuLinkPath);
    one(desktop, L"桌面快捷方式", &desktopLinkPath);
    return problems;
}

void removeShortcuts()
{
    const std::wstring startLnk = startMenuLinkPath();
    if (!startLnk.empty()) DeleteFileW(startLnk.c_str());
    const std::wstring deskLnk = desktopLinkPath();
    if (!deskLnk.empty()) DeleteFileW(deskLnk.c_str());
}

// ── 内嵌 payload 的定位与读取 ───────────────────────────────────────────────

/// 把自己（当前 exe）整个 mmap 进来。payload 可能 30 MB+，mmap 避免一次
/// 30 MB 的堆拷贝，也让「定位失败」不需要先把文件读完才知道。
class SelfImage
{
public:
    SelfImage() = default;
    ~SelfImage()
    {
        if (m_view) UnmapViewOfFile(m_view);
        if (m_map) CloseHandle(m_map);
        if (m_file != INVALID_HANDLE_VALUE) CloseHandle(m_file);
    }
    SelfImage(const SelfImage&) = delete;
    SelfImage& operator=(const SelfImage&) = delete;

    bool open(std::wstring* error)
    {
        const std::wstring path = exePath();
        if (path.empty()) {
            if (error) *error = L"无法定位安装器自身路径";
            return false;
        }
        m_file = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
                             FILE_ATTRIBUTE_NORMAL, nullptr);
        if (m_file == INVALID_HANDLE_VALUE) {
            if (error) *error = L"无法打开安装器自身文件";
            return false;
        }
        LARGE_INTEGER size{};
        if (GetFileSizeEx(m_file, &size) == 0 || size.QuadPart <= 0) {
            if (error) *error = L"无法读取安装器大小";
            return false;
        }
        if (static_cast<std::uint64_t>(size.QuadPart) > kc::installer::kMaxImageSize) {
            if (error) *error = L"安装器文件异常巨大，拒绝加载";
            return false;
        }
        m_map = CreateFileMappingW(m_file, nullptr, PAGE_READONLY, 0, 0, nullptr);
        if (m_map == nullptr) {
            if (error) *error = L"无法映射安装器文件";
            return false;
        }
        m_view = MapViewOfFile(m_map, FILE_MAP_READ, 0, 0, 0);
        if (m_view == nullptr) {
            if (error) *error = L"无法映射安装器文件";
            return false;
        }
        m_size = static_cast<std::size_t>(size.QuadPart);
        return true;
    }

    const std::uint8_t* data() const { return static_cast<const std::uint8_t*>(m_view); }
    std::size_t size() const { return m_size; }

    /// 定位内嵌 payload；不是带 payload 的镜像时返回 false 并说明原因。
    bool payload(std::size_t* offset, std::size_t* length, std::wstring* error) const
    {
        std::string reason;
        if (!kc::installer::locatePayload(data(), m_size, offset, length, &reason)) {
            if (error) *error = reason.empty() ? L"安装包数据缺失" : toUtf16(reason);
            return false;
        }
        return true;
    }

private:
    HANDLE m_file = INVALID_HANDLE_VALUE;
    HANDLE m_map = nullptr;
    void* m_view = nullptr;
    std::size_t m_size = 0;
};

// ── 安装 ────────────────────────────────────────────────────────────────────

struct InstallRequest {
    std::wstring installDir;
    bool desktopShortcut = true;
    bool startMenuShortcut = true;
    bool silent = false;
};

/// 进度回调的 user 指针类型（UI 侧实现见下文 Wizard）。
using ProgressFn = void (*)(int index, int total, const char* pathUtf8, void* user);

std::wstring formatBytes(std::uint64_t bytes)
{
    wchar_t buffer[64] = {};
    if (bytes >= (1ull << 20)) {
        swprintf(buffer, 64, L"%.1f MB",
                 static_cast<double>(bytes) / static_cast<double>(1ull << 20));
    } else {
        swprintf(buffer, 64, L"%llu KB", static_cast<unsigned long long>(bytes / 1024));
    }
    return buffer;
}

/// 从自身镜像里截出「stub 部分」（去掉 payload 与 footer），写成 uninstall.exe。
/// 这样安装目录里只有一个约 500KB 的卸载器，而不是 30MB 的安装包副本。
/// 失败**不算**安装失败：没有 uninstall.exe 时，注册表里的 UninstallString 会
/// 退化到「用安装包本体 + /UNINSTALL」，那条路也能走通（只是要先把安装包找回来）。
bool writeUninstallerCopy(const std::wstring& installDir)
{
    const std::wstring self = exePath();
    if (self.empty()) return false;

    // 读自身，截掉 payload（footer 之前）。用文件 I/O 而不是 mmap：只需要读写
    // 一次，且截断后的长度必须准确。
    HANDLE source = CreateFileW(self.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr,
                                OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (source == INVALID_HANDLE_VALUE) return false;

    LARGE_INTEGER size{};
    if (GetFileSizeEx(source, &size) == 0 || size.QuadPart <= 0) {
        CloseHandle(source);
        return false;
    }
    const std::uint64_t total = static_cast<std::uint64_t>(size.QuadPart);
    if (total > kc::installer::kMaxImageSize) {
        CloseHandle(source);
        return false;
    }

    std::vector<std::uint8_t> image;
    bool ok = false;
    try {
        image.resize(static_cast<std::size_t>(total));
        DWORD read = 0;
        std::size_t offset = 0;
        ok = true;
        while (offset < image.size()) {
            const DWORD chunk = static_cast<DWORD>(
                std::min<std::size_t>(image.size() - offset, 1u << 20));
            if (ReadFile(source, image.data() + offset, chunk, &read, nullptr) == 0 || read == 0) {
                ok = false;
                break;
            }
            offset += read;
        }
    } catch (const std::bad_alloc&) {
        ok = false;
    }
    CloseHandle(source);
    if (!ok) return false;

    // 有 payload → 截到 payload 起点；没有（已经是卸载器）→ 原样照抄。
    std::size_t payloadOffset = 0;
    std::size_t payloadSize = 0;
    std::size_t stubBytes = image.size();
    if (kc::installer::locatePayload(image.data(), image.size(), &payloadOffset, &payloadSize,
                                     nullptr)) {
        stubBytes = payloadOffset;
    }
    image.resize(stubBytes);

    const std::wstring target = joinPath(installDir, kUninstallExe);
    HANDLE destination = CreateFileW(target.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS,
                                     FILE_ATTRIBUTE_NORMAL, nullptr);
    if (destination == INVALID_HANDLE_VALUE) {
        logLine(L"警告: 无法创建 " + target);
        return false;
    }
    bool written = true;
    std::size_t offset = 0;
    while (offset < image.size()) {
        const DWORD chunk = static_cast<DWORD>(
            std::min<std::size_t>(image.size() - offset, 1u << 20));
        DWORD done = 0;
        if (WriteFile(destination, image.data() + offset, chunk, &done, nullptr) == 0
            || done == 0) {
            written = false;
            break;
        }
        offset += done;
    }
    if (CloseHandle(destination) == 0) written = false;

    // 关键：把下载/解压带来的「来自互联网」标记（Zone.Identifier 备用数据流）去掉。
    // 否则安全软件可能对卸载器反复弹「这是从网上下载的程序」，用户不敢点。
    DeleteFileW((target + L":Zone.Identifier").c_str());

    if (!written) {
        DeleteFileW(target.c_str());
        logLine(L"警告: 写入 uninstall.exe 失败");
        return false;
    }
    return true;
}

/// 安装主体：解 payload → 写卸载器 → 建快捷方式 → 写注册表。
/// **不启动程序**（调用方决定）。返回 false 时 *error 是给人看的中文原因。
/// *shortcutWarning（可空）：快捷方式创建失败的人类可读摘要；成功为空。
/// 安装不因此失败——但必须让调用方能向用户/日志显式说明，别再静默无声。
bool performInstall(const InstallRequest& request, ProgressFn progress, void* progressUser,
                    std::wstring* error, std::wstring* shortcutWarning)
{
    const std::wstring dir = normalizeDirPath(request.installDir);
    if (dir.empty()) {
        if (error) *error = L"安装目录为空";
        return false;
    }

    logLine(L"开始安装到 " + dir);

    // ① 正在运行的程序会锁住 KunClient.exe，先明确告诉用户该关什么 ——
    //    否则用户看到的是「无法创建文件 (Win32 错误 32)」，完全不知道怎么办。
    const std::wstring targetExe = joinPath(dir, kAppExe);
    if (isFileLocked(targetExe)) {
        // 静默升级的特殊时序：旧客户端（3.1.2 / 3.1.3）先启动安装器、自己再退出，
        // 两边在赛跑。安装器若立刻判失败，用户什么都看不到（静默无窗口），
        // 重启回来还是老版本 —— 正是「不知道更新成没成功」的来源。
        // 这里最多等 60 秒；3.1.4 起的客户端由等待脚本保证安装器启动时程序已退出。
        if (!request.silent) {
            if (error) *error = L"KunClient 正在运行，请先关闭它再安装。";
            return false;
        }
        logLine(L"目标程序仍在运行，等待其退出后再安装（静默升级）");
        bool unlocked = false;
        for (int attempt = 0; attempt < 120; ++attempt) {
            Sleep(500);
            if (!isFileLocked(targetExe)) {
                unlocked = true;
                break;
            }
        }
        if (!unlocked) {
            if (error) {
                *error = L"KunClient 仍在运行，无法替换程序文件。\n"
                         L"请退出 KunClient 后重新安装。";
            }
            return false;
        }
        logLine(L"目标程序已退出，继续安装");
    }

    // ② 打开自身镜像并定位 payload。
    SelfImage image;
    std::wstring openError;
    if (!image.open(&openError)) {
        if (error) *error = openError;
        return false;
    }
    std::size_t offset = 0;
    std::size_t length = 0;
    std::wstring locateError;
    if (!image.payload(&offset, &length, &locateError)) {
        if (error) {
            *error = locateError
                     + L"\n\n这个 exe 不是完整的安装包（可能只拿到了未打包的 stub）。"
                       L"\n请下载官网提供的 KunClient-Setup 安装程序。";
        }
        return false;
    }

    // ③ 先读清单：一是拿到「N 个文件 / X MB」写日志与注册表，二是让**坏容器
    //    在这一步就失败**（还没往磁盘写任何东西，失败后目录是干净的）。
    std::vector<kc::installer::ContainerFile> manifest;
    std::uint64_t estimated = 0;
    {
        std::string manifestError;
        if (!kc::installer::readContainerManifest(image.data() + offset, length, &manifest,
                                                  &manifestError)) {
            if (error) {
                *error = L"安装包数据损坏：\n" + toUtf16(manifestError)
                         + L"\n\n请重新下载安装程序。";
            }
            return false;
        }
        for (const auto& file : manifest) estimated += file.rawSize;
    }
    logLine(L"安装包清单：" + std::to_wstring(manifest.size()) + L" 个文件，"
            + formatBytes(estimated));

    // ④ 解压（路径安全在 extractContainer 里，见文件头）。
    const std::string dirUtf8 = toUtf8(dir);
    if (dirUtf8.empty()) {
        if (error) *error = L"安装目录路径含无法转换的字符";
        return false;
    }
    ProgressSink sink;
    sink.fn = progress;
    sink.user = progressUser;

    std::string extractError;
    if (!kc::installer::extractContainer(image.data() + offset, length, dirUtf8, &extractError,
                                         sink)) {
        if (error) *error = L"解压安装文件失败：\n" + toUtf16(extractError);
        return false;
    }
    logLine(L"文件解压完成");

    // ⑤ 生成 uninstall.exe（= 自身减掉 payload）。失败只记警告，见函数注释。
    if (!writeUninstallerCopy(dir)) {
        logLine(L"警告: 未能生成 uninstall.exe，卸载将退化为「安装包 + /UNINSTALL」");
    }

    // ⑥ 主程序必须落到位，否则这次安装等于装了个空目录。
    if (!fileExists(targetExe)) {
        if (error) {
            *error = L"安装包内容不完整：解压后没找到 " + std::wstring(kAppExe);
        }
        return false;
    }

    // ⑥ 快捷方式与注册表。
    //    🔴 这两步**都不能让安装失败**。理由是实测出来的：
    //       某些受限环境（沙箱 / 策略锁定的机器 / 安全软件拦截）里
    //       RegCreateKeyExW 会返回 ERROR_ACCESS_DENIED，而**文件已经全部解压到位**。
    //       此时若 return false，用户看到的是「安装失败」，但磁盘上留下一个
    //       能用的、却没有卸载项的半装目录 —— 比明确告警更糟。
    //       正确的取舍：装完就报告成功，把「注册表/快捷方式没写成」作为警告写进日志，
    //       并且让主程序靠**文件标记**识别安装版（见 UpdateService::detectInstallation），
    //       这样即使没有注册表，云端更新也能正常工作。
    const std::wstring shortcutProblems =
        createShortcuts(dir, request.desktopShortcut, request.startMenuShortcut);
    if (shortcutWarning) *shortcutWarning = shortcutProblems;

    std::wstring registryError;
    if (!writeUninstallEntries(dir, estimated, &registryError)) {
        logLine(L"警告: " + (registryError.empty() ? L"写入卸载项失败" : registryError)
                + L" —— 安装已完成，但「设置 › 应用」里可能看不到本程序；"
                  L"可直接运行安装目录下的 uninstall.exe 卸载。");
    }
    logLine(L"安装完成");
    return true;
}

// ── 卸载 ────────────────────────────────────────────────────────────────────

/// 判断这个目录看起来确实是 KunClient 的安装目录。
/// 卸载会把整棵目录树删掉，**绝不能**仅凭注册表里的一个字符串就动手 ——
/// InstallLocation 被改坏（或被人为写成 C:\）时那是灾难。
bool looksLikeInstallDir(const std::wstring& dir)
{
    if (dir.empty()) return false;
    // 拒绝盘符根与 %LOCALAPPDATA% 这类「明显的上级目录」。
    if (dir.size() <= 3) return false;
    const std::wstring local = localAppDataDir();
    if (!local.empty() && _wcsicmp(dir.c_str(), local.c_str()) == 0) return false;
    return fileExists(joinPath(dir, kAppExe)) || fileExists(joinPath(dir, kUninstallExe));
}

/// 卸载主体：关掉运行中的程序 → 删快捷方式 → 删注册表 → 删安装目录。
/// **不动**用户数据目录（%LOCALAPPDATA%\KunClientState / %APPDATA%\KunClient）。
bool performUninstall(const std::wstring& installDirIn, bool silent, std::wstring* error)
{
    const std::wstring dir = normalizeDirPath(installDirIn);
    if (!looksLikeInstallDir(dir)) {
        if (error) {
            *error = L"这个目录不像是 KunClient 的安装目录，为安全起见不做删除：\n" + dir;
        }
        return false;
    }
    logLine(L"开始卸载 " + dir);

    // 运行中无法删除 exe；先尝试正常关闭（WM_CLOSE 让它保存设置），再删。
    if (isFileLocked(joinPath(dir, kAppExe))) {
        logLine(L"KunClient 正在运行，尝试关闭");
        // 用 taskkill 结束：这是系统自带工具，不需要额外依赖。
        // /T 连子进程（adb.exe 之类）一起结束，否则它们会继续占着目录。
        std::wstring cmd = L"cmd.exe /c taskkill /F /T /IM " + std::wstring(kAppExe);
        STARTUPINFOW startup{};
        startup.cb = sizeof(startup);
        startup.dwFlags = STARTF_USESHOWWINDOW;
        startup.wShowWindow = SW_HIDE;
        PROCESS_INFORMATION info{};
        if (CreateProcessW(nullptr, cmd.data(), nullptr, nullptr, FALSE, CREATE_NO_WINDOW,
                           nullptr, nullptr, &startup, &info)) {
            WaitForSingleObject(info.hProcess, 10000);
            CloseHandle(info.hThread);
            CloseHandle(info.hProcess);
        }
        Sleep(600); // 让文件句柄真正释放（TerminateProcess 后系统回收有延迟）
    }

    removeShortcuts();
    removeUninstallEntries();

    std::wstring deleteError;
    if (!removeTree(dir, &deleteError)) {
        if (error) {
            *error = deleteError + L"\n\n可能还有文件被占用，请重启后再卸载。"
                                    L"\n（用户配置没有删除，重装后会自动沿用。）";
        }
        return false;
    }

    // 顺带删掉「程序」根下 KunClient 的父目录吗？**不**。那可能是用户自己的
    // %LOCALAPPDATA%\Programs，删掉会连带删掉别人装的东西。
    (void)silent;
    logLine(L"卸载完成（用户配置已保留）");
    return true;
}

// ── 启动主程序 ──────────────────────────────────────────────────────────────

bool launchApp(const std::wstring& installDir)
{
    const std::wstring exe = joinPath(installDir, kAppExe);
    if (!fileExists(exe)) return false;
    std::wstring cmd = exe;
    STARTUPINFOW startup{};
    startup.cb = sizeof(startup);
    PROCESS_INFORMATION info{};
    if (!CreateProcessW(exe.c_str(), cmd.data(), nullptr, nullptr, FALSE, 0, nullptr,
                        installDir.c_str(), &startup, &info)) {
        logLine(L"警告: 无法启动 KunClient");
        return false;
    }
    CloseHandle(info.hThread);
    CloseHandle(info.hProcess);
    return true;
}

// ── 卸载器的自我搬迁 ────────────────────────────────────────────────────────

/// uninstall.exe 在安装目录里，删目录时它自己正被占用。经典解法：
/// 把自身复制到 %TEMP%，用 `/FROMTEMP` 重新启动，原进程立刻退出；temp 里的
/// 副本做真正的删除（那时安装目录里已经没有正在运行的 exe 了）。
bool isRunningFromInstallDir(const std::wstring& installDir)
{
    const std::wstring self = exePath();
    if (self.empty()) return false;
    const std::wstring selfDir = directoryOf(self);
    return _wcsicmp(normalizeDirPath(selfDir).c_str(),
                    normalizeDirPath(installDir).c_str())
           == 0;
}

bool relocateSelfToTemp(const std::wstring& installDir, bool silent)
{
    const std::wstring self = exePath();
    if (self.empty()) return false;

    wchar_t unique[64] = {};
    swprintf(unique, 64, L"KunClient-uninstall-%lu-%lu.exe",
             static_cast<unsigned long>(GetCurrentProcessId()),
             static_cast<unsigned long>(GetTickCount()));
    const std::wstring copy = joinPath(tempDir(), unique);

    if (!CopyFileW(self.c_str(), copy.c_str(), FALSE)) {
        logLine(L"无法把卸载器复制到临时目录");
        return false;
    }

    // 🔴 参数顺序有硬性要求：`/D=` **必须最后**（它把后面的全部内容当路径）。
    //    把 /S 写在 /D= 后面，`/S` 会被吞进目录名里 —— 实测得到
    //    `E:\...\rec1 \S` 这种路径，随后 uninstall 因为「这不像安装目录」拒绝
    //    删除，用户点了卸载却什么都没发生。所以 /S 一律前置到 /D= 之前。
    //
    //    另外这里**不用 /D=**：临时副本明确知道自己在卸载哪个目录，直接放在
    //    前面当第一个参数传更好 —— 少一次「吞参数」的机会。
    std::wstring cmd = L"\"" + copy + L"\" /UNINSTALL /FROMTEMP";
    if (silent) cmd += L" /S";
    cmd += L" /D=\"" + installDir + L"\"";

    STARTUPINFOW startup{};
    startup.cb = sizeof(startup);
    PROCESS_INFORMATION info{};
    if (!CreateProcessW(copy.c_str(), cmd.data(), nullptr, nullptr, FALSE, 0, nullptr, nullptr,
                        &startup, &info)) {
        logLine(L"无法启动临时目录里的卸载器");
        DeleteFileW(copy.c_str());
        return false;
    }
    CloseHandle(info.hThread);
    CloseHandle(info.hProcess);
    return true;
}

/// 让临时目录里的副本自删：延迟几秒后用 cmd 删自己（本进程退出后才能删）。
/// 这是 Windows 上自删除的常规做法；删不掉也只是留下一个几百 KB 的临时文件。
void scheduleSelfDelete()
{
    const std::wstring self = exePath();
    if (self.empty()) return;
    const std::wstring cmd = L"cmd.exe /c ping -n 3 127.0.0.1 >nul & del /f /q \"" + self + L"\"";
    STARTUPINFOW startup{};
    startup.cb = sizeof(startup);
    startup.dwFlags = STARTF_USESHOWWINDOW;
    startup.wShowWindow = SW_HIDE;
    PROCESS_INFORMATION info{};
    if (CreateProcessW(nullptr, const_cast<wchar_t*>(cmd.c_str()), nullptr, nullptr, FALSE,
                       CREATE_NO_WINDOW, nullptr, nullptr, &startup, &info)) {
        CloseHandle(info.hThread);
        CloseHandle(info.hProcess);
    }
}

// ── 简易安装向导 ────────────────────────────────────────────────────────────

/// 向导状态。全局单例是刻意的：Win32 窗口过程是 C 回调，没有更好的传参方式，
/// 而且同一时刻只可能存在一个安装器实例（用户不会并发装两次）。
struct Wizard {
    HINSTANCE instance = nullptr;
    HWND window = nullptr;
    HWND dirEdit = nullptr;
    HWND browseButton = nullptr;
    HWND desktopCheck = nullptr;
    HWND startMenuCheck = nullptr;
    HWND progressBar = nullptr;
    HWND statusLabel = nullptr;
    HWND installButton = nullptr;
    HWND cancelButton = nullptr;
    HWND tipLabel = nullptr;      ///< 底部提示（"只写当前用户"之类）
    HICON hIcon = nullptr;        ///< 头部左侧的品牌图标

    std::wstring installDir;
    bool installing = false;
    bool completed = false;
    HANDLE worker = nullptr;
    std::wstring error;

    UINT dpi = 96;
    int scale(int value) const { return MulDiv(value, static_cast<int>(dpi), 96); }
};

// ── 视觉常量 ────────────────────────────────────────────────────────────────
//  安装器是用户见到的第一屏，观感直接影响「这东西靠不靠谱」的判断。
//  目标：不像 2005 年的 Win32 对话框，而像现代安装程序 —— 品牌头 + 干净留白
//  + 系统主题按钮（主题按钮靠 manifest 里的 comctl32 v6 依赖开启，见 installer.rc.in）。
constexpr COLORREF kBrandColor = RGB(0x25, 0x63, 0xEB);   ///< 品牌蓝（头部底色）
constexpr COLORREF kBrandDeep = RGB(0x1D, 0x4E, 0xD8);    ///< 头部右侧渐深色
constexpr COLORREF kPageColor = RGB(0xFF, 0xFF, 0xFF);
constexpr COLORREF kSubtleText = RGB(0x6B, 0x72, 0x80);
constexpr int kHeaderHeightDip = 76;   ///< 头部高度（96 dpi 基准）
constexpr int kWindowWidthDip = 520;   ///< 窗口客户区宽
constexpr int kWindowHeightDip = 408;  ///< 窗口客户区高


Wizard* g_wizard = nullptr;

HFONT g_font = nullptr;
HFONT g_fontTitle = nullptr;      ///< 头部大标题（16pt 半粗）
HFONT g_fontSubtitle = nullptr;   ///< 头部副标题（9pt）
HBRUSH g_pageBrush = nullptr;     ///< 内容区白底画刷

void createUiFont()
{
    NONCLIENTMETRICSW metrics{};
    metrics.cbSize = sizeof(metrics);
    if (SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, sizeof(metrics), &metrics, 0)) {
        g_font = CreateFontIndirectW(&metrics.lfMessageFont);
    }
    if (g_font == nullptr) {
        g_font = static_cast<HFONT>(GetStockObject(DEFAULT_GUI_FONT));
    }

    // 头部标题/副标题单独造：正文字体太小，撑不起品牌头。
    // ⚠️ 不写死 "Segoe UI"：中文系统的界面字体是"微软雅黑"，
    //    拿消息字体的字面名复制一份再放大，中英文都不会变成方框。
    LOGFONTW titleFont = {};
    if (GetObjectW(g_font, sizeof(titleFont), &titleFont) != 0) {
        titleFont.lfHeight = -MulDiv(16, 96, 72);   // 16pt
        titleFont.lfWeight = FW_SEMIBOLD;
        titleFont.lfQuality = CLEARTYPE_QUALITY;
        g_fontTitle = CreateFontIndirectW(&titleFont);

        titleFont.lfHeight = -MulDiv(9, 96, 72);    // 9pt
        titleFont.lfWeight = FW_NORMAL;
        g_fontSubtitle = CreateFontIndirectW(&titleFont);
    }
    if (g_fontTitle == nullptr) g_fontTitle = g_font;
    if (g_fontSubtitle == nullptr) g_fontSubtitle = g_font;

    if (g_pageBrush == nullptr) g_pageBrush = CreateSolidBrush(kPageColor);
}

void applyFont(HWND control)
{
    if (g_font) SendMessageW(control, WM_SETFONT, reinterpret_cast<WPARAM>(g_font), TRUE);
}

/// 工作线程：跑安装并把进度 PostMessage 回 UI 线程。
/// 为什么必须开线程：90 MB 的解压要几秒，压在 UI 线程上窗口会「未响应」，
/// 用户以为卡死就强杀了，装到一半的目录就留在那里。
unsigned __stdcall installThread(void* parameter)
{
    // 🔴 COM 必须在**这个工作线程**里初始化：快捷方式(IShellLink)和 SHGetKnownFolderPath
    //    都依赖它。此前 CoInitializeEx 只在主线程跑了，工作线程裸奔——
    //    CoCreateInstance(CLSID_ShellLink) 直接 CO_E_NOTINITIALIZED，快捷方式一个都没建出来
    //    （2026-11-17 实测：GUI 双击装完桌面/开始菜单都没有，静默路径却能建——
    //    静默路径是在主线程跑的，COM 在）。这就是全部原因。
    const HRESULT comResult = CoInitializeEx(nullptr,
        COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    const bool comReady = SUCCEEDED(comResult);
    if (!comReady) {
        logLine(L"警告: 安装工作线程 COM 初始化失败，快捷方式无法创建");
    }

    auto* wizard = static_cast<Wizard*>(parameter);

    struct ProgressContext {
        HWND window;
    } context{ wizard->window };

    auto progress = [](int index, int total, const char* pathUtf8, void* user) {
        auto* ctx = static_cast<ProgressContext*>(user);
        // 路径是 UTF-8，转宽字符后随消息传过去（UI 线程负责释放）。
        const std::wstring wide = toUtf16(std::string(pathUtf8 ? pathUtf8 : ""));
        auto* heap = new std::wstring(wide);
        if (PostMessageW(ctx->window, WM_APP_PROGRESS, static_cast<WPARAM>(index),
                         reinterpret_cast<LPARAM>(heap))
            == 0) {
            delete heap;
        }
        (void)total;
    };

    InstallRequest request;
    request.installDir = wizard->installDir;
    request.desktopShortcut = SendMessageW(wizard->desktopCheck, BM_GETCHECK, 0, 0) == BST_CHECKED;
    request.startMenuShortcut =
        SendMessageW(wizard->startMenuCheck, BM_GETCHECK, 0, 0) == BST_CHECKED;
    request.silent = false;

    std::wstring error;
    std::wstring shortcutWarning;
    const bool ok = performInstall(request, progress, &context, &error, &shortcutWarning);

    auto* result = new std::wstring(ok ? std::move(shortcutWarning) : std::move(error));
    PostMessageW(wizard->window, WM_APP_FINISHED, ok ? 1u : 0u,
                 reinterpret_cast<LPARAM>(result));
    if (comReady) CoUninitialize();
    return 0;
}

void setStatus(const std::wstring& text)
{
    if (g_wizard == nullptr) return;
    SetWindowTextW(g_wizard->statusLabel, text.c_str());
}

void enableControls(bool enabled)
{
    if (g_wizard == nullptr) return;
    EnableWindow(g_wizard->dirEdit, enabled);
    EnableWindow(g_wizard->browseButton, enabled);
    EnableWindow(g_wizard->desktopCheck, enabled);
    EnableWindow(g_wizard->startMenuCheck, enabled);
    EnableWindow(g_wizard->installButton, enabled);
    if (enabled) {
        SetWindowTextW(g_wizard->installButton, L"安装(&I)");
        EnableWindow(g_wizard->cancelButton, TRUE);
        SetWindowTextW(g_wizard->cancelButton, L"取消");
    }
}

/// 「浏览」：SHBrowseForFolder。老 API，但在 Win10/11 上仍然是标准文件夹选择框，
/// 而且不需要处理 IFileDialog 的 COM 细节（安装器不值得为此多 200 行）。
void browseForFolder()
{
    BROWSEINFOW info{};
    info.hwndOwner = g_wizard->window;
    info.lpszTitle = L"选择 KunClient 的安装目录";
    info.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    LPITEMIDLIST idList = SHBrowseForFolderW(&info);
    if (idList == nullptr) return;
    wchar_t path[MAX_PATH] = {};
    if (SHGetPathFromIDListW(idList, path)) {
        SetWindowTextW(g_wizard->dirEdit, path);
    }
    CoTaskMemFree(idList);
}

LRESULT CALLBACK wizardProc(HWND window, UINT message, WPARAM wParam, LPARAM lParam)
{
    Wizard* wizard = g_wizard;
    if (wizard == nullptr) return DefWindowProcW(window, message, wParam, lParam);

    switch (message) {
    case WM_CREATE: {
        createUiFont();
        // 头部品牌图标：大尺寸取 48（缩到 36 画，边缘更干净），
        // LR_SHARED 让它跟随 exe 资源生命周期，不用手动 DestroyIcon。
        wizard->hIcon = static_cast<HICON>(
            LoadImageW(wizard->instance, MAKEINTRESOURCEW(101), IMAGE_ICON, 48, 48,
                       LR_SHARED));
        const int pad = wizard->scale(16);
        const int labelHeight = wizard->scale(18);
        const int rowHeight = wizard->scale(26);
        const int buttonWidth = wizard->scale(92);
        const int contentWidth = wizard->scale(488);

        // 让内容整体下移，给自绘的品牌头让位。
        int y = wizard->scale(kHeaderHeightDip) + wizard->scale(18);

        // 说明文字。
        HWND intro = CreateWindowExW(0, L"STATIC",
                                     L"将把 KunClient 安装到下面的目录。\n"
                                     L"只写入当前用户，不会请求管理员权限。",
                                     WS_CHILD | WS_VISIBLE | SS_LEFT, pad, y,
                                     contentWidth, labelHeight * 2, window, nullptr,
                                     wizard->instance, nullptr);
        applyFont(intro);
        y += labelHeight * 2 + wizard->scale(14);

        HWND dirLabel = CreateWindowExW(0, L"STATIC", L"安装目录(&D):",
                                        WS_CHILD | WS_VISIBLE | SS_LEFT, pad, y,
                                        wizard->scale(120), labelHeight, window, nullptr,
                                        wizard->instance, nullptr);
        applyFont(dirLabel);
        y += labelHeight + wizard->scale(5);

        wizard->dirEdit = CreateWindowExW(0, L"EDIT",
                                          wizard->installDir.c_str(),
                                          WS_CHILD | WS_VISIBLE | ES_AUTOHSCROLL | WS_TABSTOP,
                                          pad, y, wizard->scale(378), rowHeight, window,
                                          reinterpret_cast<HMENU>(IDC_DIR_EDIT),
                                          wizard->instance, nullptr);
        applyFont(wizard->dirEdit);

        wizard->browseButton = CreateWindowExW(0, L"BUTTON", L"浏览(&B)...",
                                               WS_CHILD | WS_VISIBLE | WS_TABSTOP, 
                                               pad + wizard->scale(386), y, buttonWidth,
                                               rowHeight, window,
                                               reinterpret_cast<HMENU>(IDC_BROWSE),
                                               wizard->instance, nullptr);
        applyFont(wizard->browseButton);
        y += rowHeight + wizard->scale(16);

        wizard->desktopCheck = CreateWindowExW(0, L"BUTTON", L"创建桌面快捷方式(&K)",
                                               WS_CHILD | WS_VISIBLE | BS_AUTOCHECKBOX
                                                   | WS_TABSTOP,
                                               pad, y, wizard->scale(300), rowHeight, window,
                                               reinterpret_cast<HMENU>(IDC_DESKTOP),
                                               wizard->instance, nullptr);
        applyFont(wizard->desktopCheck);
        SendMessageW(wizard->desktopCheck, BM_SETCHECK, BST_CHECKED, 0);
        y += rowHeight;

        wizard->startMenuCheck =
            CreateWindowExW(0, L"BUTTON", L"创建开始菜单快捷方式(&S)",
                            WS_CHILD | WS_VISIBLE | BS_AUTOCHECKBOX | WS_TABSTOP, pad, y,
                            wizard->scale(300), rowHeight, window,
                            reinterpret_cast<HMENU>(IDC_STARTMENU), wizard->instance, nullptr);
        applyFont(wizard->startMenuCheck);
        SendMessageW(wizard->startMenuCheck, BM_SETCHECK, BST_CHECKED, 0);

        // 进度条与状态行贴在**底栏之上**：中间留白让上面的表单自己呼吸，
        // 而不是把控件一路堆到顶、底下空一大块。
        const int footerTopDip = kWindowHeightDip - 56;
        const int statusY = wizard->scale(footerTopDip - 30);
        const int progressY = wizard->scale(footerTopDip - 44);

        wizard->progressBar = CreateWindowExW(0, PROGRESS_CLASSW, nullptr,
                                              WS_CHILD | WS_VISIBLE, pad, progressY,
                                              contentWidth, wizard->scale(10), window,
                                              reinterpret_cast<HMENU>(IDC_PROGRESS),
                                              wizard->instance, nullptr);
        SendMessageW(wizard->progressBar, PBM_SETRANGE32, 0, 100);
        SendMessageW(wizard->progressBar, PBM_SETSTATE, PBST_NORMAL, 0);
        // 进度条也走品牌蓝，比默认的纯绿更协调（PBM_SETBARCOLOR 只在
        // 未开视觉样式时生效，开了主题则由系统按强调色绘制，两者都不难看）。
        SendMessageW(wizard->progressBar, PBM_SETBARCOLOR, 0,
                     static_cast<LPARAM>(kBrandColor));

        wizard->statusLabel = CreateWindowExW(0, L"STATIC", L"准备就绪。",
                                              WS_CHILD | WS_VISIBLE | SS_LEFT, pad, statusY,
                                              contentWidth, labelHeight, window,
                                              nullptr, wizard->instance, nullptr);
        applyFont(wizard->statusLabel);

        // 底部按钮（右下角对齐）。窗口底部留 72dip 给按钮区。
        const int buttonHeight = wizard->scale(30);
        const int footerTop = wizard->scale(kWindowHeightDip) - wizard->scale(56);
        const int buttonY = footerTop + wizard->scale(13);
        wizard->installButton = CreateWindowExW(
            0, L"BUTTON", L"安装(&I)",
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_DEFPUSHBUTTON | WS_GROUP,
            pad + contentWidth - buttonWidth * 2 - wizard->scale(10), buttonY,
            buttonWidth, buttonHeight, window,
            reinterpret_cast<HMENU>(IDC_INSTALL), wizard->instance, nullptr);
        applyFont(wizard->installButton);

        wizard->cancelButton =
            CreateWindowExW(0, L"BUTTON", L"取消", WS_CHILD | WS_VISIBLE | WS_TABSTOP,
                            pad + contentWidth - buttonWidth, buttonY, buttonWidth,
                            buttonHeight, window,
                            reinterpret_cast<HMENU>(IDC_CANCEL), wizard->instance, nullptr);
        applyFont(wizard->cancelButton);

        SetFocus(wizard->dirEdit);
        return 0;
    }

    case WM_COMMAND: {
        const int control = LOWORD(wParam);
        const int notification = HIWORD(wParam);

        if (control == IDC_BROWSE && notification == BN_CLICKED) {
            browseForFolder();
            return 0;
        }
        if (control == IDC_INSTALL && notification == BN_CLICKED) {
            if (wizard->installing) return 0;

            // 从编辑框取实际路径（用户可能手改过，不能不信）。
            const int length = GetWindowTextLengthW(wizard->dirEdit);
            std::wstring dir(static_cast<std::size_t>(length) + 1, L'\0');
            const int copied = GetWindowTextW(wizard->dirEdit, dir.data(), length + 1);
            dir.resize(static_cast<std::size_t>(std::max(copied, 0)));
            dir = normalizeDirPath(dir);
            while (!dir.empty() && (dir.back() == L' ' || dir.back() == L'\t')) dir.pop_back();
            if (dir.empty()) {
                MessageBoxW(window, L"请先选择安装目录。", L"KunClient 安装程序",
                            MB_ICONWARNING | MB_OK);
                return 0;
            }
            wizard->installDir = dir;

            wizard->installing = true;
            enableControls(false);
            EnableWindow(wizard->cancelButton, FALSE);
            SetWindowTextW(wizard->installButton, L"正在安装...");
            SendMessageW(wizard->progressBar, PBM_SETPOS, 0, 0);
            setStatus(L"正在解压安装文件...");

            unsigned threadId = 0;
            wizard->worker = reinterpret_cast<HANDLE>(
                _beginthreadex(nullptr, 0, installThread, wizard, 0, &threadId));
            if (wizard->worker == nullptr) {
                wizard->installing = false;
                enableControls(true);
                MessageBoxW(window, L"无法启动安装线程。", L"KunClient 安装程序",
                            MB_ICONERROR | MB_OK);
            }
            return 0;
        }
        if (control == IDC_CANCEL && notification == BN_CLICKED) {
            if (wizard->installing) return 0; // 安装中不允许取消（避免半截安装）
            if (wizard->completed) {
                DestroyWindow(window);
                return 0;
            }
            DestroyWindow(window);
            return 0;
        }
        return 0;
    }

    case WM_APP_PROGRESS: {
        const int index = static_cast<int>(wParam);
        auto* path = reinterpret_cast<std::wstring*>(lParam);
        // 进度条只在知道总数时才有意义；回调里 total 恒为 -1（解压前不知道
        // 总数），所以这里按「已解压文件数」显示，进度条用不确定态。
        if (path != nullptr) {
            setStatus(L"正在解压：" + *path);
            delete path;
        }
        SendMessageW(wizard->progressBar, PBM_SETPOS, static_cast<WPARAM>(index % 100), 0);
        return 0;
    }

    case WM_APP_FINISHED: {
        const bool ok = wParam != 0;
        auto* errorPtr = reinterpret_cast<std::wstring*>(lParam);
        const std::wstring text = errorPtr ? *errorPtr : std::wstring();
        delete errorPtr;

        wizard->installing = false;
        SendMessageW(wizard->progressBar, PBM_SETPOS, ok ? 100 : 0, 0);

        if (wizard->worker != nullptr) {
            CloseHandle(wizard->worker);
            wizard->worker = nullptr;
        }

        if (!ok) {
            setStatus(L"安装失败。");
            MessageBoxW(window, text.empty() ? L"安装失败。" : text.c_str(),
                        L"KunClient 安装程序", MB_ICONERROR | MB_OK);
            enableControls(true);
            return 0;
        }

        wizard->completed = true;
        setStatus(L"安装完成。");
        // 成功但有快捷方式警告：把原因直接说到用户脸上（绝不闷声）。
        std::wstring msg = L"KunClient 已安装完成。\n\n";
        if (!text.empty()) {
            msg += L"提示：快捷方式没建成，原因——\n" + text
                 + L"\n可以从安装目录直接运行 KunClient.exe。\n\n";
        }
        msg += L"是否立即启动？";
        const int answer = MessageBoxW(
            window, msg.c_str(), L"KunClient 安装程序",
            MB_ICONINFORMATION | MB_YESNO);
        const bool launched = (answer == IDYES) && launchApp(wizard->installDir);
        if (answer == IDYES && !launched) {
            MessageBoxW(window, L"无法启动 KunClient，请从开始菜单手动打开。",
                        L"KunClient 安装程序", MB_ICONWARNING | MB_OK);
        }
        DestroyWindow(window);
        return 0;
    }

    case WM_CTLCOLORSTATIC: {
        // 静态控件用页面底色，否则会画出浅灰方块。
        HDC dc = reinterpret_cast<HDC>(wParam);
        SetBkMode(dc, TRANSPARENT);
        // 状态行用次要色，和正文拉开层次（现代安装器的常见处理）。
        const bool isStatus = wizard->statusLabel != nullptr
                              && reinterpret_cast<HWND>(lParam) == wizard->statusLabel;
        SetTextColor(dc, isStatus ? kSubtleText : RGB(0x1F, 0x23, 0x28));
        return reinterpret_cast<LRESULT>(g_pageBrush);
    }

    case WM_ERASEBKGND:
        return 1;   // 背景全部在 WM_PAINT 里画，避免闪烁

    case WM_PAINT: {
        PAINTSTRUCT ps{};
        HDC dc = BeginPaint(window, &ps);
        RECT client{};
        GetClientRect(window, &client);

        // ① 内容区白底
        FillRect(dc, &client, g_pageBrush);

        // ② 顶部品牌头（品牌蓝 → 深蓝的水平渐变）
        const int headerBottom = wizard->scale(kHeaderHeightDip);
        RECT header{ 0, 0, client.right, headerBottom };
        TRIVERTEX vertex[2] = {
            { header.left, header.top, static_cast<COLOR16>(GetRValue(kBrandColor) << 8),
              static_cast<COLOR16>(GetGValue(kBrandColor) << 8),
              static_cast<COLOR16>(GetBValue(kBrandColor) << 8), 0xFF00 },
            { header.right, header.bottom, static_cast<COLOR16>(GetRValue(kBrandDeep) << 8),
              static_cast<COLOR16>(GetGValue(kBrandDeep) << 8),
              static_cast<COLOR16>(GetBValue(kBrandDeep) << 8), 0xFF00 },
        };
        GRADIENT_RECT grad{ 0, 1 };
        GradientFill(dc, vertex, 2, &grad, 1, GRADIENT_FILL_RECT_H);

        // ③ 头部里的图标与标题
        const int pad = wizard->scale(20);
        const int iconSize = wizard->scale(36);
        if (wizard->hIcon) {
            DrawIconEx(dc, pad, (headerBottom - iconSize) / 2, wizard->hIcon, iconSize,
                       iconSize, 0, nullptr, DI_NORMAL);
        }
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, RGB(0xFF, 0xFF, 0xFF));
        HFONT old = static_cast<HFONT>(SelectObject(dc, g_fontTitle));
        RECT titleRect{ pad + iconSize + wizard->scale(12), wizard->scale(16), client.right - pad,
                        wizard->scale(48) };
        DrawTextW(dc, L"KunClient", -1, &titleRect,
                  DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        SelectObject(dc, g_fontSubtitle);
        SetTextColor(dc, RGB(0xD8, 0xE3, 0xFF));
        RECT subRect{ pad + iconSize + wizard->scale(12), wizard->scale(46), client.right - pad,
                      wizard->scale(66) };
        DrawTextW(dc, L"高通 EDL 线刷工具  ·  " KC_SETUP_VERSION, -1, &subRect,
                  DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        SelectObject(dc, old);

        // ④ 底栏分隔线（按钮区之上）
        const int footerTop = wizard->scale(kWindowHeightDip) - wizard->scale(56);
        HPEN pen = CreatePen(PS_SOLID, 1, RGB(0xE5, 0xE7, 0xEB));
        HPEN oldPen = static_cast<HPEN>(SelectObject(dc, pen));
        MoveToEx(dc, 0, footerTop, nullptr);
        LineTo(dc, client.right, footerTop);
        SelectObject(dc, oldPen);
        DeleteObject(pen);

        EndPaint(window, &ps);
        return 0;
    }

    case WM_CLOSE:
        if (wizard->installing) {
            MessageBoxW(window, L"正在安装，请稍候...", L"KunClient 安装程序",
                        MB_ICONINFORMATION | MB_OK);
            return 0;
        }
        DestroyWindow(window);
        return 0;

    case WM_DESTROY:
        PostQuitMessage(0);
        return 0;

    default:
        break;
    }
    return DefWindowProcW(window, message, wParam, lParam);
}

/// 显示简易向导。返回进程退出码。
int runWizard(Options options)
{
    INITCOMMONCONTROLSEX controls{};
    controls.dwSize = sizeof(controls);
    controls.dwICC = ICC_PROGRESS_CLASS | ICC_STANDARD_CLASSES;
    InitCommonControlsEx(&controls);

    Wizard wizard;
    wizard.instance = GetModuleHandleW(nullptr);
    wizard.installDir = options.installDir.empty() ? defaultInstallDir()
                                                   : toUtf16(options.installDir);
    if (wizard.installDir.empty()) {
        MessageBoxW(nullptr,
                    L"无法定位当前用户的 AppData 目录，安装程序无法确定默认安装位置。\n"
                    L"请用 /D=<路径> 显式指定安装目录后重试。",
                    L"KunClient 安装程序", MB_ICONERROR | MB_OK);
        return 1;
    }
    {
        // 系统 DPI 缩放：布局常量都按 96 dpi 写，按实际 DPI 放大，避免在
        // 150%/200% 缩放下控件挤成一团。
        HDC screen = GetDC(nullptr);
        if (screen != nullptr) {
            wizard.dpi = static_cast<UINT>(GetDeviceCaps(screen, LOGPIXELSX));
            ReleaseDC(nullptr, screen);
        }
        if (wizard.dpi < 96) wizard.dpi = 96;
    }
    g_wizard = &wizard;

    const wchar_t* className = L"KunClientSetupWizard";
    WNDCLASSEXW windowClass{};
    windowClass.cbSize = sizeof(windowClass);
    windowClass.lpfnWndProc = wizardProc;
    windowClass.hInstance = wizard.instance;
    windowClass.hCursor = LoadCursorW(nullptr, IDC_ARROW);
    windowClass.hbrBackground = GetSysColorBrush(COLOR_BTNFACE);
    windowClass.lpszClassName = className;
    windowClass.hIcon = static_cast<HICON>(
        LoadImageW(wizard.instance, MAKEINTRESOURCEW(101), IMAGE_ICON, 0, 0,
                   LR_DEFAULTSIZE | LR_SHARED));
    windowClass.hIconSm = windowClass.hIcon;
    RegisterClassExW(&windowClass);

    RECT bounds{ 0, 0, kWindowWidthDip, kWindowHeightDip };
    AdjustWindowRectEx(&bounds, WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX, FALSE,
                       WS_EX_APPWINDOW);
    const int width = MulDiv(bounds.right - bounds.left, static_cast<int>(wizard.dpi), 96);
    const int height = MulDiv(bounds.bottom - bounds.top, static_cast<int>(wizard.dpi), 96);

    const int screenWidth = GetSystemMetrics(SM_CXSCREEN);
    const int screenHeight = GetSystemMetrics(SM_CYSCREEN);

    // WS_CLIPCHILDREN：自绘的头部/底栏不会被控件重绘擦花（否则拖动窗口时闪烁）。
    wizard.window = CreateWindowExW(
        WS_EX_APPWINDOW, className, L"KunClient " KC_SETUP_VERSION L" 安装程序",
        WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN,
        (screenWidth - width) / 2, (screenHeight - height) / 2, width, height, nullptr,
        nullptr, wizard.instance, nullptr);
    if (wizard.window == nullptr) {
        MessageBoxW(nullptr, L"无法创建安装窗口。", L"KunClient 安装程序",
                    MB_ICONERROR | MB_OK);
        g_wizard = nullptr;
        return 1;
    }
    ShowWindow(wizard.window, SW_SHOW);
    UpdateWindow(wizard.window);

    MSG message{};
    while (GetMessageW(&message, nullptr, 0, 0) > 0) {
        if (!IsDialogMessageW(wizard.window, &message)) {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }

    // 窗口被关掉时如果线程还在跑（用户点了右上角之前它已经不允许关了，
    // 这里只是兜底），等它收尾再走，避免进程退出时留下半截文件。
    if (wizard.worker != nullptr) {
        WaitForSingleObject(wizard.worker, 120000);
        CloseHandle(wizard.worker);
        wizard.worker = nullptr;
    }
    if (g_font != nullptr) {
        DeleteObject(g_font);
        g_font = nullptr;
    }
    g_wizard = nullptr;
    return 0;
}

// ── 静默安装 ────────────────────────────────────────────────────────────────

/// 静默安装：**不建窗口、不弹框**。
/// 失败时把原因写进 %TEMP%\KunClient-Setup.log 并返回非 0 —— 自动更新拿退出码
/// 判断结果，退出码错就等于「更新成功但其实没装」，那是最坏的一种失败。
int runSilentInstall(const Options& options)
{
    const std::wstring dir =
        options.installDir.empty() ? defaultInstallDir() : toUtf16(options.installDir);

    InstallRequest request;
    request.installDir = dir;
    request.desktopShortcut = options.desktopShortcut;
    request.startMenuShortcut = options.startMenuShortcut;
    request.silent = true;

    // 覆盖升级还是全新静默安装：只有前者装完才自动拉起程序（见文件末尾）。
    const bool wasInstalled = fileExists(joinPath(dir, kAppExe));

    std::wstring error;
    if (request.installDir.empty()) {
        error = L"无法定位默认安装目录（%LOCALAPPDATA% 读取失败）\n"
                L"请用 /D=<路径> 显式指定安装目录。";
    }
    std::wstring shortcutWarning;
    const bool ok = error.empty() && performInstall(request, nullptr, nullptr, &error, &shortcutWarning);
    if (ok && !shortcutWarning.empty()) {
        // 静默模式不弹窗（自动更新路径），但日志要写清楚——排障全靠它。
        logLine(L"快捷方式警告（静默安装）：" + shortcutWarning);
    }
    if (!ok) {
        reportError(error.empty() ? L"静默安装失败" : error, true);
        return 1;
    }
    logLine(L"静默安装成功: " + request.installDir);

    // ── 升级完成后自动回到程序 ─────────────────────────────────────────────
    // 静默安装没有窗口、装完也不会自己启动。旧版客户端（3.1.2 / 3.1.3）不知道
    // 要等待/重启，用户看到的就是「程序消失、桌面空白」，自然以为更新失败了。
    // 新版客户端会传 /NOLAUNCH，由它自己的等待脚本拉起（避免双开）。
    if (!options.noLaunch && wasInstalled) {
        if (launchApp(request.installDir)) {
            logLine(L"已自动启动新版本");
        } else {
            logLine(L"升级完成，但自动启动新版本失败");
        }
    }
    return 0;
}

// ── 用法 / 帮助 ─────────────────────────────────────────────────────────────

void showUsage(HWND owner)
{
    MessageBoxW(owner,
                L"KunClient " KC_SETUP_VERSION L" 安装程序\n\n"
                L"用法：\n"
                L"  KunClient-Setup-<版本>.exe              显示安装向导\n"
                L"  KunClient-Setup-<版本>.exe /S           静默安装到默认目录\n"
                L"  KunClient-Setup-<版本>.exe /D=<路径>     安装到指定目录（必须是最后一个参数）\n"
                L"  KunClient-Setup-<版本>.exe /UNINSTALL    卸载\n\n"
                L"其它参数：\n"
                L"  /DESKTOP | /NODESKTOP    是否创建桌面快捷方式（默认创建）\n"
                L"  /STARTMENU | /NOSTARTMENU  是否创建开始菜单快捷方式（默认创建）\n"
                L"  /NOLAUNCH                静默升级后不自动启动程序（客户端自更新用）\n"
                L"  /HELP | /?               显示本帮助\n\n"
                L"默认安装目录：%LOCALAPPDATA%\\Programs\\KunClient\n"
                L"只写入当前用户，不需要管理员权限；卸载不会删除用户配置。",
                L"KunClient 安装程序", MB_ICONINFORMATION | MB_OK);
}

// ── 卸载入口 ────────────────────────────────────────────────────────────────

/// `uninstall.exe` 就躺在安装目录里，删目录时它自己正被占用 —— 经典解法是
/// 把自身复制到 %TEMP% 重新启动，原进程立刻退出；临时副本再去做真正的删除
/// （那时安装目录里已经没有正在运行的 exe 了）。
int uninstallFromInstaller(const Options& options, bool silent)
{
    std::wstring dir = options.installDir.empty() ? readInstallLocation()
                                                  : toUtf16(options.installDir);
    dir = normalizeDirPath(dir);
    if (dir.empty()) {
        reportError(L"找不到 KunClient 的安装位置（注册表里没有记录）。\n"
                    L"请用 /D=<安装目录> 显式指定。",
                    silent);
        return 2;
    }

    // ① 自己在安装目录里 → 搬到 %TEMP% 再删（否则删不掉自己）。
    //    `/FROMTEMP` 是防「临时目录恰好等于安装目录」时无限自我搬迁的保险。
    if (!options.fromTemp && isRunningFromInstallDir(dir)) {
        if (relocateSelfToTemp(dir, silent)) return 0;
        logLine(L"无法搬迁自身到临时目录，改为就地卸载（可能有残留文件）");
        scheduleSelfDelete();
    }

    // ② 其它情况（下载目录里的安装包带 /UNINSTALL，或已经在 %TEMP%）→ 直接删。
    std::wstring error;
    const bool removed = performUninstall(dir, silent, &error);
    if (!removed) {
        // 失败也要自删：临时副本留在 %TEMP% 里既占地方，又让人以为「还有个
        // 卸载器没收尾」。错误已经写进日志、也弹过框了。
        if (options.fromTemp) scheduleSelfDelete();
        reportError(error, silent);
        return 1;
    }
    if (options.fromTemp) scheduleSelfDelete();
    if (!silent) {
        MessageBoxW(nullptr, L"KunClient 已卸载。\n\n用户配置已保留，重装后会继续沿用。",
                    L"KunClient 安装程序", MB_ICONINFORMATION | MB_OK);
    }
    return 0;
}

} // namespace

// ── 入口 ────────────────────────────────────────────────────────────────────

/// 自己是不是被当成卸载器启动的（文件名是 uninstall.exe）。
/// 为什么看文件名而不是编译宏：同一个 exe 既是安装器也是卸载器（见文件头的
/// 「为什么安装器自己就是卸载器」），区分方式只有「我叫什么」。
/// 用 _wcsicmp 是因为 Windows 文件名大小写不敏感，用户改名 Uninstall.exe 也得认。
bool launchedAsUninstaller()
{
    const std::wstring self = exePath();
    if (self.empty()) return false;
    const std::wstring name = self.substr(self.find_last_of(L"\\/") + 1);
    return _wcsicmp(name.c_str(), kUninstallExe) == 0;
}

/// 注意这里用 wWinMain（`-municode`）：命令行参数直接是宽字符，不需要再处理
/// GetCommandLineW 的引号/转义规则。**这是安装器**（GUI 子系统），静默安装时
/// 不创建窗口即可 —— 但从命令行调用它不会阻塞调用方等一个控制台窗口。
int WINAPI wWinMain(HINSTANCE instance, HINSTANCE previousInstance, PWSTR commandLine,
                    int showCommand)
{
    (void)instance;
    (void)previousInstance;
    (void)commandLine;
    (void)showCommand;

    // ── 参数收集 ───────────────────────────────────────────────────────────
    // 用 CommandLineToArgvW 拿宽字符 argv，再逐条转 UTF-8 交给纯逻辑解析器。
    // 不能直接读 ANSI argv（GetCommandLineA）：中文路径会变成 `?`。
    int argc = 0;
    LPWSTR* argvWide = CommandLineToArgvW(GetCommandLineW(), &argc);
    std::vector<std::string> argvStorage;
    if (argvWide != nullptr) {
        for (int i = 0; i < argc; ++i) argvStorage.push_back(toUtf8(argvWide[i] ? argvWide[i] : L""));
        LocalFree(argvWide);
    }
    std::vector<const char*> argv;
    argv.reserve(argvStorage.size());
    for (const std::string& item : argvStorage) argv.push_back(item.c_str());

    // argv[0] 是自身路径，解析器不需要它。
    const int effectiveArgc = argv.size() > 1 ? static_cast<int>(argv.size()) - 1 : 0;
    const char* const* effectiveArgv = effectiveArgc > 0 ? argv.data() + 1 : nullptr;

    Options options = kc::installer::parseCommandLine(effectiveArgc, effectiveArgv);

    // uninstall.exe 被启动时默认行为是**卸载**，不是装东西。
    // 这必须在错误检查之前，也要覆盖 `/S` —— 否则 `uninstall.exe /S` 会变成
    // 「静默安装」（实测踩过：用户点卸载，结果又装了一遍，还把目录写回来了）。
    // `/HELP` 保持原样（用户想先看用法）。
    if (launchedAsUninstaller() && options.mode == Mode::Wizard && options.error.empty()) {
        options.mode = Mode::Uninstall;
        // 在安装目录里运行 → 目录就是自身所在目录。这比读注册表更可靠：
        // 注册表项可能已被删掉，而用户点的正是目录里那个 exe。
        if (options.installDir.empty()) {
            options.installDir = toUtf8(directoryOf(exePath()));
        }
    }

    if (!options.error.empty()) {
        reportError(toUtf16(options.error) + L"\n\n用 /? 查看用法。", false);
        return 2;
    }

    // COM 是快捷方式（IShellLink）和文件夹选择框的前提。GUI 与静默安装都需要。
    const HRESULT comResult = CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    const bool comReady = SUCCEEDED(comResult);
    if (!comReady) logLine(L"警告: COM 初始化失败，快捷方式可能无法创建");

    int exitCode = 0;
    switch (options.mode) {
    case Mode::Help:
        showUsage(nullptr);
        break;

    case Mode::Uninstall:
        exitCode = uninstallFromInstaller(options, options.silent);
        break;

    case Mode::Wizard:
    default:
        // 静默 vs 向导：只差一个标志。
        exitCode = options.silent ? runSilentInstall(options) : runWizard(options);
        break;
    }

    if (comReady) CoUninitialize();
    return exitCode;
}
