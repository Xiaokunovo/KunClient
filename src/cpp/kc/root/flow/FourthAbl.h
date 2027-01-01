#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::FourthAbl —— 四代 ABL 签名容器解析 + 平台证明
//
//  移植自 Y700Remote cold v3.2.3（.NET）B\BC.cs：
//    · A(path)              —— 解析 Qualcomm「ELF32 + hash segment + ECDSA 证书链」
//                              签名镜像，白名单式硬校验布局（SPEC-AVB §4.4）；
//    · A(设备abl, test-abl) —— 平台证明（SPEC-AVB §4.5）：ELF 头 52B、平台元数据
//                              288B、中间证书、根证书必须逐字节相同。
//
//  这条路径只在「四代原系统、非 legacy（≥1.5.10.183）、ABL 既不在 dynamic_trust
//  也不在 BK/Bk 成对白名单」时触发：证明设备当前 ABL 与随包 test-abl.bin 属于同一
//  平台（联想 Elden 证书链），才允许用 test-abl.bin 替换。证明不通过必须停止写入，
//  不能降级为「不校验直接写」。
//
//  🔴 全部多字节字段是 **小端**（ELF32）；哈希是 SHA-384；EC 验签走 Windows CNG
//     （bcrypt，KunClient 已链接）。证书/签名都是 DER 编码，需要最小 DER 解析器。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QString>
#include <QVector>

namespace kc::root {

/// ABL 签名容器的解析结果（只保留做平台证明需要的三段）。
struct AblContainer {
    bool valid = false;
    QByteArray header;                 ///< 前 52 字节（ELF 头 + 3 个程序头）
    QByteArray metadata;               ///< 平台/回滚元数据（288 字节，不解释语义）
    QVector<QByteArray> certificates;  ///< 3 张 DER 证书原始字节（leaf / 中间 / 根）
};

/// 解析并完整校验一个 ABL 容器（SPEC-AVB §4.4 步骤 1–14，含哈希与 ECDSA 验签）。
/// 失败写中文 error（文案照原工具，见 SPEC-AVB §4.6）。
bool parseAblContainer(const QByteArray& image, AblContainer* out, QString* error);

/// 平台证明（SPEC-AVB §4.5）：设备 ABL 与随包 test-abl.bin 同平台。
/// 两者都必须先通过 parseAblContainer 的完整校验，再比较
/// header / metadata / certificates[1] / certificates[2]。
bool proveAblSamePlatform(const QByteArray& deviceAbl, const QByteArray& testAbl,
                          QString* error);

} // namespace kc::root
