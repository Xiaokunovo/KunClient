// swt::edl native C ABI —— WinUI 端 P/Invoke 消费。
// 所有字符串按 UTF-8 传递；错误消息从最近一次调用取出（线程局部）。
#pragma once

#include <stdint.h>
#include <stddef.h>

#if defined(_WIN32)
#define KC_EDL_API __declspec(dllexport)
#else
#define KC_EDL_API __attribute__((visibility("default")))
#endif

#ifdef __cplusplus
extern "C" {
#endif

typedef void (*KcvLogCallback)(const char* message, void* user);
typedef void (*KcvProgressCallback)(uint64_t transferred, uint64_t total, void* user);
typedef int32_t (*KcvCancelCallback)(void* user);   // 1 = 取消
typedef void (*KcvBufferCallback)(const uint8_t* data, size_t size, uint64_t offset, void* user);

/// 引擎版本
KC_EDL_API void kcv_edl_version(char* buf, size_t bufSize);

/// 最近一次错误（UTF-8，线程局部；至少填满 bufSize，不足截断）
KC_EDL_API void kcv_edl_last_error(char* buf, size_t bufSize);

/// 打开 EDL 串口（115200 8N1 · DTR=1 · RTS=0）。成功返回非零句柄。
KC_EDL_API intptr_t kcv_edl_connect(const char* portName, KcvCancelCallback cancelCb, void* cancelUser);

/// 上传 Programmer 到已连接的设备（queryIdentity=1 会先读身份信息存到内部缓存）
KC_EDL_API int32_t kcv_edl_sahara_upload_programmer(
    intptr_t handle, const char* programmerPath, int32_t queryIdentity,
    KcvLogCallback logCb, void* logUser);

/// 获取 Sahara 上传后缓存的身份信息（UTF-8 JSON 字符串；缓冲区由调用方提供）
KC_EDL_API void kcv_edl_sahara_get_identity(intptr_t handle, char* buf, size_t bufSize);

/// OPPO VIP：扫描目录识别 VIP 包（digest + signature 同目录）
/// outJson 输出 {"programmer","digest","signature","candidates":[]}
KC_EDL_API int32_t kcv_edl_oplus_vip_discover(
    const char* directory, const char* storage, const char* preferredProgrammerPath,
    int32_t recursive, char* outJson, size_t outJsonSize);

/// OPPO VIP：Digest→Verify→Sign→SHA-256→Configure 五步握手（替代 ping+configure）
/// progressCb 收到 transferred=0..5 / total=5
KC_EDL_API int32_t kcv_edl_oplus_vip_init(
    intptr_t handle, const char* digestPath, const char* signaturePath,
    const char* storage, KcvLogCallback logCb, void* logUser,
    KcvProgressCallback progressCb, void* progressUser);

/// 系统版本读取：useSuper=1 读超分区动态元数据（build.prop 在 system_<slot>），
/// useSuper=0 直接读物理分区（system / system_a）。partitionStartSector 为分区
/// 在 LUN 内的起始扇区，partitionBytes 为分区字节数。
/// 成功时 outJson 写入版本信息 JSON 字符串。
KC_EDL_API int32_t kcv_edl_system_version(
    intptr_t handle, uint32_t lun, uint64_t partitionStartSector, uint64_t partitionBytes,
    uint16_t sectorSize, int32_t useSuper,
    KcvLogCallback logCb, void* logUser,
    char* outJson, size_t outJsonSize);

/// rawprogram XML 分析（不触碰设备）：输出 JSON
/// {"entries":[{"label","filename","sizeBytes","lun","sectorCount","dynamicSuper","startResolved","imagePath"}],
///  "warnings":[...],"totalBytes":N,"splitSuper":bool,"dynamicSuperCount":N}
KC_EDL_API int32_t kcv_edl_flash_xml_analyze(
    const char* const* xmlPaths, size_t xmlCount, char* outJson, size_t outJsonSize);

/// rawprogram XML 一键刷写（需要已握手的 Firehose 会话：configure / VIP 初始化后）
/// storage = "ufs" / "emmc"；cancelCb 非空且返回 1 时中止（在条目边界与每个 64MB 切片之间生效）
/// 成功时 outSummary 写入 {"entries","totalBytes","patchesApplied","superEntries"}
KC_EDL_API int32_t kcv_edl_flash_xml(
    intptr_t handle, const char* const* xmlPaths, size_t xmlCount,
    int32_t allowProtected, const char* storage,
    KcvLogCallback logCb, void* logUser,
    KcvProgressCallback progressCb, void* progressUser,
    KcvCancelCallback cancelCb, void* cancelUser,
    char* outSummary, size_t outSummarySize);

/// Firehose 配置（storage = "ufs" / "emmc"）
KC_EDL_API int32_t kcv_edl_firehose_configure(
    intptr_t handle, const char* storage, KcvLogCallback logCb, void* logUser);

/// 读 LUN 的存储信息（失败返回 0，成功返回 1；outBytes 为存储字节数）
KC_EDL_API int32_t kcv_edl_firehose_get_storage_info(
    intptr_t handle, uint32_t lun,
    uint64_t* outBytes, KcvLogCallback logCb, void* logUser);

/// 读整块 GPT（LBA 0..33，512 × 34 = 17408 字节）
KC_EDL_API int32_t kcv_edl_firehose_read_gpt(
    intptr_t handle, uint32_t lun, uint8_t* out, size_t outSize,
    KcvLogCallback logCb, void* logUser);

/// 读完整分区字节缓冲（backup / restore / dump）；outData 出参由调用方持有，用 kcv_edl_free 释放
KC_EDL_API int32_t kcv_edl_firehose_read_partition(
    intptr_t handle, uint64_t startSector, uint64_t sectors, uint32_t lun,
    uint16_t sectorSize,
    KcvLogCallback logCb, void* logUser,
    KcvProgressCallback progressCb, void* progressUser,
    uint8_t** outData, size_t* outSize);

/// 擦除整块分区
KC_EDL_API int32_t kcv_edl_firehose_erase(
    intptr_t handle, uint64_t startSector, uint64_t sectors, uint32_t lun,
    uint16_t sectorSize, KcvLogCallback logCb, void* logUser);

/// 写入分区（outData 数据由调用方预先准备好；按 sector 推进推Progress回调）
KC_EDL_API int32_t kcv_edl_firehose_program(
    intptr_t handle, uint64_t startSector, uint64_t sectors, uint32_t lun,
    uint16_t sectorSize, const uint8_t* data, size_t size,
    KcvLogCallback logCb, void* logUser,
    KcvProgressCallback progressCb, void* progressUser);

/// 重启设备（toEdl=1 回 EDL；0 回系统）
KC_EDL_API int32_t kcv_edl_firehose_reboot(
    intptr_t handle, int32_t toEdl, KcvLogCallback logCb, void* logUser);

/// 释放 kcv_edl_firehose_read_partition 返回的数据缓冲
KC_EDL_API void kcv_edl_free(void* ptr);

/// 关闭句柄
KC_EDL_API void kcv_edl_close(intptr_t handle);

/// GPT 解析（输入扇区数据原文，输出分区数组）
#define KC_EDL_GPT_ENTRY_SIZE 280
#define KC_EDL_NAME_FIELD 128
#define KC_EDL_GUID_FIELD 64

KC_EDL_API int32_t kcv_edl_gpt_parse(
    const uint8_t* data, size_t size, uint32_t sectorSize, uint32_t lun,
    void* partitionsOut, size_t maxPartitions, size_t* count);

#ifdef __cplusplus
}
#endif
