// FirmwareCatalog 纯逻辑回归：服务器/内置云端目录的解析与兜底。
// 钉死的都是「错了会静默展示错误目录」的点：
//   · 非 https 链接必须丢弃（明文入口 = 中间人替换固件来源）；
//   · 单条不合格只跳过该条，不拖垮整份清单；
//   · 整份形态不对（缺 data 数组）必须报错，不能伪装成「空目录」；
//   · 去重与 100 条上限；内置清单必须全 https、条目齐全（离线用户全指望它）。
#include "kc/cloud/FirmwareCatalog.h"

#include <QString>
#include <QVector>

#include <iostream>

namespace {

int failures = 0;

void check(bool ok, const char* what)
{
    if (!ok) {
        std::cerr << "FAIL: " << what << '\n';
        ++failures;
    }
}

} // namespace

int main()
{
    using namespace kc::cloud;

    // ── ① 服务器口径：success/data/updatedAt 完整解析 ──────────────────────
    {
        const QByteArray json =
            "{\"success\":true,\"updatedAt\":\"2026-11-17\",\"data\":["
            "{\"brand\":\"OPPO\",\"name\":\"OPPO 官网\",\"url\":\"https://www.oppo.com/cn/\","
            "  \"note\":\"官方固件\"},"
            "{\"brand\":\"小米\",\"name\":\"小米 ROM\",\"url\":\"https://new.c.mi.com/rom/list\"}"
            "]}";
        ParsedCatalog parsed;
        QString error;
        check(parseFirmwareCatalog(json, &parsed, &error), "server-shaped doc parses");
        check(parsed.entries.size() == 2, "both valid entries survive");
        check(parsed.updatedAt == QStringLiteral("2026-11-17"), "updatedAt is read");
        check(parsed.entries.at(0).note == QStringLiteral("官方固件"), "note is read");
        check(parsed.entries.at(1).note.isEmpty(), "missing note is tolerated");
    }

    // ── ② 非 https / 缺字段 / 非法 URL：逐条丢，不拖垮整份 ─────────────────
    {
        const QByteArray json =
            "{\"data\":["
            "{\"brand\":\"OPPO\",\"name\":\"明文\",\"url\":\"http://www.oppo.com/cn/\"},"
            "{\"brand\":\"x\"},"                                     // 缺 name/url
            "{\"brand\":\"y\",\"name\":\"z\",\"url\":\"not a url\"},"  // url 不可解析/无 scheme
            "{\"brand\":\"一加\",\"name\":\"一加官网\",\"url\":\"https://www.oneplus.cn/\"}"
            "]}";
        ParsedCatalog parsed;
        QString error;
        check(parseFirmwareCatalog(json, &parsed, &error), "doc with bad entries still parses");
        check(parsed.entries.size() == 1, "only the https one-plus entry survives");
        check(parsed.entries.at(0).brand == QStringLiteral("一加"), "survivor is the oneplus row");
    }

    // ── ③ 按 url 去重（先到先得）+ 100 条上限 ─────────────────────────────
    {
        QByteArray json = "{\"data\":[";
        for (int i = 0; i < 150; ++i) {
            if (i) json += ',';
            json += "{\"brand\":\"b\",\"name\":\"n\",\"url\":\"https://example.com/";
            json += QByteArray::number(i % 50);   // 50 个 url，循环 3 轮
            json += "\"}";
        }
        json += "]}";
        ParsedCatalog parsed;
        QString error;
        check(parseFirmwareCatalog(json, &parsed, &error), "bulk doc parses");
        check(parsed.entries.size() == 50, "duplicate urls collapse to 50");
        // 加大唯一 url 数到 150：必须被截到 100
        json = "{\"data\":[";
        for (int i = 0; i < 150; ++i) {
            if (i) json += ',';
            json += "{\"brand\":\"b\",\"name\":\"n\",\"url\":\"https://example.com/p";
            json += QByteArray::number(i);
            json += "\"}";
        }
        json += "]}";
        check(parseFirmwareCatalog(json, &parsed, &error), "bulk unique doc parses");
        check(parsed.entries.size() == 100, "entries are capped at 100");
    }

    // ── ④ 顶层形态不对：报错而不是假装空目录 ───────────────────────────────
    {
        ParsedCatalog parsed;
        QString error;
        check(!parseFirmwareCatalog("{\"success\":true}", &parsed, &error),
              "object without data array is rejected");
        check(!error.isEmpty(), "rejection carries an error message");
        check(!parseFirmwareCatalog("{\"data\":\"not-an-array\"}", &parsed, &error),
              "object with non-array data is rejected");
        check(!parseFirmwareCatalog("not json at all", &parsed, &error),
              "garbage is rejected");
        check(parsed.entries.isEmpty(), "rejected doc leaves no entries behind");
    }

    // ── ⑤ 裸数组形态也接受（手工喂清单时的兜底） ───────────────────────────
    {
        const QByteArray json =
            "[{\"brand\":\"OPPO\",\"name\":\"OPPO 官网\",\"url\":\"https://www.oppo.com/cn/\"}]";
        ParsedCatalog parsed;
        QString error;
        check(parseFirmwareCatalog(json, &parsed, &error), "bare array parses");
        check(parsed.entries.size() == 1, "bare array yields the one entry");
    }

    // ── ⑥ 内置清单：离线用户全指望它 —— 非空、brand/name/url 齐全、全 https、url 不重 ──
    {
        const ParsedCatalog builtin = builtinFirmwareCatalog();
        check(!builtin.entries.isEmpty(), "builtin catalog is not empty");
        QStringList seen;
        for (const FirmwareCatalogEntry& entry : builtin.entries) {
            check(!entry.brand.isEmpty() && !entry.name.isEmpty() && !entry.url.isEmpty(),
                  "builtin entry has brand/name/url");
            check(entry.url.startsWith(QStringLiteral("https://")),
                  "builtin entry is https");
            check(!seen.contains(entry.url), "builtin urls are unique");
            seen.append(entry.url);
        }
        check(!builtin.updatedAt.isEmpty(), "builtin catalog carries its updatedAt");
    }

    if (failures == 0)
        std::cout << "FirmwareCatalogTest: all checks passed\n";
    else
        std::cerr << "FirmwareCatalogTest: " << failures << " check(s) failed\n";
    return failures == 0 ? 0 : 1;
}
