#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::LkmPatcher —— KernelSU / SukiSU 的 LKM 免解修补
//
//  移植自 Y700Remote（cold v3.2.3，.NET）B\BH.cs 的 A(byte[],aW,string,...) 系列。
//
//  原理：init_boot 的 ramdisk 里是 CPIO，`init` 是第一阶段 init（AArch64 ELF）。
//  LKM 模式把原 `init` 改名为 `init.real`，放进配套的 `ksuinit` / `sukiinit`
//  （会先加载内核模块再把控制权交回原 init），并把 `kernelsu.ko` 放进 ramdisk 根。
//  全程不改 kernel / boot，也不要求原厂的 AVB 签名（五代/无极的 efisp 引导会
//  跳过校验；四代由 AVB 重签负责）。
//
//  🔴 安全约束（与原工具一致，任何一条不满足即停止）：
//    · init_boot 必须是 header v4 且 kernel_size == 0（isInitBoot）；
//    · 原 init（或已修补的 init.real）必须是 AArch64 ELF（e_machine == 183）；
//    · 修补后 image 长度必须与原始一致；重新解析后 init.real / init / kernelsu.ko
//      的 SHA256 必须与输入文件一致，其余 CPIO 条目（名/数据/13 字段）必须未变；
//    · 已有未知 init 修补 / 未知 kernelsu.ko 时拒绝叠加修改。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QString>
#include <QStringList>

namespace kc::root {

/// 一次 LKM 修补的产物。
struct LkmPatchOutput {
    /// 新压缩 ramdisk（gzip 或 LZ4 legacy，跟随原镜像格式）。
    QByteArray patchedRamdiskCompressed;
    /// 「4096 字节 header + 新压缩 ramdisk」的原始拼接（未补零、无 AVB footer）。
    QByteArray rawImage;
    /// 原 init 字节（将作为 init.real）。
    QByteArray originalInit;
    /// ksuinit / sukiinit 的字节。
    QByteArray loaderInit;
    /// kernelsu.ko 的字节。
    QByteArray module;
};

class LkmPatcher {
public:
    /// 五代/无极：把 init_boot 修补成「未签名、与原始等长」的完整镜像。
    /// （对应 BH.cs 6 参 A()；内部走 patchInitBoot + assembleUnsignedInitBoot + verify。）
    /// · 容量口径：压缩 ramdisk <= 原长-8192，且 rawImage <= 原长-8192（见 BootImage.h）；
    /// · 已有补丁：只接受随包 ksuinit/sukiinit + 五代/无极配套两份 ko（可换管理器重打）；
    /// · 错误文案：C# 里带「五代」/「无极」前缀的三条，这里没有机型参数，故只保留无前缀文案。
    static bool patchUnsignedInitBoot(const QByteArray& originalInitBoot,
                                      const QString& initLoaderPath, const QString& modulePath,
                                      QByteArray* outImage, QString* error);

    /// 通用：修补 ramdisk 并输出 rawImage（四代 Avatar 组装前使用）。
    /// 产物 = 原 header（仅重写 ramdisk_size）+ 新压缩 ramdisk；**不带** AVB footer/签名，
    /// 四代由调用方再走 assembleAvbImage（vbmeta 由 avb 层重签）。
    static bool patchInitBoot(const QByteArray& originalInitBoot,
                              const QString& initLoaderPath, const QString& modulePath,
                              LkmPatchOutput* out, QString* error);

    /// 校验：对修补后的完整镜像（五代/无极）重新解析并逐项核对 ——
    /// init.real == 原 init、init == loaderInit、kernelsu.ko == module、
    /// 其余条目未变。返回 false 写 error。
    static bool verifyUnsignedInitBoot(const QByteArray& patchedImage,
                                       const QByteArray& originalInitBoot,
                                       const QString& initLoaderPath,
                                       const QString& modulePath, QString* error);

    /// 是否已被本工具的 LKM 修补过（BH.cs d()）。
    /// 已修补返回 true；发现「有 init.real 但内容不认识」写 error 并返回 false。
    /// loader 识别用随包 dynamic-root/{ksuinit,sukiinit} 的固定 SHA256（见 .cpp 常量，
    /// 资源换版必须同步）；ko 只认 knownModulePaths 里的文件。
    static bool isAlreadyPatched(const QByteArray& initBoot,
                                 const QStringList& knownModulePaths, QString* error);

    /// 从 cpio 中取 ramdisk 条目名的清单（调试/日志用）。
    static QStringList entryNames(const QByteArray& initBoot, QString* error);
};

} // namespace kc::root
