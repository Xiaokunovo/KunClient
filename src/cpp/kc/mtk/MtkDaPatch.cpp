#include "kc/mtk/MtkDaPatch.h"

// ─────────────────────────────────────────────────────────────────────────────
//  MtkDaPatch — 合规占位实现（2027-01-01）
//
//  依据 docs/legality-review-2027-01-01.md §三.2：原实现会短路 DA2 的 sgpt /
//  SLA 签名校验、改写 DA.SLA 标志并重算 DA1 哈希，属于绕过芯片厂商安全认证的
//  高敏感代码。已从本仓库移除，仅保留同名空壳；不做任何字节修改，也不含任何
//  补丁特征码或 shellcode。
// ─────────────────────────────────────────────────────────────────────────────

namespace kc::mtk {

DaHashLocation MtkDaPatch::findHash(const QByteArray&, const QByteArray&, int, int, bool)
{
    return {};
}

QByteArray MtkDaPatch::computeHash(const QByteArray&, int, DaHashMode)
{
    return {};
}

bool MtkDaPatch::isCarbonaraPatched(const QByteArray&)
{
    return false;
}

QByteArray MtkDaPatch::patchDa2(const QByteArray& da2, QStringList* log)
{
    if (log) {
        log->push_back(QStringLiteral("DA 补丁功能已于 2027-01-01 合规整改移除，未做任何修改"));
    }
    return da2;
}

DaPatchResult MtkDaPatch::patchAndFixHash(const QByteArray& da1, const QByteArray& da2,
                                          int, int, bool, bool, QStringList* log)
{
    DaPatchResult result;
    result.da1 = da1;
    result.da2 = da2;
    result.ok = false;
    if (log) {
        log->push_back(QStringLiteral("DA 补丁功能已于 2027-01-01 合规整改移除，未做任何修改"));
    }
    return result;
}

} // namespace kc::mtk
