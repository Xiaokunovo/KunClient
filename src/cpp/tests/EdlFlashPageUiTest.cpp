// EdlFlashPageUiTest —— EDL 刷写页（内嵌经典窗）UI 结构与 fail-closed 回归
//
// 2.3.6：EDL 页按用户反馈改回「内嵌 swt-edl 经典窗」布局，本文件整体重写。
// 旧断言守的是 2026-10「EDL 页重设计版」的 API，那一版已删除；现在覆盖的是
// 当前页面的真实结构：页壳快捷条 / 内嵌窗控件在位 / fail-closed / 高级功能下拉口径。
//
//   ① ThemedMessageBox::custom 返回值契约（第一个按钮返回 1，关窗返回 0）；
//   ② 页壳：快捷条在位（「FDL 进入 EDL」）；内嵌经典窗在首次 show 时构建；
//   ③ 内嵌窗结构：LUN 下拉（6 项）、高级功能下拉（占位 + 分组标题不可选）、
//      分区表（CustomContextMenu）、五个操作按钮（edlRole 属性齐备）；
//   ④ fail-closed（未连接）：擦除 / 写入 / 备份 / 重启设备 / LUN 全部禁用；
//   ⑤ 高级功能下拉口径：占位项在 idx 0；分组标题项不可选；
//      刷机记录（flashHistory）常驻可用；「恢复出厂」等维护项未连接禁用；
//   ⑥ 重启设备菜单（rebootMenu）：重启到系统 / 9008 / Recovery / FastbootD 全在；
//   ⑦ LogView「操作行」：beginOperation → .... → appendOperation 原地补 OK / Error，只占一行；
//   ⑧ FlashHistory：append / records / recordsToCsv / clear 的落盘口径；
//   ⑨ ThemeManager：apply() 真的换了样式表（深/浅切换）；
//   ⑩ 设置页：EDL 校验/擦除等待控件已接线（此前只能改 settings.json）。
//
// 不依赖真实设备；由 ctest 用 offscreen 平台跑。
// 内嵌窗构造 ~2s（Qt 首次初始化 item view + Windows 无障碍桥），耐心等 showEvent。

#include "kc/config/AppSettings.h"
#include "kc/diag/FlashHistory.h"
#include "ui/dialogs/ThemedMessageBox.h"
#include "ui/MainWindow.h"
#include "ui/pages/EdlFlashPage.h"
#include "ui/pages/SettingsPage.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/LogView.h"

#include <QAction>
#include <QApplication>
#include <QComboBox>
#include <QDateTime>
#include <QFile>
#include <QMenu>
#include <QPushButton>
#include <QSpinBox>
#include <QStandardItemModel>
#include <QTableWidget>
#include <QTemporaryDir>
#include <QThread>
#include <QTimer>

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

QPushButton* findButtonByText(const QWidget& root, const QString& text)
{
    for (QPushButton* button : root.findChildren<QPushButton*>()) {
        if (button->text() == text) return button;
    }
    return nullptr;
}

QPushButton* findButtonByPrefix(const QWidget& root, const QString& prefix)
{
    for (QPushButton* button : root.findChildren<QPushButton*>()) {
        if (button->text().startsWith(prefix)) return button;
    }
    return nullptr;
}

/// 按 edlRole 动态属性找内嵌窗的操作按钮（readGpt / readVersion / readPartition /
/// erase / write）—— 这是 2026-10-31 定的自动化挂钩，不随按钮文案国际化漂移。
QPushButton* findByEdlRole(const QWidget& root, const QString& role)
{
    for (QPushButton* button : root.findChildren<QPushButton*>()) {
        if (button->property("edlRole").toString() == role) return button;
    }
    return nullptr;
}

/// 按 itemData 找下拉里的条目下标；找不到返回 -1。
int indexOfData(const QComboBox& combo, const QString& data)
{
    for (int i = 0; i < combo.count(); ++i) {
        if (combo.itemData(i).toString() == data) return i;
    }
    return -1;
}

} // namespace

int main(int argc, char* argv[])
{
    qputenv("KC_NO_ANIM", "1");   // 关掉动画，exec()/click 立即返回
    if (qEnvironmentVariableIsEmpty("QT_QPA_PLATFORM"))
        qputenv("QT_QPA_PLATFORM", "offscreen");
    QApplication app(argc, argv);
    app.setQuitOnLastWindowClosed(false);

    // ── ① ThemedMessageBox::custom 契约 ────────────────────────────────────
    {
        const auto clickLater = [](int index, int delayMs) {
            QTimer::singleShot(delayMs, [index] {
                for (QWidget* top : QApplication::topLevelWidgets()) {
                    auto* dlg = qobject_cast<kc::ui::ThemedMessageBox*>(top);
                    if (!dlg || !dlg->isVisible()) continue;
                    if (index < 0) { dlg->reject(); return; }
                    QList<QPushButton*> buttons;
                    for (QPushButton* b : dlg->findChildren<QPushButton*>())
                        if (b->objectName() == QLatin1String("msgButton")) buttons << b;
                    if (index < buttons.size()) buttons.at(index)->click();
                    return;
                }
            });
            QTimer::singleShot(delayMs + 1500, [] {
                for (QWidget* top : QApplication::topLevelWidgets())
                    if (auto* dlg = qobject_cast<kc::ui::ThemedMessageBox*>(top);
                        dlg && dlg->isVisible())
                        dlg->reject();
            });
        };
        const QStringList twoButtons = { QStringLiteral("继续"), QStringLiteral("取消") };

        clickLater(0, 50);
        check(kc::ui::ThemedMessageBox::custom(
                  nullptr, QStringLiteral("契约测试"), QStringLiteral("点第一个按钮"),
                  twoButtons, 0, kc::ui::ThemedMessageBox::Severity::Info) == 1,
              "custom(): first button returns 1");

        clickLater(1, 50);
        check(kc::ui::ThemedMessageBox::custom(
                  nullptr, QStringLiteral("契约测试"), QStringLiteral("点第二个按钮"),
                  twoButtons, 0, kc::ui::ThemedMessageBox::Severity::Info) == 2,
              "custom(): second button returns 2");

        clickLater(-1, 50);
        check(kc::ui::ThemedMessageBox::custom(
                  nullptr, QStringLiteral("契约测试"), QStringLiteral("直接关窗"),
                  twoButtons, 0, kc::ui::ThemedMessageBox::Severity::Info) == 0,
              "custom(): closing the dialog returns 0");
    }

    // ── 历史目录隔离（本套件后面 FlashHistory 的断言会用到）────────────────
    QTemporaryDir historyDir;
    check(historyDir.isValid(), "temp dir for flash history");
    kc::diag::FlashHistory::setDirForTest(historyDir.path());

    // ── ② 页壳 + 内嵌窗构建 ───────────────────────────────────────────────
    kc::ui::EdlFlashPage page;
    page.show();
    // 内嵌窗在首次 show 时构建（~2s），事件过一遍等它就位。
    for (int round = 0; round < 40; ++round) {
        app.processEvents();
        QThread::msleep(25);
    }
    // 快捷条：FDL 入口还在（页头已按反馈删除，快捷条是留下的唯一页内入口）。
    auto* fdlButton = findButtonByText(page, QStringLiteral("FDL 进入 EDL"));
    check(fdlButton != nullptr, "quick bar keeps the FDL entry button");
    auto* edl = page.findChild<swt::edl::MainWindow*>();
    check(edl != nullptr, "embedded classic EDL window is built on first show");

    // ── ③ 内嵌窗结构（控件在位 + 自动化挂钩齐备）─────────────────────────────
    QPushButton* writeButton = findByEdlRole(page, QStringLiteral("write"));
    QPushButton* readGptButton = findByEdlRole(page, QStringLiteral("readGpt"));
    QPushButton* readVerButton = findByEdlRole(page, QStringLiteral("readVersion"));
    QPushButton* backupButton = findByEdlRole(page, QStringLiteral("readPartition"));
    QPushButton* eraseButton = findByEdlRole(page, QStringLiteral("erase"));
    check(readGptButton != nullptr, "readGpt button exists (edlRole=readGpt)");
    check(readVerButton != nullptr, "read-version button exists (edlRole=readVersion)");
    check(backupButton != nullptr, "backup button exists (edlRole=readPartition)");
    check(eraseButton != nullptr, "erase button exists (edlRole=erase)");
    check(writeButton != nullptr, "write button exists (edlRole=write)");
    check(writeButton && writeButton->objectName() == QLatin1String("primaryButton"),
          "write button is the primary action");
    check(findButtonByText(page, QStringLiteral("连接并读分区")) != nullptr,
          "connect button exists");
    // 刷机界面静态标题（Active 卡片页签，本卡唯一视图）。
    check(findButtonByText(page, QStringLiteral("刷机界面")) != nullptr,
          "active card tab exists");
    auto* lunCombo = page.findChild<QComboBox*>(QStringLiteral("lunCombo"));
    check(lunCombo != nullptr, "LUN combo exists");
    check(lunCombo && lunCombo->count() == 6, "LUN combo has 6 LUNs (UFS layout)");
    auto* advanced = page.findChild<QComboBox*>(QStringLiteral("advancedCombo"));
    check(advanced != nullptr, "advanced-combo exists");
    check(advanced && advanced->currentIndex() == 0
              && advanced->itemText(0).startsWith(QStringLiteral("高级功能")),
          "advanced combo shows its placeholder by default");
    QTableWidget* table = page.findChild<QTableWidget*>();
    check(table != nullptr, "partition table created");
    check(table && table->contextMenuPolicy() == Qt::CustomContextMenu,
          "partition table opts into the custom context menu");
    check(page.findChild<kc::ui::LogView*>() != nullptr, "log view created");
    check(findButtonByPrefix(page, QStringLiteral("重启设备")) != nullptr,
          "reboot button exists");

    // ── ④ fail-closed（未连接：维护/写入类操作禁用）───────────────────────────
    check(writeButton && !writeButton->isEnabled(), "write disabled while disconnected");
    check(eraseButton && !eraseButton->isEnabled(), "erase disabled while disconnected");
    check(backupButton && !backupButton->isEnabled(), "backup disabled while disconnected");
    check(findButtonByPrefix(page, QStringLiteral("重启设备"))->isEnabled() == false,
          "reboot disabled while disconnected");
    check(lunCombo && !lunCombo->isEnabled(), "LUN combo disabled while disconnected");

    // ── ⑤ 高级功能下拉口径 ─────────────────────────────────────────────────
    if (advanced) {
        auto* model = qobject_cast<QStandardItemModel*>(advanced->model());
        check(model != nullptr, "advanced combo uses a QStandardItemModel");
        // 分组标题（itemData 为空且不是 idx0）：不可选、不可启用。
        bool groupHeadersDisabled = model != nullptr;
        for (int i = 1; i < advanced->count() && groupHeadersDisabled; ++i) {
            if (!advanced->itemData(i).toString().isEmpty()) continue;
            QStandardItem* item = model->item(i);
            if (item && (item->flags() & Qt::ItemIsEnabled)) groupHeadersDisabled = false;
        }
        check(groupHeadersDisabled, "group headers are disabled");
        // 维护项（依赖设备）：未连接一律禁用。
        for (const QString& id : { QStringLiteral("factoryReset"),
                                   QStringLiteral("oemUnlock"),
                                   QStringLiteral("basebandBackup"),
                                   QStringLiteral("eraseLun"),
                                   QStringLiteral("readGpt"),
                                   QStringLiteral("writeGpt") }) {
            const int idx = indexOfData(*advanced, id);
            QStandardItem* item = (model && idx >= 0) ? model->item(idx) : nullptr;
            check(item && !(item->flags() & Qt::ItemIsEnabled),
                  qPrintable(QStringLiteral("maintenance action disabled: %1").arg(id)));
        }
        // 刷机记录：纯本地历史，任何时候可用（设备刷坏了也能回看）。
        const int idxHistory = indexOfData(*advanced, QStringLiteral("flashHistory"));
        QStandardItem* historyItem = (model && idxHistory >= 0) ? model->item(idxHistory)
                                                                : nullptr;
        check(historyItem && (historyItem->flags() & Qt::ItemIsEnabled),
              "flash history is enabled while disconnected");
        // 导出项：只依赖「表里有数据」—— 无数据时禁用。
        const int idxCsv = indexOfData(*advanced, QStringLiteral("exportGptCsv"));
        QStandardItem* csvItem = (model && idxCsv >= 0) ? model->item(idxCsv) : nullptr;
        check(csvItem && !(csvItem->flags() & Qt::ItemIsEnabled),
              "export disabled while the table is empty");
    }

    // ── ⑥ 重启设备菜单（rebootMenu）─────────────────────────────────────────
    auto* rebootMenu = page.findChild<QMenu*>(QStringLiteral("rebootMenu"));
    check(rebootMenu != nullptr, "reboot menu exists");
    if (rebootMenu) {
        const QStringList expected = { QStringLiteral("重启到系统"), QStringLiteral("重启到 9008"),
                                       QStringLiteral("重启到 Recovery"),
                                       QStringLiteral("重启到 FastbootD") };
        for (const QString& text : expected) {
            bool found = false;
            for (QAction* action : rebootMenu->actions())
                if (action->text() == text) { found = true; break; }
            check(found, qPrintable(QStringLiteral("reboot menu has: %1").arg(text)));
        }
    }

    // ── ⑦ LogView「操作行」：等待后缀原地改写为 OK / Error ──────────────────
    {
        const auto flushLog = [&app] {
            for (int round = 0; round < 25; ++round) {
                app.processEvents();
                QThread::msleep(10);
            }
        };
        kc::ui::LogView lv;
        lv.beginOperation(QStringLiteral("写入 boot（1/2，LUN 0）"));
        flushLog();
        check(lv.toPlainText().contains(QStringLiteral("....")),
              "in-progress row shows the waiting suffix");
        lv.appendOperation(QStringLiteral("写入 boot"), true);
        flushLog();
        {
            const QString text = lv.toPlainText();
            check(text.contains(QStringLiteral("OK")), "completed row shows OK");
            check(!text.contains(QStringLiteral("....")),
                  "in-progress suffix replaced by OK (not appended as a new row)");
            check(text.count(QStringLiteral("写入 boot")) == 1,
                  "operation occupies exactly one row");
        }
        lv.beginOperation(QStringLiteral("读取 super"));
        lv.appendOperation(QStringLiteral("读取 super"), false);
        flushLog();
        check(lv.toPlainText().contains(QStringLiteral("Error")),
              "failed operation row shows Error");
    }

    // ── ⑧ FlashHistory 落盘口径 ───────────────────────────────────────────
    {
        kc::diag::FlashRecord record;
        record.time = QDateTime::currentDateTime();
        record.operation = QStringLiteral("写入");
        record.device = QStringLiteral("COM7 · 小米 23127PN0CC · 0x1234abcd");
        record.package = QStringLiteral("rawprogram0.xml, rawprogram1.xml");
        record.partitions = QStringLiteral("boot, system, vendor 等 3 个");
        record.success = true;
        record.message = QStringLiteral("批量写入完成：3 个分区");
        record.durationMs = 12345;
        check(kc::diag::FlashHistory::instance().append(record),
              "FlashHistory::append writes a record");
        const QVector<kc::diag::FlashRecord> records =
            kc::diag::FlashHistory::instance().records();
        check(records.size() == 1, "history holds exactly one record");
        if (records.size() == 1) {
            const kc::diag::FlashRecord& back = records.first();
            check(back.operation == record.operation, "operation round-trips");
            check(back.device == record.device, "device round-trips (中文 + 分隔符)");
            check(back.package == record.package, "package round-trips (含逗号)");
            check(back.success && back.durationMs == 12345,
                  "success flag and duration round-trip");
        }
        const QString csv = kc::diag::recordsToCsv(records);
        check(csv.startsWith(QStringLiteral("时间,操作,设备")),
              "CSV starts with the documented header");
        check(csv.contains(QStringLiteral("\"rawprogram0.xml, rawprogram1.xml\"")),
              "CSV quotes a field that contains a comma");
        kc::diag::FlashHistory::instance().clear();
        check(kc::diag::FlashHistory::instance().records().isEmpty(),
              "clear() empties the history");
        check(!QFile::exists(kc::diag::FlashHistory::instance().filePath()),
              "clear() removes the history file");
    }

    // ── ⑨ 主题：apply() 真的换了样式表 ───────────────────────────────────
    {
        const QString before = app.styleSheet();
        kc::ui::ThemeManager::instance().setDark(true);
        kc::ui::ThemeManager::instance().apply(app);
        check(!app.styleSheet().isEmpty() && app.styleSheet() != before,
              "dark theme applies a different stylesheet");
        const QString darkSheet = app.styleSheet();
        kc::ui::ThemeManager::instance().setDark(false);
        kc::ui::ThemeManager::instance().apply(app);
        check(app.styleSheet() != darkSheet, "light theme re-applies a different stylesheet");
    }

    // ── ⑩ 设置页：EDL 校验/擦除等待已接线（此前只能改 settings.json）───────
    {
        kc::ui::SettingsPage settings;
        QComboBox* postVerify = nullptr;
        for (QComboBox* combo : settings.findChildren<QComboBox*>()) {
            if (combo->count() == 3 &&
                combo->itemData(0).toString() == QStringLiteral("off") &&
                combo->itemData(1).toString() == QStringLiteral("sample") &&
                combo->itemData(2).toString() == QStringLiteral("full")) {
                postVerify = combo;
                break;
            }
        }
        check(postVerify != nullptr, "settings: post-flash verify combo exists");
        QSpinBox* eraseWait = nullptr;
        for (QSpinBox* spin : settings.findChildren<QSpinBox*>()) {
            if (spin->minimum() == 80 && spin->maximum() == 500) {
                eraseWait = spin;
                break;
            }
        }
        check(eraseWait != nullptr, "settings: erase wait spin exists (80..500 ms)");

        QPushButton* saveBtn = findButtonByText(settings, QString::fromUtf8(u8"保存设置"));
        check(saveBtn != nullptr, "settings: save button exists");

        if (postVerify && eraseWait && saveBtn) {
            // 回显：把设置改成 off / 420，页面激活时必须跟着走。
            // 先记下原值，用例结束必须还原（写的是真实 settings.json）。
            const QString originalVerify = kc::AppSettings::current().edlPostFlashVerify;
            const int originalEraseWait = kc::AppSettings::current().edlEraseSentinelWaitMs;
            kc::AppSettings::current().edlPostFlashVerify = QStringLiteral("off");
            kc::AppSettings::current().edlEraseSentinelWaitMs = 420;
            settings.onActivated();
            check(postVerify->currentData().toString() == QStringLiteral("off"),
                  "settings: verify mode round-trips from AppSettings");
            check(eraseWait->value() == 420,
                  "settings: erase wait round-trips from AppSettings");

            // 落盘：改控件后点保存，值必须写回 AppSettings，并钳制在 80..500。
            postVerify->setCurrentIndex(postVerify->findData(QStringLiteral("full")));
            eraseWait->setValue(9999);
            saveBtn->click();
            check(kc::AppSettings::current().edlPostFlashVerify == QStringLiteral("full"),
                  "settings: verify mode is persisted");
            check(kc::AppSettings::current().edlEraseSentinelWaitMs == 500,
                  "settings: erase wait is clamped to 500 on save");

            // 🔴 必须还原：本套件跑在真实用户状态目录下，saveBtn->click() 写的是
            //    settings.json。不还原会把用户的「刷后校验/擦除等待」改成测试值。
            kc::AppSettings::current().edlPostFlashVerify = originalVerify;
            kc::AppSettings::current().edlEraseSentinelWaitMs = originalEraseWait;
            kc::AppSettings::current().save();
        }
    }

    page.hide();
    page.close();

    if (failures == 0) {
        std::cout << "edl-flash-ui-tests: all checks passed\n";
        return 0;
    }
    std::cerr << "edl-flash-ui-tests: " << failures << " check(s) failed\n";
    return 1;
}
