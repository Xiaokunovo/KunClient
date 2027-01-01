#include "kc/mtk/MtkBackup.h"

#include "kc/security/Digest.h"

#include <QDateTime>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QSaveFile>

namespace kc::mtk {
namespace {

QString slotBase(const QString& name)
{
    QString base = name.trimmed();
    if (base.size() > 2 && base.endsWith(QStringLiteral("_a"), Qt::CaseInsensitive)) {
        base.chop(2);
    } else if (base.size() > 2 && base.endsWith(QStringLiteral("_b"), Qt::CaseInsensitive)) {
        base.chop(2);
    }
    return base.toLower();
}

bool inList(const QString& value, const QStringList& list)
{
    return list.contains(value, Qt::CaseInsensitive);
}

QString sha256File(const QString& path, QString* error)
{
    return kc::crypto::hashFile(path, kc::crypto::HashAlgo::Sha256, error);
}

} // namespace

QString MtkBackup::groupOf(const QString& name)
{
    static const QStringList critical = {
        QStringLiteral("nvram"), QStringLiteral("nvdata"), QStringLiteral("persist"),
        QStringLiteral("proinfo"), QStringLiteral("seccfg"), QStringLiteral("frp"),
        QStringLiteral("misc"), QStringLiteral("protect1"), QStringLiteral("protect2"),
    };
    static const QStringList boot = {
        QStringLiteral("boot"), QStringLiteral("init_boot"), QStringLiteral("vendor_boot"),
        QStringLiteral("dtbo"), QStringLiteral("vbmeta"), QStringLiteral("vbmeta_system"),
        QStringLiteral("vbmeta_vendor"), QStringLiteral("lk"), QStringLiteral("bootloader"),
    };
    static const QStringList system = {
        QStringLiteral("super"), QStringLiteral("system"), QStringLiteral("vendor"),
        QStringLiteral("product"), QStringLiteral("odm"), QStringLiteral("system_ext"),
        QStringLiteral("vendor_dlkm"),
    };
    static const QStringList modem = {
        QStringLiteral("modem"), QStringLiteral("md1img"), QStringLiteral("md1dsp"),
        QStringLiteral("dsp"), QStringLiteral("spmfw"), QStringLiteral("scp"),
        QStringLiteral("sspm"), QStringLiteral("mcupm"),
    };
    static const QStringList user = {
        QStringLiteral("userdata"), QStringLiteral("metadata"), QStringLiteral("cache"),
    };

    const QString base = slotBase(name);
    if (inList(base, critical)) return QStringLiteral("critical");
    if (inList(base, boot)) return QStringLiteral("boot");
    if (inList(base, system)) return QStringLiteral("system");
    if (inList(base, modem)) return QStringLiteral("modem");
    if (inList(base, user)) return QStringLiteral("userdata");
    return QStringLiteral("other");
}

bool MtkBackup::isCritical(const QString& name)
{
    return groupOf(name) == QStringLiteral("critical");
}

bool MtkBackup::defaultSelected(const QString& name)
{
    const QString group = groupOf(name);
    return group == QStringLiteral("critical") || group == QStringLiteral("boot");
}

QString MtkBackup::safeFilename(const QString& name)
{
    QString safe;
    safe.reserve(name.size());
    for (const QChar ch : name) {
        const bool ok = (ch >= QLatin1Char('A') && ch <= QLatin1Char('Z'))
            || (ch >= QLatin1Char('a') && ch <= QLatin1Char('z'))
            || (ch >= QLatin1Char('0') && ch <= QLatin1Char('9'))
            || ch == QLatin1Char('_') || ch == QLatin1Char('.') || ch == QLatin1Char('-');
        safe.append(ok ? ch : QLatin1Char('_'));
    }
    safe = safe.trimmed();
    return safe.isEmpty() ? QStringLiteral("partition") : safe;
}

QStringList MtkBackup::knownGroups()
{
    return { QStringLiteral("gpt"), QStringLiteral("critical"), QStringLiteral("boot"),
             QStringLiteral("system"), QStringLiteral("modem"),
             QStringLiteral("userdata"), QStringLiteral("other") };
}

bool MtkBackup::makeManifest(const BackupTarget& target,
                             const QVector<BackupPartitionInput>& partitions,
                             const QString& directory, const QStringList& selected,
                             const QJsonObject& gpt, const QStringList& notes,
                             BackupManifest* manifest, QString* error)
{
    if (!manifest) {
        if (error) *error = QStringLiteral("备份清单输出参数为空");
        return false;
    }
    *manifest = {};
    QVector<BackupItem> items;
    for (const BackupPartitionInput& part : partitions) {
        const QString name = part.name.trimmed();
        if (name.isEmpty()) continue;
        if (!selected.isEmpty() && !selected.contains(name)) continue;
        const QString fileName = safeFilename(name) + QStringLiteral(".bin");
        const QString path = QDir(directory).absoluteFilePath(fileName);
        if (!QFileInfo::exists(path)) {
            if (error) *error = QStringLiteral("缺少备份文件：%1").arg(QDir::toNativeSeparators(path));
            return false;
        }
        const qint64 size = QFileInfo(path).size();
        if (size < 0) {
            if (error) *error = QStringLiteral("读取备份文件大小失败：%1").arg(path);
            return false;
        }
        QString hashError;
        const QString hash = sha256File(path, &hashError);
        if (hash.isEmpty()) {
            if (error) *error = QStringLiteral("计算 SHA256 失败：%1（%2）").arg(name, hashError);
            return false;
        }
        BackupItem item;
        item.name = name;
        item.file = fileName;
        item.size = static_cast<quint64>(size);
        item.sha256 = hash;
        item.startLba = part.startLba;
        item.sizeBytes = part.sizeBytes > 0 ? part.sizeBytes : static_cast<quint64>(size);
        item.group = groupOf(name);
        items.append(item);
    }
    if (items.isEmpty()) {
        if (error) *error = QStringLiteral("没有可备份的分区");
        return false;
    }

    manifest->created = QDateTime::currentDateTime().toString(QStringLiteral("yyyy-MM-dd HH:mm:ss"));
    manifest->model = target.model;
    manifest->platform = QStringLiteral("MTK");
    manifest->sectorSize = target.sectorSize;
    manifest->totalSectors = target.totalSectors;
    manifest->diskSize = target.totalSectors * target.sectorSize;
    manifest->diskGuid = target.diskGuid;
    manifest->items = items;
    manifest->gpt = gpt;
    manifest->notes = notes;
    return true;
}

bool MtkBackup::saveManifest(const BackupManifest& manifest, const QString& directory,
                             QString* error)
{
    if (!QDir().mkpath(directory)) {
        if (error) *error = QStringLiteral("无法创建备份目录：%1").arg(directory);
        return false;
    }
    QJsonObject root;
    root.insert(QStringLiteral("format"), QString::fromLatin1(Format));
    root.insert(QStringLiteral("version"), Version);
    root.insert(QStringLiteral("created"), manifest.created);
    root.insert(QStringLiteral("model"), manifest.model);
    root.insert(QStringLiteral("platform"), manifest.platform);
    root.insert(QStringLiteral("sector_size"), static_cast<qint64>(manifest.sectorSize));
    root.insert(QStringLiteral("total_sectors"), static_cast<qint64>(manifest.totalSectors));
    root.insert(QStringLiteral("disk_size"), static_cast<qint64>(manifest.diskSize));
    root.insert(QStringLiteral("disk_guid"), manifest.diskGuid);
    root.insert(QStringLiteral("gpt"), manifest.gpt);
    QJsonArray notes;
    for (const QString& note : manifest.notes) notes.append(note);
    root.insert(QStringLiteral("notes"), notes);

    QJsonArray items;
    for (const BackupItem& item : manifest.items) {
        QJsonObject obj;
        obj.insert(QStringLiteral("name"), item.name);
        obj.insert(QStringLiteral("file"), item.file);
        obj.insert(QStringLiteral("size"), static_cast<qint64>(item.size));
        obj.insert(QStringLiteral("sha256"), item.sha256);
        obj.insert(QStringLiteral("start_lba"), static_cast<qint64>(item.startLba));
        obj.insert(QStringLiteral("size_bytes"), static_cast<qint64>(item.sizeBytes));
        obj.insert(QStringLiteral("group"), item.group);
        items.append(obj);
    }
    root.insert(QStringLiteral("items"), items);

    QSaveFile out(QDir(directory).absoluteFilePath(QStringLiteral("manifest.json")));
    const QByteArray bytes = QJsonDocument(root).toJson(QJsonDocument::Indented);
    if (!out.open(QIODevice::WriteOnly) || out.write(bytes) != bytes.size() || !out.commit()) {
        if (error) *error = QStringLiteral("写入 manifest.json 失败：%1").arg(out.errorString());
        return false;
    }
    return true;
}

bool MtkBackup::loadManifest(const QString& directory, BackupManifest* manifest,
                             QString* error)
{
    if (!manifest) {
        if (error) *error = QStringLiteral("备份清单输出参数为空");
        return false;
    }
    *manifest = {};
    const QString path = QDir(directory).absoluteFilePath(QStringLiteral("manifest.json"));
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        if (error) *error = QStringLiteral("备份目录缺少 manifest.json");
        return false;
    }
    QJsonParseError parseError;
    const QJsonDocument doc = QJsonDocument::fromJson(file.readAll(), &parseError);
    if (parseError.error != QJsonParseError::NoError || !doc.isObject()) {
        if (error) *error = QStringLiteral("manifest.json 不是合法 JSON：%1").arg(parseError.errorString());
        return false;
    }
    const QJsonObject root = doc.object();
    if (root.value(QStringLiteral("format")).toString() != QString::fromLatin1(Format)
        || root.value(QStringLiteral("version")).toInt() != Version) {
        if (error) *error = QStringLiteral("不支持的备份格式");
        return false;
    }
    BackupManifest parsed;
    parsed.created = root.value(QStringLiteral("created")).toString();
    parsed.model = root.value(QStringLiteral("model")).toString();
    parsed.platform = root.value(QStringLiteral("platform")).toString();
    parsed.sectorSize = static_cast<quint32>(root.value(QStringLiteral("sector_size")).toInt());
    parsed.totalSectors = static_cast<quint64>(root.value(QStringLiteral("total_sectors")).toDouble());
    parsed.diskSize = static_cast<quint64>(root.value(QStringLiteral("disk_size")).toDouble());
    parsed.diskGuid = root.value(QStringLiteral("disk_guid")).toString();
    parsed.gpt = root.value(QStringLiteral("gpt")).toObject();
    for (const QJsonValue& value : root.value(QStringLiteral("notes")).toArray()) {
        parsed.notes.append(value.toString());
    }

    for (const QJsonValue& value : root.value(QStringLiteral("items")).toArray()) {
        const QJsonObject obj = value.toObject();
        BackupItem item;
        item.name = obj.value(QStringLiteral("name")).toString();
        item.file = obj.value(QStringLiteral("file")).toString();
        if (item.name.isEmpty() || item.file.isEmpty()) {
            if (error) *error = QStringLiteral("备份清单包含空分区名 / 文件名");
            return false;
        }
        if (QDir::isAbsolutePath(item.file) || QFileInfo(item.file).fileName() != item.file
            || item.file == QStringLiteral("..") || item.file == QStringLiteral(".")) {
            if (error) *error = QStringLiteral("备份清单包含非法文件名：%1").arg(item.file);
            return false;
        }
        item.size = static_cast<quint64>(obj.value(QStringLiteral("size")).toDouble());
        item.sha256 = obj.value(QStringLiteral("sha256")).toString();
        item.startLba = static_cast<quint64>(obj.value(QStringLiteral("start_lba")).toDouble());
        item.sizeBytes = static_cast<quint64>(obj.value(QStringLiteral("size_bytes")).toDouble());
        item.group = obj.value(QStringLiteral("group")).toString();
        if (item.group.isEmpty()) item.group = groupOf(item.name);
        parsed.items.append(item);
    }
    *manifest = parsed;
    return true;
}

QStringList MtkBackup::verifyBackup(const BackupManifest& manifest, const QString& directory,
                                    const std::function<void(int, int)>& progress,
                                    const std::function<bool()>& cancel)
{
    QStringList errors;
    const int total = manifest.items.size();
    for (int i = 0; i < total; ++i) {
        if (cancel && cancel()) {
            errors.append(QStringLiteral("已取消"));
            return errors;
        }
        const BackupItem& item = manifest.items.at(i);
        const QString path = QDir(directory).absoluteFilePath(item.file);
        if (!QFileInfo::exists(path)) {
            errors.append(QStringLiteral("缺少文件：%1").arg(item.name));
            if (progress) progress(i + 1, total);
            continue;
        }
        const qint64 actualSize = QFileInfo(path).size();
        if (item.size != 0 && static_cast<quint64>(actualSize) != item.size) {
            errors.append(QStringLiteral("大小不一致：%1").arg(item.name));
        }
        if (!item.sha256.isEmpty()) {
            QString hashError;
            const QString hash = sha256File(path, &hashError);
            if (hash.isEmpty()) {
                errors.append(QStringLiteral("无法计算 SHA256：%1（%2）").arg(item.name, hashError));
            } else if (hash.compare(item.sha256, Qt::CaseInsensitive) != 0) {
                errors.append(QStringLiteral("SHA256 不一致：%1").arg(item.name));
            }
        }
        if (progress) progress(i + 1, total);
    }
    return errors;
}

QStringList MtkBackup::matchTarget(const BackupManifest& manifest, const BackupTarget& target,
                                   bool allowGuidMismatch, bool allowSizeMismatch)
{
    QStringList errors;
    if (manifest.sectorSize != 0 && target.sectorSize != 0
        && manifest.sectorSize != target.sectorSize) {
        errors.append(QStringLiteral("扇区大小不一致（备份 %1 / 设备 %2）")
                          .arg(manifest.sectorSize).arg(target.sectorSize));
    }
    if (!allowSizeMismatch && manifest.totalSectors != 0 && target.totalSectors != 0
        && manifest.totalSectors != target.totalSectors) {
        errors.append(QStringLiteral("磁盘容量不一致（备份 %1 / 设备 %2 扇区）")
                          .arg(manifest.totalSectors).arg(target.totalSectors));
    }
    if (!allowGuidMismatch && !manifest.diskGuid.isEmpty() && !target.diskGuid.isEmpty()
        && manifest.diskGuid.compare(target.diskGuid, Qt::CaseInsensitive) != 0) {
        errors.append(QStringLiteral("磁盘 GUID 不一致"));
    }
    if (!manifest.model.isEmpty() && !target.model.isEmpty()
        && manifest.model.compare(target.model, Qt::CaseInsensitive) != 0) {
        errors.append(QStringLiteral("机型不一致（备份 %1 / 设备 %2）")
                          .arg(manifest.model, target.model));
    }
    return errors;
}

QVector<BackupItem> MtkBackup::selectItems(const BackupManifest& manifest,
                                           const QStringList& groups,
                                           const QStringList& names)
{
    QVector<BackupItem> result;
    if (!names.isEmpty()) {
        for (const BackupItem& item : manifest.items) {
            if (names.contains(item.name)) result.append(item);
        }
        return result;
    }
    for (const BackupItem& item : manifest.items) {
        if (groups.isEmpty() || groups.contains(item.group)) result.append(item);
    }
    return result;
}

bool MtkBackup::restorePlan(const BackupManifest& manifest, const QString& directory,
                            const QStringList& groups, const QStringList& names,
                            const BackupTarget& target, bool allowGuidMismatch,
                            bool allowSizeMismatch, QVector<RestoreItem>* plan,
                            QString* error)
{
    if (!plan) {
        if (error) *error = QStringLiteral("恢复计划输出参数为空");
        return false;
    }
    plan->clear();
    const QStringList verifyErrors = verifyBackup(manifest, directory);
    if (!verifyErrors.isEmpty()) {
        if (error) *error = QStringLiteral("备份校验失败：%1").arg(verifyErrors.join(QStringLiteral("；")));
        return false;
    }
    if (target.sectorSize != 0 || target.totalSectors != 0 || !target.diskGuid.isEmpty()
        || !target.model.isEmpty()) {
        const QStringList targetErrors = matchTarget(manifest, target, allowGuidMismatch,
                                                     allowSizeMismatch);
        if (!targetErrors.isEmpty()) {
            if (error) *error = QStringLiteral("目标设备不匹配：%1")
                                    .arg(targetErrors.join(QStringLiteral("；")));
            return false;
        }
    }
    const QVector<BackupItem> items = selectItems(manifest, groups, names);
    if (items.isEmpty()) {
        if (error) *error = QStringLiteral("没有选择任何备份项");
        return false;
    }
    for (const BackupItem& item : items) {
        RestoreItem restore;
        restore.name = item.name;
        restore.file = QDir(directory).absoluteFilePath(item.file);
        restore.size = item.size;
        restore.group = item.group;
        restore.startLba = item.startLba;
        restore.sizeBytes = item.sizeBytes;
        plan->append(restore);
    }
    return true;
}

} // namespace kc::mtk
