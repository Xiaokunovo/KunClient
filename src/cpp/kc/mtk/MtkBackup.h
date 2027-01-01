#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MtkBackup — MTK 深度备份 / 恢复的清单与校验（纯逻辑）
//
//  移植自 MTK9400-Pro 的 app/v2/backup.py（GPLv3）。备份目录结构：
//      manifest.json
//      <safe_name>.bin       每个分区一份
//      gpt/                  （可选）pgpt.bin / sgpt.bin / gpt.json
//
//  清单记录：分区名、文件名、字节数、SHA-256、起始 LBA、分区字节数、分组。
//  恢复前先校验 SHA-256 / 大小 / 扇区 / 容量 / 磁盘 GUID，任何不一致都拒绝。
// ─────────────────────────────────────────────────────────────────────────────

#include <QJsonObject>
#include <QString>
#include <QStringList>
#include <QVector>

#include <functional>

namespace kc::mtk {

struct BackupItem {
    QString name;
    QString file;
    quint64 size = 0;
    QString sha256;
    quint64 startLba = 0;
    quint64 sizeBytes = 0;
    QString group = QStringLiteral("other");
};

struct BackupManifest {
    QString created;
    QString model;
    QString platform;
    quint32 sectorSize = 0;
    quint64 totalSectors = 0;
    quint64 diskSize = 0;
    QString diskGuid;
    QVector<BackupItem> items;
    QJsonObject gpt;
    QStringList notes;
};

struct BackupPartitionInput {
    QString name;
    quint64 startLba = 0;
    quint64 sizeBytes = 0;
};

struct BackupTarget {
    quint32 sectorSize = 0;
    quint64 totalSectors = 0;
    QString diskGuid;
    QString model;
};

class MtkBackup final {
public:
    static constexpr const char* Format = "MTK9400_DEEP_BACKUP";
    static constexpr int Version = 1;

    // ── 分组口径 ─────────────────────────────────────────────────────────
    static QString groupOf(const QString& name);
    static bool isCritical(const QString& name);
    static bool defaultSelected(const QString& name);
    static QString safeFilename(const QString& name);

    /// 生成清单：directory 下必须已经存在每个分区的备份文件。
    static bool makeManifest(const BackupTarget& target, const QVector<BackupPartitionInput>& partitions,
                             const QString& directory, const QStringList& selected,
                             const QJsonObject& gpt, const QStringList& notes,
                             BackupManifest* manifest, QString* error);

    static bool saveManifest(const BackupManifest& manifest, const QString& directory,
                             QString* error);
    static bool loadManifest(const QString& directory, BackupManifest* manifest,
                             QString* error);

    /// 校验清单里的每个文件（存在性 / 大小 / SHA-256），返回错误列表。
    static QStringList verifyBackup(const BackupManifest& manifest, const QString& directory,
                                    const std::function<void(int, int)>& progress = {},
                                    const std::function<bool()>& cancel = {});

    /// 目标设备与备份的匹配检查。allowGuidMismatch / allowSizeMismatch 只给
    /// 「救砖 / 换同型号主板」这类明确确认过的场景用。
    static QStringList matchTarget(const BackupManifest& manifest, const BackupTarget& target,
                                   bool allowGuidMismatch = false,
                                   bool allowSizeMismatch = false);

    static QVector<BackupItem> selectItems(const BackupManifest& manifest,
                                           const QStringList& groups,
                                           const QStringList& names = {});

    struct RestoreItem {
        QString name;
        QString file;
        quint64 size = 0;
        QString group;
        quint64 startLba = 0;
        quint64 sizeBytes = 0;
    };

    /// 完整恢复计划：先 verifyBackup，再 matchTarget，最后按分组 / 名称筛选。
    static bool restorePlan(const BackupManifest& manifest, const QString& directory,
                            const QStringList& groups, const QStringList& names,
                            const BackupTarget& target, bool allowGuidMismatch,
                            bool allowSizeMismatch, QVector<RestoreItem>* plan,
                            QString* error);

    static QStringList knownGroups();
};

} // namespace kc::mtk
