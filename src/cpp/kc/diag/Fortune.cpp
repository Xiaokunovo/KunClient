#include "kc/diag/Fortune.h"

#include <QStringList>
#include <QtGlobal>
#include <QSet>

namespace kc::diag {
namespace {

// 简单 hash 混合：splitmix64 风格，保证同一输入稳定、相邻输入雪崩。
quint64 mix64(quint64 x)
{
    x += 0x9E3779B97F4A7C15ULL;
    x = (x ^ (x >> 30)) * 0xBF58476D1CE4E5B9ULL;
    x = (x ^ (x >> 27)) * 0x94D049BB133111EBULL;
    return x ^ (x >> 31);
}

quint64 seedForDate(const QDate& date)
{
    const quint64 ymd = static_cast<quint64>(date.year()) * 10000
                      + static_cast<quint64>(date.month()) * 100
                      + static_cast<quint64>(date.day());
    return mix64(ymd ^ 0x4B554E5F464C4C00ULL);   // "KUNFL" 味道的固定异或常数
}

// 一组从表里确定性地抽 n 条（不重复）。
QStringList pickLines(quint64 seed, const char* const* table, int tableSize, int n)
{
    QStringList out;
    if (tableSize <= 0) return out;
    // 洗牌：和 birthday problem 无关，够用即可——用 seed 偏移取模
    QSet<int> used;
    quint64 x = seed;
    while (out.size() < n && used.size() < tableSize) {
        x = mix64(x);
        const int idx = static_cast<int>(x % static_cast<quint64>(tableSize));
        if (used.contains(idx)) continue;
        used.insert(idx);
        out.append(QString::fromUtf8(table[idx]));
    }
    return out;
}

void fillDoAndDont(DailyFortune* f, quint64 seed)
{
    static const char* const kDo[] = {
        "刷 boot 全家桶",
        "动手前先手动备份",
        "看一眼官方包的 MD5",
        "充到 60% 以上再刷",
        "信官方固件、不信野包",
        "先读 GPT 再动手",
        "EDL 深度清理",
        "XML 直刷兜底试一下",
    };
    static const char* const kDont[] = {
        "20% 电量下刷 super",
        "跳过 MD5 直接开刷",
        "别人说「随便刷」就刷",
        "蹲厕所刷",
        "吃火锅时刷",
        "同时开三个线刷工具",
        "跨版本不留底包",
        "凌晨三点裸刷",
    };
    f->doList = pickLines(seed, kDo, int(sizeof(kDo) / sizeof(kDo[0])), 3);
    f->dontList = pickLines(mix64(seed ^ 0xD021D09D27ACD0B0ULL), kDont,
                            int(sizeof(kDont) / sizeof(kDont[0])), 3);
}

void fillVerdict(DailyFortune* f)
{
    // 判词按档位给，不跟 index 线性联动——分档才有「签」的味道。
    static const char* const kGreat[] = {
        "宜躁不宜静，但 userdata 你自己留着。",
        "今天的手很稳，就是别装太多包。",
        "写 boot 如有神助，别因此冲动。",
    };
    static const char* const kGood[] = {
        "宜刷不宜熬夜。",
        "中规中矩，按官方流程来就不会错。",
        "备份在手，刷机不慌。",
    };
    static const char* const kFlat[] = {
        "平平无奇的一天，照常刷就好。",
        "今天适合只读不刷——GPT 读两遍再说。",
        "喝杯水，再看一眼线刷包再说。",
    };
    static const char* const kBad[] = {
        "小凶，但凶的只是手速——慢一点。",
        "今天别刷，明天再来（真心）。",
        "宜云刷，即先看官方更新日志再动手。",
    };
    static const char* const kWorse[] = {
        "凶，请把手机放下。",
        "今天宜喝茶、观天、不刷。",
        "宜贴膜压一压，刷机留给明天。",
    };
    const char* const* table = kFlat;
    int tableSize = int(sizeof(kFlat) / sizeof(kFlat[0]));
    if (f->index >= 85) { table = kGreat; tableSize = int(sizeof(kGreat) / sizeof(kGreat[0])); }
    else if (f->index >= 70) { table = kGood; tableSize = int(sizeof(kGood) / sizeof(kGood[0])); }
    else if (f->index >= 45) { table = kFlat; tableSize = int(sizeof(kFlat) / sizeof(kFlat[0])); }
    else if (f->index >= 25) { table = kBad; tableSize = int(sizeof(kBad) / sizeof(kBad[0])); }
    else { table = kWorse; tableSize = int(sizeof(kWorse) / sizeof(kWorse[0])); }
    const quint64 x = mix64(seedForDate(f->date) ^ 0x9E3779B97F4A7C15ULL);
    f->verdict = QString::fromUtf8(table[x % static_cast<quint64>(tableSize)]);
}

QString ratingFor(int index)
{
    if (index >= 85) return QStringLiteral("大吉");
    if (index >= 70) return QStringLiteral("吉");
    if (index >= 45) return QStringLiteral("平");
    if (index >= 25) return QStringLiteral("小凶");
    return QStringLiteral("凶");
}

} // namespace

DailyFortune fortuneForDate(const QDate& date)
{
    DailyFortune f;
    f.date = date.isValid() ? date : QDate::currentDate();
    const quint64 seed = seedForDate(f.date);
    f.index = static_cast<int>(mix64(seed ^ 0x1111111111111111ULL) % 101ULL);
    f.ratingText = ratingFor(f.index);
    fillVerdict(&f);
    fillDoAndDont(&f, seed);
    static const char* const kPartitions[] = {
        "boot", "super", "userdata", "vendor", "system",
        "persist", "efs", "abl", "modem", "dtbo",
    };
    f.luckyPartition = QString::fromUtf8(
        kPartitions[mix64(seed ^ 0x5555555555555555ULL) % (sizeof(kPartitions) / sizeof(kPartitions[0]))]);
    f.luckyNumber = 1 + static_cast<int>(mix64(seed ^ 0x3333333333333333ULL) % 99ULL);
    return f;
}

} // namespace kc::diag
