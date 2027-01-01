//! MTK 分区表刷写态 + 自动滚动的契约测试（2026-12-31）。
//!
//! 用户要求仿照参考客户端（Alderbridge / Sakura）的分区表实现：
//!   1. 分区行有刷写状态显示：等待中 / 刷写中（旋转弧 + 进度）/ 完成(✓) / 失败(✗)；
//!   2. 有行进入「刷写中」时平滑滚动到那一行（已可见则不动，不抢用户滚动条）；
//!   3. 实时更新就地改行，不重建模型（滚动位置不丢）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

// ── 1. Slint 数据模型 ──────────────────────────────────────────────────────

/// PartitionRow 带刷写态字段；PartitionBridge 带滚动请求字段。
#[test]
fn state_has_flash_fields_and_scroll_bridge() {
    let state = read("ui/state.slint");
    assert!(
        state.contains("flash-state: int"),
        "PartitionRow 缺 flash-state 字段"
    );
    assert!(
        state.contains("flash-text: string"),
        "PartitionRow 缺 flash-text 字段"
    );
    assert!(
        state.contains("property <int> scroll-row"),
        "PartitionBridge 缺 scroll-row"
    );
    assert!(
        state.contains("property <int> scroll-seq"),
        "PartitionBridge 缺 scroll-seq"
    );
}

/// 旋转弧 / 对勾 / 叉三个状态图形都在 widgets 里导出。
#[test]
fn widgets_export_status_glyphs() {
    let widgets = read("ui/widgets/widgets.slint");
    assert!(
        widgets.contains("export component SpinGlyph"),
        "缺旋转弧 SpinGlyph"
    );
    assert!(
        widgets.contains("export component CheckGlyph"),
        "缺对勾 CheckGlyph"
    );
    assert!(
        widgets.contains("export component CrossGlyph"),
        "缺叉 CrossGlyph"
    );
}

// ── 2. 分区表：状态列 + 自动滚动 ───────────────────────────────────────────

/// 分区行状态列按 flash_state 显示四种状态。
#[test]
fn partition_row_shows_flash_states() {
    let wb = read("ui/Workbench.slint");
    let start = wb
        .find("for row[i] in PartitionBridge.rows : Rectangle {")
        .expect("缺少分区表行渲染");
    let body: String = wb[start..].chars().take(9000).collect();
    assert!(body.contains("row.flash_state == 1"), "缺「等待中」分支");
    assert!(body.contains("row.flash_state == 2"), "缺「刷写中」分支");
    assert!(body.contains("row.flash_state == 3"), "缺「完成」分支");
    assert!(body.contains("row.flash_state == 4"), "缺「失败」分支");
    assert!(body.contains("SpinGlyph"), "刷写中应画旋转弧");
    assert!(body.contains("CheckGlyph"), "完成应画对勾");
    assert!(body.contains("CrossGlyph"), "失败应画叉");
    assert!(body.contains("\"等待中\""), "缺「等待中」文案");
    assert!(body.contains("\"刷写中\""), "缺「刷写中」文案");
    assert!(body.contains("\"完成\""), "缺「完成」文案");
    assert!(body.contains("\"失败\""), "缺「失败」文案");
    assert!(body.contains("row.flash_text"), "刷写中应显示行内进度");
}

/// 分区列表在 scroll-seq 变化时平滑滚动到 scroll-row（已可见则不动）。
#[test]
fn partition_list_scrolls_to_running_row() {
    let wb = read("ui/Workbench.slint");
    let list = wb.find("part-list := ListView").expect("缺少分区表 ListView");
    let body: String = wb[list..].chars().take(1200).collect();
    assert!(
        body.contains("scroll-row <=> PartitionBridge.scroll-row"),
        "分区表未接 PartitionBridge.scroll-row"
    );
    assert!(
        body.contains("scroll-seq <=> PartitionBridge.scroll-seq"),
        "分区表未接 PartitionBridge.scroll-seq"
    );
    assert!(
        body.contains("ensure-row-visible") && body.contains("ScrollBehavior.smooth"),
        "未使用 ListView.ensure-row-visible 的平滑滚动"
    );
}

// ── 3. CLI / worker：事件与回调 ────────────────────────────────────────────

/// kun-mtk worker 暴露行级状态回调（running / ok / fail）。
#[test]
fn mtk_worker_has_row_status_callback() {
    let worker = read("../kun-mtk/src/worker.rs");
    assert!(worker.contains("pub enum RowStatus"), "worker 缺 RowStatus");
    assert!(
        worker.contains("RowStatus::Running")
            && worker.contains("RowStatus::Ok")
            && worker.contains("RowStatus::Fail"),
        "worker 未在三态上触发回调"
    );
    assert!(
        worker.contains("fn set_row_status_fn"),
        "worker 缺 set_row_status_fn"
    );
}

/// CLI 刷写时发出 mtkRowStatus 事件，progress 事件带 label。
#[test]
fn cli_emits_row_status_and_labelled_progress() {
    let cli_store = read("../kun-cli/src/mtk_storage.rs");
    let flash = cli_store
        .find("Some(\"flash\")")
        .expect("缺少 mtk flash 分支");
    let body: String = cli_store[flash..].chars().take(6000).collect();
    assert!(body.contains("\"mtkRowStatus\""), "flash 分支未发 mtkRowStatus");
    assert!(body.contains("set_row_status_fn"), "flash 分支未接行状态回调");
    assert!(body.contains("\"label\": label"), "progress 事件缺 label");
    assert!(body.contains("emit_total_progress"), "flash 分支未发 totalProgress");
}

// ── 4. UI 运行时：事件接线与清空时机 ──────────────────────────────────────

/// UI 侧处理 mtkRowStatus 事件 + progress 行内进度。
#[test]
fn ui_handles_row_status_events() {
    let job = read("src/edl_job.rs");
    assert!(job.contains("\"mtkRowStatus\""), "edl_job 未处理 mtkRowStatus");
    assert!(
        job.contains("partition_status::apply_state"),
        "edl_job 未把行状态应用到模型"
    );
    assert!(
        job.contains("partition_status::on_progress"),
        "progress 事件未更新行内百分比"
    );
    let main = read("src/main.rs");
    assert!(main.contains("mod partition_status;"), "main 缺 partition_status 模块");
    assert!(
        main.contains("partition_status::begin(&job_names)"),
        "mtk-flash 开始前未把作业分区标成等待中"
    );
    assert!(
        main.contains("partition_status::finish("),
        "mtk-flash 结束/失败时未收尾行状态"
    );
    assert!(
        main.contains("partition_status::clear()"),
        "重新载入分区表时未清空旧状态"
    );
    // 滚动触发：只有进入 RUNNING 才请求滚动，且自带 seq 自增
    let ps = read("src/partition_status.rs");
    assert!(
        ps.contains("set_scroll_seq"),
        "partition_status 未自增 scroll-seq"
    );
    assert!(
        ps.contains("set_row_data"),
        "partition_status 应就地改行（set_row_data），不重建模型"
    );
}
