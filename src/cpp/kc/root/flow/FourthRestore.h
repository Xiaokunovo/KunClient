#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::FourthRestore —— 四代 TB322FC「恢复原版」的本地计划构建
//
//  与动态 Root 相反：不生成任何镜像，只用**用户已解压的原厂完整刷机包**里的
//  boot.img / init_boot.img / vbmeta.img（可选 abl.img）覆盖被改过的引导分区。
//
//  严格校验（缺一不可）：
//    · 三个文件必须唯一存在、长度与目标分区一致（vbmeta 允许短于分区，写入时补零）；
//    · 原包 vbmeta 公钥必须是 OEM 或 AOSP 测试密钥之一，且自身 RSA 签名有效；
//    · 原包 boot / init_boot 必须与其 vbmeta 的 hash 描述符一致；
//    · 原包 boot 内嵌 vbmeta 的公钥必须与顶层 vbmeta 的 boot chain 描述符一致；
//    · 原包 vbmeta 引用的其它 hash 分区（dtbo / vendor_boot / pvmfw）必须与本机
//      当前分区内容一致（确认这是**这台设备**的对应版本原包）；
//    · 可选 abl.img：1 MiB、ABL 签名容器完整校验，且与本机 ABL 同平台（同一证书链）；
//    · 命中 root_stock_systems.json 的版本记录时写入 systemName（未收录只记日志）。
//
//  写序与动态 Root 一致：boot → init_boot → vbmeta →（可选）abl；不安装管理器。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QHash>
#include <QString>
#include <QStringList>

#include <functional>

namespace kc::root {

class Y700Resources;

struct FourthRestoreInput {
    QString slot;                              ///< "a" / "b"
    QString firmwareDir;                       ///< 用户选择的已解压原包目录
    QHash<QString, QByteArray> deviceImages;   ///< 现场回读：dtbo / vendor_boot / pvmfw / abl / vbmeta_system
    QHash<QString, quint64> partitionBytes;    ///< 无后缀分区名 → 分区字节数
    std::function<void(const QString&)> log;
};

struct FourthRestorePlan {
    QString slot;
    QHash<QString, QString> filePaths;  ///< 分区名 → Stage 内产物路径
    QHash<QString, QString> hashes;     ///< 分区名 → SHA256(产物)
    QStringList writtenParts;           ///< boot / init_boot / vbmeta（+ abl）
    QString systemName;                 ///< 命中的内置原版系统名（可空）
};

/// 在目录（深度 ≤ 2，跳过链接）里查找同名固件文件（大小写不敏感）。
QStringList findFirmwareImages(const QString& directory, const QString& fileName);

/// 构建一个槽的「恢复原版」计划。产物写入 stageDir，文件名沿用 root_<slot>_<name>.bin。
bool buildFourthRestorePlan(const FourthRestoreInput& input, Y700Resources& resources,
                            const QString& stageDir, FourthRestorePlan* plan, QString* error);

} // namespace kc::root
