// ═════════════════════════════════════════════════════════════════════════════
//  kc-installer-pack —— 把 payload 打包进安装器 stub，产出 KunClient-Setup-<ver>.exe
//
//  这是**构建期工具**，不随产品分发。它做三件事：
//    ① 递归读取待安装文件（主程序 exe + 资源目录），打成 zstd 容器；
//    ② 把容器追加到 stub（就是 installer_main.cpp 编出来、还没带 payload 的 exe）
//       末尾，并写 footer（格式见 payload_embed.h §2）；
//    ③ 校验产出：重新定位 payload、重读清单、核对文件数与大小 —— 打完立刻验证，
//       免得把一个「看着有 30MB 但装不上」的 exe 发出去。
//
//  用法：
//    kc-installer-pack --stub KunClient-Setup-stub.exe
//                      --output dist-static/KunClient-Setup-2.3.1.exe
//                      --exe dist-static/KunClient-2.3.1.exe
//                      --dir platform-tools=src/cpp/resources/platform-tools
//                      [--level 19] [--quiet]
//
//  `--exe <路径>`      → 容器里记作 `KunClient.exe`（安装目录根下的主程序）
//  `--dir <名>=<路径>` → 容器里记作 `<名>/<相对路径>`（可重复）
//  两者的目标名都是**容器内路径**，与安装器无关；安装器只负责把容器解到安装目录。
//
//  为什么不写在 CMake 里做 custom_command：payload 体积大，每次 ninja 都重打包
//  会让「改一行 UI 代码」变成等三分钟。打包是一次性的发版步骤，显式跑更合适。
//  要不要接进 build-release.sh 由发版脚本决定（那不是本文件的职责）。
//
//  🔴 容器内路径安全：buildContainer 会对每条路径跑 classifyRelativePath，
//     一个不符合规则的路径直接让打包失败。所以**不会**出现「打出来的包装不上」。
// ═════════════════════════════════════════════════════════════════════════════

#include "payload_embed.h"
#include "win_text.h"

#ifndef WIN32_LEAN_AND_MEAN
#  define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#  define NOMINMAX
#endif
#include <windows.h>

#include <shellapi.h> // CommandLineToArgvW：宽字符 argv 的权威来源

#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

namespace {

using namespace kc::installer;

struct Target {
    std::string containerPath; ///< 容器内路径（`/` 分隔）
    std::string sourcePath;    ///< 本机路径（UTF-8）
};

void print(const std::string& text)
{
    // 控制台可能是 GBK 代码页，中文会乱码。用 WriteConsoleW 保证不乱码；
    // 输出被重定向（管道/文件）时退回 UTF-8 字节流。
    const HANDLE handle = GetStdHandle(STD_OUTPUT_HANDLE);
    DWORD mode = 0;
    if (handle != INVALID_HANDLE_VALUE && GetConsoleMode(handle, &mode)) {
        std::wstring wide;
        if (utf8ToWide(text + "\n", &wide)) {
            DWORD written = 0;
            WriteConsoleW(handle, wide.c_str(), static_cast<DWORD>(wide.size()), &written,
                          nullptr);
            return;
        }
    }
    std::fwrite(text.data(), 1, text.size(), stdout);
    std::fputc('\n', stdout);
    std::fflush(stdout);
}

void printError(const std::string& text)
{
    const HANDLE handle = GetStdHandle(STD_ERROR_HANDLE);
    DWORD mode = 0;
    if (handle != INVALID_HANDLE_VALUE && GetConsoleMode(handle, &mode)) {
        std::wstring wide;
        if (utf8ToWide(text + "\n", &wide)) {
            DWORD written = 0;
            WriteConsoleW(handle, wide.c_str(), static_cast<DWORD>(wide.size()), &written,
                          nullptr);
            return;
        }
    }
    std::fwrite(text.data(), 1, text.size(), stderr);
    std::fputc('\n', stderr);
    std::fflush(stderr);
}

std::string formatBytes(std::uint64_t bytes)
{
    char buffer[64] = {};
    if (bytes >= (1ull << 20)) {
        std::snprintf(buffer, sizeof(buffer), "%.1f MB",
                      static_cast<double>(bytes) / static_cast<double>(1ull << 20));
    } else {
        std::snprintf(buffer, sizeof(buffer), "%llu KB",
                      static_cast<unsigned long long>(bytes / 1024));
    }
    return buffer;
}

bool readWholeFile(const std::string& pathUtf8, std::vector<std::uint8_t>* out,
                   std::string* error)
{
    std::wstring wide;
    if (!utf8ToWide(pathUtf8, &wide)) {
        *error = "路径不是合法 UTF-8：" + pathUtf8;
        return false;
    }
    HANDLE handle = CreateFileW(wide.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr,
                                OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (handle == INVALID_HANDLE_VALUE) {
        *error = "无法打开文件（Win32 错误 " + std::to_string(GetLastError()) + "）：" + pathUtf8;
        return false;
    }
    LARGE_INTEGER size{};
    if (GetFileSizeEx(handle, &size) == 0 || size.QuadPart < 0) {
        *error = "无法读取文件大小：" + pathUtf8;
        CloseHandle(handle);
        return false;
    }
    if (static_cast<std::uint64_t>(size.QuadPart) > kMaxImageSize) {
        *error = "文件过大：" + pathUtf8;
        CloseHandle(handle);
        return false;
    }
    try {
        out->resize(static_cast<std::size_t>(size.QuadPart));
    } catch (const std::bad_alloc&) {
        *error = "内存不足";
        CloseHandle(handle);
        return false;
    }
    std::size_t offset = 0;
    while (offset < out->size()) {
        const DWORD chunk =
            static_cast<DWORD>(std::min<std::size_t>(out->size() - offset, 1u << 20));
        DWORD read = 0;
        if (ReadFile(handle, out->data() + offset, chunk, &read, nullptr) == 0 || read == 0) {
            *error = "读取文件失败：" + pathUtf8;
            CloseHandle(handle);
            return false;
        }
        offset += read;
    }
    CloseHandle(handle);
    return true;
}

bool writeWholeFile(const std::string& pathUtf8, const std::uint8_t* data, std::size_t size,
                    std::string* error)
{
    std::wstring wide;
    if (!utf8ToWide(pathUtf8, &wide)) {
        *error = "路径不是合法 UTF-8：" + pathUtf8;
        return false;
    }
    HANDLE handle = CreateFileW(wide.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS,
                                FILE_ATTRIBUTE_NORMAL, nullptr);
    if (handle == INVALID_HANDLE_VALUE) {
        *error = "无法创建文件（Win32 错误 " + std::to_string(GetLastError()) + "）：" + pathUtf8;
        return false;
    }
    std::size_t offset = 0;
    while (offset < size) {
        const DWORD chunk = static_cast<DWORD>(std::min<std::size_t>(size - offset, 1u << 20));
        DWORD written = 0;
        if (WriteFile(handle, data + offset, chunk, &written, nullptr) == 0 || written == 0) {
            *error = "写入文件失败：" + pathUtf8;
            CloseHandle(handle);
            DeleteFileW(wide.c_str());
            return false;
        }
        offset += written;
    }
    if (CloseHandle(handle) == 0) {
        *error = "刷新文件失败（磁盘可能已满）：" + pathUtf8;
        DeleteFileW(wide.c_str());
        return false;
    }
    return true;
}

bool pathIsDirectory(const std::string& pathUtf8)
{
    std::wstring wide;
    if (!utf8ToWide(pathUtf8, &wide)) return false;
    const DWORD attributes = GetFileAttributesW(wide.c_str());
    return attributes != INVALID_FILE_ATTRIBUTES && (attributes & FILE_ATTRIBUTE_DIRECTORY) != 0;
}

bool pathExists(const std::string& pathUtf8)
{
    std::wstring wide;
    if (!utf8ToWide(pathUtf8, &wide)) return false;
    return GetFileAttributesW(wide.c_str()) != INVALID_FILE_ATTRIBUTES;
}

void showUsage()
{
    print("kc-installer-pack —— 把 payload 打进安装器 stub\n"
          "\n"
          "  --stub <路径>        安装器 stub（installer_main.cpp 编出的 exe，不带 payload）\n"
          "  --output <路径>      输出的 KunClient-Setup-<版本>.exe\n"
          "  --exe <路径>         主程序 exe，容器内记作 KunClient.exe\n"
          "  --dir <名>=<路径>    资源目录，容器内记作 <名>/<相对路径>（可重复）\n"
          "  --level <1..22>      zstd 压缩级别（默认 19）\n"
          "  --quiet              只输出错误\n"
          "\n"
          "注意：--stub 与 --output 可以是同一个文件（就地追加；重复执行不会叠加）。\n");
}

/// 把 --dir 指定的目录展开成「容器内路径 → 源路径」列表。
bool collectDirectory(const std::string& containerPrefix, const std::string& sourceDir,
                      std::vector<Target>* targets, std::string* error)
{
    if (!pathIsDirectory(sourceDir)) {
        *error = "不是目录或不存在：" + sourceDir;
        return false;
    }

    struct Pending {
        std::string absolute;
        std::string relative;
    };
    std::vector<Pending> stack;
    stack.push_back({ sourceDir, std::string() });

    while (!stack.empty()) {
        const Pending current = std::move(stack.back());
        stack.pop_back();

        std::wstring patternWide;
        if (!utf8ToWide(current.absolute + "\\*", &patternWide)) {
            *error = "路径不是合法 UTF-8：" + current.absolute;
            return false;
        }
        WIN32_FIND_DATAW findData{};
        HANDLE find = FindFirstFileW(patternWide.c_str(), &findData);
        if (find == INVALID_HANDLE_VALUE) {
            const DWORD code = GetLastError();
            if (code == ERROR_FILE_NOT_FOUND) continue;
            *error = "无法枚举目录（Win32 错误 " + std::to_string(code) + "）：" + current.absolute;
            return false;
        }

        std::vector<Pending> subdirs;
        do {
            const std::wstring nameWide = findData.cFileName;
            if (nameWide == L"." || nameWide == L"..") continue;
            if ((findData.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
                print("  跳过重解析点：" + current.relative);
                continue;
            }

            std::string name;
            if (!wideToUtf8(nameWide, &name)) {
                *error = "文件名无法转换为 UTF-8（目录：" + current.absolute + "）";
                FindClose(find);
                return false;
            }
            const std::string absolute = current.absolute + "\\" + name;
            const std::string relative =
                current.relative.empty() ? name : current.relative + "/" + name;

            if ((findData.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0) {
                subdirs.push_back({ absolute, relative });
                continue;
            }

            const std::string containerPath =
                containerPrefix.empty() ? relative : containerPrefix + "/" + relative;
            // 打包侧也跑一遍路径安全（buildContainer 会再查，这里查是为了早报错
            // 时能指明是哪个源文件带来的坏名字）。
            std::string safetyError;
            if (!isSafeRelativePath(containerPath, &safetyError)) {
                *error = safetyError + "（来自 " + absolute + "）";
                FindClose(find);
                return false;
            }
            targets->push_back({ containerPath, absolute });
        } while (FindNextFileW(find, &findData) != 0);
        FindClose(find);

        for (Pending& sub : subdirs) stack.push_back(std::move(sub));
    }
    return true;
}

} // namespace

int main(int argc, char** argv)
{
    // 参数按 UTF-8 处理：Win32 控制台程序默认拿到的是 ANSI 参数，中文路径会坏。
    // 改从宽字符命令行重取（CommandLineToArgvW 才是权威来源）。
    std::vector<std::string> args;
    {
        int wideArgc = 0;
        LPWSTR* wideArgv = CommandLineToArgvW(GetCommandLineW(), &wideArgc);
        if (wideArgv != nullptr) {
            for (int i = 0; i < wideArgc; ++i) {
                std::string utf8;
                if (wideToUtf8(wideArgv[i] ? wideArgv[i] : L"", &utf8)) args.push_back(utf8);
            }
            LocalFree(wideArgv);
        }
    }
    if (args.empty()) args.push_back("kc-installer-pack");
    (void)argc;
    (void)argv;

    std::string stubPath;
    std::string outputPath;
    std::string exePath;
    std::vector<std::pair<std::string, std::string>> dirs;
    int level = kDefaultCompressionLevel;
    bool quiet = false;

    for (std::size_t i = 1; i < args.size(); ++i) {
        const std::string& arg = args[i];
        const bool hasValue = i + 1 < args.size();
        if (arg == "--help" || arg == "-h" || arg == "/?") {
            showUsage();
            return 0;
        }
        if (arg == "--quiet") {
            quiet = true;
        } else if (arg == "--stub" && hasValue) {
            stubPath = args[++i];
        } else if (arg == "--output" && hasValue) {
            outputPath = args[++i];
        } else if (arg == "--exe" && hasValue) {
            exePath = args[++i];
        } else if (arg == "--level" && hasValue) {
            const int parsed = std::atoi(args[++i].c_str());
            if (parsed < 1 || parsed > 22) {
                printError("错误: --level 必须在 1..22 之间");
                return 2;
            }
            level = parsed;
        } else if (arg == "--dir" && hasValue) {
            const std::string spec = args[++i];
            const std::string::size_type equals = spec.find('=');
            if (equals == std::string::npos || equals == 0 || equals + 1 >= spec.size()) {
                printError("错误: --dir 需要写成 <名>=<路径>，实际是：" + spec);
                return 2;
            }
            dirs.push_back({ spec.substr(0, equals), spec.substr(equals + 1) });
        } else {
            printError("错误: 无法识别的参数 " + arg);
            showUsage();
            return 2;
        }
    }

    if (stubPath.empty() || outputPath.empty()) {
        printError("错误: --stub 与 --output 都是必需的");
        showUsage();
        return 2;
    }
    if (exePath.empty() && dirs.empty()) {
        printError("错误: 至少要给一个 --exe 或 --dir");
        showUsage();
        return 2;
    }

    // ── ① 收集目标 ────────────────────────────────────────────────────────
    std::vector<Target> targets;
    if (!exePath.empty()) {
        if (!pathExists(exePath)) {
            printError("错误: 找不到主程序 " + exePath);
            return 1;
        }
        targets.push_back({ "KunClient.exe", exePath });
    }
    for (const auto& dir : dirs) {
        if (!quiet) print("扫描 " + dir.first + " ← " + dir.second);
        std::string error;
        if (!collectDirectory(dir.first, dir.second, &targets, &error)) {
            printError("错误: " + error);
            return 1;
        }
    }
    if (targets.empty()) {
        printError("错误: 没有可打包的文件");
        return 1;
    }

    // ── ② 读原始字节 ──────────────────────────────────────────────────────
    std::vector<RawEntry> entries;
    std::uint64_t rawTotal = 0;
    try {
        entries.reserve(targets.size());
    } catch (const std::bad_alloc&) {
        printError("错误: 内存不足");
        return 1;
    }
    for (const Target& target : targets) {
        std::vector<std::uint8_t> bytes;
        std::string error;
        if (!readWholeFile(target.sourcePath, &bytes, &error)) {
            printError("错误: " + error);
            return 1;
        }
        rawTotal += bytes.size();
        RawEntry entry;
        entry.path = target.containerPath;
        entry.data.assign(reinterpret_cast<const char*>(bytes.data()), bytes.size());
        try {
            entries.push_back(std::move(entry));
        } catch (const std::bad_alloc&) {
            printError("错误: 内存不足");
            return 1;
        }
        if (!quiet) print("  读取 " + target.containerPath + "   (" + formatBytes(bytes.size()) + ")");
    }
    if (!quiet) print("共 " + std::to_string(entries.size()) + " 个文件，" + formatBytes(rawTotal));

    // ── ③ 打容器 ──────────────────────────────────────────────────────────
    std::string container;
    std::string error;
    if (!buildContainer(entries, &container, &error, level)) {
        printError("错误: 打包失败：" + error);
        return 1;
    }
    // 打包完就把原始数据放掉：91MB 的 entries 再留在这里没有意义。
    entries.clear();
    entries.shrink_to_fit();
    if (!quiet) {
        print("容器大小 " + formatBytes(container.size()) + "（压缩率 "
              + std::to_string(static_cast<int>(100.0 * static_cast<double>(container.size())
                                                / static_cast<double>(rawTotal == 0 ? 1 : rawTotal)))
              + "%）");
    }

    // ── ④ 追加到 stub ─────────────────────────────────────────────────────
    std::vector<std::uint8_t> image;
    if (!readWholeFile(stubPath, &image, &error)) {
        printError("错误: " + error);
        return 1;
    }
    if (!appendPayload(&image, reinterpret_cast<const std::uint8_t*>(container.data()),
                       container.size(), &error)) {
        printError("错误: 无法追加 payload：" + error);
        return 1;
    }
    if (!writeWholeFile(outputPath, image.data(), image.size(), &error)) {
        printError("错误: " + error);
        return 1;
    }
    if (!quiet) print("已写出 " + outputPath + "   (" + formatBytes(image.size()) + ")");

    // ── ⑤ 自检：读回来重新解析一遍 ────────────────────────────────────────
    //  「打完了」和「能装上」是两件事。这里把产出的文件重新 mmap 式读回、定位
    //  payload、解析清单，确认文件数与总大小都对得上 —— 一个打错的包在这里就该
    //  失败，而不是等用户双击后报「安装包数据损坏」。
    std::vector<std::uint8_t> verify;
    if (!readWholeFile(outputPath, &verify, &error)) {
        printError("错误: 自检读回失败：" + error);
        return 1;
    }
    std::size_t payloadOffset = 0;
    std::size_t payloadSize = 0;
    if (!locatePayload(verify.data(), verify.size(), &payloadOffset, &payloadSize, &error)) {
        printError("错误: 自检失败——产出的 exe 里定位不到 payload：" + error);
        return 1;
    }
    std::vector<ContainerFile> manifest;
    if (!readContainerManifest(verify.data() + payloadOffset, payloadSize, &manifest, &error)) {
        printError("错误: 自检失败——payload 清单解析不出来：" + error);
        return 1;
    }
    std::uint64_t verifyTotal = 0;
    for (const ContainerFile& file : manifest) verifyTotal += file.rawSize;
    if (manifest.size() != targets.size() || verifyTotal != rawTotal) {
        printError("错误: 自检失败——清单与实际不符（文件 " + std::to_string(manifest.size())
                   + "/" + std::to_string(targets.size()) + "，字节 "
                   + std::to_string(verifyTotal) + "/" + std::to_string(rawTotal) + "）");
        return 1;
    }
    if (!quiet) {
        print("自检通过：" + std::to_string(manifest.size()) + " 个文件，" + formatBytes(verifyTotal)
              + " 解压后大小；payload 位于镜像偏移 " + std::to_string(payloadOffset));
        print("安装器已就绪。默认安装到 %LOCALAPPDATA%\\Programs\\KunClient（免提权）。");
    }
    return 0;
}
