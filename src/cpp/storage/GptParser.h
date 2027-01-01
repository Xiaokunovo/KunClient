#pragma once

#include "core/Types.h"

#include <QByteArrayView>
#include <QString>

namespace swt::edl {

/// GPT CRC 校验结果（只描述，不修改数据）。
/// header CRC 在头偏移 16（4 字节），分区数组 CRC 在偏移 88（4 字节）。
struct GptCrcStatus {
    bool structureValid = false;       ///< 找到 EFI PART 头且分区数组落在数据范围内
    bool headerCrcOk = false;
    bool entriesCrcOk = false;
    quint32 storedHeaderCrc = 0;
    quint32 computedHeaderCrc = 0;
    quint32 storedEntriesCrc = 0;
    quint32 computedEntriesCrc = 0;
    quint32 detectedSectorSize = 0;    ///< 实际检测到的逻辑块大小（512/4096）
};

class GptParser final {
public:
    /// crcWarning 非空时写出「CRC 不匹配」的中文提示，但**不改变解析成败**：
    /// 现网存在大量 CRC 陈旧的厂商 GPT（patch0 会随后修正），把读表直接判失败
    /// 属于回归。写入路径负责在 program 前重算 CRC（见 updatePrimaryCrcs）。
    static bool parse(QByteArrayView data, quint32 sectorSize, quint32 lun,
                      QVector<PartitionInfo>* partitions, QString* error,
                      QString* crcWarning = nullptr);

    static GptCrcStatus checkCrcs(QByteArrayView data, quint32 sectorSize);

    /// 重算主 GPT 的分区数组 CRC 与头 CRC，就地写回 data。
    /// 对应参考实现 edl_gpt_update_primary_crcs()。
    static bool updatePrimaryCrcs(QByteArray* data, quint32 sectorSize, QString* error);

    /// 重算备份 GPT 区域的 CRC。data 末尾扇区是备份头，
    /// regionStartLba 是该备份区域第一个扇区的绝对 LBA。
    /// 对应参考实现 edl_gpt_update_backup_region_crcs()。
    static bool updateBackupRegionCrcs(QByteArray* data, quint32 sectorSize,
                                       quint64 regionStartLba, QString* error);
};

} // namespace swt::edl
