#include "kc/security/AesGcm.h"

#include "kc/security/Sha256.h"

#include <QtGlobal>

#ifdef Q_OS_WIN
#  include <windows.h>
#  include <bcrypt.h>          // 需要链接 bcrypt（见 CMakeLists 的 WIN32 链接段）
#else
#  error "kc::crypto::AesGcm 目前只实现了 Windows CNG 后端（本工程只出 Windows 产物）"
#endif

namespace kc::crypto {
namespace {

#ifdef Q_OS_WIN

constexpr int kAes256KeyLen = 32;
constexpr int kGcmIvLen = 12;
constexpr int kGcmTagLen = 16;

QString cngError(const char* what, LONG status)
{
    return QStringLiteral("%1失败（CNG 0x%2）")
        .arg(QString::fromLatin1(what))
        .arg(static_cast<quint32>(status), 8, 16, QLatin1Char('0'));
}

void setError(QString* error, const QString& text)
{
    if (error) *error = text;
}

/// BCrypt 算法提供者句柄的 RAII 包装。
struct AlgHandle
{
    BCRYPT_ALG_HANDLE h = nullptr;
    ~AlgHandle()
    {
        if (h) BCryptCloseAlgorithmProvider(h, 0);
    }
    AlgHandle() = default;
    AlgHandle(const AlgHandle&) = delete;
    AlgHandle& operator=(const AlgHandle&) = delete;
};

/// BCrypt 对称密钥句柄的 RAII 包装。keyObject 必须比句柄活得久。
struct KeyHandle
{
    BCRYPT_KEY_HANDLE h = nullptr;
    ~KeyHandle()
    {
        if (h) BCryptDestroyKey(h);
    }
    KeyHandle() = default;
    KeyHandle(const KeyHandle&) = delete;
    KeyHandle& operator=(const KeyHandle&) = delete;
};

bool openAesGcm(AlgHandle& alg)
{
    if (BCryptOpenAlgorithmProvider(&alg.h, BCRYPT_AES_ALGORITHM, nullptr, 0) != 0)
        return false;
    // 🔴 GCM 不是默认链模式；不显式设置会按 CBC 处理，加密结果完全对不上。
    return BCryptSetProperty(alg.h, BCRYPT_CHAINING_MODE,
                             reinterpret_cast<PUCHAR>(const_cast<wchar_t*>(BCRYPT_CHAIN_MODE_GCM)),
                             sizeof(BCRYPT_CHAIN_MODE_GCM), 0) == 0;
}

bool importKey(BCRYPT_ALG_HANDLE alg, const QByteArray& key,
               KeyHandle& out, QByteArray& keyObject)
{
    ULONG objectLen = 0;
    ULONG written = 0;
    if (BCryptGetProperty(alg, BCRYPT_OBJECT_LENGTH,
                          reinterpret_cast<PUCHAR>(&objectLen), sizeof(objectLen),
                          &written, 0) != 0)
        return false;
    keyObject.resize(static_cast<int>(objectLen));
    return BCryptGenerateSymmetricKey(
               alg, &out.h,
               reinterpret_cast<PUCHAR>(keyObject.data()), objectLen,
               reinterpret_cast<PUCHAR>(const_cast<char*>(key.constData())),
               static_cast<ULONG>(key.size()), 0) == 0;
}

void initAuthInfo(BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO& info,
                  const QByteArray& iv, const QByteArray& aad, PUCHAR tag)
{
    BCRYPT_INIT_AUTH_MODE_INFO(info);
    info.pbNonce = reinterpret_cast<PUCHAR>(const_cast<char*>(iv.constData()));
    info.cbNonce = static_cast<ULONG>(iv.size());
    info.pbAuthData = aad.isEmpty()
                          ? nullptr
                          : reinterpret_cast<PUCHAR>(const_cast<char*>(aad.constData()));
    info.cbAuthData = static_cast<ULONG>(aad.size());
    info.pbTag = tag;
    info.cbTag = kGcmTagLen;
}

#endif // Q_OS_WIN

} // namespace

QByteArray hkdfSha256(const QByteArray& ikm, const QByteArray& salt,
                      const QByteArray& info, int length)
{
    if (length <= 0 || length > 255 * 32) return {};

    // RFC 5869 §2.2：salt 为空时等价于 HashLen 个零字节。
    const QByteArray effectiveSalt = salt.isEmpty() ? QByteArray(32, '\0') : salt;
    const QByteArray prk = hmacSha256(effectiveSalt, ikm);
    if (prk.size() != 32) return {};

    QByteArray okm;
    QByteArray previous;
    for (int counter = 1; okm.size() < length; ++counter) {
        QByteArray block = previous;
        block.append(info);
        block.append(static_cast<char>(counter));
        previous = hmacSha256(prk, block);
        if (previous.size() != 32) return {};
        okm.append(previous);
    }
    return okm.left(length);
}

bool aesGcmEncrypt(const QByteArray& key, const QByteArray& iv,
                   const QByteArray& plaintext, const QByteArray& aad,
                   QByteArray* ciphertextWithTag, QString* error)
{
    if (ciphertextWithTag == nullptr) {
        setError(error, QStringLiteral("AES-GCM 加密失败：输出参数为空"));
        return false;
    }
    if (key.size() != kAes256KeyLen || iv.size() != kGcmIvLen) {
        setError(error, QStringLiteral("AES-GCM 加密失败：密钥或 IV 长度不正确"));
        return false;
    }

#ifdef Q_OS_WIN
    AlgHandle alg;
    if (!openAesGcm(alg)) {
        setError(error, QStringLiteral("AES-GCM 加密失败：无法初始化 CNG"));
        return false;
    }
    KeyHandle keyHandle;
    QByteArray keyObject;
    if (!importKey(alg.h, key, keyHandle, keyObject)) {
        setError(error, QStringLiteral("AES-GCM 加密失败：无法导入会话密钥"));
        return false;
    }

    // GCM 输出与明文等长；多留 16 字节只为避免某些 CNG 版本把 tag 也写进输出缓冲。
    QByteArray ciphertext(qMax(1, plaintext.size() + kGcmTagLen), '\0');
    QByteArray tag(kGcmTagLen, '\0');
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO info;
    initAuthInfo(info, iv, aad, reinterpret_cast<PUCHAR>(tag.data()));

    ULONG outLen = 0;
    const LONG status = BCryptEncrypt(
        keyHandle.h,
        plaintext.isEmpty()
            ? nullptr
            : reinterpret_cast<PUCHAR>(const_cast<char*>(plaintext.constData())),
        static_cast<ULONG>(plaintext.size()), &info, nullptr, 0,
        reinterpret_cast<PUCHAR>(ciphertext.data()),
        static_cast<ULONG>(ciphertext.size()), &outLen, 0);
    if (status < 0) {
        setError(error, cngError("AES-GCM 加密", status));
        return false;
    }
    if (outLen != static_cast<ULONG>(plaintext.size())) {
        setError(error, QStringLiteral("AES-GCM 加密失败：输出长度异常"));
        return false;
    }

    ciphertext.truncate(static_cast<int>(outLen));
    ciphertextWithTag->clear();
    ciphertextWithTag->append(ciphertext);
    ciphertextWithTag->append(tag);
    return true;
#else
    Q_UNUSED(plaintext);
    Q_UNUSED(aad);
    Q_UNUSED(ciphertextWithTag);
    setError(error, QStringLiteral("AES-GCM 加密失败：当前平台不支持"));
    return false;
#endif
}

bool aesGcmDecrypt(const QByteArray& key, const QByteArray& iv,
                   const QByteArray& ciphertextWithTag, const QByteArray& aad,
                   QByteArray* plaintext, QString* error)
{
    if (plaintext == nullptr) {
        setError(error, QStringLiteral("AES-GCM 解密失败：输出参数为空"));
        return false;
    }
    if (key.size() != kAes256KeyLen || iv.size() != kGcmIvLen
        || ciphertextWithTag.size() < kGcmTagLen) {
        setError(error, QStringLiteral("AES-GCM 解密失败：密钥、IV 或密文长度不正确"));
        return false;
    }

#ifdef Q_OS_WIN
    const QByteArray ciphertext = ciphertextWithTag.left(ciphertextWithTag.size() - kGcmTagLen);
    QByteArray tag = ciphertextWithTag.right(kGcmTagLen);

    AlgHandle alg;
    if (!openAesGcm(alg)) {
        setError(error, QStringLiteral("AES-GCM 解密失败：无法初始化 CNG"));
        return false;
    }
    KeyHandle keyHandle;
    QByteArray keyObject;
    if (!importKey(alg.h, key, keyHandle, keyObject)) {
        setError(error, QStringLiteral("AES-GCM 解密失败：无法导入会话密钥"));
        return false;
    }

    QByteArray out(qMax(1, ciphertext.size()), '\0');
    BCRYPT_AUTHENTICATED_CIPHER_MODE_INFO info;
    initAuthInfo(info, iv, aad, reinterpret_cast<PUCHAR>(tag.data()));

    ULONG outLen = 0;
    const LONG status = BCryptDecrypt(
        keyHandle.h,
        ciphertext.isEmpty()
            ? nullptr
            : reinterpret_cast<PUCHAR>(const_cast<char*>(ciphertext.constData())),
        static_cast<ULONG>(ciphertext.size()), &info, nullptr, 0,
        reinterpret_cast<PUCHAR>(out.data()), static_cast<ULONG>(out.size()), &outLen, 0);
    if (status < 0) {
        // STATUS_AUTH_TAG_MISMATCH（0xC000A002）也走这里：不区分原因，避免给攻击者回执。
        setError(error, cngError("AES-GCM 解密", status));
        return false;
    }
    out.truncate(static_cast<int>(outLen));
    *plaintext = out;
    return true;
#else
    Q_UNUSED(aad);
    Q_UNUSED(plaintext);
    setError(error, QStringLiteral("AES-GCM 解密失败：当前平台不支持"));
    return false;
#endif
}

} // namespace kc::crypto
