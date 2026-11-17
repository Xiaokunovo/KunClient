#include "kc/cloud/FirmwareCatalog.h"

#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonValue>
#include <QUrl>

namespace kc::cloud {
namespace {

constexpr int kMaxEntries = 100;

/// 单条校验：返回 true 并填好 entry；不合格返回 false（调用方跳过该条）。
bool parseEntry(const QJsonValue& value, FirmwareCatalogEntry* entry)
{
    if (!value.isObject()) return false;
    const QJsonObject object = value.toObject();

    const QString brand = object.value(QStringLiteral("brand")).toString().trimmed();
    const QString name = object.value(QStringLiteral("name")).toString().trimmed();
    const QString url = object.value(QStringLiteral("url")).toString().trimmed();
    const QString note = object.value(QStringLiteral("note")).toString().trimmed();

    if (brand.isEmpty() || name.isEmpty() || url.isEmpty()) return false;
    if (brand.size() > 40 || name.size() > 80 || note.size() > 300) return false;

    const QUrl parsed(url);
    // 🔴 只收 https：目录里的每一条都是「让用户点过去拿固件」的入口，
    //    明文 http 会被中间人替换，等于把整条供应链拱手让人。
    if (!parsed.isValid() || parsed.scheme() != QLatin1String("https")
        || parsed.host().isEmpty()) {
        return false;
    }

    *entry = { brand, name, url, note };
    return true;
}

QJsonArray extractEntriesArray(const QJsonDocument& doc)
{
    if (doc.isArray()) return doc.array();
    if (!doc.isObject()) return {};
    const QJsonObject root = doc.object();
    // 服务器口径：{ success, data: [...] }；也认 { entries: [...] } 兜底形态。
    const QJsonValue data = root.value(QStringLiteral("data"));
    if (data.isArray()) return data.toArray();
    const QJsonValue entries = root.value(QStringLiteral("entries"));
    if (entries.isArray()) return entries.toArray();
    return {};
}

} // namespace

bool parseFirmwareCatalog(const QByteArray& json, ParsedCatalog* out, QString* error)
{
    if (!out) return false;
    *out = {};

    QJsonParseError parseError{};
    const QJsonDocument doc = QJsonDocument::fromJson(json, &parseError);
    if (parseError.error != QJsonParseError::NoError) {
        if (error) *error = QStringLiteral("JSON 解析失败：%1").arg(parseError.errorString());
        return false;
    }

    if (!doc.isObject() && !doc.isArray()) {
        if (error) *error = QStringLiteral("目录格式不对（顶层不是 JSON 对象/数组）");
        return false;
    }
    if (doc.isObject()) {
        const QJsonObject root = doc.object();
        const bool hasData = root.contains(QStringLiteral("data"));
        const bool hasEntries = root.contains(QStringLiteral("entries"));
        if (!hasData && !hasEntries) {
            // 形态不对必须报错，不能伪装成「空目录」—— 那会把「端点没部署 /
            // 返回了错误页」掩盖成正常空状态，用户看到的就是一个永远空的列表。
            if (error) *error = QStringLiteral("目录格式不对（缺少 data 数组）");
            return false;
        }
        if (hasData && !root.value(QStringLiteral("data")).isArray()) {
            if (error) *error = QStringLiteral("目录格式不对（data 不是数组）");
            return false;
        }
        if (!hasData && hasEntries && !root.value(QStringLiteral("entries")).isArray()) {
            if (error) *error = QStringLiteral("目录格式不对（entries 不是数组）");
            return false;
        }
    }
    const QJsonArray array = extractEntriesArray(doc);

    QStringList seenUrls;
    seenUrls.reserve(array.size());
    for (const QJsonValue& value : array) {
        FirmwareCatalogEntry entry;
        if (!parseEntry(value, &entry)) continue;
        if (seenUrls.contains(entry.url)) continue;   // 按 url 去重，先到先得
        seenUrls.append(entry.url);
        out->entries.append(entry);
        if (out->entries.size() >= kMaxEntries) break;
    }

    if (doc.isObject()) {
        out->updatedAt = doc.object().value(QStringLiteral("updatedAt")).toString().trimmed();
    }
    return true;
}

ParsedCatalog builtinFirmwareCatalog()
{
    // 与 _archive/server/assets/firmware/catalog.json 保持一致（增删条目时两处一起改）。
    // 只收官方入口（官网 / 官方服务页面），不指向固件或引导文件本体。
    static const FirmwareCatalogEntry kEntries[] = {
        { QStringLiteral("OPPO"), QStringLiteral("OPPO 官网 · 中国大陆"),
          QStringLiteral("https://www.oppo.com/cn/"),
          QStringLiteral("官网「服务支持」或官方客服：可获取对应机型的官方固件 / 线刷包及刷机指引") },
        { QStringLiteral("一加"), QStringLiteral("一加官网 · 中国"),
          QStringLiteral("https://www.oneplus.cn/"),
          QStringLiteral("官网服务支持页面可获取对应机型刷机包；也可联系一加官方客服") },
        { QStringLiteral("realme"), QStringLiteral("realme 官网 · 中国"),
          QStringLiteral("https://www.realme.com/cn/"),
          QStringLiteral("官网服务支持可获取对应机型官方固件；也可联系 realme 官方客服") },
        { QStringLiteral("小米"), QStringLiteral("小米 ROM 下载（官方）"),
          QStringLiteral("https://new.c.mi.com/rom/list"),
          QStringLiteral("官方 fastboot ROM（线刷包）列表，按机型选择对应版本；EDL 刷机用线刷包即可") },
        { QStringLiteral("小米"), QStringLiteral("小米官网 · 服务支持"),
          QStringLiteral("https://www.mi.com/"),
          QStringLiteral("官网「服务支持」可获取官方固件与小米线刷工具的官方指引") },
        { QStringLiteral("vivo"), QStringLiteral("vivo 官网 · 中国"),
          QStringLiteral("https://www.vivo.com/"),
          QStringLiteral("官网服务支持可获取对应机型官方固件 / 刷机包") },
        { QStringLiteral("iQOO"), QStringLiteral("iQOO 官网 · 中国"),
          QStringLiteral("https://www.iqoo.com/"),
          QStringLiteral("官网服务支持可获取对应机型官方固件 / 刷机包") },
        { QStringLiteral("荣耀"), QStringLiteral("荣耀官网 · 中国"),
          QStringLiteral("https://www.honor.cn/"),
          QStringLiteral("官网支持页可获取对应机型官方固件与服务指引") },
        { QStringLiteral("华为"), QStringLiteral("华为消费者支持"),
          QStringLiteral("https://www.huawei.com/cn/support"),
          QStringLiteral("官方升级支持；部分机型的完整线刷包需走官方售后渠道获取") },
        { QStringLiteral("三星"), QStringLiteral("三星官网 · 中国"),
          QStringLiteral("https://www.samsung.com/cn/"),
          QStringLiteral("官方支持与 Smart Switch；完整固件以官方渠道为准") },
    };

    ParsedCatalog catalog;
    catalog.entries = QVector<FirmwareCatalogEntry>(
        kEntries, kEntries + sizeof(kEntries) / sizeof(kEntries[0]));
    catalog.updatedAt = QStringLiteral("2026-11-17");
    return catalog;
}

} // namespace kc::cloud
