#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  Fortune —— 「今日刷机黄历」（纯本地、确定性、纯娱乐）。
//
//  每天一条签：日期做种子，同一天全网都一样（社区朋友可以互相对照）。
//  只给娱乐向的「宜 / 忌 / 运势指数 / 本命分区 / 幸运数字」——
//  和真实的刷机决策无关，底注会明说「纯娱乐，刷机风险你自己扛」。
//
//  牌面完全确定：同一天的结果两次运行必须一致（单测钉死），跨天不同日
//  至少换一行内容（单测抽样钉）。不看设备、不碰网络、不存任何状态。
// ─────────────────────────────────────────────────────────────────────────────

#include <QDate>
#include <QString>
#include <QStringList>
#include <QVector>

namespace kc::diag {

struct DailyFortune {
    QDate date;
    int index = 50;          ///< 0-100 的「今日刷机运」
    QString ratingText;      ///< 大吉 / 吉 / 平 / 小凶 / 凶
    QString verdict;         ///< 一句判词（结合档位）
    QStringList doList;      ///< 「宜」三条
    QStringList dontList;    ///< 「忌」三条
    QString luckyPartition;  ///< 「本命分区」，纯玩梗
    int luckyNumber = 0;     ///< 1-99 的幸运数字
};

/// 取某一天的签。date 无效时给今天。
DailyFortune fortuneForDate(const QDate& date);

} // namespace kc::diag
