#include "payload_embed.h"

#ifndef WIN32_LEAN_AND_MEAN
#  define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX
#  define NOMINMAX
#endif
#include <windows.h>

#include <zstd.h>

#include <algorithm>
#include <cstring>
#include <exception>
#include <new>
#include <utility>

// ─────────────────────────────────────────────────────────────────────────────
//  实现注记（格式规格见 payload_embed.h 的 §1/§2/§3，这里只记实现上的坑）
//
//  · 所有文件 I/O 都走宽字符 API。容器里是 UTF-8 相对路径，落盘前转成
//    `\` 分隔的宽字符绝对路径；路径较长时自动加 `\\?\` 前缀（MAX_PATH 不是
//    我们的限制，容器允许 1024 字节路径）。
//  · 不用 std::filesystem：MinGW 的 std::filesystem 在某些场景仍会抛异常，而且
//    它没有「拒绝 reparse point」和「路径前缀包含性校验」的原语，这两条恰恰是
//    §3 的第二道防线。手写 FindFirstFileW + CreateDirectoryW 反而更直白。
//  · 所有分配都夹在 try/catch 里：容器是不可信输入，一个 std::bad_alloc 从
//    extractContainer 漏到 Win32 消息循环里就是「点开安装器闪退」。
// ─────────────────────────────────────────────────────────────────────────────

namespace kc::installer {
namespace {

// ── 小端读写 ────────────────────────────────────────────────────────────────
//  刻意手写而不是 memcpy 结构体：容器要能被任何字节序的实现读懂，且结构体
//  填充/对齐在不同编译器下不一致（-Wpadded 之类的隐患）。
void putU32(std::uint8_t* p, std::uint32_t v)
{
    p[0] = static_cast<std::uint8_t>(v & 0xFF);
    p[1] = static_cast<std::uint8_t>((v >> 8) & 0xFF);
    p[2] = static_cast<std::uint8_t>((v >> 16) & 0xFF);
    p[3] = static_cast<std::uint8_t>((v >> 24) & 0xFF);
}

void putU64(std::uint8_t* p, std::uint64_t v)
{
    for (int i = 0; i < 8; ++i) p[i] = static_cast<std::uint8_t>((v >> (8 * i)) & 0xFF);
}

std::uint32_t getU32(const std::uint8_t* p)
{
    return static_cast<std::uint32_t>(p[0]) | (static_cast<std::uint32_t>(p[1]) << 8)
           | (static_cast<std::uint32_t>(p[2]) << 16) | (static_cast<std::uint32_t>(p[3]) << 24);
}

std::uint64_t getU64(const std::uint8_t* p)
{
    std::uint64_t v = 0;
    for (int i = 7; i >= 0; --i) v = (v << 8) | p[i];
    return v;
}

void setError(std::string* error, const std::string& message)
{
    if (error) *error = message;
}

/// 把 Win32 错误号翻成可读文本（中文前缀 + 系统消息，便于用户直接截图给我们）。
std::string win32ErrorText(const char* context, DWORD code)
{
    std::string text = context ? context : "";
    text += " (Win32 错误 ";
    text += std::to_string(static_cast<unsigned long>(code));
    wchar_t* buffer = nullptr;
    const DWORD len = FormatMessageW(
        FORMAT_MESSAGE_ALLOCATE_BUFFER | FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
        nullptr, code, MAKELANGID(LANG_NEUTRAL, SUBLANG_DEFAULT),
        reinterpret_cast<wchar_t*>(&buffer), 0, nullptr);
    if (len != 0 && buffer != nullptr) {
        std::wstring wide(buffer, len);
        while (!wide.empty() && (wide.back() == L'\r' || wide.back() == L'\n' || wide.back() == L' '))
            wide.pop_back();
        std::string utf8;
        if (wideToUtf8(wide, &utf8)) {
            text += ": ";
            text += utf8;
        }
    }
    if (buffer) LocalFree(buffer);
    text += ")";
    return text;
}

// ── 长路径 ──────────────────────────────────────────────────────────────────
//  MAX_PATH(260) 对容器允许的 1024 字节路径不够；超过阈值就切到 `\\?\` 形式。
//  注意：`\\?\` 会**关闭**路径规范化（不再裁尾点/尾空格、不解析 `.`/`..`），
//  所以只能用在「已经 GetFullPathNameW 归一化过」的绝对路径上 —— 本文件所有
//  调用点都满足这个前提。
constexpr std::size_t kLongPathThreshold = 240;

std::wstring toLongPath(const std::wstring& absolute)
{
    if (absolute.size() < kLongPathThreshold) return absolute;
    if (absolute.rfind(L"\\\\?\\", 0) == 0 || absolute.rfind(L"\\\\.\\", 0) == 0) return absolute;
    if (absolute.rfind(L"\\\\", 0) == 0) return L"\\\\?\\UNC\\" + absolute.substr(2);
    return L"\\\\?\\" + absolute;
}

/// 宽字符绝对路径（GetFullPathNameW）。
bool fullPathW(const std::wstring& path, std::wstring* out, std::string* error)
{
    if (path.empty()) {
        setError(error, "路径为空");
        return false;
    }
    const DWORD need = GetFullPathNameW(path.c_str(), 0, nullptr, nullptr);
    if (need == 0) {
        setError(error, win32ErrorText("无法解析绝对路径", GetLastError()));
        return false;
    }
    std::wstring buffer(need, L'\0');
    const DWORD written = GetFullPathNameW(path.c_str(), need, buffer.data(), nullptr);
    if (written == 0 || written >= need) {
        setError(error, win32ErrorText("无法解析绝对路径", GetLastError()));
        return false;
    }
    buffer.resize(written);
    *out = std::move(buffer);
    return true;
}

/// 大小写不敏感的序数比较（不做 locale 折叠 —— 路径比较要的是 Windows 的
/// 「文件系统大小写不敏感」语义，而不是语言学的）。
bool startsWithOrdinalICase(const std::wstring& text, const std::wstring& prefix)
{
    if (text.size() < prefix.size()) return false;
    const int cmp = CompareStringOrdinal(text.c_str(), static_cast<int>(prefix.size()),
                                         prefix.c_str(), static_cast<int>(prefix.size()),
                                         TRUE);
    return cmp == CSTR_EQUAL;
}

/// 取文件属性；不存在返回 INVALID_FILE_ATTRIBUTES 且 lastError 为 ERROR_FILE_NOT_FOUND。
DWORD attributesOf(const std::wstring& path)
{
    return GetFileAttributesW(toLongPath(path).c_str());
}

bool isReparsePoint(DWORD attributes)
{
    return attributes != INVALID_FILE_ATTRIBUTES
           && (attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
}

bool ensureDirectoryW(const std::wstring& absolute, std::string* error);

/// 逐级创建目录（已存在则跳过；已存在但**是 reparse point** 时拒绝）。
///
/// 🔴 为什么要查 reparse point：假设安装目录里已经被放了 `platform-tools` →
///    `C:\Windows` 的 junction，那么「词法上完全合法」的 `platform-tools\foo.dll` 落地
///    时会写进 C:\Windows。词法检查（§3 ①②④）拦不住这种情况，必须在物理层查。
bool ensureDirectoryW(const std::wstring& absolute, std::string* error)
{
    const DWORD attributes = attributesOf(absolute);
    if (attributes != INVALID_FILE_ATTRIBUTES) {
        if ((attributes & FILE_ATTRIBUTE_DIRECTORY) == 0) {
            setError(error, "目标路径已存在且不是目录");
            return false;
        }
        if (isReparsePoint(attributes)) {
            setError(error, "目标目录是重解析点（junction/符号链接），拒绝写入");
            return false;
        }
        return true;
    }

    // 先建父级。
    const std::wstring::size_type slash = absolute.find_last_of(L"\\/");
    if (slash == std::wstring::npos) {
        setError(error, "无法定位父目录");
        return false;
    }
    std::wstring parent = absolute.substr(0, slash);
    // "C:" 这类卷标根不需要（也不能）再往上建。
    if (parent.size() > 2 && !ensureDirectoryW(parent, error)) return false;

    if (CreateDirectoryW(toLongPath(absolute).c_str(), nullptr) != 0) return true;

    const DWORD code = GetLastError();
    if (code == ERROR_ALREADY_EXISTS) {
        // 竞态：别人刚好建好了。重新走一遍检查（可能正是一个 junction）。
        const DWORD again = attributesOf(absolute);
        if (again != INVALID_FILE_ATTRIBUTES && (again & FILE_ATTRIBUTE_DIRECTORY) != 0
            && !isReparsePoint(again)) {
            return true;
        }
        setError(error, "目标目录已存在但不可用（可能是重解析点）");
        return false;
    }
    setError(error, win32ErrorText("无法创建目录", code));
    return false;
}

// ── 文件读写 ────────────────────────────────────────────────────────────────

bool writeWholeFileW(const std::wstring& absolute, const std::uint8_t* data, std::size_t size,
                     std::string* error)
{
    // 已存在的同名项若是 reparse point（符号链接），直接覆盖会「写到链接目标去」。
    // 先删掉再建，让落点一定是本目录下的普通文件。
    const DWORD existing = attributesOf(absolute);
    if (isReparsePoint(existing)) {
        if (DeleteFileW(toLongPath(absolute).c_str()) == 0) {
            setError(error, win32ErrorText("无法删除同名重解析点文件", GetLastError()));
            return false;
        }
    } else if (existing != INVALID_FILE_ATTRIBUTES && (existing & FILE_ATTRIBUTE_DIRECTORY) != 0) {
        setError(error, "目标文件路径上是一个目录");
        return false;
    }

    const std::wstring longPath = toLongPath(absolute);
    HANDLE handle = CreateFileW(longPath.c_str(), GENERIC_WRITE, 0, nullptr, CREATE_ALWAYS,
                                FILE_ATTRIBUTE_NORMAL, nullptr);
    if (handle == INVALID_HANDLE_VALUE) {
        setError(error, win32ErrorText("无法创建文件", GetLastError()));
        return false;
    }

    bool ok = true;
    std::size_t writtenTotal = 0;
    while (writtenTotal < size) {
        const std::size_t chunk = std::min<std::size_t>(size - writtenTotal, 1u << 20);
        DWORD written = 0;
        if (WriteFile(handle, data + writtenTotal, static_cast<DWORD>(chunk), &written, nullptr) == 0) {
            setError(error, win32ErrorText("写入文件失败", GetLastError()));
            ok = false;
            break;
        }
        if (written == 0) {
            setError(error, "写入文件失败：磁盘可能已满");
            ok = false;
            break;
        }
        writtenTotal += written;
    }
    // 关句柄本身也会把缓冲刷到磁盘，所以 CloseHandle 的失败同样算写入失败
    // （磁盘满时错误常在关闭那一刻才报出来）。
    if (CloseHandle(handle) == 0 && ok) {
        setError(error, win32ErrorText("刷新文件失败", GetLastError()));
        ok = false;
    }
    if (!ok) DeleteFileW(longPath.c_str()); // 不留半截文件
    return ok;
}

bool readWholeFileW(const std::wstring& absolute, std::string* out, std::string* error)
{
    const std::wstring longPath = toLongPath(absolute);
    HANDLE handle = CreateFileW(longPath.c_str(), GENERIC_READ, FILE_SHARE_READ, nullptr,
                                OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (handle == INVALID_HANDLE_VALUE) {
        setError(error, win32ErrorText("无法打开文件", GetLastError()));
        return false;
    }
    LARGE_INTEGER size{};
    if (GetFileSizeEx(handle, &size) == 0) {
        setError(error, win32ErrorText("无法读取文件大小", GetLastError()));
        CloseHandle(handle);
        return false;
    }
    if (size.QuadPart < 0
        || static_cast<std::uint64_t>(size.QuadPart) > kMaxRawFile) {
        setError(error, "文件过大（超 1 GiB 上限）");
        CloseHandle(handle);
        return false;
    }
    std::string buffer;
    try {
        buffer.resize(static_cast<std::size_t>(size.QuadPart));
    } catch (const std::bad_alloc&) {
        setError(error, "内存不足（无法为文件分配缓冲区）");
        CloseHandle(handle);
        return false;
    }
    std::size_t offset = 0;
    bool ok = true;
    while (offset < buffer.size()) {
        const DWORD chunk = static_cast<DWORD>(
            std::min<std::size_t>(buffer.size() - offset, 1u << 20));
        DWORD read = 0;
        if (ReadFile(handle, buffer.data() + offset, chunk, &read, nullptr) == 0) {
            setError(error, win32ErrorText("读取文件失败", GetLastError()));
            ok = false;
            break;
        }
        if (read == 0) {
            setError(error, "读取文件时遇到意外结尾（文件被截断？）");
            ok = false;
            break;
        }
        offset += read;
    }
    CloseHandle(handle);
    if (!ok) return false;
    *out = std::move(buffer);
    return true;
}

/// 拼接 `\` 分隔路径（不含分隔符替换以外的逻辑）。
std::wstring joinWide(const std::wstring& left, const std::wstring& right)
{
    if (left.empty()) return right;
    std::wstring result = left;
    if (result.back() != L'\\' && result.back() != L'/') result.push_back(L'\\');
    result += right;
    return result;
}

// ── 压缩 / 解压 ─────────────────────────────────────────────────────────────

bool compressBlock(const std::string& raw, std::string* packed, int level, std::string* error)
{
    // 🔴 必须打开 zstd 的内容校验（xxhash32 帧尾校验和）。
    //  默认 ZSTD_compress() 不带校验和：一个字节被改坏时，解压可能「成功」——
    //  大小对得上、内容却是垃圾，于是安装器把损坏的 exe 装到用户机器上，直到
    //  用户双击才发现「程序打不开」。安装包必须能自证完整性，代价是每帧多 4 字节。
    ZSTD_CCtx* context = ZSTD_createCCtx();
    if (context == nullptr) {
        setError(error, "无法创建 zstd 压缩上下文（内存不足）");
        return false;
    }
    auto setParam = [&](ZSTD_cParameter parameter, int value) {
        return ZSTD_isError(ZSTD_CCtx_setParameter(context, parameter, value)) == 0;
    };
    bool configured = setParam(ZSTD_c_checksumFlag, 1)
                      && setParam(ZSTD_c_compressionLevel, level);
    if (!configured) {
        ZSTD_freeCCtx(context);
        setError(error, "无法配置 zstd 压缩参数");
        return false;
    }

    const std::size_t bound = ZSTD_compressBound(raw.size());
    try {
        packed->resize(bound);
    } catch (const std::bad_alloc&) {
        ZSTD_freeCCtx(context);
        setError(error, "内存不足（无法为压缩缓冲区分配空间）");
        return false;
    }
    const std::size_t written = ZSTD_compress2(context, packed->data(), packed->size(),
                                               raw.empty() ? "" : raw.data(), raw.size());
    ZSTD_freeCCtx(context);
    if (ZSTD_isError(written) != 0) {
        setError(error, std::string("zstd 压缩失败：") + ZSTD_getErrorName(written));
        return false;
    }
    packed->resize(written);
    return true;
}

bool decompressBlock(const std::uint8_t* packed, std::size_t packedSize, std::uint64_t rawSize,
                     std::string* raw, std::string* error)
{
    // 🔴 先卡上限再分配：rawSize 来自容器里不可信的 u64，直接 resize 会被
    //    一个 0xFFFFFFFFFFFFFFFF 变成「申请 16 EiB」。（header 里已有 kMaxRawFile
    //    检查，这里是纵深防御。）
    if (rawSize > kMaxRawFile) {
        setError(error, "容器声明的文件大小超出上限");
        return false;
    }
    try {
        raw->resize(static_cast<std::size_t>(rawSize));
    } catch (const std::bad_alloc&) {
        setError(error, "内存不足（无法为解压缓冲区分配空间）");
        return false;
    }
    const std::size_t written = ZSTD_decompress(raw->empty() ? nullptr : raw->data(), raw->size(),
                                                packed, packedSize);
    if (ZSTD_isError(written) != 0) {
        setError(error, std::string("zstd 解压失败：") + ZSTD_getErrorName(written));
        return false;
    }
    if (static_cast<std::uint64_t>(written) != rawSize) {
        // 长度不符说明容器被改过（或打包侧写错），当损坏处理。
        setError(error, "解压后大小与容器声明不符（容器已损坏）");
        return false;
    }
    // ZSTD_decompress 会验证帧尾的 xxhash32 校验和（打包时用 ZSTD_c_checksumFlag=1
    // 写入），所以走到这里内容已经自证没被改坏 —— 否则它会返回 ERROR(checksum_wrong)。
    return true;
}

// ── 容器解析（内部版：同时返回路径表位置，便于 extract 时二次校验）──────────

struct ParsedContainer {
    std::vector<ContainerFile> files;
    std::size_t pathTableEnd = 0;
};

bool parseContainer(const std::uint8_t* data, std::size_t size, ParsedContainer* out,
                    std::string* error)
{
    if (data == nullptr) {
        setError(error, "容器数据为空");
        return false;
    }
    if (size < kHeaderSize) {
        setError(error, "容器太小（不足 24 字节头部）");
        return false;
    }
    if (std::memcmp(data, kContainerMagic, sizeof(kContainerMagic)) != 0) {
        setError(error, "容器魔数不匹配（这不是 KunClient 安装包，或文件已损坏）");
        return false;
    }
    const std::uint32_t version = getU32(data + 8);
    if (version != kContainerVersion) {
        setError(error, "容器版本不支持（期望 " + std::to_string(kContainerVersion) + "，实际 "
                            + std::to_string(version) + "）");
        return false;
    }
    const std::uint32_t fileCount = getU32(data + 12);
    if (getU32(data + 16) != 0 || getU32(data + 20) != 0) {
        setError(error, "容器保留字段非 0（格式不兼容）");
        return false;
    }
    if (fileCount > kMaxFiles) {
        setError(error, "容器声明的文件数超出上限（" + std::to_string(fileCount) + "）");
        return false;
    }

    // 先算 TOC 结束位置，再算路径区结束位置；两处乘法都要防溢出。
    const std::uint64_t tocBytes = static_cast<std::uint64_t>(fileCount) * kTocEntrySize;
    const std::uint64_t tocEnd64 = static_cast<std::uint64_t>(kHeaderSize) + tocBytes;
    if (tocEnd64 > size) {
        setError(error, "容器被截断（目录表超出文件长度）");
        return false;
    }

    // ── 第一遍：只读 TOC 里与数据无关的字段，并把整张路径表的总长算出来 ──
    //  必须先知道路径表的**最终**结束位置，才能校验 dataOffset 不和路径区重叠；
    //  边读边比（用增量 pathCursor）会让「后面的路径覆盖前面的数据」漏过检查。
    std::uint64_t pathTableBytes = 0;
    for (std::uint32_t i = 0; i < fileCount; ++i) {
        const std::uint8_t* entry = data + kHeaderSize + static_cast<std::size_t>(i) * kTocEntrySize;
        const std::uint32_t pathLen = getU32(entry + 0);
        if (pathLen == 0 || pathLen > kMaxPathBytes) {
            setError(error, "目录表里的路径长度非法（" + std::to_string(pathLen) + "）");
            return false;
        }
        pathTableBytes += pathLen;
    }
    if (tocEnd64 + pathTableBytes > size) {
        setError(error, "容器被截断（路径区超出文件长度）");
        return false;
    }
    const std::uint64_t pathTableEnd64 = tocEnd64 + pathTableBytes;

    std::vector<ContainerFile> files;
    try {
        files.resize(fileCount);
    } catch (const std::bad_alloc&) {
        setError(error, "内存不足（无法为容器目录表分配空间）");
        return false;
    }

    // ── 第二遍：填条目。所有偏移都以**整张路径表结束**为下界。 ─────────────
    std::uint64_t pathCursor = tocEnd64;
    for (std::uint32_t i = 0; i < fileCount; ++i) {
        const std::uint8_t* entry = data + kHeaderSize + static_cast<std::size_t>(i) * kTocEntrySize;
        const std::uint32_t pathLen = getU32(entry + 0);
        if (getU32(entry + 4) != 0) {
            setError(error, "目录表保留字段非 0（格式不兼容）");
            return false;
        }
        const std::uint64_t rawSize = getU64(entry + 8);
        const std::uint64_t packedSize = getU64(entry + 16);
        const std::uint64_t dataOffset = getU64(entry + 24);

        if (rawSize > kMaxRawFile) {
            setError(error, "目录表里的原始大小超出上限");
            return false;
        }
        if (packedSize > kMaxPackedFile) {
            setError(error, "目录表里的压缩数据大小超出上限");
            return false;
        }

        ContainerFile file;
        file.path.assign(reinterpret_cast<const char*>(data + pathCursor), pathLen);
        file.rawSize = rawSize;
        file.packedSize = packedSize;
        file.dataOffset = dataOffset;
        pathCursor += pathLen;

        // 数据区必须整体落在路径表之后，且不越出容器。
        //  下界用 pathTableEnd64（整张表结束），不是增量 pathCursor —— 见第一遍
        //  的注释：增量下界挡不住「后一条路径覆盖前一条数据」。
        if (dataOffset < pathTableEnd64 || dataOffset > size
            || packedSize > static_cast<std::uint64_t>(size) - dataOffset) {
            setError(error, "目录表里的数据偏移越界（容器已损坏）");
            return false;
        }
        files[i] = std::move(file);
    }

    out->files = std::move(files);
    out->pathTableEnd = static_cast<std::size_t>(pathTableEnd64);
    return true;
}

// ── 保留设备名表 ────────────────────────────────────────────────────────────
//  Windows 上 `CON`、`NUL`、`COM1` 等在任何目录、任何扩展名下都指向设备。
//  容器里出现这类名字说明路径来源可疑（正常文件名不可能叫这个），直接拒绝。
const wchar_t* const kReservedNames[] = {
    L"CON",  L"PRN",  L"AUX",  L"NUL",  L"COM1", L"COM2", L"COM3", L"COM4", L"COM5",
    L"COM6", L"COM7", L"COM8", L"COM9", L"LPT1", L"LPT2", L"LPT3", L"LPT4", L"LPT5",
    L"LPT6", L"LPT7", L"LPT8", L"LPT9",
};

std::wstring upperAscii(const std::wstring& text)
{
    std::wstring result = text;
    for (wchar_t& ch : result) {
        if (ch >= L'a' && ch <= L'z') ch = static_cast<wchar_t>(ch - L'a' + L'A');
    }
    return result;
}

bool isReservedSegment(const std::wstring& segment)
{
    // 取第一个 `.` 之前的部分（`CON.txt` 同样是设备）。
    std::wstring base = segment.substr(0, segment.find(L'.'));
    // 尾随空格在 Win32 里会被裁掉，`CON ` 也等于 `CON`。
    while (!base.empty() && base.back() == L' ') base.pop_back();
    if (base.empty()) return false;
    const std::wstring upper = upperAscii(base);
    for (const wchar_t* name : kReservedNames) {
        if (upper == name) return true;
    }
    return false;
}

/// 段尾的去点/去空格归一化（Windows 会做，我们提前做以便判定）。
std::wstring trimTrailingDotsAndSpaces(const std::wstring& segment)
{
    std::wstring result = segment;
    while (!result.empty() && (result.back() == L'.' || result.back() == L' ')) result.pop_back();
    return result;
}

} // namespace

// ── 公开：路径安全 ──────────────────────────────────────────────────────────

const char* pathSafetyName(PathSafety value)
{
    switch (value) {
    case PathSafety::Ok: return "Ok";
    case PathSafety::Empty: return "Empty";
    case PathSafety::TooLong: return "TooLong";
    case PathSafety::Absolute: return "Absolute";
    case PathSafety::DriveLetter: return "DriveLetter";
    case PathSafety::Parent: return "Parent";
    case PathSafety::DotSegment: return "DotSegment";
    case PathSafety::EmptySegment: return "EmptySegment";
    case PathSafety::ReservedName: return "ReservedName";
    case PathSafety::IllegalChar: return "IllegalChar";
    case PathSafety::TrailingDotOrSpace: return "TrailingDotOrSpace";
    }
    return "Unknown";
}

PathSafety classifyRelativePath(const std::string& path, std::string* detail)
{
    auto reject = [detail](PathSafety code, const char* human) {
        if (detail) *detail = human;
        return code;
    };

    if (path.empty()) return reject(PathSafety::Empty, "路径为空");
    if (path.size() > kMaxPathBytes) return reject(PathSafety::TooLong, "路径过长");

    // ①② 绝对路径 / UNC。UNC 的形态就是「开头两个反斜杠」，这条一并覆盖。
    if (path.front() == '/' || path.front() == '\\') {
        return reject(PathSafety::Absolute, "拒绝绝对路径 / UNC 路径");
    }

    // ③ 盘符 与 NTFS 备用数据流。路径里任何位置出现 `:` 都不合法。
    if (path.find(':') != std::string::npos) {
        return reject(PathSafety::DriveLetter, "拒绝盘符或非法冒号字符");
    }

    // ⑧ 非法字符与控制字符（先按字节粗筛，`\` 与 `/` 都要允许 —— Windows 两者
    //    都是分隔符，只按 `/` 切分的实现会被 `..\..\x` 绕过）。
    constexpr const char* kIllegal = "<>\"|?*";
    for (char ch : path) {
        const unsigned char byte = static_cast<unsigned char>(ch);
        if (byte < 0x20 || byte == 0x7F) {
            return reject(PathSafety::IllegalChar, "路径含控制字符");
        }
        if (std::strchr(kIllegal, ch) != nullptr && ch != '\0') {
            return reject(PathSafety::IllegalChar, "路径含 Windows 非法字符");
        }
    }

    // ④⑤⑥ 逐段检查。`/` 与 `\` 统一视为分隔符（这是 Windows 的真实语义）。
    std::wstring widePath;
    if (!utf8ToWide(path, &widePath)) {
        return reject(PathSafety::IllegalChar, "路径不是合法的 UTF-8");
    }

    const std::wstring::size_type pathLen = widePath.size();
    std::wstring::size_type start = 0;
    while (true) {
        const std::wstring::size_type slash = widePath.find_first_of(L"/\\", start);
        const std::wstring segment = widePath.substr(
            start, slash == std::wstring::npos ? std::wstring::npos : slash - start);

        if (segment.empty()) {
            return reject(PathSafety::EmptySegment, "路径含空段（连续分隔符或尾随分隔符）");
        }
        if (segment.size() > kMaxPathSegmentChars) {
            return reject(PathSafety::TooLong, "路径中某一段过长（超过 255 字符）");
        }
        if (segment == L".") return reject(PathSafety::DotSegment, "拒绝 `.` 路径段");
        if (segment == L"..") return reject(PathSafety::Parent, "拒绝 `..` 路径段（目录穿越）");

        // ⑥ Windows 会裁掉段尾的空格与点，于是 `".. "` 在系统眼里就是 `..`。
        //    判定顺序很关键：**先只去尾空格**看是不是 `..` / `.`，再去尾部的
        //    点与空格看有没有被裁剪。
        //    只做「去点也去空格」的一步归一化是不够的 —— `".."` 会被继续裁成
        //    空串，Parent 就被误报成 TrailingDotOrSpace（实测踩过），而
        //    TrailingDotOrSpace 的语义是「这个段会被裁短」，不是「它是父目录」。
        std::wstring spaceTrimmed = segment;
        while (!spaceTrimmed.empty() && spaceTrimmed.back() == L' ') spaceTrimmed.pop_back();
        if (spaceTrimmed == L".") return reject(PathSafety::DotSegment, "拒绝 `.` 路径段");
        if (spaceTrimmed == L"..") return reject(PathSafety::Parent, "拒绝 `..` 路径段（目录穿越）");

        const std::wstring normalized = trimTrailingDotsAndSpaces(segment);
        if (normalized.empty()) {
            return reject(PathSafety::TrailingDotOrSpace, "路径段只由点/空格构成（会被系统裁掉）");
        }
        if (normalized.size() != segment.size()) {
            return reject(PathSafety::TrailingDotOrSpace, "路径段以点或空格结尾（会被系统裁掉）");
        }

        if (isReservedSegment(segment)) {
            return reject(PathSafety::ReservedName, "路径含 Windows 保留设备名");
        }

        if (slash == std::wstring::npos) break;
        start = slash + 1;
        if (start >= pathLen) {
            return reject(PathSafety::EmptySegment, "路径以分隔符结尾");
        }
    }

    return PathSafety::Ok;
}

bool isSafeRelativePath(const std::string& path, std::string* error)
{
    std::string detail;
    const PathSafety verdict = classifyRelativePath(path, &detail);
    if (verdict == PathSafety::Ok) return true;
    if (error) {
        *error = "不安全的路径 `" + path + "`（" + detail + "，规则 " + pathSafetyName(verdict)
                 + "）";
    }
    return false;
}

std::string toWindowsRelative(const std::string& slashPath)
{
    std::string result = slashPath;
    for (char& ch : result) {
        if (ch == '/') ch = '\\';
    }
    return result;
}

// ── 公开：打包 ──────────────────────────────────────────────────────────────

bool buildContainer(const std::vector<RawEntry>& entries, std::string* container,
                    std::string* error, int level)
{
    if (container == nullptr) {
        setError(error, "内部错误：container 输出指针为空");
        return false;
    }
    if (entries.size() > kMaxFiles) {
        setError(error, "文件数超出上限（" + std::to_string(entries.size()) + "）");
        return false;
    }

    // 按路径排序：同样的输入产出同样的字节（可复现、可 diff、单测可断言）。
    std::vector<const RawEntry*> sorted;
    try {
        sorted.reserve(entries.size());
    } catch (const std::bad_alloc&) {
        setError(error, "内存不足");
        return false;
    }
    for (const RawEntry& entry : entries) sorted.push_back(&entry);
    std::sort(sorted.begin(), sorted.end(),
              [](const RawEntry* a, const RawEntry* b) { return a->path < b->path; });

    std::vector<std::string> packed;
    std::vector<std::size_t> pathLengths;
    try {
        packed.resize(sorted.size());
        pathLengths.resize(sorted.size());
    } catch (const std::bad_alloc&) {
        setError(error, "内存不足");
        return false;
    }

    std::size_t pathBytes = 0;
    std::size_t dataBytes = 0;
    for (std::size_t i = 0; i < sorted.size(); ++i) {
        const RawEntry& entry = *sorted[i];
        // 打包侧也不放行不安全路径：一个「看起来还能用」的坏路径如果被打进容器，
        // 安装时会被拒绝，等于发了一个装不上的包 —— 在打包时就炸更好。
        if (!isSafeRelativePath(entry.path, error)) return false;
        if (i > 0 && sorted[i - 1]->path == entry.path) {
            setError(error, "容器内路径重复：" + entry.path);
            return false;
        }
        if (entry.data.size() > kMaxRawFile) {
            setError(error, "文件过大（超 1 GiB）：" + entry.path);
            return false;
        }
        if (!compressBlock(entry.data, &packed[i], level, error)) {
            if (error) *error = entry.path + "：" + *error;
            return false;
        }
        pathLengths[i] = entry.path.size();
        pathBytes += entry.path.size();
        dataBytes += packed[i].size();
    }

    const std::size_t headerAndToc = kHeaderSize + sorted.size() * kTocEntrySize;
    if (headerAndToc + pathBytes + dataBytes > kMaxImageSize) {
        setError(error, "容器总大小超出上限");
        return false;
    }

    std::string result;
    try {
        result.resize(headerAndToc + pathBytes + dataBytes);
    } catch (const std::bad_alloc&) {
        setError(error, "内存不足（无法为容器分配空间）");
        return false;
    }

    std::memcpy(result.data(), kContainerMagic, sizeof(kContainerMagic));
    putU32(reinterpret_cast<std::uint8_t*>(result.data()) + 8, kContainerVersion);
    putU32(reinterpret_cast<std::uint8_t*>(result.data()) + 12,
           static_cast<std::uint32_t>(sorted.size()));
    putU32(reinterpret_cast<std::uint8_t*>(result.data()) + 16, 0);
    putU32(reinterpret_cast<std::uint8_t*>(result.data()) + 20, 0);

    std::size_t pathCursor = headerAndToc;
    std::size_t dataCursor = headerAndToc + pathBytes;
    for (std::size_t i = 0; i < sorted.size(); ++i) {
        std::uint8_t* entry =
            reinterpret_cast<std::uint8_t*>(result.data()) + kHeaderSize + i * kTocEntrySize;
        putU32(entry + 0, static_cast<std::uint32_t>(pathLengths[i]));
        putU32(entry + 4, 0);
        putU64(entry + 8, static_cast<std::uint64_t>(sorted[i]->data.size()));
        putU64(entry + 16, static_cast<std::uint64_t>(packed[i].size()));
        putU64(entry + 24, static_cast<std::uint64_t>(dataCursor));

        std::memcpy(result.data() + pathCursor, sorted[i]->path.data(), sorted[i]->path.size());
        pathCursor += sorted[i]->path.size();

        if (!packed[i].empty()) {
            std::memcpy(result.data() + dataCursor, packed[i].data(), packed[i].size());
        }
        dataCursor += packed[i].size();
    }

    *container = std::move(result);
    return true;
}

bool buildContainerFromDir(const std::string& srcDirUtf8, std::string* container,
                           std::string* error, const ProgressSink& progress, int level)
{
    std::wstring sourceWide;
    if (!utf8ToWide(srcDirUtf8, &sourceWide) || sourceWide.empty()) {
        setError(error, "源目录路径不是合法的 UTF-8");
        return false;
    }
    std::wstring sourceAbsolute;
    if (!fullPathW(sourceWide, &sourceAbsolute, error)) return false;

    const DWORD sourceAttributes = attributesOf(sourceAbsolute);
    if (sourceAttributes == INVALID_FILE_ATTRIBUTES
        || (sourceAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0) {
        setError(error, "源目录不存在或不是目录");
        return false;
    }

    std::vector<RawEntry> entries;
    // 显式栈（不递归）——深目录树递归会爆栈，且显式栈更容易加「层级上限」。
    struct Pending {
        std::wstring absolute;
        std::wstring relative;
    };
    std::vector<Pending> stack;
    try {
        stack.push_back({ sourceAbsolute, std::wstring() });
    } catch (const std::bad_alloc&) {
        setError(error, "内存不足");
        return false;
    }

    std::size_t scanned = 0;
    while (!stack.empty()) {
        const Pending current = std::move(stack.back());
        stack.pop_back();

        const std::wstring pattern = joinWide(current.absolute, L"*");
        WIN32_FIND_DATAW findData{};
        HANDLE find = FindFirstFileW(toLongPath(pattern).c_str(), &findData);
        if (find == INVALID_HANDLE_VALUE) {
            const DWORD code = GetLastError();
            if (code == ERROR_FILE_NOT_FOUND) continue; // 空目录，正常
            setError(error, win32ErrorText("无法枚举目录", code));
            return false;
        }

        std::vector<Pending> subdirs;
        bool failed = false;
        std::string failure;
        do {
            const std::wstring name = findData.cFileName;
            if (name == L"." || name == L"..") continue;

            const std::wstring absolute = joinWide(current.absolute, name);
            const std::wstring relative =
                current.relative.empty() ? name : joinWide(current.relative, name);

            if ((findData.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0) {
                // 不跟随 reparse point：打包时跟随会把 C:\Windows 之类整棵树卷进来
                // （甚至死循环）。跳过并继续 —— 这不是错误，只是不同步链接。
                continue;
            }
            if ((findData.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0) {
                try {
                    subdirs.push_back({ absolute, relative });
                } catch (const std::bad_alloc&) {
                    failed = true;
                    failure = "内存不足";
                    break;
                }
                continue;
            }

            std::string relativeUtf8;
            if (!wideToUtf8(relative, &relativeUtf8)) {
                failed = true;
                failure = "无法把路径转换为 UTF-8";
                break;
            }
            std::string data;
            std::string readError;
            if (!readWholeFileW(absolute, &data, &readError)) {
                failed = true;
                failure = relativeUtf8 + "：" + readError;
                break;
            }
            try {
                entries.push_back(RawEntry{ relativeUtf8, std::move(data) });
            } catch (const std::bad_alloc&) {
                failed = true;
                failure = "内存不足";
                break;
            }
            ++scanned;
            if (progress.fn) {
                progress.fn(static_cast<int>(scanned), -1, entries.back().path.c_str(),
                            progress.user);
            }
        } while (FindNextFileW(find, &findData) != 0);

        const DWORD enumError = GetLastError();
        FindClose(find);
        if (failed) {
            setError(error, failure);
            return false;
        }
        if (enumError != ERROR_NO_MORE_FILES) {
            setError(error, win32ErrorText("枚举目录时出错", enumError));
            return false;
        }

        for (Pending& sub : subdirs) {
            try {
                stack.push_back(std::move(sub));
            } catch (const std::bad_alloc&) {
                setError(error, "内存不足");
                return false;
            }
        }
    }

    if (entries.empty()) {
        setError(error, "源目录里没有可打包的文件");
        return false;
    }
    return buildContainer(entries, container, error, level);
}

// ── 公开：TOC 读取 ──────────────────────────────────────────────────────────

bool readContainerManifest(const std::uint8_t* data, std::size_t size,
                           std::vector<ContainerFile>* out, std::string* error)
{
    if (out == nullptr) {
        setError(error, "内部错误：out 指针为空");
        return false;
    }
    ParsedContainer parsed;
    if (!parseContainer(data, size, &parsed, error)) return false;
    *out = std::move(parsed.files);
    return true;
}

// ── 公开：解压 ──────────────────────────────────────────────────────────────

bool extractContainer(const std::uint8_t* data, std::size_t size, const std::string& destDirUtf8,
                      std::string* error, const ProgressSink& progress)
{
    ParsedContainer parsed;
    if (!parseContainer(data, size, &parsed, error)) return false;

    // ── 第一道防线：**先把全部路径校验完再动磁盘** ──────────────────────────
    //  顺序很重要。如果边校验边写，一个既有合法文件在前、又有 `../../evil.dll`
    //  在后的容器，会在报告「拒绝」之前先把前面的文件写出去 —— 那已经是「部分
    //  成功」，用户看到失败提示但目录里留了一堆文件，清理逻辑还得以它为据。
    //  全量校验保证了「要么一个不写，要么全写」。
    for (const ContainerFile& file : parsed.files) {
        if (!isSafeRelativePath(file.path, error)) return false;
    }

    std::wstring destWide;
    if (!utf8ToWide(destDirUtf8, &destWide) || destWide.empty()) {
        setError(error, "安装目录路径不是合法的 UTF-8");
        return false;
    }
    std::wstring destAbsolute;
    if (!fullPathW(destWide, &destAbsolute, error)) return false;

    // ── 第二道防线（**在动磁盘之前**）：把每个数据块都试解一遍 ──────────────
    //  为什么值得多解一遍：容器可能毁在中间（下载截断、磁盘坏道、被改一个字节）。
    //  如果边解边写，坏块之后的文件全都写不出去，而坏块之前的已经落地 —— 用户
    //  看到「安装失败」，安装目录里却是「一半新一半旧」的混合体，既不能跑也不敢删。
    //  先跑一遍全量校验（解压结果丢弃），保证「要么装完整，要么一个字节都不写」。
    //  代价：解压 CPU 大约翻倍。91MB 的 zstd 解压在百毫秒级，值得。
    for (const ContainerFile& file : parsed.files) {
        std::string scratch;
        std::string unpackError;
        if (!decompressBlock(data + file.dataOffset, static_cast<std::size_t>(file.packedSize),
                             file.rawSize, &scratch, &unpackError)) {
            if (error) {
                *error = "安装包数据损坏（" + file.path + "）：" + unpackError
                         + "\n\n请重新下载安装程序；本次没有写入任何文件。";
            }
            return false;
        }
    }

    if (!ensureDirectoryW(destAbsolute, error)) return false;

    // 包含性判定的基准前缀：根目录（去掉尾部分隔符）+ 一个分隔符。
    // 这样 "C:\Apps\KunClient" 的基准是 "C:\Apps\KunClient\"，能挡住
    // "C:\Apps\KunClientEvil\..." 这种前缀相同但其实是兄弟目录的情况。
    std::wstring rootPrefix = destAbsolute;
    while (!rootPrefix.empty() && (rootPrefix.back() == L'\\' || rootPrefix.back() == L'/')) {
        rootPrefix.pop_back();
    }
    rootPrefix.push_back(L'\\');

    const int total = static_cast<int>(parsed.files.size());
    for (int index = 0; index < total; ++index) {
        const ContainerFile& file = parsed.files[index];
        std::string relWindows = toWindowsRelative(file.path);
        std::wstring relWide;
        if (!utf8ToWide(relWindows, &relWide)) {
            setError(error, "路径不是合法的 UTF-8：" + file.path);
            return false;
        }

        // ── 第二道防线：物理包含性（**归一化之后**再比较）─────────────────
        //  只比「拼接后的字符串是否以 rootPrefix 开头」是不够的：`root\..\evil`
        //  在词法上确实以 root 开头，但系统解析后的落点在根目录之外。所以先让
        //  系统自己做归一化（GetFullPathNameW 会消掉 `.`、`..`、多余分隔符，
        //  并把它变成绝对路径），再检查结果是否仍在根目录之下。
        //  这道防线独立于词法规则：即使将来有人改坏了 classifyRelativePath，
        //  被穿越的路径也会在落地前被拦下。
        const std::wstring target = rootPrefix + relWide;
        std::wstring normalizedTarget;
        if (!fullPathW(target, &normalizedTarget, error)) {
            if (error) *error = file.path + "：" + *error;
            return false;
        }
        //  归一化结果末端可能带尾分隔符（`C:\x\`），统一去掉再比。
        std::wstring compareTarget = normalizedTarget;
        while (compareTarget.size() > rootPrefix.size() && compareTarget.back() == L'\\') {
            compareTarget.pop_back();
        }
        if (!startsWithOrdinalICase(compareTarget + L"\\", rootPrefix)) {
            setError(error, "目标路径逃出了安装目录：" + file.path);
            return false;
        }
        //  落点用归一化后的路径：`a\.\b` 之类即使混进来，写的也是它解析后的真实位置。
        const std::wstring& finalTarget = normalizedTarget;

        // 建父目录（逐级，且拒绝 reparse point）。
        const std::wstring::size_type slash = finalTarget.find_last_of(L'\\');
        if (slash == std::wstring::npos || slash + 1 >= finalTarget.size()) {
            setError(error, "无法确定目标文件的父目录：" + file.path);
            return false;
        }
        if (!ensureDirectoryW(finalTarget.substr(0, slash), error)) {
            if (error) *error = file.path + "：" + *error;
            return false;
        }

        const std::uint8_t* packed = data + file.dataOffset;
        std::string raw;
        std::string unpackError;
        if (!decompressBlock(packed, static_cast<std::size_t>(file.packedSize), file.rawSize, &raw,
                             &unpackError)) {
            if (error) *error = file.path + "：" + unpackError;
            return false;
        }
        if (!writeWholeFileW(finalTarget, reinterpret_cast<const std::uint8_t*>(raw.data()),
                             raw.size(), error)) {
            if (error) *error = file.path + "：" + *error;
            return false;
        }
        if (progress.fn) progress.fn(index + 1, total, file.path.c_str(), progress.user);
    }
    return true;
}

// ── 公开：追加 / 定位 payload（§2）──────────────────────────────────────────

bool locatePayload(const std::uint8_t* image, std::size_t imageSize, std::size_t* payloadOffset,
                   std::size_t* payloadSize, std::string* error)
{
    if (payloadOffset) *payloadOffset = 0;
    if (payloadSize) *payloadSize = 0;
    if (image == nullptr || imageSize < kHeaderSize + kFooterSize) {
        setError(error, "这个 exe 里没有内嵌安装数据（镜像太小）");
        return false;
    }
    const std::uint8_t* footer = image + imageSize - kFooterSize;
    if (std::memcmp(footer, kFooterMagic, sizeof(kFooterMagic)) != 0) {
        setError(error, "这个 exe 里没有内嵌安装数据（未找到 footer 标记）");
        return false;
    }
    const std::uint64_t offset = getU64(footer + 8);
    const std::uint64_t length = getU64(footer + 16);

    // 三重一致性校验：offset/size 必须正好铺满 footer 之前的那段，且 offset 处
    // 确实是一个认得的容器。只靠魔数会被 PE 正文里偶然的同名字节串骗过。
    if (offset > imageSize || length > imageSize
        || offset + length + kFooterSize != static_cast<std::uint64_t>(imageSize)) {
        setError(error, "安装数据 footer 自相矛盾（文件已损坏或被拼接）");
        return false;
    }
    if (length < kHeaderSize
        || std::memcmp(image + static_cast<std::size_t>(offset), kContainerMagic,
                       sizeof(kContainerMagic))
               != 0) {
        setError(error, "安装数据的起点不是 KunClient 容器（文件已损坏）");
        return false;
    }
    if (getU32(image + static_cast<std::size_t>(offset) + 8) != kContainerVersion) {
        setError(error, "安装数据版本不支持（安装器与安装包不匹配）");
        return false;
    }
    if (payloadOffset) *payloadOffset = static_cast<std::size_t>(offset);
    if (payloadSize) *payloadSize = static_cast<std::size_t>(length);
    return true;
}

bool appendPayload(std::vector<std::uint8_t>* image, const std::uint8_t* container,
                   std::size_t containerSize, std::string* error)
{
    if (image == nullptr || image->empty()) {
        setError(error, "内部错误：stub 镜像为空");
        return false;
    }
    if (container == nullptr || containerSize < kHeaderSize) {
        setError(error, "内部错误：容器为空或过短");
        return false;
    }
    if (std::memcmp(container, kContainerMagic, sizeof(kContainerMagic)) != 0) {
        setError(error, "要追加的数据不是 KunClient 容器（魔数不匹配）");
        return false;
    }
    if (getU32(container + 8) != kContainerVersion) {
        setError(error, "要追加的容器版本不受支持");
        return false;
    }

    // 幂等：如果镜像已经带过 payload（重复打包同一个 stub），先截断到旧 payload
    // 起点。否则每次重打都会在末尾叠一层，体积翻倍且 footer 指向最新一层 ——
    // 功能还能用，但文件里躺着几份没人读的数据。
    std::size_t existingOffset = 0;
    std::size_t existingSize = 0;
    if (locatePayload(image->data(), image->size(), &existingOffset, &existingSize, nullptr)) {
        image->resize(existingOffset);
    }

    const std::uint64_t offset = static_cast<std::uint64_t>(image->size());
    try {
        image->reserve(image->size() + containerSize + kFooterSize);
        image->insert(image->end(), container, container + containerSize);
        const std::uint8_t* footerSource =
            reinterpret_cast<const std::uint8_t*>(kFooterMagic);
        image->insert(image->end(), footerSource, footerSource + sizeof(kFooterMagic));
        std::uint8_t footer[16];
        putU64(footer, offset);
        putU64(footer + 8, static_cast<std::uint64_t>(containerSize));
        image->insert(image->end(), footer, footer + sizeof(footer));
    } catch (const std::bad_alloc&) {
        setError(error, "内存不足（无法把 payload 追加到 stub）");
        return false;
    }
    return true;
}

} // namespace kc::installer
