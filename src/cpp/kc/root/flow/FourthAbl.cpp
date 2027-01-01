#include "kc/root/flow/FourthAbl.h"

#include "kc/security/Sha256.h"

#include <QtGlobal>

#include <cstring>

#ifdef Q_OS_WIN
#  ifndef NOMINMAX
#    define NOMINMAX
#  endif
#  include <windows.h>
#  include <bcrypt.h>
#else
#  error "kc::root::FourthAbl 目前只实现了 Windows CNG 后端（本工程只出 Windows 产物）"
#endif

// ─────────────────────────────────────────────────────────────────────────────
//  实现说明（对应 docs/root/SPEC-AVB.md §4.4 / §4.5）
//
//  ABL = 1 MiB 的 Qualcomm ELF32 签名镜像：
//    [0,52)          ELF 头 + 3 个程序头（148 字节哈希的输入）
//    [4096, 237568)  ABL 载荷（程序头 ph1 的 p_filesz 段）
//    [237568, ...)   平台元数据 288B + SHA384 哈希表 144B + ECDSA 签名 + 3 张证书
//  本次要做两件事：
//    1) parseAblContainer：结构（ELF/程序头/段布局）+ SHA384 哈希 + 证书链 ECDSA +
//       载荷 ECDSA 全部通过，才承认这是「已核验的 ABL 容器」；
//    2) proveAblSamePlatform：设备 ABL 与 test-abl.bin 的 52B ELF 头、288B 平台
//       元数据、中间证书、根证书逐字节相同（叶证书/载荷允许不同 = 同平台不同构建）。
//
//  ⚠️ 这里不做任何「宽容」：任一结构/哈希/验签失败都直接返回中文错误并停止写入。
//     平台证明不通过意味着用 test-abl.bin 替换会导致设备变砖，必须 fail closed。
// ─────────────────────────────────────────────────────────────────────────────

namespace kc::root {

namespace {

constexpr qsizetype kAblSize = 1048576;
constexpr qsizetype kAblHeaderHashedBytes = 148;   ///< ELF 头 52 + 3 程序头 96
constexpr qsizetype kAblSignatureTableBytes = 144; ///< num2..num3
constexpr qsizetype kAblPayloadOffset = 4096;

bool fail(QString* error, const QString& message)
{
    if (error) *error = message;
    return false;
}

quint16 readU16Le(const QByteArray& data, qsizetype at)
{
    const auto* p = reinterpret_cast<const quint8*>(data.constData() + at);
    return static_cast<quint16>(p[0] | (p[1] << 8));
}

quint32 readU32Le(const QByteArray& data, qsizetype at)
{
    const auto* p = reinterpret_cast<const quint8*>(data.constData() + at);
    return static_cast<quint32>(p[0]) | (static_cast<quint32>(p[1]) << 8)
        | (static_cast<quint32>(p[2]) << 16) | (static_cast<quint32>(p[3]) << 24);
}

bool allZero(const QByteArray& data, qsizetype from, qsizetype to)
{
    for (qsizetype i = from; i < to; ++i) {
        if (data.at(i) != '\0') return false;
    }
    return true;
}

bool allBytes(const QByteArray& data, qsizetype from, qsizetype to, char value)
{
    for (qsizetype i = from; i < to; ++i) {
        if (data.at(i) != value) return false;
    }
    return true;
}

// ── DER 最小解析器（只覆盖证书/签名用到的 tag）─────────────────────────────

struct DerElement {
    quint8 tag = 0;
    QByteArray value; ///< 内容字节（不含 tag/length）
    QByteArray raw;   ///< 完整 TLV（含 tag/length）
    bool ok = false;
};

/// 从 data[pos,end) 读一个 DER 元素（长度规则与 BC.cs 一致：短式 / 1–3 字节长式）。
bool readDer(const QByteArray& data, qsizetype* pos, qsizetype end, DerElement* out,
             QString* error)
{
    if (!out || !pos) return fail(error, QStringLiteral("ABL DER 数据不完整。"));
    out->ok = false;
    if (*pos < 0 || *pos >= end || end > data.size()) {
        return fail(error, QStringLiteral("ABL DER 数据不完整。"));
    }
    const qsizetype start = *pos;
    const quint8 tag = static_cast<quint8>(data.at((*pos)++));
    if (*pos >= end) return fail(error, QStringLiteral("ABL DER 数据不完整。"));

    const quint8 first = static_cast<quint8>(data.at((*pos)++));
    qsizetype length = 0;
    if ((first & 0x80u) != 0) {
        const qsizetype count = first & 0x7Fu;
        if (count < 1 || count > 3) return fail(error, QStringLiteral("ABL DER 长度无效。"));
        if (*pos > end - count) return fail(error, QStringLiteral("ABL DER 数据不完整。"));
        if (static_cast<quint8>(data.at(*pos)) == 0) {
            return fail(error, QStringLiteral("ABL DER 长度无效。"));
        }
        length = 0;
        for (qsizetype i = 0; i < count; ++i) {
            length = length * 256 + static_cast<quint8>(data.at((*pos)++));
        }
        if (length < 128) return fail(error, QStringLiteral("ABL DER 长度非规范。"));
    } else {
        length = first;
    }
    if (length < 0 || *pos > end - length) {
        return fail(error, QStringLiteral("ABL DER 超出边界。"));
    }
    out->tag = tag;
    out->value = data.mid(*pos, length);
    out->raw = data.mid(start, *pos - start + length);
    out->ok = true;
    *pos += length;
    return true;
}

/// 读「整个 data 必须恰好是一个 SEQUENCE」。
bool readDerSequence(const QByteArray& data, DerElement* out, QString* error)
{
    qsizetype pos = 0;
    if (!readDer(data, &pos, data.size(), out, error)) return false;
    if (pos != data.size() || out->tag != 0x30) {
        return fail(error, QStringLiteral("ABL DER 序列无效。"));
    }
    return true;
}

// ── SHA-384（CNG）──────────────────────────────────────────────────────────

QByteArray sha384(const QByteArray& data)
{
    BCRYPT_ALG_HANDLE alg = nullptr;
    if (BCryptOpenAlgorithmProvider(&alg, BCRYPT_SHA384_ALGORITHM, nullptr, 0) != 0) return {};

    ULONG objectLength = 0;
    ULONG resultLength = 0;
    const bool objectOk =
        BCryptGetProperty(alg, BCRYPT_OBJECT_LENGTH, reinterpret_cast<PUCHAR>(&objectLength),
                          sizeof(objectLength), &resultLength, 0)
        == 0;
    QByteArray object;
    if (objectOk) object.resize(static_cast<qsizetype>(objectLength));

    BCRYPT_HASH_HANDLE hash = nullptr;
    const bool createOk =
        objectOk
        && BCryptCreateHash(alg, &hash, reinterpret_cast<PUCHAR>(object.data()), objectLength,
                            nullptr, 0, 0)
            == 0;

    QByteArray digest(48, '\0');
    bool ok = createOk;
    if (ok) {
        ok = BCryptHashData(hash, reinterpret_cast<PUCHAR>(const_cast<char*>(data.constData())),
                            static_cast<ULONG>(data.size()), 0)
            == 0;
    }
    if (ok) {
        ok = BCryptFinishHash(hash, reinterpret_cast<PUCHAR>(digest.data()), 48, 0) == 0;
    }
    if (hash) BCryptDestroyHash(hash);
    BCryptCloseAlgorithmProvider(alg, 0);
    if (!ok) return {};
    return digest;
}

// ── ECDSA 验签（CNG）───────────────────────────────────────────────────────

/// CNG ECC 公钥 blob：{u32le magic, u32le cbKey, X(cb), Y(cb)}。
bool ecdsaVerify(const QByteArray& eccPublicBlob, int coordinateBytes, const QByteArray& digest,
                 const QByteArray& signatureRaw, QString* error)
{
    if (digest.isEmpty()) return fail(error, QStringLiteral("ABL 原始签名校验失败。"));
    if (coordinateBytes != 32 && coordinateBytes != 48) {
        return fail(error, QStringLiteral("ABL ECC 曲线未适配。"));
    }
    LPCWSTR algorithm =
        coordinateBytes == 32 ? BCRYPT_ECDSA_P256_ALGORITHM : BCRYPT_ECDSA_P384_ALGORITHM;

    BCRYPT_ALG_HANDLE alg = nullptr;
    if (BCryptOpenAlgorithmProvider(&alg, algorithm, nullptr, 0) != 0) {
        return fail(error, QStringLiteral("ABL ECC 公钥算法不支持。"));
    }
    BCRYPT_KEY_HANDLE key = nullptr;
    const bool imported =
        BCryptImportKeyPair(alg, nullptr, BCRYPT_ECCPUBLIC_BLOB, &key,
                            reinterpret_cast<PUCHAR>(const_cast<char*>(eccPublicBlob.constData())),
                            static_cast<ULONG>(eccPublicBlob.size()), 0)
        == 0;
    bool ok = false;
    if (imported) {
        ok = BCryptVerifySignature(
                 key, nullptr, reinterpret_cast<PUCHAR>(const_cast<char*>(digest.constData())),
                 static_cast<ULONG>(digest.size()),
                 reinterpret_cast<PUCHAR>(const_cast<char*>(signatureRaw.constData())),
                 static_cast<ULONG>(signatureRaw.size()), 0)
            == 0;
        BCryptDestroyKey(key);
    }
    BCryptCloseAlgorithmProvider(alg, 0);
    if (!imported) return fail(error, QStringLiteral("ABL ECC 公钥结构无效。"));
    if (!ok) return fail(error, QStringLiteral("ABL 原始签名校验失败。"));
    return true;
}

/// 把 SubjectPublicKeyInfo（raw TLV）解成 CNG ECC 公钥 blob + 坐标长度。
bool parseSpki(const QByteArray& spki, QByteArray* blob, int* coordinateBytes, QString* error)
{
    DerElement sequence;
    if (!readDerSequence(spki, &sequence, error)) return false;

    qsizetype pos = 0;
    DerElement algorithmSeq;
    DerElement bitString;
    if (!readDer(sequence.value, &pos, sequence.value.size(), &algorithmSeq, error)) return false;
    if (algorithmSeq.tag != 0x30) return fail(error, QStringLiteral("ABL ECC 公钥结构无效。"));
    if (!readDer(sequence.value, &pos, sequence.value.size(), &bitString, error)) return false;
    if (pos != sequence.value.size() || bitString.tag != 0x03
        || bitString.value.size() < 2 || bitString.value.at(0) != '\0') {
        return fail(error, QStringLiteral("ABL ECC 公钥结构无效。"));
    }

    qsizetype algPos = 0;
    DerElement algorithmOid;
    DerElement curveOid;
    if (!readDer(algorithmSeq.value, &algPos, algorithmSeq.value.size(), &algorithmOid, error)) {
        return false;
    }
    if (!readDer(algorithmSeq.value, &algPos, algorithmSeq.value.size(), &curveOid, error)) {
        return false;
    }
    if (algPos != algorithmSeq.value.size() || algorithmOid.tag != 0x06
        || curveOid.tag != 0x06) {
        return fail(error, QStringLiteral("ABL ECC 公钥结构无效。"));
    }

    static const QByteArray kEcPublicKeyOid =
        QByteArray::fromHex("2A8648CE3D0201"); // 1.2.840.10045.2.1
    if (algorithmOid.value != kEcPublicKeyOid) {
        return fail(error, QStringLiteral("ABL ECC 公钥算法不支持。"));
    }

    static const QByteArray kSecp384r1Oid =
        QByteArray::fromHex("2B81040022"); // 1.3.132.0.34
    static const QByteArray kPrime256v1Oid =
        QByteArray::fromHex("2A8648CE3D030107"); // 1.2.840.10045.3.1.7
    int cb = 0;
    quint32 magic = 0;
    if (curveOid.value == kSecp384r1Oid) {
        cb = 48;
        magic = BCRYPT_ECDSA_PUBLIC_P384_MAGIC;
    } else if (curveOid.value == kPrime256v1Oid) {
        cb = 32;
        magic = BCRYPT_ECDSA_PUBLIC_P256_MAGIC;
    } else {
        return fail(error, QStringLiteral("ABL ECC 曲线未适配。"));
    }

    const QByteArray point = bitString.value.mid(1);
    if (point.size() != 1 + 2 * cb || static_cast<quint8>(point.at(0)) != 0x04) {
        return fail(error, QStringLiteral("ABL ECC 公钥长度不符。"));
    }

    QByteArray keyBlob(8 + 2 * cb, '\0');
    auto writeLe32 = [](char* out, quint32 value) {
        auto* p = reinterpret_cast<quint8*>(out);
        p[0] = static_cast<quint8>(value & 0xFFu);
        p[1] = static_cast<quint8>((value >> 8) & 0xFFu);
        p[2] = static_cast<quint8>((value >> 16) & 0xFFu);
        p[3] = static_cast<quint8>((value >> 24) & 0xFFu);
    };
    writeLe32(keyBlob.data(), magic);
    writeLe32(keyBlob.data() + 4, static_cast<quint32>(cb));
    std::memcpy(keyBlob.data() + 8, point.constData() + 1, static_cast<size_t>(2 * cb));

    if (blob) *blob = keyBlob;
    if (coordinateBytes) *coordinateBytes = cb;
    return true;
}

/// 把 DER ECDSA 签名（SEQ{INTEGER r, INTEGER s}）转成定长 r||s。
bool derSignatureToRaw(const QByteArray& derSignature, int coordinateBytes, QByteArray* raw,
                       QString* error)
{
    DerElement sequence;
    if (!readDerSequence(derSignature, &sequence, error)) {
        return fail(error, QStringLiteral("ABL ECDSA 签名无效。"));
    }
    QVector<DerElement> integers;
    qsizetype pos = 0;
    while (pos < sequence.value.size()) {
        DerElement element;
        if (!readDer(sequence.value, &pos, sequence.value.size(), &element, error)) return false;
        integers.append(element);
    }
    if (integers.size() != 2) return fail(error, QStringLiteral("ABL ECDSA 签名无效。"));

    QByteArray out(2 * coordinateBytes, '\0');
    for (int index = 0; index < 2; ++index) {
        if (integers.at(index).tag != 0x02) {
            return fail(error, QStringLiteral("ABL ECDSA 签名无效。"));
        }
        QByteArray value = integers.at(index).value;
        if (value.isEmpty() || (static_cast<quint8>(value.at(0)) & 0x80u) != 0) {
            return fail(error, QStringLiteral("ABL ECDSA 整数无效。"));
        }
        if (value.size() > 1 && static_cast<quint8>(value.at(0)) == 0) {
            if ((static_cast<quint8>(value.at(1)) & 0x80u) == 0) {
                return fail(error, QStringLiteral("ABL ECDSA 整数非规范。"));
            }
            value = value.mid(1);
        }
        if (value.size() > coordinateBytes) {
            return fail(error, QStringLiteral("ABL ECDSA 整数过长。"));
        }
        const qsizetype offset = (index + 1) * coordinateBytes - value.size();
        std::memcpy(out.data() + offset, value.constData(), static_cast<size_t>(value.size()));
    }
    if (raw) *raw = out;
    return true;
}

// ── X.509 证书（只取做链校验需要的字段）────────────────────────────────────

struct Certificate {
    QByteArray raw;
    QByteArray tbsRaw;
    QByteArray issuerRaw;
    QByteArray subjectRaw;
    QByteArray spkiRaw;
    QByteArray signatureRaw; ///< BIT STRING 内容去掉 unused-bits 字节
    QByteArray signatureAlgorithmOid;
};

bool parseCertificate(const QByteArray& der, Certificate* out, QString* error)
{
    DerElement certificate;
    if (!readDerSequence(der, &certificate, error)) {
        return fail(error, QStringLiteral("ABL 证书结构无效。"));
    }
    qsizetype pos = 0;
    DerElement tbs;
    DerElement signatureAlgorithm;
    DerElement signature;
    if (!readDer(certificate.value, &pos, certificate.value.size(), &tbs, error)) return false;
    if (!readDer(certificate.value, &pos, certificate.value.size(), &signatureAlgorithm, error)) {
        return false;
    }
    if (!readDer(certificate.value, &pos, certificate.value.size(), &signature, error)) return false;
    if (pos != certificate.value.size() || tbs.tag != 0x30 || signatureAlgorithm.tag != 0x30
        || signature.tag != 0x03 || signature.value.size() < 2
        || signature.value.at(0) != '\0') {
        return fail(error, QStringLiteral("ABL 证书结构无效。"));
    }

    qsizetype algPos = 0;
    DerElement signatureAlgorithmOid;
    if (!readDer(signatureAlgorithm.value, &algPos, signatureAlgorithm.value.size(),
                 &signatureAlgorithmOid, error)) {
        return false;
    }
    if (algPos != signatureAlgorithm.value.size() || signatureAlgorithmOid.tag != 0x06) {
        return fail(error, QStringLiteral("ABL 证书签名算法无效。"));
    }

    QVector<DerElement> tbsChildren;
    qsizetype tbsPos = 0;
    while (tbsPos < tbs.value.size()) {
        DerElement element;
        if (!readDer(tbs.value, &tbsPos, tbs.value.size(), &element, error)) return false;
        tbsChildren.append(element);
    }
    const int versionOffset = (!tbsChildren.isEmpty() && tbsChildren.first().tag == 0xA0) ? 1 : 0;
    if (tbsChildren.size() < versionOffset + 6) {
        return fail(error, QStringLiteral("ABL 证书结构无效。"));
    }

    out->raw = der;
    out->tbsRaw = tbs.raw;
    out->issuerRaw = tbsChildren.at(versionOffset + 2).raw;
    out->subjectRaw = tbsChildren.at(versionOffset + 4).raw;
    out->spkiRaw = tbsChildren.at(versionOffset + 5).raw;
    out->signatureRaw = signature.value.mid(1);
    out->signatureAlgorithmOid = signatureAlgorithmOid.value;
    return true;
}

bool hashAlgorithmFromOid(const QByteArray& oid, bool* useSha384, QString* error)
{
    static const QByteArray kEcdsaWithSha384 =
        QByteArray::fromHex("2A8648CE3D040303"); // 1.2.840.10045.4.3.3
    static const QByteArray kEcdsaWithSha256 =
        QByteArray::fromHex("2A8648CE3D040302"); // 1.2.840.10045.4.3.2
    if (oid == kEcdsaWithSha384) {
        if (useSha384) *useSha384 = true;
        return true;
    }
    if (oid == kEcdsaWithSha256) {
        if (useSha384) *useSha384 = false;
        return true;
    }
    return fail(error, QStringLiteral("ABL 证书签名算法未适配。"));
}

/// 用 parent 证书的公钥验证 child 证书的签名（issuer/subject 已由调用方比较）。
bool verifyCertificateSignature(const Certificate& child, const Certificate& parent,
                                QString* error)
{
    QByteArray parentBlob;
    int coordinateBytes = 0;
    if (!parseSpki(parent.spkiRaw, &parentBlob, &coordinateBytes, error)) return false;

    bool useSha384 = true;
    if (!hashAlgorithmFromOid(child.signatureAlgorithmOid, &useSha384, error)) return false;

    const QByteArray digest =
        useSha384 ? sha384(child.tbsRaw) : kc::crypto::sha256(child.tbsRaw);
    QByteArray signature;
    if (!derSignatureToRaw(child.signatureRaw, coordinateBytes, &signature, error)) return false;
    return ecdsaVerify(parentBlob, coordinateBytes, digest, signature, error);
}

} // namespace

bool parseAblContainer(const QByteArray& image, AblContainer* out, QString* error)
{
    if (error) error->clear();
    if (out) *out = AblContainer{};

    const QString structureMessage = QStringLiteral("ABL 不属于已核验的 ELF32 三段格式。");
    if (image.size() != kAblSize) return fail(error, structureMessage);
    static const char kElfMagic[7] = { 0x7F, 'E', 'L', 'F', 1, 1, 1 };
    if (std::memcmp(image.constData(), kElfMagic, sizeof(kElfMagic)) != 0) {
        return fail(error, structureMessage);
    }
    if (readU32Le(image, 28) != 52 || readU16Le(image, 42) != 32
        || readU16Le(image, 44) != 3) {
        return fail(error, structureMessage);
    }

    // 3 个程序头 × 8 个 u32（小端）。
    quint32 ph[3][8] = {};
    for (int index = 0; index < 3; ++index) {
        const qsizetype base = 52 + index * 32;
        for (int word = 0; word < 8; ++word) {
            ph[index][word] = readU32Le(image, base + word * 4);
        }
    }

    const QString layoutMessage = QStringLiteral("ABL 平台段布局未适配。");
    if (ph[0][0] != 0 || ph[0][1] != 0 || ph[0][4] != 148 || ph[0][6] != 117440512u) {
        return fail(error, layoutMessage);
    }
    if (ph[1][0] != 1 || ph[1][1] != 4096 || ph[1][2] != 2678063104u
        || ph[1][3] != 2678063104u || ph[1][4] != ph[1][5] || ph[1][4] == 0
        || ph[1][6] != 7 || ph[1][7] != 4096) {
        return fail(error, layoutMessage);
    }
    if (ph[2][0] != 0 || ph[2][6] != 33554432u || (ph[2][1] % 4096u) != 0
        || static_cast<quint64>(ph[1][1]) + ph[1][4] > static_cast<quint64>(ph[2][1])) {
        return fail(error, layoutMessage);
    }

    const qsizetype a2 = static_cast<qsizetype>(ph[2][1]);
    const qsizetype num = a2 + static_cast<qsizetype>(ph[2][4]);
    if (a2 < 0 || num > image.size()) return fail(error, layoutMessage);

    // 签名元数据 10 个 u32。
    quint32 header[10] = {};
    for (int index = 0; index < 10; ++index) {
        header[index] = readU32Le(image, a2 + index * 4);
    }
    if (header[0] != 0 || header[1] != 7 || header[2] != 24 || header[3] != 0
        || header[4] != 224 || header[5] != 144 || header[6] != 0 || header[7] != 0
        || header[8] < 72 || header[8] > 128 || header[9] > 65536) {
        return fail(error, QStringLiteral("ABL 签名元数据格式未适配。"));
    }

    const qsizetype num2 =
        a2 + 40 + static_cast<qsizetype>(header[2]) + static_cast<qsizetype>(header[3])
        + static_cast<qsizetype>(header[4]);
    const qsizetype num3 = num2 + kAblSignatureTableBytes;
    const qsizetype num4 = num3 + static_cast<qsizetype>(header[8]);
    if (num4 + static_cast<qsizetype>(header[9]) != num
        || !allZero(image, num, image.size())) {
        return fail(error, QStringLiteral("ABL 签名区或分区填充无效。"));
    }
    if (num4 > num || num2 > num3 || num3 > num4) {
        return fail(error, QStringLiteral("ABL 签名区或分区填充无效。"));
    }

    // 哈希表：ELF 头 148B / 载荷 / 占位。
    if (image.mid(num2, 48) != sha384(image.left(kAblHeaderHashedBytes))) {
        return fail(error, QStringLiteral("ABL ELF 头哈希不符。"));
    }
    const qsizetype payloadBytes = static_cast<qsizetype>(ph[1][4]);
    if (image.mid(num2 + 48, 48)
        != sha384(image.mid(kAblPayloadOffset, payloadBytes))) {
        return fail(error, QStringLiteral("ABL 载荷哈希不符。"));
    }
    if (!allZero(image, num2 + 96, num2 + 144)) {
        return fail(error, QStringLiteral("ABL 哈希段占位不符。"));
    }

    // ECDSA 签名区：一个 DER SEQUENCE，其后到 num4 全 0。
    qsizetype signaturePos = num3;
    DerElement payloadSignature;
    if (!readDer(image, &signaturePos, num4, &payloadSignature, error)
        || payloadSignature.tag != 0x30 || !allZero(image, signaturePos, num4)) {
        return fail(error, QStringLiteral("ABL 签名填充无效。"));
    }

    // 证书链：3 个 DER SEQUENCE，其后到 num 全 0xFF。
    QVector<QByteArray> certificatesRaw;
    qsizetype certificatePos = num4;
    for (int index = 0; index < 3; ++index) {
        DerElement certificate;
        if (!readDer(image, &certificatePos, num, &certificate, error)
            || certificate.tag != 0x30) {
            return fail(error, QStringLiteral("ABL 证书链格式无效。"));
        }
        certificatesRaw.append(certificate.raw);
    }
    if (!allBytes(image, certificatePos, num, static_cast<char>(0xFF))) {
        return fail(error, QStringLiteral("ABL 证书链填充无效。"));
    }

    // 证书链：issuer/subject 逐字节相等 + 用父证书公钥验证子证书签名。
    QVector<Certificate> certificates;
    for (const QByteArray& raw : certificatesRaw) {
        Certificate certificate;
        if (!parseCertificate(raw, &certificate, error)) return false;
        certificates.append(certificate);
    }
    for (int index = 0; index < 3; ++index) {
        const Certificate& child = certificates.at(index);
        const Certificate& parent = certificates.at(index == 2 ? 2 : index + 1);
        if (child.issuerRaw != parent.subjectRaw) {
            return fail(error, QStringLiteral("ABL 证书颁发者不匹配。"));
        }
        if (!verifyCertificateSignature(child, parent, error)) return false;
    }

    // 叶证书（cert0）对平台元数据 + 哈希表做 ECDSA/SHA-384 验签。
    {
        Certificate& leaf = certificates.first();
        QByteArray leafBlob;
        int coordinateBytes = 0;
        if (!parseSpki(leaf.spkiRaw, &leafBlob, &coordinateBytes, error)) return false;
        const QByteArray digest =
            sha384(image.mid(a2, num3 - a2));
        QByteArray signature;
        if (!derSignatureToRaw(payloadSignature.raw, coordinateBytes, &signature, error)) {
            return false;
        }
        if (!ecdsaVerify(leafBlob, coordinateBytes, digest, signature, error)) return false;
    }

    if (out) {
        out->valid = true;
        out->header = image.left(52);
        out->metadata = image.mid(a2, num2 - a2);
        out->certificates = certificatesRaw;
    }
    return true;
}

bool proveAblSamePlatform(const QByteArray& deviceAbl, const QByteArray& testAbl, QString* error)
{
    if (error) error->clear();
    AblContainer device;
    AblContainer reference;
    if (!parseAblContainer(deviceAbl, &device, error)) return false;
    if (!parseAblContainer(testAbl, &reference, error)) return false;

    if (device.header != reference.header) {
        return fail(error, QStringLiteral("ABL ELF 平台头与配套引导不一致。"));
    }
    if (device.metadata != reference.metadata) {
        return fail(error, QStringLiteral("ABL 签名平台/回滚元数据与配套引导不一致。"));
    }
    if (device.certificates.size() != 3 || reference.certificates.size() != 3) {
        return fail(error, QStringLiteral("ABL 证书链格式无效。"));
    }
    if (device.certificates.at(1) != reference.certificates.at(1)) {
        return fail(error, QStringLiteral("ABL 中间证书不属于已核验平台。"));
    }
    if (device.certificates.at(2) != reference.certificates.at(2)) {
        return fail(error, QStringLiteral("ABL 根证书不属于已核验平台。"));
    }
    return true;
}

} // namespace kc::root
