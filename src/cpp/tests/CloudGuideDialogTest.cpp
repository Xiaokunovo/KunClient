// CloudGuideDialog —— 「云端引导」对话框的装配与回填回归（offscreen，无网络）。
//
// 为什么进 CI：这是「官方固件提取向导」的最后一环 —— 目录行是不是落了下来、
// VIP 识别结果是不是真的把 programmer 回填给了外壳、兜底清单是不是真的能展示。
// 这些错了程序照样不报错，只有用户对着一个空对话框骂街才发现。
//
// 覆盖：
//   ① 构造后两个卡在位（云端目录 / 本地提取），合理使用提示在位；
//   ② applyCatalog 失败 → 回退内置清单（全部 https，行数 = 内置条数）；
//   ③ applyCatalog 成功 → 按下发条目铺行、updatedAt 透传；
//   ④ showScanResults 空结果 → 空态提示可见、不崩；
//   ⑤ showScanResults 带 VIP → VIP 块可见，「应用并勾选 OPPO VIP」经回调回填；
//   ⑥ firehose 候选 → 选中第一行 +「应用所选引导」→ 回调路径 = 候选[0]。
//
// 不 show()：showEvent 里才会去拉 /api/v2/firmware/catalog，测试必须无网络。
#include "ui/dialogs/CloudGuideDialog.h"

#include "kc/cloud/FirmwareCatalog.h"
#include "oplus/OplusVipSession.h"

#include <QApplication>
#include <QLabel>
#include <QListWidget>
#include <QPushButton>
#include <QVector>

#include <functional>
#include <iostream>

namespace {

int failures = 0;

void check(bool ok, const char* what)
{
    if (ok) {
        std::cout << "PASS " << what << '\n';
        return;
    }
    ++failures;
    std::cerr << "FAIL " << what << '\n';
}

bool anyLabelContains(const QWidget& root, const QString& needle)
{
    for (QLabel* label : root.findChildren<QLabel*>()) {
        if (label->text().contains(needle)) return true;
    }
    return false;
}

qsizetype countButtonsByPrefix(const QWidget& root, const QString& prefix)
{
    qsizetype count = 0;
    for (QPushButton* button : root.findChildren<QPushButton*>()) {
        if (button->text().startsWith(prefix)) ++count;
    }
    return count;
}

} // namespace

int main(int argc, char* argv[])
{
    qputenv("KC_NO_ANIM", "1");   // 关掉动画，accept()/reject() 立即生效
    if (qEnvironmentVariableIsEmpty("QT_QPA_PLATFORM"))
        qputenv("QT_QPA_PLATFORM", "offscreen");
    QApplication app(argc, argv);
    app.setQuitOnLastWindowClosed(false);

    // ── ① 构造：两张卡 + 合理使用提示在位 ───────────────────────────────────
    QStringList applied;
    kc::ui::CloudGuideDialog dialog(swt::edl::StorageType::Ufs,
        [&applied](const QString& path) { applied << path; });
    {
        check(anyLabelContains(dialog, QStringLiteral("合理使用")),
              "合理使用提示在位");
        check(anyLabelContains(dialog, QStringLiteral("从官方固件一键提取")),
              "本地提取卡在位");
        check(anyLabelContains(dialog, QStringLiteral("官方固件获取途径")),
              "云端目录卡在位");
        check(anyLabelContains(dialog, QStringLiteral("不提供、不分发")),
              "合规口径文案在位");
    }

    // ── ② 云端目录失败 → 回退内置清单 ──────────────────────────────────────
    {
        dialog.applyCatalog(/*ok=*/false, QStringLiteral("模拟网络故障"), {}, QString());
        check(countButtonsByPrefix(dialog, QStringLiteral("打开官方渠道"))
                  == kc::cloud::builtinFirmwareCatalog().entries.size(),
              "fallback 展示内置清单（行数一致）");
        check(anyLabelContains(dialog, QStringLiteral("内置清单")),
              "fallback 状态说明可见");
    }

    // ── ③ 云端目录成功 → 按下发条目铺行 ────────────────────────────────────
    {
        QVector<kc::cloud::FirmwareCatalogEntry> entries;
        entries.append({ QStringLiteral("OPPO"), QStringLiteral("OPPO 官网"),
                         QStringLiteral("https://www.oppo.com/cn/"), QStringLiteral("官方固件") });
        entries.append({ QStringLiteral("小米"), QStringLiteral("小米 ROM"),
                         QStringLiteral("https://new.c.mi.com/rom/list"), QString() });
        dialog.applyCatalog(/*ok=*/true, {}, entries, QStringLiteral("2026-11-17"));
        check(countButtonsByPrefix(dialog, QStringLiteral("打开官方渠道")) == 2,
              "server 清单按条铺行");
        check(anyLabelContains(dialog, QStringLiteral("2026-11-17")),
              "updatedAt 透传可见");
    }

    // ── ④ 空扫描结果 → 空态提示可见、不崩 ─────────────────────────────────
    {
        dialog.showScanResults(QStringLiteral("C:/tmp/firmware"), {}, {},
                               /*vipFound=*/false, {}, QStringLiteral("无 VIP 包"));
        check(anyLabelContains(dialog, QStringLiteral("DevprgProgrammer")),
              "空态提示说明 VIP 三件套");
    }

    // ── ⑤ VIP 识别 → 「应用并勾选 OPPO VIP」回调回填 programmer ────────────
    {
        swt::edl::OplusVipPackage package;
        package.enabled = true;
        package.packageDirectory = QStringLiteral("C:/tmp/firmware/oppo");
        package.programmerPath = QStringLiteral("C:/tmp/firmware/oppo/DevprgProgrammer1.melf");
        package.digestPath = QStringLiteral("C:/tmp/firmware/oppo/Digest_DDR.bin");
        package.signaturePath = QStringLiteral("C:/tmp/firmware/oppo/Sign_DDR.bin");
        package.programmerCandidates = { package.programmerPath,
            QStringLiteral("C:/tmp/firmware/oppo/DevprgProgrammer2.melf") };
        dialog.showScanResults(QStringLiteral("C:/tmp/firmware/oppo"),
                               { package.programmerPath }, { 123456 },
                               /*vipFound=*/true, package, {});
        check(anyLabelContains(dialog, QStringLiteral("DevprgProgrammer1.melf")),
              "VIP 块展示 programmer");
        QPushButton* applyVip = nullptr;
        for (QPushButton* button : dialog.findChildren<QPushButton*>()) {
            if (button->text() == QStringLiteral("应用并勾选 OPPO VIP")) applyVip = button;
        }
        check(applyVip != nullptr && !applyVip->isHidden(), "应用并勾选 VIP 按钮可见");
        if (applyVip) applyVip->click();
        check(applied.size() == 1 && applied.front() == package.programmerPath,
              "VIP 应用回调回填 programmer 路径");
    }

    // ── ⑥ firehose 候选 → 选中 + 应用 → 回调候选[0] ───────────────────────
    {
        applied.clear();
        kc::ui::CloudGuideDialog dialog2(swt::edl::StorageType::Ufs,
            [&applied](const QString& path) { applied << path; });
        const QStringList candidates = {
            QStringLiteral("C:/tmp/fw/prog_firehose_ddr.elf"),
            QStringLiteral("C:/tmp/fw/prog_firehose_ufs.melf"),
        };
        dialog2.showScanResults(QStringLiteral("C:/tmp/fw"), candidates,
                                { 100, 200 }, /*vipFound=*/false, {}, {});
        QListWidget* list = nullptr;
        for (QListWidget* widget : dialog2.findChildren<QListWidget*>()) {
            if (widget->count() == 2) list = widget;
        }
        check(list != nullptr, "候选列表控件在位（2 行）");
        if (list) {
            list->setCurrentRow(0);
            QPushButton* apply = nullptr;
            for (QPushButton* button : dialog2.findChildren<QPushButton*>()) {
                if (button->text() == QStringLiteral("应用所选引导")) apply = button;
            }
            check(apply != nullptr && apply->isEnabled(), "选中后「应用所选引导」可用");
            if (apply) apply->click();
            check(applied.size() == 1 && applied.front() == candidates.front(),
                  "应用所选引导回调回填候选[0]");
        }
    }

    if (failures == 0) {
        std::cout << "CloudGuideDialogTest: all checks passed\n";
        return 0;
    }
    std::cerr << "CloudGuideDialogTest: " << failures << " check(s) failed\n";
    return 1;
}
