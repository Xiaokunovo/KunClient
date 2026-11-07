#include "kc/root/avb/AvbKey.h"

#include "kc/root/avb/Avb.h"
#include "kc/security/Sha256.h"

#include <QFile>
#include <QtGlobal>

#include <cstring>

#ifdef Q_OS_WIN
#  include <windows.h>
#  include <bcrypt.h>
#else
#  error "kc::root::AvbKey 目前只实现了 Windows CNG 后端（本工程只出 Windows 产物）"
#endif

// ─────────────────────────────────────────────────────────────────────────────
//  .NET RSACryptoServiceProvider.FromXmlString 私钥 XML → Windows CNG 私钥句柄。
//
//  权威规范：docs/root/SPEC-AVB.md §1.4（公钥 blob）、§2.4（签名步骤）、§6.2。
//  XML 里的整数全部是 base64 编码的**大端无符号**整数；CNG 的 BCRYPT_*_BLOB
//  同样按**大端**存放这些整数（实测 Windows BCryptExportKey 导出的 blob 就是
//  大端；用大端构造才能被 BCryptImportKeyPair 接受并校验通过）。
//
//  BCRYPT_RSAFULLPRIVATE_BLOB 数据顺序（Windows SDK bcrypt.h）：
//      e ‖ n ‖ p ‖ q ‖ dp ‖ dq ‖ qi ‖ d      （全部大端，长度由 BCRYPT_RSAKEY_BLOB 头给出）
//  头 24 字节：Magic(BCRYPT_RSAFULLPRIVATE_MAGIC) / BitLength / cbPublicExp /
//              cbModulus / cbPrime1 / cbPrime2。
// ─────────────────────────────────────────────────────────────────────────────

namespace kc::root {
namespace {

/// 从 <RSAKeyValue> XML 中取一个元素并 base64 解码。
bool readXmlElement(const QString& xml, const QString& name, QByteArray* out, QString* error)
{
    const QString open = QLatin1Char('<') + name + QLatin1Char('>');
    const QString close = QStringLiteral("</") + name + QLatin1Char('>');
    const qsizetype begin = xml.indexOf(open);
    if (begin < 0) {
        if (error != nullptr)
            *error = QStringLiteral("测试密钥 XML 缺少字段：") + name;
        return false;
    }
    const qsizetype valueBegin = begin + open.size();
    const qsizetype end = xml.indexOf(close, valueBegin);
    if (end < 0) {
        if (error != nullptr)
            *error = QStringLiteral("测试密钥 XML 字段未闭合：") + name;
        return false;
    }
    const QByteArray base64 = xml.mid(valueBegin, end - valueBegin).trimmed().toLatin1();
    const QByteArray decoded = QByteArray::fromBase64(base64);
    if (decoded.isEmpty()) {
        if (error != nullptr)
            *error = QStringLiteral("测试密钥 XML 字段不是合法 base64：") + name;
        return false;
    }
    *out = decoded;
    return true;
}

QString ntStatusText(NTSTATUS status)
{
    return QStringLiteral(" 失败（NTSTATUS 0x")
        + QString::number(static_cast<quint32>(status), 16) + QLatin1Char(')');
}

} // namespace

struct AvbKey::Impl
{
#ifdef Q_OS_WIN
    BCRYPT_ALG_HANDLE alg = nullptr;
    BCRYPT_KEY_HANDLE privateKey = nullptr;
    BCRYPT_KEY_HANDLE publicKey = nullptr;
#endif
    QByteArray modulusBigEndian;
    QByteArray exponentBigEndian;

    ~Impl()
    {
#ifdef Q_OS_WIN
        if (publicKey != nullptr)
            BCryptDestroyKey(publicKey);
        if (privateKey != nullptr)
            BCryptDestroyKey(privateKey);
        if (alg != nullptr)
            BCryptCloseAlgorithmProvider(alg, 0);
#endif
    }
};

AvbKey::AvbKey() = default;

AvbKey::~AvbKey()
{
    delete m_impl;
    m_impl = nullptr;
}

bool AvbKey::loadFromDotNetXml(const QString& path, QString* error)
{
    delete m_impl;
    m_impl = nullptr;
    m_loaded = false;
    m_bits = 0;

    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        if (error != nullptr)
            *error = QStringLiteral("无法读取测试密钥 XML：") + path;
        return false;
    }
    const QString xml = QString::fromUtf8(file.readAll());
    file.close();

    QByteArray modulus;
    QByteArray exponent;
    QByteArray prime1;
    QByteArray prime2;
    QByteArray exponent1;
    QByteArray exponent2;
    QByteArray coefficient;
    QByteArray privateExponent;
    const struct
    {
        const char* name;
        QByteArray* value;
    } fields[] = {
        {"Modulus", &modulus},      {"Exponent", &exponent},
        {"P", &prime1},             {"Q", &prime2},
        {"DP", &exponent1},         {"DQ", &exponent2},
        {"InverseQ", &coefficient}, {"D", &privateExponent},
    };
    for (const auto& field : fields) {
        if (!readXmlElement(xml, QString::fromLatin1(field.name), field.value, error))
            return false;
    }

    const qsizetype modulusBytes = modulus.size();
    const int bits = static_cast<int>(modulusBytes * 8);
    if (modulusBytes < 256 || bits <= 0) {
        if (error != nullptr)
            *error = QStringLiteral("测试密钥位数不受支持。");
        return false;
    }
    const qsizetype primeBytes = modulusBytes / 2;
    if (prime1.size() != primeBytes || prime2.size() != primeBytes
        || exponent1.size() != primeBytes || exponent2.size() != primeBytes
        || coefficient.size() != primeBytes || privateExponent.size() != modulusBytes
        || exponent.isEmpty()) {
        if (error != nullptr)
            *error = QStringLiteral("测试密钥 XML 各字段长度不符。");
        return false;
    }

#ifdef Q_OS_WIN
    auto* impl = new Impl();
    impl->modulusBigEndian = modulus;
    impl->exponentBigEndian = exponent;

    BCRYPT_RSAKEY_BLOB header = {};
    static_assert(sizeof(BCRYPT_RSAKEY_BLOB) == 24, "BCRYPT_RSAKEY_BLOB 大小应为 24");
    header.Magic = BCRYPT_RSAFULLPRIVATE_MAGIC;
    header.BitLength = static_cast<ULONG>(bits);
    header.cbPublicExp = static_cast<ULONG>(exponent.size());
    header.cbModulus = static_cast<ULONG>(modulus.size());
    header.cbPrime1 = static_cast<ULONG>(prime1.size());
    header.cbPrime2 = static_cast<ULONG>(prime2.size());

    QByteArray blob(reinterpret_cast<const char*>(&header), sizeof(header));
    blob.append(exponent);
    blob.append(modulus);
    blob.append(prime1);
    blob.append(prime2);
    blob.append(exponent1);
    blob.append(exponent2);
    blob.append(coefficient);
    blob.append(privateExponent);

    NTSTATUS status = BCryptOpenAlgorithmProvider(&impl->alg, BCRYPT_RSA_ALGORITHM, nullptr, 0);
    if (status < 0) {
        if (error != nullptr)
            *error = QStringLiteral("打开 CNG RSA 提供者") + ntStatusText(status);
        delete impl;
        return false;
    }
    status = BCryptImportKeyPair(impl->alg, nullptr, BCRYPT_RSAFULLPRIVATE_BLOB,
                                 &impl->privateKey,
                                 reinterpret_cast<PUCHAR>(blob.data()),
                                 static_cast<ULONG>(blob.size()), 0);
    if (status < 0) {
        if (error != nullptr)
            *error = QStringLiteral("导入 CNG RSA 私钥") + ntStatusText(status);
        delete impl;
        return false;
    }

    // 公钥句柄（验签自检用）：BCRYPT_RSAPUBLIC_BLOB = Magic/BitLength/cbExp/cbMod/0/0 ‖ e ‖ n。
    BCRYPT_RSAKEY_BLOB publicHeader = {};
    publicHeader.Magic = BCRYPT_RSAPUBLIC_MAGIC;
    publicHeader.BitLength = static_cast<ULONG>(bits);
    publicHeader.cbPublicExp = static_cast<ULONG>(exponent.size());
    publicHeader.cbModulus = static_cast<ULONG>(modulus.size());
    QByteArray publicBlob(reinterpret_cast<const char*>(&publicHeader), sizeof(publicHeader));
    publicBlob.append(exponent);
    publicBlob.append(modulus);
    status = BCryptImportKeyPair(impl->alg, nullptr, BCRYPT_RSAPUBLIC_BLOB, &impl->publicKey,
                                 reinterpret_cast<PUCHAR>(publicBlob.data()),
                                 static_cast<ULONG>(publicBlob.size()), 0);
    if (status < 0) {
        if (error != nullptr)
            *error = QStringLiteral("导入 CNG RSA 公钥") + ntStatusText(status);
        delete impl;
        return false;
    }

    m_impl = impl;
    m_bits = bits;
    m_loaded = true;
    return true;
#else
    if (error != nullptr)
        *error = QStringLiteral("当前平台不支持 CNG RSA。");
    return false;
#endif
}

QByteArray AvbKey::avbPublicKeyBlob() const
{
    if (!m_loaded || m_impl == nullptr || m_bits <= 0)
        return {};
    QString error;
    return Avb::buildPublicKeyBlob(m_bits, m_impl->modulusBigEndian, &error);
}

QString AvbKey::publicKeySha256() const
{
    const QByteArray blob = avbPublicKeyBlob();
    if (blob.isEmpty())
        return {};
    const QByteArray digest = kc::crypto::sha256(blob);
    if (digest.size() != 32)
        return {};
    return QString::fromLatin1(digest.toHex());
}

bool AvbKey::signSha256(const QByteArray& digest32, QByteArray* signature, QString* error) const
{
    if (signature == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("签名输出为空。");
        return false;
    }
    signature->clear();
    if (digest32.size() != 32) {
        if (error != nullptr)
            *error = QStringLiteral("摘要长度必须为 32 字节。");
        return false;
    }
    if (!m_loaded || m_impl == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("测试密钥尚未加载。");
        return false;
    }
#ifdef Q_OS_WIN
    BCRYPT_PKCS1_PADDING_INFO padding = {};
    padding.pszAlgId = BCRYPT_SHA256_ALGORITHM;
    ULONG signatureBytes = static_cast<ULONG>(m_bits / 8);
    signature->resize(static_cast<qsizetype>(signatureBytes));
    ULONG written = 0;
    const NTSTATUS status =
        BCryptSignHash(m_impl->privateKey, &padding,
                       reinterpret_cast<PUCHAR>(const_cast<char*>(digest32.constData())),
                       static_cast<ULONG>(digest32.size()),
                       reinterpret_cast<PUCHAR>(signature->data()), signatureBytes, &written,
                       BCRYPT_PAD_PKCS1);
    if (status < 0) {
        signature->clear();
        if (error != nullptr)
            *error = QStringLiteral("RSA 签名") + ntStatusText(status);
        return false;
    }
    if (written != signatureBytes) {
        signature->clear();
        if (error != nullptr)
            *error = QStringLiteral("RSA 签名长度不符。");
        return false;
    }
    return true;
#else
    if (error != nullptr)
        *error = QStringLiteral("当前平台不支持 CNG RSA。");
    return false;
#endif
}

bool AvbKey::verifySha256(const QByteArray& digest32, const QByteArray& signature,
                          QString* error) const
{
    if (digest32.size() != 32) {
        if (error != nullptr)
            *error = QStringLiteral("摘要长度必须为 32 字节。");
        return false;
    }
    if (!m_loaded || m_impl == nullptr) {
        if (error != nullptr)
            *error = QStringLiteral("测试密钥尚未加载。");
        return false;
    }
#ifdef Q_OS_WIN
    BCRYPT_PKCS1_PADDING_INFO padding = {};
    padding.pszAlgId = BCRYPT_SHA256_ALGORITHM;
    const NTSTATUS status =
        BCryptVerifySignature(m_impl->publicKey, &padding,
                              reinterpret_cast<PUCHAR>(const_cast<char*>(digest32.constData())),
                              static_cast<ULONG>(digest32.size()),
                              reinterpret_cast<PUCHAR>(const_cast<char*>(signature.constData())),
                              static_cast<ULONG>(signature.size()), BCRYPT_PAD_PKCS1);
    if (status < 0) {
        if (error != nullptr)
            *error = QStringLiteral("RSA 签名无效。");
        return false;
    }
    return true;
#else
    Q_UNUSED(signature);
    if (error != nullptr)
        *error = QStringLiteral("当前平台不支持 CNG RSA。");
    return false;
#endif
}

} // namespace kc::root
