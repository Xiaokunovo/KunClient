#include "kc/tools/XmlAutoBind.h"

#include <QHash>
#include <QString>
#include <QStringList>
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

kc::tools::XmlAutoBindEntry entry(const char* label, const char* path = "C:/pkg/img/x.img",
                                  bool dynSuper = false)
{
    kc::tools::XmlAutoBindEntry e;
    e.label = QString::fromUtf8(label);
    e.sourcePath = QString::fromUtf8(path);
    e.xmlName = QStringLiteral("rawprogram0.xml");
    e.dynamicSuper = dynSuper;
    return e;
}

} // namespace

// XML → GPT 自动绑定的纯逻辑回归。钉死的点：
//   · label 忽略大小写 + trim + 精确匹配（包内 "System" 必须命中 GPT "system"）；
//   · 已有绑定的行不被覆盖（先绑的先用）；
//   · META 免合并 super 永远不绑（硬绑会把 super 写坏）；
//   · 源文件缺失不绑定；
//   · 包内有 / GPT 无 → unmatched（只整刷时参与）；
//   · 多套方案同 label：先来的先用，其余 skippedDup。
int main()
{
    using namespace kc::tools;

    const QStringList gptNames{
        QStringLiteral("boot"), QStringLiteral("system"), QStringLiteral("system"),  // 真重复：后者覆盖前者
        QStringLiteral("userdata"), QStringLiteral("switch"),
    };

    // ── ① 基本匹配 + 大小写不敏感 ───────────────────────────────────────
    {
        const QVector<XmlAutoBindEntry> entries{
            entry("boot"), entry("System"), entry("USERDATA"),
        };
        const auto r = matchXmlEntriesToGptRows(entries, gptNames, {}, [](const QString&) { return true; });
        check(r.rowToEntryIndex.size() == 3, "exact+case-insensitive match binds 3 rows");
        check(r.rowToEntryIndex.value(0) == 0, "boot -> row 0");
        check(r.rowToEntryIndex.value(2) == 1, "system -> row 2 (last of duplicates)");
        check(r.rowToEntryIndex.value(3) == 2, "userdata -> row 3");
        check(r.boundLabels.size() == 3, "boundLabels records all three");
        check(r.unmatched.isEmpty(), "no unmatched");
    }

    // ── ② label 带空格 / 首尾空白 ───────────────────────────────────────
    {
        const QVector<XmlAutoBindEntry> entries{ entry("  boot  "), entry("\tSystem\n") };
        const auto r = matchXmlEntriesToGptRows(entries, gptNames, {}, [](const QString&) { return true; });
        check(r.rowToEntryIndex.size() == 2, "labels are trimmed before matching");
        check(r.rowToEntryIndex.value(0) == 0, "trimmed boot -> row 0");
        check(r.rowToEntryIndex.value(2) == 1, "trimmed System -> row 2");
    }

    // ── ③ META 免合并 super 永远不绑 ────────────────────────────────────
    {
        const QVector<XmlAutoBindEntry> entries{
            entry("super", "C:/pkg/img/super_1.img", /*dynSuper=*/true),
            entry("boot"),
        };
        const QStringList withSuper{ QStringLiteral("boot"), QStringLiteral("super") };
        const auto r = matchXmlEntriesToGptRows(entries, withSuper, {}, [](const QString&) { return true; });
        check(r.skippedSuper == 1, "dynamic-super entry counted as skipped");
        check(r.rowToEntryIndex.size() == 1, "dynamic-super entry is not bound");
        check(r.rowToEntryIndex.value(0) == 1, "boot bound; super skipped");
        check(r.boundLabels.size() == 1 && r.boundLabels.first() == QStringLiteral("boot"),
              "only boot in boundLabels");
    }

    // ── ④ 源文件缺失不绑定 ───────────────────────────────────────────────
    {
        const QVector<XmlAutoBindEntry> entries{
            entry("boot", "C:/pkg/img/missing.img"),
            entry("system"),
        };
        const auto r = matchXmlEntriesToGptRows(entries, gptNames, {},
            [](const QString& p) { return !p.contains(QStringLiteral("missing")); });
        check(r.skippedMissing == 1, "missing source counted as skippedMissing");
        check(r.rowToEntryIndex.size() == 1 && r.rowToEntryIndex.value(2) == 1,
              "only the existing file got bound");
    }

    // ── ⑤ GPT 里没有的分区 → unmatched ──────────────────────────────────
    {
        const QVector<XmlAutoBindEntry> entries{ entry("cust"), entry("persist"), entry("boot") };
        const auto r = matchXmlEntriesToGptRows(entries, gptNames, {}, [](const QString&) { return true; });
        check(r.unmatched.size() == 2, "two unmatched entries");
        check(r.unmatched.at(0) == QStringLiteral("cust"), "unmatched keeps package order #1");
        check(r.unmatched.at(1) == QStringLiteral("persist"), "unmatched keeps package order #2");
        check(r.rowToEntryIndex.size() == 1, "only boot bound");
    }

    // ── ⑥ 已有绑定的行不被覆盖（先绑的先用）─────────────────────────────
    {
        const QVector<bool> already{ true, false, false, false, false };
        const QVector<XmlAutoBindEntry> entries{ entry("boot", "C:/pkg/img/boot_from_xml.img") };
        const auto r = matchXmlEntriesToGptRows(entries, gptNames, already, [](const QString&) { return true; });
        check(r.rowToEntryIndex.isEmpty(), "pre-bound row is not overwritten");
        check(r.skippedDup == 1, "pre-bound counted as skippedDup");
    }

    // ── ⑦ 多套方案同 label：先来的先用 ──────────────────────────────────
    {
        // 模拟混选 rawprogram + rawprogram_unsparse 两份，label 相同
        const QVector<XmlAutoBindEntry> entries{
            entry("boot", "C:/pkg/img/boot_a.img"),
            entry("boot", "C:/pkg/img/boot_b.img"),
        };
        const auto r = matchXmlEntriesToGptRows(entries, gptNames, {}, [](const QString&) { return true; });
        check(r.rowToEntryIndex.size() == 1, "same-label duplicates bind only once");
        check(r.rowToEntryIndex.value(0) == 0, "first label wins");
        check(r.skippedDup == 1, "second same-label entry counted as skippedDup");
    }

    // ── ⑧ GPT 表里真重复（后者覆盖前者）与 alreadyBound 联动 ───────────────
    {
        // gptNames: boot, system, system, userdata, switch
        const QVector<XmlAutoBindEntry> entries{ entry("system", "C:/pkg/img/s1.img") };
        const QVector<bool> already{ false, true, false, false, false };   // 第一个 system 已绑
        const auto r = matchXmlEntriesToGptRows(entries, gptNames, already, [](const QString&) { return true; });
        // rowByLabel["system"] 是后者的 row 2（insert 覆盖），alreadyBound row 2 = false → 绑定成功
        check(r.rowToEntryIndex.value(2, -1) == 0, "duplicate GPT rows: last index wins the bind");
        check(r.skippedDup == 0, "not a dup once the winning row is free");
    }

    // ── ⑨ 空输入安全 ─────────────────────────────────────────────────────
    {
        const QVector<XmlAutoBindEntry> emptyEntries;
        const auto r1 = matchXmlEntriesToGptRows(emptyEntries, gptNames, {}, [](const QString&) { return true; });
        check(r1.rowToEntryIndex.isEmpty() && r1.unmatched.isEmpty(), "empty entries -> empty result");
        const QStringList emptyGpt;
        const QVector<XmlAutoBindEntry> entries{ entry("boot") };
        const auto r2 = matchXmlEntriesToGptRows(entries, emptyGpt, {}, [](const QString&) { return true; });
        check(r2.rowToEntryIndex.isEmpty() && r2.skippedSuper == 0, "empty GPT table -> empty result");
    }

    if (failures) {
        std::cerr << "XmlAutoBindTest: " << failures << " failure(s)\n";
        return 1;
    }
    std::cout << "PASS XmlAutoBindTest\n";
    return 0;
}
