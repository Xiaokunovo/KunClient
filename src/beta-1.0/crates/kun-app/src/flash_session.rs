//! 刷机全链路编排：备份 → 刷写 → 校验。
//!
//! ## 背景
//!
//! 三段能力各自都已实现，但**从来没有被串成一条链**：
//!
//! | 段 | 已有实现 | 状态 |
//! |---|---|---|
//! | 备份 | `diag_extra::build_backup_plan`（关键分区清单 / 默认不设大小上限 / GPT 目标 / manifest） | 纯逻辑完整，**零调用方** |
//! | 刷写 | CLI `edl flash`（发现→计划→写入→patch/fixgpt→setbootable） | 已接 UI，**不触发备份/校验** |
//! | 校验 | CLI `edl sample`（抽样回读比对） | 已实现，**UI 从不调用** |
//!
//! 结果是「刷完坏了就完了」—— 没有前置备份，用户不敢刷；没有后置校验，
//! 刷完也不知道成没成。
//!
//! 另外 `config.rs` 里的 `pre_flash_backup` 设置默认 `true`，但**没有任何读取方** ——
//! 一个开关摆在那里不生效。
//!
//! ## 本模块做什么
//!
//! 定义编排的**决策逻辑**（纯函数，可离线测）：
//!   · 该备份哪些分区、为什么跳过某些分区；
//!   · 备份失败时该不该继续刷（策略：**关键分区备份失败 → 中止**，非关键 → 继续并记录）；
//!   · 刷完该校验哪些分区、抽样比例；
//!   · 校验不通过时给用户什么结论。
//!
//! 实际执行由调用方（UI / CLI）按本模块给出的计划驱动 —— 这里**不自己开串口**，
//! 避免与 `edl_job` 的会话管理打架。
//!
//! ## 诚实边界
//!
//! · 备份只覆盖**关键分区**（boot / dtbo / vbmeta …）+ GPT 头，不含 userdata / system；
//! · 校验是**抽样**（默认每分区读首/中/尾若干扇区），不是全量比对；
//! · 校验不通过**不等于**刷坏了 —— 也可能是机型本来就这样（有些分区刷了也不变）。

use std::path::PathBuf;

use serde_json::Value;

use crate::diag_extra::{build_backup_plan, BackupPlan, BackupTarget, DEFAULT_SIZE_CAP_BYTES};

/// 一次全链路刷机的计划。
#[derive(Debug, Clone, Default)]
pub struct FlashSessionPlan {
    /// 要备份的分区（`is_gpt` 为 true 表示 GPT 头本身）。
    pub backup_targets: Vec<BackupTarget>,
    /// 因超过大小上限等原因被跳过的分区及原因。
    pub backup_skipped: Vec<String>,
    /// 备份输出目录。
    pub backup_dir: PathBuf,
    /// 刷写后要抽检的分区。
    pub verify_targets: Vec<String>,
    /// 抽检每个分区读多少个扇区。
    pub verify_sectors: u32,
    /// 抽检失败（读不出来）是否算整体失败。
    pub verify_strict: bool,
}

/// 构造刷机计划。
///
/// 参数：
/// · `partitions` —— 设备当前分区表（名字 + 字节大小）；
/// · `size_cap` —— 可选单分区备份上限（字节），0 = 不设上限；
/// · `include_gpt` —— 是否备份 GPT 头（强烈建议 true）；
/// · `backup_dir` —— 备份输出目录；
/// · `verify_targets` —— 刷完要抽检的分区；空 = 用备份的关键分区里前几个；
/// · `verify_sectors` —— 每个分区抽检多少扇区。
pub fn build_flash_session_plan(
    partitions: &[(String, i64)],
    size_cap: i64,
    include_gpt: bool,
    backup_dir: PathBuf,
    verify_targets: &[String],
    verify_sectors: u32,
) -> FlashSessionPlan {
    let plan: BackupPlan = build_backup_plan(partitions, size_cap, include_gpt);

    // 抽检分区：优先用调用方指定的；没指定就用备份过的关键分区（取前 4 个，
    // 太多会让校验很慢，且 boot/dtbo 这几个最值得验）。
    let verify: Vec<String> = if verify_targets.is_empty() {
        plan.targets
            .iter()
            .filter(|t| !t.is_gpt)
            .take(4)
            .map(|t| t.name.clone())
            .collect()
    } else {
        verify_targets.to_vec()
    };

    FlashSessionPlan {
        backup_targets: plan.targets,
        backup_skipped: plan.skipped,
        backup_dir,
        verify_targets: verify,
        verify_sectors: verify_sectors.clamp(1, 1024),
        verify_strict: false,
    }
}

/// 备份阶段的结果。
#[derive(Debug, Clone, Default)]
pub struct BackupStageResult {
    /// 成功备份的分区。
    pub backed_up: Vec<String>,
    /// 备份失败的分区与原因。
    pub failed: Vec<(String, String)>,
    /// 备份目录（为空表示没建目录）。
    pub dir: PathBuf,
}

impl BackupStageResult {
    /// **本次要写入**的关键分区是否都备份成功。
    ///
    /// 🔴 判据不是「在不在关键分区清单里」，而是「**这次本来就要刷它**」。
    ///   · `boot` / `dtbo` / `vbmeta` 这类本次要写的 → 备份失败就必须中止
    ///     （写了就回不去，没有退路）；
    ///   · `modem` / `efs` / `persist` 这类本次不碰的 → 备份失败只记录，
    ///     不该拦住刷机（拦住反而让用户什么都做不了）。
    ///
    /// 所以这里需要「本次要写入的分区」作为输入，不能只看失败清单。
    pub fn blocking_failures(&self, flashing_partitions: &[String]) -> Vec<String> {
        self.failed
            .iter()
            .map(|(n, _)| n.clone())
            .filter(|name| flashing_partitions.iter().any(|p| p == name))
            .collect()
    }

    /// 失败的分区里有没有关键分区（按关键清单判断，与 `blocking_failures` 互补）。
    pub fn has_critical_failure(&self) -> bool {
        let critical = crate::diag_extra::default_key_partitions();
        self.failed
            .iter()
            .any(|(name, _)| critical.iter().any(|k| *k == name))
    }

    /// 给用户看的一句话结论。
    pub fn summary(&self) -> String {
        if self.backed_up.is_empty() && self.failed.is_empty() {
            return "未执行备份".to_string();
        }
        let mut s = format!("已备份 {} 个分区", self.backed_up.len());
        if !self.failed.is_empty() {
            s.push_str(&format!("，{} 个失败", self.failed.len()));
        }
        s
    }
}

/// 刷写阶段的判定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlashDecision {
    /// 继续刷写。
    Proceed,
    /// 中止刷写（原因给用户看）。
    Abort(String),
}

/// 决定备份之后要不要继续刷。
///
/// 参数 `flashing_partitions` = 本次实际要写入的分区名。
///
/// 策略：
/// · **本次要写的分区**备份失败 → **中止**（写了就回不去，等于赌）；
/// · 本次不碰的分区（`modem` / `efs` …）备份失败 → 继续，但在结论里明确列出；
/// · 一个都没备上（且计划里本来就有东西要备）→ 中止。
pub fn decide_after_backup(
    plan: &FlashSessionPlan,
    result: &BackupStageResult,
    flashing_partitions: &[String],
) -> FlashDecision {
    // 只有 GPT 目标、没有真正的分区要备 → 本次不需要备份，不拦。
    // （设备没有分区表时 build_backup_plan 仍会加 GPT 头，那不是「必须备的分区」。）
    let critical_targets = plan
        .backup_targets
        .iter()
        .filter(|t| !t.is_gpt)
        .count();
    if critical_targets == 0 {
        return FlashDecision::Proceed;
    }
    let mut blocking = result.blocking_failures(flashing_partitions);
    // 因超过大小上限被跳过的分区（如 modem）同样是「本次要写却没备份」—— 必须阻断，
    // 不能因为其它分区备份成功就放行。backup_skipped 形如「modem：超过 256 MiB 上限」。
    for entry in &plan.backup_skipped {
        let name = entry
            .split(['：', ':'])
            .next()
            .unwrap_or(entry.as_str())
            .trim();
        if !name.is_empty()
            && flashing_partitions.iter().any(|p| p == name)
            && !blocking.iter().any(|b| b == name)
        {
            blocking.push(name.to_string());
        }
    }
    if !blocking.is_empty() {
        return FlashDecision::Abort(format!(
            "本次要写入的分区备份失败或无法备份（{}），已中止刷机 —— 没有备份就没有退路",
            blocking.join("、")
        ));
    }
    if result.backed_up.is_empty() {
        return FlashDecision::Abort("备份一个分区都没成功，已中止刷机".to_string());
    }
    FlashDecision::Proceed
}

/// 校验阶段的结果。
#[derive(Debug, Clone, Default)]
pub struct VerifyStageResult {
    /// 通过的分区。
    pub passed: Vec<String>,
    /// 不通过的分区与原因。
    pub mismatched: Vec<(String, String)>,
    /// 读不出来（无法判定）的分区与原因。
    pub unreadable: Vec<(String, String)>,
}

impl VerifyStageResult {
    /// 是否所有该验的都验过了。
    pub fn all_checked(&self) -> bool {
        self.unreadable.is_empty()
    }

    /// 是否有内容不一致的分区。
    pub fn has_mismatch(&self) -> bool {
        !self.mismatched.is_empty()
    }

    /// 给用户看的一句话结论。
    ///
    /// 🔴 措辞要诚实：「读不出来」不等于「刷坏了」，「不一致」也不一定等于
    /// 「刷坏了」（有些分区刷了内容本来就不变）。
    pub fn summary(&self) -> String {
        if self.passed.is_empty() && self.mismatched.is_empty() && self.unreadable.is_empty() {
            return "未执行校验".to_string();
        }
        let mut s = format!("校验通过 {} 个分区", self.passed.len());
        if !self.mismatched.is_empty() {
            s.push_str(&format!("，{} 个内容不一致", self.mismatched.len()));
        }
        if !self.unreadable.is_empty() {
            s.push_str(&format!("，{} 个读不出来", self.unreadable.len()));
        }
        s
    }

    /// 最终结论文案。
    pub fn verdict(&self) -> String {
        if self.has_mismatch() {
            let names: Vec<String> = self.mismatched.iter().map(|(n, _)| n.clone()).collect();
            format!(
                "校验发现内容不一致：{}。这不一定代表刷坏了（部分分区刷写后本就不变），但建议用备份恢复后再试。",
                names.join("、")
            )
        } else if !self.all_checked() {
            let names: Vec<String> = self.unreadable.iter().map(|(n, _)| n.clone()).collect();
            format!(
                "校验未能覆盖全部分区（{} 读不出来）—— 无法据此判断刷写结果，建议手动确认。",
                names.join("、")
            )
        } else {
            "校验全部通过".to_string()
        }
    }
}

/// 把校验结果整理成给 UI 展示的 JSON。
pub fn verify_result_json(result: &VerifyStageResult) -> Value {
    serde_json::json!({
        "passed": result.passed,
        "mismatched": result.mismatched.iter().map(|(n, r)| serde_json::json!({ "name": n, "reason": r })).collect::<Vec<_>>(),
        "unreadable": result.unreadable.iter().map(|(n, r)| serde_json::json!({ "name": n, "reason": r })).collect::<Vec<_>>(),
        "summary": result.summary(),
        "verdict": result.verdict(),
        "allChecked": result.all_checked(),
        "hasMismatch": result.has_mismatch(),
    })
}

/// 备份计划的可读摘要（给 UI 直接显示「要备什么」）。
pub fn backup_plan_summary(plan: &FlashSessionPlan) -> String {
    let names: Vec<String> = plan
        .backup_targets
        .iter()
        .map(|t| {
            if t.is_gpt {
                "GPT 头".to_string()
            } else {
                t.name.clone()
            }
        })
        .collect();
    let mut s = format!("将备份 {} 项：{}", names.len(), names.join("、"));
    if !plan.backup_skipped.is_empty() {
        s.push_str(&format!("（跳过 {}）", plan.backup_skipped.len()));
    }
    s
}

/// 计划里的总备份字节数。
pub fn plan_total_bytes(plan: &FlashSessionPlan) -> i64 {
    plan.backup_targets.iter().map(|t| t.size_bytes).sum()
}

/// 默认的备份目录（状态目录下的 backups）。
pub fn default_backup_root() -> PathBuf {
    crate::config::paths::root().join("backups")
}

/// 抽检扇区数的默认值（每区 3 个扇区：首/中/尾各一个的量级）。
pub const DEFAULT_VERIFY_SECTORS: u32 = 3;

/// 单分区备份上限的默认值（0 = 不设上限）。
pub fn default_size_cap() -> i64 {
    DEFAULT_SIZE_CAP_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts() -> Vec<(String, i64)> {
        vec![
            ("boot".to_string(), 64 * 1024 * 1024),
            ("dtbo".to_string(), 8 * 1024 * 1024),
            ("vbmeta".to_string(), 64 * 1024),
            ("system".to_string(), 4 * 1024 * 1024 * 1024), // 超上限
            ("userdata".to_string(), 128 * 1024 * 1024 * 1024),
        ]
    }

    #[test]
    fn plan_backs_up_critical_partitions_only() {
        let plan = build_flash_session_plan(
            &parts(),
            0,
            true,
            PathBuf::from("/tmp/bk"),
            &[],
            3,
        );
        let names: Vec<&str> = plan
            .backup_targets
            .iter()
            .filter(|t| !t.is_gpt)
            .map(|t| t.name.as_str())
            .collect();
        assert!(names.contains(&"boot"));
        assert!(names.contains(&"dtbo"));
        assert!(names.contains(&"vbmeta"));
        // system 不在关键分区清单里（太大，备份不现实）→ 根本不进计划。
        assert!(!names.contains(&"system"));
        assert!(!names.contains(&"userdata"));
    }

    #[test]
    fn large_critical_partition_is_included_by_default() {
        // modem 512 MiB > 旧默认 256 MiB：现在默认不应再被跳过。
        let big = vec![
            ("boot".to_string(), 64 * 1024 * 1024),
            ("modem".to_string(), 512 * 1024 * 1024),
        ];
        let plan = build_flash_session_plan(&big, 0, true, PathBuf::from("/tmp/bk"), &[], 3);
        assert!(plan.backup_skipped.is_empty());
        assert!(plan.backup_targets.iter().any(|t| t.name == "modem"));
        // 显式传入正数阈值仍可限制（兼容旧调用）。
        let capped = build_flash_session_plan(
            &big,
            256 * 1024 * 1024,
            true,
            PathBuf::from("/tmp/bk"),
            &[],
            3,
        );
        assert!(capped.backup_skipped.iter().any(|s| s.contains("modem")));
        assert!(!capped.backup_targets.iter().any(|t| t.name == "modem"));
    }

    #[test]
    fn plan_includes_gpt_header_when_requested() {
        let plan = build_flash_session_plan(&parts(), 0, true, PathBuf::from("/tmp/bk"), &[], 3);
        assert!(plan.backup_targets.iter().any(|t| t.is_gpt));
        let no_gpt = build_flash_session_plan(&parts(), 0, false, PathBuf::from("/tmp/bk"), &[], 3);
        assert!(!no_gpt.backup_targets.iter().any(|t| t.is_gpt));
    }

    #[test]
    fn verify_targets_default_to_first_key_partitions() {
        let plan = build_flash_session_plan(&parts(), 0, true, PathBuf::from("/tmp/bk"), &[], 3);
        assert_eq!(plan.verify_targets, vec!["boot", "dtbo", "vbmeta"]);
        assert_eq!(plan.verify_sectors, 3);
    }

    #[test]
    fn explicit_verify_targets_win() {
        let plan = build_flash_session_plan(
            &parts(),
            0,
            true,
            PathBuf::from("/tmp/bk"),
            &["system".to_string()],
            8,
        );
        assert_eq!(plan.verify_targets, vec!["system"]);
        assert_eq!(plan.verify_sectors, 8);
    }

    #[test]
    fn critical_backup_failure_aborts_flash() {
        let plan = build_flash_session_plan(&parts(), 0, true, PathBuf::from("/tmp/bk"), &[], 3);
        let result = BackupStageResult {
            backed_up: vec!["dtbo".into()],
            failed: vec![("boot".into(), "读取超时".into())],
            dir: PathBuf::from("/tmp/bk"),
        };
        // 本次要写 boot → boot 备份失败必须中止。
        match decide_after_backup(&plan, &result, &["boot".to_string()]) {
            FlashDecision::Abort(msg) => {
                assert!(msg.contains("boot"), "中止原因应点名失败分区：{msg}");
            }
            FlashDecision::Proceed => panic!("本次要写入的分区备份失败必须中止"),
        }
    }

    #[test]
    fn failure_of_partition_not_being_flashed_does_not_abort() {
        // modem 备份失败，但这次只刷 dtbo → 不该拦住（拦住用户就什么都做不了）。
        let plan = build_flash_session_plan(&parts(), 0, true, PathBuf::from("/tmp/bk"), &[], 3);
        let result = BackupStageResult {
            backed_up: vec!["boot".into(), "dtbo".into()],
            failed: vec![("modem".into(), "读取超时".into())],
            dir: PathBuf::from("/tmp/bk"),
        };
        assert_eq!(
            decide_after_backup(&plan, &result, &["dtbo".to_string()]),
            FlashDecision::Proceed
        );
        assert!(result.summary().contains("1 个失败"));
    }

    #[test]
    fn noncritical_backup_failure_proceeds_with_warning() {
        let plan = build_flash_session_plan(&parts(), 0, true, PathBuf::from("/tmp/bk"), &[], 3);
        let result = BackupStageResult {
            backed_up: vec!["boot".into(), "dtbo".into()],
            failed: vec![("modem".into(), "读取超时".into())],
            dir: PathBuf::from("/tmp/bk"),
        };
        assert_eq!(
            decide_after_backup(&plan, &result, &["dtbo".to_string()]),
            FlashDecision::Proceed
        );
        assert!(result.summary().contains("1 个失败"));
    }

    #[test]
    fn no_backup_needed_does_not_block() {
        // 计划里没有真正的分区要备（只有 GPT 头 / 设备没分区表）→ 不该拦刷机。
        let plan = build_flash_session_plan(&[], 0, true, PathBuf::from("/tmp/bk"), &[], 3);
        let result = BackupStageResult::default();
        assert_eq!(
            decide_after_backup(&plan, &result, &["boot".to_string()]),
            FlashDecision::Proceed
        );
    }

    #[test]
    fn only_gpt_target_does_not_block() {
        // 有分区表但里面一个关键分区都没有 → 同上，不拦。
        let only_userdata = vec![("userdata".to_string(), 128 * 1024 * 1024 * 1024)];
        let plan = build_flash_session_plan(&only_userdata, 0, true, PathBuf::from("/tmp/bk"), &[], 3);
        let result = BackupStageResult::default();
        assert_eq!(
            decide_after_backup(&plan, &result, &["userdata".to_string()]),
            FlashDecision::Proceed
        );
    }

    #[test]
    fn verify_verdict_distinguishes_mismatch_from_unreadable() {
        let mismatch = VerifyStageResult {
            passed: vec!["dtbo".into()],
            mismatched: vec![("boot".into(), "首扇区不同".into())],
            unreadable: vec![],
        };
        assert!(mismatch.has_mismatch());
        assert!(mismatch.verdict().contains("boot"));
        assert!(mismatch.verdict().contains("不一定代表刷坏"));

        let unreadable = VerifyStageResult {
            passed: vec!["dtbo".into()],
            mismatched: vec![],
            unreadable: vec![("vbmeta".into(), "读超时".into())],
        };
        assert!(!unreadable.has_mismatch());
        assert!(!unreadable.all_checked());
        assert!(unreadable.verdict().contains("读不出来"));
        assert!(unreadable.verdict().contains("无法据此判断"));
    }

    #[test]
    fn verify_all_passed_is_clean() {
        let ok = VerifyStageResult {
            passed: vec!["boot".into(), "dtbo".into()],
            mismatched: vec![],
            unreadable: vec![],
        };
        assert!(ok.all_checked());
        assert!(!ok.has_mismatch());
        assert_eq!(ok.verdict(), "校验全部通过");
    }

    #[test]
    fn plan_summary_lists_what_will_be_backed_up() {
        let plan = build_flash_session_plan(&parts(), 0, true, PathBuf::from("/tmp/bk"), &[], 3);
        let s = backup_plan_summary(&plan);
        assert!(s.contains("GPT 头"));
        assert!(s.contains("boot"));
    }

    #[test]
    fn total_bytes_matches_targets() {
        let plan = build_flash_session_plan(&parts(), 0, true, PathBuf::from("/tmp/bk"), &[], 3);
        let expected: i64 = plan.backup_targets.iter().map(|t| t.size_bytes).sum();
        assert_eq!(plan_total_bytes(&plan), expected);
    }
}
