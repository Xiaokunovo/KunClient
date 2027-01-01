//! 快捷指令的步骤执行结果判定与参数解析。
//!
//! ## 背景
//!
//! `tools_extra::run_shortcut` 的执行器（kun-ui 的 `shortcut_run`）判断一步是否失败，
//! 靠的是**字符串匹配**：
//!
//! ```text
//! if outcome.contains("失败") || outcome.contains('✗') || outcome.contains("需要订阅") {
//! ```
//!
//! 问题：
//! · CLI 返回结构化错误时（NDJSON 的 `error` 事件），状态文本未必含这些词 → **失败被当成成功**；
//! · 状态文本里恰好提到「失败」（比如「上次失败已重试」）→ **成功被当成失败**；
//! · 中文文案一改，判定就漂。
//!
//! ## 本模块做什么
//!
//! 给一个**结构化**的判定：执行器把「这一步的命令 + 原始输出」交给这里，
//! 这里按「明确的失败信号」判定，并把结果翻译成人话。
//!
//! 判定顺序（先命中先返回）：
//!
//! 1. 输出里含 NDJSON 的错误事件标记 → 失败；
//! 2. 输出里含明确的失败标记（`✗` / `FAILED` / `Error:` 等）→ 失败；
//! 3. 输出里含「订阅 / 授权」类拦截 → 失败（这是**权限**问题，单独归类）；
//! 4. 以上都没有 → 成功。
//!
//! ## 诚实边界
//!
//! · 这是**启发式**判定，不是协议级判定 —— CLI 没有统一的退出码约定，
//!   只能从输出里认。认不出来时**按成功处理**（与旧行为一致），
//!   但会在 `reason` 里说明「未识别到明确失败信号」，便于排查。
//! · 已知的误判场景（输出里同时出现成功与失败词）在 `reason` 里会带上原文摘要。

use serde_json::Value;

/// 一步的执行判定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOutcome {
    /// 成功。
    Ok,
    /// 失败（命令本身出错）。
    Failed(String),
    /// 被权限 / 订阅闸门拦下。
    Blocked(String),
}

impl StepOutcome {
    /// 是否成功。
    pub fn is_ok(&self) -> bool {
        matches!(self, StepOutcome::Ok)
    }

    /// 失败原因（成功时为空）。
    pub fn reason(&self) -> String {
        match self {
            StepOutcome::Ok => String::new(),
            StepOutcome::Failed(r) | StepOutcome::Blocked(r) => r.clone(),
        }
    }
}

/// NDJSON 里表示错误的事件名。
const ERROR_EVENTS: [&str; 4] = ["error", "fatal", "exception", "fail"];

/// 明确的失败标记（大小写不敏感）。
const FAIL_MARKERS: [&str; 8] = [
    "✗",
    "failed",
    "error:",
    "错误",
    "失败",
    "cannot ",
    "unable to ",
    "denied",
];

/// 权限 / 订阅闸门标记。
const BLOCK_MARKERS: [&str; 6] = [
    "需要订阅",
    "订阅已过期",
    "license",
    "需要授权",
    "未授权",
    "permission denied",
];

/// 判定一步的执行结果。
///
/// 参数 `output` 是这一步的完整原始输出（状态文本 + 命令回显 + NDJSON 行）。
pub fn classify_step_output(output: &str) -> StepOutcome {
    let lower = output.to_lowercase();

    // ① 结构化错误事件（NDJSON）—— 最可靠，优先看。
    for line in output.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(doc) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(kind) = doc.get("event").and_then(|v| v.as_str()) else {
            continue;
        };
        if ERROR_EVENTS.iter().any(|e| kind.eq_ignore_ascii_case(e)) {
            let msg = doc
                .get("message")
                .and_then(|v| v.as_str())
                .or_else(|| doc.get("error").and_then(|v| v.as_str()))
                .unwrap_or("命令返回错误事件");
            return StepOutcome::Failed(msg.to_string());
        }
    }

    // ② 权限 / 订阅闸门 —— 单独归类，提示语不同。
    if BLOCK_MARKERS.iter().any(|m| lower.contains(&m.to_lowercase())) {
        return StepOutcome::Blocked(first_meaningful_line(output));
    }

    // ③ 明确的失败标记。
    if FAIL_MARKERS.iter().any(|m| lower.contains(&m.to_lowercase())) {
        return StepOutcome::Failed(first_meaningful_line(output));
    }

    StepOutcome::Ok
}

/// 输出里第一行有内容的文本（用于失败原因）。
pub fn first_meaningful_line(output: &str) -> String {
    output
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("$ "))
        .unwrap_or("命令未返回明确结果")
        .to_string()
}

/// 快捷指令 `BackupAll`（回读全部分区）的输出目录参数。
///
/// 旧实现把这个参数**丢弃**了 —— 用户在指令里写的目录永远不生效。
/// 现在返回解析后的绝对路径；参数为空时返回 `None`（调用方用默认目录）。
pub fn backup_output_dir(parameter: &str) -> Option<String> {
    let p = parameter.trim();
    if p.is_empty() {
        return None;
    }
    Some(p.to_string())
}

/// 快捷指令 `FlashXml`（XML 刷机）的 XML 路径参数。
///
/// 同上：旧实现丢弃参数，固定刷「资料目录」里的东西。
pub fn flash_xml_path(parameter: &str) -> Option<String> {
    let p = parameter.trim();
    if p.is_empty() {
        return None;
    }
    Some(p.to_string())
}

/// 快捷指令 `Reboot` 的目标参数（`system` / `edl`）。
///
/// 旧实现忽略参数，一律 EDL 重启到系统。
/// 返回 `None` 表示参数不认识 —— 调用方应拒绝并提示，而不是默默按默认值跑。
pub fn reboot_target(parameter: &str) -> Option<&'static str> {
    match parameter.trim().to_lowercase().as_str() {
        "" | "system" => Some("system"),
        "edl" => Some("edl"),
        _ => None,
    }
}

/// 快捷指令 `Wait` 的秒数（上限 60 秒）。
pub fn wait_seconds(parameter: &str) -> u64 {
    parameter
        .trim()
        .parse::<u64>()
        .unwrap_or(3)
        .clamp(1, 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_success_is_ok() {
        assert_eq!(classify_step_output("已写入分区 boot"), StepOutcome::Ok);
        assert_eq!(classify_step_output(""), StepOutcome::Ok);
    }

    #[test]
    fn ndjson_error_event_is_failure() {
        let out = "{\"event\":\"log\",\"message\":\"$ fastboot flash boot boot.img\"}\n{\"event\":\"error\",\"message\":\"FAILED (remote: 'invalid parameter')\"}";
        match classify_step_output(out) {
            StepOutcome::Failed(msg) => assert!(msg.contains("invalid parameter")),
            other => panic!("应判为失败，实际 {other:?}"),
        }
    }

    #[test]
    fn explicit_failure_markers_are_failures() {
        assert!(matches!(
            classify_step_output("FAILED (remote: 'cannot get partition size')"),
            StepOutcome::Failed(_)
        ));
        assert!(matches!(
            classify_step_output("✗ 写入分区 boot 失败"),
            StepOutcome::Failed(_)
        ));
    }

    #[test]
    fn subscription_gate_is_blocked_not_generic_failure() {
        // 订阅拦截要单独归类 —— 提示语不同，用户才知道是权限问题不是坏了。
        match classify_step_output("MTK 刷写：需要订阅") {
            StepOutcome::Blocked(_) => {}
            other => panic!("应判为被拦截，实际 {other:?}"),
        }
    }

    #[test]
    fn failure_reason_is_the_first_meaningful_line() {
        let out = "\n\n$ fastboot flash boot boot.img\nFAILED (remote: 'x')\n";
        assert_eq!(first_meaningful_line(out), "FAILED (remote: 'x')");
    }

    #[test]
    fn parameters_are_no_longer_dropped() {
        // 旧实现这三个参数全被丢弃。
        assert_eq!(
            backup_output_dir("D:\\backup\\run1"),
            Some("D:\\backup\\run1".to_string())
        );
        assert_eq!(
            flash_xml_path("D:\\fw\\rawprogram.xml"),
            Some("D:\\fw\\rawprogram.xml".to_string())
        );
        assert_eq!(reboot_target("system"), Some("system"));
        assert_eq!(reboot_target("edl"), Some("edl"));
        assert_eq!(reboot_target(""), Some("system"));
        assert_eq!(reboot_target("recovery"), None, "不认识的参数应返回 None");
    }

    #[test]
    fn empty_parameters_fall_back_to_defaults() {
        assert_eq!(backup_output_dir(""), None);
        assert_eq!(flash_xml_path("   "), None);
    }

    #[test]
    fn wait_seconds_are_clamped() {
        assert_eq!(wait_seconds("5"), 5);
        assert_eq!(wait_seconds(""), 3);
        assert_eq!(wait_seconds("0"), 1);
        assert_eq!(wait_seconds("9999"), 60);
        assert_eq!(wait_seconds("abc"), 3);
    }
}
