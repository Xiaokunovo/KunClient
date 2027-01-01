#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::Avb —— Android Verified Boot（vbmeta）解析 / 验签 / 重签
//
//  移植自 Y700Remote（cold v3.2.3，.NET）的 Bg / Bo / BR 等类。四代 TB322FC
//  的「现场免解 Root」靠它：用 AOSP 公开测试密钥（aosp-test-avb.xml，RSA-4096）
//  重新签 vbmeta —— 配套的 test-abl.bin 只信任这把测试公钥，因此改写
//  boot / init_boot 后必须重算 hash 描述符并重签，否则设备拒绝启动。
//
//  🔴 AVB 里所有多字节字段都是**大端**（avbtool footer_format=">4sIIQQQ28s"、
//     AvbVBMetaImageHeader 全 BE）；不要照抄 Android boot header 的小端约定。
//     权威规范：docs/root/SPEC-AVB.md（1298 行，含全部偏移/算法/实测锚点）。
//
//  vbmeta = Header(256) + Auth + Aux + Tail
//    · Header 256 字节：magic "AVB0"、auth_size@12、aux_size@20、algorithm@28、
//      hash_offset@32/hash_size@40、signature_offset@48/signature_size@56、
//      public_key_offset@64/public_key_size@72、
//      public_key_metadata_offset@80/size@88、descriptors_offset@96/size@104、
//      rollback_index@112、flags@120、rollback_index_location@124、release_string@128；
//    · Auth：hash（32B）+ signature（RSA4096 = 512B）；
//    · Aux：public key blob + public key metadata + descriptors；
//    · Tail：其余原样。
//
//  公钥 blob（RSA）= u32BE(bits) + u32BE(n0inv) + modulus(512 BE) + rr(512 BE)。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QHash>
#include <QString>

namespace kc::root {

/// 描述符（tag=2 hash / tag=4 chain / tag=0 property / tag=1 hashtree）的浅解析结果，
/// 主要给「重签后核对」与流程层校验使用。
struct AvbDescriptor {
    quint64 tag = 0;
    quint64 numBytesFollowing = 0;
    qsizetype offset = 0;   ///< 相对 vbmeta 数据起点
    QString partitionName;  ///< tag=2 / tag=4 时有值
};

/// vbmeta 关键字段（大端解析后）。
struct VbmetaInfo {
    bool valid = false;
    quint32 algorithmType = 0;      ///< 0=none, 1=RSA2048-SHA256, 2=RSA4096-SHA256
    quint64 authBlockSize = 0;
    quint64 auxBlockSize = 0;
    quint64 publicKeyOffset = 0;    ///< 相对 Aux
    quint64 publicKeySize = 0;
    quint64 descriptorsOffset = 0;  ///< 相对 Aux
    quint64 descriptorsSize = 0;
    quint64 hashOffset = 0;         ///< 相对 Auth
    quint64 hashSize = 0;
    quint64 signatureOffset = 0;    ///< 相对 Auth
    quint64 signatureSize = 0;
};

/// 解析 .NET RSACryptoServiceProvider.FromXmlString 格式的 RSA 私钥
/// （resources/y700root/dynamic-root/aosp-test-avb.xml：<RSAKeyValue> base64 大端整数）。
class AvbKey {
public:
    AvbKey();
    ~AvbKey();
    AvbKey(const AvbKey&) = delete;
    AvbKey& operator=(const AvbKey&) = delete;

    /// 读 .NET RSA XML。失败写 error。
    bool loadFromDotNetXml(const QString& path, QString* error);
    [[nodiscard]] bool loaded() const { return m_loaded; }
    [[nodiscard]] int bitLength() const { return m_bits; }

    /// AVB 公钥 blob（1032 字节 for RSA4096）。失败返回空。
    [[nodiscard]] QByteArray avbPublicKeyBlob() const;
    /// SHA256(avbPublicKeyBlob) 小写 hex；AOSP 测试密钥应为
    /// 7728e30f50bfa5cea165f473175a08803f6a8346642b5aa10913e9d9e6defef6。
    [[nodiscard]] QString publicKeySha256() const;

    /// 对 32 字节 digest 做 RSASSA-PKCS1-v1_5 + SHA-256 签名（输出 = bits/8）。
    bool signSha256(const QByteArray& digest32, QByteArray* signature, QString* error) const;

    /// 用同一把私钥的公钥验证签名（自检/单测用）。
    bool verifySha256(const QByteArray& digest32, const QByteArray& signature, QString* error) const;

private:
    struct Impl;
    Impl* m_impl = nullptr;
    bool m_loaded = false;
    int m_bits = 0;
};

} // namespace kc::root
