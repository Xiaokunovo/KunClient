#include "kc/root/img/RamdiskCpio.h"

#include <QHash>
#include <QStringList>

#include <cstring>

// ─────────────────────────────────────────────────────────────────────────────
//  BH.cs 的 C()（解析 newc cpio）与 A(List)（重建）移植。
//
//  与 magiskboot/Bluebox 的差别：**13 个字段原样保留**，只在序列化时重写
//  filesize / namesize —— 原厂 ramdisk 的 ino/mode/uid/mtime 必须原封不动。
// ─────────────────────────────────────────────────────────────────────────────

namespace kc::root {

namespace {

constexpr int kHeaderSize = 110;  ///< "070701" + 13 × 8 位十六进制
constexpr int kFieldCount = 13;
constexpr int kMaxNameSize = 4096; ///< BH.cs：namesize > 4096 视为无效

void fail(QString* error, const QString& text)
{
    if (error) *error = text;
}

bool isHexDigit(char ch)
{
    return (ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f') || (ch >= 'A' && ch <= 'F');
}

int hexValue(char ch)
{
    if (ch >= '0' && ch <= '9') return ch - '0';
    if (ch >= 'a' && ch <= 'f') return ch - 'a' + 10;
    return ch - 'A' + 10;
}

/// 解析 8 位十六进制字段（Convert.ToInt32(..., 16) 同口径，但按 u32 位型保留）。
bool parseHex8(const char* text, quint32* value)
{
    quint32 result = 0;
    for (int i = 0; i < 8; ++i) {
        if (!isHexDigit(text[i])) return false;
        result = (result << 4) | static_cast<quint32>(hexValue(text[i]));
    }
    *value = result;
    return true;
}

qint64 align4(qint64 value)
{
    return (value + 3) & ~static_cast<qint64>(3);
}

} // namespace

bool parseNewcCpio(const QByteArray& cpio, QVector<CpioEntry>* out, QString* error)
{
    if (error) error->clear();
    if (out) out->clear();
    if (!out) {
        fail(error, QStringLiteral("CPIO 输出参数为空"));
        return false;
    }

    const qint64 size = cpio.size();
    QVector<CpioEntry> entries;
    QHash<QString, qint32> seenModes;

    qint64 pos = 0;
    while (pos < size) {
        // 条目之间的零填充（真实影像的 TAIL 与对齐填充都靠这里跳过）。
        while (pos < size && cpio.at(static_cast<int>(pos)) == '\0') ++pos;
        if (pos >= size) break;

        if (size - pos < kHeaderSize
            || std::memcmp(cpio.constData() + pos, "070701", 6) != 0) {
            fail(error, QStringLiteral("CPIO 格式不支持"));
            return false;
        }

        QVector<qint32> fields(kFieldCount, 0);
        for (int i = 0; i < kFieldCount; ++i) {
            quint32 value = 0;
            if (!parseHex8(cpio.constData() + pos + 6 + i * 8, &value)) {
                fail(error, QStringLiteral("CPIO 条目无效"));
                return false;
            }
            // 按位型保留 u32（C# 侧是 int）。重建时按 8 位十六进制写回，负值等价于补码。
            fields[i] = static_cast<qint32>(value);
        }

        const qint32 fileSize = fields[6];
        const qint32 nameSize = fields[11];
        if (fileSize < 0 || nameSize <= 0 || nameSize > kMaxNameSize
            || static_cast<qint64>(nameSize) > size - pos - kHeaderSize) {
            fail(error, QStringLiteral("CPIO 条目无效"));
            return false;
        }

        const char* namePtr = cpio.constData() + pos + kHeaderSize;
        if (namePtr[nameSize - 1] != '\0') {
            fail(error, QStringLiteral("CPIO 条目无效"));
            return false;
        }
        const QString name = QString::fromUtf8(namePtr, static_cast<int>(nameSize) - 1);

        bool badPath = name.startsWith(QLatin1Char('/'));
        if (!badPath) badPath = name.split(QLatin1Char('/')).contains(QStringLiteral(".."));
        if (badPath) {
            fail(error, QStringLiteral("CPIO 路径或重复条目无效"));
            return false;
        }

        // 重复名字只允许「两边都是目录且 filesize == 0」（BH.cs 的目录规则）。
        const auto seen = seenModes.constFind(name);
        if (seen != seenModes.constEnd()) {
            const bool bothDirectories = (seen.value() & 0xF000) == 0x4000
                && (fields[1] & 0xF000) == 0x4000;
            if (!bothDirectories || fileSize != 0) {
                fail(error, QStringLiteral("CPIO 路径或重复条目无效"));
                return false;
            }
        }
        seenModes.insert(name, fields[1]);

        const qint64 dataStart = align4(pos + kHeaderSize + static_cast<qint64>(nameSize));
        if (dataStart > size || static_cast<qint64>(fileSize) > size - dataStart) {
            fail(error, QStringLiteral("CPIO 条目无效"));
            return false;
        }

        CpioEntry entry;
        entry.fields = fields;
        entry.name = name;
        entry.data = cpio.mid(static_cast<int>(dataStart), fileSize);
        entries.append(entry);

        pos = align4(dataStart + static_cast<qint64>(fileSize));
    }

    if (entries.isEmpty() || !entries.constLast().isTrailer()) {
        fail(error, QStringLiteral("CPIO 缺少结束条目"));
        return false;
    }
    *out = entries;
    return true;
}

QByteArray buildNewcCpio(const QVector<CpioEntry>& entries)
{
    QByteArray out;
    for (const CpioEntry& entry : entries) {
        QVector<qint32> fields = entry.fields;
        if (fields.size() < kFieldCount) fields.resize(kFieldCount);
        const QByteArray nameBytes = entry.name.toUtf8();
        fields[6] = static_cast<qint32>(entry.data.size());
        fields[11] = static_cast<qint32>(nameBytes.size() + 1);

        QByteArray header;
        header.reserve(kHeaderSize);
        header.append("070701", 6);
        for (int i = 0; i < kFieldCount; ++i) {
            const QByteArray hex =
                QByteArray::number(static_cast<quint32>(fields.at(i)), 16);
            header.append(QByteArray(8 - static_cast<int>(hex.size()), '0'));
            header.append(hex);
        }
        out.append(header);
        out.append(nameBytes);
        out.append('\0');
        while (out.size() % 4 != 0) out.append('\0');
        out.append(entry.data);
        while (out.size() % 4 != 0) out.append('\0');
    }
    while (out.size() % 512 != 0) out.append('\0');
    return out;
}

} // namespace kc::root
