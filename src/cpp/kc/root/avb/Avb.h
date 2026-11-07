#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::Avb —— vbmeta 解析 / 验签 / hash 描述符重算 / 重签
//
//  权威规范：docs/root/SPEC-AVB.md。四代动态 Root 的核心步骤（BJ.A 第 2-6、
//  17-23 步）全部落在这里，流程层只传「分区名 → 新的完整分区内容」与
//  「需要替换 chain 公钥的分区 → 新公钥 blob」。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/root/avb/AvbKey.h"

#include <QByteArray>
#include <QHash>
#include <QString>
#include <QVector>

namespace kc::root {

class Avb {
public:
    /// 解析 vbmeta 头（256 字节），校验 magic / 块长边界。data 可以是裸 vbmeta，
    /// 也可以是带 AVB footer 的整个分区镜像（自动从 footer 取 vbmeta）。
    static bool parse(const QByteArray& data, VbmetaInfo* info, QByteArray* vbmeta,
                      QString* error);

    /// 取 vbmeta 内嵌公钥 blob。
    static bool publicKeyBlob(const QByteArray& vbmeta, QByteArray* blob, QString* error);

    /// 公钥 blob 的 SHA256（小写 hex）。
    static QString publicKeySha256(const QByteArray& blob);

    /// 验签（SPEC-AVB §3）：结构 + hash + RSA 签名；expectedKeySha256 非空时
    /// 还要求公钥 blob 的 SHA256 与之相等（"启动链公钥不匹配"）。
    static bool verifySignature(const QByteArray& vbmeta, const QString& expectedKeySha256,
                                QString* error);

    /// 计算某个 tag=2 hash 描述符对给定内容的期望 digest 并比对
    /// （SHA256(salt || content[0..image_size])），用于「整包 AVB 哈希与基准不一致」检查。
    static bool verifyHashDescriptor(const QByteArray& vbmeta, const QString& partition,
                                     const QByteArray& content, QString* error);

    /// 遍历描述符（tag/长度/分区名），主要用于日志与自检。
    static bool descriptors(const QByteArray& vbmeta, QVector<AvbDescriptor>* out,
                            QString* error);

    /// 重签（SPEC-AVB §4）：
    ///   · hashes：分区名 → 该分区**完整新内容**（长度 = 描述符 image_size）；
    ///   · chainKeyOverrides：分区名 → 新 chain 公钥 blob（等长替换，四代只换 boot）；
    ///   · 原算法 alg==0（无签名）时只更新描述符、不签名；alg!=0 时必须 RSA4096。
    /// 输出长度与输入 vbmeta 一致（Header/Auth/Aux/Tail 布局不变）。
    static bool rebuildSigned(const QByteArray& vbmeta,
                              const QHash<QString, QByteArray>& hashes,
                              const QHash<QString, QByteArray>& chainKeyOverrides,
                              const AvbKey& key, QByteArray* out, QString* error);

    /// 四代镜像重组（SPEC-AVB §2 footer）：把「原始镜像内容（4096 对齐）+ vbmeta」
    /// 放进一个 totalSize 字节的分区镜像：内容 || vbmeta || 0 填充 || footer。
    /// 要求 content.size()（对齐后）+ vbmeta.size() <= totalSize - 4096。
    static bool assemblePartitionImage(const QByteArray& originalImage,
                                       const QByteArray& alignedContent,
                                       const QByteArray& vbmeta, QByteArray* out,
                                       QString* error);

    /// 构造 AVB RSA 公钥 blob（bits/n0inv/modulus||rr），暴露给单测交叉验证。
    static QByteArray buildPublicKeyBlob(int bits, const QByteArray& modulusBigEndian,
                                         QString* error);
};

} // namespace kc::root
