#include "cmdline.h"

#include <algorithm>
#include <cstring>
#include <string>

// 实现注记（口径与理由见 cmdline.h）：
//  · **大小写不敏感**：Windows 命令行历来如此，用户写 /s、/S、/silent 都得认。
//  · 用 `/` 也算参数前缀：cmd 里 `-S` 和 `/S` 都常见，两者都接受。
//  · `/D=` 一旦出现，**后面的所有内容**（含其它参数的形状）都并入路径，
//    然后立刻结束解析 —— 这正是「必须最后」的实现方式。
//  · 只接受 ASCII 参数名，路径本身按 UTF-8 原样保留（调用方再转宽字符）。

namespace kc::installer {
namespace {

char lowerAscii(char ch)
{
    return (ch >= 'A' && ch <= 'Z') ? static_cast<char>(ch - 'A' + 'a') : ch;
}

bool startsWithICase(const std::string& text, const char* needle, std::size_t needleLen)
{
    if (text.size() < needleLen) return false;
    for (std::size_t i = 0; i < needleLen; ++i) {
        if (lowerAscii(text[i]) != lowerAscii(needle[i])) return false;
    }
    return true;
}

bool equalsICase(const std::string& text, const char* needle)
{
    return startsWithICase(text, needle, std::strlen(needle)) && text.size() == std::strlen(needle);
}

/// 把 Windows 代码页/UTF-8 混用的风险留给调用方：这里只去掉成对的引号。
/// 用户可能写 `/D="C:\Program Files\KunClient"`，引号要去掉（不然后面会把引号
/// 当路径字符，建出一个名字带引号的目录）。
std::string stripQuotes(const std::string& text)
{
    if (text.size() >= 2 && text.front() == '"' && text.back() == '"') {
        return text.substr(1, text.size() - 2);
    }
    return text;
}

/// 把参数前缀统一成 `/` 再做比较。
/// Windows 上 `/S` 与 `-S` 都是常见写法（cmd 与 MSYS/Cygwin 两套习惯），
/// 直接拿原始串去比 "/s" 会把 `-S` 判成未知参数（实测踩过）。
std::string normalizeFlag(const std::string& arg)
{
    if (!arg.empty() && (arg.front() == '-' || arg.front() == '/')) {
        return "/" + arg.substr(1);
    }
    return arg;
}

/// 是不是我们认识的那个开关（用于识别「被 /D= 吞掉的开关」）。
/// 只认**已知**的那几个，避免把正常的目录名（比如 `C:\a\b`）当成开关。
bool looksLikeKnownFlag(const std::string& normalized)
{
    static const char* const kFlags[] = {
        "/s",   "/silent", "/uninstall", "/help",      "/?",        "/desktop",
        "/nodesktop", "/startmenu", "/nostartmenu", "/fromtemp", "/allusers",
        "/nolaunch",
    };
    for (const char* flag : kFlags) {
        if (equalsICase(normalized, flag)) return true;
    }
    return false;
}

} // namespace

Options parseCommandLine(int argc, const char* const* argv)
{
    Options options;
    if (argc <= 0 || argv == nullptr) return options;

    for (int i = 0; i < argc; ++i) {
        if (argv[i] == nullptr) continue;
        std::string arg = argv[i];
        if (arg.empty()) continue;

        const char first = arg.front();
        const bool hasSlash = (first == '/' || first == '-');
        // 统一前缀后再比较：`/S` 与 `-S` 等价（见 normalizeFlag 的注释）。
        const std::string flag = hasSlash ? normalizeFlag(arg) : arg;

        // `/D=` 特判：它把**剩余全部内容**吞进路径，然后解析结束。
        //  必须先于通用参数判断 —— `/D=C:\a` 也以 `/` 开头，会被当成普通参数。
        //  注意 Windows 也允许 `-D=`（cmd 用户习惯），同样接受。
        if (hasSlash && startsWithICase(flag, "/d=", 3)) {
            std::string value = flag.substr(3);
            // 把后面的参数全并进路径（见 cmdline.h 里 `/D` 必须最后的说明）。
            for (int j = i + 1; j < argc; ++j) {
                if (argv[j] == nullptr) continue;
                if (!value.empty()) value.push_back(' ');
                value += argv[j];
            }
            options.installDir = stripQuotes(value);
            // 去掉尾部空白：`/D=C:\x ` 这种手写脚本常见，尾空格会变成路径的一部分。
            while (!options.installDir.empty()
                   && (options.installDir.back() == ' ' || options.installDir.back() == '\t')) {
                options.installDir.pop_back();
            }
            if (options.installDir.empty()) {
                options.error = "参数 /D= 后面没有给出安装目录";
                return options;
            }
            // 🔴 自检：`/D=` 吞掉后面的参数是**设计行为**（NSIS 同款），但因此
            //   「/D=<路径> /S」会得到一个叫 "<路径> /S" 的目录 —— 安装时可能真的
            //   建出这么一个怪目录，卸载时又因为「不像安装目录」拒绝执行。
            //   这种拼错的命令行几乎总是把某个开关写在了 /D= 后面，直接报错比
            //   让用户面对一个乱七八糟的目录好得多。
            //   判据：值里最后一个空白之后的片段以 / 或 - 开头，且**整段看起来像
            //   我们认识的开关**。真实的 Windows 路径里几乎不会出现「空格 + /S」
            //   这样的尾部 —— 万一真有（比如 "C:\a b /S"），用户加引号即可绕过。
            const std::string::size_type lastSpace = options.installDir.find_last_of(" \t");
            if (lastSpace != std::string::npos && lastSpace + 1 < options.installDir.size()) {
                const std::string tail = options.installDir.substr(lastSpace + 1);
                if ((tail.front() == '/' || tail.front() == '-')
                    && looksLikeKnownFlag(normalizeFlag(tail))) {
                    options.error = "参数 /D= 必须是**最后一个**参数："
                                    "它把后面的一切都当作路径，检测到末尾的 `"
                                    + tail + "` 像是开关被吞进了目录名。"
                                    "请把 " + tail + " 写到 /D= 前面。";
                    return options;
                }
            }
            return options;
        }

        if (!hasSlash) {
            options.error = "无法识别的参数：" + arg;
            return options;
        }

        if (equalsICase(flag, "/s") || equalsICase(flag, "/silent")) {
            // 只记标志，不改 mode —— 见 Options::silent 的注释：`/UNINSTALL /S`
            // 必须是「静默卸载」，把 mode 改成 Silent 就表达不出来了。
            options.silent = true;
        } else if (equalsICase(flag, "/uninstall")) {
            options.mode = Mode::Uninstall;
        } else if (equalsICase(flag, "/help") || equalsICase(flag, "/?")) {
            options.mode = Mode::Help;
        } else if (equalsICase(flag, "/desktop")) {
            options.desktopShortcut = true;
        } else if (equalsICase(flag, "/nodesktop")) {
            options.desktopShortcut = false;
        } else if (equalsICase(flag, "/nostartmenu")) {
            options.startMenuShortcut = false;
        } else if (equalsICase(flag, "/startmenu")) {
            options.startMenuShortcut = true;
        } else if (equalsICase(flag, "/fromtemp")) {
            options.fromTemp = true;
        } else if (equalsICase(flag, "/nolaunch")) {
            options.noLaunch = true;
        } else if (equalsICase(flag, "/allusers")) {
            // 预留参数：装到 Program Files 需要 UAC 提权，当前版本刻意不做
            // （装 %LOCALAPPDATA% 是「永不弹 UAC」的前提）。明确报错好过静默忽略。
            options.error = "参数 /ALLUSERS 暂不支持：本安装器只做免提权的当前用户安装";
            return options;
        } else {
            options.error = "无法识别的参数：" + arg;
            return options;
        }
    }
    return options;
}

bool isUninstallInvocation(int argc, const char* const* argv)
{
    for (int i = 0; i < argc; ++i) {
        if (argv[i] == nullptr) continue;
        const std::string arg = argv[i];
        if (arg.empty()) continue;
        const char first = arg.front();
        if ((first == '/' || first == '-') && equalsICase(normalizeFlag(arg), "/uninstall")) {
            return true;
        }
    }
    return false;
}

} // namespace kc::installer
