#include "kc/mtk/MtkSla.h"

#include "kc/mtk/MtkBrom.h"
#include "kc/mtk/MtkTransport.h"

#include <QtEndian>

#include <algorithm>
#include <cstring>

namespace kc::mtk {
namespace {

/// 最小的大端无符号整数：limbs 为小端 32 位字，够实现 RSA ModPow 即可。
struct Big {
    QVector<uint32_t> w;

    static Big fromBytes(const QByteArray& bytes)
    {
        Big result;
        qsizetype pos = bytes.size();
        while (pos > 0) {
            uint32_t limb = 0;
            for (int shift = 0; shift < 32 && pos > 0; shift += 8) {
                --pos;
                limb |= static_cast<uint32_t>(static_cast<uchar>(bytes.at(pos))) << shift;
            }
            result.w.push_back(limb);
        }
        result.trim();
        return result;
    }

    QByteArray toBytes(int length) const
    {
        QByteArray out(length, '\0');
        for (int i = 0; i < w.size(); ++i) {
            const uint32_t limb = w.at(i);
            for (int j = 0; j < 4; ++j) {
                const int index = length - 1 - (i * 4 + j);
                if (index < 0) break;
                out[index] = static_cast<char>(static_cast<uchar>(limb >> (8 * j)));
            }
        }
        return out;
    }

    void trim()
    {
        while (!w.isEmpty() && w.last() == 0) w.removeLast();
    }

    [[nodiscard]] int bitLength() const
    {
        if (w.isEmpty()) return 0;
        uint32_t top = w.last();
        int bits = 0;
        while (top != 0) { ++bits; top >>= 1; }
        return (w.size() - 1) * 32 + bits;
    }
};

int compare(const Big& a, const Big& b)
{
    if (a.w.size() != b.w.size()) return a.w.size() < b.w.size() ? -1 : 1;
    for (int i = a.w.size() - 1; i >= 0; --i) {
        if (a.w.at(i) != b.w.at(i)) return a.w.at(i) < b.w.at(i) ? -1 : 1;
    }
    return 0;
}

void addTo(Big& a, const Big& b)
{
    if (a.w.size() < b.w.size()) a.w.resize(b.w.size(), 0);
    uint64_t carry = 0;
    for (int i = 0; i < a.w.size(); ++i) {
        const uint64_t sum = static_cast<uint64_t>(a.w.at(i)) + carry +
            (i < b.w.size() ? static_cast<uint64_t>(b.w.at(i)) : 0);
        a.w[i] = static_cast<uint32_t>(sum);
        carry = sum >> 32;
    }
    if (carry != 0) a.w.push_back(static_cast<uint32_t>(carry));
}

bool subtractFrom(Big& a, const Big& b)
{
    if (compare(a, b) < 0) return false;
    int64_t borrow = 0;
    for (int i = 0; i < a.w.size(); ++i) {
        const int64_t sub = borrow +
            (i < b.w.size() ? static_cast<int64_t>(b.w.at(i)) : 0);
        const int64_t value = static_cast<int64_t>(a.w.at(i)) - sub;
        a.w[i] = static_cast<uint32_t>(value);
        borrow = value < 0 ? 1 : 0;
    }
    a.trim();
    return true;
}

Big modulo(Big value, const Big& modulus)
{
    while (compare(value, modulus) >= 0) subtractFrom(value, modulus);
    return value;
}

Big modMultiply(Big a, Big b, const Big& modulus)
{
    a = modulo(a, modulus);
    Big result;
    const int bits = b.bitLength();
    for (int bit = bits - 1; bit >= 0; --bit) {
        addTo(result, result);
        result = modulo(result, modulus);
        const int limb = bit / 32;
        const uint32_t mask = 1U << (bit % 32);
        if (limb < b.w.size() && (b.w.at(limb) & mask) != 0) {
            addTo(result, a);
            result = modulo(result, modulus);
        }
    }
    return result;
}

Big modPower(const Big& base, const Big& exponent, const Big& modulus)
{
    Big result = Big::fromBytes(QByteArray(1, '\0'));
    for (int bit = exponent.bitLength() - 1; bit >= 0; --bit) {
        result = modMultiply(result, result, modulus);
        const int limb = bit / 32;
        const uint32_t mask = 1U << (bit % 32);
        if (limb < exponent.w.size() && (exponent.w.at(limb) & mask) != 0) {
            result = modMultiply(result, base, modulus);
        }
    }
    return result;
}

QByteArray swapAdjacent(const QByteArray& input)
{
    QByteArray out = input;
    for (qsizetype i = 0; i + 1 < out.size(); i += 2) {
        const char tmp = out.at(i);
        out[i] = out.at(i + 1);
        out[i + 1] = tmp;
    }
    return out;
}

bool readExact(ITransport* transport, qsizetype size, QByteArray* out)
{
    const QByteArray raw = transport->readExact(static_cast<int>(size), 2000);
    if (raw.size() != size) return false;
    if (out) *out = raw;
    return true;
}

bool readBe16Value(ITransport* transport, uint16_t* out)
{
    QByteArray raw;
    if (!readExact(transport, 2, &raw)) return false;
    *out = qFromBigEndian<uint16_t>(raw.constData());
    return true;
}

bool readBe32Value(ITransport* transport, uint32_t* out)
{
    QByteArray raw;
    if (!readExact(transport, 4, &raw)) return false;
    *out = qFromBigEndian<uint32_t>(raw.constData());
    return true;
}

void appendLog(QStringList* log, const QString& line)
{
    if (log) log->push_back(line);
}

} // namespace

MtkSlaKey MtkSla::keyFromHex(const QString& name, const QString& vendor,
                             const QString& nHex, const QString& dHex)
{
    MtkSlaKey key;
    key.name = name;
    key.vendor = vendor;
    key.modulus = QByteArray::fromHex(nHex.toLatin1());
    key.exponent = QByteArray::fromHex(dHex.toLatin1());
    return key;
}

QByteArray MtkSla::customizedSign(const QByteArray& modulus, const QByteArray& exponent,
                                  const QByteArray& message, QString* error)
{
    const Big n = Big::fromBytes(modulus);
    const Big d = Big::fromBytes(exponent);
    const int k = (n.bitLength() + 7) / 8;
    if (k < message.size() + 3) {
        if (error) *error = QStringLiteral("SLA 密钥模数长度不足以容纳 challenge");
        return {};
    }
    QByteArray em(k, char(0));
    em[0] = char(0);
    em[1] = char(1);
    const int psLength = k - message.size() - 3;
    for (int i = 0; i < psLength; ++i) em[2 + i] = char(0xFF);
    em[2 + psLength] = char(0);
    std::memcpy(em.data() + 3 + psLength, message.constData(),
                static_cast<size_t>(message.size()));

    const Big signature = modPower(Big::fromBytes(em), d, n);
    return signature.toBytes(k);
}

QByteArray MtkSla::bromChallengeResponse(const QByteArray& challenge,
                                         const QByteArray& modulus,
                                         const QByteArray& exponent,
                                         QString* error)
{
    return swapAdjacent(customizedSign(modulus, exponent,
                                       swapAdjacent(challenge), error));
}

bool MtkSla::authenticate(BromSession& brom, const QVector<MtkSlaKey>& keys,
                          QStringList* log, QString* error)
{
    ITransport* transport = brom.transport();
    if (!transport || !transport->isOpen()) {
        if (error) *error = QStringLiteral("SLA 认证：BROM 会话未打开");
        return false;
    }
    for (const MtkSlaKey& key : keys) {
        if (!key.valid()) continue;
        if (brom.cancelled()) {
            if (error) *error = QStringLiteral("操作已停止");
            return false;
        }
        const QByteArray command(1, static_cast<char>(kCmdSla));
        QByteArray echo;
        if (!transport->write(command) || !readExact(transport, 1, &echo) ||
            echo != command) {
            if (error) *error = QStringLiteral("SLA 命令未被回显");
            return false;
        }
        uint16_t status = 0;
        if (!readBe16Value(transport, &status)) {
            if (error) *error = QStringLiteral("SLA 状态字读取失败");
            return false;
        }
        if (status == 0x7017) {
            appendLog(log, QStringLiteral("设备已通过 SLA（status=0x7017）"));
            return true;
        }
        if (status > 0xFF) {
            appendLog(log, QStringLiteral("SLA 被拒（status=0x%1），密钥 %2")
                               .arg(status, 4, 16, QLatin1Char('0')).arg(key.name));
            continue;
        }
        uint32_t challengeLength = 0;
        QByteArray challenge;
        if (!readBe32Value(transport, &challengeLength) || challengeLength == 0 ||
            challengeLength > 4096 || !readExact(transport, challengeLength, &challenge)) {
            if (error) *error = QStringLiteral("SLA challenge 读取失败");
            return false;
        }
        QString signError;
        const QByteArray response = bromChallengeResponse(
            challenge, key.modulus, key.exponent, &signError);
        if (response.isEmpty()) {
            appendLog(log, QStringLiteral("SLA 签名生成失败：%1").arg(signError));
            continue;
        }
        QByteArray responseLength(4, '\0');
        qToLittleEndian<uint32_t>(static_cast<uint32_t>(response.size()), responseLength.data());
        if (!transport->write(responseLength)) return false;
        uint32_t echoedLength = 0;
        if (!readBe32Value(transport, &echoedLength) || echoedLength !=
                static_cast<uint32_t>(response.size())) {
            appendLog(log, QStringLiteral("SLA 响应长度未被正确回读，密钥 %1").arg(key.name));
            continue;
        }
        uint16_t lengthStatus = 0;
        if (!readBe16Value(transport, &lengthStatus) || lengthStatus > 0xFF) {
            if (error) *error = QStringLiteral("SLA 响应长度确认失败");
            return false;
        }
        if (!transport->write(response)) return false;
        uint32_t finalStatus = 0;
        if (!readBe32Value(transport, &finalStatus)) {
            if (error) *error = QStringLiteral("SLA 最终状态读取失败");
            return false;
        }
        if (finalStatus < 0xFF) {
            appendLog(log, QStringLiteral("SLA 认证成功（密钥 %1）").arg(key.name));
            return true;
        }
        appendLog(log, QStringLiteral("SLA 密钥 %1 被拒").arg(key.name));
    }
    if (error) *error = QStringLiteral("所有提供的 SLA 密钥均未通过认证");
    return false;
}

} // namespace kc::mtk
