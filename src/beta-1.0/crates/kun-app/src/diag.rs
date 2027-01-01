//! 诊断与历史 —— 移植自 `kc/diag/{FlashHistory,FlashStats,SessionLog}.h/cpp`。
//!
//! · FlashHistory：JSONL 追加落盘，最新在前，硬上限 500 条；CSV 由纯函数导出；
//! · FlashStats：年度/成功失败/操作分类/连续成功/夜间周末/设备指纹聚合；
//! · SessionLog：按行的会话日志，纯文件追加，坏行不影响其它行。

use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::{json, Value};

pub const MAX_RECORDS: usize = 500;

#[derive(Debug, Clone, PartialEq)]
pub struct FlashRecord {
    pub time_ms: i64,
    pub operation: String,
    pub device: String,
    pub package: String,
    pub partitions: String,
    pub success: bool,
    pub message: String,
    pub duration_ms: i64,
}

impl Default for FlashRecord {
    fn default() -> Self {
        Self {
            time_ms: 0,
            operation: String::new(),
            device: String::new(),
            package: String::new(),
            partitions: String::new(),
            success: false,
            message: String::new(),
            duration_ms: 0,
        }
    }
}

fn str_field(v: &Value, key: &str) -> String {
    crate::json_util::str_field(v, key)
}

pub fn format_record_line(r: &FlashRecord) -> String {
    serde_json::to_string(&json!({
        "time": r.time_ms,
        "operation": r.operation,
        "device": r.device,
        "package": r.package,
        "partitions": r.partitions,
        "success": r.success,
        "message": r.message,
        "durationMs": r.duration_ms,
    }))
    .unwrap_or_default()
}

pub fn parse_record_line(line: &str) -> Option<FlashRecord> {
    let v: Value = serde_json::from_str(line).ok()?;
    if !v.is_object() {
        return None;
    }
    Some(FlashRecord {
        time_ms: v.get("time").and_then(Value::as_i64).unwrap_or(0),
        operation: str_field(&v, "operation"),
        device: str_field(&v, "device"),
        package: str_field(&v, "package"),
        partitions: str_field(&v, "partitions"),
        success: v.get("success").and_then(Value::as_bool).unwrap_or(false),
        message: str_field(&v, "message"),
        duration_ms: v.get("durationMs").and_then(Value::as_i64).unwrap_or(0),
    })
}

fn csv_cell(s: &str) -> String {
    if s.contains(',') || s.contains('"') || s.contains('\n') || s.contains('\r') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn format_csv_time(time_ms: i64) -> String {
    if time_ms <= 0 {
        return String::new();
    }
    let secs = time_ms / 1000;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (year, month, day) = civil_from_days(days);
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", year, month, day, rem / 3600, (rem % 3600) / 60, rem % 60)
}

/// Howard Hinnant 的 civil_from_days（UTC）。
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

pub fn records_to_csv(records: &[FlashRecord]) -> String {
    let mut out = String::from("时间,操作,设备,来源包,分区,结果,消息,耗时(ms)\n");
    for r in records {
        out.push_str(&[
            format_csv_time(r.time_ms),
            r.operation.clone(),
            r.device.clone(),
            r.package.clone(),
            r.partitions.clone(),
            if r.success { "成功".to_string() } else { "失败".to_string() },
            r.message.clone(),
            r.duration_ms.to_string(),
        ]
        .iter()
        .map(|s| csv_cell(s))
        .collect::<Vec<_>>()
        .join(","));
        out.push('\n');
    }
    out
}

struct HistoryState {
    records: Vec<FlashRecord>, // 最新在前
    loaded: bool,
}

pub struct FlashHistory {
    inner: Mutex<HistoryState>,
    dir: Option<PathBuf>,
}

impl Default for FlashHistory {
    fn default() -> Self {
        Self::new()
    }
}

impl FlashHistory {
    pub fn new() -> Self {
        Self { inner: Mutex::new(HistoryState { records: Vec::new(), loaded: false }), dir: None }
    }

    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        Self { dir: Some(dir.into()), ..Self::new() }
    }

    pub fn file_path(&self) -> PathBuf {
        match &self.dir {
            Some(d) => d.join("flash-history.jsonl"),
            None => crate::config::paths::combine("flash-history.jsonl"),
        }
    }

    fn ensure_loaded(&self, state: &mut HistoryState) {
        if state.loaded {
            return;
        }
        state.loaded = true;
        let Ok(text) = std::fs::read_to_string(self.file_path()) else { return };
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if let Some(r) = parse_record_line(line) {
                state.records.push(r);
            }
        }
        state.records.sort_by(|a, b| b.time_ms.cmp(&a.time_ms));
    }

    pub fn records(&self) -> Vec<FlashRecord> {
        let mut state = self.inner.lock().unwrap();
        self.ensure_loaded(&mut state);
        state.records.clone()
    }

    pub fn append(&self, record: FlashRecord) -> bool {
        let mut state = self.inner.lock().unwrap();
        self.ensure_loaded(&mut state);
        state.records.insert(0, record);
        if state.records.len() > MAX_RECORDS {
            state.records.truncate(MAX_RECORDS);
        }
        self.rewrite_all(&state)
    }

    fn rewrite_all(&self, state: &HistoryState) -> bool {
        let path = self.file_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut text = String::new();
        for r in &state.records {
            text.push_str(&format_record_line(r));
            text.push('\n');
        }
        let tmp = path.with_extension("jsonl.tmp");
        if std::fs::write(&tmp, text.as_bytes()).is_err() {
            return false;
        }
        std::fs::rename(&tmp, &path).is_ok()
    }

    pub fn clear(&self) {
        let mut state = self.inner.lock().unwrap();
        state.records.clear();
        state.loaded = true;
        let _ = std::fs::remove_file(self.file_path());
    }
}

// ───────────────────── FlashStats ─────────────────────

#[derive(Debug, Clone, Default)]
pub struct FlashStats {
    pub year: i64,
    pub total: i64,
    pub success_count: i64,
    pub failed_count: i64,
    pub write_ops: i64,
    pub erase_ops: i64,
    pub read_ops: i64,
    pub xml_ops: i64,
    pub backup_ops: i64,
    pub factory_reset_ops: i64,
    pub baseband_backup_ops: i64,
    pub best_streak: i64,
    pub tail_streak: i64,
    pub night_ops: i64,
    pub weekend_ops: i64,
    pub distinct_devices: i64,
    pub total_duration_ms: i64,
    pub top_operation: String,
    pub top_operation_count: i64,
    pub busiest_day: String,
    pub busiest_day_count: i64,
}

impl FlashStats {
    pub fn success_rate(&self) -> f64 {
        if self.total > 0 { self.success_count as f64 * 100.0 / self.total as f64 } else { 0.0 }
    }
}

pub fn is_write_operation(op: &str) -> bool {
    matches!(op, "写入" | "XML 刷机" | "GPT 写入" | "整盘擦除")
}

/// "COM7 · 小米 23127PN0CC · 0x1234abcd" → "小米 23127PN0CC · 0x1234abcd"（串口号会漂）。
pub fn device_fingerprint(device: &str) -> String {
    let parts: Vec<&str> = device.split('·').map(str::trim).filter(|s| !s.is_empty()).collect();
    if parts.len() >= 2 {
        parts[1..].join(" · ")
    } else {
        device.to_string()
    }
}

fn year_of(time_ms: i64) -> i64 {
    if time_ms <= 0 {
        return 0;
    }
    civil_from_days(time_ms / 1000 / 86400).0
}

pub fn analyze_flash_history(records: &[FlashRecord], year: i64) -> FlashStats {
    let mut selected: Vec<&FlashRecord> = records
        .iter()
        .filter(|r| year == 0 || year_of(r.time_ms) == year)
        .collect();
    selected.sort_by_key(|r| r.time_ms);

    let mut stats = FlashStats { year, ..Default::default() };
    let mut streak = 0i64;
    let mut op_counts = std::collections::HashMap::new();
    let mut day_counts = std::collections::HashMap::new();
    let mut devices = std::collections::HashSet::new();

    for r in &selected {
        stats.total += 1;
        if r.success {
            stats.success_count += 1;
            streak += 1;
            stats.best_streak = stats.best_streak.max(streak);
        } else {
            stats.failed_count += 1;
            streak = 0;
        }
        if is_write_operation(&r.operation) {
            stats.write_ops += 1;
        }
        match r.operation.as_str() {
            "擦除" => stats.erase_ops += 1,
            "读取" | "GPT 导出" => stats.read_ops += 1,
            "XML 刷机" => stats.xml_ops += 1,
            "基带备份" => {
                stats.backup_ops += 1;
                stats.baseband_backup_ops += 1;
            }
            "恢复出厂" => stats.factory_reset_ops += 1,
            _ => {}
        }
        // 「基带备份」已在上面 match 里计入 backup_ops，这里不能再加一次（会翻倍）。
        if r.operation != "基带备份"
            && (r.operation.starts_with("备份") || r.operation.starts_with("基带备份"))
        {
            stats.backup_ops += 1;
        }
        if r.time_ms > 0 {
            let secs = (r.time_ms / 1000).rem_euclid(86400);
            if secs < 6 * 3600 {
                stats.night_ops += 1;
            }
            let days = r.time_ms / 1000 / 86400;
            // 1970-01-01 是周四；days % 7 == 4 为周一 → 周六/周日 = 4,5 (相对 Thursday=0)
            let weekday = (days + 3).rem_euclid(7);
            if weekday == 5 || weekday == 6 {
                stats.weekend_ops += 1;
            }
            let (y, m, d) = civil_from_days(days);
            let key = format!("{:04}-{:02}-{:02}", y, m, d);
            *day_counts.entry(key).or_insert(0i64) += 1;
        }
        stats.total_duration_ms += r.duration_ms;
        *op_counts.entry(r.operation.clone()).or_insert(0i64) += 1;
        devices.insert(device_fingerprint(&r.device));
    }
    stats.tail_streak = streak;
    stats.distinct_devices = devices.len() as i64;
    if let Some((op, n)) = op_counts.into_iter().max_by_key(|(_, n)| *n) {
        stats.top_operation = op;
        stats.top_operation_count = n;
    }
    if let Some((day, n)) = day_counts.into_iter().max_by_key(|(_, n)| *n) {
        stats.busiest_day = day;
        stats.busiest_day_count = n;
    }
    stats
}

// ───────────────────── SessionLog ─────────────────────

pub struct SessionLog {
    dir: Option<PathBuf>,
}

impl Default for SessionLog {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionLog {
    pub fn new() -> Self {
        Self { dir: None }
    }
    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        Self { dir: Some(dir.into()) }
    }
    pub fn file_path(&self) -> PathBuf {
        match &self.dir {
            Some(d) => d.join("session.log"),
            None => crate::config::paths::combine("session.log"),
        }
    }
    pub fn append(&self, line: &str) -> std::io::Result<()> {
        let path = self.file_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
        writeln!(file, "{}", line.replace(['\r', '\n'], " "))
    }
    pub fn read(&self) -> Vec<String> {
        std::fs::read_to_string(self.file_path())
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
    pub fn clear(&self) {
        let _ = std::fs::remove_file(self.file_path());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(op: &str, ok: bool, day_offset: i64, device: &str) -> FlashRecord {
        FlashRecord {
            time_ms: day_offset * 86400_000 + 2 * 3600_000,
            operation: op.into(),
            device: device.into(),
            success: ok,
            duration_ms: 1000,
            ..Default::default()
        }
    }

    #[test]
    fn jsonl_roundtrip_and_csv_quoting() {
        let r = FlashRecord {
            time_ms: 1_760_000_000_000,
            operation: "写入".into(),
            device: "COM7 · 小米 23127PN0CC".into(),
            package: "a,b.xml".into(),
            partitions: String::new(),
            success: true,
            message: "含\"引号\"\n换行".into(),
            duration_ms: 1234,
        };
        let line = format_record_line(&r);
        assert_eq!(parse_record_line(&line).unwrap(), r);
        assert_eq!(parse_record_line("bad json"), None);
        let csv = records_to_csv(&[r]);
        assert!(csv.contains("\"a,b.xml\""));
        assert!(csv.contains("\"含\"\"引号\"\"\n换行\""));
        assert!(csv.starts_with("时间,操作,设备"));
    }

    #[test]
    fn history_append_cap_and_clear() {
        let dir = tempfile::tempdir().unwrap();
        let h = FlashHistory::with_dir(dir.path());
        for i in 0..(MAX_RECORDS + 5) {
            assert!(h.append(rec("写入", true, i as i64, "COM1")));
        }
        let records = h.records();
        assert_eq!(records.len(), MAX_RECORDS);
        assert!(h.file_path().exists());
        h.clear();
        assert!(h.records().is_empty());
    }

    #[test]
    fn stats_counts_and_streaks() {
        let records = vec![
            rec("写入", true, 0, "COM1 · 小米 123 · 0x1"),
            rec("XML 刷机", true, 1, "COM2 · 小米 123 · 0x1"),
            rec("擦除", false, 2, "COM3 · OPPO 456 · 0x2"),
        ];
        let s = analyze_flash_history(&records, 0);
        assert_eq!(s.total, 3);
        assert_eq!(s.success_count, 2);
        assert_eq!(s.failed_count, 1);
        assert_eq!(s.best_streak, 2);
        assert_eq!(s.tail_streak, 0);
        assert_eq!(s.write_ops, 2);
        assert_eq!(s.distinct_devices, 2);
        assert_eq!(device_fingerprint("COM7 · 小米 23127PN0CC · 0x1"), "小米 23127PN0CC · 0x1");
        assert!(is_write_operation("GPT 写入"));
        assert!(!is_write_operation("读取"));
    }

    #[test]
    fn session_log_append_read() {
        let dir = tempfile::tempdir().unwrap();
        let log = SessionLog::with_dir(dir.path());
        log.append("first\nsecond").unwrap();
        log.append("third").unwrap();
        assert_eq!(log.read(), vec!["first second", "third"]);
        log.clear();
        assert!(log.read().is_empty());
    }
}
