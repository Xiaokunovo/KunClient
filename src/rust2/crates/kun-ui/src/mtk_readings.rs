//! MTK 读数回填：把 CLI 解析出来的 JSON 写进 [`MtkBridge`]。
//!
//! ## 为什么单独一个模块
//!
//! `main.rs` 已经六千多行了，再往里塞解析逻辑会继续恶化。
//! 这里只做一件事：**NDJSON → MtkBridge**，纯数据转换，容易单测。
//!
//! ## 为什么用 `apply_to` 而不是直接拿 window
//!
//! `global()` 是 `slint::api::Component` trait 的方法。kun-ui 的 slint 依赖是
//! `default-features = false`，`slint::api` 不在顶层导出（`use slint::api::Component`
//! 编译不过）。而 `main.rs` 里能用 `global()`，是因为 `include_modules!`
//! 生成的代码自带了 trait 导入。
//!
//! 所以这里**不直接拿 window**：把「写入」这一步交给调用方（main.rs），
//! 本模块只负责「算出该写什么」—— 纯数据转换，没有 slint 依赖，好测。

use crate::MtkPartitionRow;

/// 从 CLI 的 NDJSON 输出里找出指定 `type` 的事件数据。
///
/// CLI 每行一个 JSON，格式：`{"type":"bootctrl","data":{...},"ts":...}`。
/// 输出里可能有多行（其它事件），所以要按 `type` 筛。
fn find_event<'a>(output: &'a str, want_type: &str) -> Option<serde_json::Value> {
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) == Some(want_type) {
            return v.get("data").cloned();
        }
    }
    None
}

/// 字节数 → 人类可读（保留一位小数）。
fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", bytes, UNITS[0])
    } else {
        format!("{:.1} {}", value, UNITS[unit])
    }
}

/// 从 CLI 输出算出的 MTK 读数。
///
/// **只在有对应事件时才有值** —— 没有 `bootctrl` 事件就不要动槽位读数，
/// 否则用户解析 GPT 时会把上次的槽位信息清掉。
#[derive(Debug, Default, Clone)]
pub struct MtkReadings {
    /// 设备读数（`mtk info`：BROM + DA 引导后回填）
    pub soc: Option<String>,
    pub hw_code: Option<String>,
    pub da_version: Option<String>,
    pub protocol: Option<String>,
    pub device_stage: Option<String>,
    /// 存储类型（EMMC / UFS / Unknown）
    pub storage_kind: Option<String>,
    /// 分区表
    pub partitions: Option<Vec<MtkPartitionRow>>,
    /// 分区表解析状态
    pub partition_status: Option<String>,
    /// A/B 槽位数量
    pub slot_count: Option<i32>,
    /// 活跃槽位
    pub active_slot: Option<String>,
    pub slot_a_priority: Option<i32>,
    pub slot_b_priority: Option<i32>,
    pub slot_a_tries: Option<i32>,
    pub slot_b_tries: Option<i32>,
    pub seccfg_version: Option<i32>,
    pub seccfg_algo: Option<String>,
    pub seccfg_lock: Option<String>,
    pub seccfg_critical_lock: Option<String>,
    pub rpmb_status: Option<String>,
}

/// 解析 CLI 输出，算出该写进 MtkBridge 的读数。
pub fn parse_readings(output: &str) -> MtkReadings {
    let mut r = MtkReadings::default();

    // ── 分区表 ──
    if let Some(data) = find_event(output, "gptParse") {
        let storage = data
            .get("storage")
            .and_then(|v| v.as_str())
            .unwrap_or("Unknown")
            .to_string();
        let mut rows = Vec::new();
        if let Some(list) = data.get("partitions").and_then(|v| v.as_array()) {
            for p in list {
                let name = p
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if name.is_empty() {
                    continue;
                }
                let address = p
                    .get("address")
                    .and_then(|v| v.as_u64())
                    .map(|a| format!("0x{a:x}"))
                    .unwrap_or_default();
                let size = p
                    .get("size")
                    .and_then(|v| v.as_u64())
                    .map(human_size)
                    .unwrap_or_default();
                let kind = p
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                rows.push(MtkPartitionRow {
                    name: name.into(),
                    address: address.into(),
                    size: size.into(),
                    kind: kind.into(),
                });
            }
        }
        r.storage_kind = Some(storage.clone());
        r.partition_status = Some(format!("已解析 {} 个分区（{storage}）", rows.len()));
        r.partitions = Some(rows);
    }

    // ── 设备分区表（`mtk partitions`：BROM/DA 读回的真实 GPT）──
    if let Some(data) = find_event(output, "mtkPartitions") {
        let mut rows = Vec::new();
        let mut kind_seen = String::new();
        if let Some(list) = data.get("partitions").and_then(|v| v.as_array()) {
            for p in list {
                let name = p
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if name.is_empty() {
                    continue;
                }
                let address = p
                    .get("address")
                    .and_then(|v| v.as_u64())
                    .map(|a| format!("0x{a:x}"))
                    .unwrap_or_default();
                let size = p
                    .get("size")
                    .and_then(|v| v.as_u64())
                    .map(human_size)
                    .unwrap_or_default();
                let kind = p
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if kind_seen.is_empty() && !kind.is_empty() {
                    kind_seen = kind.clone();
                }
                rows.push(MtkPartitionRow {
                    name: name.into(),
                    address: address.into(),
                    size: size.into(),
                    kind: kind.into(),
                });
            }
        }
        let kind_label = if kind_seen.is_empty() {
            "Unknown".to_string()
        } else {
            kind_seen.to_ascii_uppercase()
        };
        r.storage_kind = Some(kind_label.clone());
        r.partition_status = Some(format!("设备分区表 {} 个分区（{kind_label}）", rows.len()));
        r.partitions = Some(rows);
    }

    // ── 设备信息（`mtk info`：BROM 握手 + DA 引导成功后的读数）──
    if let Some(data) = find_event(output, "mtkInfo") {
        let text = |k: &str| {
            data.get(k)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        r.hw_code = text("hwCode");
        r.soc = text("socId");
        r.da_version = text("daVersion");
        r.protocol = text("protocol");
        if let Some(storage) = text("storage") {
            if !storage.eq_ignore_ascii_case("unknown") {
                r.storage_kind = Some(storage.to_ascii_uppercase());
            }
        }
        let stage = match r.protocol.as_deref() {
            Some(p) => format!("已连接 · {p}"),
            None => "已连接".to_string(),
        };
        r.device_stage = Some(stage);
    }

    // ── A/B 槽位 ──
    if let Some(data) = find_event(output, "bootctrl") {
        r.slot_count = Some(data.get("slotCount").and_then(|v| v.as_i64()).unwrap_or(0) as i32);
        if let Some(a) = data.get("slotA") {
            r.slot_a_priority = Some(a.get("priority").and_then(|v| v.as_i64()).unwrap_or(0) as i32);
            r.slot_a_tries =
                Some(a.get("triesRemaining").and_then(|v| v.as_i64()).unwrap_or(0) as i32);
        }
        if let Some(b) = data.get("slotB") {
            r.slot_b_priority = Some(b.get("priority").and_then(|v| v.as_i64()).unwrap_or(0) as i32);
            r.slot_b_tries =
                Some(b.get("triesRemaining").and_then(|v| v.as_i64()).unwrap_or(0) as i32);
        }
        // 活跃槽位优先用设备自己的标记，没有标记才按优先级判定。
        r.active_slot = Some(
            data.get("activeByMarker")
                .and_then(|v| v.as_str())
                .or_else(|| data.get("activeByPriority").and_then(|v| v.as_str()))
                .unwrap_or("—")
                .to_string(),
        );
    }

    // ── 安全配置 ──
    if let Some(data) = find_event(output, "seccfg") {
        r.seccfg_version = Some(data.get("version").and_then(|v| v.as_i64()).unwrap_or(0) as i32);
        r.seccfg_algo = Some(
            data.get("algo")
                .and_then(|v| v.as_str())
                .unwrap_or("—")
                .to_string(),
        );
        r.seccfg_lock = Some(
            data.get("lockState")
                .and_then(|v| v.as_str())
                .unwrap_or("—")
                .to_string(),
        );
        r.seccfg_critical_lock = Some(
            data.get("criticalLockState")
                .and_then(|v| v.as_str())
                .unwrap_or("—")
                .to_string(),
        );
    }

    // ── RPMB ──
    if let Some(data) = find_event(output, "rpmb") {
        let ok = data.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        r.rpmb_status = Some(if ok {
            "正常".to_string()
        } else {
            data.get("resultText")
                .and_then(|v| v.as_str())
                .unwrap_or("未知")
                .to_string()
        });
    }

    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_event_by_type() {
        let output = concat!(
            r#"{"type":"log","data":{"message":"x"},"ts":1}"#,
            "\n",
            r#"{"type":"bootctrl","data":{"slotCount":2},"ts":2}"#,
            "\n"
        );
        let d = find_event(output, "bootctrl").expect("应能找到");
        assert_eq!(d.get("slotCount").and_then(|v| v.as_u64()), Some(2));
        assert!(find_event(output, "gptParse").is_none());
    }

    #[test]
    fn ignores_malformed_lines() {
        let output = "not json\n\n{\"type\":\"rpmb\",\"data\":{\"ok\":true}}\n";
        assert!(find_event(output, "rpmb").is_some());
    }

    #[test]
    fn human_size_formats() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1024), "1.0 KB");
        assert_eq!(human_size(1024 * 1024), "1.0 MB");
        assert_eq!(human_size(9_600_000_000), "8.9 GB");
    }

    #[test]
    fn parses_mtk_info_readings() {
        let output = concat!(
            r#"{"type":"mtkInfo","data":{"port":"COM3","hwCode":"0x0707","hwSubCode":"0x8A00","hwVersion":"0xCA00","swVersion":"0x0001","socId":"0x1234ABCD","daVersion":"MT6768","connectionAgent":"VCOM","storage":"Ufs","protocol":"XFlash","channel":"COM (usbser)"},"ts":1}"#,
            "\n"
        );
        let r = parse_readings(output);
        assert_eq!(r.soc.as_deref(), Some("0x1234ABCD"));
        assert_eq!(r.hw_code.as_deref(), Some("0x0707"));
        assert_eq!(r.da_version.as_deref(), Some("MT6768"));
        assert_eq!(r.protocol.as_deref(), Some("XFlash"));
        assert_eq!(r.storage_kind.as_deref(), Some("UFS"));
        assert_eq!(r.device_stage.as_deref(), Some("已连接 · XFlash"));
        // 只解析 mtkInfo 时不应动到其它读数
        assert!(r.partitions.is_none());
        assert!(r.active_slot.is_none());
    }
}
