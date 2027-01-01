#include "kc/root/flow/FourthPlan.h"

#include "kc/root/Y700Resources.h"
#include "kc/root/avb/Avb.h"
#include "kc/root/avb/AvbKey.h"
#include "kc/root/flow/FourthAbl.h"
#include "kc/root/flow/FourthKernel.h"
#include "kc/root/img/BootImage.h"
#include "kc/security/Sha256.h"

#include <QDir>
#include <QFile>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRegularExpression>
#include <QStringList>

#include <algorithm>
#include <cstring>

namespace kc::root {

namespace {

// ── AVB 公钥 / ABL 白名单常量（docs/root/SPEC-AVB.md §0.3、§4.3）────────────
const char* const kOemKeySha256 =
    "7b34b55104c8f0f48ae3763b1b20990aa9f8f5f0dffb838d7e31ef506c819281";
const char* const kTestKeySha256 =
    "7728e30f50bfa5cea165f473175a08803f6a8346642b5aa10913e9d9e6defef6";
const char* const kDynamicAblSha256 =
    "64fbd81f56e466802ff388ce064ac25cd13352d8bda93efae061a295bf774d84";
const char* const kOwnerVendorBootSha256 =
    "311cbe47535d4fb1bcaad9c0d2808d97a132250b95f11ae30064ab9506591b51";
const char* const kOs4VbmetaSystemSha256 =
    "1872522c3a1d018d7e4cc476a0f9bc0a5c164b01ae0fc452f8d7bd3eba8dbbb8";
const char* const kOs4RecoverySha256 =
    "7eacea03d6847e159632ff2f09de3161fbb6801b4c0bec733ca315312345b3f4";
const char* const kOs4DtboSha256 =
    "d50e710b4748343bfe69714c5fa90cc6277f88b80104bd122f84fc1472157a71";
const char* const kOs4PvmfwSha256 =
    "f29d5f852e2dae0907f7a6cb300ee5f8bda8cfb14e0f53c719665c89ef432571";

constexpr qint64 kOs4VendorBootBytes = 100663296;
constexpr qint64 kOs4VbmetaSystemAllowedBytes = 1920;
constexpr qint64 kOs4RecoveryBytes = 104857600;
constexpr qint64 kOs4DtboBytes = 33554432;
constexpr qint64 kOs4PvmfwBytes = 1048576;

/// dynamic_trust.json 的内置副本（资源缺失时的兜底；与随包 JSON 必须一致）。
const char* const kTrustedAblSha256[] = {
    "e7062378a1fe977df95341e5d3023dd510cffb283b11902a7cdbe74ba3e43885",
    "890fbb34a96ada40fd02539dacaa63ea9e2bfeba922cf49968f480582541b172",
    "c086aba52332a213256f5234a332e37eb3437a2ced1f3fbe75bde1847b1f865a",
};

/// 成对白名单（B\BK.cs / B\Bk.cs，旧版原系统硬编码组合）。
const char* const kPairAbl1 = "bae0d9fe40ab05348d2d756679875d4fe4aa02f146c87b670e98c778db252896";
const char* const kPairVbmetaSystem1 =
    "91cc44a5c1e584f10bac042989760c1dfa468d1bf60a174300cdfbe77a06300a";
const char* const kPairAbl2 = "811489f0cefb662bccf91a89d2b50187cc1e8fb949486421fe19f820981ecae0";
const char* const kPairVbmetaSystem2 =
    "5d71d9f1384c6ec719c66caf01e28c7cd7569711bad70e8e0daf369c4755a2e1";

// ── 四代 `.358` 布局锚点（root_system358.json；SPEC-FLOWS §6.3.1）────────────
struct LayoutAnchor {
    const char* name;
    quint32 lun;
    quint64 start;
    quint64 count;
    bool userdata; ///< userdata 的 Count 随实际容量变化，只比 Lun/Start
};

const LayoutAnchor kLayoutAnchors[] = {
    { "metadata", 0, 5857704, 16384, false },
    { "userdata", 0, 5972392, 0, true },
    { "misc", 0, 89992, 256, false },
    { "boot_a", 4, 113318, 24576, false },
    { "boot_b", 4, 321824, 24576, false },
    { "abl_a", 4, 96518, 256, false },
    { "abl_b", 4, 305024, 256, false },
    { "init_boot_a", 4, 205962, 2048, false },
    { "init_boot_b", 4, 406788, 2048, false },
    { "vendor_boot_a", 4, 147530, 24576, false },
    { "vendor_boot_b", 4, 356036, 24576, false },
    { "vbmeta_a", 4, 137946, 16, false },
    { "vbmeta_b", 4, 346452, 16, false },
    { "recovery_a", 4, 179850, 25600, false },
    { "recovery_b", 4, 380676, 25600, false },
};

bool fail(QString* error, const QString& message)
{
    if (error) *error = message;
    return false;
}

QString sha256Hex(const QByteArray& data)
{
    return QString::fromLatin1(kc::crypto::sha256(data).toHex());
}

bool readWholeFile(const QString& path, QByteArray* out, QString* error)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        return fail(error, QStringLiteral("读取会话文件失败：%1").arg(path));
    }
    *out = file.readAll();
    if (file.error() != QFileDevice::NoError) {
        return fail(error, QStringLiteral("读取会话文件失败：%1").arg(path));
    }
    return true;
}

bool writeWholeFile(const QString& path, const QByteArray& data, QString* error)
{
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        return fail(error, QStringLiteral("写入会话文件失败：%1").arg(path));
    }
    if (file.write(data) != data.size()) {
        return fail(error, QStringLiteral("写入会话文件不完整：%1").arg(path));
    }
    return true;
}

quint32 readBe32(const QByteArray& data, qsizetype at)
{
    const auto* p = reinterpret_cast<const quint8*>(data.constData() + at);
    return (static_cast<quint32>(p[0]) << 24) | (static_cast<quint32>(p[1]) << 16)
        | (static_cast<quint32>(p[2]) << 8) | static_cast<quint32>(p[3]);
}

quint64 readBe64(const QByteArray& data, qsizetype at)
{
    quint64 value = 0;
    const auto* p = reinterpret_cast<const quint8*>(data.constData() + at);
    for (int index = 0; index < 8; ++index) {
        value = (value << 8) | p[index];
    }
    return value;
}

// ── vbmeta 结构视图（本地最小解析：描述符 TLV / chain 公钥 / property）──────

struct VbmetaView {
    QByteArray vbmeta;
    quint64 authSize = 0;
    quint64 auxSize = 0;
    quint64 descriptorsOffset = 0;
    quint64 descriptorsSize = 0;
    qsizetype auxStart = 0;
};

struct DescriptorView {
    quint64 tag = 0;
    QByteArray raw;   ///< 完整 TLV（tag + nbf + 内容）
    QString name;     ///< tag=2/4 的分区名
};

bool makeVbmetaView(const QByteArray& vbmeta, VbmetaView* out, QString* error)
{
    if (!out) return fail(error, QStringLiteral("缺少 AVB 头"));
    if (vbmeta.size() < 256 || vbmeta.left(4) != QByteArrayLiteral("AVB0")) {
        return fail(error, QStringLiteral("缺少 AVB 头"));
    }
    const quint64 authSize = readBe64(vbmeta, 12);
    const quint64 auxSize = readBe64(vbmeta, 20);
    if (authSize > 4096 || auxSize > 1048576
        || static_cast<quint64>(256) + authSize + auxSize
               > static_cast<quint64>(vbmeta.size())) {
        return fail(error, QStringLiteral("AVB 区域无效"));
    }
    out->vbmeta = vbmeta;
    out->authSize = authSize;
    out->auxSize = auxSize;
    out->auxStart = static_cast<qsizetype>(256 + authSize);
    out->descriptorsOffset = readBe64(vbmeta, 96);
    out->descriptorsSize = readBe64(vbmeta, 104);
    if (out->descriptorsOffset + out->descriptorsSize > auxSize) {
        return fail(error, QStringLiteral("AVB 描述符越界"));
    }
    return true;
}

bool walkDescriptors(const VbmetaView& view, QVector<DescriptorView>* out, QString* error)
{
    if (!out) return fail(error, QStringLiteral("AVB 描述符无效"));
    out->clear();
    qsizetype pos = view.auxStart + static_cast<qsizetype>(view.descriptorsOffset);
    const qsizetype end = view.auxStart + static_cast<qsizetype>(view.descriptorsOffset
                                                                + view.descriptorsSize);
    while (pos < end) {
        if (pos + 16 > end) return fail(error, QStringLiteral("AVB 描述符无效"));
        const quint64 tag = readBe64(view.vbmeta, pos);
        const quint64 following = readBe64(view.vbmeta, pos + 8);
        if (following > static_cast<quint64>(end - pos - 16)) {
            return fail(error, QStringLiteral("AVB 描述符无效"));
        }
        DescriptorView descriptor;
        descriptor.tag = tag;
        descriptor.raw = view.vbmeta.mid(pos, static_cast<qsizetype>(16 + following));
        if (tag == 2 && descriptor.raw.size() >= 132) {
            const quint32 nameLength = readBe32(descriptor.raw, 56);
            if (132 + static_cast<qint64>(nameLength) <= descriptor.raw.size()) {
                descriptor.name = QString::fromUtf8(descriptor.raw.mid(132, nameLength));
            }
        } else if (tag == 4 && descriptor.raw.size() >= 92) {
            const quint32 nameLength = readBe32(descriptor.raw, 20);
            if (92 + static_cast<qint64>(nameLength) <= descriptor.raw.size()) {
                descriptor.name = QString::fromUtf8(descriptor.raw.mid(92, nameLength));
            }
        }
        out->append(descriptor);
        pos += static_cast<qsizetype>(16 + following);
    }
    if (pos != end) return fail(error, QStringLiteral("AVB 描述符长度无效"));
    return true;
}

/// 从一个分区镜像里取 vbmeta 段：裸 vbmeta（AVB0 开头）直接用，否则从 footer 取。
bool innerVbmetaOf(const QByteArray& image, QByteArray* out, QString* error)
{
    if (image.startsWith(QByteArrayLiteral("AVB0"))) {
        if (out) *out = image;
        return true;
    }
    const QByteArray vbmeta = extractVbmeta(image, error);
    if (vbmeta.isEmpty()) return false;
    if (out) *out = vbmeta;
    return true;
}

/// tag=4 chain 描述符里的公钥 blob。
bool chainPublicKey(const DescriptorView& descriptor, QByteArray* out, QString* error)
{
    if (descriptor.tag != 4 || descriptor.raw.size() < 28) {
        return fail(error, QStringLiteral("AVB 链公钥长度不同"));
    }
    const quint32 nameLength = readBe32(descriptor.raw, 20);
    const quint32 keyLength = readBe32(descriptor.raw, 24);
    if (static_cast<quint64>(92) + nameLength + keyLength
        > static_cast<quint64>(descriptor.raw.size())) {
        return fail(error, QStringLiteral("AVB 链公钥长度不同"));
    }
    if (out) *out = descriptor.raw.mid(92 + nameLength, keyLength);
    return true;
}

/// 校验一个 chain 分区：取分区内嵌 vbmeta 的签名，必须由描述符里的公钥签发。
bool verifyChainPartition(const DescriptorView& descriptor, const QByteArray& image,
                          QString* error)
{
    QByteArray publicKey;
    if (!chainPublicKey(descriptor, &publicKey, error)) return false;
    QByteArray inner;
    if (!innerVbmetaOf(image, &inner, error)) return false;
    return Avb::verifySignature(inner, sha256Hex(publicKey), error);
}

bool isTrustedAbl(const QString& ablSha, const QStringList& trusted)
{
    return trusted.contains(ablSha);
}

bool pairMatches(const FourthPlanInput& input, const char* ablSha, const char* vbmetaSystemSha)
{
    const QByteArray abl = input.images.value(QStringLiteral("abl"));
    const QByteArray vbmetaSystem = input.images.value(QStringLiteral("vbmeta_system"));
    return abl.size() == 1048576 && vbmetaSystem.size() == 65536
        && sha256Hex(abl) == QString::fromLatin1(ablSha)
        && sha256Hex(vbmetaSystem) == QString::fromLatin1(vbmetaSystemSha);
}

/// 原系统签名上下文校验（Bb.A(P_0)）：vbmeta_system 的 *.fingerprint 属性。
bool verifyStockSigning(const QByteArray& vbmetaSystemImage, const FourthStockSigning& stock,
                        QString* error)
{
    QByteArray vbmeta;
    if (!innerVbmetaOf(vbmetaSystemImage, &vbmeta, error)) {
        return fail(error, QStringLiteral("原系统签名缺少 vbmeta_system。"));
    }
    VbmetaView view;
    if (!makeVbmetaView(vbmeta, &view, error)) return false;
    QVector<DescriptorView> descriptors;
    if (!walkDescriptors(view, &descriptors, error)) return false;

    static const QRegularExpression modelPattern(
        QStringLiteral("^Lenovo/TB322FC(?:[/_:])"), QRegularExpression::CaseInsensitiveOption);
    static const QRegularExpression versionPattern(
        QStringLiteral("(?:^|[/_\\s])ZUXOS[_-](\\d{1,4}\\.\\d{1,4}\\.\\d{1,4}\\.\\d{1,4})"
                       "(?=[_/:\\s]|$)"),
        QRegularExpression::CaseInsensitiveOption);

    QStringList versions;
    for (const DescriptorView& descriptor : descriptors) {
        if (descriptor.tag != 0 || descriptor.raw.size() < 32) continue;
        const quint64 keyLength = readBe64(descriptor.raw, 16);
        const quint64 valueLength = readBe64(descriptor.raw, 24);
        if (keyLength < 1 || valueLength < 1
            || static_cast<quint64>(32) + keyLength + 1 + valueLength + 1
                   > static_cast<quint64>(descriptor.raw.size())) {
            return fail(error, QStringLiteral("系统签名属性长度无效。"));
        }
        const QString key =
            QString::fromUtf8(descriptor.raw.mid(32, static_cast<qsizetype>(keyLength)));
        const QString value = QString::fromUtf8(descriptor.raw.mid(
            static_cast<qsizetype>(33 + keyLength), static_cast<qsizetype>(valueLength)));
        if (!key.endsWith(QStringLiteral(".fingerprint"))) continue;
        if (!modelPattern.match(value).hasMatch()) {
            return fail(error, QStringLiteral("签名系统指纹不属于四代原系统。"));
        }
        auto matches = versionPattern.globalMatch(value);
        while (matches.hasNext()) {
            const QRegularExpressionMatch match = matches.next();
            const QString version = match.captured(1);
            if (!versions.contains(version)) versions.append(version);
        }
    }
    if (versions.size() != 1 || versions.first() != stock.firmware) {
        return fail(error,
                    QStringLiteral("Android 识别版本与所选槽位的签名系统版本不符；未开始刷写。"));
    }
    return true;
}

/// OS4 白名单单项：长度允许「等于 allowed.length」或「等于分区字节数」，比较前 allowed.length 字节。
bool os4WhitelistMatch(const QByteArray& data, qint64 allowedBytes, const char* allowedSha,
                       quint64 partitionBytes)
{
    if (data.size() != allowedBytes
        && static_cast<quint64>(data.size()) != partitionBytes) {
        return false;
    }
    if (data.size() < allowedBytes) return false;
    return sha256Hex(data.left(allowedBytes)) == QString::fromLatin1(allowedSha);
}

/// OS4 私有全链证明 + 六分区白名单（BN.A / BN.a，SPEC-AVB §5.2）。
bool verifyOs4Chain(const FourthPlanInput& input, const VbmetaView& view,
                    const QVector<DescriptorView>& descriptors, const QString& keyHash,
                    QString* error)
{
    const QByteArray vendorBoot = input.images.value(QStringLiteral("vendor_boot"));
    if (vendorBoot.size() != kOs4VendorBootBytes
        || sha256Hex(vendorBoot) != QString::fromLatin1(kOwnerVendorBootSha256)) {
        return fail(error, QStringLiteral("OS4 实际启动链不匹配：vendor_boot，未授权刷写。"));
    }

    // 1) vendor_boot 与顶层 vbmeta 都必须是 AOSP 测试密钥签名。
    QByteArray vendorBootVbmeta;
    if (!innerVbmetaOf(vendorBoot, &vendorBootVbmeta, error)) return false;
    if (!Avb::verifySignature(vendorBootVbmeta, QString::fromLatin1(kTestKeySha256), error)) {
        return false;
    }
    if (!Avb::verifySignature(view.vbmeta, QString::fromLatin1(kTestKeySha256), error)) return false;

    // 2) vendor_boot 内嵌 hash 描述符与实际 vendor_boot 内容一致。
    if (!Avb::verifyHashDescriptor(vendorBootVbmeta, QStringLiteral("vendor_boot"), vendorBoot,
                                   error)) {
        return false;
    }

    // 3) 顶层 vbmeta rollback_index / flags 必须为 0。
    if (readBe64(view.vbmeta, 112) != 0 || readBe32(view.vbmeta, 120) != 0) {
        return fail(error, QStringLiteral("OS4 配套 vbmeta 的完整启动链描述符不匹配。"));
    }

    // 4) 描述符集合必须恰为 {dtbo, init_boot, pvmfw, vendor_boot} + {boot, recovery, vbmeta_system}。
    QStringList hashNames;
    QStringList chainNames;
    for (const DescriptorView& descriptor : descriptors) {
        if (descriptor.tag == 2) hashNames.append(descriptor.name);
        else if (descriptor.tag == 4) chainNames.append(descriptor.name);
    }
    hashNames.sort();
    chainNames.sort();
    const QStringList expectedHash = { QStringLiteral("dtbo"), QStringLiteral("init_boot"),
                                       QStringLiteral("pvmfw"), QStringLiteral("vendor_boot") };
    const QStringList expectedChain = { QStringLiteral("boot"), QStringLiteral("recovery"),
                                        QStringLiteral("vbmeta_system") };
    if (hashNames != expectedHash || chainNames != expectedChain) {
        return fail(error, QStringLiteral("OS4 配套 vbmeta 的完整启动链描述符不匹配。"));
    }

    // 5) 顶层 vbmeta 的 vendor_boot 描述符必须与 vendor_boot 内嵌 vbmeta 的对应描述符逐字节相同。
    VbmetaView vendorView;
    if (!makeVbmetaView(vendorBootVbmeta, &vendorView, error)) return false;
    QVector<DescriptorView> vendorDescriptors;
    if (!walkDescriptors(vendorView, &vendorDescriptors, error)) return false;
    QByteArray topDescriptor;
    QByteArray innerDescriptor;
    for (const DescriptorView& descriptor : descriptors) {
        if (descriptor.tag == 2 && descriptor.name == QStringLiteral("vendor_boot")) {
            topDescriptor = descriptor.raw;
            break;
        }
    }
    for (const DescriptorView& descriptor : vendorDescriptors) {
        if (descriptor.tag == 2 && descriptor.name == QStringLiteral("vendor_boot")) {
            innerDescriptor = descriptor.raw;
            break;
        }
    }
    if (topDescriptor.isEmpty() || topDescriptor != innerDescriptor) {
        return fail(error, QStringLiteral("OS4 配套 vbmeta 与实际 vendor_boot 描述符不一致。"));
    }

    // 6) 六分区白名单（vendor_boot 已由上面的深校验取代）。
    struct WhitelistEntry {
        const char* partition;
        qint64 allowedBytes;
        const char* sha256;
        bool skipBecauseDeepProof;
    };
    const WhitelistEntry entries[] = {
        { "abl", 1048576, kDynamicAblSha256, false },
        { "vbmeta_system", kOs4VbmetaSystemAllowedBytes, kOs4VbmetaSystemSha256, false },
        { "vendor_boot", kOs4VendorBootBytes, kOwnerVendorBootSha256, true },
        { "recovery", kOs4RecoveryBytes, kOs4RecoverySha256, false },
        { "dtbo", kOs4DtboBytes, kOs4DtboSha256, false },
        { "pvmfw", kOs4PvmfwBytes, kOs4PvmfwSha256, false },
    };
    for (const WhitelistEntry& entry : entries) {
        if (entry.skipBecauseDeepProof) continue;
        const QString name = QString::fromLatin1(entry.partition);
        const QByteArray data = input.images.value(name);
        const quint64 partitionBytes = input.partitionBytes.value(name);
        if (data.isEmpty()
            || !os4WhitelistMatch(data, entry.allowedBytes, entry.sha256, partitionBytes)) {
            return fail(error, QStringLiteral("OS4 实际启动链不匹配：%1，未授权刷写。").arg(name));
        }
    }
    if (keyHash != QString::fromLatin1(kTestKeySha256)) {
        return fail(error, QStringLiteral("OS4 ABL 与现有 AVB 公钥不匹配，停止修补。"));
    }
    return true;
}

/// dynamic_trust.json（资源缺失时退回内置常量）。
QStringList loadDynamicTrust(Y700Resources& resources,
                             const std::function<void(const QString&)>& log)
{
    QStringList trusted;
    QString resolveError;
    const QString path =
        resources.resolve(QStringLiteral("dynamic-root/dynamic_trust.json"), &resolveError);
    if (!path.isEmpty()) {
        QByteArray bytes;
        if (readWholeFile(path, &bytes, nullptr)) {
            const QJsonDocument document = QJsonDocument::fromJson(bytes);
            const QJsonArray array =
                document.object().value(QStringLiteral("abl_sha256")).toArray();
            for (const QJsonValue& value : array) {
                const QString sha = value.toString().trimmed().toLower();
                if (!sha.isEmpty()) trusted.append(sha);
            }
        }
    }
    if (trusted.isEmpty()) {
        for (const char* sha : kTrustedAblSha256) trusted.append(QString::fromLatin1(sha));
        if (log) {
            log(QStringLiteral("dynamic_trust.json 不可用（%1），使用内置 ABL 白名单常量。")
                    .arg(resolveError));
        }
    }
    return trusted;
}

bool ensureImage(const FourthPlanInput& input, const QString& name, QByteArray* out,
                 QString* error)
{
    const auto it = input.images.constFind(name);
    if (it == input.images.constEnd() || it.value().isEmpty()) {
        return fail(error, QStringLiteral("启动链缺少输入分区：%1").arg(name));
    }
    if (out) *out = it.value();
    return true;
}

bool writeArtifact(const QString& stageDir, const QString& fileName, const QByteArray& data,
                   const std::function<void(const QString&)>& log, QString* error)
{
    const QString path = QDir(stageDir).filePath(fileName);
    if (!writeWholeFile(path, data, error)) return false;
    if (log) {
        log(QStringLiteral("已生成 %1（%2 字节，SHA256 %3）")
                .arg(fileName)
                .arg(data.size())
                .arg(sha256Hex(data)));
    }
    return true;
}

} // namespace

QStringList fourthSlotPartitions()
{
    return { QStringLiteral("boot"),      QStringLiteral("init_boot"),
             QStringLiteral("vbmeta"),    QStringLiteral("vbmeta_system"),
             QStringLiteral("abl"),       QStringLiteral("recovery"),
             QStringLiteral("dtbo"),      QStringLiteral("vendor_boot") };
}

QStringList fourthRequiredGptPartitions()
{
    QStringList names;
    for (const QString& slot : { QStringLiteral("a"), QStringLiteral("b") }) {
        for (const QString& name : fourthSlotPartitions()) {
            names.append(name + QLatin1Char('_') + slot);
        }
    }
    names.append(QStringLiteral("misc"));
    return names;
}

bool verifyFourthLayoutAnchors(const QVector<swt::edl::PartitionInfo>& partitions,
                               QString* error)
{
    for (const LayoutAnchor& anchor : kLayoutAnchors) {
        const QString name = QString::fromLatin1(anchor.name);
        const swt::edl::PartitionInfo* found = nullptr;
        int count = 0;
        for (const swt::edl::PartitionInfo& partition : partitions) {
            if (partition.name != name) continue;
            found = &partition;
            ++count;
        }
        if (count != 1 || !found) {
            return fail(error, QStringLiteral("机型分区核验失败：%1 与 TB322FC 布局不匹配，"
                                             "未授权刷写。")
                                   .arg(name));
        }
        const bool countMismatch =
            !anchor.userdata && found->sectorCount() != anchor.count;
        if (found->lun != anchor.lun || found->firstLba != anchor.start || countMismatch) {
            return fail(error, QStringLiteral("机型分区核验失败：%1 与 TB322FC 布局不匹配，"
                                             "未授权刷写。")
                                   .arg(name));
        }
    }
    return true;
}

bool verifyFourthSameSystem(const QByteArray& vbmetaSystemA, const QByteArray& vbmetaSystemB,
                            QString* error)
{
    if (vbmetaSystemA.isEmpty() || vbmetaSystemB.isEmpty()
        || sha256Hex(vbmetaSystemA) != sha256Hex(vbmetaSystemB)) {
        return fail(error,
                    QStringLiteral("A/B 底层系统不同，所选槽位不属于当前系统；未写入 Root。"));
    }
    return true;
}

bool buildFourthPlan(const FourthPlanInput& input, Y700Resources& resources,
                     const QString& stageDir, FourthPlanResult* result, QString* error)
{
    if (error) error->clear();
    if (!result) return fail(error, QStringLiteral("计划输出为空。"));
    *result = FourthPlanResult{};
    const auto log = [&input](const QString& line) {
        if (input.log) input.log(line);
    };
    result->slot = input.slot;

    // ── 0) 入参完整性 ───────────────────────────────────────────────────────
    QHash<QString, QByteArray> images;
    for (const QString& name : fourthSlotPartitions()) {
        QByteArray data;
        if (!ensureImage(input, name, &data, error)) return false;
        images.insert(name, data);
        if (input.partitionBytes.value(name) == 0) {
            return fail(error, QStringLiteral("分区容量未知：%1").arg(name));
        }
    }

    // ── 1) AOSP 测试私钥 / test-abl ─────────────────────────────────────────
    QString resolveError;
    const QString keyPath =
        resources.resolve(QStringLiteral("dynamic-root/aosp-test-avb.xml"), &resolveError);
    if (keyPath.isEmpty()) {
        return fail(error, QStringLiteral("Root 配套文件缺失或损坏：%1。请重新下载或导入配套资源。")
                               .arg(QStringLiteral("dynamic-root/aosp-test-avb.xml")));
    }
    AvbKey key;
    if (!key.loadFromDotNetXml(keyPath, error)) return false;
    if (key.publicKeySha256() != QString::fromLatin1(kTestKeySha256)) {
        return fail(error, QStringLiteral("公开 AOSP 测试密钥不匹配"));
    }

    // ── 2) 现有 vbmeta：公钥归属 + 自身验签 ─────────────────────────────────
    const QByteArray vbmetaPartition = images.value(QStringLiteral("vbmeta"));
    VbmetaInfo vbmetaInfo;
    QByteArray vbmetaRaw;
    if (!Avb::parse(vbmetaPartition, &vbmetaInfo, &vbmetaRaw, error)) return false;
    QByteArray keyBlob;
    if (!Avb::publicKeyBlob(vbmetaRaw, &keyBlob, error)) return false;
    const QString keyHash = Avb::publicKeySha256(keyBlob);
    if (keyHash != QString::fromLatin1(kOemKeySha256)
        && keyHash != QString::fromLatin1(kTestKeySha256)) {
        return fail(error, QStringLiteral("现有 AVB 公钥不属于已核验的底层，停止修补"));
    }
    if (!Avb::verifySignature(vbmetaRaw, keyHash, error)) return false;

    VbmetaView view;
    if (!makeVbmetaView(vbmetaRaw, &view, error)) return false;
    QVector<DescriptorView> descriptors;
    if (!walkDescriptors(view, &descriptors, error)) return false;

    // ── 3) 所有 hash 描述符 × 现场分区内容 ──────────────────────────────────
    for (const DescriptorView& descriptor : descriptors) {
        if (descriptor.tag != 2) continue;
        if (!images.contains(descriptor.name)) {
            return fail(error, QStringLiteral("启动链哈希缺少输入分区：%1").arg(descriptor.name));
        }
        if (!Avb::verifyHashDescriptor(vbmetaRaw, descriptor.name, images.value(descriptor.name),
                                       error)) {
            return false;
        }
    }

    // ── 4) 所有 chain 描述符 × 现场分区签名 ─────────────────────────────────
    for (const DescriptorView& descriptor : descriptors) {
        if (descriptor.tag != 4) continue;
        if (!images.contains(descriptor.name)) {
            return fail(error, QStringLiteral("启动链缺少输入分区：%1").arg(descriptor.name));
        }
        if (!verifyChainPartition(descriptor, images.value(descriptor.name), error)) return false;
    }

    // ── 5) boot / recovery 内嵌 vbmeta 自洽 ─────────────────────────────────
    for (const QString& name : { QStringLiteral("boot"), QStringLiteral("recovery") }) {
        QByteArray inner;
        if (!innerVbmetaOf(images.value(name), &inner, error)) return false;
        if (!Avb::verifyHashDescriptor(inner, name, images.value(name), error)) return false;
    }

    // ── 6) ABL 分路判定（OS4 / legacy / 白名单 / 平台证明）──────────────────
    const QByteArray abl = images.value(QStringLiteral("abl"));
    const QString ablSha = sha256Hex(abl);
    const bool os4 = ablSha == QString::fromLatin1(kDynamicAblSha256);

    if (input.adbFactsAvailable && !input.identitySupported && !os4) {
        return fail(error, QStringLiteral("移植系统实际 ABL 不属于已核验 OS4；未授权刷写。"));
    }
    if (input.stock.present) {
        if (os4) {
            return fail(error, QStringLiteral("原系统识别与 OS4 启动链冲突，停止自动签名。"));
        }
        if (!verifyStockSigning(images.value(QStringLiteral("vbmeta_system")), input.stock,
                                error)) {
            return false;
        }
    }

    QByteArray testAblBytes;
    bool writeTestAbl = false;
    if (os4) {
        if (keyHash != QString::fromLatin1(kTestKeySha256)) {
            return fail(error, QStringLiteral("OS4 ABL 与现有 AVB 公钥不匹配，停止修补。"));
        }
        if (!verifyOs4Chain(input, view, descriptors, keyHash, error)) return false;
        log(QStringLiteral("ABL：OS4 移植包（%1），保留原 ABL 并已核验六分区启动链。").arg(ablSha));
    } else if (input.stock.legacy) {
        log(QStringLiteral("ABL：原系统为 legacy（%1 < 1.5.10.183），保留原 ABL。")
                .arg(input.stock.firmware));
    } else {
        // 非 legacy：一律写入 test-abl.bin；先判定是否已命中白名单（命中可免平台证明）。
        const QStringList trusted = loadDynamicTrust(resources, input.log);
        const bool trustedAbl = isTrustedAbl(ablSha, trusted);
        const bool pair1 = pairMatches(input, kPairAbl1, kPairVbmetaSystem1);
        const bool pair2 = pairMatches(input, kPairAbl2, kPairVbmetaSystem2);
        const QString testAblPath =
            resources.resolve(QStringLiteral("dynamic-root/test-abl.bin"), &resolveError);
        if (testAblPath.isEmpty()) {
            return fail(error,
                        QStringLiteral("Root 配套文件缺失或损坏：%1。请重新下载或导入配套资源。")
                            .arg(QStringLiteral("dynamic-root/test-abl.bin")));
        }
        if (!readWholeFile(testAblPath, &testAblBytes, error)) return false;
        if (!trustedAbl && !pair1 && !pair2) {
            if (!input.stock.present) {
                return fail(error, QStringLiteral(
                                       "当前 ABL 的签名/回滚兼容性未验证，不能自动套用免解 BL "
                                       "路线。"));
            }
            if (!proveAblSamePlatform(abl, testAblBytes, error)) return false;
            log(QStringLiteral("ABL：设备 ABL 与 test-abl.bin 平台证明通过，将写入 test-abl.bin。"));
        } else {
            log(QStringLiteral("ABL：命中已核验白名单（%1），将写入 test-abl.bin。").arg(ablSha));
        }
        writeTestAbl = true;
    }

    // ── 7) 内核处理（还原 / APatch 补丁）────────────────────────────────────
    FourthKernelOutput kernelOutput;
    if (!prepareFourthKernel(images.value(QStringLiteral("boot")), input.profile, resources,
                             stageDir, input.log, &kernelOutput, error)) {
        return false;
    }
    const bool bootChanged = kernelOutput.bootChanged;
    log(QStringLiteral("内核处理完成：boot %1。")
            .arg(bootChanged ? QStringLiteral("需要重建") : QStringLiteral("保持原样")));

    // ── 8) boot 镜像（仅在 boot 变化时重建）────────────────────────────────
    QByteArray newBoot = images.value(QStringLiteral("boot"));
    QByteArray bootContent;
    if (bootChanged) {
        QByteArray header = newBoot.left(4096);
        auto* headerBytes = reinterpret_cast<quint8*>(header.data());
        const quint32 kernelSize = static_cast<quint32>(kernelOutput.kernel.size());
        headerBytes[8] = static_cast<quint8>(kernelSize & 0xFFu);
        headerBytes[9] = static_cast<quint8>((kernelSize >> 8) & 0xFFu);
        headerBytes[10] = static_cast<quint8>((kernelSize >> 16) & 0xFFu);
        headerBytes[11] = static_cast<quint8>((kernelSize >> 24) & 0xFFu);
        bootContent = padToPage(header + kernelOutput.kernel);

        QByteArray originalInner;
        if (!innerVbmetaOf(images.value(QStringLiteral("boot")), &originalInner, error)) {
            return false;
        }
        QHash<QString, QByteArray> hashes;
        hashes.insert(QStringLiteral("boot"), bootContent);
        QByteArray newInner;
        if (!Avb::rebuildSigned(originalInner, hashes, {}, key, &newInner, error)) return false;
        if (!assembleAvbImage(images.value(QStringLiteral("boot")), bootContent, newInner, 4096,
                              &newBoot, error)) {
            return false;
        }
        if (!Avb::verifyHashDescriptor(newInner, QStringLiteral("boot"), newBoot, error)) {
            return false;
        }
    }

    // ── 9) init_boot 镜像（LKM 注入 / APatch 还原 + AVB 重签）───────────────
    QByteArray initBootRaw;
    if (!buildFourthInitBootContent(images.value(QStringLiteral("init_boot")), input.profile,
                                    input.log, &initBootRaw, error)) {
        return false;
    }
    const QByteArray initBootContent = padToPage(initBootRaw);
    QByteArray initBoot = images.value(QStringLiteral("init_boot"));
    {
        QByteArray originalInner;
        if (!innerVbmetaOf(images.value(QStringLiteral("init_boot")), &originalInner, error)) {
            return false;
        }
        QHash<QString, QByteArray> hashes;
        hashes.insert(QStringLiteral("init_boot"), initBootContent);
        QByteArray newInner;
        if (!Avb::rebuildSigned(originalInner, hashes, {}, key, &newInner, error)) return false;
        if (!assembleAvbImage(images.value(QStringLiteral("init_boot")), initBootContent, newInner,
                              4096, &initBoot, error)) {
            return false;
        }
        if (!Avb::verifyHashDescriptor(newInner, QStringLiteral("init_boot"), initBoot, error)) {
            return false;
        }
    }

    // ── 10) 顶层 vbmeta：hash 描述符 + chain 公钥 + 重签 ────────────────────
    QHash<QString, QByteArray> hashes;
    hashes.insert(QStringLiteral("init_boot"), initBootContent);
    QHash<QString, QByteArray> chainOverrides;
    bool hasBootChain = false;
    bool hasBootHash = false;
    for (const DescriptorView& descriptor : descriptors) {
        if (descriptor.name != QStringLiteral("boot")) continue;
        if (descriptor.tag == 4) hasBootChain = true;
        if (descriptor.tag == 2) hasBootHash = true;
    }
    if (bootChanged) {
        if (hasBootChain) {
            chainOverrides.insert(QStringLiteral("boot"), key.avbPublicKeyBlob());
        } else if (hasBootHash) {
            hashes.insert(QStringLiteral("boot"), bootContent);
        } else {
            return fail(error, QStringLiteral("启动链描述符缺少 boot，无法安全重签。"));
        }
    }
    QByteArray newVbmeta;
    if (!Avb::rebuildSigned(vbmetaPartition, hashes, chainOverrides, key, &newVbmeta, error)) {
        return false;
    }
    if (newVbmeta.size() != vbmetaPartition.size()) {
        return fail(error, QStringLiteral("重签后的 vbmeta 长度与分区不一致，停止修补。"));
    }

    // ── 11) 生成后自检（原工具 BJ.A 第 21–23 步）────────────────────────────
    VbmetaInfo newInfo;
    QByteArray newRaw;
    if (!Avb::parse(newVbmeta, &newInfo, &newRaw, error)) return false;
    if (!Avb::verifySignature(newRaw, QString::fromLatin1(kTestKeySha256), error)) {
        return fail(error, QStringLiteral("启动链公钥不匹配"));
    }
    VbmetaView newView;
    if (!makeVbmetaView(newRaw, &newView, error)) return false;
    QVector<DescriptorView> newDescriptors;
    if (!walkDescriptors(newView, &newDescriptors, error)) return false;

    QHash<QString, QByteArray> merged = images;
    merged.insert(QStringLiteral("init_boot"), initBoot);
    if (bootChanged) merged.insert(QStringLiteral("boot"), newBoot);
    merged.insert(QStringLiteral("vbmeta"), newVbmeta);
    if (os4) merged.insert(QStringLiteral("abl"), abl);

    for (const DescriptorView& descriptor : newDescriptors) {
        if (descriptor.tag == 2) {
            if (!merged.contains(descriptor.name)) {
                return fail(error,
                            QStringLiteral("启动链哈希缺少输入分区：%1").arg(descriptor.name));
            }
            if (!Avb::verifyHashDescriptor(newRaw, descriptor.name, merged.value(descriptor.name),
                                           error)) {
                return false;
            }
        } else if (descriptor.tag == 4) {
            if (!merged.contains(descriptor.name)) {
                return fail(error, QStringLiteral("启动链缺少输入分区：%1").arg(descriptor.name));
            }
            if (!verifyChainPartition(descriptor, merged.value(descriptor.name), error)) {
                return false;
            }
        }
    }
    {
        QByteArray finalBootInner;
        if (!innerVbmetaOf(newBoot, &finalBootInner, error)) return false;
        if (!Avb::verifyHashDescriptor(finalBootInner, QStringLiteral("boot"), newBoot, error)) {
            return false;
        }
    }
    if (input.identitySupported && !os4 && input.stock.present && input.stock.legacy) {
        log(QStringLiteral("原系统签名核验通过：%1（legacy 分路，保留 ABL）。")
                .arg(input.stock.firmware));
    }
    if (os4) {
        log(QStringLiteral("OS4 全链自检通过：vendor_boot / vbmeta 测试密钥签名与描述符集合一致。"));
    }

    // ── 12) 写集与产物 ─────────────────────────────────────────────────────
    QStringList writtenParts;
    if (input.stock.legacy) {
        if (bootChanged) writtenParts.append(QStringLiteral("boot"));
        writtenParts.append(QStringLiteral("init_boot"));
        writtenParts.append(QStringLiteral("vbmeta"));
    } else {
        writtenParts.append(QStringLiteral("boot"));
        writtenParts.append(QStringLiteral("init_boot"));
        writtenParts.append(QStringLiteral("vbmeta"));
        writtenParts.append(QStringLiteral("abl"));
    }

    QHash<QString, QByteArray> outputs;
    outputs.insert(QStringLiteral("boot"), newBoot);
    outputs.insert(QStringLiteral("init_boot"), initBoot);
    outputs.insert(QStringLiteral("vbmeta"), newVbmeta);
    if (os4) {
        outputs.insert(QStringLiteral("abl"), abl);
    } else {
        outputs.insert(QStringLiteral("abl"), writeTestAbl ? testAblBytes : abl);
    }

    for (const QString& name : writtenParts) {
        const QByteArray data = outputs.value(name);
        const quint64 expected = input.partitionBytes.value(name);
        if (expected == 0 || static_cast<quint64>(data.size()) != expected) {
            return fail(error, QStringLiteral("生成镜像长度或 SHA256 不符：%1").arg(name));
        }
        const QString fileName = QStringLiteral("root_%1_%2.bin").arg(input.slot, name);
        if (!writeArtifact(stageDir, fileName, data, input.log, error)) return false;
        result->filePaths.insert(name, QDir(stageDir).filePath(fileName));
        result->hashes.insert(name, sha256Hex(data));
    }

    result->writtenParts = writtenParts;
    result->bootChanged = bootChanged;
    result->os4 = os4;
    result->legacy = input.stock.legacy;
    result->ablWritten = writtenParts.contains(QStringLiteral("abl"));
    if (result->ablWritten) {
        result->ablSource = os4 ? QStringLiteral("device") : QStringLiteral("test-abl");
    }
    result->apatchPatched = kernelOutput.apatchPatched;
    return true;
}

} // namespace kc::root
