#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  AchievementBadge — 成就徽章自绘控件（2026-11-14）
//
//  一个圆形徽章：解锁 = 强调渐变底 + 白色字形；未解锁 = 灰底 + 灰字形 + 进度
//  「3/5」。徽章下一行是徽章名（可能两行 elide）。全部自绘，无图片资源。
//  数据来自 kc::diag::evaluateAchievements()，本控件不碰 FlashHistory。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/diag/Achievements.h"

#include <QWidget>

namespace kc::ui {

class AchievementBadge : public QWidget {
    Q_OBJECT
public:
    explicit AchievementBadge(QWidget* parent = nullptr);

    /// 喂入一个成就的判定结果。
    void setStatus(const kc::diag::AchievementStatus& status);

    QSize sizeHint() const override;
    QSize minimumSizeHint() const override { return sizeHint(); }

protected:
    void paintEvent(QPaintEvent* event) override;

private:
    kc::diag::AchievementStatus m_status;
    bool m_hasStatus = false;
};

} // namespace kc::ui
