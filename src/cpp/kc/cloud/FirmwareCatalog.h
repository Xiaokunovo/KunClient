#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  FirmwareCatalog —— 「云端引导」的云端目录（仅官方渠道链接）。
//
//  为什么存在：EDL 刷写需要 firehose 引导程序（欧加机型还需要 VIP 包）。引导
//  文件的正道来源是「对应机型、对应系统版本的官方固件包」—— 本工具**不提供、
//  也不分发**任何厂商引导文件 / 固件本体。这个目录只告诉用户「去哪个官方页面
//  获取固件」，然后由用户自己下载、自己提取（提取向导见 ui/dialogs/CloudGuideDialog）。
//
//  服务器端点 /api/v2/firmware/catalog 下发 assets/firmware/catalog.json 的内容：
//  品牌 / 入口名 / 官方链接 / 说明。客户端拉不到（离线 / 端点未部署 / 清单格式
//  损坏）时用内置清单兜底，两处字段口径一致、条目保持同步，改动时一起改
//  （内置清单版本号随客户端发布）。
//
//  🔴 只收 https 官方入口链接；解析时强制校验，非法条目静默丢弃，单条不合规
//     不拖累整份清单；链接不指向固件 / 引导文件本体，只指向官方页面。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QString>
#include <QVector>

namespace kc::cloud {

/// 一条官方固件 / 刷机工具获取途径。
struct FirmwareCatalogEntry {
    QString brand;   ///< 品牌（OPPO / 一加 / 小米 …）
    QString name;    ///< 入口名称（展示给用户）
    QString url;     ///< 官方页面（必须 https）
    QString note;    ///< 说明（获取方式 / 适用范围）
};

struct ParsedCatalog {
    QVector<FirmwareCatalogEntry> entries;
    QString updatedAt;   ///< 清单更新日期（服务器给 / 内置兜底给内置日期）；可能为空
};

/// 解析目录 JSON。兼容两种形态：
///   ① { "success": true, "updatedAt": "…", "data": [...] }（服务器口径）
///   ② 裸数组 [...]（直接喂条目数组时的形态）
/// 规则：brand / name / url 必填；url 必须是 https 且可解析；按 url 去重（先到先得）；
/// 最多保留 100 条。顶层形态不对（不是对象/数组、entries 不是数组）返回 false + *error；
/// 单条目不合格只跳过该条目，不影响其余条目。
bool parseFirmwareCatalog(const QByteArray& json, ParsedCatalog* out, QString* error = nullptr);

/// 内置兜底清单（离线 / 端点未部署时使用）。条目与服务器的
/// assets/firmware/catalog.json 保持一致；增删条目时两处一起改。
ParsedCatalog builtinFirmwareCatalog();

} // namespace kc::cloud
