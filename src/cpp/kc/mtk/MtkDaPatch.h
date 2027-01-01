#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MtkDaPatch — 合规占位（原「DA1/DA2 安全补丁」实现已于 2027-01-01 移除）
//
//  原实现移植自 mtkclient 系 C# 栈（MultiFlash-Tool / SakuraEDL 初始提交）：
//    · DaLoader.ComputeHashPos / CalcDaHash / FindDaHashV5 / FindDaHashV6 / FixHash
//    · XmlFlashExt.PatchDa2（短路 sgpt / SLA 签名校验、禁用 DA.SLA）
//    · Carbonara.ComputeDaHash / CheckForCarbonaraPatched
//
//  该实现属于绕过芯片厂商安全认证（SLA / sgpt）的高敏感代码，已按合规审查
//  意见整体移除（见 docs/legality-review-2027-01-01.md §三.2）。本文件仅保留
//  同名空壳以维持调用点不变，所有入口均不做任何字节修改：
//    · findHash / computeHash 返回空；
//    · isCarbonaraPatched 恒为 false；
//    · patchDa2 原样返回输入；
//    · patchAndFixHash 返回 ok=false（表示未执行）。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QStringList>

namespace kc::mtk {

/// 0 = MD5（老 V5）、1 = SHA-1、2 = SHA-256，与历史接口保持一致。
enum class DaHashMode : int { Md5 = 0, Sha1 = 1, Sha256 = 2 };

struct DaHashLocation {
    int offset = -1;
    DaHashMode mode = DaHashMode::Sha256;
    int hashLen = 0;
    [[nodiscard]] bool valid() const { return offset >= 0 && hashLen > 0; }
};

struct DaPatchResult {
    bool ok = false;
    QByteArray da1;
    QByteArray da2;
    QStringList log;
};

class MtkDaPatch final {
public:
    static DaHashLocation findHash(const QByteArray& da1, const QByteArray& da2,
                                   int da1SigLen, int da2SigLen, bool v6);
    static QByteArray computeHash(const QByteArray& data, int hashLen, DaHashMode mode);
    static bool isCarbonaraPatched(const QByteArray& da1);
    static QByteArray patchDa2(const QByteArray& da2, QStringList* log = nullptr);
    static DaPatchResult patchAndFixHash(const QByteArray& da1, const QByteArray& da2,
                                         int da1SigLen, int da2SigLen, bool v6,
                                         bool patchSla, QStringList* log = nullptr);
};

} // namespace kc::mtk
