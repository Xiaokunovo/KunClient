//! LUN 自动探测 + C++ 版分区表形态的契约测试（2026-12-13 用户反馈）。
//!
//! 用户要求：
//!   1. 删除「选择分区 LUN」，自动读取 LUN0-5，**有 6/7 自动读取**；
//!   2. 分区表显示还是像 C++ 版的（扁平 5 列，不分组）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

// ── 1. UI 不再有 LUN 选择 ──────────────────────────────────────────────────

/// 工作台不得再有 LUN 下拉。
#[test]
fn workbench_has_no_lun_picker() {
    let wb = read("ui/Workbench.slint");
    let code: String = wb
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !code.contains("root.lun-model"),
        "工作台仍引用 LUN 下拉模型（用户要求删除 LUN 选择）"
    );
    assert!(
        !code.contains("lun-from-text"),
        "工作台仍有 LUN 下拉的取值函数"
    );
    assert!(
        !code.contains("text: \"LUN:\""),
        "工作台仍显示 LUN 下拉"
    );
}

// ── 2. CLI：基础 LUN0-5 + 扩展探测 6/7 ────────────────────────────────────

/// 默认读 LUN0-5（不是 0-7）。
#[test]
fn cli_reads_lun0_to_5_by_default() {
    let cli = read("../kun-cli/src/main.rs");
    let start = cli
        .find("fn read_gpt_options")
        .expect("缺少 read_gpt_options");
    let body: String = cli[start..].chars().take(900).collect();
    assert!(
        body.contains("(0..=5)"),
        "默认必须是 LUN0-5：{body}"
    );
    assert!(
        !body.contains("(0..=6)") && !body.contains("(0..=7)"),
        "默认范围不应再包含 6/7"
    );
}

/// 扩展探测：基础读完后才探 6/7，有数据的纳入。
#[test]
fn cli_probes_lun6_and_7_on_demand() {
    let cli = read("../kun-cli/src/main.rs");
    assert!(
        cli.contains("for extra in 6..=7u32"),
        "必须有 LUN6/7 的扩展探测"
    );
    // 探测的前提：基础范围读到了数据
    assert!(
        cli.contains("all_luns && ok_count > 0"),
        "扩展探测必须在基础 LUN 读到数据后才进行"
    );
}

// ── 3. 分区表是 C++ 版扁平 5 列 ───────────────────────────────────────────

/// 行渲染不得再有 LUN 分组树。
#[test]
fn partition_table_is_flat_like_cpp() {
    let wb = read("ui/Workbench.slint");
    let start = wb
        .find("for row[i] in PartitionBridge.rows : Rectangle {")
        .expect("缺少分区表行渲染");
    let body: String = wb[start..].chars().take(6000).collect();
    assert!(
        !body.contains("row.is-group"),
        "分区表仍按 is-group 分组（C++ 版是扁平的）"
    );
    assert!(
        !body.contains("toggle-lun-group"),
        "分区表仍有 LUN 展开/收起交互"
    );
    // 五列：勾选 / 分区名 / 镜像 / 大小 / 状态
    assert!(body.contains("row.name"), "缺分区名列");
    assert!(body.contains("row.file"), "缺镜像列");
    assert!(body.contains("row.size"), "缺大小列");
    assert!(
        body.contains("row.status"),
        "缺状态列（C++ 版有第 5 列状态）"
    );
    // 文件名为空显示「—」（C++ 同款）
    assert!(
        body.contains("row.file == \"\" ? \"—\" : row.file"),
        "镜像列为空应显示「—」"
    );
    // 状态列按 tone 上色（保护=琥珀，其余=绿）
    assert!(
        body.contains("row.status_tone == 1 ? Theme.log-warning : Theme.log-success"),
        "状态列应按 status_tone 上色"
    );
}

/// 表头必须有「状态」列。
#[test]
fn partition_table_header_has_status_column() {
    let wb = read("ui/Workbench.slint");
    assert!(
        wb.contains("text: \"状态\""),
        "表头缺「状态」列"
    );
}

/// Rust 侧不再生成 LUN 分组行。
#[test]
fn rust_builds_flat_rows_without_group_headers() {
    let src = read("src/main.rs");
    let start = src
        .find("fn push_partitions_with")
        .expect("缺少 push_partitions_with");
    let body: String = src[start..].chars().take(4000).collect();
    assert!(
        !body.contains("is_group: true"),
        "Rust 侧仍在生成 LUN 分组行"
    );
    assert!(
        body.contains("is_group: false"),
        "所有行都应是普通行"
    );
    // 状态文案与 C++ 一致：保护已开启 / 就绪
    assert!(
        body.contains("\"保护已开启\"") && body.contains("\"就绪\""),
        "状态文案应与 C++ 一致"
    );
}
