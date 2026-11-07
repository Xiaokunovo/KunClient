#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::y700::DownloadCatalog —— Y700 固件下载目录（移植自 Y700Remote）
//
//  数据源：resources/y700root/download/download_catalog.json（原工具内嵌资源
//  `download_catalog.json` 原样复制），形如：
//    [{ "id":"official_1.5.10.259", "category":"官方包（四代）",
//       "title":"ZUXOS 1.5.10.259", "url":"http://…/TB322_ZUXOS_1.5.10.259_Tool.7z",
//       "filename":"TB322_ZUXOS_1.5.10.259_Tool.7z", "length":10219346474 }, …]
//
//  4 个分类：官方包（四代）/ 官方包（五代）/ 官方包（无极）/ 移植包（四代）。
//  ⚠️ 这些是**机主提供的固定外链**（联想 CDN / alist 分享盘），下载后完整性
//     由 NDM 报告的文件大小 + 解压时 7-Zip 校验共同保证；本模块只负责解析与校验
//     链接形态，不做联网预检（避免把 10 GiB 包的真实性判断卡在 UI 上）。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QString>
#include <QStringList>
#include <QVector>

namespace kc::y700 {

struct DownloadCatalogItem {
    QString id;
    QString category;
    QString title;
    QString url;
    QString filename;
    qint64 length = 0;

    /// 「9.52 GiB」这类人读大小；length <= 0 时返回「未知大小」。
    QString lengthText() const;
    /// 校验必填字段 + http(s) 链接 + http(s) 链接里不含 CR/LF/NUL + length >= 0。
    bool isValid(QString* error = nullptr) const;
};

class DownloadCatalog {
public:
    /// 解析 JSON（UTF-8）。失败写 error（"下载目录为空/JSON 无效/…"）。
    static bool parse(const QByteArray& json, QVector<DownloadCatalogItem>* items,
                      QString* error);
    /// 读文件并解析。
    static bool load(const QString& path, QVector<DownloadCatalogItem>* items, QString* error);
    /// 按出现顺序去重的分类列表。
    static QStringList categories(const QVector<DownloadCatalogItem>& items);
    /// 默认下载目录：<exe 目录>\Y700Downloads（调用方负责创建）。
    static QString defaultDownloadDir();
};

} // namespace kc::y700
