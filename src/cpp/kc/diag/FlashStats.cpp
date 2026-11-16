#include "kc/diag/FlashStats.h"

#include <QHash>
#include <QSet>
#include <algorithm>

namespace kc::diag {

bool isWriteOperation(const QString& operation)
{
    const QString op = operation.trimmed();
    return op == QStringLiteral("写入") ||
           op == QStringLiteral("XML 刷机") ||
           op == QStringLiteral("GPT 写入") ||
           op == QStringLiteral("整盘擦除") ||
           op == QStringLiteral("数据写入");
}

QString deviceFingerprint(const QString& device)
{
    // "COM7 · 小米 23127PN0CC · 0x1234abcd" → "小米 23127PN0CC · 0x1234abcd"
    // 「·」是项目里设备摘要的固定分隔符（见 MainWindow::m_deviceSummary）。
    // QLatin1Char 放不下非 ASCII，这里用码位 0x00B7。
    const QStringList parts = device.split(QChar(0x00B7), Qt::SkipEmptyParts);
    QStringList trimmed;
    trimmed.reserve(parts.size());
    for (const QString& p : parts) trimmed << p.trimmed();
    if (trimmed.size() >= 3) return trimmed.mid(1).join(QStringLiteral(" · "));
    return device.trimmed();
}

FlashStats analyzeFlashHistory(const QVector<FlashRecord>& records, int year)
{
    FlashStats st;
    st.year = year;

    // 按时间正序，全部统计基于这一份副本。
    QVector<FlashRecord> sorted = records;
    std::stable_sort(sorted.begin(), sorted.end(),
                     [](const FlashRecord& a, const FlashRecord& b) { return a.time < b.time; });

    QHash<QString, int> opCount;
    QHash<QString, int> dayCount;
    QSet<QString> devices;

    int streak = 0;
    for (const FlashRecord& r : sorted) {
        if (year != 0) {
            if (!r.time.isValid() || r.time.date().year() != year) continue;
        }
        ++st.total;
        if (r.success) { ++st.successCount; } else { ++st.failedCount; }

        const QString op = r.operation.trimmed();
        if (isWriteOperation(op)) ++st.writeOps;
        if (op == QStringLiteral("擦除")) ++st.eraseOps;
        if (op == QStringLiteral("读取") || op == QStringLiteral("GPT 导出")) ++st.readOps;
        if (op == QStringLiteral("XML 刷机")) ++st.xmlOps;
        if (op == QStringLiteral("恢复出厂")) ++st.factoryResetOps;
        if (op == QStringLiteral("基带备份")) { ++st.basebandBackupOps; ++st.backupOps; }
        else if (op == QStringLiteral("读取")) ++st.backupOps;
        // 「读回」在 UI 里就是「备份分区」，所以读取计入备份类；基带备份上面已记一次。

        // 连续成功（时间正序）
        if (r.success) { ++streak; if (streak > st.bestStreak) st.bestStreak = streak; }
        else { streak = 0; }

        // 时段 / 周末
        if (r.time.isValid()) {
            const int hour = r.time.time().hour();
            if (hour < 6) ++st.nightOps;
            const int dow = r.time.date().dayOfWeek();
            if (dow == Qt::Saturday || dow == Qt::Sunday) ++st.weekendOps;

            const QString day = r.time.date().toString(Qt::ISODate);
            ++dayCount[day];
        }

        const QString fp = deviceFingerprint(r.device);
        if (!fp.isEmpty()) devices.insert(fp);

        st.totalDurationMs += r.durationMs > 0 ? r.durationMs : 0;
        ++opCount[op];
    }
    st.distinctDevices = devices.size();

    // 最高频操作
    for (auto it = opCount.constBegin(); it != opCount.constEnd(); ++it) {
        if (it.value() > st.topOperationCount) {
            st.topOperationCount = it.value();
            st.topOperation = it.key();
        }
    }

    // 记录最多的那天
    for (auto it = dayCount.constBegin(); it != dayCount.constEnd(); ++it) {
        if (it.value() > st.busiestDayCount) {
            st.busiestDayCount = it.value();
            st.busiestDay = QDate::fromString(it.key(), Qt::ISODate);
        }
    }

    // 最新一段连胜：从最新的往前数
    int tail = 0;
    for (auto it = sorted.crbegin(); it != sorted.crend(); ++it) {
        if (year != 0 && (!it->time.isValid() || it->time.date().year() != year)) continue;
        if (it->success) ++tail; else break;
    }
    st.tailStreak = tail;

    return st;
}

} // namespace kc::diag
