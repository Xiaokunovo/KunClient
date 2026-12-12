//! Fastboot 刷写的「分区尺寸不可用」回退执行器。
//!
//! ## 背景
//!
//! `tools_extra` 里的 `is_partition_size_unavailable` 与 `plan_fastboot_attempts`
//! 是从 C++ `kc/tools/FastbootSizeFallback` 移植的纯逻辑，但**零调用方** ——
//! 于是「某些机型刷写时 fastboot 报 `cannot get partition size`」这类问题，
//! 用户只能自己换工具重试。
//!
//! ## 问题现象
//!
//! 部分机型（尤其 A/B + 稀疏镜像、或 bootloader 实现有差异的机型）在
//! `fastboot flash <part> <img>` 时会回：
//!
//! ```text
//! FAILED (remote: 'cannot get partition size')
//! ```
//!
//! 根因是这些 loader 实现了 `get_partition_size` 但返回值不可用。
//! 绕过办法是加 `--force`（让 fastboot 不做尺寸校验直接写）——
//! 风险是镜像与分区尺寸真的不匹配时会把设备写坏。
//!
//! ## 本模块的策略（保守）
//!
//! 1. 先按**正常方式**刷（不带 `--force`）—— 首选，永远先试安全的；
//! 2. 只有当错误**确实是尺寸不可用**时，才按候选计划重试；
//! 3. 重试时**先试 `--force`**，再试不带 force 的其它 fastboot 二进制
//!    （随包新版 → 随包旧版 → PATH 上的系统 fastboot —— 老版本有时反而正常）；
//! 4. **绝不**在错误不是尺寸类时加 `--force` —— 其它错误加 force 可能掩盖真问题。
//!
//! ## 诚实边界
//!
//! · 本模块只做**已存在镜像**的刷写，不制造镜像；
//! · `--force` 分支的输出会明确标注「已用 --force 重试」，让用户知道风险被绕过；
//! · 全部候选都失败时，返回**最后一次**的真实错误，不粉饰。

use std::path::Path;
use std::time::Duration;

use crate::external_tools::{run_timeout, ToolOutput, ToolsPaths};
use crate::tools_extra::{fastboot_candidates, is_partition_size_unavailable, plan_fastboot_attempts};

/// 一次刷写尝试的结果。
#[derive(Debug, Clone)]
pub struct FastbootFlashAttempt {
    /// 用了哪个 fastboot 可执行文件。
    pub binary: String,
    /// 是否带了 `--force`。
    pub used_force: bool,
    /// 是否成功。
    pub ok: bool,
    /// 工具输出（成功时也有，用于回显）。
    pub output: ToolOutput,
}

/// 一次「带回退」的刷写的总结果。
#[derive(Debug, Clone)]
pub struct FastbootFlashOutcome {
    /// 最终成功了吗。
    pub ok: bool,
    /// 成功的尝试（失败时为 None）。
    pub succeeded: Option<FastbootFlashAttempt>,
    /// 全部尝试的记录（按执行顺序）。
    pub attempts: Vec<FastbootFlashAttempt>,
    /// 给用户看的总结文案。
    pub summary: String,
}

/// 刷一个分区（带尺寸回退）。
///
/// 参数：
/// · `paths` —— 外部工具路径；
/// · `partition` —— 分区名；
/// · `image` —— 镜像文件路径（必须存在）；
/// · `serial` —— fastboot 设备序列号，空 = 不指定；
/// · `app_dir` —— 随包 fastboot 的查找根目录（通常是 exe 所在目录）。
///
/// 行为：
/// · 先用 `paths.fastboot` 正常刷；成功即返回；
/// · 失败且错误是尺寸类 → 按 `plan_fastboot_attempts` 的候选逐个重试；
/// · 失败且错误不是尺寸类 → **立即返回失败**，不加 `--force`。
pub fn flash_partition_with_fallback(
    paths: &ToolsPaths,
    partition: &str,
    image: &Path,
    serial: &str,
    app_dir: &Path,
) -> FastbootFlashOutcome {
    let mut attempts: Vec<FastbootFlashAttempt> = Vec::new();

    // ── 1) 首选：正常刷（不带 force） ───────────────────────────────────
    let primary = run_flash(paths, partition, image, serial, false);
    let primary_text = primary.combined();
    let primary_ok = primary.ok;
    attempts.push(FastbootFlashAttempt {
        binary: paths.fastboot.to_string_lossy().into_owned(),
        used_force: false,
        ok: primary_ok,
        output: primary,
    });
    if primary_ok {
        let succeeded = attempts.last().cloned();
        return FastbootFlashOutcome {
            ok: true,
            succeeded,
            attempts,
            summary: format!("已写入分区 {partition}"),
        };
    }

    // ── 2) 不是尺寸类错误 → 不重试（加 force 可能掩盖真问题） ──────────
    if !is_partition_size_unavailable(&primary_text) {
        return FastbootFlashOutcome {
            ok: false,
            succeeded: None,
            attempts,
            summary: format!("写入分区 {partition} 失败：{}", first_line(&primary_text)),
        };
    }

    // ── 3) 尺寸类错误 → 按候选计划重试 ──────────────────────────────────
    let arguments = format!("flash {} {}", partition, image.to_string_lossy());
    let candidates = fastboot_candidates(app_dir);
    for attempt in plan_fastboot_attempts(&candidates, &arguments, serial) {
        let exe = Path::new(&attempt.binary);
        // 候选里的路径可能不存在（相对 PATH 的名字由 run 处理），跳过不存在的绝对路径。
        if attempt.binary.contains(std::path::MAIN_SEPARATOR) && !exe.exists() {
            continue;
        }
        // `fastboot flash part img` 里镜像路径可能带空格 —— 不能按空白拆词，
        // 所以这里显式拼参数数组。
        let mut args: Vec<String> = Vec::new();
        if attempt.used_force {
            args.push("--force".to_string());
        }
        if !serial.is_empty() {
            args.push("-s".to_string());
            args.push(serial.to_string());
        }
        args.push("flash".to_string());
        args.push(partition.to_string());
        args.push(image.to_string_lossy().into_owned());
        let argv: Vec<&str> = args.iter().map(|s| s.as_str()).collect();

        let out = match run_timeout(exe, &argv, Duration::from_secs(600)) {
            Ok(o) => o,
            Err(e) => {
                attempts.push(FastbootFlashAttempt {
                    binary: attempt.binary.clone(),
                    used_force: attempt.used_force,
                    ok: false,
                    output: ToolOutput {
                        ok: false,
                        stdout: String::new(),
                        stderr: e.clone(),
                        status: None,
                    },
                });
                continue;
            }
        };
        let ok = out.ok;
        attempts.push(FastbootFlashAttempt {
            binary: attempt.binary.clone(),
            used_force: attempt.used_force,
            ok,
            output: out,
        });
        if ok {
            let note = if attempt.used_force {
                "（设备未上报分区尺寸，已用 --force 跳过尺寸校验 —— 请自行确认镜像与分区大小匹配）"
            } else {
                ""
            };
            let succeeded = attempts.last().cloned();
            return FastbootFlashOutcome {
                ok: true,
                succeeded,
                attempts,
                summary: format!("已写入分区 {partition}{note}"),
            };
        }
    }

    let last = attempts
        .last()
        .map(|a| first_line(&a.output.combined()))
        .unwrap_or_else(|| "未知错误".to_string());
    // 尝试次数要在 move 之前算好。
    let tried = attempts.len().saturating_sub(1);
    FastbootFlashOutcome {
        ok: false,
        succeeded: None,
        attempts,
        summary: format!(
            "写入分区 {partition} 失败：设备未上报分区尺寸，尝试 {tried} 种 fastboot 调用方式均未成功（最后一条：{last}）"
        ),
    }
}

/// 跑一次 fastboot flash。
fn run_flash(
    paths: &ToolsPaths,
    partition: &str,
    image: &Path,
    serial: &str,
    force: bool,
) -> ToolOutput {
    let mut args: Vec<String> = Vec::new();
    if force {
        args.push("--force".to_string());
    }
    if !serial.is_empty() {
        args.push("-s".to_string());
        args.push(serial.to_string());
    }
    args.push("flash".to_string());
    args.push(partition.to_string());
    args.push(image.to_string_lossy().into_owned());
    let argv: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    match run_timeout(&paths.fastboot, &argv, Duration::from_secs(600)) {
        Ok(o) => o,
        Err(e) => ToolOutput {
            ok: false,
            stdout: String::new(),
            stderr: e,
            status: None,
        },
    }
}

/// 取输出第一行（工具错误通常在第一行，后面是堆栈噪声）。
fn first_line(text: &str) -> String {
    let line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if line.is_empty() {
        "未知错误".to_string()
    } else {
        line.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_error_is_detected() {
        // 这是回退的触发条件：认错了就会把真错误当成尺寸问题去 force。
        assert!(is_partition_size_unavailable(
            "FAILED (remote: 'cannot get partition size')"
        ));
        assert!(!is_partition_size_unavailable("FAILED (remote: 'invalid parameter')"));
        assert!(!is_partition_size_unavailable(""));
    }

    #[test]
    fn fallback_plan_tries_force_first() {
        let candidates = vec!["fb.exe".to_string()];
        let plan = plan_fastboot_attempts(&candidates, "flash boot boot.img", "");
        assert_eq!(plan.len(), 2);
        assert!(plan[0].used_force, "第一个候选应带 --force");
        assert!(!plan[1].used_force);
    }

    #[test]
    fn fallback_plan_includes_serial() {
        let plan = plan_fastboot_attempts(&["fb.exe".to_string()], "flash boot b.img", "ABC123");
        assert!(plan[0].arguments.contains("-s ABC123"));
    }

    #[test]
    fn first_line_picks_the_meaningful_line() {
        assert_eq!(first_line("\n\nFAILED (remote: 'x')\nstack\n"), "FAILED (remote: 'x')");
        assert_eq!(first_line("   "), "未知错误");
    }

    #[test]
    fn tool_output_combines_streams() {
        let out = ToolOutput {
            ok: false,
            stdout: "out".into(),
            stderr: "err".into(),
            status: Some(1),
        };
        let combined = out.combined();
        assert!(combined.contains("out"));
        assert!(combined.contains("err"));
    }
}
