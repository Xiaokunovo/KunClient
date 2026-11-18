#include "installer/cmdline.h"
#include "installer/payload_embed.h"

#ifndef WIN32_LEAN_AND_MEAN
#  define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#  define NOMINMAX
#endif
#include <windows.h>

#include <cstdio>
#include <cstring>
#include <string>
#include <vector>

// ─────────────────────────────────────────────────────────────────────────────
//  安装器 payload 容器 + 命令行解析的回归测试
//
//  这一组测试的重点是**安全**，不是「能不能解压」：
//    ① 🔴 zip-slip：`../evil` / `C:/evil` / `//server/share/x` 必须被拒绝，
//       而且要能证明「一个文件都没写出去」（不是跳过错的那条、继续装别的）。
//       这是安装器最经典的漏洞类别，所以用一张**穷举表**钉死每种绕法。
//    ② 损坏输入：截断、magic 错、版本错、偏移越界、压缩数据坏 —— 全部必须
//       返回 false 带错误，不能崩、不能读越界（用 ASAN 跑更有意义）。
//    ③ 正常路径：打包 → 解压 → 逐字节一致，含空文件、多级嵌套、中文文件名。
//    ④ 命令行：/D= 必须吞掉后续参数、/S 与 /UNINSTALL 可组合、未知参数报错。
//
//  风格与 tests/ 下其它测试一致：手写 check()、失败数累计、末尾打印。
//  刻意**不**用 Qt：被测代码就是零 Qt 的（安装器要能在没有 Qt 的机器上跑），
//  测试也不该引入 Qt —— 否则「Qt 未初始化」这类假失败会混进来。
// ─────────────────────────────────────────────────────────────────────────────

namespace {

int failures = 0;

void check(bool ok, const char* what)
{
    if (!ok) {
        std::fprintf(stderr, "FAIL: %s\n", what);
        ++failures;
    }
}

void checkEq(int actual, int expected, const char* what)
{
    if (actual != expected) {
        std::fprintf(stderr, "FAIL: %s (expected %d, got %d)\n", what, expected, actual);
        ++failures;
    }
}

// ── 临时目录（RAII）──────────────────────────────────────────────────────────
//  用 %TEMP% 下的唯一子目录；析构时递归删除。不依赖 Qt 的 QTemporaryDir。
class TempDir
{
public:
    TempDir()
    {
        wchar_t base[MAX_PATH] = {};
        const DWORD length = GetTempPathW(MAX_PATH, base);
        if (length == 0 || length > MAX_PATH) return;
        static unsigned counter = 0;
        for (int attempt = 0; attempt < 100; ++attempt) {
            wchar_t name[128] = {};
            std::swprintf(name, 128, L"kc-installer-test-%lu-%u-%d",
                          static_cast<unsigned long>(GetCurrentProcessId()), ++counter, attempt);
            m_path = std::wstring(base) + name;
            if (CreateDirectoryW(m_path.c_str(), nullptr) != 0) return;
            if (GetLastError() != ERROR_ALREADY_EXISTS) return;
        }
        m_path.clear();
    }
    ~TempDir() { removeRecursive(m_path); }

    TempDir(const TempDir&) = delete;
    TempDir& operator=(const TempDir&) = delete;

    bool valid() const { return !m_path.empty(); }
    const std::wstring& wide() const { return m_path; }
    std::string utf8() const
    {
        std::string out;
        if (!kc::installer::wideToUtf8(m_path, &out)) return {};
        return out;
    }
    /// 子路径（宽字符）。
    std::wstring wideChild(const std::wstring& relative) const
    {
        return m_path + L"\\" + relative;
    }

private:
    static void removeRecursive(const std::wstring& path)
    {
        if (path.empty()) return;
        const DWORD attributes = GetFileAttributesW(path.c_str());
        if (attributes == INVALID_FILE_ATTRIBUTES) return;
        if ((attributes & FILE_ATTRIBUTE_DIRECTORY) == 0) {
            DeleteFileW(path.c_str());
            return;
        }
        WIN32_FIND_DATAW data{};
        HANDLE find = FindFirstFileW((path + L"\\*").c_str(), &data);
        if (find != INVALID_HANDLE_VALUE) {
            do {
                const std::wstring name = data.cFileName;
                if (name == L"." || name == L"..") continue;
                removeRecursive(path + L"\\" + name);
            } while (FindNextFileW(find, &data) != 0);
            FindClose(find);
        }
        RemoveDirectoryW(path.c_str());
    }

    std::wstring m_path;
};

bool fileExistsWide(const std::wstring& path)
{
    const DWORD attributes = GetFileAttributesW(path.c_str());
    return attributes != INVALID_FILE_ATTRIBUTES && (attributes & FILE_ATTRIBUTE_DIRECTORY) == 0;
}

bool readFileWide(const std::wstring& path, std::string* out)
{
    HANDLE handle = CreateFileW(path.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr,
                                OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (handle == INVALID_HANDLE_VALUE) return false;
    LARGE_INTEGER size{};
    if (GetFileSizeEx(handle, &size) == 0) {
        CloseHandle(handle);
        return false;
    }
    out->clear();
    out->resize(static_cast<std::size_t>(size.QuadPart));
    std::size_t offset = 0;
    while (offset < out->size()) {
        DWORD read = 0;
        const DWORD chunk = static_cast<DWORD>(out->size() - offset);
        if (ReadFile(handle, out->data() + offset, chunk, &read, nullptr) == 0 || read == 0) {
            CloseHandle(handle);
            return false;
        }
        offset += read;
    }
    CloseHandle(handle);
    return true;
}

/// 逐级创建目录（CreateDirectoryW 只建**一级**，`sub/deeper` 必须先建 `sub`）。
/// 测试夹具自己建深层目录时会踩这个坑，所以单独写一个。
void createDirectories(const std::wstring& path)
{
    std::wstring::size_type position = 0;
    while ((position = path.find(L'\\', position)) != std::wstring::npos) {
        if (position > 0) CreateDirectoryW(path.substr(0, position).c_str(), nullptr);
        ++position;
    }
    CreateDirectoryW(path.c_str(), nullptr);
}

/// 统计目录树里的文件数（含子目录）。
int countFilesRecursive(const std::wstring& path)
{
    const DWORD attributes = GetFileAttributesW(path.c_str());
    if (attributes == INVALID_FILE_ATTRIBUTES) return 0;
    if ((attributes & FILE_ATTRIBUTE_DIRECTORY) == 0) return 1;

    int count = 0;
    WIN32_FIND_DATAW data{};
    HANDLE find = FindFirstFileW((path + L"\\*").c_str(), &data);
    if (find == INVALID_HANDLE_VALUE) return 0;
    do {
        const std::wstring name = data.cFileName;
        if (name == L"." || name == L"..") continue;
        count += countFilesRecursive(path + L"\\" + name);
    } while (FindNextFileW(find, &data) != 0);
    FindClose(find);
    return count;
}

/// 把容器解压到 dir；返回是否成功（顺带把错误消息留在 *error）。
bool extract(const std::string& container, const TempDir& dir, std::string* error)
{
    return kc::installer::extractContainer(
        reinterpret_cast<const std::uint8_t*>(container.data()), container.size(), dir.utf8(),
        error, {});
}

// ── 测试：zip-slip 防护（最重要的一组）──────────────────────────────────────
void testPathSafetyTable()
{
    using kc::installer::classifyRelativePath;
    using kc::installer::PathSafety;

    struct Case {
        const char* path;
        PathSafety expected;
        const char* why;
    };
    // 这张表就是「安装器不得被穿越」的规格说明。每一种都是真实出现过的绕过手法：
    //   · `../evil`               —— 最朴素的目录穿越
    //   · `..\evil`               —— Windows 反斜杠版本，只查 `/` 的实现会漏
    //   · `a/../../evil`          —— 前面垫一层正常目录，骗过「只查开头」的实现
    //   · `a\..\..\evil`          —— 同上但混用分隔符
    //   · `/x`、`\x`、`\\srv\sh`  —— 绝对路径 / UNC
    //   · `C:/x`、`C:x`、`D:\x`   —— 盘符（含「驱动器相对」形式）
    //   · `a.txt:stream`          —— NTFS 备用数据流
    //   · `.. ` / `... `          —— 尾随空格会被 Win32 裁掉，变成 `..`
    //   · `a//b`、`a/`            —— 空段
    //   · `CON`、`con.txt`、`NUL` —— 保留设备名
    //   · `a<b`、`a|b`、`a?b`     —— 非法字符
    const Case cases[] = {
        // ── 必须拒绝 ──
        { "../evil.txt", PathSafety::Parent, "parent traversal with forward slash" },
        { "..\\evil.txt", PathSafety::Parent, "parent traversal with backslash" },
        { "a/../../evil.txt", PathSafety::Parent, "traversal after a normal segment" },
        { "a\\..\\..\\evil.txt", PathSafety::Parent, "mixed separators traversal" },
        { "a/.. ", PathSafety::Parent, "trailing space normalized to .." },
        { "./evil.txt", PathSafety::DotSegment, "current-dir segment" },
        { "a/./b.txt", PathSafety::DotSegment, "dot segment in the middle" },
        { "/evil.txt", PathSafety::Absolute, "leading forward slash" },
        { "\\evil.txt", PathSafety::Absolute, "leading backslash" },
        { "//server/share/evil.txt", PathSafety::Absolute, "UNC path (forward slashes)" },
        { "\\\\server\\share\\evil.txt", PathSafety::Absolute, "UNC path (backslashes)" },
        { "C:/evil.txt", PathSafety::DriveLetter, "drive letter with slash" },
        { "C:\\evil.txt", PathSafety::DriveLetter, "drive letter with backslash" },
        { "C:evil.txt", PathSafety::DriveLetter, "drive-relative path" },
        { "a.txt:hidden", PathSafety::DriveLetter, "NTFS alternate data stream" },
        { "a//b.txt", PathSafety::EmptySegment, "consecutive separators" },
        { "a\\\\b.txt", PathSafety::EmptySegment, "consecutive backslashes" },
        { "a/", PathSafety::EmptySegment, "trailing separator" },
        { "a\\", PathSafety::EmptySegment, "trailing backslash" },
        { "CON", PathSafety::ReservedName, "reserved device name" },
        { "con.txt", PathSafety::ReservedName, "reserved name with extension" },
        { "NUL/file.txt", PathSafety::ReservedName, "reserved name as a directory" },
        { "COM1", PathSafety::ReservedName, "reserved COM port name" },
        { "a<b.txt", PathSafety::IllegalChar, "illegal '<' character" },
        { "a|b.txt", PathSafety::IllegalChar, "illegal '|' character" },
        { "a?b.txt", PathSafety::IllegalChar, "illegal '?' wildcard" },
        { "a*b.txt", PathSafety::IllegalChar, "illegal '*' wildcard" },
        { "a\"b.txt", PathSafety::IllegalChar, "illegal double quote" },
        { "a\x01.txt", PathSafety::IllegalChar, "control character" },
        { "trailing.", PathSafety::TrailingDotOrSpace, "trailing dot stripped by Win32" },
        { "trailing ", PathSafety::TrailingDotOrSpace, "trailing space stripped by Win32" },
        { "", PathSafety::Empty, "empty path" },

        // ── 必须接受（别把正常文件名误杀）──
        { "KunClient.exe", PathSafety::Ok, "plain file at the root" },
        { "platform-tools/adb.exe", PathSafety::Ok, "one directory level" },
        { "platform-tools/sqlite/data.db", PathSafety::Ok, "two directory levels" },
        { "a/b/c/d/e/f/g.txt", PathSafety::Ok, "deep nesting" },
        { "scrcpy\\scrcpy.exe", PathSafety::Ok, "backslash separators accepted" },
        { "file with spaces.txt", PathSafety::Ok, "spaces inside a segment are fine" },
        { "hidden.txt", PathSafety::Ok, "leading dot is not a traversal" },
        { "a.b.c", PathSafety::Ok, "dots inside a name are fine" },
        { "conifer.txt", PathSafety::Ok, "prefix of a reserved name is fine" },
        { "CONSOLE.txt", PathSafety::Ok, "reserved name as a prefix is fine" },
        { "\xe4\xb8\xad\xe6\x96\x87/\xe6\x9d\xa5\xe6\xba\x90.txt", PathSafety::Ok,
          "UTF-8 CJK path (typical resource file)" },
    };

    for (const Case& item : cases) {
        std::string detail;
        const PathSafety verdict = classifyRelativePath(item.path, &detail);
        if (verdict != item.expected) {
            std::fprintf(stderr, "FAIL: path safety [%s]: expected %s, got %s\n", item.why,
                         kc::installer::pathSafetyName(item.expected),
                         kc::installer::pathSafetyName(verdict));
            ++failures;
        }
    }
}

// ── 测试：绝对拒绝（一个文件都不写）─────────────────────────────────────────
void testZipSlipRejectsWholeContainer()
{
    // 关键场景：一个容器里**同时**有合法文件和不合法文件。正确行为是「整包拒绝，
    // 一个文件都不写」——如果实现是「跳过错的那条继续装」，用户会看到安装失败
    // 但目录里已经躺着一半文件，清理逻辑还得以它为据。
    TempDir dir;
    check(dir.valid(), "temp dir created for zip-slip test");
    if (!dir.valid()) return;

    // 先用 buildContainer 造一个**合法**容器，再直接把 TOC 里的某条路径改坏 ——
    // 这样绕过了 buildContainer 的校验，模拟「恶意构造的容器」。
    //
    // ⚠️ 改路径必须在**等长**的前提下原地覆盖（容器是紧凑布局，改长度要重排
    //    整张 TOC）。所以替身路径按长度挑：
    //      `victim2.txt` (11) → `..\evil.txt` (11)
    std::vector<kc::installer::RawEntry> entries = {
        { "safe-1.txt", "one" },
        { "victim2.txt", "two" },
    };
    std::string container;
    std::string error;
    check(kc::installer::buildContainer(entries, &container, &error, 3),
          "buildContainer succeeds for the zip-slip fixture");
    if (container.empty()) return;

    const std::string needle = "victim2.txt";
    const std::string replacement = "..\\evil.txt";
    check(needle.size() == replacement.size(), "fixture paths have equal length");
    const std::size_t position = container.find(needle);
    check(position != std::string::npos, "fixture path found in container");
    if (position == std::string::npos) return;
    container.replace(position, needle.size(), replacement);

    std::string extractError;
    const bool ok = extract(container, dir, &extractError);
    check(!ok, "container with `..` path is rejected outright");
    check(!extractError.empty(), "rejection carries an error message");
    check(extractError.find("..") != std::string::npos
              || extractError.find("穿越") != std::string::npos,
          "rejection message names the offending path");

    // 最重要的断言：**合法的那两个文件一个都不许出现**。
    check(countFilesRecursive(dir.wide()) == 0,
          "nothing was written when any path is unsafe (all-or-nothing)");
    check(!fileExistsWide(dir.wideChild(L"safe-1.txt")),
          "the first valid file was NOT written either");
    check(!fileExistsWide(L"..\\evil.txt"), "no traversal file appeared next to the temp dir");
}

void testAbsolutePathRejectedInContainer()
{
    // 盘符路径：把 TOC 路径原地改成长度相同的 `C:/evil.b`（9 字节）。
    //  等长是硬要求 —— 容器是紧凑布局，改长度要重排整张 TOC（见 zip-slip 测试）。
    std::vector<kc::installer::RawEntry> entries = {
        { "ok-1.txt", "one" },
        { "abs-2.bin", "two" }, // 9 字节
    };
    std::string container;
    std::string error;
    if (!kc::installer::buildContainer(entries, &container, &error, 3)) {
        check(false, "buildContainer succeeds for the absolute-path fixture");
        return;
    }
    const std::string needle = "abs-2.bin";
    const std::string replacement = "C:/evil.b";
    check(needle.size() == replacement.size(), "absolute-path fixture has equal length");
    const std::size_t position = container.find(needle);
    if (position == std::string::npos) {
        check(false, "absolute-path fixture path found");
        return;
    }
    container.replace(position, needle.size(), replacement);

    TempDir dir;
    if (!dir.valid()) {
        check(false, "temp dir created for absolute-path test");
        return;
    }
    std::string extractError;
    check(!extract(container, dir, &extractError), "container with a drive-letter path is rejected");
    check(countFilesRecursive(dir.wide()) == 0, "no files written for a drive-letter container");
}

void testBuildRejectsUnsafeSourcePath()
{
    // 打包侧也必须拒绝：一个打进去就装不上的包，不该被生产出来。
    std::vector<kc::installer::RawEntry> entries = { { "../escape.txt", "x" } };
    std::string container;
    std::string error;
    check(!kc::installer::buildContainer(entries, &container, &error, 3),
          "buildContainer refuses a `..` path");
    check(!error.empty(), "buildContainer reports why it refused");

    std::vector<kc::installer::RawEntry> absolute = { { "C:/escape.txt", "x" } };
    error.clear();
    check(!kc::installer::buildContainer(absolute, &container, &error, 3),
          "buildContainer refuses an absolute path");
}

// ── 测试：正常往返 ──────────────────────────────────────────────────────────
void testRoundTrip()
{
    TempDir dir;
    check(dir.valid(), "temp dir created for round-trip test");
    if (!dir.valid()) return;

    // 覆盖：普通文件、空文件、二进制（含 NUL）、深层嵌套、中文名、大一点的块
    // （跨 1 MiB 读写块边界，验证分块写/读的循环写对了）。
    std::string big(3 * 1024 * 1024 + 7, '\0');
    for (std::size_t i = 0; i < big.size(); ++i) {
        big[i] = static_cast<char>((i * 31u + 7u) & 0xFF);
    }
    std::string binary;
    binary.push_back('\0');
    binary.push_back('\x01');
    binary.push_back('\xFF');
    binary.append("tail");

    std::vector<kc::installer::RawEntry> entries = {
        { "main.exe", big },
        { "empty.bin", std::string() },
        { "nested/deep/leaf.txt", "leaf content" },
        { "a/b/c/d/e/f/g.txt", "very deep" },
        { "\xe4\xb8\xad\xe6\x96\x87.txt", "cjk name content" }, // 中文.txt
        { "binary.dat", binary },
        { "spaces in name.txt", "ok" },
    };

    std::string container;
    std::string error;
    check(kc::installer::buildContainer(entries, &container, &error, 3),
          "buildContainer succeeds on a representative file set");
    if (container.empty()) {
        std::fprintf(stderr, "  (buildContainer error: %s)\n", error.c_str());
        return;
    }

    // 容器头部的自证：magic + version + fileCount。
    check(container.size() > kc::installer::kHeaderSize, "container is longer than its header");
    check(std::memcmp(container.data(), kc::installer::kContainerMagic, 8) == 0,
          "container starts with the KCINST01 magic");
    check(container[8] == 1 && container[9] == 0 && container[10] == 0 && container[11] == 0,
          "container version field is little-endian 1");

    // 清单可读，且条目数与输入一致。
    std::vector<kc::installer::ContainerFile> manifest;
    check(kc::installer::readContainerManifest(
              reinterpret_cast<const std::uint8_t*>(container.data()), container.size(),
              &manifest, &error),
          "readContainerManifest succeeds");
    checkEq(static_cast<int>(manifest.size()), static_cast<int>(entries.size()),
            "manifest entry count matches the input");

    // 条目按路径升序（可复现性契约）。
    bool sorted = true;
    for (std::size_t i = 1; i < manifest.size(); ++i) {
        if (!(manifest[i - 1].path < manifest[i].path)) sorted = false;
    }
    check(sorted, "manifest entries are sorted by path (reproducible output)");

    // 解压 → 逐字节比对。
    std::string extractError;
    check(extract(container, dir, &extractError), "extractContainer succeeds");
    if (!extractError.empty()) std::fprintf(stderr, "  (extract error: %s)\n", extractError.c_str());

    for (const kc::installer::RawEntry& entry : entries) {
        std::wstring relative;
        if (!kc::installer::utf8ToWide(kc::installer::toWindowsRelative(entry.path), &relative)) {
            check(false, "test path converts to wide characters");
            continue;
        }
        const std::wstring target = dir.wideChild(relative);
        std::string actual;
        if (!readFileWide(target, &actual)) {
            std::fprintf(stderr, "FAIL: extracted file is missing: %s\n", entry.path.c_str());
            ++failures;
            continue;
        }
        if (actual != entry.data) {
            std::fprintf(stderr, "FAIL: extracted bytes differ: %s (expected %zu, got %zu)\n",
                         entry.path.c_str(), entry.data.size(), actual.size());
            ++failures;
        }
    }
    checkEq(countFilesRecursive(dir.wide()), static_cast<int>(entries.size()),
            "exactly the expected number of files was extracted");
}

void testDeterministicBuilding()
{
    // 同样输入两次打包必须逐字节相同（条目排序 + 无时间戳的直接后果）。
    std::vector<kc::installer::RawEntry> entries = {
        { "z.txt", "last" },
        { "a.txt", "first" },
        { "m/n.txt", "middle" },
    };
    std::string first;
    std::string second;
    std::string error;
    check(kc::installer::buildContainer(entries, &first, &error, 3), "first build succeeds");
    check(kc::installer::buildContainer(entries, &second, &error, 3), "second build succeeds");
    check(first == second, "packing the same input twice yields identical bytes");
}

void testOverwriteExistingFile()
{
    // 重复安装（升级）时会覆盖已存在的文件 —— 覆盖必须成功，且内容要更新。
    TempDir dir;
    if (!dir.valid()) {
        check(false, "temp dir created for overwrite test");
        return;
    }

    std::vector<kc::installer::RawEntry> first = { { "app.exe", "version 1" } };
    std::string container;
    std::string error;
    check(kc::installer::buildContainer(first, &container, &error, 3), "first container builds");
    check(extract(container, dir, &error), "first extract succeeds");

    std::vector<kc::installer::RawEntry> second = { { "app.exe", "version 2 is longer" } };
    std::string container2;
    check(kc::installer::buildContainer(second, &container2, &error, 3),
          "second container builds");
    check(extract(container2, dir, &error), "second extract succeeds (overwrite path)");

    std::string actual;
    check(readFileWide(dir.wideChild(L"app.exe"), &actual), "overwritten file is readable");
    check(actual == "version 2 is longer", "overwritten file holds the new content");
}

void testSymlinkedDirectoryRejected()
{
    // 🔴 物理层防线：安装目录里预先放一个 junction 指向别处，解压必须拒绝。
    //  这一条是词法检查拦不住的 —— 路径本身完全合法（`link/pwned.txt`）。
    //  用 CreateSymbolicLinkW（需要开发者模式或管理员）：没有权限时**跳过**
    //  而不是假失败，否则测试在普通账号下永远是红的。
    TempDir dir;
    TempDir outside;
    if (!dir.valid() || !outside.valid()) {
        check(false, "temp dirs created for symlink test");
        return;
    }

    const std::wstring link = dir.wideChild(L"link");
    // CreateSymbolicLinkW 在 Win7 上不存在，所以动态取地址。用 GetProcAddress
    // 返回的 FARPROC 强转成目标签名是 Win32 的常规做法，但 GCC 会报
    // -Wcast-function-type；用 memcpy 走一层 void* 既消警告也保持行为。
    using CreateSymbolicLinkProc = BOOLEAN(WINAPI*)(LPCWSTR, LPCWSTR, DWORD);
    CreateSymbolicLinkProc createLink = nullptr;
    {
        const auto raw = GetProcAddress(GetModuleHandleW(L"kernel32.dll"), "CreateSymbolicLinkW");
        static_assert(sizeof(createLink) == sizeof(raw), "function pointer sizes must match");
        std::memcpy(&createLink, &raw, sizeof(raw));
    }
    bool linked = false;
    if (createLink != nullptr) {
        // SYMBOLIC_LINK_FLAG_DIRECTORY(0x1) | ALLOW_UNPRIVILEGED_CREATE(0x2)
        linked = createLink(link.c_str(), outside.wide().c_str(), 0x1 | 0x2) != 0;
    }
    if (!linked) {
        std::printf("  (skipping symlink test: cannot create a directory symlink here)\n");
        return;
    }

    std::vector<kc::installer::RawEntry> entries = { { "link/pwned.txt", "escaped" } };
    std::string container;
    std::string error;
    if (!kc::installer::buildContainer(entries, &container, &error, 3)) {
        check(false, "symlink fixture container builds");
        return;
    }
    std::string extractError;
    const bool ok = extract(container, dir, &extractError);
    check(!ok, "extraction through a directory symlink is rejected");
    check(!fileExistsWide(outside.wideChild(L"pwned.txt")),
          "nothing was written outside the install root through the symlink");
}

// ── 测试：损坏输入 ──────────────────────────────────────────────────────────
void testCorruptContainers()
{
    std::vector<kc::installer::RawEntry> entries = { { "a.txt", "content a" },
                                                     { "b.txt", "content b" } };
    std::string container;
    std::string error;
    if (!kc::installer::buildContainer(entries, &container, &error, 3)) {
        check(false, "corruption fixture builds");
        return;
    }

    TempDir dir;
    if (!dir.valid()) {
        check(false, "temp dir created for corruption test");
        return;
    }

    const auto* bytes = reinterpret_cast<const std::uint8_t*>(container.data());
    std::vector<kc::installer::ContainerFile> manifest;
    std::string extractError;

    // ① 全部截断点：从 0 到 size-1 逐个解压，必须全部失败且不崩。
    //    （容器很小，逐字节跑一遍不影响测试时长。）
    int truncatedAccepted = 0;
    for (std::size_t truncate = 0; truncate < container.size(); ++truncate) {
        if (kc::installer::extractContainer(bytes, truncate, dir.utf8(), &extractError, {})) {
            ++truncatedAccepted;
        }
    }
    checkEq(truncatedAccepted, 0, "every truncation of the container is rejected");

    // ② magic 错。
    {
        std::string broken = container;
        broken[0] = 'X';
        check(!kc::installer::readContainerManifest(
                  reinterpret_cast<const std::uint8_t*>(broken.data()), broken.size(), &manifest,
                  &extractError),
              "wrong magic is rejected");
    }

    // ③ 版本号错（改成 99）。
    {
        std::string broken = container;
        broken[8] = 99;
        check(!kc::installer::readContainerManifest(
                  reinterpret_cast<const std::uint8_t*>(broken.data()), broken.size(), &manifest,
                  &extractError),
              "unsupported version is rejected");
    }

    // ④ 保留字段非 0。
    {
        std::string broken = container;
        broken[16] = 1; // flags
        check(!kc::installer::readContainerManifest(
                  reinterpret_cast<const std::uint8_t*>(broken.data()), broken.size(), &manifest,
                  &extractError),
              "non-zero reserved field is rejected");
    }

    // ⑤ 文件数被改成天文数字（TOC 长度溢出）。
    {
        std::string broken = container;
        broken[12] = '\xFF';
        broken[13] = '\xFF';
        broken[14] = '\xFF';
        broken[15] = '\x7F';
        check(!kc::installer::readContainerManifest(
                  reinterpret_cast<const std::uint8_t*>(broken.data()), broken.size(), &manifest,
                  &extractError),
              "absurd file count is rejected");
    }

    // ⑥ 某条的 dataOffset 被推到容器外。
    {
        std::string broken = container;
        const std::size_t secondEntry = kc::installer::kHeaderSize + kc::installer::kTocEntrySize;
        for (int i = 0; i < 8; ++i) broken[secondEntry + 24 + static_cast<std::size_t>(i)] = '\xFF';
        check(!kc::installer::readContainerManifest(
                  reinterpret_cast<const std::uint8_t*>(broken.data()), broken.size(), &manifest,
                  &extractError),
              "out-of-bounds data offset is rejected");
    }

    // ⑦ 声明的 rawSize 被改大（解压后长度不符）。
    {
        std::string broken = container;
        // 第一条的 rawSize 在 header + 8 处，改成一个大得多的值。
        const std::size_t rawSizeField = kc::installer::kHeaderSize + 8;
        broken[rawSizeField] = 0x00;    // 4000 字节，仍在上限内但内容对不上
        broken[rawSizeField + 1] = 0x0F;
        broken[rawSizeField + 2] = 0x00;
        broken[rawSizeField + 3] = 0x00;
        check(!kc::installer::readContainerManifest(
                  reinterpret_cast<const std::uint8_t*>(broken.data()), broken.size(), &manifest,
                  &extractError)
                  || !kc::installer::extractContainer(
                         reinterpret_cast<const std::uint8_t*>(broken.data()), broken.size(),
                         dir.utf8(), &extractError, {}),
              "mismatched declared size is rejected");
    }

    // ⑧ 压缩数据被篡改（改中间一个字节）。
    {
        std::string broken = container;
        broken[broken.size() - 1] ^= 0x5A;
        check(!kc::installer::extractContainer(
                  reinterpret_cast<const std::uint8_t*>(broken.data()), broken.size(), dir.utf8(),
                  &extractError, {}),
              "corrupted compressed data is rejected");
    }

    // ⑨ nullptr / 零长度。
    check(!kc::installer::readContainerManifest(nullptr, 0, &manifest, &extractError),
          "null container is rejected");
    check(!kc::installer::extractContainer(nullptr, 0, dir.utf8(), &extractError, {}),
          "null container is rejected by extractContainer");

    // 损坏输入从头到尾都没崩，也没写文件。
    check(countFilesRecursive(dir.wide()) == 0,
          "corrupt containers left no files behind in the temp dir");
}

// ── 测试：目录打包 ──────────────────────────────────────────────────────────
void testBuildFromDirectory()
{
    TempDir source;
    TempDir destination;
    if (!source.valid() || !destination.valid()) {
        check(false, "temp dirs created for build-from-dir test");
        return;
    }

    // 造一棵小树：两个文件 + 一个空文件 + 一个空目录。
    //  ⚠️ 相对路径用**反斜杠**：这个夹具是靠 Win32 API 直接建文件，不是容器路径，
    //     Win32 的 CreateFileW 只认 `\`。
    struct Fixture {
        const wchar_t* relative;
        const char* content;
    };
    const Fixture fixtures[] = {
        { L"main.exe", "MZ fake executable" },
        { L"sub\\data.bin", "binary payload" },
        { L"sub\\deeper\\note.txt", "deep note" },
        { L"empty.txt", "" },
    };
    for (const Fixture& item : fixtures) {
        const std::wstring path = source.wideChild(item.relative);
        // 建父目录 —— 必须逐级（CreateDirectoryW 不建中间层）。
        createDirectories(path.substr(0, path.find_last_of(L'\\')));
        HANDLE handle = CreateFileW(path.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS,
                                    FILE_ATTRIBUTE_NORMAL, nullptr);
        if (handle == INVALID_HANDLE_VALUE) {
            std::fprintf(stderr, "  (failed to create fixture %ls, GetLastError=%lu)\n",
                         item.relative, static_cast<unsigned long>(GetLastError()));
            check(false, "fixture file created");
            continue;
        }
        DWORD written = 0;
        if (item.content[0] != '\0') {
            WriteFile(handle, item.content, static_cast<DWORD>(std::strlen(item.content)),
                      &written, nullptr);
        }
        CloseHandle(handle);
    }
    // 空目录不该进容器（容器里没有目录条目）。
    createDirectories(source.wideChild(L"empty-dir"));

    std::string container;
    std::string error;
    check(kc::installer::buildContainerFromDir(source.utf8(), &container, &error, {}, 3),
          "buildContainerFromDir succeeds");
    if (container.empty()) {
        std::fprintf(stderr, "  (buildContainerFromDir error: %s)\n", error.c_str());
        return;
    }

    std::vector<kc::installer::ContainerFile> manifest;
    check(kc::installer::readContainerManifest(
              reinterpret_cast<const std::uint8_t*>(container.data()), container.size(),
              &manifest, &error),
          "manifest of the directory container parses");
    checkEq(static_cast<int>(manifest.size()), 4, "four files were packed from the directory");

    check(extract(container, destination, &error), "directory container extracts");
    std::string actual;
    check(readFileWide(destination.wideChild(L"main.exe"), &actual)
              && actual == "MZ fake executable",
          "top-level file round-trips through directory packing");
    actual.clear();
    check(readFileWide(destination.wideChild(L"sub\\deeper\\note.txt"), &actual)
              && actual == "deep note",
          "deeply nested file round-trips");
    check(fileExistsWide(destination.wideChild(L"empty.txt")), "empty file is reproduced");
}

// ── 测试：payload 追加 / 定位 ───────────────────────────────────────────────
void testAppendAndLocatePayload()
{
    // 模拟一个 stub 镜像：随便一段字节（真实场景是 PE 镜像，这里不需要是 PE，
    // appendPayload 不解析 PE 结构）。
    std::vector<std::uint8_t> image(4096, 0xAA);
    std::vector<kc::installer::RawEntry> entries = { { "a.txt", "payload content" } };
    std::string container;
    std::string error;
    if (!kc::installer::buildContainer(entries, &container, &error, 3)) {
        check(false, "append fixture builds");
        return;
    }

    const std::size_t originalSize = image.size();
    check(kc::installer::appendPayload(&image,
                                       reinterpret_cast<const std::uint8_t*>(container.data()),
                                       container.size(), &error),
          "appendPayload succeeds");
    checkEq(static_cast<int>(image.size()),
            static_cast<int>(originalSize + container.size() + kc::installer::kFooterSize),
            "appended image is stub + container + footer");

    std::size_t offset = 0;
    std::size_t length = 0;
    check(kc::installer::locatePayload(image.data(), image.size(), &offset, &length, &error),
          "locatePayload finds the appended payload");
    checkEq(static_cast<int>(offset), static_cast<int>(originalSize),
            "payload offset points right after the stub");
    checkEq(static_cast<int>(length), static_cast<int>(container.size()),
            "payload length matches the container");

    // 幂等：再追加一次不该叠两层。
    check(kc::installer::appendPayload(&image,
                                       reinterpret_cast<const std::uint8_t*>(container.data()),
                                       container.size(), &error),
          "second appendPayload succeeds");
    checkEq(static_cast<int>(image.size()),
            static_cast<int>(originalSize + container.size() + kc::installer::kFooterSize),
            "re-appending replaces the payload instead of stacking");

    // 裸 stub（没追加过）必须被识别为「没有 payload」。
    std::vector<std::uint8_t> bare(1024, 0x55);
    std::size_t bareOffset = 0;
    std::size_t bareLength = 0;
    check(!kc::installer::locatePayload(bare.data(), bare.size(), &bareOffset, &bareLength, &error),
          "a stub without payload is reported as such");

    // footer 被破坏。
    std::vector<std::uint8_t> broken = image;
    broken.back() ^= 0xFF;
    check(!kc::installer::locatePayload(broken.data(), broken.size(), &offset, &length, &error),
          "a corrupted footer is rejected");

    // footer 里的 offset 被改（自相矛盾）。
    //  下标显式夹到一个非负值：GCC 对 `size() - 常量` 的符号推断会误报
    //  -Wstringop-overflow（它认为可能下溢），夹具数据非空时这个值恒 > 0。
    broken = image;
    const std::size_t footerOffsetField =
        broken.size() > 16 ? broken.size() - 16 : std::size_t{ 0 };
    if (footerOffsetField < broken.size()) broken[footerOffsetField] = 0x7F;
    check(!kc::installer::locatePayload(broken.data(), broken.size(), &offset, &length, &error),
          "an inconsistent footer offset is rejected");

    // 追加非容器数据必须失败（防止把随机字节当 payload）。
    std::vector<std::uint8_t> junk(512, 0x11);
    check(!kc::installer::appendPayload(&image, junk.data(), junk.size(), &error),
          "appendPayload refuses data that is not a container");
}

// ── 测试：命令行解析 ────────────────────────────────────────────────────────
void testCommandLine()
{
    using kc::installer::Mode;
    using kc::installer::parseCommandLine;

    auto parse = [](std::vector<const char*> args) {
        return parseCommandLine(static_cast<int>(args.size()), args.data());
    };

    // 无参数 → 向导。
    {
        const auto options = parse({});
        check(options.mode == Mode::Wizard, "no arguments selects the wizard");
        check(options.error.empty(), "no-argument parse has no error");
        check(options.installDir.empty(), "no-argument parse leaves the dir empty (use default)");
        check(options.desktopShortcut && options.startMenuShortcut,
              "shortcuts default to enabled");
        check(!options.silent, "not silent by default");
    }

    // /S 与 /SILENT。
    for (const char* flag : { "/S", "/s", "/SILENT", "/silent", "-S", "/Silent" }) {
        const auto options = parse({ flag });
        check(options.silent, "silent flag recognized (case-insensitive, / and - prefixes)");
        check(options.mode == Mode::Wizard, "silent flag alone leaves the mode as wizard");
        check(options.error.empty(), "silent flag parses cleanly");
    }

    // /UNINSTALL。
    {
        const auto options = parse({ "/UNINSTALL" });
        check(options.mode == Mode::Uninstall, "/UNINSTALL selects uninstall mode");
        check(!options.silent, "uninstall is interactive by default");
    }
    // /UNINSTALL /S → 静默卸载（不是「静默安装」）。
    {
        const auto options = parse({ "/UNINSTALL", "/S" });
        check(options.mode == Mode::Uninstall, "/UNINSTALL /S stays in uninstall mode");
        check(options.silent, "/UNINSTALL /S is a silent uninstall");
    }
    // /S /UNINSTALL（顺序无关）。
    {
        const auto options = parse({ "/S", "/UNINSTALL" });
        check(options.mode == Mode::Uninstall, "silent before uninstall still uninstalls");
        check(options.silent, "silent flag survives argument order");
    }

    // /D= 必须吞掉后面的全部内容。
    {
        const auto options = parse({ "/S", "/D=C:\\Program Files\\KunClient" });
        check(options.silent, "/D= does not disturb earlier flags");
        check(options.installDir == "C:\\Program Files\\KunClient",
              "/D= keeps spaces in the path");
    }
    // /D= 之后的参数全部并入路径（这是 NSIS 的约定，不是 bug）。
    //  ⚠️ 但如果被吞进去的东西**看起来像一个已知开关**，解析器会报错而不是
    //     默默接受 —— 见下面 `/D=C:\a /S` 的用例。这是刻意的：那种命令行几乎
    //     总是「开关写错位置」，接受它会在卸载时造出一个怪目录。
    {
        const auto options = parse({ "/D=C:\\a", "extra" });
        check(options.installDir == "C:\\a extra",
              "/D= swallows following non-flag arguments into the path");
        check(options.error.empty(), "swallowing a plain path fragment is not an error");
    }
    // 「/D=<路径> /S」必须报错（/S 会变成目录名的一部分）。
    {
        const auto options = parse({ "/D=C:\\a", "/S" });
        check(!options.error.empty(),
              "/D= followed by a known flag is rejected instead of swallowing it");
        check(options.error.find("/S") != std::string::npos,
              "the error names the swallowed flag");
    }
    // 其它已知开关被吞也报错。
    {
        const auto options = parse({ "/D=C:\\a", "/UNINSTALL" });
        check(!options.error.empty(), "/D= followed by /UNINSTALL is rejected");
    }
    // 但正常含空格的路径不受影响（不能被误判成「吞了开关」）。
    {
        const auto options = parse({ "/D=C:\\Program Files\\KunClient" });
        check(options.error.empty(), "a path with spaces is not mistaken for swallowed flags");
    }
    // 带引号的路径去掉引号。
    {
        const auto options = parse({ "/D=\"C:\\Program Files\\KunClient\"" });
        check(options.installDir == "C:\\Program Files\\KunClient",
              "/D= strips surrounding quotes");
    }
    // 空的 /D= 报错。
    {
        const auto options = parse({ "/D=" });
        check(!options.error.empty(), "an empty /D= is reported as an error");
    }
    // 非 ASCII 路径原样保留（UTF-8）。
    {
        const auto options = parse({ "/D=C:\\\xe5\xb7\xa5\xe5\x85\xb7" }); // C:\工具
        check(options.installDir == "C:\\\xe5\xb7\xa5\xe5\x85\xb7",
              "/D= keeps UTF-8 paths intact");
    }

    // 快捷方式开关。
    {
        const auto options = parse({ "/NODESKTOP", "/NOSTARTMENU" });
        check(!options.desktopShortcut, "/NODESKTOP disables the desktop shortcut");
        check(!options.startMenuShortcut, "/NOSTARTMENU disables the start menu shortcut");
    }
    {
        const auto options = parse({ "/NODESKTOP", "/DESKTOP" });
        check(options.desktopShortcut, "later /DESKTOP re-enables the desktop shortcut");
    }

    // /HELP 与 /?
    check(parse({ "/HELP" }).mode == Mode::Help, "/HELP selects help");
    check(parse({ "/?" }).mode == Mode::Help, "/? selects help");

    // 未知参数必须报错（静默路径下「装作没事继续装」是最坏的行为）。
    {
        const auto options = parse({ "/BOGUS" });
        check(!options.error.empty(), "an unknown flag is an error");
    }
    {
        const auto options = parse({ "positional" });
        check(!options.error.empty(), "a bare positional argument is an error");
    }
    // /ALLUSERS 未实现 → 明确报错，不静默忽略。
    {
        const auto options = parse({ "/ALLUSERS" });
        check(!options.error.empty(), "/ALLUSERS is rejected as unimplemented");
    }
    // /FROMTEMP 是内部参数，认得但不影响模式。
    {
        const auto options = parse({ "/UNINSTALL", "/FROMTEMP" });
        check(options.mode == Mode::Uninstall, "/FROMTEMP keeps uninstall mode");
        check(options.fromTemp, "/FROMTEMP is recorded");
        check(options.error.empty(), "/FROMTEMP parses cleanly");
    }
    // /NOLAUNCH：安装器自己的「装完不启动」开关（自更新脚本负责重启，避免双开）。
    {
        const auto options = parse({ "/S", "/NOLAUNCH" });
        check(options.silent, "/NOLAUNCH does not disturb /S");
        check(options.noLaunch, "/NOLAUNCH is recorded");
        check(options.error.empty(), "/NOLAUNCH parses cleanly");
        check(!parse({ "/S" }).noLaunch, "launch is enabled by default");
    }
    // /D= 后跟 /NOLAUNCH 也必须按「开关被吞进路径」报错（通用 known-flag 检测）。
    {
        const auto options = parse({ "/D=C:\\a", "/NOLAUNCH" });
        check(!options.error.empty(), "/D= followed by /NOLAUNCH is rejected");
    }
    // nullptr argv 不崩。
    check(parseCommandLine(0, nullptr).mode == Mode::Wizard,
          "parseCommandLine(nullptr) returns the default options");
}

// ── 测试：UTF-8 ⇄ UTF-16 ────────────────────────────────────────────────────
void testTextConversion()
{
    std::wstring wide;
    std::string utf8;

    check(kc::installer::utf8ToWide("", &wide) && wide.empty(), "empty UTF-8 converts to empty");
    check(kc::installer::wideToUtf8(L"", &utf8) && utf8.empty(), "empty UTF-16 converts to empty");

    // 纯 ASCII。
    check(kc::installer::utf8ToWide("C:\\KunClient", &wide) && wide == L"C:\\KunClient",
          "ASCII path round-trips");
    check(kc::installer::wideToUtf8(wide, &utf8) && utf8 == "C:\\KunClient",
          "ASCII path round-trips back");

    // 中文（这就是真实资源目录里那个「来源与许可.txt」）。
    const std::string cjk = "\xe6\x9d\xa5\xe6\xba\x90.txt";
    check(kc::installer::utf8ToWide(cjk, &wide), "CJK UTF-8 converts");
    check(kc::installer::wideToUtf8(wide, &utf8) && utf8 == cjk, "CJK round-trips exactly");

    // 非法 UTF-8 必须失败（不能悄悄变成替换字符）。
    check(!kc::installer::utf8ToWide("\xFF\xFE", &wide), "invalid UTF-8 is rejected");
    check(!kc::installer::utf8ToWide("\xC3", &wide), "truncated UTF-8 sequence is rejected");
}

} // namespace

int main()
{
    testPathSafetyTable();
    testZipSlipRejectsWholeContainer();
    testAbsolutePathRejectedInContainer();
    testBuildRejectsUnsafeSourcePath();
    testRoundTrip();
    testDeterministicBuilding();
    testOverwriteExistingFile();
    testSymlinkedDirectoryRejected();
    testCorruptContainers();
    testBuildFromDirectory();
    testAppendAndLocatePayload();
    testCommandLine();
    testTextConversion();

    if (failures == 0) {
        std::printf("installer-tests: all checks passed\n");
        return 0;
    }
    std::fprintf(stderr, "installer-tests: %d check(s) failed\n", failures);
    return 1;
}
