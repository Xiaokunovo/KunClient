#include "kc/diag/Achievements.h"

#include <iterator>

namespace kc::diag {
namespace {

// 进度函数：全部返回「当前值」，调用方与 threshold 比。

int totalProgress(const FlashStats& s) { return s.total; }
int streakProgress(const FlashStats& s) { return s.bestStreak; }
int nightProgress(const FlashStats& s) { return s.nightOps; }
int weekendProgress(const FlashStats& s) { return s.weekendOps; }
int deviceProgress(const FlashStats& s) { return s.distinctDevices; }
int eraseProgress(const FlashStats& s) { return s.eraseOps; }
int xmlProgress(const FlashStats& s) { return s.xmlOps; }
int factoryResetProgress(const FlashStats& s) { return s.factoryResetOps; }
int backupProgress(const FlashStats& s) { return s.backupOps; }
int writeProgress(const FlashStats& s) { return s.writeOps; }
// 累计刷机耗时（小时）—— "坐着看印像比看书还久" 的那个版本
int marathonProgress(const FlashStats& s) {
    return static_cast<int>(s.totalDurationMs / (1000LL * 3600LL));
}
int readProgress(const FlashStats& s) { return s.readOps; }

// 完美主义：成功率 100% 且 ≥10 次。progress 用"连续成功的 min(total, tailStreak)"
// 不够表达「零失败」，所以单独判：用 failedCount == 0 ? total : 0 表示进度。
int perfectProgress(const FlashStats& s)
{
    return (s.failedCount == 0) ? s.total : 0;
}

// 老白嫖：用过工具但一次没刷成——这条算「参与奖」，有记录就解锁。
int participantProgress(const FlashStats& s) { return s.total > 0 ? 1 : 0; }

constexpr AchievementDef kTable[] = {
    {"first_flash",    "初次亮剑",   "完成第一次刷机记录",                 "FastbootFlash", 1,   &participantProgress},
    {"ten_flashes",    "刷机十段",   "累计 10 次操作",                    "BatchFlash",    10,  &totalProgress},
    {"fifty_flashes",  "半百老匠",   "累计 50 次操作",                    "EdlFlash",      50,  &totalProgress},
    {"hundred_flashes","百炼成钢",   "累计 100 次操作",                   "MtkFlash",      100, &totalProgress},
    {"write_10",       "写入狂魔",   "累计 10 次写入 / 刷机",              "FastbootFlash", 10,  &writeProgress},
    {"streak_5",       "手气火热",   "连续 5 次成功不翻车",                 "VisualFlash",   5,   &streakProgress},
    {"streak_10",      "零翻车大师", "连续 10 次成功不翻车",                "AndroidTools",  10,  &streakProgress},
    {"perfect_10",     "完美主义",   "10 次操作零失败",                    "CommandConsole",10,  &perfectProgress},
    {"night_owl",      "夜猫子",     "凌晨 0:00-5:59 刷机 ≥ 3 次",         "CommandConsole",3,   &nightProgress},
    {"weekend_warrior","周末战神",   "周末刷机 ≥ 5 次",                   "ScreenMirror",  5,   &weekendProgress},
    {"collector",      "机海战术",   "刷过 ≥ 3 台不同的设备",               "AppManager",    3,   &deviceProgress},
    {"erase_master",   "数据清道夫", "擦除分区 ≥ 5 次",                    "Payload",       5,   &eraseProgress},
    {"xml_artist",     "XML 艺术家", "XML 刷机 ≥ 3 次",                    "StorageBrand",  3,   &xmlProgress},
    {"factory_reset",  "出厂设置",   "恢复出厂 ≥ 1 次",                    "Settings",      1,   &factoryResetProgress},
    {"backup_keeper",  "备份达人",   "备份 / 读回 ≥ 5 次",                  "FileTransfer",  5,   &backupProgress},
    // 2026-11-17 追加：梗更密集、门槛放宽
    {"flash_200",      "百战不殆",   "累计刷机 200 次",                     "EdlFlash",      200, &totalProgress},
    {"marathon_5h",    "刷机马拉松", "累计刷机耗时 ≥ 5 小时",                "MtkFlash",      5,   &marathonProgress},
    {"streak_20",      "神之一手",   "连续 20 次刷机成功",                  "VisualFlash",   20,  &streakProgress},
    {"read_50",        "考古学家",   "读取 / GPT 回读 50 次",               "StorageBrand",  50,  &readProgress},
    {"night_owl_pro",  "夜深人静",   "凌晨 0-6 点刷满 10 次",                "CommandConsole",10, &nightProgress},
    {"collector_8",    "机海战术",   "刷过 8 款不同机型",                   "AppManager",    8,   &deviceProgress},
};

} // namespace

const QVector<AchievementDef>& achievementTable()
{
    static const QVector<AchievementDef> table(std::begin(kTable), std::end(kTable));
    return table;
}

QVector<AchievementStatus> evaluateAchievements(const FlashStats& stats)
{
    QVector<AchievementStatus> out;
    out.reserve(achievementTable().size());
    for (const AchievementDef& def : achievementTable()) {
        AchievementStatus st;
        st.def = &def;
        st.progress = def.progress ? def.progress(stats) : 0;
        st.unlocked = st.progress >= def.threshold;
        out.append(st);
    }
    return out;
}

int unlockedCount(const QVector<AchievementStatus>& list)
{
    int n = 0;
    for (const auto& st : list) if (st.unlocked) ++n;
    return n;
}

} // namespace kc::diag
