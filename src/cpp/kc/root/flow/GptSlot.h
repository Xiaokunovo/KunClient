#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::GptSlot —— A/B 槽位判定与 GPT 切槽（三代共用）
//
//  移植自 Y700Remote cold v3.2.3（.NET）B\BP.cs（`BP`）与 A\B.cs 的 GPT 解析：
//    · 活动槽判定（SPEC-FLOWS §2.5.1）：
//        boot_a/boot_b 属性 bit50(0x0004000000000000) **互斥**；
//        bit55(0x0080000000000000) = 不可启动；
//        全 LUN（LUN 1/2 除外）的 `_a`/`_b` 槽位标记必须与 boot 一致。
//    · 切槽（SPEC-FLOWS §2.5.2）：
//        读 6 个 LUN 主/备 GPT 各 24 KiB → 校验布局 → 生成新主/备 GPT
//        （交换 `_a`/`_b` 分区类型 GUID、写活动标记位、boot_a 特例 0x3F/0x02、
//          重算分区项 CRC 与 header CRC）→ 写主/备 → 回读逐字节校验
//        → setActiveSlot(1/2) → 再复核。
//
//  与 EDL 的接口全部走 kc::root::RootEdlSession（本项目原生 Firehose 会话），
//  不生成 fh_loader 的 program XML —— 原工具的 `slot_*_request_<lun>.bin` /
//  `slot_*_verify_<lun>.bin` 产物仍照原样落盘（审计/排障用）。
//
//  ── 四代（TB322FC）复用说明 ────────────────────────────────────────────────
//  四代动态 Root 与五代/无极的槽位算法完全相同，按下面顺序调用即可：
//
//      kc::root::GptSlot slot(*ctx.session, ctx.stageDir, log);
//      if (!slot.readSnapshot(&error)) return false;        // 读 6 LUN GPT
//      // 之后用自己的布局锚点/必需分区校验 snapshot().partitions
//      if (!slot.determineCurrent(&error)) return false;     // CurrentSlot
//      // （可选）slot.setExpectedCurrentSlot(adbSlot);      // 与 ADB 槽位交叉校验
//      slot.setBeforeWrite([&] { result->writesStarted = true; });
//      if (!slot.prepareSwitch(targetSlot, &error)) return false;   // 只读准备
//      ... 读/生成待写镜像 ...
//      if (!slot.executeSwitch(&error)) return false;       // 写主/备 GPT + setActiveSlot
//
//  · `readSnapshot()` 只读、会在 Stage 内写 `root_gpt_<lun>.bin`；
//  · `prepareSwitch()` 在 Current == Target 时直接返回 true（不做任何写）；
//  · `executeSwitch()` 在 Current == Target 时只做「GPT 逐字节复核 + setActiveSlot」；
//  · 所有失败都写中文 error（文案照原工具，见 SPEC-FLOWS §2.5）。
// ─────────────────────────────────────────────────────────────────────────────

#include "core/Types.h"
#include "kc/root/RootTypes.h"

#include <QByteArray>
#include <QString>
#include <QStringList>
#include <QVector>

#include <functional>

namespace kc::root {

class RootEdlSession;

// ── GPT / 槽位常量（全部按 4096 字节扇区换算，与原工具一致）────────────────
inline constexpr quint64 kGptSectorBytes = 4096;
inline constexpr quint32 kGptLunCount = 6;          ///< LUN 0..5
inline constexpr quint32 kGptSectorsPerLun = 6;     ///< 每 LUN 读 6 扇区（MBR+头+128×128 项）
inline constexpr qint64 kGptImageBytes = static_cast<qint64>(kGptSectorsPerLun) * 4096;
inline constexpr quint32 kSlotPrimaryStart = 1;     ///< 主 GPT 区起点（header 1 扇区 + entries 4 扇区）
inline constexpr quint32 kSlotGptRegionSectors = 5; ///< 主/备 GPT 区各 5 扇区
/// 分区项属性 bit50：活动槽标记（little-endian u64，位于分区项偏移 +48）。
inline constexpr quint64 kSlotActiveAttribute = 0x0004000000000000ULL;
/// 分区项属性 bit55：不可启动标记。
inline constexpr quint64 kSlotUnbootableAttribute = 0x0080000000000000ULL;
/// 槽位属性是按**字节**改写的（分区项 +54），不是整个 u64。
inline constexpr qsizetype kSlotAttributeByteOffset = 54;

/// 一个 LUN 的 GPT 原始镜像（24576 字节）与解析出的头信息。
struct GptLunImage {
    quint32 lun = 0;
    QByteArray raw;        ///< [0,4096) MBR；[4096,8192) GPT 头；[8192,24576) 分区项
    quint64 lastLba = 0;   ///< 主 GPT 头 alternate_lba（最后 LBA）
    quint64 firstUsable = 0;
    quint64 lastUsable = 0;
    quint32 numEntries = 0;
    quint32 entrySize = 0;
};

/// 全盘 GPT 快照：解析后的分区表 + 每 LUN 原始镜像。
struct GptSnapshot {
    QVector<swt::edl::PartitionInfo> partitions;
    QVector<GptLunImage> luns;

    [[nodiscard]] bool isEmpty() const { return luns.isEmpty(); }
    [[nodiscard]] const GptLunImage* lunImage(quint32 lun) const;
    /// 按名字精确查找（区分 _a/_b）。
    [[nodiscard]] const swt::edl::PartitionInfo* find(const QString& name) const;
};

class GptSlot {
public:
    using LogFn = std::function<void(const QString&)>;
    using BeforeWriteFn = std::function<void()>;

    GptSlot(RootEdlSession& session, QString stageDir, LogFn log = {});

    // ── 读取与校验（只读）──────────────────────────────────────────────────
    /// 读 LUN 0..5 的扇区 0..5（每 LUN 24 KiB），严格校验 GPT（签名/字段/CRC/
    /// 范围/重名），解析成分区表，并在 Stage 写 `root_gpt_<lun>.bin`。
    bool readSnapshot(QString* error);
    [[nodiscard]] const GptSnapshot& snapshot() const { return m_snapshot; }

    /// 纯函数：解析一个 LUN 的 24 KiB GPT 镜像（含原工具的全部结构/CRC 校验）。
    /// lunImage 可为空。失败文案照原工具：
    ///   "LUN <n> GPT 签名无效。" / "GPT 格式不受支持，停止刷写。" /
    ///   "GPT CRC 校验失败。" / "LUN <n> GPT 分区范围无效：<name> [start, last]。" /
    ///   "GPT 出现重复分区名。"
    static bool parseLunImage(const QByteArray& raw, quint32 lun,
                              QVector<swt::edl::PartitionInfo>* partitions,
                              GptLunImage* lunImage, QString* error);

    /// 纯函数：活动槽判定（SPEC-FLOWS §2.5.1）。成功时 current = "a"/"b"。
    static bool activeSlot(const QVector<swt::edl::PartitionInfo>& partitions,
                           QString* current, QString* error);

    /// 纯函数：两套 GPT 原始镜像逐字节比对（不一致时写 mismatchMessage）。
    static bool imagesEqual(const QVector<GptLunImage>& a, const QVector<GptLunImage>& b,
                            const QString& mismatchMessage, QString* error);

    /// 读回 6 LUN GPT 并写 `<artifactPrefix>_<lun>.bin`，再与 readSnapshot() 的
    /// 初始快照逐字节比较；不一致 → mismatchMessage。
    bool verifyUnchanged(const QString& artifactPrefix, const QString& mismatchMessage,
                         QString* error);

    /// 活动槽判定 + 日志（"GPT 活动槽：<A|B>；写入前将核对目标槽位。"）。
    bool determineCurrent(QString* error);
    [[nodiscard]] QString currentSlot() const { return m_current; }
    /// 可选的 ADB 槽位事实（ro.boot.slot_suffix 的字母）：设置后 determineCurrent()
    /// 会交叉校验，不一致时按 mismatchMessage 失败。
    void setExpectedCurrentSlot(const QString& adbSlot, QString mismatchMessage);

    // ── 切槽 ───────────────────────────────────────────────────────────────
    /// 准备切槽（只读）：Current == Target 时直接返回 true。
    /// 会读全部备份 GPT、校验主/备一致、生成新主/备 GPT 并写
    /// `slot_primary_request_<lun>.bin` / `slot_backup_request_<lun>.bin`。
    bool prepareSwitch(const QString& targetSlot, QString* error);
    /// 执行切槽：复核 → beforeWrite() → 写主/备 GPT → 回读逐字节校验
    /// → setActiveSlot(1|2)。Current == Target 时只做复核 + setActiveSlot。
    bool executeSwitch(QString* error);

    void setBeforeWrite(BeforeWriteFn fn) { m_beforeWrite = std::move(fn); }
    [[nodiscard]] bool switchPrepared() const { return m_prepared; }
    [[nodiscard]] QString targetSlot() const { return m_target; }

    // ── 工具函数 ───────────────────────────────────────────────────────────
    /// 反射版 CRC32（多项式 0xEDB88320，与 zlib / 原工具 A.b.A 一致）。
    static quint32 crc32(const char* data, qsizetype length);
    /// `--setactivepartition` 的取值：a → 1，b → 2。
    static int activePartitionNumber(const QString& slot);

private:
    struct Disk {
        quint32 lun = 0;
        quint64 lastLba = 0;
        QByteArray primary;      ///< 主 GPT 区（20480：头 4096 + 分区项 16384）
        QByteArray backup;       ///< 备 GPT 区（20480：分区项 16384 + 头 4096）
        QByteArray nextPrimary;
        QByteArray nextBackup;
    };

    bool readLuns(QVector<GptLunImage>* out, QString* error);
    bool validateBackup(const Disk& disk, QString* error);
    bool buildNextGpt(Disk* disk, QString* error);

    RootEdlSession& m_session;
    QString m_stageDir;
    LogFn m_log;
    BeforeWriteFn m_beforeWrite;
    GptSnapshot m_snapshot;
    QString m_current;
    QString m_target;
    QString m_expectedCurrent;
    QString m_expectedMismatch;
    QVector<Disk> m_disks;
    bool m_prepared = false;
};

/// 把 3 代共用的槽位选择（Bp）语义做成纯函数，任何 flow 都可以调用：
///   Targets(SlotTarget)                → ["a"] / ["b"] / ["a","b"]
///
/// ⚠️ 参数名不要用 `slots`：Qt 的 `slots` 宏会把它吞成空 token。
///   TargetSlot(SlotTarget, currentSlot) → "ab" 时返回当前槽，否则返回所选槽
///   NeedsOtherSlot(SlotTarget, current) → 是否需要另一槽（决定 A/B 同系统校验）
QStringList slotTargets(SlotTarget slotTarget);
QString targetSlotForCurrent(SlotTarget slotTarget, const QString& currentSlot);
bool slotNeedsOtherSide(SlotTarget slotTarget, const QString& currentSlot);
/// Bp.ToString()："A 槽" / "B 槽" / "双槽 A + B"。
QString writtenSlotsText(SlotTarget slotTarget);
/// 槽位字母的显示形式（"a" → "A"）。
QString slotUpper(const QString& slot);

} // namespace kc::root
