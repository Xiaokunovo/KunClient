//! 成就列表的 UI 绑定格式。
//!
//! ## 背景
//!
//! `AboutDialog.slint` 里写死了 10 个成就名，外加
//! `function achievement-unlocked(i: int) -> bool { return i < 9; }` ——
//! **前 9 个永远点亮**。用户看到的是一份假的成就墙。
//!
//! 真实的成就在 `diag_extra::evaluate_achievements`（6 项，基于刷机历史统计），
//! 但 UI 从来没读过它。
//!
//! 本模块把真实成就转成 UI 能直接渲染的结构，并提供「成就未解锁时的占位」
//! —— 真实成就只有 6 项，但成就墙通常希望看起来更丰满，所以：
//!   · 前 N 项是**真实**成就（按真实进度决定点亮）；
//!   · 剩余槽位是**明确的占位**（标题写「未解锁」，而不是编一个假成就名）。
//!
//! ## 诚实边界
//!
//! · 点亮与否**只由真实刷机历史决定**，不掺任何假数据；
//! · 占位项的标题就是「未解锁」，不会编造「EDL 常驻」「救砖王」这类没实现的成就；
//! · 统计口径与 `diag::analyze_flash_history` 完全一致（同一份 flash-history.jsonl）。

use serde_json::Value;

use crate::diag::FlashStats;
use crate::diag_extra::{evaluate_achievements, unlocked_count};

/// 一个成就槽位（UI 渲染单元）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AchievementSlot {
    /// 成就 id；占位项为空串。
    pub id: String,
    /// 标题。
    pub title: String,
    /// 说明（解锁条件）。
    pub desc: String,
    /// 图标键（UI 侧映射到具体图形）。
    pub icon_key: String,
    /// 当前进度。
    pub progress: i64,
    /// 解锁所需。
    pub threshold: i64,
    /// 是否已解锁。
    pub unlocked: bool,
    /// 是否是占位槽位（真实成就填不满时补的空位）。
    pub is_placeholder: bool,
}

/// 占位槽位的标题 —— 不编造成就名。
pub const PLACEHOLDER_TITLE: &str = "未解锁";
/// 占位槽位的说明。
pub const PLACEHOLDER_DESC: &str = "继续刷机，解锁更多成就";

/// 成就墙的默认槽位数（与旧 UI 的 10 格一致）。
pub const DEFAULT_SLOT_COUNT: usize = 10;

/// 组装成就墙。
///
/// 参数：
/// · `stats` —— 刷机历史统计（`diag::analyze_flash_history` 的结果）；
/// · `slot_count` —— 槽位总数；不足时补占位，多余的真实成就不丢（按实际数量）。
pub fn build_achievement_wall(stats: &FlashStats, slot_count: usize) -> Vec<AchievementSlot> {
    let real = evaluate_achievements(stats);
    let mut out: Vec<AchievementSlot> = real
        .into_iter()
        .map(|a| AchievementSlot {
            id: a.id.to_string(),
            title: a.title.to_string(),
            desc: a.desc.to_string(),
            icon_key: a.icon_key.to_string(),
            progress: a.progress,
            threshold: a.threshold,
            unlocked: a.unlocked,
            is_placeholder: false,
        })
        .collect();

    // 槽位不够就补占位；槽位够就按真实数量返回（不硬撑到 slot_count —— 多出来的
    // 都是假格子，没意义）。
    while out.len() < slot_count {
        out.push(AchievementSlot {
            id: String::new(),
            title: PLACEHOLDER_TITLE.to_string(),
            desc: PLACEHOLDER_DESC.to_string(),
            icon_key: "Lock".to_string(),
            progress: 0,
            threshold: 0,
            unlocked: false,
            is_placeholder: true,
        });
    }
    out
}

/// 成就墙的汇总文案（UI 标题用）。
///
/// 例如「刷机成就（3 / 6）」—— 分母是**真实成就数**，不是槽位数。
/// 把占位格算进分母会让人以为还有 4 个成就没解锁。
pub fn achievement_wall_summary(stats: &FlashStats, slot_count: usize) -> String {
    let real = evaluate_achievements(stats);
    let total = real.len();
    let unlocked = unlocked_count(&real);
    let _ = slot_count;
    format!("刷机成就（{unlocked} / {total}）")
}

/// 成就墙转成 JSON（给 UI 一次性灌数据）。
pub fn achievement_wall_json(stats: &FlashStats, slot_count: usize) -> Value {
    let wall = build_achievement_wall(stats, slot_count);
    let real_total = wall.iter().filter(|s| !s.is_placeholder).count();
    let unlocked = wall.iter().filter(|s| s.unlocked && !s.is_placeholder).count();
    serde_json::json!({
        "summary": format!("刷机成就（{unlocked} / {real_total}）"),
        "unlocked": unlocked,
        "total": real_total,
        "slots": wall.iter().map(|s| serde_json::json!({
            "id": s.id,
            "title": s.title,
            "desc": s.desc,
            "iconKey": s.icon_key,
            "progress": s.progress,
            "threshold": s.threshold,
            "unlocked": s.unlocked,
            "placeholder": s.is_placeholder,
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats_with(total: i64, streak: i64, night: i64, devices: i64) -> FlashStats {
        FlashStats {
            total,
            success_count: total,
            best_streak: streak,
            night_ops: night,
            distinct_devices: devices,
            ..FlashStats::default()
        }
    }

    #[test]
    fn wall_has_real_achievements_first() {
        let wall = build_achievement_wall(&stats_with(12, 6, 4, 7), DEFAULT_SLOT_COUNT);
        assert!(wall.len() >= 6);
        assert!(!wall[0].is_placeholder);
        assert_eq!(wall[0].title, "初次上手");
        assert!(wall[0].unlocked, "完成 12 次刷机 → 初次上手应解锁");
    }

    #[test]
    fn unlock_state_follows_real_stats() {
        // 0 次刷机：只有「初次上手」没解锁，其余全没解锁。
        let wall = build_achievement_wall(&stats_with(0, 0, 0, 0), DEFAULT_SLOT_COUNT);
        let real: Vec<&AchievementSlot> = wall.iter().filter(|s| !s.is_placeholder).collect();
        assert_eq!(real.len(), 6, "真实成就应恰好 6 项");
        assert!(real.iter().all(|s| !s.unlocked), "没刷过机不该有任何成就解锁");

        // 12 次 + 连续 6 + 夜间 4 + 5 种机型 → 前 5 项都该解锁。
        let wall = build_achievement_wall(&stats_with(12, 6, 4, 7), DEFAULT_SLOT_COUNT);
        let real: Vec<&AchievementSlot> = wall.iter().filter(|s| !s.is_placeholder).collect();
        assert!(real[0].unlocked, "初次上手");
        assert!(real[1].unlocked, "熟能生巧（10 次）");
        assert!(!real[2].unlocked, "刷机狂人（100 次）不该解锁");
        assert!(real[3].unlocked, "一气呵成（连续 5）");
        assert!(real[4].unlocked, "夜猫子（夜间 3 次）");
        assert!(real[5].unlocked, "收藏家（5 种机型）");
    }

    #[test]
    fn placeholders_are_explicitly_marked() {
        let wall = build_achievement_wall(&stats_with(1, 1, 0, 1), DEFAULT_SLOT_COUNT);
        let placeholders: Vec<&AchievementSlot> = wall.iter().filter(|s| s.is_placeholder).collect();
        assert_eq!(placeholders.len(), DEFAULT_SLOT_COUNT - 6);
        // 占位不能编造成就名。
        assert!(placeholders.iter().all(|p| p.title == PLACEHOLDER_TITLE));
        assert!(placeholders.iter().all(|p| !p.unlocked));
    }

    #[test]
    fn summary_denominator_is_real_achievements_not_slots() {
        // 12 次刷机 → 解锁 5 项（100 次那项没到）。
        let s = achievement_wall_summary(&stats_with(12, 6, 4, 7), DEFAULT_SLOT_COUNT);
        assert_eq!(s, "刷机成就（5 / 6）");
    }

    #[test]
    fn summary_with_nothing_unlocked() {
        let s = achievement_wall_summary(&stats_with(0, 0, 0, 0), DEFAULT_SLOT_COUNT);
        assert_eq!(s, "刷机成就（0 / 6）");
    }

    #[test]
    fn json_shape_is_stable() {
        let v = achievement_wall_json(&stats_with(12, 6, 4, 7), DEFAULT_SLOT_COUNT);
        assert_eq!(v["summary"], "刷机成就（5 / 6）");
        assert_eq!(v["total"], 6);
        assert_eq!(v["unlocked"], 5);
        let slots = v["slots"].as_array().unwrap();
        assert_eq!(slots.len(), DEFAULT_SLOT_COUNT);
        assert_eq!(slots[0]["title"], "初次上手");
        assert_eq!(slots[0]["unlocked"], true);
        // 占位槽位带 placeholder 标记，UI 据此渲染成灰色。
        assert_eq!(slots[6]["placeholder"], true);
    }
}
