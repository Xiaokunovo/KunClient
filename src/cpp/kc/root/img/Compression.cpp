#include "kc/root/img/Compression.h"

#include <zlib.h>

#include <algorithm>

// ─────────────────────────────────────────────────────────────────────────────
//  BH.cs 的 b()（解压）/ c()（LZ4 legacy 全 literal 压缩）移植。
//
//  ⚠️ 位点都按 BH.cs 写死：预算 32 MiB、LZ4 块上限 8 MiB、错误文案逐条保留。
//     字节序全部是小端，不依赖宿主端序（手工拼装，避免未对齐读取）。
// ─────────────────────────────────────────────────────────────────────────────

namespace kc::root {

namespace {

/// BH.cs 的 33554432：ramdisk 解压/压缩预算。
constexpr qint64 kRamdiskBudget = 32LL * 1024 * 1024;

/// LZ4 legacy frame magic（BH.cs 的 407642370，小端字节 02 21 4C 18）。
constexpr quint32 kLz4LegacyMagic = 0x184C2102u;

/// BH.cs 的 LZ4 单块上限（8388608）。
constexpr qint64 kLz4BlockSize = 8LL * 1024 * 1024;

quint32 readLe32(const char* p)
{
    const auto* b = reinterpret_cast<const quint8*>(p);
    return static_cast<quint32>(b[0])
        | (static_cast<quint32>(b[1]) << 8)
        | (static_cast<quint32>(b[2]) << 16)
        | (static_cast<quint32>(b[3]) << 24);
}

void appendLe32(QByteArray& out, quint32 value)
{
    out.append(static_cast<char>(value & 0xFFu));
    out.append(static_cast<char>((value >> 8) & 0xFFu));
    out.append(static_cast<char>((value >> 16) & 0xFFu));
    out.append(static_cast<char>((value >> 24) & 0xFFu));
}

void fail(QString* error, const QString& text)
{
    if (error) *error = text;
}

/// BH.cs b() 的 gzip 分支：GZipStream 解压 + 32 MiB 预算。
bool inflateGzip(const QByteArray& compressed, QByteArray* out, QString* error)
{
    z_stream stream{};
    if (inflateInit2(&stream, 15 + 16) != Z_OK) {
        fail(error, QStringLiteral("gzip ramdisk 解压初始化失败"));
        return false;
    }

    QByteArray decoded;
    stream.next_in = reinterpret_cast<Bytef*>(const_cast<char*>(compressed.constData()));
    stream.avail_in = static_cast<uInt>(compressed.size());

    char buffer[8192];
    bool budgetExceeded = false;
    int ret = Z_OK;
    while (ret != Z_STREAM_END) {
        stream.next_out = reinterpret_cast<Bytef*>(buffer);
        stream.avail_out = static_cast<uInt>(sizeof(buffer));
        ret = inflate(&stream, Z_NO_FLUSH);
        if (ret != Z_OK && ret != Z_STREAM_END) break;

        const qint64 produced = static_cast<qint64>(sizeof(buffer) - stream.avail_out);
        if (produced > 0) {
            if (decoded.size() + produced > kRamdiskBudget) {
                budgetExceeded = true;
                break;
            }
            decoded.append(buffer, static_cast<int>(produced));
        } else if (ret == Z_OK && stream.avail_in == 0) {
            // 既没有输入也没有产出：gzip 流被截断（BH.cs 会抛 InvalidDataException）。
            break;
        }
    }
    inflateEnd(&stream);

    if (budgetExceeded) {
        fail(error, QStringLiteral("gzip ramdisk 超出预算"));
        return false;
    }
    if (ret != Z_STREAM_END) {
        fail(error, QStringLiteral("gzip ramdisk 数据损坏或截断"));
        return false;
    }
    *out = decoded;
    return true;
}

/// BH.cs b() 的 LZ4 legacy 分支：逐块解码完整 LZ4 block（含回溯匹配）。
bool decodeLz4Legacy(const QByteArray& compressed, QByteArray* out, QString* error)
{
    const auto* data = reinterpret_cast<const quint8*>(compressed.constData());
    const qint64 size = compressed.size();

    QByteArray decoded;
    decoded.reserve(static_cast<int>(std::min<qint64>(size * 3, kRamdiskBudget)));

    qint64 pos = 4; // 跳过 magic
    while (pos < size) {
        if (size - pos < 4) {
            fail(error, QStringLiteral("LZ4 截断"));
            return false;
        }
        const quint32 blockLength = readLe32(compressed.constData() + pos);
        pos += 4;
        if (blockLength == 0) break; // 结束块
        if (static_cast<qint64>(blockLength) > size - pos) {
            fail(error, QStringLiteral("LZ4 块越界"));
            return false;
        }

        const qint64 blockEnd = pos + static_cast<qint64>(blockLength);
        const qint64 blockStartOut = decoded.size();
        while (pos < blockEnd) {
            const quint8 token = data[pos++];

            qint64 literalLength = token >> 4;
            if (literalLength == 15) {
                quint8 extra = 0;
                do {
                    if (pos >= blockEnd) {
                        fail(error, QStringLiteral("LZ4 截断"));
                        return false;
                    }
                    extra = data[pos++];
                    literalLength += extra;
                } while (extra == 255);
            }
            if (literalLength > blockEnd - pos) {
                fail(error, QStringLiteral("LZ4 文字越界"));
                return false;
            }
            if (decoded.size() + literalLength > kRamdiskBudget) {
                fail(error, QStringLiteral("ramdisk 超出解压预算"));
                return false;
            }
            decoded.append(reinterpret_cast<const char*>(data + pos),
                           static_cast<int>(literalLength));
            pos += literalLength;

            if (pos == blockEnd) break; // 只有文字的收尾序列
            if (blockEnd - pos < 2) {
                fail(error, QStringLiteral("LZ4 偏移截断"));
                return false;
            }
            const quint32 offset = static_cast<quint32>(data[pos])
                | (static_cast<quint32>(data[pos + 1]) << 8);
            pos += 2;
            if (offset == 0 || static_cast<qint64>(offset) > decoded.size() - blockStartOut) {
                fail(error, QStringLiteral("LZ4 偏移无效"));
                return false;
            }

            qint64 matchLength = (token & 0x0Fu) + 4;
            if ((token & 0x0Fu) == 15) {
                quint8 extra = 0;
                do {
                    if (pos >= blockEnd) {
                        fail(error, QStringLiteral("LZ4 截断"));
                        return false;
                    }
                    extra = data[pos++];
                    matchLength += extra;
                } while (extra == 255);
            }
            if (decoded.size() + matchLength > kRamdiskBudget) {
                fail(error, QStringLiteral("ramdisk 超出解压预算"));
                return false;
            }
            for (qint64 i = 0; i < matchLength; ++i) {
                const int source = static_cast<int>(decoded.size() - static_cast<qint64>(offset));
                decoded.append(decoded.at(source));
            }
        }
    }

    *out = decoded;
    return true;
}

} // namespace

RamdiskCompression detectRamdiskCompression(const QByteArray& data)
{
    if (data.size() >= 2 && static_cast<quint8>(data.at(0)) == 0x1F
        && static_cast<quint8>(data.at(1)) == 0x8B) {
        return RamdiskCompression::Gzip;
    }
    if (data.size() >= 4 && readLe32(data.constData()) == kLz4LegacyMagic) {
        return RamdiskCompression::Lz4Legacy;
    }
    return RamdiskCompression::Unknown;
}

bool decompressRamdisk(const QByteArray& compressed, QByteArray* out, QString* error)
{
    if (error) error->clear();
    if (out) out->clear();
    if (!out) {
        fail(error, QStringLiteral("ramdisk 输出参数为空"));
        return false;
    }

    // BH.cs：P_0.Length > 2 && P_0[0] == 31 && P_0[1] == 139 → gzip。
    if (compressed.size() > 2 && static_cast<quint8>(compressed.at(0)) == 0x1F
        && static_cast<quint8>(compressed.at(1)) == 0x8B) {
        return inflateGzip(compressed, out, error);
    }
    if (compressed.size() < 4 || readLe32(compressed.constData()) != kLz4LegacyMagic) {
        fail(error, QStringLiteral("暂不支持此 ramdisk 压缩格式"));
        return false;
    }
    return decodeLz4Legacy(compressed, out, error);
}

QByteArray compressGzip(const QByteArray& data)
{
    z_stream stream{};
    // 15 + 16 = 最大窗口 + gzip 头；Z_DEFAULT_COMPRESSION 与 .NET GZipStream 默认级别同口径。
    if (deflateInit2(&stream, Z_DEFAULT_COMPRESSION, Z_DEFLATED, 15 + 16, 8,
                     Z_DEFAULT_STRATEGY) != Z_OK) {
        return {};
    }

    stream.next_in = reinterpret_cast<Bytef*>(const_cast<char*>(data.constData()));
    stream.avail_in = static_cast<uInt>(data.size());

    QByteArray encoded;
    encoded.reserve(data.size() / 2 + 64);

    char buffer[16384];
    int ret = Z_OK;
    while (ret != Z_STREAM_END) {
        stream.next_out = reinterpret_cast<Bytef*>(buffer);
        stream.avail_out = static_cast<uInt>(sizeof(buffer));
        ret = deflate(&stream, Z_FINISH);
        if (ret != Z_OK && ret != Z_STREAM_END) {
            deflateEnd(&stream);
            return {};
        }
        const int produced = static_cast<int>(sizeof(buffer) - stream.avail_out);
        if (produced > 0) encoded.append(buffer, produced);
    }
    deflateEnd(&stream);
    return encoded;
}

QByteArray compressLz4Legacy(const QByteArray& data)
{
    QByteArray encoded;
    encoded.reserve(static_cast<int>(data.size() + data.size() / 128 + 64));
    appendLe32(encoded, kLz4LegacyMagic);

    for (qint64 offset = 0; offset < data.size(); offset += kLz4BlockSize) {
        const int length = static_cast<int>(std::min<qint64>(kLz4BlockSize,
                                                             data.size() - offset));
        // 全 literal 块：token 的高 4 位是文字长度（15 时接 255 扩展），低 4 位无匹配。
        QByteArray block;
        block.reserve(length + 8);
        block.append(static_cast<char>(static_cast<quint8>(std::min(length, 15) << 4)));
        if (length >= 15) {
            int remaining = length - 15;
            while (remaining >= 255) {
                block.append(static_cast<char>(0xFF));
                remaining -= 255;
            }
            block.append(static_cast<char>(remaining));
        }
        block.append(data.constData() + offset, length);

        appendLe32(encoded, static_cast<quint32>(block.size()));
        encoded.append(block);
    }
    return encoded;
}

} // namespace kc::root
