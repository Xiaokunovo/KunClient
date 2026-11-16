#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  Achievements — 刷机成就徽章（纯逻辑，不碰 UI / 磁盘）
//
//  成就是**确定性**的：给定一份 FlashStats 就能算出解锁状态，不需要额外的
//  「已解锁」落盘 —— 刷机历史本身就是唯一数据源，清了历史成就自然回滚，
//  不会出现「成就解锁了但翻不到依据」这种没法解释的状态。
//
//  iconKey 映射到 AppIcons 的图标键（UI 层解析）；未知键落 Home。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/diag/FlashStats.h"

#include <QString>
#include <QVector>

namespace kc::diag {

struct AchievementDef {
    const char* id;
    const char* title;      ///< 徽章名（中文）
    const char* desc;       ///< 一句话说明怎么解锁
    const char* iconKey;    ///< AppIcons 图标键
    int threshold;          ///< 进度条分母（展示用；判定逻辑在 evaluate 里）
    int (*progress)(const FlashStats&); ///< 当前进度（可能超过 threshold）
};

struct AchievementStatus {
    const AchievementDef* def = nullptr;
    int progress = 0;
    bool unlocked = false;
};

/// 全部成就定义表（顺序 = 展示顺序）。
const QVector<AchievementDef>& achievementTable();

/// 逐条判定。unlocked = progress >= threshold。
QVector<AchievementStatus> evaluateAchievements(const FlashStats& stats);

/// 已解锁数量。
int unlockedCount(const QVector<AchievementStatus>& list);

} // namespace kc::diag
