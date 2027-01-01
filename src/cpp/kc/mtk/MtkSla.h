#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MtkSla — BROM SLA（Secure Level Authentication）Challenge/Response
//
//  移植自 MultiFlash-Tool / SakuraEDL 初始提交的 mtkclient C# 栈：
//    Sla.CustomizedSign / GenerateBromSlaChallenge、Preloader.HandleSla / TrySlaKey。
//
//  🔴 **不捆绑任何 MediaTek 密钥**：调用方必须显式提供 N（模数）与 D（私钥指数）。
//     本模块只实现协议与算法，密钥来源与合规责任完全在使用方。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QStringList>
#include <QVector>

namespace kc::mtk {

class BromSession;

struct MtkSlaKey {
    QString name;
    QString vendor;
    QByteArray modulus;   ///< N，大端字节
    QByteArray exponent;  ///< D，大端字节
    [[nodiscard]] bool valid() const { return !modulus.isEmpty() && !exponent.isEmpty(); }
};

class MtkSla final {
public:
    /// hex 字符串 → 密钥；nHex 为模数，dHex 为私钥指数（不是 e）。
    static MtkSlaKey keyFromHex(const QString& name, const QString& vendor,
                                const QString& nHex, const QString& dHex);

    /// PKCS#1 v1.5 type-1：EM = 00 01 FF..FF 00 || msg，s = EM^d mod n（无哈希）。
    static QByteArray customizedSign(const QByteArray& modulus,
                                     const QByteArray& exponent,
                                     const QByteArray& message,
                                     QString* error = nullptr);

    /// 相邻字节两两交换 → 签名 → 再两两交换（BROM SLA 的线格式要求）。
    static QByteArray bromChallengeResponse(const QByteArray& challenge,
                                            const QByteArray& modulus,
                                            const QByteArray& exponent,
                                            QString* error = nullptr);

    /// 逐把尝试密钥，直到成功或全部被拒。返回 true 表示认证通过。
    /// 所有密钥都来自调用方；本函数不读取任何内置密钥表。
    static bool authenticate(BromSession& brom, const QVector<MtkSlaKey>& keys,
                             QStringList* log = nullptr, QString* error = nullptr);
};

} // namespace kc::mtk
