#pragma once

#include "win_text.h"

#include <cstddef>
#include <cstdint>
#include <string>
#include <vector>

// ═════════════════════════════════════════════════════════════════════════════
//  payload_embed —— 安装器 payload 容器（zstd，路径安全）
//
//  为什么自己定格式：用户明确拒绝 7z（任何形式），而本机的 makensis.exe 会被
//  杀软在写入时删除，所以 NSIS 也不可用。安装包只能由我们自己打包、自己解包。
//  容器就是一个「文件清单 + 每个文件各自压缩」的紧凑 blob，make-installer 把它
//  原样追加到安装器 stub 的 exe 末尾（不重编 stub，见 §2）。
//
//  这一层是 **纯 C++ + zstd + Win32 路径转换**，**不依赖 Qt** —— 安装器要能在
//  一台没装 Qt 的干净机器上跑。Qt 侧的 QString 包装见 payload_embed_qt.h。
//
// ── §1 容器格式 v1 ──────────────────────────────────────────────────────────
//  所有整数 **小端**、无对齐填充。整个容器是一段自包含的字节流：
//
//    ┌ 头部（24 B）─────────────────────────────────────────────┐
//    │ +0   char  magic[8]   = "KCINST01"                      │
//    │ +8   u32   version    = 1        （不认的版本直接拒绝）    │
//    │ +12  u32   fileCount  = N        （≤ kMaxFiles）          │
//    │ +16  u32   flags      = 0        （保留，必须为 0）        │
//    │ +20  u32   reserved   = 0        （保留，必须为 0）        │
//    └─────────────────────────────────────────────────────────┘
//    ┌ 目录表 TOC（N × 32 B，紧接头部）──────────────────────────┐
//    │ +0   u32   pathLen    UTF-8 字节数（不含 NUL，≤ 1024）    │
//    │ +4   u32   reserved   = 0                                │
//    │ +8   u64   rawSize    解压后字节数（≤ kMaxRawFile）        │
//    │ +16  u64   packedSize 容器内 zstd 帧的字节数（≤ kMaxPackedFile）│
//    │ +24  u64   dataOffset 压缩数据相对**容器起点**的偏移        │
//    └─────────────────────────────────────────────────────────┘
//    路径区：N 条路径的 UTF-8 字节首尾相接（无分隔符、无 NUL，长度由 pathLen 给出）
//    数据区：每条的 zstd 帧首尾相接（每一帧独立可解，互不依赖）
//
//  相对路径一律用 `/` 分隔（容器里永远是 `/`，解压时按 Windows 习惯转 `\`）。
//  **不含目录条目**：解压时按文件路径逐级建目录，所以空目录不会被打包（安装树
//  里本来就没有需要保留的空目录）。
//  文件按路径字节序**升序**排列 —— 同样的输入必然产出同样的字节，方便复现和
//  diff，也让单测能做确定性断言。
//  刻意不存时间戳 / ACL / 属性：安装只需要「文件名 + 内容」两件事，多余字段
//  只会扩大攻击面。
//
// ── §2 追加到 exe 末尾的封装（footer）────────────────────────────────────
//  安装器 stub 编译出来后只有几百 KB，payload 由打包工具追加（改 payload 不必
//  重编 stub）。追加后的镜像布局：
//
//      [ stub 的 PE 镜像 ][ 容器 blob ][ footer 24 B ]
//
//    footer（24 B，小端）：
//      +0   char  magic[8]      = "KCINSTF1"
//      +8   u64   payloadOffset 容器相对文件起点的绝对偏移
//      +16  u64   payloadSize   容器长度（不含 footer 自身）
//
//  footer 放**末尾**是为了能 O(1) 定位（只有尾部 24 B 需要读）；定位时做三重
//  校验（offset+size+24 == 文件长度、offset 处 magic 为 "KCINST01"、版本认得），
//  避免 PE 正文里恰好出现同名字节串时误判。
//
// ── §3 🔴 路径安全（zip-slip 防护）──────────────────────────────────────────
//  容器的字节是不可信输入（可能被篡改、或按错误格式喂进来）。解压前，每条路径
//  都必须过 classifyRelativePath()，以下一律**拒绝**（不是「修正」，是拒绝）：
//    ① 空路径 / 超长（> 1024 B）；
//    ② 绝对路径：以 `/` 或 `\` 开头（含 `\\server\share` 这类 UNC —— UNC 就是
//       「以两个反斜杠开头」，所以同一条规则覆盖）；
//    ③ 盘符：任何位置出现 `:`（`C:/x`、`D:x`、以及 NTFS 备用数据流 `a.txt:bs`）；
//    ④ `..` / `.` 段：`../evil`、`a/../../evil`、`a\.\b`。**关键**：Windows 把
//       `/` 和 `\` 都当分隔符，所以先统一再按段检查 —— 只查 `/` 的实现会被
//       `..\..\evil` 绕过，这是这类安装器最经典的漏洞；
//    ⑤ 空段（`a//b`、`a/`）：路径不清不楚就拒绝；
//    ⑥ Windows 尾随点/空格归一化：`".. "`、`"... "` 会被系统裁成 `..`，所以
//       每个段先做「去尾部点与空格」再判定；归一化后为空也拒绝；
//    ⑦ 保留设备名：CON/PRN/AUX/NUL/COM1..9/LPT1..9（带扩展名也算，`CON.txt`）；
//    ⑧ 非法字符 `<>"|?*` 与控制字符（< 0x20、0x7F）。
//  以上是**第一道**（词法）。落地时还有第二道（物理）：
//    ⑨ 目标根目录先 GetFullPathNameW 归一化，拼出的每个目标路径再要求「以根+
//       分隔符为前缀」（大小写不敏感比较）—— 词法漏了也逃不出根；
//    ⑩ 逐级建目录时检查已存在的目录**不是 reparse point**（junction / symlink），
//       防止别人预先在安装目录里放一个指向 C:\Windows 的 junction 骗我们写出去。
//  仍存在的残余风险：⑨⑩ 之间是 TOCTOU 窗口、以及安装根本身若是 junction（用户
//  自己挂的）我们不拒绝 —— 那种情况是用户的选择。详见 extractContainer 的注释。
// ═════════════════════════════════════════════════════════════════════════════

namespace kc::installer {

// ── 格式常量（与 §1/§2 一一对应）──────────────────────────────────────────────

inline constexpr char kContainerMagic[8] = { 'K', 'C', 'I', 'N', 'S', 'T', '0', '1' };
inline constexpr char kFooterMagic[8] = { 'K', 'C', 'I', 'N', 'S', 'T', 'F', '1' };
inline constexpr std::uint32_t kContainerVersion = 1;
inline constexpr std::size_t kHeaderSize = 24;
inline constexpr std::size_t kTocEntrySize = 32;
inline constexpr std::size_t kFooterSize = 24;
/// 单条路径的 UTF-8 字节上限（Windows MAX_PATH 是 260 个 wchar，留足余量）。
inline constexpr std::uint32_t kMaxPathBytes = 1024;
/// 单条路径单段的字符上限（NTFS 单段上限 255）。
inline constexpr std::size_t kMaxPathSegmentChars = 255;
/// 容器内最大文件条数（防止 TOC 长度把一个恶意 u32 撑成 TB 级分配）。
inline constexpr std::uint32_t kMaxFiles = 200000;
/// 单个文件解压后的大小上限（1 GiB）。超过即视为损坏/恶意，拒绝分配。
inline constexpr std::uint64_t kMaxRawFile = 1ull << 30;
/// 单个文件压缩数据的大小上限（1 GiB）。
inline constexpr std::uint64_t kMaxPackedFile = 1ull << 30;
/// 整个镜像（stub + payload）的合理上限，超了直接拒绝 mmap 前的统计。
inline constexpr std::uint64_t kMaxImageSize = 4ull << 30;
/// 默认 zstd 压缩级别。打包一次是分钟级，换发行体积值得；可用 --level 覆盖。
inline constexpr int kDefaultCompressionLevel = 19;

// ── 基础工具：UTF-8 ⇄ UTF-16 ──────────────────────────────────────────────────
//  见 win_text.h（与本文件同在 kc::installer 命名空间，这里只再提一句：
//  容器里路径是 UTF-8，Win32 全程要宽字符）。

// ── 路径安全（§3）────────────────────────────────────────────────────────────

/// 路径为什么被拒。Ok 之外的所有值都是「拒绝」，值本身只用于错误文案与单测断言。
enum class PathSafety {
    Ok,             ///< 可以安全落到 destDir 之下
    Empty,          ///< 空串
    TooLong,        ///< 超过 kMaxPathBytes / 单段过长
    Absolute,       ///< 以 `/` 或 `\` 开头（含 UNC）
    DriveLetter,    ///< 出现 `:`（盘符或 NTFS 备用数据流）
    Parent,         ///< `..` 段
    DotSegment,     ///< `.` 段
    EmptySegment,   ///< 空段（`a//b` / 尾随分隔符）
    ReservedName,   ///< CON/PRN/AUX/NUL/COM1-9/LPT1-9
    IllegalChar,    ///< 控制字符或 `<>"|?*`
    TrailingDotOrSpace, ///< 段尾的点/空格会被 Windows 裁掉，导致路径含义漂移
};

/// PathSafety 的稳定短名（英文，用于日志与单测断言；不要本地化）。
const char* pathSafetyName(PathSafety value);

/// 词法判定（不做任何 I/O）。detail 非空时写入人读的中文原因（可传 nullptr）。
/// 这是 §3 的第一道防线，**纯函数**，所以能被单测穷举。
PathSafety classifyRelativePath(const std::string& path, std::string* detail = nullptr);

/// classifyRelativePath 的 bool 快捷方式；拒绝时把原因写进 *error。
bool isSafeRelativePath(const std::string& path, std::string* error = nullptr);

/// 把容器内的 `/` 路径转成 Windows 相对路径（`\` 分隔）。**只做分隔符替换**，
/// 安全性仍由调用方保证（内部也只在 classify 通过后调用）。
std::string toWindowsRelative(const std::string& slashPath);

// ── 进度回调 ─────────────────────────────────────────────────────────────────
//  用裸函数指针而不是 std::function：安装器侧不需要捕获状态（进度窗口是全局
//  的），裸指针让这一层保持「零 Qt、零 <functional>」的轻量。
struct ProgressSink {
    /// index 从 0 开始，total 是文件总数；pathUtf8 是当前文件的容器内路径。
    void (*fn)(int index, int total, const char* pathUtf8, void* user) = nullptr;
    void* user = nullptr;
};

// ── 打包（构建期）────────────────────────────────────────────────────────────

/// 一条「内存里的文件」：path 用 `/` 分隔的相对路径，data 是原始字节。
struct RawEntry {
    std::string path;
    std::string data;
};

/// 由内存条目直接生成容器（单测与「改一个文件重打包」用）。
/// entries 的顺序无关（内部按 path 排序）；重复 path 视为错误。
bool buildContainer(const std::vector<RawEntry>& entries,
                    std::string* container,
                    std::string* error = nullptr,
                    int level = kDefaultCompressionLevel);

/// 递归打包 srcDir 下的普通文件（跳过目录本身；不跟随 reparse point）。
/// 失败时不产出半截容器：container 只在完全成功后才被覆盖。
bool buildContainerFromDir(const std::string& srcDirUtf8,
                           std::string* container,
                           std::string* error = nullptr,
                           const ProgressSink& progress = {},
                           int level = kDefaultCompressionLevel);

// ── 解压（安装期）────────────────────────────────────────────────────────────

/// 把容器解到 destDirUtf8（不存在则逐级创建；已存在的同名文件被覆盖）。
/// **任何一条路径不安全 → 整包拒绝，一个文件都不写**（先全量校验再落地）。
/// 失败时已写出的文件保持原样（不回滚：安装器在失败时会提示用户重试/清理）。
bool extractContainer(const std::uint8_t* data,
                      std::size_t size,
                      const std::string& destDirUtf8,
                      std::string* error = nullptr,
                      const ProgressSink& progress = {});

/// 容器内一个条目的元数据（TOC 解析结果）。
struct ContainerFile {
    std::string path;            ///< UTF-8，`/` 分隔
    std::uint64_t rawSize = 0;
    std::uint64_t packedSize = 0;
    std::uint64_t dataOffset = 0;
};

/// 只解析 TOC（不解压、不落地）。安装器用它预先算「N 个文件 / X MB」。
/// 校验范围同 extractContainer：坏容器在这里就要失败，而不是解到一半才炸。
bool readContainerManifest(const std::uint8_t* data,
                           std::size_t size,
                           std::vector<ContainerFile>* out,
                           std::string* error = nullptr);

// ── 追加到 exe 末尾（§2）─────────────────────────────────────────────────────

/// 把 container 追加到 image 末尾并写 footer（image 被就地修改）。
/// 追加前会把镜像截到「第一个 footer 之前」—— 允许对已经加过 payload 的 stub
/// 重复打包（幂等），不会出现一层套一层。
bool appendPayload(std::vector<std::uint8_t>* image,
                   const std::uint8_t* container,
                   std::size_t containerSize,
                   std::string* error = nullptr);

/// 在安装器镜像里定位 payload（只从尾部 footer 反查，不扫全文件）。
/// 返回 false 表示「这不是一个带 payload 的安装器」（例如 uninstall.exe stub）。
bool locatePayload(const std::uint8_t* image,
                   std::size_t imageSize,
                   std::size_t* payloadOffset,
                   std::size_t* payloadSize,
                   std::string* error = nullptr);

} // namespace kc::installer
