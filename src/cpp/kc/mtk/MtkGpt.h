#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MtkGpt — MTK 设备 GPT / PGPT / SGPT 解析、校验、备份与重建
//
//  移植自 MTK9400-Pro 的 app/v2/gpt.py（GPLv3）。与原实现保持一致：
//   · 主 GPT 从 LBA0 起（保护 MBR + 头 + 分区数组）；
//   · 备份 GPT 在磁盘尾部（分区数组 + 头），由主 GPT 可以完整重建；
//   · 头部 CRC32 / 分区数组 CRC32 / 主备一致性都严格校验；
//   · 备份目录格式固定为 pgpt.bin + sgpt.bin + gpt.json（SHA-256 落盘校验）。
//
//  KunClient 的 readGpt 只从 LBA0 读 1 MiB，不读盘尾备份 GPT，因此
//  `fromPrimaryBlock()` 会在内存里按磁盘总扇区数重建一份备份 GPT —— 与
//  MTK9400-Pro 的 backup_from_primary 同一口径。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QString>
#include <QStringList>
#include <QVector>

namespace kc::mtk {

struct GptPartitionEntry {
    QByteArray typeGuid;    ///< 16 字节原始 GUID（混合端序）
    QByteArray uniqueGuid;  ///< 16 字节原始 GUID
    quint64 firstLba = 0;
    quint64 lastLba = 0;
    quint64 attributes = 0;
    QString name;
    int index = 0;

    [[nodiscard]] bool used() const { return !typeGuid.isEmpty() && typeGuid != QByteArray(16, '\0'); }
    [[nodiscard]] quint64 sectorCount() const { return lastLba >= firstLba ? lastLba - firstLba + 1 : 0; }
};

struct GptHeader {
    quint32 revision = 0x00010000;
    quint32 headerSize = 92;
    quint32 crc = 0;
    quint64 currentLba = 0;
    quint64 backupLba = 0;
    quint64 firstUsableLba = 0;
    quint64 lastUsableLba = 0;
    QByteArray diskGuid;    ///< 16 字节原始 GUID
    quint64 entriesLba = 0;
    quint32 entryCount = 0;
    quint32 entrySize = 0;
    quint32 entriesCrc = 0;
};

struct GptPartitionInput {
    QString name;
    quint64 start = 0;  ///< physical_start_addr（字节）
    quint64 size = 0;   ///< partition_size（字节）
    QString region;
};

struct MtkGptImage {
    quint32 sectorSize = 512;
    quint64 totalSectors = 0;
    GptHeader primary;
    GptHeader backup;
    QVector<GptPartitionEntry> entries;
    QByteArray primaryRaw;   ///< 从 LBA0 起的主 GPT 原始数据
    QByteArray backupRaw;    ///< 从备份分区数组起、到磁盘末尾的原始数据
    quint64 primaryStartLba = 0;
    quint64 backupStartLba = 0;
    QStringList warnings;

    [[nodiscard]] quint64 diskSize() const { return totalSectors * sectorSize; }
    [[nodiscard]] QString diskGuidString() const;
    [[nodiscard]] QVector<GptPartitionEntry> usedEntries() const;
    [[nodiscard]] QStringList validate(bool strictMbr = false) const;
    [[nodiscard]] quint64 primaryLength() const;
    [[nodiscard]] quint64 backupLength() const;
};

class MtkGpt final {
public:
    static constexpr quint32 Signature = 0x54524150;  // "EFI PART" 的 u32 口径，仅作说明
    static constexpr quint32 DefaultEntryCount = 128;
    static constexpr quint32 DefaultEntrySize = 128;
    static constexpr quint32 MaxEntryCount = 4096;
    static constexpr quint32 MaxEntrySize = 4096;

    /// 从 LBA0 起的一段数据（至少覆盖头 + 分区数组）解析主 GPT，
    /// 并按磁盘总扇区数在内存里重建备份 GPT。
    static bool fromPrimaryBlock(const QByteArray& block, quint32 sectorSize,
                                 MtkGptImage* image, QString* error,
                                 quint64 expectedTotalSectors = 0);

    /// 主 + 备原始数据解析。backupBaseLba 表示 backup 块从哪个 LBA 开始
    /// （0 = 从备份分区数组开始；备份目录加载时传 backup.entriesLba）。
    static bool fromBlocks(const QByteArray& primaryBlock, const QByteArray& backupBlock,
                           quint32 sectorSize, MtkGptImage* image, QString* error,
                           quint64 backupBaseLba = 0);

    /// 从整盘镜像（或只含 GPT 的镜像）解析：自动尝试 512 / 4096 扇区。
    static bool parseDiskFile(const QString& path, MtkGptImage* image, QString* error);

    /// 由 scatter 的 physical_start_addr / partition_size 生成完整 GPT。
    /// totalSectors 为 0 时按最大分区末尾 + GPT 备份区自动推算。
    static bool buildFromLayout(const QVector<GptPartitionInput>& partitions,
                                quint64 totalSectors, quint32 sectorSize,
                                const QByteArray& diskGuid, MtkGptImage* image,
                                QString* error);

    /// 备份目录（pgpt.bin / sgpt.bin / gpt.json）。
    static bool saveDirectory(const MtkGptImage& image, const QString& directory,
                              QString* error);
    static bool loadDirectory(const QString& directory, MtkGptImage* image, QString* error);

    // ── GUID / CRC 工具（纯函数，单测可直接用）────────────────────────────
    static QString guidToString(const QByteArray& raw);
    static QByteArray guidFromString(const QString& text);
    static QByteArray randomGuid();
    static quint32 crc32(const QByteArray& data);

    /// 给人看的摘要（日志 / 对话框用）。
    static QString summaryText(const MtkGptImage& image);

private:
    static bool parseHeader(const QByteArray& sector, quint32 sectorSize,
                            GptHeader* header, QString* error);
    static QByteArray buildHeaderSector(const GptHeader& header, quint32 sectorSize);
    static QByteArray buildEntriesRaw(const QVector<GptPartitionEntry>& entries,
                                      quint32 entryCount, quint32 entrySize);
    static QByteArray protectiveMbr(quint64 totalSectors);
    static bool buildImage(const QVector<GptPartitionEntry>& entries, quint64 totalSectors,
                           quint32 sectorSize, const QByteArray& diskGuid,
                           quint32 entryCount, quint32 entrySize,
                           quint64 firstUsable, quint64 lastUsable,
                           MtkGptImage* image, QString* error);
};

} // namespace kc::mtk
