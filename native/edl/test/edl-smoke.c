// EDL smoke test —— 用我们刚构建的原生 C ABI 对真机 COM3 做 Sahara 交互。
// 目的：验证 open(115200 8N1 DTR=1 RTS=0) → Hello 握手 → 设备应答 / Programmer 上传
//      在当前版本下是否工作。对真机无破坏性操作（上传未签名 Programmer 只会得到鉴权失败，
//      不会写入任何分区）。
#include "edl/capi.h"
#include <cstdio>
#include <cstring>

static void Log(const char* msg, void*) { std::fprintf(stderr, "[native] %s\n", msg); }

static int Cancel(void*) { return 0; }

static void Progress(uint64_t done, uint64_t total, void*)
{
    std::fprintf(stderr, "[progress] %llu/%llu\n", (unsigned long long)done, (unsigned long long)total);
}

int main()
{
    char version[128];
    kcv_edl_version(version, sizeof(version));
    std::fprintf(stderr, "native engine: %s\n", version);

    std::fprintf(stderr, "open COM3...\n");
    intptr_t h = kcv_edl_sahara_open("COM3", Cancel, nullptr);
    if (!h) {
        char err[512];
        kcv_edl_last_error(err, sizeof(err));
        std::fprintf(stderr, "OPEN FAILED: %s\n", err);
        return 2;
    }
    std::fprintf(stderr, "opened COM3 OK\n");

    const char* programmer = "E:\\flashtool\\build-dl\\qc-out\\prog_firehose.elf";
    std::fprintf(stderr, "upload %s (dummy, expected auth failure)...\n", programmer);
    int32_t rc = kcv_edl_sahara_upload_programmer(h, programmer, 1, Log, nullptr, Progress, nullptr);
    std::fprintf(stderr, "upload returned %d\n", rc);
    if (!rc) {
        char err[512];
        kcv_edl_last_error(err, sizeof(err));
        std::fprintf(stderr, "UPLOAD FAILED: %s\n", err);
    }
    kcv_edl_sahara_close(h);
    return rc ? 0 : 3;
}
