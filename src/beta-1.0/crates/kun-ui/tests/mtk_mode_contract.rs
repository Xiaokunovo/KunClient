//! MTK 模式 UI 接线的契约测试。
//!
//! 用户要求（2026-12-13「ui 接完」）：MTK 模式的分区表必须来自
//! **本地 scatter 解析**，不能走高通 EDL 命令 —— MTK 设备上没有 Firehose，
//! 发 `edl read-gpt` 只会超时，用户看到的就是「点了没反应」。
//!
//! 同时 scatter 解析结果必须铺进左侧分区表（分区名 + 镜像 + 大小），
//! 否则用户解析完还是在日志里看文本。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

/// MTK 模式的四个动作按钮必须映射到 MTK 自己的命令。
#[test]
fn mtk_mode_buttons_map_to_mtk_commands() {
    let wb = read("ui/Workbench.slint");
    let start = wb.find("pure function op-command").expect("缺少 op-command");
    let body: String = wb[start..].chars().take(1200).collect();
    assert!(
        body.contains("root.mode == \"MTK\""),
        "op-command 必须先判断 MTK 模式"
    );
    for cmd in ["m:mtk-read-table", "m:mtk-read-partition", "m:mtk-erase-selected", "m:mtk-flash"] {
        assert!(body.contains(cmd), "MTK 模式缺少 {cmd} 映射");
    }
    // MTK 分支必须在通用兜底（m:connect-read-gpt）之前
    let mtk_pos = body.find("root.mode == \"MTK\"").unwrap();
    let edl_pos = body.find("m:connect-read-gpt").unwrap_or(usize::MAX);
    assert!(mtk_pos < edl_pos, "MTK 分支必须排在通用 EDL 兜底之前");
}

/// Rust 侧必须实现 MTK 的四个分支。
#[test]
fn rust_handles_all_mtk_mode_commands() {
    let src = read("src/main.rs");
    for branch in ["mtk-read-table", "mtk-read-partition", "mtk-erase-selected"] {
        assert!(
            src.contains(&format!("\"{branch}\" =>")),
            "main.rs 缺少 {branch} 分支"
        );
    }
}

/// scatter 解析结果必须铺进分区表（带镜像路径与大小）。
#[test]
fn scatter_result_fills_partition_table() {
    let src = read("src/main.rs");
    let start = src
        .find("fn apply_scatter_partitions")
        .expect("缺少 apply_scatter_partitions");
    let body: String = src[start..].chars().take(1800).collect();
    assert!(body.contains("part.name.clone()"), "必须写入分区名");
    assert!(body.contains("part.size"), "必须写入分区大小");
    assert!(
        body.contains("absolute_file_path"),
        "必须写入镜像绝对路径（能直接勾选刷写）"
    );
    assert!(
        body.contains("is_download"),
        "默认勾选应跟随 scatter 的 is_download"
    );
    assert!(body.contains("push_partitions_with"), "必须真正刷新 UI 表格");
}

/// MTK 模式必须和 EDL 一样显示分区表（可视化刷写的前提）。
#[test]
fn mtk_mode_shows_partition_table_like_edl() {
    let wb = read("ui/Workbench.slint");
    let start = wb.find("pure function has-table(").expect("找不到 has-table");
    let rest = &wb[start..];
    let end = rest.find("\n    }").map(|i| start + i + 6).unwrap_or(wb.len());
    let body = &wb[start..end];
    assert!(
        body.contains("\"MTK\""),
        "MTK 模式必须显示分区表 —— 否则无法像 EDL 一样勾选分区可视化刷写"
    );
}

/// 可视化写入：写分区必须按勾选行 + 每行绑定的镜像生成作业（不是只能整包刷）。
#[test]
fn mtk_visual_write_uses_checked_rows_and_per_row_images() {
    let src = read("src/main.rs");
    assert!(
        src.contains("fn mtk_checked_write_jobs"),
        "缺少按勾选行/每行镜像生成写入作业的函数"
    );
    let start = src.find("\"mtk-flash\" =>").expect("缺少 mtk-flash 分支");
    let body: String = src[start..].chars().take(12000).collect();
    assert!(
        body.contains("mtk_checked_write_jobs"),
        "mtk-flash 必须先走勾选行的可视化写入（未勾选才退回整包）"
    );
    assert!(
        body.contains("\"mtk\".to_string()") && body.contains("\"flash\".to_string()"),
        "可视化写入必须调用 kunclient-cli 的 mtk flash"
    );
    assert!(
        src.contains("\"mtk-read-gpt\" =>"),
        "缺少从设备读分区表（mtk read-gpt）分支"
    );
}

/// MTK 读分区 / 擦分区已接入真实 CLI 链路（2026-12-20）：
/// 必须生成 jobs 清单并调用 `mtk read` / `mtk erase`，不能再落回「未实现」占位文案。
#[test]
fn mtk_read_and_erase_are_wired_to_real_cli() {
    let src = read("src/main.rs");
    let read_start = src.find("\"mtk-read-partition\" =>").expect("缺少 mtk-read-partition");
    let read_body: String = src[read_start..].chars().take(8000).collect();
    assert!(
        read_body.contains("mtk-read-jobs.json"),
        "读分区必须生成 MTK 读作业清单（mtk-read-jobs.json）"
    );
    assert!(
        read_body.contains("\"mtk\".to_string()") && read_body.contains("\"read\".to_string()"),
        "读分区必须调用 kunclient-cli 的 mtk read"
    );
    assert!(
        !read_body.contains("未实现"),
        "读分区已实现，不应再出现「未实现」占位"
    );
    let erase_start = src.find("\"mtk-erase-selected\" =>").expect("缺少 mtk-erase-selected");
    let erase_body: String = src[erase_start..].chars().take(8000).collect();
    assert!(
        erase_body.contains("mtk-erase-jobs.json"),
        "擦分区必须生成 MTK 擦除作业清单（mtk-erase-jobs.json）"
    );
    assert!(
        erase_body.contains("\"mtk\".to_string()") && erase_body.contains("\"erase\".to_string()"),
        "擦分区必须调用 kunclient-cli 的 mtk erase"
    );
    assert!(
        erase_body.contains("擦除后无法恢复"),
        "擦分区属于不可回滚操作，必须向用户明示"
    );
    assert!(
        !erase_body.contains("未实现"),
        "擦分区已实现，不应再出现「未实现」占位"
    );
}
