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

#pragma comment(lib, "bcrypt.lib")

using kc_engine_i32 = std::int32_t;

namespace {

constexpr DWORD kSha256Len = 32;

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

} // extern "C"
