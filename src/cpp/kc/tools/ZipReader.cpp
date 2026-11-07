#include "kc/tools/ZipReader.h"

#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QSaveFile>
#include <QVector>

#include <zlib.h>

#include <array>

namespace kc::tools {
namespace {

// ── ZIP 是小端格式 ───────────────────────────────────────────────────────────
quint16 readU16(const QByteArray& bytes, qsizetype offset)
{
    return static_cast<quint16>(static_cast<quint8>(bytes.at(offset))
                                | (static_cast<quint16>(static_cast<quint8>(bytes.at(offset + 1))) << 8));
}

quint32 readU32(const QByteArray& bytes, qsizetype offset)
{
    return static_cast<quint32>(static_cast<quint8>(bytes.at(offset)))
           | (static_cast<quint32>(static_cast<quint8>(bytes.at(offset + 1))) << 8)
           | (static_cast<quint32>(static_cast<quint8>(bytes.at(offset + 2))) << 16)
           | (static_cast<quint32>(static_cast<quint8>(bytes.at(offset + 3))) << 24);
}

constexpr quint32 kLocalHeaderSignature = 0x04034b50;
constexpr quint32 kCentralDirSignature = 0x02014b50;
constexpr quint32 kEndOfCentralDirSignature = 0x06054b50;

constexpr quint16 kMethodStored = 0;
constexpr quint16 kMethodDeflate = 8;

constexpr qsizetype kLocalHeaderSize = 30;
constexpr qsizetype kCentralDirEntrySize = 46;
constexpr qsizetype kEndOfCentralDirSize = 22;

constexpr qint64 kMaxEntryBytes = 0xFFFFFFFFLL;   // 4 GiB：不写 ZIP64

void fail(QString* error, const QString& text)
{
    if (error) *error = text;
}

/// 从尾部找 EOCD（固定 22 字节 + 最长 65535 字节注释）。
qsizetype findEndOfCentralDirectory(const QByteArray& bytes)
{
    if (bytes.size() < kEndOfCentralDirSize) return -1;
    const qsizetype last = bytes.size() - kEndOfCentralDirSize;
    const qsizetype first = qMax<qsizetype>(0, last - 0xFFFF);
    for (qsizetype i = last; i >= first; --i) {
        if (readU32(bytes, i) == kEndOfCentralDirSignature) return i;
    }
    return -1;
}

} // namespace

bool ZipReader::isSafeName(const QString& name, QString* error)
{
    if (name.isEmpty()) {
        fail(error, QStringLiteral("zip 条目名为空"));
        return false;
    }
    // 控制字符：会破坏日志与文件系统语义。
    for (const QChar ch : name) {
        if (ch.unicode() < 0x20) {
            fail(error, QStringLiteral("zip 条目名含控制字符：%1").arg(name));
            return false;
        }
    }
    const QString normalized = QString(name).replace(QLatin1Char('\\'), QLatin1Char('/'));
    if (normalized.startsWith(QLatin1Char('/'))) {
        fail(error, QStringLiteral("zip 条目是绝对路径：%1").arg(name));
        return false;
    }
    if (normalized.size() >= 2 && normalized.at(1) == QLatin1Char(':')) {
        fail(error, QStringLiteral("zip 条目带盘符：%1").arg(name));
        return false;
    }
    const QStringList parts = normalized.split(QLatin1Char('/'));
    for (const QString& part : parts) {
        if (part == QStringLiteral("..")) {
            fail(error, QStringLiteral("zip 条目含 .. 越界：%1").arg(name));
            return false;
        }
    }
    return true;
}

bool ZipReader::open(const QByteArray& zipBytes, QString* error)
{
    m_bytes = zipBytes;
    m_entries.clear();

    if (m_bytes.size() < kEndOfCentralDirSize) {
        fail(error, QStringLiteral("不是有效的 zip：文件太小（%1 字节）").arg(m_bytes.size()));
        return false;
    }

    const qsizetype eocd = findEndOfCentralDirectory(m_bytes);
    if (eocd < 0) {
        fail(error, QStringLiteral("不是有效的 zip：找不到中央目录结束记录"));
        return false;
    }

    const quint16 diskNumber = readU16(m_bytes, eocd + 4);
    const quint16 centralDisk = readU16(m_bytes, eocd + 6);
    const quint16 entriesOnDisk = readU16(m_bytes, eocd + 8);
    const quint16 totalEntries = readU16(m_bytes, eocd + 10);
    const quint32 centralSize = readU32(m_bytes, eocd + 12);
    const quint32 centralOffset = readU32(m_bytes, eocd + 16);

    // ZIP64 的哨兵值：本工具不读 ZIP64（平台工具包远达不到）。
    if (diskNumber == 0xFFFF || centralDisk == 0xFFFF || entriesOnDisk == 0xFFFF
        || totalEntries == 0xFFFF || centralSize == 0xFFFFFFFFu
        || centralOffset == 0xFFFFFFFFu) {
        fail(error, QStringLiteral("不支持 ZIP64 格式的 zip"));
        return false;
    }

    if (static_cast<qint64>(centralOffset) + static_cast<qint64>(centralSize)
        > static_cast<qint64>(m_bytes.size())) {
        fail(error, QStringLiteral("zip 中央目录越界（文件可能被截断）"));
        return false;
    }

    qsizetype cursor = centralOffset;
    for (quint16 index = 0; index < totalEntries; ++index) {
        if (cursor + kCentralDirEntrySize > m_bytes.size()) {
            fail(error, QStringLiteral("zip 中央目录条目越界（第 %1 项）").arg(index + 1));
            return false;
        }
        if (readU32(m_bytes, cursor) != kCentralDirSignature) {
            fail(error, QStringLiteral("zip 中央目录签名不匹配（第 %1 项）").arg(index + 1));
            return false;
        }

        ZipEntry entry;
        entry.method = readU16(m_bytes, cursor + 10);
        entry.crc = readU32(m_bytes, cursor + 16);
        entry.compressedSize = static_cast<qint64>(readU32(m_bytes, cursor + 20));
        entry.uncompressedSize = static_cast<qint64>(readU32(m_bytes, cursor + 24));
        const quint16 nameLength = readU16(m_bytes, cursor + 28);
        const quint16 extraLength = readU16(m_bytes, cursor + 30);
        const quint16 commentLength = readU16(m_bytes, cursor + 32);
        entry.localHeaderOffset = readU32(m_bytes, cursor + 42);

        if (cursor + kCentralDirEntrySize + nameLength > m_bytes.size()) {
            fail(error, QStringLiteral("zip 条目名越界（第 %1 项）").arg(index + 1));
            return false;
        }
        // 名字按 UTF-8 解（tools.zip 是 ASCII 名，兼容；带 bit 11 时也是 UTF-8）。
        entry.name = QString::fromUtf8(m_bytes.constData() + cursor + kCentralDirEntrySize, nameLength);

        if (!isSafeName(entry.name, error)) return false;

        if (entry.method != kMethodStored && entry.method != kMethodDeflate) {
            fail(error, QStringLiteral("zip 条目 %1 用了不支持的压缩方式（%2）")
                            .arg(entry.name).arg(entry.method));
            return false;
        }
        if (entry.uncompressedSize > kMaxEntryBytes) {
            fail(error, QStringLiteral("zip 条目 %1 超过 4 GiB，不支持").arg(entry.name));
            return false;
        }

        m_entries.append(entry);
        cursor += kCentralDirEntrySize + nameLength + extraLength + commentLength;
    }

    return true;
}

const ZipEntry* ZipReader::find(const QString& name) const
{
    for (const ZipEntry& entry : m_entries) {
        if (entry.name == name) return &entry;
    }
    return nullptr;
}

bool ZipReader::read(const ZipEntry& entry, QByteArray* out, QString* error) const
{
    if (!out) {
        fail(error, QStringLiteral("内部错误：输出缓冲为空"));
        return false;
    }
    out->clear();

    const qsizetype localOffset = static_cast<qsizetype>(entry.localHeaderOffset);
    if (localOffset + kLocalHeaderSize > m_bytes.size()) {
        fail(error, QStringLiteral("zip 条目 %1 的本地头越界").arg(entry.name));
        return false;
    }
    if (readU32(m_bytes, localOffset) != kLocalHeaderSignature) {
        fail(error, QStringLiteral("zip 条目 %1 的本地头签名不匹配").arg(entry.name));
        return false;
    }
    const quint16 localNameLength = readU16(m_bytes, localOffset + 26);
    const quint16 localExtraLength = readU16(m_bytes, localOffset + 28);

    const qsizetype dataOffset = localOffset + kLocalHeaderSize + localNameLength + localExtraLength;
    if (dataOffset + static_cast<qsizetype>(entry.compressedSize) > m_bytes.size()) {
        fail(error, QStringLiteral("zip 条目 %1 的数据越界（文件可能被截断）").arg(entry.name));
        return false;
    }
    const QByteArray raw = m_bytes.mid(dataOffset, static_cast<qsizetype>(entry.compressedSize));

    if (entry.method == kMethodStored) {
        *out = raw;
    } else {
        // deflate：zlib 的 raw 模式（windowBits = -15），因为 zip 里没有 zlib 头。
        QByteArray expanded(static_cast<qsizetype>(entry.uncompressedSize), Qt::Uninitialized);
        z_stream stream{};
        if (::inflateInit2(&stream, -15) != Z_OK) {
            fail(error, QStringLiteral("zip 条目 %1：zlib 初始化失败").arg(entry.name));
            return false;
        }
        stream.next_in = reinterpret_cast<Bytef*>(const_cast<char*>(raw.constData()));
        stream.avail_in = static_cast<uInt>(raw.size());
        stream.next_out = reinterpret_cast<Bytef*>(expanded.data());
        stream.avail_out = static_cast<uInt>(expanded.size());

        int ret = ::inflate(&stream, Z_FINISH);
        const int consumed = static_cast<int>(raw.size() - stream.avail_in);
        ::inflateEnd(&stream);

        if (ret != Z_STREAM_END) {
            fail(error, QStringLiteral("zip 条目 %1 解压失败（zlib 返回 %2）").arg(entry.name).arg(ret));
            return false;
        }
        if (consumed != raw.size() && raw.size() > 0) {
            // 尾部多余字节不影响内容，但说明包结构可疑 —— 仍按成功处理（与常见解压器一致）。
        }
        if (expanded.size() != static_cast<qsizetype>(entry.uncompressedSize)) {
            fail(error, QStringLiteral("zip 条目 %1 解压长度不符（期望 %2，实际 %3）")
                            .arg(entry.name)
                            .arg(entry.uncompressedSize)
                            .arg(expanded.size()));
            return false;
        }
        *out = expanded;
    }

    if (static_cast<qint64>(out->size()) != entry.uncompressedSize) {
        fail(error, QStringLiteral("zip 条目 %1 长度不符（期望 %2，实际 %3）")
                        .arg(entry.name)
                        .arg(entry.uncompressedSize)
                        .arg(out->size()));
        return false;
    }
    const quint32 actual = crc32(*out);
    if (actual != entry.crc) {
        fail(error, QStringLiteral("zip 条目 %1 CRC 校验失败（期望 %2，实际 %3）")
                        .arg(entry.name)
                        .arg(entry.crc, 8, 16, QLatin1Char('0'))
                        .arg(actual, 8, 16, QLatin1Char('0')));
        return false;
    }
    return true;
}

bool ZipReader::readFile(const QString& name, QByteArray* out, QString* error) const
{
    const ZipEntry* entry = find(name);
    if (!entry) {
        fail(error, QStringLiteral("zip 里没有条目：%1").arg(name));
        return false;
    }
    return read(*entry, out, error);
}

int ZipReader::extractTo(const QString& destDir, const QStringList& names, QString* error) const
{
    const QDir dest(destDir);
    if (!dest.exists() && !QDir().mkpath(destDir)) {
        fail(error, QStringLiteral("无法创建目标目录：%1").arg(destDir));
        return -1;
    }

    int written = 0;
    for (const ZipEntry& entry : m_entries) {
        // 目录条目（名字以 / 结尾、解压长度 0）：只建目录。
        if (entry.name.endsWith(QLatin1Char('/'))) {
            if (!names.isEmpty() && !names.contains(entry.name)) continue;
            if (!QDir().mkpath(dest.filePath(entry.name))) {
                fail(error, QStringLiteral("无法创建目录：%1").arg(entry.name));
                return -1;
            }
            continue;
        }
        if (!names.isEmpty() && !names.contains(entry.name)) continue;

        QByteArray data;
        if (!read(entry, &data, error)) return -1;

        const QString target = dest.filePath(entry.name);
        if (!QDir().mkpath(QFileInfo(target).absolutePath())) {
            fail(error, QStringLiteral("无法创建目录：%1").arg(QFileInfo(target).absolutePath()));
            return -1;
        }
        QSaveFile out(target);
        if (!out.open(QIODevice::WriteOnly)) {
            fail(error, QStringLiteral("无法写入 %1：%2").arg(target, out.errorString()));
            return -1;
        }
        if (out.write(data) != data.size()) {
            fail(error, QStringLiteral("写入 %1 不完整：%2").arg(target, out.errorString()));
            out.cancelWriting();
            return -1;
        }
        if (!out.commit()) {
            fail(error, QStringLiteral("保存 %1 失败：%2").arg(target, out.errorString()));
            return -1;
        }
        ++written;
    }

    if (written == 0 && !names.isEmpty()) {
        fail(error, QStringLiteral("zip 里没有任何期望的条目：%1").arg(names.join(QStringLiteral(", "))));
        return -1;
    }
    return written;
}

quint32 ZipReader::crc32(const QByteArray& data)
{
    static const std::array<quint32, 256> table = [] {
        std::array<quint32, 256> values{};
        for (quint32 index = 0; index < 256; ++index) {
            quint32 value = index;
            for (int bit = 0; bit < 8; ++bit) {
                value = (value & 1u) ? (0xEDB88320u ^ (value >> 1)) : (value >> 1);
            }
            values[index] = value;
        }
        return values;
    }();

    quint32 value = 0xFFFFFFFFu;
    for (const char ch : data) {
        const quint8 byte = static_cast<quint8>(ch);
        value = table[(value ^ byte) & 0xFFu] ^ (value >> 8);
    }
    return value ^ 0xFFFFFFFFu;
}

} // namespace kc::tools
