#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::Y700DeviceCheck —— 机型 / GPT 布局 / 资源结构校验（三代共用）
//
//  移植自 Y700Remote cold v3.2.3（.NET）：
//    · B\BL.cs  A(IEnumerable<A.B>)      五代必需分区 + 容量 + 范围约束
//    · B\BM.cs  A(IEnumerable<A.B>)      无极必需分区 + ABL/efisp 容量
//    · B\BL.cs  A() / B\BM.cs A()        五代/无极 efisp.efi 与 abl.img 结构校验
//    · B\BL.cs  A(BT) / B\BM.cs A(BT)    机型/内核/页大小/架构身份校验（文案）
//    · SPEC-FLOWS §3.3 第 7 步 / §4.3 第 7 步 / §6.2 / §6.3.3 / §5.4.2 / §5.4.3
//
//  这些函数都是**纯逻辑**（不碰 EDL 会话、不碰网络），可以直接单测。
//  四代（TB322FC）复用说明：四代的布局锚点校验与 A/B 同系统校验口径不同
//  （`.358` 112 分区锚点 + vbmeta_system_a/b），但 `verifySameSystem()` 的
//  「两组镜像 SHA256 相等」模式与 `crossModelMessage()` 的文案可直接复用；
//  四代自己的必需分区集合请在自己的 flow 里定义。
// ─────────────────────────────────────────────────────────────────────────────

#include "core/Types.h"
#include "kc/root/flow/GptSlot.h"
#include "kc/root/RootTypes.h"

#include <QByteArray>
#include <QHash>
#include <QString>
#include <QStringList>

namespace kc::root {

class Y700DeviceCheck {
public:
    // ── 必需分区集合 ───────────────────────────────────────────────────────
    /// 五代：boot_a/boot_b/init_boot_a/init_boot_b/vbmeta_a/vbmeta_b/
    ///       vbmeta_system_a/vbmeta_system_b/misc/efisp（10 个，各恰好 1 个）。
    static QStringList gen5RequiredPartitions();
    /// 无极：五代 10 个 + abl_a/abl_b（12 个，各恰好 1 个）。
    static QStringList wujiRequiredPartitions();

    // ── GPT 布局校验 ───────────────────────────────────────────────────────
    /// 五代：范围（lastUsable）、跨 LUN 重名、必需分区、每 LUN 重叠、efisp 容量、
    /// misc 必须在 LUN 0。失败文案照原工具。
    static bool validateGen5(const GptSnapshot& gpt, QString* error);
    /// 无极：同上 + abl_a/abl_b 必须恰好 1 MiB + efisp >= 200704。
    static bool validateWuji(const GptSnapshot& gpt, QString* error);
    /// 按机型分派（四代不走这里）。
    static bool validate(const GptSnapshot& gpt, Y700Model model, QString* error);

    /// 按机型做「布局 + 跨机型」校验：
    /// 布局通过 → true；GPT 明显属于另一代 → 返回该代的"实际机型未确认"文案；
    /// 否则返回具体布局错误。
    static bool requireModel(Y700Model requested, const GptSnapshot& gpt, QString* error);

    /// 从 GPT 特征粗判机型（未知返回 Unknown）。仅用于交叉机型提示，
    /// **不参与**刷写授权判定。
    static Y700Model detectFromGpt(const QVector<swt::edl::PartitionInfo>& partitions);

    /// 机型不匹配/跨机型立即停止的文案（SPEC-FLOWS §6.2）。
    static QString crossModelMessage(Y700Model requested);

    // ── A/B 同系统校验（SPEC-FLOWS §6.3.3）──────────────────────────────────
    /// imageSha256 里必须含对应机型要比较的分区小写 SHA256，且各组相等：
    ///   · 五代/无极：boot_a/boot_b 与 vbmeta_system_a/vbmeta_system_b（两组都要相等）；
    ///   · 四代：只比 vbmeta_system_a/vbmeta_system_b。
    /// 不一致时按机型文案失败。（用 SHA 表而不是镜像字节：boot 分区可达 100 MiB。）
    static bool verifySameSystem(const QHash<QString, QString>& imageSha256, Y700Model model,
                                 QString* error);

    // ── 资源结构校验（SPEC-FLOWS §5.4.2 / §5.4.3）──────────────────────────
    /// 五代 efisp.efi：819200 B + PE/ARM64/PE32+/EFI Application。
    /// 无极 efisp.efi：200704 B + PE/ARM64/EFI Application（不要求 PE32+）。
    /// 长度/结构不符 → "五代 EFI 文件长度、架构或校验不符。" /
    ///                  "无极 EFI 格式或固定校验值不符。"
    static bool validateEfispEfi(const QByteArray& efi, Y700Model model, QString* error);
    /// 无极 abl.img：1 MiB + ELF32/小端/EM_ARM(40)。
    static bool validateWujiAblImage(const QByteArray& abl, QString* error);

    // ── ADB 身份校验（SPEC-FLOWS §6.2）──────────────────────────────────────
    /// 由 RootWorker / UI 采集 `BT.a` 后传入；流程内不做 ADB 采集。
    struct AdbIdentityFacts {
        bool valid = false;            ///< facts/Identity 是否采集成功
        bool bootCompleted = false;    ///< sys.boot_completed == 1
        QString bootMode;              ///< ro.bootmode
        QString reported;              ///< Identity.Reported（型号）
        QString kernelRelease;         ///< adb shell uname -r
        QString pageSize;              ///< getconf PAGE_SIZE（coldtool.kernel.page_size）
        QString cpuAbi;                ///< ro.product.cpu.abi（可空）
        QStringList modelPropertyValues; ///< SKU / vendor.model / odm.model 等型号类属性值
    };
    static bool checkAdbIdentity(Y700Model model, const AdbIdentityFacts& facts, QString* error);

    // ── 小工具 ─────────────────────────────────────────────────────────────
    /// 分区字节数 = Count * 4096。
    static quint64 partitionBytes(const swt::edl::PartitionInfo& partition);
    /// 按名字找唯一分区（0 个或多个返回 nullptr）。纯函数。
    static const swt::edl::PartitionInfo* uniquePartition(
        const QVector<swt::edl::PartitionInfo>& partitions, const QString& name);

private:
    static bool validateCommon(const GptSnapshot& gpt, const QStringList& required,
                               Y700Model model, QString* error);
};

} // namespace kc::root
