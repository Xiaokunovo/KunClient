//! 「ADB 读取字库牌子（诊断日志）」+「所有读到字库牌子的最终牌子在操作日志里非常显眼」契约（2027-01-01）。
//!
//! 用户口径：
//!   1. 增加 ADB 读取字库牌子 —— 通过读取诊断日志（dmesg / logcat 等）来查看；
//!   2. 所有能读到字库牌子的路径（EDL chip-info、ADB 诊断日志），最后得到的牌子
//!      （如「三星 Samsung」）都要非常显眼地出现在操作日志里（level 4 醒目行）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

#[test]
fn workbench_has_adb_storage_brand_menu_and_handler() {
    let wb = read("ui/Workbench.slint");
    assert!(wb.contains("\"ADB 读取字库牌子（诊断日志）\""), "检测菜单必须有 ADB 读取字库牌子入口");
    assert!(
        wb.contains("if (item == \"ADB 读取字库牌子（诊断日志）\") { return \"m:adb-storage-brand\"; }"),
        "菜单项必须映射到 m:adb-storage-brand"
    );
    let main = read("src/main.rs");
    assert!(main.contains("mod adb_storage_brand;"), "main.rs 必须挂载 adb_storage_brand 模块");
    assert!(main.contains("\"adb-storage-brand\" =>"), "handle_menu_action 必须有 adb-storage-brand 分支");
    assert!(
        main.contains("if cmd == \"m:adb-storage-brand\" {"),
        "工作台菜单必须在 on_run 里走后台线程分支（dmesg/logcat 可能较慢）"
    );
    let pt = read("src/plain_text.rs");
    assert!(pt.contains("(\"m:adb-storage-brand\", \"用 ADB 读取字库牌子\")"));
    assert!(pt.contains("(\"adb storage-brand\", \"用 ADB 读取字库牌子\")"));
}

#[test]
fn adb_brand_reads_diagnostic_logs_and_reuses_miufsprobe_title() {
    let src = read("src/adb_storage_brand.rs");
    assert!(src.contains("pub fn parse_diagnostic_text("));
    assert!(src.contains("pub fn parse_sysfs_dump("));
    assert!(src.contains("pub fn parse_ufs_debugfs_dump("));
    assert!(src.contains("\"dmesg\""), "第一来源必须是内核诊断日志 dmesg");
    assert!(src.contains("\"su -c dmesg\""), "dmesg 被权限限制时要尝试 root");
    assert!(src.contains("logcat -d -b kernel -t 20000"), "要读内核日志缓冲区");
    assert!(src.contains("logcat -d -b all -t 20000"), "要读系统诊断日志缓冲区");
    assert!(src.contains("/sys/kernel/debug/ufs/dump_device_desc"), "要支持 UFS debugfs 设备描述");
    assert!(src.contains("/sys/block/mmcblk0/device/manfid"), "eMMC 要读 sysfs manfid 补厂商");
    assert!(src.contains("storage_brand_title"), "牌子标题必须复用 kun_edl::storage_brand 的 MiUfsProbe 同口径");
    assert!(src.contains("pub fn brand_title(&self) -> String"));
    assert!(src.contains("fn probe_device("));
    assert!(src.contains("pub fn probe_any_device("));
    assert!(src.contains("pub fn run_probe_to_sink("));
    // 最终牌子必须以 level 4 写进操作日志
    assert!(src.contains("sink.log(&banner, 4);"), "ADB 读到的最终牌子必须用 level 4 醒目写入操作日志");
    assert!(src.contains("brand_highlight_line("));
    assert!(src.contains("set_storage_model("), "读到的牌子也应写进工作台「字库」格");
}

#[test]
fn all_brand_paths_emit_level4_highlight_banner() {
    let pt = read("src/plain_text.rs");
    assert!(pt.contains("pub fn brand_highlight_line("));
    assert!(pt.contains("★ 字库牌子："));

    // EDL 工作台路径（edl_job::handle_event 的 result 分支）
    let job = read("src/edl_job.rs");
    assert!(job.contains("let brand_title = data.get(\"brandTitle\")"), "EDL result 必须取 brandTitle");
    assert!(job.contains("brand_highlight_line(brand_title, storage_type)"));
    assert!(job.contains("sink.log(&banner, 4);"));

    // 控制台直跑 edl chip-info 路径（edl_bridge::run_ui_command_impl）
    let bridge = read("src/edl_bridge.rs");
    assert!(bridge.contains("brand_highlight_line(brand, storage_type)"));
    assert!(bridge.contains("sink.log(&banner, 4);"));
}

#[test]
fn level4_renders_prominently_in_operation_log() {
    let wb = read("ui/Workbench.slint");
    assert!(wb.contains("if line.level == 4 : Rectangle {"), "level 4 需要左侧醒目竖条");
    assert!(wb.contains("if line.level != 4 : Text {"), "普通日志行保持 12px 正文分支");
    assert!(wb.contains("if line.level == 4 : Text {"), "level 4 正文单独走醒目分支");
    assert!(wb.contains("font-size: 15px;"), "level 4 正文要加大到 15px");
    assert!(wb.contains("font-weight: 700;"), "level 4 正文要加粗");
    assert!(wb.contains("Theme.log-brand"), "level 4 要用固定的醒目金色");
    assert!(
        wb.contains("if root.mode == \"OS\" : InfoCell { key: \"字库\"; value: DeviceBridge.storage-model; horizontal-stretch: 1; }"),
        "ADB 模式也显示「字库」格"
    );
    let theme = read("ui/theme/theme.slint");
    assert!(theme.contains("out property <color> log-brand:"));
    let logs_page = read("ui/pages/LogsPage.slint");
    assert!(logs_page.contains("if (l == 4) { return Theme.log-brand; }"));
    assert!(logs_page.contains("if line.level == 4 : Text {"), "LogsPage level 4 正文醒目分支");
    assert!(logs_page.contains("font-size: 15px;"), "LogsPage level 4 正文 15px");
    assert!(logs_page.contains("font-weight: 700;"), "LogsPage level 4 正文加粗");
    let state = read("ui/state.slint");
    assert!(state.contains("4=醒目结论"));
    let main = read("src/main.rs");
    assert!(main.contains("4 => \"BRAND\""), "会话日志 level 4 打 BRAND 标签方便检索");
}
