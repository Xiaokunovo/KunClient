#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  AesGcm —— AES-256-GCM + HKDF-SHA256（Windows CNG 后端）
//
//  用途：KunClient v2 API 的请求/响应报文体加密。协议见 ApiClient.h 顶部说明
//  与 _archive/server/server.js 的 apiEncGuard：
//    · 会话密钥 = HKDF-SHA256(hex(secret), salt=sid, info='kunclient-enc-v1/c2s|s2c')
//    · 每条报文随机 12 字节 IV，GCM tag 16 字节，AAD 固定 'KunClient-ENC-v1'
//    · 密文与 tag 拼接后 base64，放进 JSON 信封
//
//  🔴 只支持 AES-256（密钥 32 字节）。密钥/IV 不落盘、不写日志。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QString>

namespace kc::crypto {

/// RFC 5869 HKDF-SHA256。length 上限 255*32（本工程只用 32）。
/// 失败（CNG 不可用 / 参数越界）返回空 QByteArray。
QByteArray hkdfSha256(const QByteArray& ikm, const QByteArray& salt,
                      const QByteArray& info, int length);

/// AES-256-GCM 加密。iv 必须 12 字节，key 必须 32 字节。
/// 输出 ciphertextWithTag = ciphertext || 16 字节 tag。
/// 失败返回 false，error 可选接收中文原因（不包含密钥材料）。
bool aesGcmEncrypt(const QByteArray& key, const QByteArray& iv,
                   const QByteArray& plaintext, const QByteArray& aad,
                   QByteArray* ciphertextWithTag, QString* error = nullptr);

/// AES-256-GCM 解密。ciphertextWithTag 末尾 16 字节是 tag。
/// 认证失败（篡改 / 密钥不对 / AAD 不对）返回 false，绝不输出半截明文。
bool aesGcmDecrypt(const QByteArray& key, const QByteArray& iv,
                   const QByteArray& ciphertextWithTag, const QByteArray& aad,
                   QByteArray* plaintext, QString* error = nullptr);

} // namespace kc::crypto
