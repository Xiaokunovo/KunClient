#include "kc/y700/NdmProtocol.h"

#include <QByteArray>
#include <QRegularExpression>
#include <QRandomGenerator>
#include <QString>
#include <QStringList>
#include <QUrl>

#include <cstring>

namespace kc::y700::ndm {
namespace {

constexpr int kMaxFramePayload = 1024 * 1024;   // 1 MiB，超了按错误停止
constexpr int kMaxDownloadUrlBytes = 60000;     // aP.cs：payload 超过 60000 字节报「链接过长」
constexpr quint8 kOpcodeText = 0x1;
constexpr quint8 kOpcodeBinary = 0x2;
constexpr quint8 kOpcodeClose = 0x8;
constexpr quint8 kOpcodePing = 0x9;
constexpr quint8 kOpcodePong = 0xA;

bool fail(QString* error, const QString& message)
{
    if (error) *error = message;
    return false;
}

quint32 rotateLeft(quint32 value, int bits)
{
    return (value << bits) | (value >> (32 - bits));
}

/// SHA-1 单块压缩函数（RFC 3174）。WebSocket 握手只需要 SHA-1，
/// 这里手写一份避免把 OpenSSL / QCryptographicHash 拉进产物（项目体积敏感）。
void sha1Transform(quint32 state[5], const quint8 block[64])
{
    quint32 words[80];
    for (int index = 0; index < 16; ++index) {
        words[index] = (static_cast<quint32>(block[index * 4]) << 24)
                       | (static_cast<quint32>(block[index * 4 + 1]) << 16)
                       | (static_cast<quint32>(block[index * 4 + 2]) << 8)
                       | static_cast<quint32>(block[index * 4 + 3]);
    }
    for (int index = 16; index < 80; ++index) {
        words[index] = rotateLeft(words[index - 3] ^ words[index - 8] ^ words[index - 14]
                                      ^ words[index - 16],
                                  1);
    }

    quint32 a = state[0];
    quint32 b = state[1];
    quint32 c = state[2];
    quint32 d = state[3];
    quint32 e = state[4];
    for (int index = 0; index < 80; ++index) {
        quint32 f = 0;
        quint32 k = 0;
        if (index < 20) {
            f = (b & c) | ((~b) & d);
            k = 0x5A827999u;
        } else if (index < 40) {
            f = b ^ c ^ d;
            k = 0x6ED9EBA1u;
        } else if (index < 60) {
            f = (b & c) | (b & d) | (c & d);
            k = 0x8F1BBCDCu;
        } else {
            f = b ^ c ^ d;
            k = 0xCA62C1D6u;
        }
        const quint32 temp = rotateLeft(a, 5) + f + e + k + words[index];
        e = d;
        d = c;
        c = rotateLeft(b, 30);
        b = a;
        a = temp;
    }

    state[0] += a;
    state[1] += b;
    state[2] += c;
    state[3] += d;
    state[4] += e;
}

QByteArray sha1Digest(const QByteArray& data)
{
    quint32 state[5] = { 0x67452301u, 0xEFCDAB89u, 0x98BADCFEu, 0x10325476u, 0xC3D2E1F0u };

    const auto* bytes = reinterpret_cast<const quint8*>(data.constData());
    const int fullBlocks = data.size() / 64;
    for (int block = 0; block < fullBlocks; ++block) {
        sha1Transform(state, bytes + block * 64);
    }

    // 末尾块：剩余数据 + 0x80 + 补零 + 64 位大端位长
    quint8 tail[128] = {};
    const int remainder = data.size() - fullBlocks * 64;
    if (remainder > 0) std::memcpy(tail, bytes + fullBlocks * 64, static_cast<size_t>(remainder));
    tail[remainder] = 0x80;
    const int tailLength = (remainder + 1 + 8 <= 64) ? 64 : 128;
    const quint64 bitLength = static_cast<quint64>(data.size()) * 8u;
    for (int index = 0; index < 8; ++index) {
        tail[tailLength - 1 - index] = static_cast<quint8>((bitLength >> (8 * index)) & 0xFFu);
    }
    for (int offset = 0; offset < tailLength; offset += 64) sha1Transform(state, tail + offset);

    QByteArray digest(20, Qt::Uninitialized);
    for (int index = 0; index < 5; ++index) {
        digest[index * 4] = static_cast<char>((state[index] >> 24) & 0xFFu);
        digest[index * 4 + 1] = static_cast<char>((state[index] >> 16) & 0xFFu);
        digest[index * 4 + 2] = static_cast<char>((state[index] >> 8) & 0xFFu);
        digest[index * 4 + 3] = static_cast<char>(state[index] & 0xFFu);
    }
    return digest;
}

bool isControlOrForbidden(ushort code)
{
    return code == 0x00 || code == 0x0A || code == 0x0D;
}

} // namespace

QByteArray buildWebSocketAccept(const QByteArray& clientKey)
{
    const QByteArray source = clientKey + QByteArray(kWebSocketGuid);
    return sha1Digest(source).toBase64();
}

QByteArray makeClientKey()
{
    QByteArray key(16, Qt::Uninitialized);
    QRandomGenerator* generator = QRandomGenerator::system();
    for (int offset = 0; offset < 16; offset += 4) {
        const quint32 value = generator->generate();
        key[offset] = static_cast<char>((value >> 24) & 0xFFu);
        key[offset + 1] = static_cast<char>((value >> 16) & 0xFFu);
        key[offset + 2] = static_cast<char>((value >> 8) & 0xFFu);
        key[offset + 3] = static_cast<char>(value & 0xFFu);
    }
    return key.toBase64();
}

bool validateDownloadUrl(const QString& url, QString* error)
{
    if (error) error->clear();
    if (url.isEmpty()) return fail(error, QStringLiteral("下载链接无效。"));
    for (const QChar ch : url) {
        if (isControlOrForbidden(ch.unicode())) return fail(error, QStringLiteral("下载链接无效。"));
    }
    if (url.size() > kMaxDownloadUrlBytes) return fail(error, QStringLiteral("链接过长。"));

    const QUrl parsed(url);
    if (!parsed.isValid() || parsed.isRelative() || parsed.host().isEmpty()) {
        return fail(error, QStringLiteral("下载链接无效。"));
    }
    const QString scheme = parsed.scheme().toLower();
    if (scheme != QStringLiteral("http") && scheme != QStringLiteral("https")) {
        return fail(error, QStringLiteral("下载链接无效。"));
    }
    if (parsed.toEncoded(QUrl::FullyEncoded).size() > kMaxDownloadUrlBytes) {
        return fail(error, QStringLiteral("链接过长。"));
    }
    return true;
}

QString buildSubmitPayload(const QString& url, qint64 length, QString* error)
{
    if (error) error->clear();
    if (length < 0) {
        if (error) *error = QStringLiteral("下载链接无效。");
        return {};
    }
    if (!validateDownloadUrl(url, error)) return {};

    const QString payload = QStringLiteral("1:GET\r\n2:%1\r\n6:normal\r\n7:%2\r\n8:application/octet-stream\r\n")
                                .arg(url, QString::number(length));
    if (payload.toUtf8().size() > kMaxDownloadUrlBytes) {
        if (error) *error = QStringLiteral("链接过长。");
        return {};
    }
    return payload;
}

bool validateHandshakeResponse(const QByteArray& responseHeaders, const QByteArray& clientKey,
                               QString* error)
{
    if (error) error->clear();
    if (responseHeaders.isEmpty()) return fail(error, QStringLiteral("NDM 扩展接口握手不符。"));

    const int headerEnd = responseHeaders.indexOf("\r\n\r\n");
    const QByteArray headerBlock =
        headerEnd >= 0 ? responseHeaders.left(headerEnd) : responseHeaders;
    const QList<QByteArray> lines = headerBlock.split('\n');
    if (lines.isEmpty()) return fail(error, QStringLiteral("NDM 扩展接口握手不符。"));

    const QByteArray statusLine = lines.first().trimmed();
    if (!statusLine.startsWith("HTTP/1.1 101")) {
        return fail(error, QStringLiteral("NDM 扩展接口握手不符。"));
    }

    const QByteArray expectedAccept = buildWebSocketAccept(clientKey);
    bool acceptMatched = false;
    bool protocolMatched = false;
    for (int index = 1; index < lines.size(); ++index) {
        const QByteArray line = lines.at(index).trimmed();
        if (line.isEmpty()) continue;
        const int colon = line.indexOf(':');
        if (colon <= 0) continue;
        const QByteArray name = line.left(colon).trimmed().toLower();
        const QByteArray value = line.mid(colon + 1).trimmed();
        if (name == QByteArrayLiteral("sec-websocket-accept")) {
            acceptMatched = (value == expectedAccept);
        } else if (name == QByteArrayLiteral("sec-websocket-protocol")) {
            protocolMatched = value.toLower().contains(QByteArrayLiteral("neatextension.v1"));
        }
    }

    if (!acceptMatched || !protocolMatched) {
        return fail(error, QStringLiteral("NDM 扩展接口握手不符。"));
    }
    return true;
}

QByteArray encodeClientTextFrame(const QByteArray& payload)
{
    QByteArray frame;
    frame.append(static_cast<char>(0x80 | kOpcodeText));   // FIN=1, opcode=1

    const int length = payload.size();
    if (length < 126) {
        frame.append(static_cast<char>(0x80 | length));    // MASK=1
    } else if (length <= 0xFFFF) {
        frame.append(static_cast<char>(0x80 | 126));
        frame.append(static_cast<char>((length >> 8) & 0xFF));
        frame.append(static_cast<char>(length & 0xFF));
    } else {
        frame.append(static_cast<char>(0x80 | 127));
        const quint64 length64 = static_cast<quint64>(length);
        for (int shift = 56; shift >= 0; shift -= 8) {
            frame.append(static_cast<char>((length64 >> shift) & 0xFFu));
        }
    }

    quint8 mask[4] = {};
    const quint32 maskValue = QRandomGenerator::system()->generate();
    mask[0] = static_cast<quint8>((maskValue >> 24) & 0xFFu);
    mask[1] = static_cast<quint8>((maskValue >> 16) & 0xFFu);
    mask[2] = static_cast<quint8>((maskValue >> 8) & 0xFFu);
    mask[3] = static_cast<quint8>(maskValue & 0xFFu);
    frame.append(reinterpret_cast<const char*>(mask), 4);

    for (int index = 0; index < length; ++index) {
        const quint8 byte = static_cast<quint8>(payload.at(index))
                            ^ mask[static_cast<int>(index % 4)];
        frame.append(static_cast<char>(byte));
    }
    return frame;
}

bool decodeFrame(const QByteArray& buffer, int* consumed, QByteArray* payload, bool* isText,
                 QString* error)
{
    if (consumed) *consumed = 0;
    if (payload) payload->clear();
    if (isText) *isText = false;
    if (error) error->clear();

    if (buffer.size() < 2) return fail(error, QStringLiteral("NDM 接口消息不完整。"));
    const quint8 first = static_cast<quint8>(buffer.at(0));
    const quint8 second = static_cast<quint8>(buffer.at(1));
    const bool finalFrame = (first & 0x80) != 0;
    const quint8 opcode = first & 0x0F;
    const bool masked = (second & 0x80) != 0;

    int offset = 2;
    quint64 length = second & 0x7F;
    if (length == 126) {
        if (buffer.size() < offset + 2) return fail(error, QStringLiteral("NDM 接口消息不完整。"));
        length = (static_cast<quint64>(static_cast<quint8>(buffer.at(offset))) << 8)
                 | static_cast<quint8>(buffer.at(offset + 1));
        offset += 2;
    } else if (length == 127) {
        if (buffer.size() < offset + 8) return fail(error, QStringLiteral("NDM 接口消息不完整。"));
        length = 0;
        for (int index = 0; index < 8; ++index) {
            length = (length << 8)
                     | static_cast<quint8>(buffer.at(offset + index));
        }
        offset += 8;
    }

    if (!finalFrame) return fail(error, QStringLiteral("NDM 接口收到分片消息。"));
    if (opcode != kOpcodeText) {
        const bool knownControl = opcode == kOpcodeBinary || opcode == kOpcodeClose
                                  || opcode == kOpcodePing || opcode == kOpcodePong;
        return fail(error, knownControl ? QStringLiteral("NDM 接口收到非文本消息。")
                                        : QStringLiteral("NDM 接口收到未知类型消息。"));
    }
    if (length > static_cast<quint64>(kMaxFramePayload)) {
        return fail(error, QStringLiteral("NDM 接口消息超出限制。"));
    }

    const int maskOffset = offset;
    if (masked) offset += 4;
    const int totalLength = offset + static_cast<int>(length);
    if (buffer.size() < totalLength) return fail(error, QStringLiteral("NDM 接口消息不完整。"));

    QByteArray text = buffer.mid(offset, static_cast<int>(length));
    if (masked) {
        for (int index = 0; index < text.size(); ++index) {
            const quint8 maskByte = static_cast<quint8>(buffer.at(maskOffset + (index % 4)));
            text[index] = static_cast<char>(static_cast<quint8>(text.at(index)) ^ maskByte);
        }
    }

    if (consumed) *consumed = totalLength;
    if (payload) *payload = text;
    if (isText) *isText = true;
    return true;
}

int percentFromStatusText(const QString& text)
{
    const QRegularExpression pattern(QStringLiteral("(\\d+(?:[.,]\\d+)?)\\s*%"));
    const QRegularExpressionMatch match = pattern.match(text);
    if (!match.hasMatch()) return -1;

    QString number = match.captured(1);
    number.replace(QLatin1Char(','), QLatin1Char('.'));
    bool ok = false;
    const double value = number.toDouble(&ok);
    if (!ok) return -1;
    const double clamped = qBound(0.0, value, 99.0);
    return static_cast<int>(clamped);
}

QString unescapeUrlFilename(const QString& url)
{
    const QUrl parsed(url);
    if (!parsed.isValid() || parsed.isRelative()) return {};
    const QString encodedPath = parsed.path(QUrl::FullyEncoded);
    if (encodedPath.isEmpty() || encodedPath.endsWith(QLatin1Char('/'))) return {};
    const int slash = encodedPath.lastIndexOf(QLatin1Char('/'));
    const QString segment = slash >= 0 ? encodedPath.mid(slash + 1) : encodedPath;
    if (segment.isEmpty()) return {};

    const QByteArray decoded = QUrl::fromPercentEncoding(segment.toUtf8()).toUtf8();
    return QString::fromUtf8(decoded);
}

bool isSafeFileName(const QString& name)
{
    if (name.isEmpty() || name.size() > 255) return false;
    if (name == QStringLiteral(".") || name == QStringLiteral("..")) return false;
    if (name != name.trimmed()) return false;          // 首尾空白（含末尾空格）
    if (name.endsWith(QLatin1Char('.'))) return false; // Windows 会吞掉末尾的点
    for (const QChar ch : name) {
        const ushort code = ch.unicode();
        if (code < 0x20 || code == 0x7F) return false;
        if (ch == QLatin1Char('/') || ch == QLatin1Char('\\') || ch == QLatin1Char(':')
            || ch == QLatin1Char('"') || ch == QLatin1Char('<') || ch == QLatin1Char('>')
            || ch == QLatin1Char('|') || ch == QLatin1Char('?') || ch == QLatin1Char('*')) {
            return false;
        }
    }

    // Windows 保留设备名（不区分大小写，扩展名无关）
    const QString stem = name.section(QLatin1Char('.'), 0, 0).toUpper();
    static const QStringList kReservedNames = {
        QStringLiteral("CON"), QStringLiteral("PRN"), QStringLiteral("AUX"),
        QStringLiteral("NUL"), QStringLiteral("COM1"), QStringLiteral("COM2"),
        QStringLiteral("COM3"), QStringLiteral("COM4"), QStringLiteral("COM5"),
        QStringLiteral("COM6"), QStringLiteral("COM7"), QStringLiteral("COM8"),
        QStringLiteral("COM9"), QStringLiteral("LPT1"), QStringLiteral("LPT2"),
        QStringLiteral("LPT3"), QStringLiteral("LPT4"), QStringLiteral("LPT5"),
        QStringLiteral("LPT6"), QStringLiteral("LPT7"), QStringLiteral("LPT8"),
        QStringLiteral("LPT9"),
    };
    if (kReservedNames.contains(stem)) return false;
    return true;
}

} // namespace kc::y700::ndm
