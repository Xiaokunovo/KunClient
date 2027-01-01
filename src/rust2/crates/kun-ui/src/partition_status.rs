//! 分区表刷写态：行级状态（等待中 / 刷写中 / 完成 / 失败）+ 自动滚动。
//!
//! 对齐参考实现（Alderbridge / Sakura）的 `RowStatus` + `TableRowStatusCell` +
//! `CheckTablePanel.set_row_status / scroll_to_row`：
//!   · 一轮 `mtk flash` 开始时把作业清单里的分区全部标成「等待中」；
//!   · CLI 的 `mtkRowStatus` 事件（running / ok / fail）把对应行推进到
//!     「刷写中（旋转弧 + 百分比）/ 完成（✓）/ 失败（✗）」；
//!   · `progress` 事件按整数百分比节流，更新「刷写中」行的行内文字；
//!   · 每次有行进入 `RUNNING`，把行号写进 `PartitionBridge.scroll-row` 并自增
//!     `scroll-seq` → Slint 端 `changed scroll-seq` 调
//!     `ensure-row-visible(row, ScrollBehavior.smooth)`。该行已完全可见时 Slint
//!     不会动（等效参考实现的 `_scroll_to_row_if_needed`，不抢用户的滚动条）。
//!
//! 状态同时保存在全局表里：`push_partitions_with` 重建模型时把状态带回去；
//! 实时更新则直接 `set_row_data` 就地改行 —— 不重建整个模型，ListView 的滚动
//! 位置不会被重置。

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use slint::{ComponentHandle as _, Model as _, SharedString};

use crate::edl_job::UiSink;
use crate::{AppWindow, PartitionBridge, PartitionRow};

/// 无状态（空闲：状态列显示 C++ 同款基础文案）
pub const NONE: i32 = 0;
/// 已排队，等待前面的分区写完
pub const QUEUED: i32 = 1;
/// 正在写这一行
pub const RUNNING: i32 = 2;
/// 写完
pub const OK: i32 = 3;
/// 失败（本轮中止）
pub const FAIL: i32 = 4;

#[derive(Clone, Default)]
struct RowFlash {
    state: i32,
    /// 「刷写中」行的行内进度（如 "62%"）；空 = 还没收到进度
    text: String,
}

#[derive(Default)]
struct FlashTable {
    rows: HashMap<String, RowFlash>,
    /// 当前处于 RUNNING 的行（小写分区名），progress 事件据此找行
    running: Option<String>,
}

fn table() -> &'static Mutex<FlashTable> {
    static TABLE: OnceLock<Mutex<FlashTable>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(FlashTable::default()))
}

fn key(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

/// 查某一行当前的刷写态：(state, text)。给 `push_partitions_with` 重建模型用。
pub fn get(name: &str) -> (i32, String) {
    let t = table().lock().unwrap_or_else(|e| e.into_inner());
    match t.rows.get(&key(name)) {
        Some(r) => (r.state, r.text.clone()),
        None => (NONE, String::new()),
    }
}

/// 清空全部状态（重新载入分区表时调用，对应参考实现的 `clear_all_status`）。
pub fn clear() {
    let mut t = table().lock().unwrap_or_else(|e| e.into_inner());
    t.rows.clear();
    t.running = None;
}

/// 新一轮刷写开始：清掉上一轮的状态，把本次作业清单里的分区全部标成「等待中」。
pub fn begin(names: &[String]) {
    let mut t = table().lock().unwrap_or_else(|e| e.into_inner());
    t.rows.clear();
    t.running = None;
    for n in names {
        t.rows.insert(key(n), RowFlash { state: QUEUED, text: String::new() });
    }
}

/// 一轮刷写结束（成功 / 失败 / 被取消）：还没轮到的「等待中」恢复成无状态
/// （对齐参考实现的 `clear_all_status`：未执行的恢复空白，已完成 ✓ 与失败 ✗
/// 留在表上）。在 UI 线程就地把这些行改回基础文案。
pub fn finish(sink: Option<&UiSink>) {
    let cleared: Vec<String> = {
        let mut t = table().lock().unwrap_or_else(|e| e.into_inner());
        t.running = None;
        let keys: Vec<String> = t
            .rows
            .iter()
            .filter(|(_, r)| r.state == QUEUED)
            .map(|(k, _)| k.clone())
            .collect();
        for k in &keys {
            t.rows.remove(k);
        }
        keys
    };
    if cleared.is_empty() {
        return;
    }
    if let Some(sink) = sink {
        sink.set_info(move |app| {
            for name in &cleared {
                apply_row(app, name, NONE, "");
            }
        });
    }
}

/// 设置某行状态并同步到模型（在 UI 线程调用）。
pub fn apply_state(app: &AppWindow, name: &str, state: i32) {
    {
        let mut t = table().lock().unwrap_or_else(|e| e.into_inner());
        let k = key(name);
        match state {
            RUNNING => {
                {
                    let entry = t.rows.entry(k.clone()).or_default();
                    entry.state = RUNNING;
                    entry.text.clear();
                }
                t.running = Some(k);
            }
            OK | FAIL => {
                if let Some(entry) = t.rows.get_mut(&k) {
                    entry.state = state;
                    entry.text.clear();
                } else {
                    t.rows.insert(k.clone(), RowFlash { state, text: String::new() });
                }
                if t.running.as_deref() == Some(k.as_str()) {
                    t.running = None;
                }
            }
            _ => {}
        }
    }
    if let Some(idx) = apply_row(app, name, state, "") {
        if state == RUNNING {
            scroll_to_index(app, idx);
        }
    }
}

/// 进度事件 → 「刷写中」行的行内百分比。
///
/// 只按整数百分比节流（每一档百分比才改一次模型），避免每个传输包都触发一次
/// 行重建。没有 RUNNING 行时（例如 EDL 刷写、MTK 解包）直接返回。
pub fn on_progress(sink: &UiSink, pct: i32) {
    let pct = pct.clamp(0, 100);
    let (name, text) = {
        let mut t = table().lock().unwrap_or_else(|e| e.into_inner());
        let Some(rk) = t.running.clone() else { return };
        let Some(row) = t.rows.get_mut(&rk) else { return };
        let text = format!("{pct}%");
        if row.text == text {
            return;
        }
        row.text = text.clone();
        (rk, text)
    };
    sink.set_info(move |app| {
        apply_row(app, &name, RUNNING, &text);
    });
}

/// 就地更新模型里的一行（不重建模型）。返回命中的模型行号。
fn apply_row(app: &AppWindow, name: &str, state: i32, text: &str) -> Option<usize> {
    let bridge = app.global::<PartitionBridge>();
    let rows = bridge.get_rows();
    let model = rows.as_any().downcast_ref::<slint::VecModel<PartitionRow>>()?;
    let want = key(name);
    for i in 0..model.row_count() {
        let Some(mut row) = model.row_data(i) else { continue };
        if key(row.name.as_str()) != want {
            continue;
        }
        if row.flash_state != state || row.flash_text.as_str() != text {
            row.flash_state = state;
            row.flash_text = SharedString::from(text);
            model.set_row_data(i, row);
        }
        return Some(i);
    }
    None
}

/// 请求分区表平滑滚动到指定行（自增 seq 让 Slint 端的 changed 一定触发）。
fn scroll_to_index(app: &AppWindow, idx: usize) {
    let bridge = app.global::<PartitionBridge>();
    bridge.set_scroll_row(idx as i32);
    bridge.set_scroll_seq(bridge.get_scroll_seq().wrapping_add(1));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一轮刷写开始 → 全部「等待中」；未轮到的在收尾时恢复空白；分区名大小写不敏感。
    #[test]
    fn table_marks_queued_and_clears_on_finish() {
        begin(&["boot_a".into(), "Super".into()]);
        assert_eq!(get("boot_a").0, QUEUED);
        assert_eq!(get("super").0, QUEUED);
        assert_eq!(get("userdata").0, NONE);
        finish(None);
        assert_eq!(get("boot_a").0, NONE, "未执行完的等待中应恢复空白");
        assert_eq!(get("super").0, NONE);
        clear();
    }
}
