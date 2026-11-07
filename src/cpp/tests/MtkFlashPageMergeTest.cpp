#include "ui/pages/MtkFlashPage.h"

#include <QApplication>
#include <QComboBox>
#include <QPushButton>
#include <QTableWidget>

#include <iostream>

// ─────────────────────────────────────────────────────────────────────────────
//  MtkFlashPage 分区表「多数据源合并」回归（2026-11-03）
//
//  为什么需要它：MTK 页从「一个数据源」改成「scatter + 每个 GPT LUN 各一组」
//  之后，表格的列数（「来源」列按需增删）、行归属、筛选语义全部是**推导出来的**
//  状态，肉眼很难判断错没错。这里用注入合成 GPT 的探针入口（injectGptForProbe）
//  走和真机读回完全相同的 applyGptData 解析路径，钉住四条不变量：
//
//   ① 读第二个 LUN **不能**把第一个 LUN 的行冲掉（旧实现 m_rows.clear() 就是这毛病）；
//   ② 同一个 LUN 重复读只替换自己那一组，不会翻倍；
//   ③ 数据源 >1 时「来源」列出现，且每行的来源标签对得上；
//   ④ 来源下拉筛选后，表格里可见行的来源必须全部等于所选来源。
//
//  无设备、无网络、无文件依赖 —— 全部由 makeProbeGpt 合成。
// ─────────────────────────────────────────────────────────────────────────────

namespace {

/// 表格里当前「可见」（未被搜索/来源过滤隐藏）的行数。
int visibleRowCount(QTableWidget* table)
{
    int visible = 0;
    for (int row = 0; row < table->rowCount(); ++row) {
        if (!table->isRowHidden(row)) ++visible;
    }
    return visible;
}

/// 取某一列在可见行里的去重文本集合。
QSet<QString> visibleColumnValues(QTableWidget* table, int column)
{
    QSet<QString> values;
    for (int row = 0; row < table->rowCount(); ++row) {
        if (table->isRowHidden(row)) continue;
        if (QTableWidgetItem* item = table->item(row, column)) values.insert(item->text());
    }
    return values;
}

} // namespace

int main(int argc, char* argv[])
{
    QApplication app(argc, argv);
    app.setQuitOnLastWindowClosed(false);

    kc::ui::MtkFlashPage page;
    auto* table = page.findChild<QTableWidget*>(QStringLiteral("partitionTable"));
    if (!table) {
        std::cerr << "MtkFlashPage partitionTable not found\n";
        return 1;
    }

    // ── 空表时只应有 6 列（没有「来源」列：一个数据源都没载入）─────────────
    if (table->columnCount() != 6) {
        std::cerr << "Empty table should have 6 columns, got " << table->columnCount() << "\n";
        return 2;
    }

    // ── 注入 LUN 0 ────────────────────────────────────────────────────────
    page.injectGptForProbe(0, 512, kc::ui::makeProbeGpt(0),
                           static_cast<quint32>(kc::mtk::StorageType::Ufs));
    QApplication::processEvents();

    const int afterLun0 = table->rowCount();
    if (afterLun0 != 3) {
        std::cerr << "LUN0 should yield 3 partitions, got " << afterLun0 << "\n";
        return 3;
    }
    // 只有一个数据源 → 仍然不该有「来源」列。
    if (table->columnCount() != 6) {
        std::cerr << "Single source should not render the source column\n";
        return 4;
    }

    // ── 注入 LUN 1：必须**合并**，不能覆盖 ────────────────────────────────
    page.injectGptForProbe(1, 512, kc::ui::makeProbeGpt(1),
                           static_cast<quint32>(kc::mtk::StorageType::Ufs));
    QApplication::processEvents();

    if (table->rowCount() != 6) {
        std::cerr << "Reading LUN1 must MERGE (expect 6 rows), got " << table->rowCount()
                  << " — a drop to 3 means LUN0 was wiped\n";
        return 5;
    }
    // 两个数据源 → 出现「来源」列（第 7 列，index 6）。
    if (table->columnCount() != 7) {
        std::cerr << "Multi-source table must expose a source column\n";
        return 6;
    }

    // 每行都必须带来源标签，且 LUN0 / LUN1 两组都在。
    const QSet<QString> sources = visibleColumnValues(table, 6);
    if (!sources.contains(QStringLiteral("LUN0")) || !sources.contains(QStringLiteral("LUN1"))) {
        std::cerr << "Source column must distinguish LUN0 and LUN1\n";
        return 7;
    }
    if (sources.size() != 2) {
        std::cerr << "Expected exactly 2 distinct sources, got " << sources.size() << "\n";
        return 8;
    }

    // ── 重复读同一个 LUN：只替换自己那一组，行数不变 ──────────────────────
    page.injectGptForProbe(0, 512, kc::ui::makeProbeGpt(0),
                           static_cast<quint32>(kc::mtk::StorageType::Ufs));
    QApplication::processEvents();
    if (table->rowCount() != 6) {
        std::cerr << "Re-reading LUN0 must replace in place (expect 6), got "
                  << table->rowCount() << " — 9 means it got appended twice\n";
        return 9;
    }

    // ── 注入 LUN 2，然后用来源下拉筛到 LUN1 ──────────────────────────────
    page.injectGptForProbe(2, 512, kc::ui::makeProbeGpt(2),
                           static_cast<quint32>(kc::mtk::StorageType::Ufs));
    QApplication::processEvents();
    if (table->rowCount() != 9) {
        std::cerr << "Three LUNs should merge to 9 rows, got " << table->rowCount() << "\n";
        return 10;
    }

    QComboBox* sourceCombo = nullptr;
    for (QComboBox* combo : page.findChildren<QComboBox*>()) {
        // 「全部来源」是它的第 0 项，用它认人（不依赖 objectName 是否被改）。
        if (combo->count() > 1 && combo->itemText(0) == QStringLiteral("全部来源")) {
            sourceCombo = combo;
            break;
        }
    }
    if (!sourceCombo) {
        std::cerr << "Source filter combo not found\n";
        return 11;
    }
    // 全部来源 + 3 个 LUN = 4 项
    if (sourceCombo->count() != 4) {
        std::cerr << "Source combo should list all-source + 3 LUNs, got "
                  << sourceCombo->count() << "\n";
        return 12;
    }

    // 选到 LUN1
    int lun1Index = -1;
    for (int i = 0; i < sourceCombo->count(); ++i) {
        if (sourceCombo->itemText(i).startsWith(QStringLiteral("LUN1"))) {
            lun1Index = i;
            break;
        }
    }
    if (lun1Index < 0) {
        std::cerr << "LUN1 entry missing from source combo\n";
        return 13;
    }
    sourceCombo->setCurrentIndex(lun1Index);
    QApplication::processEvents();

    if (visibleRowCount(table) != 3) {
        std::cerr << "Filtering to LUN1 should show its 3 partitions, got "
                  << visibleRowCount(table) << "\n";
        return 14;
    }
    const QSet<QString> filtered = visibleColumnValues(table, 6);
    if (filtered.size() != 1 || !filtered.contains(QStringLiteral("LUN1"))) {
        std::cerr << "Filtered view must contain only LUN1 rows\n";
        return 15;
    }

    // 回到「全部来源」应恢复 9 行。
    sourceCombo->setCurrentIndex(0);
    QApplication::processEvents();
    if (visibleRowCount(table) != 9) {
        std::cerr << "Clearing the source filter must restore all 9 rows, got "
                  << visibleRowCount(table) << "\n";
        return 16;
    }

    // ── 设备读出来的行默认**不勾**（误点擦除不能整盘清零）────────────────
    for (int row = 0; row < table->rowCount(); ++row) {
        QTableWidgetItem* check = table->item(row, 0);
        if (check && check->checkState() == Qt::Checked) {
            std::cerr << "Device-GPT rows must start unchecked (row " << row << " is checked)\n";
            return 17;
        }
    }

    // ── 「读分区表」按钮存在且命名稳定（探针/文档里按文案指过它）────────
    bool foundReadGpt = false;
    for (QPushButton* button : page.findChildren<QPushButton*>()) {
        if (button->text() == QStringLiteral("读分区表")) foundReadGpt = true;
    }
    if (!foundReadGpt) {
        std::cerr << "Read-partition-table button missing\n";
        return 18;
    }

    std::cout << "MtkFlashPage multi-source partition table merge tests passed\n";
    return 0;
}
