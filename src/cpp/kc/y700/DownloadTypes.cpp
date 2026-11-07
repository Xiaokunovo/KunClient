#include "kc/y700/DownloadTypes.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonParseError>
#include <QJsonValue>
#include <QSet>
#include <QUrl>

#include <cmath>

namespace kc::y700 {
namespace {

constexpr qint64 kKiB = 1024;
constexpr qint64 kMiB = 1024 * 1024;
constexpr qint64 kGiB = 1024LL * 1024 * 1024;
constexpr qint64 kMaxCatalogBytes = 4 * 1024 * 1024;
constexpr int kMaxCatalogEntries = 4096;
constexpr qint64 kMaxJsonInteger = 9'007'199'254'740'992;   // 2^53

bool fail(QString* error, const QString& message)
{
    if (error) *error = message;
    return false;
}

bool containsForbiddenChar(const QString& value)
{
    for (const QChar ch : value) {
        const ushort code = ch.unicode();
        if (code == 0x00 || code == 0x0A || code == 0x0D) return true;
    }
    return false;
}

/// 从 JSON 对象里取必填字符串字段；缺失/类型不符/空串写 error 返回 false。
bool readRequiredString(const QJsonObject& object, const QString& key, int itemNumber,
                        QString* value, QString* error)
{
    const QJsonValue raw = object.value(key);
    if (!raw.isString() || raw.toString().trimmed().isEmpty()) {
        return fail(error, QStringLiteral("下载目录第 %1 条缺少有效字段：%2。")
                               .arg(QString::number(itemNumber), key));
    }
    *value = raw.toString();
    return true;
}

} // namespace

QString DownloadCatalogItem::lengthText() const
{
    if (length <= 0) return QStringLiteral("未知大小");
    double value = 0.0;
    const char* unit = "KiB";
    if (length >= kGiB) {
        value = static_cast<double>(length) / static_cast<double>(kGiB);
        unit = "GiB";
    } else if (length >= kMiB) {
        value = static_cast<double>(length) / static_cast<double>(kMiB);
        unit = "MiB";
    } else {
        value = static_cast<double>(length) / static_cast<double>(kKiB);
        unit = "KiB";
    }
    return QStringLiteral("%1 %2").arg(QString::number(value, 'f', 1), QLatin1String(unit));
}

bool DownloadCatalogItem::isValid(QString* error) const
{
    if (error) error->clear();

    if (id.trimmed().isEmpty()) return fail(error, QStringLiteral("下载条目缺少 id。"));
    if (category.trimmed().isEmpty()) return fail(error, QStringLiteral("下载条目缺少 category：%1。").arg(id));
    if (title.trimmed().isEmpty()) return fail(error, QStringLiteral("下载条目缺少 title：%1。").arg(id));
    if (url.trimmed().isEmpty()) return fail(error, QStringLiteral("下载条目缺少 url：%1。").arg(id));
    if (filename.trimmed().isEmpty()) return fail(error, QStringLiteral("下载条目缺少 filename：%1。").arg(id));
    if (containsForbiddenChar(url)) {
        return fail(error, QStringLiteral("下载条目链接含非法控制字符：%1。").arg(id));
    }

    const QUrl parsed(url);
    if (!parsed.isValid() || parsed.isRelative() || parsed.host().isEmpty()) {
        return fail(error, QStringLiteral("下载条目链接无效：%1。").arg(id));
    }
    const QString scheme = parsed.scheme().toLower();
    if (scheme != QStringLiteral("http") && scheme != QStringLiteral("https")) {
        return fail(error, QStringLiteral("下载条目链接必须是 http(s) 地址：%1。").arg(id));
    }
    if (length < 0) return fail(error, QStringLiteral("下载条目大小声明无效：%1。").arg(id));

    return true;
}

bool DownloadCatalog::parse(const QByteArray& json, QVector<DownloadCatalogItem>* items,
                            QString* error)
{
    if (items) items->clear();
    if (error) error->clear();
    if (!items) return fail(error, QStringLiteral("下载目录输出为空。"));

    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(json, &parseError);
    if (parseError.error != QJsonParseError::NoError) {
        return fail(error, QStringLiteral("下载目录 JSON 无效：%1（偏移 %2）")
                               .arg(parseError.errorString())
                               .arg(parseError.offset));
    }
    if (!document.isArray()) {
        return fail(error, QStringLiteral("下载目录 JSON 无效：根节点不是数组。"));
    }

    const QJsonArray array = document.array();
    if (array.isEmpty()) return fail(error, QStringLiteral("下载目录为空。"));
    if (array.size() > kMaxCatalogEntries) {
        return fail(error, QStringLiteral("下载目录条目过多（上限 %1）。").arg(kMaxCatalogEntries));
    }

    QVector<DownloadCatalogItem> parsed;
    parsed.reserve(array.size());
    for (qsizetype index = 0; index < array.size(); ++index) {
        const int itemNumber = static_cast<int>(index) + 1;
        const QJsonValue value = array.at(index);
        if (!value.isObject()) {
            return fail(error, QStringLiteral("下载目录第 %1 条不是 JSON 对象。").arg(itemNumber));
        }
        const QJsonObject object = value.toObject();

        DownloadCatalogItem item;
        if (!readRequiredString(object, QStringLiteral("id"), itemNumber, &item.id, error)
            || !readRequiredString(object, QStringLiteral("category"), itemNumber, &item.category, error)
            || !readRequiredString(object, QStringLiteral("title"), itemNumber, &item.title, error)
            || !readRequiredString(object, QStringLiteral("url"), itemNumber, &item.url, error)
            || !readRequiredString(object, QStringLiteral("filename"), itemNumber, &item.filename, error)) {
            return false;
        }

        const QJsonValue lengthValue = object.value(QStringLiteral("length"));
        const double lengthNumber = lengthValue.isDouble() ? lengthValue.toDouble() : -1.0;
        if (!(lengthNumber >= 0.0) || lengthNumber != std::floor(lengthNumber)
            || lengthNumber > static_cast<double>(kMaxJsonInteger)) {
            return fail(error, QStringLiteral("下载目录第 %1 条 length 无效。").arg(itemNumber));
        }
        item.length = static_cast<qint64>(lengthNumber);

        parsed.append(item);
    }

    *items = parsed;
    return true;
}

bool DownloadCatalog::load(const QString& path, QVector<DownloadCatalogItem>* items,
                           QString* error)
{
    if (items) items->clear();
    if (error) error->clear();
    if (!items) return fail(error, QStringLiteral("下载目录输出为空。"));

    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        return fail(error, QStringLiteral("无法读取下载目录：%1（%2）")
                               .arg(path, file.errorString()));
    }
    const qint64 size = file.size();
    if (size <= 0 || size > kMaxCatalogBytes) {
        return fail(error, QStringLiteral("下载目录文件大小无效：%1（%2 字节）")
                               .arg(path)
                               .arg(size));
    }
    const QByteArray json = file.readAll();
    if (json.size() != static_cast<int>(size)) {
        return fail(error, QStringLiteral("无法完整读取下载目录：%1").arg(path));
    }
    return parse(json, items, error);
}

QStringList DownloadCatalog::categories(const QVector<DownloadCatalogItem>& items)
{
    QStringList result;
    QSet<QString> seen;
    for (const DownloadCatalogItem& item : items) {
        const QString category = item.category.trimmed();
        if (category.isEmpty()) continue;
        if (seen.contains(category)) continue;
        seen.insert(category);
        result.append(category);
    }
    return result;
}

QString DownloadCatalog::defaultDownloadDir()
{
    return QDir::cleanPath(QCoreApplication::applicationDirPath()
                           + QStringLiteral("/Y700Downloads"));
}

} // namespace kc::y700
