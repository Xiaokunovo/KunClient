//! 2026-12-26 用户反馈契约：
//!   1. 日志面板只有一个滚动条（std-widgets ListView 自带的滚动条 + ThinScrollBar 会显示两条）；2. 日志吸底逻辑方向正确：用户上翻时不再被强制拽回底部，能自由滑动；3. 关闭程序后清理所有关联进程与日志，重新启动从空白开始。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

/// 两个 ListView 都是 std-widgets ScrollView（自带滚动条）+ 自定义 ThinScrollBar，
/// 必须把控件自带的滚动条关掉，只留一条。
#[test]
fn listviews_hide_builtin_scrollbar() {
    let wb = read("ui/Workbench.slint");
    let off = wb.matches("vertical-scrollbar-policy: always-off").count();
    assert!(
        off >= 2,
        "日志列表与分区表两个 ListView 都要关掉自带滚动条（找到 {off} 处）"
    );
    assert!(
        wb.contains("horizontal-scrollbar-policy: always-off"),
        "横向自带滚动条也要关掉"
    );
}

/// content-y 的值域是 [height - content-height, 0]（负数），越靠底越负。
/// 吸底判定必须是 `content-y <= bottom-y + 2px`；写成 `>=` 会把整个区间都判成在底部，
/// 表现就是「强制吸底、无法上滑」。
#[test]
fn stick_bottom_uses_correct_negative_range_direction() {
    let wb = read("ui/Workbench.slint");
    assert!(
        wb.contains("self.stick-bottom = self.content-y <= bottom-y + 2px;"),
        "吸底判定方向必须是 content-y <= bottom-y + 2px（负数区间越负越靠底）"
    );
    assert!(
        !wb.contains("self.stick-bottom = self.content-y >= bottom-y - 2px;"),
        "旧的反向判定会让 stick-bottom 永远为 true，必须删除"
    );
}

/// 退出清理必须覆盖：关联进程、日志、运行缓存、旧版可执行残留；启动时也要清一次旧日志。
#[test]
fn exit_cleanup_kills_related_and_clears_logs() {
    let src = read("src/main.rs");
    for needle in [
        "fn terminate_related_processes(",
        "fn clear_logs(",
        "fn cleanup_legacy_runtime(",
        "fn prepare_clean_start(",
        "fn remove_dir_best_effort(",
    ] {
        assert!(src.contains(needle), "缺少 {needle}");
    }
    let exit_start = src.find("fn cleanup_runtime_on_exit()").expect("缺少 cleanup_runtime_on_exit");
    let exit_body: String = src[exit_start..].chars().take(1400).collect();
    for needle in [
        "terminate_related_processes(&state_root, exe_dir.as_deref());",
        "cleanup_runtime_paths(&cache_root, &temp_state_root);",
        "clear_logs(",
        "cleanup_legacy_runtime(&state_root);",
    ] {
        assert!(exit_body.contains(needle), "退出清理缺少 {needle}");
    }
    // maybe_upload_exit_log 必须在删日志之前调用，否则云端收不到完整日志。
    let upload = exit_body.find("maybe_upload_exit_log();").expect("退出清理没有上传日志");
    let clear = exit_body.find("clear_logs(").expect("退出清理没有 clear_logs");
    assert!(upload < clear, "要先上传完整日志，再删除本地日志");

    let main_fn = src.find("fn main() -> Result<(), slint::PlatformError>").expect("缺少 main");
    let main_body: String = src[main_fn..].chars().take(6000).collect();
    let prep = main_body.find("prepare_clean_start();").expect("GUI 启动路径没有调用 prepare_clean_start");
    let login = main_body.find("LoginWindow::new()").expect("找不到 LoginWindow::new");
    assert!(prep < login, "启动清理必须在创建任何窗口/写日志之前");
}

/// scrcpy 投屏进程挂进「父死子亡」作业对象，避免程序被强杀后投屏残留。
#[test]
fn scrcpy_children_are_adopted_into_job() {
    let src = read("src/main.rs");
    let count = src.matches("edl_bridge::adopt_child_into_job(&child);").count();
    assert!(count >= 2, "两处 scrcpy_start 的 Ok(child) 都要 adopt 进作业对象（找到 {count} 处）");
}