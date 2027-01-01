#include "kc/root/avb/Avb.h"

#include "kc/security/Sha256.h"

#include <QSet>
#include <QtGlobal>

#include <algorithm>

#ifdef Q_OS_WIN
#  include <windows.h>
#  include <bcrypt.h>
#else
#  error "kc::root::Avb 目前只实现了 Windows CNG 后端（本工程只出 Windows 产物）"
#endif

// ─────────────────────────────────────────────────────────────────────────────
//  AVB vbmeta 解析 / 验签 / hash 描述符重算 / 重签。
//
//  权威规范：docs/root/SPEC-AVB.md。要点（全部与 C# Bg/Bo 行为逐条对齐）：
//    · vbmeta = Header(256) + Auth + Aux + Tail，**所有多字节字段大端**；
//    · Header: auth_size@12, aux_size@20, algorithm@28, hash@32/40, sig@48/56,
//      public_key@64/72, public_key_metadata@80/88, descriptors@96/104,
//      rollback_index@112, flags@120, rollback_index_location@124, release@128；
//    · 公钥 blob = u32BE(bits) + u32BE(n0inv) + n(bits/8) + rr(bits/8)；
//    · 重签 = SHA256(Header‖Aux) 写 Auth[hash_offset]，RSA PKCS#1 v1.5 SHA-256 写
//      Auth[signature_offset]；Header 其它字段一律不动；
//    · hash 描述符 digest = SHA256(salt ‖ 内容[0..image_size])。
// ─────────────────────────────────────────────────────────────────────────────

namespace kc::root {
namespace {

constexpr qsizetype kHeaderSize = 256;
constexpr quint64 kMaxAuthBlockSize = 4096;
constexpr quint64 kMaxAuxBlockSize = 1048576;

/// AOSP 测试公钥 blob 的 SHA256（SPEC-AVB §0.3 / §1.4）。
constexpr char kTestKeySha256[] = "7728e30f50bfa5cea165f473175a08803f6a8346642b5aa10913e9d9e6defef6";

quint8 byteAt(const QByteArray& data, qsizetype offset)
{
    return static_cast<quint8>(static_cast<unsigned char>(data.at(offset)));
}

bool readBe32(const QByteArray& data, qsizetype offset, quint32* value)
{
    if (offset < 0 || offset + 4 > data.size())
        return false;
    *value = (static_cast<quint32>(byteAt(data, offset)) << 24)
        | (static_cast<quint32>(byteAt(data, offset + 1)) << 16)
        | (static_cast<quint32>(byteAt(data, offset + 2)) << 8)
        | static_cast<quint32>(byteAt(data, offset + 3));
    return true;
}

bool readBe64(const QByteArray& data, qsizetype offset, quint64* value)
{
    if (offset < 0 || offset + 8 > data.size())
        return false;
    quint64 v = 0;
    for (int i = 0; i < 8; ++i)
        v = (v << 8) | static_cast<quint64>(byteAt(data, offset + i));
    *value = v;
    return true;
}

void writeBe32(QByteArray* data, qsizetype offset, quint32 value)
{
    for (int i = 0; i < 4; ++i)
        (*data)[offset + i] = static_cast<char>((value >> (24 - 8 * i)) & 0xFFu);
}

void writeBe64(QByteArray* data, qsizetype offset, quint64 value)
{
    for (int i = 0; i < 8; ++i)
        (*data)[offset + i] = static_cast<char>((value >> (56 - 8 * i)) & 0xFFu);
}

QString hexLower(const QByteArray& data)
{
    return QString::fromLatin1(data.toHex());
}

bool sha256Bytes(const QByteArray& data, QByteArray* digest)
{
    const QByteArray value = kc::crypto::sha256(data);
    if (value.size() != 32)
        return false;
    *digest = value;
    return true;
}

// ── 大整数（32 位 limb，小端 limb 顺序）──
// 只用于构造 AVB 公钥 blob 的 n0inv / rr：n 为 4096 位（128 limbs）。
using Limbs = QVector<quint32>;

Limbs limbsFromBigEndian(const QByteArray& bigEndian)
{
    const qsizetype count = (bigEndian.size() + 3) / 4;
    Limbs limbs(count, 0);
    for (qsizetype i = 0; i < bigEndian.size(); ++i) {
        const quint32 byte = static_cast<quint32>(byteAt(bigEndian, bigEndian.size() - 1 - i));
        limbs[i / 4] |= byte << ((i % 4) * 8);
    }
    return limbs;
}

QByteArray limbsToBigEndian(const Limbs& limbs, qsizetype bytes)
{
    QByteArray out(bytes, '\0');
    for (qsizetype i = 0; i < bytes; ++i) {
        const quint32 limb = limbs[static_cast<qsizetype>(i / 4)];
        out[bytes - 1 - i] = static_cast<char>((limb >> ((i % 4) * 8)) & 0xFFu);
    }
    return out;
}

int compareLimbs(const Limbs& a, const Limbs& b)
{
    const qsizetype count = std::max(a.size(), b.size());
    for (qsizetype i = count - 1; i >= 0; --i) {
        const quint32 av = i < a.size() ? a[i] : 0;
        const quint32 bv = i < b.size() ? b[i] : 0;
        if (av != bv)
            return av < bv ? -1 : 1;
    }
    return 0;
}

/// value = (value * 2) mod n；要求 value < n。每次只可能多进 1 位，够一次减法。
void doubleModulo(Limbs* value, const Limbs& modulus)
{
    QVector<quint32> doubled(static_cast<qsizetype>(modulus.size()) + 1, 0);
    quint64 carry = 0;
    for (qsizetype i = 0; i < value->size(); ++i) {
        const quint64 current = (static_cast<quint64>((*value)[i]) << 1) | carry;
        doubled[i] = static_cast<quint32>(current & 0xFFFFFFFFu);
        carry = current >> 32;
    }
    doubled[modulus.size()] = static_cast<quint32>(carry & 0x1u);
    const bool carrySet = doubled[modulus.size()] != 0;
    doubled.resize(modulus.size());
    if (carrySet || compareLimbs(doubled, modulus) >= 0) {
        quint64 borrow = 0;
        for (qsizetype i = 0; i < modulus.size(); ++i) {
            const qint64 current = static_cast<qint64>(doubled[i])
                - static_cast<qint64>(modulus[i]) - static_cast<qint64>(borrow);
            if (current < 0) {
                doubled[i] = static_cast<quint32>(current + (Q_INT64_C(1) << 32));
                borrow = 1;
            } else {
                doubled[i] = static_cast<quint32>(current);
                borrow = 0;
            }
        }
    }
    value->resize(modulus.size());
    for (qsizetype i = 0; i < modulus.size(); ++i)
        (*value)[i] = doubled[i];
}

bool rsaVerifyPkcs1Sha256(const QByteArray& modulusBigEndian, const QByteArray& digest,
                          const QByteArray& signature, QString* error)
{
#ifdef Q_OS_WIN
    if (modulusBigEndian.isEmpty() || digest.size() != 32 || signature.isEmpty()) {
        if (error != nullptr)
            *error = QStringLiteral("AVB RSA 签名无效");
        return false;
    }
    static constexpr quint8 kExponentBytes[] = {0x01, 0x00, 0x01};

    BCRYPT_RSAKEY_BLOB header = {};
    header.Magic = BCRYPT_RSAPUBLIC_MAGIC;
    header.BitLength = static_cast<ULONG>(modulusBigEndian.size() * 8);
    header.cbPublicExp = 3;
    header.cbModulus = static_cast<ULONG>(modulusBigEndian.size());
    QByteArray blob(reinterpret_cast<const char*>(&header), sizeof(header));
    blob.append(reinterpret_cast<const char*>(kExponentBytes), 3);
    blob.append(modulusBigEndian);

    BCRYPT_ALG_HANDLE alg = nullptr;
    BCRYPT_KEY_HANDLE key = nullptr;
    bool ok = false;
    NTSTATUS status = BCryptOpenAlgorithmProvider(&alg, BCRYPT_RSA_ALGORITHM, nullptr, 0);
    if (status >= 0) {
        status = BCryptImportKeyPair(alg, nullptr, BCRYPT_RSAPUBLIC_BLOB, &key,
                                     reinterpret_cast<PUCHAR>(blob.data()),
                                     static_cast<ULONG>(blob.size()), 0);
    }
    if (status >= 0) {
        BCRYPT_PKCS1_PADDING_INFO padding = {};
        padding.pszAlgId = BCRYPT_SHA256_ALGORITHM;
        status = BCryptVerifySignature(key, &padding,
                                       reinterpret_cast<PUCHAR>(const_cast<char*>(digest.constData())),
                                       static_cast<ULONG>(digest.size()),
                                       reinterpret_cast<PUCHAR>(const_cast<char*>(signature.constData())),
                                       static_cast<ULONG>(signature.size()), BCRYPT_PAD_PKCS1);
        ok = status >= 0;
    }
    if (key != nullptr)
        BCryptDestroyKey(key);
    if (alg != nullptr)
        BCryptCloseAlgorithmProvider(alg, 0);
    if (!ok && error != nullptr)
        *error = QStringLiteral("AVB RSA 签名无效");
    return ok;
#else
    Q_UNUSED(modulusBigEndian);
    Q_UNUSED(digest);
    Q_UNUSED(signature);
    if (error != nullptr)
        *error = QStringLiteral("AVB RSA 签名无效");
    return false;
#endif
}

/// 解析 vbmeta 头（不落到 Avb::parse，因为 parse 还要处理 footer 包装）。
bool parseVbmetaHeader(const QByteArray& vbmeta, VbmetaInfo* info, QString* error)
{
    if (vbmeta.size() < kHeaderSize) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 镜像过短");
        return false;
    }
    if (!vbmeta.startsWith("AVB0")) {
        if (error != nullptr)
            *error = QStringLiteral("缺少 AVB 头");
        return false;
    }
    quint64 authSize = 0;
    quint64 auxSize = 0;
    if (!readBe64(vbmeta, 12, &authSize) || !readBe64(vbmeta, 20, &auxSize)) {
        if (error != nullptr)
            *error = QStringLiteral("缺少 AVB 头");
        return false;
    }
    if (authSize > kMaxAuthBlockSize || auxSize > kMaxAuxBlockSize
        || static_cast<quint64>(kHeaderSize) + authSize + auxSize
            > static_cast<quint64>(vbmeta.size())) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 区域无效");
        return false;
    }

    VbmetaInfo parsed;
    parsed.valid = true;
    parsed.authBlockSize = authSize;
    parsed.auxBlockSize = auxSize;
    quint32 algorithm = 0;
    if (!readBe32(vbmeta, 28, &algorithm)) {
        if (error != nullptr)
            *error = QStringLiteral("缺少 AVB 头");
        return false;
    }
    parsed.algorithmType = algorithm;
    if (!readBe64(vbmeta, 32, &parsed.hashOffset)
        || !readBe64(vbmeta, 40, &parsed.hashSize)
        || !readBe64(vbmeta, 48, &parsed.signatureOffset)
        || !readBe64(vbmeta, 56, &parsed.signatureSize)
        || !readBe64(vbmeta, 64, &parsed.publicKeyOffset)
        || !readBe64(vbmeta, 72, &parsed.publicKeySize)
        || !readBe64(vbmeta, 96, &parsed.descriptorsOffset)
        || !readBe64(vbmeta, 104, &parsed.descriptorsSize)) {
        if (error != nullptr)
            *error = QStringLiteral("缺少 AVB 头");
        return false;
    }
    *info = parsed;
    return true;
}

struct DescriptorView
{
    quint64 tag = 0;
    qsizetype at = 0; ///< 相对 vbmeta 起点
    quint64 numBytesFollowing = 0;
    quint32 nameLength = 0;
    qsizetype nameOffset = 0;
};

bool collectDescriptors(const QByteArray& vbmeta, const VbmetaInfo& info,
                        QVector<DescriptorView>* out, QString* error)
{
    out->clear();
    const quint64 auxStart = static_cast<quint64>(kHeaderSize) + info.authBlockSize;
    if (info.descriptorsOffset > info.auxBlockSize
        || info.descriptorsSize > info.auxBlockSize - info.descriptorsOffset) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 描述符越界");
        return false;
    }
    const qint64 begin = static_cast<qint64>(auxStart + info.descriptorsOffset);
    const qint64 end = begin + static_cast<qint64>(info.descriptorsSize);
    if (begin < 0 || end > vbmeta.size()) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 描述符越界");
        return false;
    }
    qint64 cursor = begin;
    while (cursor < end) {
        if (cursor + 16 > end) {
            if (error != nullptr)
                *error = QStringLiteral("AVB 描述符无效");
            return false;
        }
        quint64 tag = 0;
        quint64 following = 0;
        if (!readBe64(vbmeta, static_cast<qsizetype>(cursor), &tag)
            || !readBe64(vbmeta, static_cast<qsizetype>(cursor) + 8, &following)) {
            if (error != nullptr)
                *error = QStringLiteral("AVB 描述符无效");
            return false;
        }
        if ((following % 8) != 0
            || following > static_cast<quint64>(end - cursor - 16)) {
            if (error != nullptr)
                *error = QStringLiteral("AVB 描述符无效");
            return false;
        }
        DescriptorView view;
        view.tag = tag;
        view.at = static_cast<qsizetype>(cursor);
        view.numBytesFollowing = following;
        if (tag == 2 || tag == 4) {
            quint32 nameLength = 0;
            const qsizetype nameLengthOffset = view.at + (tag == 2 ? 56 : 20);
            const qsizetype nameOffset = view.at + (tag == 2 ? 132 : 92);
            if (!readBe32(vbmeta, nameLengthOffset, &nameLength)) {
                if (error != nullptr)
                    *error = QStringLiteral("AVB 描述符无效");
                return false;
            }
            if (static_cast<quint64>(nameOffset - view.at + static_cast<qint64>(nameLength))
                > 16 + following) {
                if (error != nullptr)
                    *error = QStringLiteral("AVB 描述符无效");
                return false;
            }
            view.nameLength = nameLength;
            view.nameOffset = nameOffset;
        }
        out->append(view);
        cursor += 16 + static_cast<qint64>(following);
    }
    if (cursor != end) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 描述符长度无效");
        return false;
    }
    return true;
}

QString descriptorName(const QByteArray& vbmeta, const DescriptorView& view)
{
    if (view.nameLength == 0)
        return {};
    return QString::fromUtf8(vbmeta.constData() + view.nameOffset,
                              static_cast<int>(view.nameLength));
}

} // namespace

bool Avb::parse(const QByteArray& data, VbmetaInfo* info, QByteArray* vbmeta, QString* error)
{
    if (info == nullptr || vbmeta == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 解析参数为空。");
        return false;
    }
    *info = VbmetaInfo();
    vbmeta->clear();

    QByteArray raw;
    if (data.startsWith("AVB0")) {
        raw = data;
    } else {
        if (data.size() < 64) {
            if (error != nullptr)
                *error = QStringLiteral("AVB 镜像过短");
            return false;
        }
        const QByteArray footer = data.right(64);
        if (!footer.startsWith("AVBf")) {
            if (error != nullptr)
                *error = QStringLiteral("缺少 AVB footer");
            return false;
        }
        quint64 vbmetaOffset = 0;
        quint64 vbmetaSize = 0;
        if (!readBe64(footer, 20, &vbmetaOffset) || !readBe64(footer, 28, &vbmetaSize)) {
            if (error != nullptr)
                *error = QStringLiteral("AVB footer 范围错误");
            return false;
        }
        if (vbmetaSize < static_cast<quint64>(kHeaderSize)
            || vbmetaOffset > static_cast<quint64>(data.size()) - 64
            || vbmetaSize > static_cast<quint64>(data.size()) - 64 - vbmetaOffset) {
            if (error != nullptr)
                *error = QStringLiteral("AVB footer 范围错误");
            return false;
        }
        raw = data.mid(static_cast<qsizetype>(vbmetaOffset), static_cast<qsizetype>(vbmetaSize));
        if (!raw.startsWith("AVB0")) {
            if (error != nullptr)
                *error = QStringLiteral("AVB 头无效");
            return false;
        }
    }

    VbmetaInfo parsed;
    if (!parseVbmetaHeader(raw, &parsed, error))
        return false;
    *info = parsed;
    *vbmeta = raw;
    return true;
}

bool Avb::publicKeyBlob(const QByteArray& vbmeta, QByteArray* blob, QString* error)
{
    if (blob == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 解析参数为空。");
        return false;
    }
    blob->clear();
    VbmetaInfo info;
    QByteArray raw;
    if (!parse(vbmeta, &info, &raw, error))
        return false;
    if (info.publicKeySize == 0
        || info.publicKeyOffset > info.auxBlockSize
        || info.publicKeySize > info.auxBlockSize - info.publicKeyOffset) {
        if (error != nullptr)
            *error = QStringLiteral("AVB RSA 公钥格式错误");
        return false;
    }
    const quint64 absolute = static_cast<quint64>(kHeaderSize) + info.authBlockSize
        + info.publicKeyOffset;
    if (absolute > static_cast<quint64>(raw.size())
        || info.publicKeySize > static_cast<quint64>(raw.size()) - absolute) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 数据越界");
        return false;
    }
    *blob = raw.mid(static_cast<qsizetype>(absolute), static_cast<qsizetype>(info.publicKeySize));
    return true;
}

QString Avb::publicKeySha256(const QByteArray& blob)
{
    if (blob.isEmpty())
        return {};
    const QByteArray digest = kc::crypto::sha256(blob);
    if (digest.size() != 32)
        return {};
    return hexLower(digest);
}

bool Avb::verifySignature(const QByteArray& vbmeta, const QString& expectedKeySha256,
                          QString* error)
{
    VbmetaInfo info;
    QByteArray raw;
    if (!parse(vbmeta, &info, &raw, error))
        return false;

    if (info.algorithmType != 1 && info.algorithmType != 2) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 格式不支持");
        return false;
    }

    QByteArray blob;
    if (!publicKeyBlob(raw, &blob, error))
        return false;
    if (!expectedKeySha256.isEmpty()
        && publicKeySha256(blob).compare(expectedKeySha256, Qt::CaseInsensitive) != 0) {
        if (error != nullptr)
            *error = QStringLiteral("启动链公钥不匹配");
        return false;
    }
    quint32 bits = 0;
    if (blob.size() < 8 || !readBe32(blob, 0, &bits)
        || (bits != 2048 && bits != 4096)) {
        if (error != nullptr)
            *error = QStringLiteral("AVB RSA 公钥格式错误");
        return false;
    }
    const qsizetype modulusBytes = static_cast<qsizetype>(bits / 8);
    if (blob.size() != 8 + 2 * modulusBytes
        || (info.algorithmType == 1 && bits != 2048)
        || (info.algorithmType == 2 && bits != 4096)) {
        if (error != nullptr)
            *error = QStringLiteral("AVB RSA 公钥格式错误");
        return false;
    }
    if (info.hashSize != 32 || info.signatureSize != static_cast<quint64>(modulusBytes)) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 摘要不一致");
        return false;
    }

    const quint64 auxStart = static_cast<quint64>(kHeaderSize) + info.authBlockSize;
    QByteArray computed;
    if (!sha256Bytes(raw.left(kHeaderSize) + raw.mid(static_cast<qsizetype>(auxStart),
                                                     static_cast<qsizetype>(info.auxBlockSize)),
                     &computed)) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 摘要不一致");
        return false;
    }
    if (info.hashOffset > info.authBlockSize
        || static_cast<quint64>(kHeaderSize) + info.hashOffset + 32 > static_cast<quint64>(raw.size())) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 摘要不一致");
        return false;
    }
    const QByteArray stored = raw.mid(
        static_cast<qsizetype>(static_cast<quint64>(kHeaderSize) + info.hashOffset), 32);
    if (stored != computed) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 摘要不一致");
        return false;
    }

    if (info.signatureOffset > info.authBlockSize
        || static_cast<quint64>(kHeaderSize) + info.signatureOffset + info.signatureSize
            > static_cast<quint64>(raw.size())) {
        if (error != nullptr)
            *error = QStringLiteral("AVB RSA 签名无效");
        return false;
    }
    const QByteArray signature = raw.mid(
        static_cast<qsizetype>(static_cast<quint64>(kHeaderSize) + info.signatureOffset),
        static_cast<qsizetype>(info.signatureSize));
    return rsaVerifyPkcs1Sha256(blob.mid(8, modulusBytes), computed, signature, error);
}

bool Avb::descriptors(const QByteArray& vbmeta, QVector<AvbDescriptor>* out, QString* error)
{
    if (out == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 解析参数为空。");
        return false;
    }
    out->clear();
    VbmetaInfo info;
    QByteArray raw;
    if (!parse(vbmeta, &info, &raw, error))
        return false;
    QVector<DescriptorView> views;
    if (!collectDescriptors(raw, info, &views, error))
        return false;
    out->reserve(views.size());
    for (const DescriptorView& view : views) {
        AvbDescriptor descriptor;
        descriptor.tag = view.tag;
        descriptor.numBytesFollowing = view.numBytesFollowing;
        descriptor.offset = view.at;
        if (view.tag == 2 || view.tag == 4)
            descriptor.partitionName = descriptorName(raw, view);
        out->append(descriptor);
    }
    return true;
}

bool Avb::verifyHashDescriptor(const QByteArray& vbmeta, const QString& partition,
                               const QByteArray& content, QString* error)
{
    VbmetaInfo info;
    QByteArray raw;
    if (!parse(vbmeta, &info, &raw, error))
        return false;
    QVector<DescriptorView> views;
    if (!collectDescriptors(raw, info, &views, error))
        return false;

    for (const DescriptorView& view : views) {
        if (view.tag != 2 || descriptorName(raw, view) != partition)
            continue;

        QByteArray algorithm = raw.mid(view.at + 24, 32);
        while (!algorithm.isEmpty() && algorithm.endsWith('\0'))
            algorithm.chop(1);
        quint32 saltLength = 0;
        quint32 digestLength = 0;
        quint64 imageSize = 0;
        if (!readBe32(raw, view.at + 60, &saltLength)
            || !readBe32(raw, view.at + 64, &digestLength)
            || !readBe64(raw, view.at + 16, &imageSize)) {
            if (error != nullptr)
                *error = QStringLiteral("不支持的启动链哈希描述符");
            return false;
        }
        if (algorithm != QByteArrayLiteral("sha256") || digestLength != 32) {
            if (error != nullptr)
                *error = QStringLiteral("不支持的启动链哈希描述符");
            return false;
        }
        if (imageSize == 0 || imageSize > static_cast<quint64>(content.size())) {
            if (error != nullptr)
                *error = QStringLiteral("启动镜像过短：") + partition;
            return false;
        }
        const qsizetype saltOffset = view.nameOffset + static_cast<qsizetype>(view.nameLength);
        const qsizetype digestOffset = saltOffset + static_cast<qsizetype>(saltLength);
        const quint64 descriptorEnd = 16 + view.numBytesFollowing;
        if (static_cast<quint64>(digestOffset - view.at) + digestLength > descriptorEnd) {
            if (error != nullptr)
                *error = QStringLiteral("AVB 描述符无效");
            return false;
        }
        const QByteArray salt = raw.mid(saltOffset, static_cast<qsizetype>(saltLength));
        const QByteArray expected = raw.mid(digestOffset, static_cast<qsizetype>(digestLength));
        const QByteArray digest = kc::crypto::sha256(
            salt + content.left(static_cast<qsizetype>(imageSize)));
        if (digest.size() != 32 || digest != expected) {
            if (error != nullptr)
                *error = QStringLiteral("整包 AVB 哈希与基准不一致：") + partition;
            return false;
        }
        return true;
    }

    if (error != nullptr)
        *error = QStringLiteral("缺少 hash 描述符：") + partition;
    return false;
}

bool Avb::rebuildSigned(const QByteArray& vbmeta, const QHash<QString, QByteArray>& hashes,
                        const QHash<QString, QByteArray>& chainKeyOverrides, const AvbKey& key,
                        QByteArray* out, QString* error)
{
    if (out == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 解析参数为空。");
        return false;
    }
    out->clear();
    VbmetaInfo info;
    QByteArray raw;
    if (!parse(vbmeta, &info, &raw, error))
        return false;

    QVector<DescriptorView> views;
    if (!collectDescriptors(raw, info, &views, error))
        return false;

    QByteArray working = raw;
    QSet<QString> seenHash;
    QSet<QString> seenChain;

    for (const DescriptorView& view : views) {
        const QString name = descriptorName(raw, view);
        if (view.tag == 2 && hashes.contains(name)) {
            QByteArray algorithm = raw.mid(view.at + 24, 32);
            while (!algorithm.isEmpty() && algorithm.endsWith('\0'))
                algorithm.chop(1);
            quint32 saltLength = 0;
            quint32 digestLength = 0;
            if (!readBe32(raw, view.at + 60, &saltLength)
                || !readBe32(raw, view.at + 64, &digestLength)
                || algorithm != QByteArrayLiteral("sha256") || digestLength != 32) {
                if (error != nullptr)
                    *error = QStringLiteral("不支持的 AVB 哈希算法");
                return false;
            }
            const QByteArray& content = hashes.value(name);
            const QByteArray salt
                = raw.mid(view.nameOffset + static_cast<qsizetype>(view.nameLength),
                          static_cast<qsizetype>(saltLength));
            const QByteArray digest = kc::crypto::sha256(salt + content);
            if (digest.size() != 32) {
                if (error != nullptr)
                    *error = QStringLiteral("不支持的 AVB 哈希算法");
                return false;
            }
            const qsizetype digestOffset = view.nameOffset
                + static_cast<qsizetype>(view.nameLength) + static_cast<qsizetype>(saltLength);
            if (static_cast<quint64>(digestOffset - view.at) + 32 > 16 + view.numBytesFollowing) {
                if (error != nullptr)
                    *error = QStringLiteral("AVB 描述符无效");
                return false;
            }
            writeBe64(&working, view.at + 16, static_cast<quint64>(content.size()));
            std::copy(digest.cbegin(), digest.cend(), working.begin() + digestOffset);
            seenHash.insert(name);
        } else if (view.tag == 4 && chainKeyOverrides.contains(name)) {
            quint32 publicKeyLength = 0;
            if (!readBe32(raw, view.at + 24, &publicKeyLength)) {
                if (error != nullptr)
                    *error = QStringLiteral("AVB 描述符无效");
                return false;
            }
            const QByteArray& replacement = chainKeyOverrides.value(name);
            if (static_cast<quint32>(replacement.size()) != publicKeyLength) {
                if (error != nullptr)
                    *error = QStringLiteral("AVB 链公钥长度不同");
                return false;
            }
            const qsizetype keyOffset = view.nameOffset + static_cast<qsizetype>(view.nameLength);
            if (static_cast<quint64>(keyOffset - view.at) + publicKeyLength
                > 16 + view.numBytesFollowing) {
                if (error != nullptr)
                    *error = QStringLiteral("AVB 描述符无效");
                return false;
            }
            std::copy(replacement.cbegin(), replacement.cend(), working.begin() + keyOffset);
            seenChain.insert(name);
        }
    }
    for (auto it = hashes.constBegin(); it != hashes.constEnd(); ++it) {
        if (!seenHash.contains(it.key())) {
            if (error != nullptr)
                *error = QStringLiteral("AVB 缺少待更新的分区描述符");
            return false;
        }
    }
    for (auto it = chainKeyOverrides.constBegin(); it != chainKeyOverrides.constEnd(); ++it) {
        if (!seenChain.contains(it.key())) {
            if (error != nullptr)
                *error = QStringLiteral("AVB 缺少待更新的分区描述符");
            return false;
        }
    }

    if (info.algorithmType == 0) {
        if (info.authBlockSize != 0) {
            if (error != nullptr)
                *error = QStringLiteral("无签名 AVB 头包含认证数据");
            return false;
        }
        *out = working;
        return true;
    }
    if (info.algorithmType != 2 || info.hashSize != 32 || info.signatureSize != 512) {
        if (error != nullptr)
            *error = QStringLiteral("动态签名不支持此算法");
        return false;
    }
    if (!key.loaded()) {
        if (error != nullptr)
            *error = QStringLiteral("公开 AOSP 测试密钥不匹配");
        return false;
    }
    const QByteArray blob = key.avbPublicKeyBlob();
    if (blob.isEmpty() || publicKeySha256(blob) != QString::fromLatin1(kTestKeySha256)
        || static_cast<quint64>(blob.size()) != info.publicKeySize
        || info.publicKeyOffset > info.auxBlockSize
        || static_cast<quint64>(blob.size()) > info.auxBlockSize - info.publicKeyOffset) {
        if (error != nullptr)
            *error = QStringLiteral("公开 AOSP 测试密钥不匹配");
        return false;
    }
    const quint64 auxStart = static_cast<quint64>(kHeaderSize) + info.authBlockSize;
    const qsizetype blobOffset = static_cast<qsizetype>(
        auxStart + info.publicKeyOffset);
    if (blobOffset < 0 || blobOffset + blob.size() > working.size()) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 数据越界");
        return false;
    }
    std::copy(blob.cbegin(), blob.cend(), working.begin() + blobOffset);

    QByteArray digest;
    if (!sha256Bytes(working.left(kHeaderSize)
                         + working.mid(static_cast<qsizetype>(auxStart),
                                       static_cast<qsizetype>(info.auxBlockSize)),
                     &digest)) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 摘要不一致");
        return false;
    }
    QByteArray signature;
    if (!key.signSha256(digest, &signature, error))
        return false;
    if (signature.size() != 512
        || info.hashOffset > info.authBlockSize
        || info.signatureOffset > info.authBlockSize
        || static_cast<quint64>(kHeaderSize) + info.hashOffset + 32
            > static_cast<quint64>(working.size())
        || static_cast<quint64>(kHeaderSize) + info.signatureOffset + 512
            > static_cast<quint64>(working.size())) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 数据越界");
        return false;
    }
    const qsizetype hashOffset = static_cast<qsizetype>(
        static_cast<quint64>(kHeaderSize) + info.hashOffset);
    const qsizetype signatureOffset = static_cast<qsizetype>(
        static_cast<quint64>(kHeaderSize) + info.signatureOffset);
    std::copy(digest.cbegin(), digest.cend(), working.begin() + hashOffset);
    std::copy(signature.cbegin(), signature.cend(), working.begin() + signatureOffset);
    *out = working;
    return true;
}

bool Avb::assemblePartitionImage(const QByteArray& originalImage,
                                 const QByteArray& alignedContent, const QByteArray& vbmeta,
                                 QByteArray* out, QString* error)
{
    if (out == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("AVB 解析参数为空。");
        return false;
    }
    out->clear();
    if (originalImage.size() < 64) {
        if (error != nullptr)
            *error = QStringLiteral("启动镜像缺少 AVB footer");
        return false;
    }
    const QByteArray footer = originalImage.right(64);
    if (!footer.startsWith("AVBf")) {
        if (error != nullptr)
            *error = QStringLiteral("启动镜像缺少 AVB footer");
        return false;
    }
    if ((alignedContent.size() % 4096) != 0) {
        if (error != nullptr)
            *error = QStringLiteral("镜像内容未按 4096 字节对齐");
        return false;
    }
    const qint64 total = originalImage.size();
    if (alignedContent.size() + vbmeta.size() > total - 4096) {
        if (error != nullptr)
            *error = QStringLiteral("修补后镜像超过实际分区容量");
        return false;
    }

    QByteArray image(total, '\0');
    std::copy(alignedContent.cbegin(), alignedContent.cend(), image.begin());
    std::copy(vbmeta.cbegin(), vbmeta.cend(), image.begin() + alignedContent.size());
    QByteArray newFooter = footer;
    writeBe64(&newFooter, 12, static_cast<quint64>(alignedContent.size()));
    writeBe64(&newFooter, 20, static_cast<quint64>(alignedContent.size()));
    writeBe64(&newFooter, 28, static_cast<quint64>(vbmeta.size()));
    std::copy(newFooter.cbegin(), newFooter.cend(),
              image.begin() + image.size() - newFooter.size());
    *out = image;
    return true;
}

QByteArray Avb::buildPublicKeyBlob(int bits, const QByteArray& modulusBigEndian, QString* error)
{
    if (bits < 512 || (bits % 8) != 0 || modulusBigEndian.size() != bits / 8) {
        if (error != nullptr)
            *error = QStringLiteral("AVB RSA 公钥格式错误");
        return {};
    }
    const Limbs modulus = limbsFromBigEndian(modulusBigEndian);
    if (modulus.isEmpty() || (modulus.first() & 1u) == 0) {
        if (error != nullptr)
            *error = QStringLiteral("AVB RSA 公钥格式错误");
        return {};
    }

    const quint32 lowest = modulus.first();
    quint32 inverse = 1;
    for (int i = 0; i < 5; ++i)
        inverse = inverse * (2u - lowest * inverse);
    const quint32 n0inv = 0u - inverse;

    Limbs rr(modulus.size(), 0);
    rr[0] = 1;
    for (int i = 0; i < 2 * bits; ++i)
        doubleModulo(&rr, modulus);
    const QByteArray rrBigEndian = limbsToBigEndian(rr, static_cast<qsizetype>(bits / 8));

    QByteArray blob;
    blob.reserve(8 + 2 * (bits / 8));
    blob.resize(8);
    writeBe32(&blob, 0, static_cast<quint32>(bits));
    writeBe32(&blob, 4, n0inv);
    blob.append(modulusBigEndian);
    blob.append(rrBigEndian);
    return blob;
}

} // namespace kc::root
