#include "kc/root/avb/Avb.h"
#include "kc/root/avb/AvbKey.h"
#include "kc/security/Sha256.h"

#include <QByteArray>
#include <QHash>
#include <QString>
#include <QVector>

#include <algorithm>
#include <iostream>

// ─────────────────────────────────────────────────────────────────────────────
//  AVB 层单测（tests/root/*.cpp 自动进 kc-root-tests，自带 main()）。
//
//  覆盖（≥30 断言）：
//    · 真实 aosp-test-avb.xml → AVB 公钥 blob（1032B / SHA256 == TEST /
//      n0inv=0x55d904ad / rr 的 Python 期望值）、RSA-4096 签名与验签往返；
//    · 手工合成 vbmeta（AVB0 / alg=2 / Auth 576 / Aux = hash 描述符 + 公钥 blob）
//      → parse / descriptors / publicKeyBlob / verifySignature /
//        verifyHashDescriptor / rebuildSigned（image_size + digest 更新、等长输出、
//        chain 公钥等长替换、alg==0 不签、缺失描述符报错）；
//    · 手工构造 AVB footer（大端）→ parse 自动取内嵌 vbmeta；
//      assemblePartitionImage 往返 + footer 三字段更新 + 容量/对齐/缺 footer 拒绝；
//    · 非法描述符（nbf 非 8 倍数 / descriptors_size 越界）拒绝。
// ─────────────────────────────────────────────────────────────────────────────

using namespace kc::root;

namespace {

const QString kTestKeySha256
    = QStringLiteral("7728e30f50bfa5cea165f473175a08803f6a8346642b5aa10913e9d9e6defef6");
const QString kModulusSha256
    = QStringLiteral("36949b827927c883836897ab67eb01360795186cb81faca37ef7de583a1b65b1");
const QString kRrSha256
    = QStringLiteral("2404ca7da63d2de1be2a9e221659482825a4bbf6221d57a583acb29ac4ffe7d4");

/// Python 预先算好的固定向量（RSA-4096 + PKCS#1 v1.5 + SHA-256，确定性签名）。
const QString kDigest1Hex
    = QStringLiteral("950d2b40fb6048a741e0a62d30098a56b4578013ed51b545a6dc6cbfb5c50961");
const QString kSignature1Sha256
    = QStringLiteral("c8ee1f52aefd2a4cbbef9ed192b5e588ffb50ec2a43299702503d05ea05ad6c1");
const QString kSignature2Sha256
    = QStringLiteral("eb45506c1223b66f2e988ac0f0fe78b20403a7194af3092c929d0e7bbdc7afad");

int failures = 0;

void check(bool ok, const char* what)
{
    if (!ok) {
        std::cerr << "FAIL: " << what << '\n';
        ++failures;
    }
}

void checkEq(qint64 actual, qint64 expected, const char* what)
{
    if (actual != expected) {
        std::cerr << "FAIL: " << what << " (expected " << expected << ", got " << actual
                  << ")\n";
        ++failures;
    }
}

void checkText(const QString& actual, const QString& expected, const char* what)
{
    if (actual != expected) {
        std::cerr << "FAIL: " << what << " (expected " << expected.toStdString()
                  << ", got " << actual.toStdString() << ")\n";
        ++failures;
    }
}

void checkContains(const QString& haystack, const char* needle, const char* what)
{
    if (!haystack.contains(QString::fromUtf8(needle))) {
        std::cerr << "FAIL: " << what << " (error text: " << haystack.toStdString() << ")\n";
        ++failures;
    }
}

void checkEmpty(const QByteArray& value, const char* what)
{
    if (!value.isEmpty()) {
        std::cerr << "FAIL: " << what << " (expected empty, got " << value.size()
                  << " bytes)\n";
        ++failures;
    }
}

quint8 byteAt(const QByteArray& data, qsizetype offset)
{
    return static_cast<quint8>(static_cast<unsigned char>(data.at(offset)));
}

quint32 readBe32(const QByteArray& data, qsizetype offset)
{
    return (static_cast<quint32>(byteAt(data, offset)) << 24)
        | (static_cast<quint32>(byteAt(data, offset + 1)) << 16)
        | (static_cast<quint32>(byteAt(data, offset + 2)) << 8)
        | static_cast<quint32>(byteAt(data, offset + 3));
}

quint64 readBe64(const QByteArray& data, qsizetype offset)
{
    quint64 value = 0;
    for (int i = 0; i < 8; ++i)
        value = (value << 8) | static_cast<quint64>(byteAt(data, offset + i));
    return value;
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

QString sha256Hex(const QByteArray& data)
{
    return QString::fromLatin1(kc::crypto::sha256(data).toHex());
}

qsizetype roundUp(qsizetype value, qsizetype alignment)
{
    return ((value + alignment - 1) / alignment) * alignment;
}

/// 合成 tag=2 hash 描述符（含 name / salt / digest，nbf 8 对齐）。
QByteArray buildHashDescriptor(const QByteArray& name, const QByteArray& salt,
                               const QByteArray& content, quint32 flags = 0)
{
    const qsizetype nbf = roundUp(116 + name.size() + salt.size() + 32, 8);
    QByteArray descriptor(16 + nbf, '\0');
    writeBe64(&descriptor, 0, 2);
    writeBe64(&descriptor, 8, static_cast<quint64>(nbf));
    writeBe64(&descriptor, 16, static_cast<quint64>(content.size()));
    descriptor.replace(24, 6, QByteArrayLiteral("sha256"));
    writeBe32(&descriptor, 56, static_cast<quint32>(name.size()));
    writeBe32(&descriptor, 60, static_cast<quint32>(salt.size()));
    writeBe32(&descriptor, 64, 32);
    writeBe32(&descriptor, 68, flags);
    std::copy(name.cbegin(), name.cend(), descriptor.begin() + 132);
    std::copy(salt.cbegin(), salt.cend(), descriptor.begin() + 132 + name.size());
    const QByteArray digest = kc::crypto::sha256(salt + content);
    std::copy(digest.cbegin(), digest.cend(),
              descriptor.begin() + 132 + name.size() + salt.size());
    return descriptor;
}

/// 合成 tag=4 chain partition 描述符（name + 公钥 blob）。
QByteArray buildChainDescriptor(const QByteArray& name, quint32 rollbackIndexLocation,
                                const QByteArray& publicKey)
{
    const qsizetype nbf = roundUp(76 + name.size() + publicKey.size(), 8);
    QByteArray descriptor(16 + nbf, '\0');
    writeBe64(&descriptor, 0, 4);
    writeBe64(&descriptor, 8, static_cast<quint64>(nbf));
    writeBe32(&descriptor, 16, rollbackIndexLocation);
    writeBe32(&descriptor, 20, static_cast<quint32>(name.size()));
    writeBe32(&descriptor, 24, static_cast<quint32>(publicKey.size()));
    std::copy(name.cbegin(), name.cend(), descriptor.begin() + 92);
    std::copy(publicKey.cbegin(), publicKey.cend(), descriptor.begin() + 92 + name.size());
    return descriptor;
}

/// 合成一个最小合法 vbmeta。
QByteArray buildVbmeta(const QVector<QByteArray>& descriptors, const QByteArray& publicKey,
                       quint32 algorithm, const AvbKey* key, bool forceAuthBlock = false)
{
    QByteArray descriptorBytes;
    for (const QByteArray& descriptor : descriptors)
        descriptorBytes.append(descriptor);
    QByteArray aux = descriptorBytes;
    const qsizetype publicKeyOffset = aux.size();
    aux.append(publicKey);
    aux.resize(roundUp(aux.size(), 64));
    const qsizetype auxSize = aux.size();

    const qsizetype authSize = (algorithm == 0 && !forceAuthBlock) ? 0 : 576;
    const qsizetype hashSize = 32;
    const qsizetype signatureSize = 512;
    QByteArray auth(authSize, '\0');

    QByteArray header(256, '\0');
    header.replace(0, 4, QByteArrayLiteral("AVB0"));
    writeBe32(&header, 4, 1);                  // required_libavb_version_major
    writeBe32(&header, 8, 0);                  // required_libavb_version_minor
    writeBe64(&header, 12, static_cast<quint64>(authSize));
    writeBe64(&header, 20, static_cast<quint64>(auxSize));
    writeBe32(&header, 28, algorithm);
    writeBe64(&header, 32, 0);                  // hash_offset
    writeBe64(&header, 40, algorithm == 0 ? 0 : static_cast<quint64>(hashSize));
    writeBe64(&header, 48, 32);                 // signature_offset
    writeBe64(&header, 56, algorithm == 0 ? 0 : static_cast<quint64>(signatureSize));
    writeBe64(&header, 64, static_cast<quint64>(publicKeyOffset));
    writeBe64(&header, 72, static_cast<quint64>(publicKey.size()));
    writeBe64(&header, 96, 0);                  // descriptors_offset
    writeBe64(&header, 104, static_cast<quint64>(descriptorBytes.size()));
    writeBe64(&header, 112, 0);                 // rollback_index
    writeBe32(&header, 120, 0);                 // flags
    header.replace(128, 13, QByteArrayLiteral("avbtool 1.0.0"));

    QByteArray vbmeta = header + auth + aux;
    if (algorithm != 0 && key != nullptr) {
        const QByteArray digest = kc::crypto::sha256(header + aux);
        QByteArray signature;
        QString error;
        const bool signedOk = key->signSha256(digest, &signature, &error);
        if (!signedOk || signature.size() != signatureSize) {
            std::cerr << "FAIL: buildVbmeta sign failed: " << error.toStdString() << '\n';
            ++failures;
            return {};
        }
        std::copy(digest.cbegin(), digest.cend(), vbmeta.begin() + 256);
        std::copy(signature.cbegin(), signature.cend(), vbmeta.begin() + 256 + 32);
    }
    return vbmeta;
}

/// 合成 64 字节 AVB footer（大端）。
QByteArray buildFooter(quint64 originalImageSize, quint64 vbmetaOffset, quint64 vbmetaSize)
{
    QByteArray footer(64, '\0');
    footer.replace(0, 4, QByteArrayLiteral("AVBf"));
    writeBe32(&footer, 4, 1);
    writeBe32(&footer, 8, 0);
    writeBe64(&footer, 12, originalImageSize);
    writeBe64(&footer, 20, vbmetaOffset);
    writeBe64(&footer, 28, vbmetaSize);
    return footer;
}

/// 把 vbmeta 塞进一个带 footer 的分区镜像（totalSize 字节）。
QByteArray wrapWithFooter(const QByteArray& vbmeta, qsizetype totalSize)
{
    QByteArray image(totalSize, '\0');
    const qsizetype vbmetaOffset = roundUp(4096, 4096);
    image.replace(vbmetaOffset, vbmeta.size(), vbmeta);
    image.replace(totalSize - 64, 64,
                  buildFooter(static_cast<quint64>(vbmetaOffset),
                              static_cast<quint64>(vbmetaOffset),
                              static_cast<quint64>(vbmeta.size())));
    return image;
}

QByteArray testKeyPath()
{
    return QStringLiteral(KC_Y700_RESOURCE_DIR "/dynamic-root/aosp-test-avb.xml").toUtf8();
}

// ── 测试 1：RSA 密钥 / AVB 公钥 blob / 签名 ────────────────────────────────
void testKey(const AvbKey& key, const QByteArray& blob)
{
    check(key.loaded(), "key loaded from real aosp-test-avb.xml");
    checkEq(key.bitLength(), 4096, "key bit length");
    checkEq(blob.size(), 1032, "AVB public key blob size");
    checkText(key.publicKeySha256(), kTestKeySha256, "AVB public key blob sha256 == TEST");
    checkText(Avb::publicKeySha256(blob), kTestKeySha256, "Avb::publicKeySha256 == TEST");

    checkEq(readBe32(blob, 0), 4096, "pubkey blob key_num_bits");
    checkEq(readBe32(blob, 4), 0x55d904ad, "pubkey blob n0inv (python expected)");
    checkText(sha256Hex(blob.mid(8, 512)), kModulusSha256, "blob modulus bytes sha256");
    const QByteArray rr = blob.mid(520, 512);
    checkText(sha256Hex(rr), kRrSha256, "blob rr sha256 (python expected)");
    checkEq(static_cast<qint64>(readBe64(rr, 0)), Q_INT64_C(0x0db33799a9cd9cb7),
            "rr first 8 bytes (python expected)");
    checkText(QString::fromLatin1(rr.left(8).toHex()), QStringLiteral("0db33799a9cd9cb7"),
              "rr first 8 bytes hex");
    checkText(QString::fromLatin1(rr.right(8).toHex()), QStringLiteral("99a0859ef1acd87e"),
              "rr last 8 bytes hex");

    // 同一 modulus 经 Avb::buildPublicKeyBlob 重建应逐字节相同。
    QString error;
    const QByteArray rebuilt = Avb::buildPublicKeyBlob(4096, blob.mid(8, 512), &error);
    check(!rebuilt.isEmpty(), "buildPublicKeyBlob ok");
    check(rebuilt == blob, "buildPublicKeyBlob == AvbKey::avbPublicKeyBlob");
    checkEmpty(Avb::buildPublicKeyBlob(4096, QByteArray(511, '\0'), &error),
               "buildPublicKeyBlob rejects wrong modulus size");
    checkContains(error, "AVB RSA 公钥格式错误", "wrong size error text");

    // 固定 digest 的确定性签名（Python 期望值）。
    const QByteArray digest1 = kc::crypto::sha256(QByteArrayLiteral("kctest"));
    checkText(QString::fromLatin1(digest1.toHex()), kDigest1Hex, "digest1 vector");
    QByteArray signature;
    check(key.signSha256(digest1, &signature, &error), "signSha256 ok");
    checkEq(signature.size(), 512, "signature size 512");
    checkText(sha256Hex(signature), kSignature1Sha256,
              "signature matches python PKCS#1 vector");
    check(key.verifySha256(digest1, signature, &error), "verifySha256 round trip");

    QByteArray secondDigest(32, '\0');
    for (int i = 0; i < 32; ++i)
        secondDigest[i] = static_cast<char>(i);
    QByteArray secondSignature;
    check(key.signSha256(secondDigest, &secondSignature, &error), "sign second digest");
    checkText(sha256Hex(secondSignature), kSignature2Sha256, "second signature python vector");

    QByteArray tampered = signature;
    tampered[0] = static_cast<char>(tampered.at(0) ^ 0x01);
    check(!key.verifySha256(digest1, tampered, &error), "tampered signature rejected");
    QByteArray tamperedDigest = digest1;
    tamperedDigest[0] = static_cast<char>(tamperedDigest.at(0) ^ 0x01);
    check(!key.verifySha256(tamperedDigest, signature, &error), "tampered digest rejected");
    QByteArray shortDigest(31, '\0');
    check(!key.signSha256(shortDigest, &signature, &error), "31-byte digest rejected");
    checkContains(error, "摘要长度必须为 32 字节", "short digest error text");
}

// ── 测试 2：合成 vbmeta 的解析/验签/描述符 ─────────────────────────────────
void testSyntheticVbmeta(const AvbKey& key, const QByteArray& pubkeyBlob)
{
    const QByteArray salt(32, '\x5a');
    const QByteArray content = QByteArrayLiteral("init-boot-content-0123456789");
    const QByteArray hashDescriptor = buildHashDescriptor(QByteArrayLiteral("init_boot"), salt,
                                                          content);
    const QByteArray chainDescriptor = buildChainDescriptor(QByteArrayLiteral("boot"), 1, pubkeyBlob);
    const QByteArray vbmeta = buildVbmeta({hashDescriptor, chainDescriptor}, pubkeyBlob, 2, &key);
    checkEq(vbmeta.size(), 3200, "synthetic vbmeta size");

    VbmetaInfo info;
    QByteArray parsed;
    QString error;
    check(Avb::parse(vbmeta, &info, &parsed, &error), "parse synthetic vbmeta");
    check(info.valid, "info.valid");
    checkEq(info.algorithmType, 2, "info.algorithmType");
    checkEq(info.authBlockSize, 576, "info.authBlockSize");
    checkEq(info.auxBlockSize, 2368, "info.auxBlockSize");
    checkEq(info.publicKeyOffset, hashDescriptor.size() + chainDescriptor.size(),
             "info.publicKeyOffset");
    checkEq(info.publicKeySize, 1032, "info.publicKeySize");
    checkEq(info.descriptorsOffset, 0, "info.descriptorsOffset");
    checkEq(info.descriptorsSize, hashDescriptor.size() + chainDescriptor.size(),
             "info.descriptorsSize");

    QByteArray blob;
    check(Avb::publicKeyBlob(vbmeta, &blob, &error), "publicKeyBlob on synthetic vbmeta");
    check(blob == pubkeyBlob, "publicKeyBlob equals key blob");

    QVector<AvbDescriptor> descriptors;
    check(Avb::descriptors(vbmeta, &descriptors, &error), "descriptors walk");
    checkEq(descriptors.size(), 2, "descriptor count");
    checkEq(static_cast<qint64>(descriptors.at(0).tag), 2, "descriptor 0 tag");
    checkText(descriptors.at(0).partitionName, QStringLiteral("init_boot"),
              "descriptor 0 name");
    checkEq(static_cast<qint64>(descriptors.at(1).tag), 4, "descriptor 1 tag");
    checkText(descriptors.at(1).partitionName, QStringLiteral("boot"), "descriptor 1 name");

    check(Avb::verifySignature(vbmeta, kTestKeySha256, &error), "verifySignature ok");
    check(Avb::verifySignature(vbmeta, QString(), &error), "verifySignature without key pin");
    check(!Avb::verifySignature(vbmeta, QStringLiteral("00"), &error),
          "verifySignature wrong expected key rejected");
    checkContains(error, "启动链公钥不匹配", "wrong key error text");

    check(Avb::verifyHashDescriptor(vbmeta, QStringLiteral("init_boot"), content, &error),
          "verifyHashDescriptor ok");
    QByteArray tamperedContent = content;
    tamperedContent[0] = static_cast<char>(tamperedContent.at(0) ^ 0x01);
    check(!Avb::verifyHashDescriptor(vbmeta, QStringLiteral("init_boot"), tamperedContent,
                                     &error),
          "verifyHashDescriptor rejects tampered content");
    checkContains(error, "整包 AVB 哈希与基准不一致：init_boot", "hash mismatch error text");
    check(!Avb::verifyHashDescriptor(vbmeta, QStringLiteral("vbmeta_system"), content, &error),
          "verifyHashDescriptor missing descriptor rejected");
    checkContains(error, "缺少 hash 描述符", "missing descriptor error text");

    // 篡改 Header 字段 → 摘要不一致（flags@120 在 hash 覆盖范围内）。
    QByteArray headerTampered = vbmeta;
    writeBe32(&headerTampered, 120, 1);
    check(!Avb::verifySignature(headerTampered, kTestKeySha256, &error),
          "tampered header rejected");
    checkContains(error, "AVB 摘要不一致", "tampered header error text");

    // 篡改签名 → RSA 校验失败。
    QByteArray signatureTampered = vbmeta;
    signatureTampered[256 + 32] = static_cast<char>(signatureTampered.at(256 + 32) ^ 0x01);
    check(!Avb::verifySignature(signatureTampered, kTestKeySha256, &error),
          "tampered signature rejected");
    checkContains(error, "AVB RSA 签名无效", "tampered signature error text");

    // 无签名 vbmeta（alg=0）→ parse/descriptors 可用，但验签必须拒绝。
    const QByteArray unsignedVbmeta
        = buildVbmeta({hashDescriptor}, QByteArray(), 0, nullptr);
    check(Avb::parse(unsignedVbmeta, &info, &parsed, &error), "parse unsigned vbmeta");
    checkEq(info.algorithmType, 0, "unsigned algorithmType");
    checkEq(info.authBlockSize, 0, "unsigned auth size");
    check(!Avb::verifySignature(unsignedVbmeta, QString(), &error),
          "unsigned vbmeta verify rejected");
    checkContains(error, "AVB 格式不支持", "unsigned verify error text");

    // 非法描述符：nbf 不是 8 的倍数。
    QByteArray badDescriptorVbmeta = vbmeta;
    writeBe64(&badDescriptorVbmeta, 256 + 576 + 8, readBe64(vbmeta, 256 + 576 + 8) | 1);
    check(!Avb::descriptors(badDescriptorVbmeta, &descriptors, &error),
          "descriptor nbf % 8 != 0 rejected");
    checkContains(error, "AVB 描述符无效", "bad nbf error text");

    // 非法描述符：descriptors_size 越过 Aux。
    QByteArray badSizeVbmeta = vbmeta;
    writeBe64(&badSizeVbmeta, 104, 4096);
    check(!Avb::descriptors(badSizeVbmeta, &descriptors, &error),
          "descriptors_size overrun rejected");
    checkContains(error, "AVB 描述符越界", "descriptors overrun error text");
}

// ── 测试 3：重签 ───────────────────────────────────────────────────────────
void testRebuild(const AvbKey& key, const QByteArray& pubkeyBlob)
{
    const QByteArray salt(32, '\x11');
    const QByteArray oldContent = QByteArrayLiteral("old-init-boot-content");
    const QByteArray hashDescriptor = buildHashDescriptor(QByteArrayLiteral("init_boot"), salt,
                                                          oldContent);
    const QByteArray chainDescriptor = buildChainDescriptor(QByteArrayLiteral("boot"), 1, pubkeyBlob);
    const QByteArray vbmeta = buildVbmeta({hashDescriptor, chainDescriptor}, pubkeyBlob, 2, &key);
    QString error;

    const QByteArray newContent(500, '\x33');
    QHash<QString, QByteArray> hashes;
    hashes.insert(QStringLiteral("init_boot"), newContent);
    QByteArray rebuilt;
    check(Avb::rebuildSigned(vbmeta, hashes, {}, key, &rebuilt, &error), "rebuildSigned ok");
    checkEq(rebuilt.size(), vbmeta.size(), "rebuildSigned output length unchanged");
    check(Avb::verifySignature(rebuilt, kTestKeySha256, &error),
          "rebuildSigned output signature verifies");
    check(Avb::verifyHashDescriptor(rebuilt, QStringLiteral("init_boot"), newContent, &error),
          "rebuildSigned updates hash descriptor");
    check(!Avb::verifyHashDescriptor(rebuilt, QStringLiteral("init_boot"), oldContent, &error),
          "rebuildSigned old content no longer matches");

    VbmetaInfo rebuiltInfo;
    QByteArray rebuiltRaw;
    check(Avb::parse(rebuilt, &rebuiltInfo, &rebuiltRaw, &error), "parse rebuilt vbmeta");
    checkEq(rebuiltInfo.algorithmType, 2, "rebuilt algorithmType unchanged");
    // hash 描述符 image_size 已改写为新内容长度。
    const qsizetype descriptorOffset = 256 + static_cast<qsizetype>(rebuiltInfo.authBlockSize);
    checkEq(static_cast<qint64>(readBe64(rebuilt, descriptorOffset + 16)),
            newContent.size(), "rebuilt image_size field");

    // 真机 vbmeta 分区镜像带尾部零填充：重签必须原样保留 Tail、输出等长。
    const QByteArray vbmetaWithTail = vbmeta + QByteArray(65536 - vbmeta.size(), '\0');
    QByteArray rebuildWithTail;
    check(Avb::rebuildSigned(vbmetaWithTail, hashes, {}, key, &rebuildWithTail, &error),
          "rebuildSigned keeps partition tail");
    checkEq(rebuildWithTail.size(), vbmetaWithTail.size(),
            "rebuildSigned keeps partition tail length");
    check(rebuildWithTail.right(65536 - vbmeta.size()) == QByteArray(65536 - vbmeta.size(), '\0'),
          "rebuildSigned preserves zero tail bytes");
    check(Avb::verifySignature(rebuildWithTail, kTestKeySha256, &error),
          "rebuildSigned tailed vbmeta signature verifies");

    // chain 公钥等长替换。
    QHash<QString, QByteArray> chainOverrides;
    chainOverrides.insert(QStringLiteral("boot"), pubkeyBlob);
    check(Avb::rebuildSigned(vbmeta, {}, chainOverrides, key, &rebuilt, &error),
          "rebuildSigned chain override ok");
    QVector<AvbDescriptor> descriptors;
    check(Avb::descriptors(rebuilt, &descriptors, &error), "descriptors after chain rebuild");
    checkEq(descriptors.size(), 2, "descriptor count after chain rebuild");
    const qsizetype chainAt = descriptors.at(1).offset;
    checkEq(static_cast<qint64>(readBe64(rebuilt, chainAt + 8)),
            static_cast<qint64>(readBe64(vbmeta, chainAt + 8)), "chain descriptor nbf unchanged");
    check(rebuilt.mid(chainAt + 92 + 4, 1032) == pubkeyBlob, "chain public key bytes present");

    // 长度不同的 chain 公钥 → 拒绝。
    QHash<QString, QByteArray> badChain;
    badChain.insert(QStringLiteral("boot"), QByteArray(100, '\0'));
    check(!Avb::rebuildSigned(vbmeta, {}, badChain, key, &rebuilt, &error),
          "chain override wrong length rejected");
    checkContains(error, "AVB 链公钥长度不同", "chain length error text");

    // 请求更新不存在的分区 → 拒绝。
    QHash<QString, QByteArray> missing;
    missing.insert(QStringLiteral("vendor_boot"), newContent);
    check(!Avb::rebuildSigned(vbmeta, missing, {}, key, &rebuilt, &error),
          "missing descriptor rejected");
    checkContains(error, "AVB 缺少待更新的分区描述符", "missing descriptor error text");

    // 无签名 vbmeta：只更新描述符、不签名。
    const QByteArray unsignedVbmeta = buildVbmeta({hashDescriptor}, QByteArray(), 0, nullptr);
    check(Avb::rebuildSigned(unsignedVbmeta, hashes, {}, key, &rebuilt, &error),
          "rebuildSigned unsigned vbmeta ok");
    check(Avb::verifyHashDescriptor(rebuilt, QStringLiteral("init_boot"), newContent, &error),
          "unsigned rebuild updates descriptor");
    check(!Avb::verifySignature(rebuilt, QString(), &error),
          "unsigned rebuild stays unsigned");
    // alg=0 但带认证数据 → 拒绝。
    const QByteArray inconsistent = buildVbmeta({hashDescriptor}, QByteArray(), 0, nullptr, true);
    check(!Avb::rebuildSigned(inconsistent, hashes, {}, key, &rebuilt, &error),
          "unsigned header with auth block rejected");
    checkContains(error, "无签名 AVB 头包含认证数据", "unsigned auth error text");

    // alg=1（RSA2048）→ 动态签名不支持。
    const QByteArray rsa2048 = buildVbmeta({hashDescriptor}, QByteArray(520, '\0'), 1, nullptr,
                                           true);
    check(!Avb::rebuildSigned(rsa2048, hashes, {}, key, &rebuilt, &error),
          "alg=1 rebuild rejected");
    checkContains(error, "动态签名不支持此算法", "alg unsupported error text");
}

// ── 测试 4：footer / 镜像组装 ──────────────────────────────────────────────
void testFooterAndAssemble(const AvbKey& key, const QByteArray& pubkeyBlob)
{
    const QByteArray salt(32, '\x22');
    const QByteArray content = QByteArrayLiteral("init-boot");
    const QByteArray vbmeta = buildVbmeta(
        {buildHashDescriptor(QByteArrayLiteral("init_boot"), salt, content)}, pubkeyBlob, 2,
        &key);
    QString error;

    const qsizetype totalSize = 262144; // 64 个 4 KiB 扇区
    const QByteArray wrapped = wrapWithFooter(vbmeta, totalSize);
    checkEq(wrapped.size(), totalSize, "wrapped partition image size");

    // parse 自动从 footer 取内嵌 vbmeta。
    VbmetaInfo info;
    QByteArray extracted;
    check(Avb::parse(wrapped, &info, &extracted, &error), "parse footer-wrapped image");
    check(extracted == vbmeta, "footer-wrapped vbmeta bytes round trip");
    check(Avb::verifySignature(wrapped, kTestKeySha256, &error),
          "verifySignature on footer-wrapped image");
    check(Avb::verifyHashDescriptor(wrapped, QStringLiteral("init_boot"), content, &error),
          "verifyHashDescriptor on footer-wrapped image");

    // 没有 AVBf 的镜像 → 拒绝。
    QByteArray noFooter = wrapped;
    noFooter[noFooter.size() - 64] = '\0';
    check(!Avb::parse(noFooter, &info, &extracted, &error), "missing footer rejected");
    checkContains(error, "缺少 AVB footer", "missing footer error text");

    // 组装：内容 || vbmeta || 0 填充 || footer。
    const QByteArray alignedContent(4096 * 3, '\x44');
    const QByteArray original = wrapWithFooter(vbmeta, totalSize);
    QByteArray image;
    check(Avb::assemblePartitionImage(original, alignedContent, vbmeta, &image, &error),
          "assemblePartitionImage ok");
    checkEq(image.size(), totalSize, "assembled image size");
    check(image.left(alignedContent.size()) == alignedContent, "assembled content prefix");
    check(image.mid(alignedContent.size(), vbmeta.size()) == vbmeta,
          "assembled vbmeta placement");
    check(image.right(64).startsWith("AVBf"), "assembled footer magic");
    checkEq(static_cast<qint64>(readBe64(image, image.size() - 64 + 12)),
            alignedContent.size(), "assembled footer original_image_size");
    checkEq(static_cast<qint64>(readBe64(image, image.size() - 64 + 20)),
            alignedContent.size(), "assembled footer vbmeta_offset");
    checkEq(static_cast<qint64>(readBe64(image, image.size() - 64 + 28)),
            vbmeta.size(), "assembled footer vbmeta_size");

    // 组装结果可被 parse 反解。
    check(Avb::parse(image, &info, &extracted, &error), "parse assembled image");
    check(extracted == vbmeta, "assembled image vbmeta round trip");

    // 容量不足 → 拒绝（内容 + vbmeta > totalSize - 4096）。
    const QByteArray tooBig(totalSize, '\x55'); // 本身 4096 对齐
    check(!Avb::assemblePartitionImage(original, tooBig, vbmeta, &image, &error),
          "assemble capacity rejected");
    checkContains(error, "修补后镜像超过实际分区容量", "capacity error text");

    // 内容未 4096 对齐 → 拒绝。
    QByteArray unaligned = alignedContent;
    unaligned.append('\x01');
    check(!Avb::assemblePartitionImage(original, unaligned, vbmeta, &image, &error),
          "assemble unaligned content rejected");
    checkContains(error, "镜像内容未按 4096 字节对齐", "alignment error text");

    // 端到端：带 footer 的分区镜像 → 重签内嵌 vbmeta → 重新组装 → 再解析/验签。
    {
        const QByteArray newContent(4096 * 2, '\x77');
        QHash<QString, QByteArray> updates;
        updates.insert(QStringLiteral("init_boot"), newContent);
        QByteArray newVbmeta;
        check(Avb::rebuildSigned(vbmeta, updates, {}, key, &newVbmeta, &error),
              "end-to-end rebuildSigned");
        QByteArray newImage;
        check(Avb::assemblePartitionImage(wrapped, newContent, newVbmeta, &newImage, &error),
              "end-to-end assemblePartitionImage");
        check(Avb::verifySignature(newImage, kTestKeySha256, &error),
              "end-to-end assembled image verifies");
        check(Avb::verifyHashDescriptor(newImage, QStringLiteral("init_boot"), newContent, &error),
              "end-to-end assembled image descriptor matches");
    }

    // 原镜像缺 footer → 拒绝。
    check(!Avb::assemblePartitionImage(QByteArray(totalSize, '\0'), alignedContent, vbmeta,
                                       &image, &error),
          "assemble without footer rejected");
    checkContains(error, "启动镜像缺少 AVB footer", "assemble footer error text");
}

} // namespace

int main()
{
    AvbKey key;
    QString error;
    const QString keyPath = QString::fromUtf8(testKeyPath());
    check(key.loadFromDotNetXml(keyPath, &error), "loadFromDotNetXml");
    if (!key.loaded()) {
        std::cerr << "FATAL: cannot load test key: " << error.toStdString() << '\n';
        return 1;
    }
    const QByteArray blob = key.avbPublicKeyBlob();
    check(!blob.isEmpty(), "avbPublicKeyBlob not empty");
    if (blob.size() != 1032) {
        std::cerr << "FATAL: unexpected key blob size " << blob.size() << '\n';
        return 1;
    }

    testKey(key, blob);
    testSyntheticVbmeta(key, blob);
    testRebuild(key, blob);
    testFooterAndAssemble(key, blob);

    if (failures == 0) {
        std::cout << "root-avb-tests: all checks passed\n";
        return 0;
    }
    std::cerr << "root-avb-tests: " << failures << " check(s) failed\n";
    return 1;
}
