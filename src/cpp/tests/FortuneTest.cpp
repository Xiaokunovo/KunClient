// Fortune（今日刷机黄历）纯逻辑回归：
//   · 同一天两次取签必须逐字段一致（娱乐签也是承诺：确定）；
//   · 不同日期的签至少有部分内容不同（否则只是在抽单次快照）；
//   · 指数始终落在 0-100；档位文字和档位一致；
//   · 宜 / 忌各三条、不带重复；本命分区与幸运数字非空 / 在界内。
#include "kc/diag/Fortune.h"

#include <QDate>
#include <QSet>
#include <QString>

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
    // ── ① 同一天两次一致 ─────────────────────────────────────────────────
    const QDate today(2026, 11, 17);
    const kc::diag::DailyFortune a = kc::diag::fortuneForDate(today);
    const kc::diag::DailyFortune b = kc::diag::fortuneForDate(today);
    check(a.index == b.index, "同一天两次取签指数一致");
    check(a.ratingText == b.ratingText, "同一天两次取签档位一致");
    check(a.verdict == b.verdict, "同一天两次取签判词一致");
    check(a.doList == b.doList && a.dontList == b.dontList, "同一天两次宜忌一致");
    check(a.luckyPartition == b.luckyPartition && a.luckyNumber == b.luckyNumber,
          "同一天两次幸运项一致");

    // ── ② 跨天不全重样 ───────────────────────────────────────────────────
    int differs = 0;
    for (int month = 1; month <= 12; ++month) {
        const kc::diag::DailyFortune other =
            kc::diag::fortuneForDate(QDate(2026, month, 17));
        if (other.index != a.index || other.ratingText != a.ratingText
            || other.luckyPartition != a.luckyPartition) {
            ++differs;
        }
    }
    check(differs >= 6, "跨 12 个月的签至少半数不同（否则只是抽一次快照）");

    // ── ③ 指数与档位 ──────────────────────────────────────────────────────
    for (int day = 1; day <= 31; ++day) {
        const kc::diag::DailyFortune f = kc::diag::fortuneForDate(QDate(2026, 11, day));
        check(f.index >= 0 && f.index <= 100, "指数始终在 0-100");
        check(!f.ratingText.isEmpty(), "档位非空");
        if (f.index >= 85) check(f.ratingText == QStringLiteral("大吉"), "≥85 是大吉");
        else if (f.index >= 70) check(f.ratingText == QStringLiteral("吉"), "70-84 是吉");
        else if (f.index >= 45) check(f.ratingText == QStringLiteral("平"), "45-69 是平");
        else if (f.index >= 25) check(f.ratingText == QStringLiteral("小凶"), "25-44 是小凶");
        else check(f.ratingText == QStringLiteral("凶"), "<25 是凶");
    }

    // ── ④ 宜 / 忌 / 幸运项 ────────────────────────────────────────────────
    const kc::diag::DailyFortune sample = kc::diag::fortuneForDate(today);
    check(sample.doList.size() == 3, "宜恰好三条");
    check(sample.dontList.size() == 3, "忌恰好三条");
    check(QSet<QString>(sample.doList.begin(), sample.doList.end()).size() == 3,
          "宜不重复");
    check(QSet<QString>(sample.dontList.begin(), sample.dontList.end()).size() == 3,
          "忌不重复");
    check(!sample.luckyPartition.isEmpty(), "本命分区非空");
    check(sample.luckyNumber >= 1 && sample.luckyNumber <= 99, "幸运数字在 1-99");

    if (failures == 0)
        std::cout << "FortuneTest: all checks passed\n";
    else
        std::cerr << "FortuneTest: " << failures << " check(s) failed\n";
    return failures == 0 ? 0 : 1;
}
