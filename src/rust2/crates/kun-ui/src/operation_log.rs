use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use slint::{Model as _, VecModel};

use crate::WorkLogLine;

const MAX_LOG_LINES: usize = 2000;
pub(crate) type LogStore = Arc<Mutex<OperationLog>>;

#[derive(Default)]
pub(crate) struct OperationLog {
    lines: VecDeque<WorkLogLine>,
    next: usize,
    last: Option<Instant>,
    refresh_pending: bool,
}

impl OperationLog {
    pub(crate) fn iter(&self) -> impl Iterator<Item = &WorkLogLine> {
        self.lines.iter()
    }

    pub(crate) fn len(&self) -> usize {
        self.lines.len()
    }

    pub(crate) fn append(&mut self, line: WorkLogLine, now: Instant) -> bool {
        if let (Some(previous), Some(at)) = (self.lines.back(), self.last) {
            if previous.text == line.text && previous.level == line.level
                && now.duration_since(at) < Duration::from_millis(800)
            {
                return false;
            }
        }
        if self.lines.len() == MAX_LOG_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
        self.last = Some(now);
        self.next += 1;
        self.request_refresh()
    }

    pub(crate) fn clear(&mut self) -> bool {
        self.lines.clear();
        self.last = None;
        self.request_refresh()
    }

    fn request_refresh(&mut self) -> bool {
        !std::mem::replace(&mut self.refresh_pending, true)
    }

    pub(crate) fn take_update(&mut self, cursor: usize, visible: usize) -> LogUpdate {
        self.refresh_pending = false;
        let first = self.next - self.lines.len();
        let expired = first.saturating_sub(cursor - visible);
        let added = self.lines.iter().skip(cursor.saturating_sub(first)).cloned().collect();
        LogUpdate { next: self.next, expired, added }
    }

    pub(crate) fn refresh_failed(&mut self) {
        self.refresh_pending = false;
    }
}

pub(crate) struct LogUpdate {
    next: usize,
    expired: usize,
    added: Vec<WorkLogLine>,
}

impl LogUpdate {
    pub(crate) fn apply(self, model: &VecModel<WorkLogLine>) -> usize {
        if self.expired >= model.row_count() && self.expired != 0 {
            model.set_vec(self.added);
        } else {
            for _ in 0..self.expired {
                model.remove(0);
            }
            for line in self.added {
                model.push(line);
            }
        }
        self.next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: impl Into<slint::SharedString>, level: i32) -> WorkLogLine {
        let mark = match level {
            1 => "OKAY",
            3 => "ERROR",
            _ => "",
        };
        WorkLogLine { time: "test".into(), text: text.into(), level, mark: mark.into() }
    }

    fn refresh(log: &mut OperationLog, model: &VecModel<WorkLogLine>, cursor: &mut usize) {
        *cursor = log.take_update(*cursor, model.row_count()).apply(model);
        assert_eq!(model.row_count(), log.len());
        for (i, row) in log.iter().enumerate() {
            let displayed = model.row_data(i).unwrap();
            assert_eq!(displayed.text, row.text);
            assert_eq!(displayed.level, row.level);
        }
    }

    #[test]
    fn first_line_and_new_lines_after_capacity_are_visible_in_order() {
        let mut log = OperationLog::default();
        let model = VecModel::default();
        let mut cursor = 0;
        let now = Instant::now();

        assert!(log.append(line("0", 0), now));
        refresh(&mut log, &model, &mut cursor);
        assert_eq!(model.row_data(0).unwrap().text, "0");
        for i in 1..MAX_LOG_LINES {
            assert_eq!(log.append(line(i.to_string(), 0), now), i == 1);
        }
        refresh(&mut log, &model, &mut cursor);
        assert!(log.append(line("newest", 2), now));
        refresh(&mut log, &model, &mut cursor);
        assert_eq!(model.row_data(0).unwrap().text, "1");
        assert_eq!(model.row_data(MAX_LOG_LINES - 1).unwrap().text, "newest");

        for i in 0..=MAX_LOG_LINES {
            log.append(line(i.to_string(), 0), now);
        }
        refresh(&mut log, &model, &mut cursor);
        assert_eq!(model.row_data(0).unwrap().text, "1");
    }

    #[test]
    fn clear_reuses_model_and_discards_queued_lines() {
        let mut log = OperationLog::default();
        let model = VecModel::default();
        let mut cursor = 0;
        let now = Instant::now();

        log.append(line("on screen", 0), now);
        refresh(&mut log, &model, &mut cursor);
        assert!(log.append(line("queued", 0), now));
        assert!(!log.clear());
        assert!(!log.append(line("queued", 0), now));
        refresh(&mut log, &model, &mut cursor);
        assert_eq!(model.row_count(), 1);
        assert_eq!(model.row_data(0).unwrap().text, "queued");
        assert!(log.clear());
        refresh(&mut log, &model, &mut cursor);
        assert_eq!(model.row_count(), 0);
    }
}
