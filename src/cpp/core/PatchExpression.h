#pragma once

#include <QByteArrayView>
#include <QString>

#include <optional>

namespace swt::edl {

/// `<patch value="…">` 的表达式形态。
///
/// Qualcomm 的 patch XML 里 `value` 有四种写法：
///   1. 纯十进制 / `0x` 十六进制常量（`value="0"`）；
///   2. `NUM_DISK_SECTORS±N[.]`（需要该 LUN 的容量）；
///   3. `CRC32(start_sector, num_bytes)` —— **按设备当前内容回读计算**；
///   4. 其它（一律拒绝，不猜）。
///
/// 🔴 `CRC32(...)` 不能在主机端静态求值：它算的是**设备上此刻**那一段字节的
///    CRC-32。真实包的 patch0.xml 顺序是「先改 GPT 头字段 → 再算头 CRC →
///    先清零 CRC 字段 → 再算 92 字节头 CRC」，所以必须按 XML 顺序逐条应用、
///    每条 CRC32 前把设备内容读回来。
///
///    历史实现把 `CRC32(...)` 当未知表达式，`resolvePatchExpression` 返回 false，
///    调用方直接 `fail()` 判整次刷写失败 —— 真实 Lenovo TB-J607F 包每包 24 条
///    DISK patch 里有 6 条是 CRC32，于是刷机必然报错。
///
/// 参数语义（已用真实 `gpt_main0.bin` 反算验证）：
///   `CRC32(2,4096)` = 从**扇区 2** 起、长度 **4096 字节**的 CRC-32，
///   与 GPT 头里存的 `partition array CRC` 逐位一致。
enum class PatchValueKind {
    /// 常量或 `NUM_DISK_SECTORS±N`：按 LUN 容量求值后原样下发。
    Scalar,
    /// `CRC32(start, num_bytes)`：回读设备 `numBytes` 字节后计算。
    Crc32,
};

struct PatchValuePlan {
    PatchValueKind kind = PatchValueKind::Scalar;
    /// `Scalar` 时是完整表达式；`Crc32` 时只是起点表达式（可能含 NUM_DISK_SECTORS）。
    QString start;
    /// 仅 `Crc32` 有意义。
    quint64 numBytes = 0;
};

/// 解析 `value` 属性。只做**语法**判断，不做容量求值、不碰设备。
/// 未知形态退回 `Scalar`，由调用方的标量求值 fail-closed。
PatchValuePlan planPatchValue(const QString& raw);

/// 求值 patch 表达式（`start_sector` / `value` / CRC32 起点共用）。
///
/// `diskSectors == 0` 表示该 LUN 容量未知：此时含 `NUM_DISK_SECTORS` 的表达式
/// 返回 false（fail-closed，绝不把 0 当容量）。
///
/// 求值结果只放行纯十进制或 `0x` 十六进制 —— 这两类值会被**直接拼进 Firehose
/// 的 XML 属性**，放行任意文本等于让 XML 注入改掉别的属性（2026-11-14 审计）。
bool resolvePatchExpression(QString expression, quint64 diskSectors, QString* resolved);

/// 回读 `numBytes` 需要读多少个扇区（向上取整）。0 参数返回 `std::nullopt`。
std::optional<quint64> sectorsForBytes(quint64 numBytes, quint32 sectorSize);

/// CRC-32（IEEE 802.3，多项式 0xEDB88320）——与 GPT 头里的 CRC 同口径。
quint32 crc32Ieee(QByteArrayView data);

} // namespace swt::edl
