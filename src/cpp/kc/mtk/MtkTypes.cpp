#include "kc/mtk/MtkTypes.h"

#include <QRegularExpression>

namespace kc::mtk {
namespace {

/// 从 region 串里抠出 "LU<digit>" 的下标；没有则返回 -1。
/// 🔴 不能写成 "\\bLU"：region 串是 UFS_LU0 / EMMC_BOOT_1 这种下划线风格，
///    而 `_` 属于 \w，`_` 与 `L` 之间**没有词边界** → 正则永远不匹配 → 静默回退成 LU0。
int ufsLuIndex(const QString& upperRegion)
{
    static const QRegularExpression re(QStringLiteral("LU\\s*([0-9])"));
    const auto m = re.match(upperRegion);
    if (!m.hasMatch()) return -1;
    bool ok = false;
    const int idx = m.captured(1).toInt(&ok);
    return ok ? idx : -1;
}

} // namespace

bool regionToTarget(const QString& region, StorageType storageHint, DaTarget* out)
{
    if (!out) return false;

    const QString r = region.trimmed().toUpper();

    // region 串里通常自带存储类型（EMMC_USER / UFS_LU0 / NAND …）；
    // 认不出来（空串 / 纯 "user")时才回退到 scatter 顶层 storage 字段。
    StorageType st = storageTypeFromName(r);
    if (st == StorageType::None) st = storageHint;
    if (st == StorageType::None) return false;

    switch (st) {
    case StorageType::Emmc:
    case StorageType::Sdmmc: {
        out->storage = (st == StorageType::Sdmmc) ? DaStorage::Sdmmc : DaStorage::Emmc;
        if (r.contains(QStringLiteral("BOOT_1")) || r.contains(QStringLiteral("BOOT1"))) {
            out->partType = static_cast<uint32_t>(EmmcPartitionType::Boot1);
            out->label = QStringLiteral("EMMC-BOOT1");
        } else if (r.contains(QStringLiteral("BOOT_2")) || r.contains(QStringLiteral("BOOT2"))) {
            out->partType = static_cast<uint32_t>(EmmcPartitionType::Boot2);
            out->label = QStringLiteral("EMMC-BOOT2");
        } else if (r.contains(QStringLiteral("RPMB"))) {
            out->partType = static_cast<uint32_t>(EmmcPartitionType::Rpmb);
            out->label = QStringLiteral("EMMC-RPMB");
        } else if (r.contains(QStringLiteral("GP1"))) {
            out->partType = static_cast<uint32_t>(EmmcPartitionType::Gp1);
            out->label = QStringLiteral("EMMC-GP1");
        } else if (r.contains(QStringLiteral("GP2"))) {
            out->partType = static_cast<uint32_t>(EmmcPartitionType::Gp2);
            out->label = QStringLiteral("EMMC-GP2");
        } else if (r.contains(QStringLiteral("GP3"))) {
            out->partType = static_cast<uint32_t>(EmmcPartitionType::Gp3);
            out->label = QStringLiteral("EMMC-GP3");
        } else if (r.contains(QStringLiteral("GP4"))) {
            out->partType = static_cast<uint32_t>(EmmcPartitionType::Gp4);
            out->label = QStringLiteral("EMMC-GP4");
        } else {
            out->partType = static_cast<uint32_t>(EmmcPartitionType::User);
            out->label = QStringLiteral("EMMC-USER");
        }
        return true;
    }

    case StorageType::Ufs: {
        out->storage = DaStorage::Ufs;
        // 🔴 LU→parttype 沿用 mtkclient（storage.py partitiontype_and_size）：
        //    LU0=user / LU1=boot1 / LU2=boot2 / LU3=rpmb。不同 DA 版本口径可能不同。
        const int lu = ufsLuIndex(r);
        switch (lu) {
        case 1:
            out->partType = static_cast<uint32_t>(UfsPartitionType::Boot1);
            out->label = QStringLiteral("UFS-BOOT1");
            break;
        case 2:
            out->partType = static_cast<uint32_t>(UfsPartitionType::Boot2);
            out->label = QStringLiteral("UFS-BOOT2");
            break;
        case 3:
            out->partType = static_cast<uint32_t>(UfsPartitionType::Rpmb);
            out->label = QStringLiteral("UFS-RPMB");
            break;
        case 0:
        default:
            out->partType = static_cast<uint32_t>(UfsPartitionType::User);
            out->label = QStringLiteral("UFS-LU0");
            break;
        }
        return true;
    }

    case StorageType::Nand:
        out->storage = DaStorage::Nand;
        out->partType = 0; // cellusage（uni）
        out->label = QStringLiteral("NAND");
        return true;

    case StorageType::Nor:
        out->storage = DaStorage::Nor;
        out->partType = 0;
        out->label = QStringLiteral("NOR");
        return true;

    case StorageType::None:
        break;
    }
    return false;
}

bool lunToTarget(StorageType storage, quint32 lun, DaTarget* out)
{
    if (!out) return false;

    // 先算到局部变量再一次性落盘：失败时不把 out 写成半成品。
    DaStorage daStorage = DaStorage::Emmc;
    uint32_t partType = 0;
    QString label;

    switch (storage) {
    case StorageType::Emmc:
        daStorage = DaStorage::Emmc;
        // LUN 序号即 eMMC 的物理分区槽位（mtkclient EmmcPartitionType 的编号）：
        //   LU0=user / LU1=boot1 / LU2=boot2 / LU3=rpmb / LU4..LU7=gp1..gp4。
        // ⚠️ 大多数容量盘只真的做了 USER + BOOT1/BOOT2 + RPMB；GP* 不存在时
        //    DA 会以命令级错误拒绝（不影响会话可用性）。
        switch (lun) {
        case 0:
            partType = static_cast<uint32_t>(EmmcPartitionType::User);
            label = QStringLiteral("EMMC-USER");
            break;
        case 1:
            partType = static_cast<uint32_t>(EmmcPartitionType::Boot1);
            label = QStringLiteral("EMMC-BOOT1");
            break;
        case 2:
            partType = static_cast<uint32_t>(EmmcPartitionType::Boot2);
            label = QStringLiteral("EMMC-BOOT2");
            break;
        case 3:
            partType = static_cast<uint32_t>(EmmcPartitionType::Rpmb);
            label = QStringLiteral("EMMC-RPMB");
            break;
        case 4:
            partType = static_cast<uint32_t>(EmmcPartitionType::Gp1);
            label = QStringLiteral("EMMC-GP1");
            break;
        case 5:
            partType = static_cast<uint32_t>(EmmcPartitionType::Gp2);
            label = QStringLiteral("EMMC-GP2");
            break;
        case 6:
            partType = static_cast<uint32_t>(EmmcPartitionType::Gp3);
            label = QStringLiteral("EMMC-GP3");
            break;
        case 7:
            partType = static_cast<uint32_t>(EmmcPartitionType::Gp4);
            label = QStringLiteral("EMMC-GP4");
            break;
        default:
            return false; // 越界：eMMC 的 LUN 只有 0..7
        }
        break;

    case StorageType::Ufs:
        daStorage = DaStorage::Ufs;
        // 🔴 与 regionToTarget 的 UFS 口径逐条对齐（mtkclient storage.py）：
        //    LU0=user / LU1=boot1 / LU2=boot2 / LU3=rpmb。两处的标签也必须
        //    一致，否则同一块分区在 scatter 路径与 LUN 路径下日志显示不同名。
        switch (lun) {
        case 0:
            partType = static_cast<uint32_t>(UfsPartitionType::User);
            label = QStringLiteral("UFS-LU0");
            break;
        case 1:
            partType = static_cast<uint32_t>(UfsPartitionType::Boot1);
            label = QStringLiteral("UFS-BOOT1");
            break;
        case 2:
            partType = static_cast<uint32_t>(UfsPartitionType::Boot2);
            label = QStringLiteral("UFS-BOOT2");
            break;
        case 3:
            partType = static_cast<uint32_t>(UfsPartitionType::Rpmb);
            label = QStringLiteral("UFS-RPMB");
            break;
        default:
            return false; // 越界：UFS 只认 0..3
        }
        break;

    case StorageType::None:
    case StorageType::Nor:
    case StorageType::Nand:
    case StorageType::Sdmmc:
        // 这几种没有"LUN"语义（NAND/NOR 用 cellusage + raw 地址；SDMMC 不是
        // MTK 的目标存储）—— 猜一个 parttype 只会让 DA 拒命令，直接判失败。
        return false;
    }

    out->storage = daStorage;
    out->partType = partType;
    out->label = label;
    return true;
}

} // namespace kc::mtk
