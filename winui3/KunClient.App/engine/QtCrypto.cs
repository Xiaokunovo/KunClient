// ─────────────────────────────────────────────────────────────────────────────
//  QtCrypto —— 与 Qt kc/security/* 逐字对齐的加密原语（Windows CNG 口径）
//    · SHA-256 / HMAC-SHA256：BCRYPT_SHA256，与 Qt 实现字节级一致
//    · HKDF-SHA256（RFC 5869 §2.2）：salt 为空时等价 HashLen 个零字节
//    · AES-256-GCM：标准 GCM，16 字节 tag；线上帧 = 密文 || tag（与 CNG 输出一致）
//    · AAD 由调用方给（服务端约定 "KunClient-ENC-v1"），12 字节 IV
//  .NET 的 HKDF / SHA256 / HMACSHA256 / AesGcm 与 CNG 对同一组输入必产生同一组输出。
// ─────────────────────────────────────────────────────────────────────────────
using System.Security.Cryptography;
using System.Text;

namespace KunClient.WinUI.Engine;

internal static class QtCrypto
{
    public static byte[] HmacSha256(byte[] key, byte[] data)
        => new HMACSHA256(key).ComputeHash(data);

    public static string Sha256HexLower(byte[] data)
        => Convert.ToHexString(SHA256.HashData(data)).ToLowerInvariant();

    public static string ToLowerHex(byte[] data)
        => Convert.ToHexString(data).ToLowerInvariant();

    /// <summary>RFC 5869 HKDF-SHA256；ikm 不足 32 字节时按字节使用（调用方负责长度）。</summary>
    public static byte[] HkdfSha256(byte[] ikm, byte[] salt, byte[] info, int length)
        => HKDF.DeriveKey(HashAlgorithmName.SHA256, ikm, length,
                          salt.Length == 0 ? null : salt, info);

    /// <summary>AES-256-GCM 加密；返回 密文 || 16 字节 tag（与 kc::crypto::aesGcmEncrypt 同款）。</summary>
    public static byte[] AesGcmSeal(byte[] key, byte[] iv, byte[] plaintext, byte[] aad)
    {
        if (key.Length != 32 || iv.Length != 12)
            throw new ArgumentException("AES-256-GCM 需要 32 字节密钥和 12 字节 IV");

        byte[] ciphertext = new byte[plaintext.Length];
        byte[] tag = new byte[16];
        using AesGcm gcm = new(key, tag.Length);
        gcm.Encrypt(iv, plaintext, ciphertext, tag, aad);

        byte[] sealedBytes = new byte[ciphertext.Length + tag.Length];
        Buffer.BlockCopy(ciphertext, 0, sealedBytes, 0, ciphertext.Length);
        Buffer.BlockCopy(tag, 0, sealedBytes, ciphertext.Length, tag.Length);
        return sealedBytes;
    }

    /// <summary>AES-256-GCM 解密；输入 密文 || 16 字节 tag。失败返回 false（不泄露原因）。</summary>
    public static bool AesGcmOpen(byte[] key, byte[] iv, byte[] ciphertextWithTag, byte[] aad, out byte[] plaintext)
    {
        plaintext = Array.Empty<byte>();
        if (key.Length != 32 || iv.Length != 12 || ciphertextWithTag.Length < 16)
            return false;

        int ciphertextLen = ciphertextWithTag.Length - 16;
        byte[] ciphertext = new byte[ciphertextLen];
        byte[] tag = new byte[16];
        Buffer.BlockCopy(ciphertextWithTag, 0, ciphertext, 0, ciphertextLen);
        Buffer.BlockCopy(ciphertextWithTag, ciphertextLen, tag, 0, 16);

        byte[] outBytes = new byte[ciphertextLen];
        try
        {
            using AesGcm gcm = new(key, tag.Length);
            gcm.Decrypt(iv, ciphertext, tag, outBytes, aad);
            plaintext = outBytes;
            return true;
        }
        catch (CryptographicException)
        {
            return false;   // STATUS_AUTH_TAG_MISMATCH 同口径：不区分原因
        }
    }
}
