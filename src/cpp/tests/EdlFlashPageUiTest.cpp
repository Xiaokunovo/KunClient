// EdlFlashPageUiTest —— 新版 EDL 刷写页的 UI 结构与状态机回归
//
// 移植自 MainWindowLogTest / FlashHistoryUiTest / EdlMaintenanceUiTest（2026-10 批次，
// 全部以旧 swt::edl::MainWindow 为夹具，随简化重写一并删除）。
// 旧断言按新页面的真实 API 逐条重对齐；不测被产品删除的功能（LUN 下拉 / cardTab /
// 高级功能弹窗 / 日志头按钮），不依赖 show() 与真实串口。
//
// 覆盖：
//   ① ThemedMessageBox::custom 返回值契约（第一个按钮返回 1，关窗返回 0）；
//   ② 页面构造：关键控件在位；未连接时操作按钮 fail-closed（禁用）；
//   ③ 「高级功能」下拉：占位项、本地项（report/diff/replay）离线可用、维护项离线置灰；
//   ④ 「重启设备」下拉：系统 / EDL / Recovery / FastbootD / FDL 全在；
//   ⑤ 状态机反射：setConnectedForTest 放开/收回操作按钮；
//   ⑥ onWorkerFinished 的过程动作（连接成功）不落刷机历史；
//   ⑦ onWorkerPartitions 填表；空盘标记 + 空列表走「空盘模式」而不是空分区成功
//   ⑧ LogView 操作行：beginOperation → .... → appendOperation 原地补 OK / Error，只占一行；
//   ⑨ FlashHistory：append / records / recordsToCsv / clear 的落盘口径；
//   ⑩ ThemeManager：apply() 真的换了样式表（深/浅切换）。
//
// 不依赖真实设备；kc-edl-flash-ui-tests 由 ctest 用 offscreen 平台跑。

#include "kc/config/AppSettings.h"
#include "kc/diag/FlashHistory.h"
#include "ui/dialogs/ThemedMessageBox.h"
#include "ui/pages/EdlFlashPage.h"
#include "ui/pages/SettingsPage.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/LogView.h"

#include <QApplication>
#include <QComboBox>
#include <QDir>
#include <QFile>
#include <QMetaObject>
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

/// 按 itemData 找下拉里的条目下标；找不到返回 -1。
int indexOfData(const QComboBox& combo, const QString& data)
{
    for (int i = 0; i < combo.count(); ++i) {
        if (combo.itemData(i).toString() == data) return i;
    }
    return -1;
}

/// 按占位项特征（"高级功能" 开头）找高级功能下拉；找不到返回 nullptr。
QComboBox* findAdvancedCombo(const QWidget& root)
{
    for (QComboBox* combo : root.findChildren<QComboBox*>()) {
        if (combo->count() > 0 && combo->itemText(0).startsWith(QStringLiteral("高级功能")))
            return combo;
    }
    return nullptr;
}

/// 「重启设备」下拉（itemData 含 sys/edl/recovery/fastbootd 之一的那个）。
QComboBox* findRebootCombo(const QWidget& root)
{
    for (QComboBox* combo : root.findChildren<QComboBox*>()) {
        if (indexOfData(*combo, QStringLiteral("fastbootd")) >= 0) return combo;
    }
    return nullptr;
}

} // namespace

int main(int argc, char* argv[])
{
    qputenv("KC_NO_ANIM", "1");   // 关掉动画，exec()/click 立即返回
    if (qEnvironmentVariableIsEmpty("QT_QPA_PLATFORM"))
        qputenv("QT_QPA_PLATFORM", "offscreen");
    QApplication app(argc, argv);
    app.setQuitOnLastWindowClosed(false);
    qRegisterMetaType<swt::edl::SessionState>("swt::edl::SessionState");
    qRegisterMetaType<swt::edl::PartitionInfo>("swt::edl::PartitionInfo");
    qRegisterMetaType<QVector<swt::edl::PartitionInfo>>("QVector<swt::edl::PartitionInfo>");

    // ── ① ThemedMessageBox::custom 契约 ────────────────────────────────────
    // 首个按钮返回 1（不是 0），关窗/Esc 返回 0 —— 这条口径错了，「点继续直接取消」
    // 「关窗反而执行」两类事故全回来。
    {
        const auto clickLater = [](int index, int delayMs) {
            QTimer::singleShot(delayMs, [index] {
                for (QWidget* top : QApplication::topLevelWidgets()) {
                    auto* dlg = qobject_cast<kc::ui::ThemedMessageBox*>(top);
                    if (!dlg || !dlg->isVisible()) continue;
                    if (index < 0) { dlg->reject(); return; }
                    QList<QPushButton*> buttons;
                    for (QPushButton* b : dlg->findChildren<QPushButton*>())
                        if (b->objectName() == QStringLiteral("msgButton")) buttons << b;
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

    // ── ⑤ 提前挂上历史目录隔离（本套件后面的断言会用到）───────────────────
    QTemporaryDir historyDir;
    check(historyDir.isValid(), "temp dir for flash history");
    kc::diag::FlashHistory::setDirForTest(historyDir.path());

    // ── ② 页面构造 + 未连接 fail-closed ───────────────────────────────────
    kc::ui::EdlFlashPage page;
    auto* connectBtn = findButtonByText(page, QStringLiteral("连接设备"));
    check(connectBtn != nullptr, "connect button exists");
    check(connectBtn && connectBtn->isEnabled(), "connect enabled while disconnected");

    QPushButton* readGptBtn = findButtonByText(page, QStringLiteral("读分区表"));
    QPushButton* readVerBtn = findButtonByText(page, QStringLiteral("读版本信息"));
    QPushButton* preflightBtn = findButtonByText(page, QStringLiteral("刷前预演"));
    QPushButton* backupBtn = findButtonByText(page, QStringLiteral("备份分区"));
    QPushButton* eraseBtn = findButtonByText(page, QStringLiteral("擦除分区"));
    QPushButton* stopBtn = findButtonByText(page, QStringLiteral("停止"));
    QPushButton* oneClickBtn = findButtonByText(page, QStringLiteral("开始刷机（一键）"));
    check(readGptBtn && !readGptBtn->isEnabled(), "read GPT disabled while disconnected");
    check(readVerBtn && !readVerBtn->isEnabled(), "read version disabled while disconnected");
    check(preflightBtn && !preflightBtn->isEnabled(), "preflight disabled while disconnected");
    check(backupBtn && !backupBtn->isEnabled(), "backup disabled while disconnected");
    check(eraseBtn && !eraseBtn->isEnabled(), "erase disabled while disconnected");
    check(stopBtn && !stopBtn->isEnabled(), "stop disabled while idle");
    check(oneClickBtn && oneClickBtn->isEnabled(), "one-click button enabled (starts the flow)");

    // 日志控件 / 分区表 / 关键页头按钮
    check(page.findChild<kc::ui::LogView*>() != nullptr, "log view created");
    check(findButtonByText(page, QStringLiteral("导出日志")) != nullptr,
          "EDL log export button exists");
    {
        // 端口下拉必须可编辑：枚举漏掉 qcusbser 端口时用户要能手输 COMx。
        QComboBox* portCombo = nullptr;
        for (QComboBox* combo : page.findChildren<QComboBox*>())
            if (combo->isEditable()) { portCombo = combo; break; }
        check(portCombo != nullptr, "port combo is editable for manual COM entry");
        if (portCombo) {
            portCombo->setCurrentIndex(-1);
            portCombo->setEditText(QStringLiteral("COM9"));
            check(QMetaObject::invokeMethod(&page, "refreshPorts"), "refreshPorts invokable");
            check(portCombo->currentText().contains(QStringLiteral("COM9")),
                  "manual port entry survives a port rescan");
        }
    }
    QTableWidget* table = page.findChild<QTableWidget*>();
    check(table != nullptr, "partition table created");
    check(table && table->contextMenuPolicy() == Qt::CustomContextMenu,
          "partition table opts into the custom context menu");
    check(findButtonByText(page, QStringLiteral("刷机记录")) != nullptr,
          "history button exists");
    check(findButtonByText(page, QStringLiteral("导出CSV")) != nullptr, "export CSV button exists");
    check(findButtonByText(page, QStringLiteral("导出TXT")) != nullptr, "export TXT button exists");
    check(findButtonByText(page, QStringLiteral("FDL 入口")) != nullptr, "FDL entry button exists");

    // ── ③ 「高级功能」下拉 ────────────────────────────────────────────────
    QComboBox* advanced = findAdvancedCombo(page);
    check(advanced != nullptr, "advanced-combo exists");
    if (advanced) {
        check(advanced->currentIndex() == 0
                  && advanced->itemText(0).startsWith(QStringLiteral("高级功能")),
              "advanced combo shows its placeholder by default");
        check(page.findChild<QDialog*>(QStringLiteral("advancedToolsDialog")) == nullptr,
              "the old modal advanced-tools dialog must be gone");
    }

    // 维护动作：未连接一律置灰（fail-closed）
    const QStringList offlineDisabled{
        QStringLiteral("factory"),  QStringLiteral("oem"),   QStringLiteral("baseband"),
        QStringLiteral("storage"),  QStringLiteral("eraselun"), QStringLiteral("writegpt"),
        QStringLiteral("readgpt"),  QStringLiteral("sample"),  QStringLiteral("checkbcb"),
        QStringLiteral("clearbcb"),
    };
    // 本地动作（不需要设备）：导出报告 / 对比 / 重放
    const QStringList offlineEnabled{
        QStringLiteral("report"), QStringLiteral("diff"), QStringLiteral("replay"),
    };
    if (advanced) {
        auto* model = qobject_cast<QStandardItemModel*>(advanced->model());
        check(model != nullptr, "advanced combo uses a QStandardItemModel");
        for (const QString& id : offlineDisabled) {
            const int idx = indexOfData(*advanced, id);
            QStandardItem* item = (model && idx >= 0) ? model->item(idx) : nullptr;
            check(item && !(item->flags() & Qt::ItemIsEnabled),
                  qPrintable(QStringLiteral("action disabled while disconnected: %1").arg(id)));
        }
        for (const QString& id : offlineEnabled) {
            const int idx = indexOfData(*advanced, id);
            QStandardItem* item = (model && idx >= 0) ? model->item(idx) : nullptr;
            check(item && (item->flags() & Qt::ItemIsEnabled),
                  qPrintable(QStringLiteral("local action enabled while disconnected: %1").arg(id)));
        }
    }

    // ── ④ 「重启设备」下拉 ────────────────────────────────────────────────
    QComboBox* reboot = findRebootCombo(page);
    check(reboot != nullptr, "reboot combo exists");
    if (reboot) {
        for (const QString& text : { QStringLiteral("重启到系统"), QStringLiteral("重启到 EDL"),
                                     QStringLiteral("重启到 Recovery"),
                                     QStringLiteral("重启到 FastbootD"),
                                     QStringLiteral("FDL 进入 9008") }) {
            bool found = false;
            for (int i = 0; i < reboot->count(); ++i)
                if (reboot->itemText(i) == text) { found = true; break; }
            check(found, qPrintable(QStringLiteral("reboot combo has: %1").arg(text)));
        }
    }

    // ── ⑤ 状态机：连接 / 忙碌 / 复位 ─────────────────────────────────────
    page.setConnectedForTest(true);
    check(readGptBtn && readGptBtn->isEnabled(), "read GPT enabled after connect");
    check(preflightBtn && preflightBtn->isEnabled(), "preflight enabled after connect");
    check(backupBtn && backupBtn->isEnabled(), "backup enabled after connect");
    check(eraseBtn && eraseBtn->isEnabled(), "erase enabled after connect");
    if (advanced) {
        auto* model = qobject_cast<QStandardItemModel*>(advanced->model());
        const int idxFactory = indexOfData(*advanced, QStringLiteral("factory"));
        check(model && idxFactory >= 0 && (model->item(idxFactory)->flags() & Qt::ItemIsEnabled),
              "maintenance actions enabled after connect");
    }

    // Busy：全部停住（连接按钮也不给再点），停止按钮放开
    check(QMetaObject::invokeMethod(&page, "setBusy", Qt::DirectConnection, Q_ARG(bool, true)),
          "setBusy invokable");
    check(connectBtn && !connectBtn->isEnabled(), "connect blocked while busy");
    check(!readGptBtn->isEnabled() && !preflightBtn->isEnabled(),
          "operation buttons blocked while busy");
    check(stopBtn && stopBtn->isEnabled(), "stop button enabled while busy");
    if (advanced) {
        auto* model = qobject_cast<QStandardItemModel*>(advanced->model());
        const int idxFactory = indexOfData(*advanced, QStringLiteral("factory"));
        check(model && idxFactory >= 0 && !(model->item(idxFactory)->flags() & Qt::ItemIsEnabled),
              "maintenance actions blocked while busy");
        const int idxReport = indexOfData(*advanced, QStringLiteral("report"));
        check(model && idxReport >= 0 && (model->item(idxReport)->flags() & Qt::ItemIsEnabled),
              "local actions stay available while busy");
    }

    // Busy 复位：连接还在，操作按钮放开
    check(QMetaObject::invokeMethod(&page, "setBusy", Qt::DirectConnection, Q_ARG(bool, false)),
          "setBusy back to idle");
    check(connectBtn && connectBtn->isEnabled(), "connect allowed after busy clears");
    check(readGptBtn->isEnabled() && preflightBtn->isEnabled(),
          "operation buttons return after busy clears");

    page.setConnectedForTest(false);
    check(!readGptBtn->isEnabled() && !preflightBtn->isEnabled(),
          "controls fail closed again after disconnect");

    // ── ⑥ 过程动作不落刷机历史；完成信号可反射 ─────────────────────────────
    check(QMetaObject::invokeMethod(&page, "onWorkerState", Qt::DirectConnection,
                                    Q_ARG(swt::edl::SessionState, swt::edl::SessionState::Ready),
                                    Q_ARG(QString, QString())),
          "onWorkerState invokable");
    check(QMetaObject::invokeMethod(&page, "onWorkerFinished", Qt::DirectConnection,
                                    Q_ARG(bool, true),
                                    Q_ARG(QString, QStringLiteral("设备连接成功"))),
          "onWorkerFinished invokable");
    check(kc::diag::FlashHistory::instance().records().isEmpty(),
          "connect completions do not enter the flash history");

    // ── ⑦ onWorkerPartitions 填表（QMetaObject 反射调用私有槽）───────────────
    {
        swt::edl::PartitionInfo p0;
        p0.name = QStringLiteral("boot");
        p0.lun = 0;
        p0.firstLba = 0;
        p0.lastLba = 7;
        swt::edl::PartitionInfo p1;
        p1.name = QStringLiteral("system");
        p1.lun = 0;
        p1.firstLba = 8;
        p1.lastLba = 8 + 1023;
        const QVector<swt::edl::PartitionInfo> parts = { p0, p1 };
        check(QMetaObject::invokeMethod(&page, "onWorkerPartitions", Qt::DirectConnection,
                                        Q_ARG(QVector<swt::edl::PartitionInfo>, parts)),
              "onWorkerPartitions invokable");
        check(table && table->rowCount() == 2,
              "partition table holds the injected partitions");
    }

    // ── ⑦-b 空盘：分区表不可用 + 空分区列表 → 空盘模式，不报通信错误 ───────
    {
        auto* log = page.findChild<kc::ui::LogView*>();
        check(QMetaObject::invokeMethod(&page, "onWorkerPartitionTableUnavailable",
                                        Qt::DirectConnection,
                                        Q_ARG(QString, QStringLiteral("未找到 GPT 头签名"))),
              "onWorkerPartitionTableUnavailable invokable");
        check(QMetaObject::invokeMethod(&page, "onWorkerPartitions", Qt::DirectConnection,
                                        Q_ARG(QVector<swt::edl::PartitionInfo>,
                                              QVector<swt::edl::PartitionInfo>())),
              "onWorkerPartitions empty invokable");
        for (int round = 0; round < 25; ++round) {
            app.processEvents();
            QThread::msleep(10);
        }
        check(table && table->rowCount() == 0, "empty partition list clears the table");
        const QString text = log ? log->toPlainText() : QString();
        check(text.contains(QStringLiteral("空盘模式")),
              "blank disk is reported as blank-disk mode");
        check(!text.contains(QStringLiteral("分区表读取完成：0 个分区")),
              "blank disk is not reported as a successful empty scan");
        check(QMetaObject::invokeMethod(&page, "onWorkerFinished", Qt::DirectConnection,
                                        Q_ARG(bool, true),
                                        Q_ARG(QString, QStringLiteral("未检测到 GPT 分区表"))),
              "onWorkerFinished blank disk invokable");
        check(kc::diag::FlashHistory::instance().records().isEmpty(),
              "blank disk scan does not enter the flash history");
    }

    // ── ⑧ LogView「操作行」：等待后缀原地改写为 OK / Error ──────────────────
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

    // ── ⑨ FlashHistory 落盘口径 ───────────────────────────────────────────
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

    // ── ⑩ 主题：apply() 真的换了样式表 ───────────────────────────────────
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


    // ── ⑪ 设置页：EDL 校验/擦除等待已接线（此前只能改 settings.json）───────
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
    if (failures == 0) {
        std::cout << "edl-flash-ui-tests: all checks passed\n";
        return 0;
    }
    std::cerr << "edl-flash-ui-tests: " << failures << " check(s) failed\n";
    return 1;
}
