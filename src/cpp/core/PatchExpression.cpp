#include "core/PatchExpression.h"

#include <QRegularExpression>
#include <QStringList>

#include <array>
#include <limits>

namespace swt::edl {

PatchValuePlan planPatchValue(const QString& raw)
{
    PatchValuePlan plan;
    const QString text = raw.trimmed();
    plan.start = text;
    plan.kind = PatchValueKind::Scalar;

    // 剥 CRC32( … )，大小写不敏感。
    static const QString kHead = QStringLiteral("CRC32(");
    if (text.size() <= kHead.size() || !text.endsWith(QLatin1Char(')'))) return plan;
    if (text.left(kHead.size()).compare(kHead, Qt::CaseInsensitive) != 0) return plan;
    const QString inner = text.mid(kHead.size(), text.size() - kHead.size() - 1);

    const QStringList parts = inner.split(QLatin1Char(','));
    if (parts.size() != 2) return plan;
    const QString start = parts.at(0).trimmed();
    const QString size = parts.at(1).trimmed();
    if (start.isEmpty()) return plan;

    // 长度必须是正整数；语法坏掉就当标量，由调用方 fail-closed（绝不当作 CRC=0）。
    bool ok = false;
    QString sizeText = size;
    while (sizeText.endsWith(QLatin1Char('.'))) sizeText.chop(1);
    sizeText = sizeText.trimmed();
    const quint64 numBytes = sizeText.startsWith(QLatin1String("0x"), Qt::CaseInsensitive)
        ? sizeText.mid(2).toULongLong(&ok, 16)
        : sizeText.toULongLong(&ok, 10);
    if (!ok || numBytes == 0) return plan;

    plan.kind = PatchValueKind::Crc32;
    plan.start = start;
    plan.numBytes = numBytes;
    return plan;
}

bool resolvePatchExpression(QString expression, quint64 diskSectors, QString* resolved)
{
    static const QRegularExpression token(QStringLiteral(
        "NUM_DISK_SECTORS(?:\\s*([+-])\\s*([0-9]+)\\.?)?"),
        QRegularExpression::CaseInsensitiveOption);
    QRegularExpressionMatch match = token.match(expression);
    while (match.hasMatch()) {
        quint64 value = diskSectors;
        if (value == 0) return false;
        if (!match.captured(1).isEmpty()) {
            bool ok = false;
            const quint64 operand = match.captured(2).toULongLong(&ok);
            if (!ok) return false;
            if (match.captured(1) == QStringLiteral("-")) {
                if (operand > value) return false;
                value -= operand;
            } else {
                if (operand > std::numeric_limits<quint64>::max() - value) return false;
                value += operand;
            }
        }
        expression.replace(match.capturedStart(), match.capturedLength(),
                           QString::number(value));
        match = token.match(expression);
    }
    *resolved = expression.trimmed();
    if (resolved->contains(QStringLiteral("NUM_DISK_SECTORS"), Qt::CaseInsensitive)) {
        return false;
    }
    // Trace32 的尾点写法（`0x10-10.=6.`）也会出现在纯数字上：`start_sector="5."`
    // 与 `"5"` 等价。以前不剥尾点，这类条目会被判成「表达式解析失败」。
    // 与 Rust 版 `resolve_patch_expression` 对齐。
    while (resolved->endsWith(QLatin1Char('.'))) resolved->chop(1);
    *resolved = resolved->trimmed();
    // 🔴 2026-11-14 审计：这里以前只保证「NUM_DISK_SECTORS 被换掉」，其余文本
    //    原样返回，而调用方会把它**直接拼进 Firehose 的 XML 属性**
    //    （<patch ... start_sector="…" value="…" />）。于是一个写成
    //    `value="abc"` / `start_sector="5&quot; foo=&quot;bar"` 的 rawprogram/patch
    //    就能把任意文本带进命令报文，轻则设备解析失败、重则改掉别的属性。
    //    取值只可能是扇区号或补丁值，因此这里**fail-closed**：只放行纯十进制，
    //    以及 Qualcomm 工具常见的 0x 十六进制写法（转成十进制再交出去）。
    static const QRegularExpression decimalPattern(QStringLiteral("^[0-9]+$"));
    static const QRegularExpression hexPattern(QStringLiteral("^0[xX]([0-9a-fA-F]+)$"));
    if (decimalPattern.match(*resolved).hasMatch()) return true;
    const QRegularExpressionMatch hex = hexPattern.match(*resolved);
    if (hex.hasMatch()) {
        bool ok = false;
        const qulonglong parsed = hex.captured(1).toULongLong(&ok, 16);
        if (!ok) return false;
        *resolved = QString::number(parsed);
        return true;
    }
    return false;
}

std::optional<quint64> sectorsForBytes(quint64 numBytes, quint32 sectorSize)
{
    if (numBytes == 0 || sectorSize == 0) return std::nullopt;
    return (numBytes + sectorSize - 1) / sectorSize;
}

quint32 crc32Ieee(QByteArrayView data)
{
    static const std::array<quint32, 256> table = [] {
        std::array<quint32, 256> values{};
        for (quint32 i = 0; i < 256; ++i) {
            quint32 crc = i;
            for (int bit = 0; bit < 8; ++bit) {
                crc = (crc & 1) ? (0xEDB88320U ^ (crc >> 1)) : (crc >> 1);
            }
            values[i] = crc;
        }
        return values;
    }();
    quint32 crc = 0xFFFFFFFFU;
    for (const char ch : data) {
        crc = table[(crc ^ static_cast<uchar>(ch)) & 0xFFU] ^ (crc >> 8);
    }
    return crc ^ 0xFFFFFFFFU;
}

} // namespace swt::edl
