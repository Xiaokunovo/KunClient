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

        // `/D=` 特判：它把**剩余全部内容**吞进路径，然后解析结束。
        //  必须先于通用参数判断 —— `/D=C:\a` 也以 `/` 开头，会被当成普通参数。
        //  注意 Windows 也允许 `-D=`（cmd 用户习惯），同样接受。
        if (hasSlash && startsWithICase(arg, "/d=", 3)) {
            std::string value = arg.substr(3);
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
            return options;
        }

        if (!hasSlash) {
            options.error = "无法识别的参数：" + arg;
            return options;
        }

        if (equalsICase(arg, "/s") || equalsICase(arg, "/silent")) {
            // 只记标志，不改 mode —— 见 Options::silent 的注释：`/UNINSTALL /S`
            // 必须是「静默卸载」，把 mode 改成 Silent 就表达不出来了。
            options.silent = true;
        } else if (equalsICase(arg, "/uninstall")) {
            options.mode = Mode::Uninstall;
        } else if (equalsICase(arg, "/help") || equalsICase(arg, "/?")) {
            options.mode = Mode::Help;
        } else if (equalsICase(arg, "/desktop")) {
            options.desktopShortcut = true;
        } else if (equalsICase(arg, "/nodesktop")) {
            options.desktopShortcut = false;
        } else if (equalsICase(arg, "/nostartmenu")) {
            options.startMenuShortcut = false;
        } else if (equalsICase(arg, "/startmenu")) {
            options.startMenuShortcut = true;
        } else if (equalsICase(arg, "/fromtemp")) {
            options.fromTemp = true;
        } else if (equalsICase(arg, "/allusers")) {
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
        if ((first == '/' || first == '-') && equalsICase(arg, "/uninstall")) return true;
    }
    return false;
}

} // namespace kc::installer
