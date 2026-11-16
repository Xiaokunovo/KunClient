// 趣味功能单测：FlashStats 聚合 + Achievements 判定。
// 覆盖：year 过滤、写入/擦除/备份分类、最长连胜、凌晨/周末、机器指纹去重、
//       最高频操作、最忙的一天、成功率、累计时长、空表；成就的解锁/未解锁/进度。
// FlashStats / Achievements 是纯逻辑，直接钉行为，不碰磁盘。

#include "kc/diag/Achievements.h"
#include "kc/diag/FlashStats.h"

#include <QDateTime>
#include <QString>
#include <QVector>

#include <iostream>
#include <string>

namespace {

int g_failures = 0;

void expect(bool ok, const char* what, const std::string& detail = {})
{
    if (ok) {
        std::cout << "PASS " << what << '\n';
    } else {
        ++g_failures;
        std::cerr << "FAIL " << what << (detail.empty() ? "" : ": " + detail) << '\n';
    }
}

kc::diag::FlashRecord rec(const QString& iso, const QString& op, bool success,
                          const QString& device = QStringLiteral("COM7 · 小米 23127PN0CC · 0x1234abcd"),
                          qint64 durationMs = 1000)
{
    kc::diag::FlashRecord r;
    r.time = QDateTime::fromString(iso, Qt::ISODate);
    r.operation = op;
    r.device = device;
    r.success = success;
    r.message = QStringLiteral("msg");
    r.durationMs = durationMs;
    return r;
}

} // namespace

int main()
{
    // ── deviceFingerprint ───────────────────────────────────────────────
    {
        expect(kc::diag::deviceFingerprint(
                   QStringLiteral("COM7 · 小米 23127PN0CC · 0x1234abcd"))
                   == QStringLiteral("小米 23127PN0CC · 0x1234abcd"),
               "指纹取型号+序列号两段");
        expect(kc::diag::deviceFingerprint(QStringLiteral("weird")) == QStringLiteral("weird"),
               "指纹兼容单段自定义串");
    }

    // ── 空表 ────────────────────────────────────────────────────────────
    {
        const auto st = kc::diag::analyzeFlashHistory({}, 2026);
        expect(st.total == 0 && st.successRate() == 0.0, "空表：total=0、成功率=0");
        expect(st.topOperation.isEmpty(), "空表：无最高频操作");
        const auto ach = kc::diag::evaluateAchievements(st);
        expect(kc::diag::unlockedCount(ach) == 0, "空表：零解锁");
    }

    // ── 混合样本（2026 年 + 一条 2025 混入）────────────────────────
    {
        QVector<kc::diag::FlashRecord> v;
        v.append(rec("2026-03-08T02:00:00", "写入", true, QStringLiteral("COM3 · 一加 13 · 0xaaa"), 5000));
        v.append(rec("2026-03-08T03:00:00", "XML 刷机", true, QStringLiteral("COM3 · 一加 13 · 0xaaa"), 7000));
        v.append(rec("2026-03-08T04:00:00", "写入", false, QStringLiteral("COM3 · 一加 13 · 0xaaa"), 4000));
        v.append(rec("2026-03-15T10:00:00", "读取", true, QStringLiteral("COM9 · 小米 23127PN0CC · 0xbbb"), 3000));
        v.append(rec("2026-06-20T23:30:00", "擦除", true, QStringLiteral("COM9 · 小米 23127PN0CC · 0xbbb"), 2000));
        v.append(rec("2026-06-21T12:00:00", "恢复出厂", true, QStringLiteral("COM3 · 一加 13 · 0xaaa"), 6000));
        v.append(rec("2025-12-31T10:00:00", "写入", true, QStringLiteral("COM3 · 一加 13 · 0xaaa"), 1000)); // 不计入

        const auto st = kc::diag::analyzeFlashHistory(v, 2026);
        expect(st.total == 6, "year=2026 过滤掉 2025 那条", std::to_string(st.total));
        expect(st.successCount == 5 && st.failedCount == 1, "成功/失败计数");
        expect(st.writeOps == 3, "写入类：写入×2 + XML×1 + GPT×0", std::to_string(st.writeOps));
        expect(st.xmlOps == 1, "XML 刷机计数");
        expect(st.eraseOps == 1, "擦除计数");
        expect(st.factoryResetOps == 1, "恢复出厂计数");
        expect(st.readOps == 1, "读取计数");
        expect(st.backupOps == 1, "备份类=读取", std::to_string(st.backupOps));
        // 时间正序：T02 ok, T03 ok, T04 bad, T10 ok, 23:30 ok, 12:00 ok
        // bestStreak: 开头的 2（03-08），中断，再来 3（03-15 + 06-20 + 06-21）
        expect(st.bestStreak == 3, "最长连胜=3", std::to_string(st.bestStreak));
        expect(st.tailStreak == 3, "尾部连胜=3", std::to_string(st.tailStreak));
        expect(st.nightOps == 3, "凌晨(0-5点) 3 条", std::to_string(st.nightOps));
        // 2026-03-08 是周日；2026-03-15 周日；2026-06-20 周六 / 06-21 周日
        expect(st.weekendOps >= 4, "周末计数≥4", std::to_string(st.weekendOps));
        expect(st.distinctDevices == 2, "两台机器（按型号+序列号）", std::to_string(st.distinctDevices));
        expect(st.totalDurationMs == 27000, "累计时长", std::to_string(st.totalDurationMs));
        expect(st.topOperation == QStringLiteral("写入"), "最高频=写入");
        expect(st.topOperationCount == 2, "最高频计数=2");
        expect(st.busiestDay == QDate(2026, 3, 8), "最忙的一天=2026-03-08");
        expect(st.busiestDayCount == 3, "最忙一天=3 条");
        expect(st.successRate() > 83.0 && st.successRate() < 84.0, "成功率≈83.3%");

        // ── 成就 ─────────────────────────────────────────────────────
        const auto ach = kc::diag::evaluateAchievements(st);
        auto unlocked = [&ach](const char* id) {
            for (const auto& a : ach) if (qstrcmp(a.def->id, id) == 0) return a.unlocked;
            return false;
        };
        expect(unlocked("first_flash"), "成就·初次亮剑 解锁");
        expect(unlocked("night_owl"), "成就·夜猫子 解锁(≥3)");
        expect(unlocked("streak_5") == false, "成就·连胜5 未解锁(best=3)");
        expect(unlocked("xml_artist") == false, "成就·XML艺术家 未解锁(1<3)");
        expect(unlocked("factory_reset"), "成就·出厂设置 解锁");

        // 全部年份（year=0）包含 2025 那条
        const auto all = kc::diag::analyzeFlashHistory(v, 0);
        expect(all.total == 7, "year=0 统计全部", std::to_string(all.total));
    }

    // ── 成就边界：完美主义需要 ≥10 次且零失败 ─────────────────────────
    {
        QVector<kc::diag::FlashRecord> ok10;
        for (int i = 0; i < 10; ++i) ok10.append(rec("2026-05-01T10:00:00", "写入", true));
        const auto st10 = kc::diag::analyzeFlashHistory(ok10, 0);
        const auto ach10 = kc::diag::evaluateAchievements(st10);
        bool perfect = false;
        for (const auto& a : ach10) {
            if (qstrcmp(a.def->id, "perfect_10") == 0) perfect = a.unlocked;
        }
        expect(perfect, "完美主义：10 次零失败解锁");

        ok10.append(rec("2026-05-02T10:00:00", "写入", false));
        const auto st11 = kc::diag::analyzeFlashHistory(ok10, 0);
        const auto ach11 = kc::diag::evaluateAchievements(st11);
        bool perfect11 = false;
        for (const auto& a : ach11) {
            if (qstrcmp(a.def->id, "perfect_10") == 0) perfect11 = a.unlocked;
        }
        expect(!perfect11, "完美主义：一旦翻车立刻熄火");
    }

    std::cerr << (g_failures == 0 ? "ALL PASS" : "FAILURES PRESENT") << '\n';
    return g_failures == 0 ? 0 : 1;
}
