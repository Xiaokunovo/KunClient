#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  FortuneDialog —— 「今日刷机黄历」（About 页入口，纯娱乐）。
//
//  取当天的签（kc::diag::fortuneForDate，date 做种子、同一天全网一致）：
//    · 今日刷机运 0-100 + 档位（大吉 / 吉 / 平 / 小凶 / 凶）+ 判词；
//    · 宜 / 忌 各三条（凭运气从表里抽，不重复）；
//    · 本命分区 + 幸运数字（玩梗）。
//
//  🔴 娱乐产品，底注必须在场：刷机风险由你本人承担。
// ─────────────────────────────────────────────────────────────────────────────

#include "ui/dialogs/GlassDialog.h"

namespace kc::ui {

class FortuneDialog : public GlassDialog {
    Q_OBJECT

public:
    /// @param parent  父窗（通常是 About 页）。
    explicit FortuneDialog(QWidget* parent = nullptr);
};

} // namespace kc::ui
