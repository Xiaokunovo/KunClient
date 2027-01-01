#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::FourthKernel —— 四代 TB322FC 的内核与 init_boot 内容处理
//
//  移植自 Y700Remote cold v3.2.3（.NET）B\BJ.cs:100-166 与 B\BH.cs：
//    · boot 内核 = boot 镜像 4096 偏移处 kernel_size 字节；
//    · 内核 SHA256 == StockKernelHash（55d1056d…）→ 原版内核，boot 不需要重建；
//    · 不等 → 必须含 KP1158 标记 → `kptools -u` 反向还原 → 若还原结果仍不等于
//      原版，用 dynamic_restore.json 的 44 条字节补丁精确回补；
//    · APatch：在还原后的原版内核上 `kptools -p -i kernel -k kpimg -o patched`，
//      校验 KP1158 认证字段（+8..+11 == 00 03 0D 00，+232..+327 全 0）；
//    · init_boot：LKM 走 kc::root::LkmPatcher（注入 init.real + ksuinit + kernelsu.ko）；
//      APatch / 非 LKM 只做「还原历史 LKM 补丁」，不注入。
//
//  🔴 kptools.exe 依赖同目录的 msys-2.0.dll / msys-z.dll，因此必须以
//     dynamic-root 目录为工作目录启动（SPEC-SUPPORT §5 的已知坑）。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/root/RootTypes.h"

#include <QByteArray>
#include <QString>

#include <functional>

namespace kc::root {

class Y700Resources;

struct FourthKernelOutput {
    QByteArray kernel;         ///< 最终写入 boot 的内核字节
    bool bootChanged = false;  ///< 原工具 flag3：boot 必须重建（原内核非原版或 APatch）
    bool apatchPatched = false;
};

/// 四代内核处理（BJ.cs 第 12–15 步）。失败写中文 error（文案照原工具）。
bool prepareFourthKernel(const QByteArray& bootImage, const RootManagerProfile& profile,
                         Y700Resources& resources, const QString& stageDir,
                         const std::function<void(const QString&)>& log,
                         FourthKernelOutput* out, QString* error);

/// 四代 init_boot 的「header + 压缩 ramdisk」内容（未做 4096 对齐、无 AVB footer）。
/// LKM：LkmPatcher 注入并复验；APatch / 其它：仅还原历史 LKM 补丁（或保持原样）。
bool buildFourthInitBootContent(const QByteArray& originalInitBoot,
                                const RootManagerProfile& profile,
                                const std::function<void(const QString&)>& log,
                                QByteArray* rawContent, QString* error);

} // namespace kc::root
