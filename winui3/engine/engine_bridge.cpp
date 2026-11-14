// KunClientEngine.dll — C ABI 桥（批次 2）
// 从 src/cpp/kc/security/Sha256.cpp（BCrypt/CNG 后端）抽取，去掉 Qt 依赖，
// 供 C# 侧通过 [LibraryImport] / P/Invoke 调用。
// 构建：g++ -shared -O2 -o KunClientEngine.dll engine_bridge.cpp -lbcrypt

#include <windows.h>
#include <bcrypt.h>

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <cwchar>
#include <cmath>

#pragma comment(lib, "bcrypt.lib")

using kc_engine_i32 = std::int32_t;
using kc_engine_u32 = std::uint32_t;
using kc_engine_u64 = std::uint64_t;

namespace {

constexpr DWORD kSha256Len = 32;

// ── GPT 解析（UEFI 规范，自包含，不依赖 Qt）────────────────────────────
#pragma pack(push, 1)
struct GptEntry {
    uint8_t  typeGuid[16];    // 0 表示空分区项
    uint8_t  uniqueGuid[16];
    uint64_t firstLba;        // little endian
    uint64_t lastLba;
    uint64_t attributes;
    uint16_t name[36];        // UTF-16LE，最多 36 字符（72 字节）
};

struct GptHeader {
    char     signature[8];    // "EFI PART"
    uint32_t revision;
    uint32_t headerSize;      // >= 92
    uint32_t headerCrc32;
    uint32_t reserved;
    uint64_t currentLba;
    uint64_t backupLba;
    uint64_t firstUsableLba;
    uint64_t lastUsableLba;
    uint8_t  diskGuid[16];
    uint64_t partitionEntriesLba;
    uint32_t numEntries;
    uint32_t entrySize;       // >= 128
    uint32_t entriesCrc32;
    // 其余为零（EFI 规范 1.02：headerSize=92）
};
#pragma pack(pop)

uint64_t ReadLE64(const uint8_t* p)
{
    uint64_t v = 0;
    for (int i = 7; i >= 0; --i) v = (v << 8) | p[i];
    return v;
}
uint32_t ReadLE32(const uint8_t* p)
{
    return p[0] | (uint32_t(p[1]) << 8) | (uint32_t(p[2]) << 16) | (uint32_t(p[3]) << 24);
}

void WriteLE16(uint8_t* dst, uint16_t v)
{
    dst[0] = uint8_t(v & 0xFF);
    dst[1] = uint8_t((v >> 8) & 0xFF);
}

static void CopyUtf16LeToUtf8(const uint16_t* src, int maxChars, char* dst, int dstSize)
{
    int out = 0;
    for (int i = 0; i < maxChars && out + 1 < dstSize; ++i) {
        uint16_t c = src[i];
        if (c == 0) break;
        if (c < 0x80) {
            dst[out++] = char(c);
        } else if (c < 0x800) {
            dst[out++] = char(0xC0 | (c >> 6));
            dst[out++] = char(0x80 | (c & 0x3F));
        } else {
            dst[out++] = '?'; // BMP 外字符不转换（分区名场景够用）
        }
    }
    dst[out] = '\0';
}

struct AlgCloser {
    BCRYPT_ALG_HANDLE h = nullptr;
    ~AlgCloser() { if (h) BCryptCloseAlgorithmProvider(h, 0); }
};

struct HashCloser {
    BCRYPT_HASH_HANDLE h = nullptr;
    ~HashCloser() { if (h) BCryptDestroyHash(h); }
};

bool Sha256Raw(const unsigned char* data, DWORD len, unsigned char out[kSha256Len])
{
    AlgCloser alg;
    if (BCryptOpenAlgorithmProvider(&alg.h, BCRYPT_SHA256_ALGORITHM, nullptr, 0) != 0)
        return false;

    // CNG 文档：输入缓冲区必须在 BCryptCreateHash 调用时指定 phHash 的 objectBuffer
    DWORD objLen = 0, cb = 0;
    if (BCryptGetProperty(alg.h, BCRYPT_OBJECT_LENGTH,
                          reinterpret_cast<PUCHAR>(&objLen), sizeof(objLen),
                          &cb, 0) != 0)
        return false;

    BYTE* obj = new BYTE[objLen];
    HashCloser hash;
    NTSTATUS st = BCryptCreateHash(alg.h, &hash.h, obj, objLen, nullptr, 0, 0);
    if (st != 0) { delete[] obj; return false; }

    st = BCryptHashData(hash.h, const_cast<PUCHAR>(data), len, 0);
    if (st != 0) { delete[] obj; return false; }

    st = BCryptFinishHash(hash.h, out, kSha256Len, 0);
    delete[] obj;
    return st == 0;
}

} // namespace

extern "C" {

// GPT 分区项（C ABI，UTF-8 名字，guid 原始字节）
typedef struct kc_gpt_entry_t {
    uint64_t first_lba;
    uint64_t last_lba;
    uint64_t attributes;
    uint8_t  type_guid[16];
    uint8_t  unique_guid[16];
    char     name[40];
} kc_gpt_entry_t;

/// 获取引擎版本（返回静态字符串，勿释放）。
__declspec(dllexport) const char* kc_engine_version()
{
    return "KunClientEngine/2.3.6";
}

/// 计算字节数组的 SHA-256。成功返回 0。
__declspec(dllexport) kc_engine_i32 kc_engine_sha256_bytes(const unsigned char* data, size_t len, unsigned char* out32)
{
    if (!data || !out32 || len > 1ull << 32) return -1;
    if (!Sha256Raw(data, static_cast<DWORD>(len), out32)) return -2;
    return 0;
}

/// 计算文件的 SHA-256（流式读取，支持大文件）。成功返回 0。
__declspec(dllexport) kc_engine_i32 kc_engine_sha256_file(const wchar_t* path, unsigned char* out32)
{
    if (!path || !out32) return -1;

    AlgCloser alg;
    if (BCryptOpenAlgorithmProvider(&alg.h, BCRYPT_SHA256_ALGORITHM, nullptr, 0) != 0)
        return -2;

    DWORD objLen = 0, cb = 0;
    if (BCryptGetProperty(alg.h, BCRYPT_OBJECT_LENGTH,
                          reinterpret_cast<PUCHAR>(&objLen), sizeof(objLen),
                          &cb, 0) != 0)
        return -2;

    BYTE* obj = new BYTE[objLen];
    HashCloser hash;
    if (BCryptCreateHash(alg.h, &hash.h, obj, objLen, nullptr, 0, 0) != 0)
    {
        delete[] obj;
        return -2;
    }

    DWORD read = 0;
    HANDLE f = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, nullptr,
                           OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (f == INVALID_HANDLE_VALUE) { delete[] obj; return -3; }

    BYTE buf[64 * 1024];
    while (ReadFile(f, buf, sizeof buf, &read, nullptr) && read > 0)
    {
        if (BCryptHashData(hash.h, buf, read, 0) != 0)
        {
            CloseHandle(f);
            delete[] obj;
            return -4;
        }
    }
    CloseHandle(f);

    const NTSTATUS st = BCryptFinishHash(hash.h, out32, kSha256Len, 0);
    delete[] obj;
    return st == 0 ? 0 : -5;
}

/// 从内存中的 GPT 镜像解析分区表。
///   gpt       GPT 镜像字节（含 protective MBR + header + entries）
///   gptLen    字节数（>= 1024）
///   out       调用者提供的数组（每项 ~64 字节 + 名字 40B）
///   maxEntries 数组容量
/// 返回解析出的分区数；负数表示错误：
///   -1 参数非法；-2 未找到 EFI PART；-3 头字段异常；-4 分区项超出镜像范围。
__declspec(dllexport) kc_engine_i32 kc_engine_gpt_parse(
    const unsigned char* gpt, std::size_t gptLen,
    kc_gpt_entry_t* outEntries, int maxEntries)
{
    if (!gpt || !outEntries || maxEntries <= 0) return -1;
    if (gptLen < 1024) return -2;

    // ── 头（sector 1，即 offset 512）────────────────────────────────────
    const unsigned char* header = gpt + 512;
    for (int i = 0; i < 8; ++i) {
        if (header[i] != "EFI PART"[i]) return -2;
    }

    const uint32_t headerSize = ReadLE32(header + 12);
    const uint64_t entryLba = ReadLE64(header + 72);
    const uint32_t entryCount = ReadLE32(header + 80);
    const uint32_t entrySize = ReadLE32(header + 84);

    if (headerSize < 92 || headerSize > 512 || entrySize < 128 || entrySize > 4096 ||
        entryCount == 0 || entryCount > 4096 || entryLba > (gptLen / 512)) {
        return -3;
    }

    const uint64_t tableOffset = entryLba * 512;
    const uint64_t tableBytes = uint64_t(entryCount) * entrySize;
    if (tableOffset >= gptLen || tableBytes > gptLen - tableOffset) return -4;

    // ── 解析每个非空分区项 ─────────────────────────────────────────────
    int written = 0;
    for (uint32_t i = 0; i < entryCount && written < maxEntries; ++i) {
        const unsigned char* e = gpt + tableOffset + uint64_t(i) * entrySize;

        bool zero = true;
        for (int b = 0; b < 16; ++b) { if (e[b] != 0) { zero = false; break; } }
        if (zero) continue;

        kc_gpt_entry_t entry{};
        memcpy(entry.type_guid, e, 16);
        memcpy(entry.unique_guid, e + 16, 16);
        entry.first_lba  = ReadLE64(e + 32);
        entry.last_lba   = ReadLE64(e + 40);
        entry.attributes = ReadLE64(e + 48);
        CopyUtf16LeToUtf8(reinterpret_cast<const uint16_t*>(e + 56),
                          36,
                          entry.name, static_cast<int>(sizeof entry.name));

        outEntries[written++] = entry;
    }
    return written;
}

static void StoreLE32(uint8_t* dst, uint32_t v)
{
    for (int i = 0; i < 4; ++i) dst[i] = uint8_t((v >> (8 * i)) & 0xff);
}

// kc_sahara_build(cmd, payload, outBuf, outBufSize, outLen) → 0 成功，负数参数/容量错误
__declspec(dllexport) kc_engine_i32 kc_sahara_build(
    kc_engine_u32 cmd, const uint8_t* payload, kc_engine_u32 payloadLen,
    uint8_t* outBuf, kc_engine_u32 outBufSize, kc_engine_u32* outLen)
{
    if (!outBuf || !outLen) return -1;
    const kc_engine_u32 total = 8 + payloadLen;   // 包头 4 + 长度 4 = 8
    if (outBufSize < total) return -2;
    StoreLE32(outBuf, cmd);
    StoreLE32(outBuf + 4, total);
    if (payload && payloadLen > 0) memcpy(outBuf + 8, payload, payloadLen);
    *outLen = total;
    return 0;
}

// kc_sahara_parse(data, len, &cmd, &payload, &payloadLen) → 0 成功
static_assert(sizeof(uint32_t) == 4, "");
__declspec(dllexport) kc_engine_i32 kc_sahara_parse(
    const uint8_t* data, kc_engine_u32 len,
    kc_engine_u32* outCmd, const uint8_t** outPayload, kc_engine_u32* outPayloadLen)
{
    if (!data || !outCmd || !outPayload || !outPayloadLen) return -1;
    if (len < 8) return -2;
    const kc_engine_u32 cmd = ReadLE32(data);
    const kc_engine_u32 total = ReadLE32(data + 4);
    if (total < 8 || total > len) return -3;
    *outCmd = cmd;
    *outPayload = data + 8;
    *outPayloadLen = total - 8;
    return 0;
}

// kc_sahara_hello_response(mode, version, minVersion, outBuf)：恰好写出 48 字节
__declspec(dllexport) kc_engine_i32 kc_sahara_hello_response(
    kc_engine_u32 mode, kc_engine_u32 version, kc_engine_u32 minVersion,
    uint8_t* outBuf)
{
    if (!outBuf) return -1;
    StoreLE32(outBuf, 0x02);             // SaharaHelloResponse
    StoreLE32(outBuf + 4, 48);           // 整包长度
    StoreLE32(outBuf + 8, version);      // 协商版本
    StoreLE32(outBuf + 12, minVersion);  // 最低支持版本
    StoreLE32(outBuf + 16, 0);           // reserved0
    StoreLE32(outBuf + 20, mode);        // 0=image, 3=command
    // 命令模式下高通约定 6 个保留 dword = 1..6；其他模式全 0
    for (int i = 0; i < 6; ++i) {
        StoreLE32(outBuf + 24 + i * 4, mode == 3 ? kc_engine_u32(i + 1) : 0);
    }
    return 0;
}

// 各命令常量（与原 Qt 实现 SaharaHello 等一一对应）
__declspec(dllexport) kc_engine_u32 kc_sahara_cmd_hello(void)             { return 0x01; }
__declspec(dllexport) kc_engine_u32 kc_sahara_cmd_hello_response(void)   { return 0x02; }
__declspec(dllexport) kc_engine_u32 kc_sahara_cmd_read_data(void)        { return 0x03; }
__declspec(dllexport) kc_engine_u32 kc_sahara_cmd_end_transfer(void)     { return 0x04; }
__declspec(dllexport) kc_engine_u32 kc_sahara_cmd_done(void)             { return 0x05; }
__declspec(dllexport) kc_engine_u32 kc_sahara_cmd_done_response(void)    { return 0x06; }
__declspec(dllexport) kc_engine_u32 kc_sahara_cmd_command_ready(void)    { return 0x0b; }
__declspec(dllexport) kc_engine_u32 kc_sahara_cmd_switch_mode(void)      { return 0x0c; }
__declspec(dllexport) kc_engine_u32 kc_sahara_cmd_execute_request(void)  { return 0x0d; }
__declspec(dllexport) kc_engine_u32 kc_sahara_cmd_execute_response(void) { return 0x0e; }
__declspec(dllexport) kc_engine_u32 kc_sahara_cmd_execute_data(void)     { return 0x0f; }
__declspec(dllexport) kc_engine_u32 kc_sahara_cmd_read_data64(void)      { return 0x12; }
__declspec(dllexport) kc_engine_u32 kc_sahara_cmd_reset_state_machine(void){ return 0x13; }

// ── UpdateService 核心：断点续传规划器 + CRC32 ─────────────────────────────
typedef struct kc_range_t {
    kc_engine_u64 firstLba;   // 起始字节偏移
    kc_engine_u64 lastLba;    // 结束字节偏移（inclusive，与 HTTP Range 语义一致）
} kc_range_t;

// kc_engine_range_plan(totalBytes, preferredSegment, outRanges, maxRanges)
//   返回分段数（>=1）；负数表示错误：-1 参数非法；-2 maxRanges 不足。
__declspec(dllexport) kc_engine_i32 kc_engine_range_plan(
    kc_engine_u64 totalBytes, kc_engine_u64 preferredSegmentBytes,
    kc_range_t* outRanges, int maxRanges)
{
    if (!outRanges || maxRanges <= 0 || totalBytes == 0) return -1;

    // 选段数：min( ceil(total / preferred), 8 段 )
    uint64_t preferred = preferredSegmentBytes;
    if (preferred < 512 * 1024) preferred = 512 * 1024;      // 下限 512 KiB
    uint64_t segCount = (totalBytes + preferred - 1) / preferred;
    if (segCount > 8) segCount = 8;
    if ((uint64_t)maxRanges < segCount) return -2;

    const uint64_t base = totalBytes / segCount, rem = totalBytes % segCount;
    uint64_t offset = 0;
    for (uint64_t i = 0; i < segCount; ++i) {
        const uint64_t thisSeg = base + (i < rem ? 1 : 0);
        outRanges[i].firstLba = offset;
        outRanges[i].lastLba  = offset + thisSeg - 1;
        offset += thisSeg;
    }
    return (kc_engine_i32)segCount;
}

// IEEE CRC32（table-less 实现；足够小、足够快，验证断点续传块）
__declspec(dllexport) uint32_t kc_engine_crc32(const uint8_t* data, kc_engine_u32 len)
{
    if (!data) return 0xFFFFFFFFu;
    uint32_t crc = 0xFFFFFFFFu;
    for (kc_engine_u32 i = 0; i < len; ++i) {
        crc ^= data[i];
        for (int k = 0; k < 8; ++k) {
            crc = (crc & 1) ? (crc >> 1) ^ 0xEDB88320u : (crc >> 1);
        }
    }
    return crc ^ 0xFFFFFFFFu;
}

// ── Firehose 帧编解码（XML：<?xml version="1.0" ?><data><TAG .../></data>）─────────
// kc_firehose_build_configure(storageType, target, maxPayloadBytes, sectorSize, outBuf, outBufSize)
//   storageType: "UFS" / "eMMC" / "spinor" ...；target: "MSM8996" 等芯片型号
__declspec(dllexport) kc_engine_i32 kc_firehose_build_configure(
    const char* storageType, const char* target,
    kc_engine_u32 maxPayloadBytes, kc_engine_u32 sectorSize,
    char* outBuf, kc_engine_u32 outBufSize)
{
    if (!storageType || !target || !outBuf) return -1;
    const int need = _snprintf(outBuf, outBufSize,
        "<?xml version=\"1.0\" ?><data>"
        "<configure MemoryName=\"%s\" Verbose=\"0\" TargetName=\"%s\""
        " MaxPayloadSizeToTargetInBytes=\"%u\" SectorSizeInBytes=\"%u\"/>"
        "</data>",
        storageType, target, maxPayloadBytes, sectorSize);
    if (need < 0 || (kc_engine_u32)need >= outBufSize) return -2;
    return need + 1;   // 返回含 NUL 的写入字节数（便于日志/测试打印）
}

// kc_firehose_parse_response(xml, len, &ack) → 1=ACK，0=NAK，-1=无法识别
__declspec(dllexport) kc_engine_i32 kc_firehose_parse_response(
    const char* xml, kc_engine_u32 len, kc_engine_i32* outAck)
{
    if (!xml || len == 0 || !outAck) return -1;

    // 轻量子串扫描：<response value="ACK" 结束符 匹配到完整 20 字节
    const char* p = xml;
    const char* end = xml + len;
    auto ciCmp = [](char a, char b) {
        a = (a >= 'A' && a <= 'Z') ? char(a + 32) : a;
        b = (b >= 'A' && b <= 'Z') ? char(b + 32) : b;
        return a == b;
    };
    const char ack[] = "<response value=\"ACK\"";
    const char nak[] = "<response value=\"NAK\"";
    const int kLen = 20;   // 两侧均恰好 20 字节（含末尾双引号）

    for (const char* cand = p; cand + kLen <= end; ++cand) {
        bool m = true;
        for (int i = 0; i < kLen && m; ++i) m = ciCmp(cand[i], ack[i]);
        if (m) { *outAck = 1; return 1; }
        m = true;
        for (int i = 0; i < kLen && m; ++i) m = ciCmp(cand[i], nak[i]);
        if (m) { *outAck = 0; return 0; }
    }
    *outAck = -1;
    return -1;
}

} // extern "C"
