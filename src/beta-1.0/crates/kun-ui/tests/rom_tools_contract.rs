//! ROM 工具箱契约：入口打开独立顶层窗口（2027-01-01 起，与一键 ROOT 小窗同款），不切走当前页；
//! 两个页签里的按钮必须落到真实 CLI 命令；生成 super.img 的写盘动作必须后台执行（避免大镜像把 UI 卡死）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

#[test]
fn rom_tools_opens_as_independent_window_from_workbench_and_tools() {
    let main = read("ui/main.slint");
    let src = read("src/main.rs");
    // 2027-01-01：RomToolsDialog 从主窗覆盖层（Rectangle）改成独立顶层窗口（Window）。
    // main.slint 不再内嵌它，只负责：导出类型 + go-to("RomTools") → ActionBridge.show-rom-tools()。
    assert!(
        main.contains("export { RomToolsDialog } from \"RomToolsDialog.slint\";"),
        "main.slint 必须导出 RomToolsDialog（Rust 侧 RomToolsDialog::new() 需要）"
    );
    assert!(!main.contains("rom-tools-open"), "主窗不应再保留 ROM 工具箱覆盖层状态（已改独立窗口）");
    assert!(!main.contains("if root.rom-tools-open : Rectangle {"), "ROM 工具箱不再用主窗覆盖层");
    assert!(!main.contains("RomToolsDialog {"), "独立 Window 不能再当子组件嵌进主窗");
    assert!(main.contains("if (k == \"RomTools\")"));
    assert!(main.contains("ActionBridge.show-rom-tools();"), "go-to(\"RomTools\") 必须走 show-rom-tools 打开独立窗口");
    assert!(!main.contains("current-page == \"RomTools\""), "ROM 工具箱不再占用整页路由");
    assert!(!main.contains("RomToolsPage"), "旧整页式 ROM 工具箱不应再被引用");
    assert!(main.contains("navigate(k) => { root.go-to(k); }"));
    assert_eq!(
        main.matches("navigate(k) => { root.go-to(k); }").count(),
        1,
        "只剩工作台入口走 go-to 分流（RomTools → show-rom-tools）；安卓工具箱卡片页已删除"
    );

    let workbench = read("ui/Workbench.slint");
    assert!(workbench.contains("property <[string]> rom-items: ["));
    assert!(workbench.contains("\"ROM 工具箱\""));
    assert!(workbench.contains("{ return \"RomTools\"; }"));
    assert!(workbench.contains("MenuDrop { title: \"ROM功能\""));

    // 2027-01-01：安卓工具箱卡片页已整页删除，ROM 工具箱入口只来自工作台「ROM功能」菜单。
    assert!(
        !Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/pages/AndroidToolsPage.slint").exists(),
        "安卓工具箱卡片页（AndroidToolsPage.slint）已删除"
    );
    assert!(!main.contains("AndroidToolsPage"), "main.slint 不应再引用安卓工具箱卡片页");

    // 弹窗是独立组件，放在 ui 根目录与 MirrorDialog / RootDialog 等同一个层级。
    assert!(Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/RomToolsDialog.slint").is_file());
    assert!(!Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/pages/RomToolsPage.slint").exists());

    // .slint 侧：必须和 RootDialog / MirrorDialog 一样是独立 Window，带标题 / 图标 / 关闭回调。
    let dialog = read("ui/RomToolsDialog.slint");
    assert!(
        dialog.contains("export component RomToolsDialog inherits Window"),
        "RomToolsDialog 必须和投屏 / 一键 ROOT 小窗一样是独立 Window，不能再是 Rectangle 覆盖层"
    );
    assert!(dialog.contains("title: \"KunClient · ROM 工具箱\""), "独立窗口缺少标题");
    assert!(dialog.contains("icon: @image-url(\"assets/logo.png\");"), "独立窗口缺少窗口图标");
    assert!(dialog.contains("callback close-dialog();"), "小窗缺少 close-dialog 回调");
    assert!(
        dialog.contains("preferred-height: root.advanced-open ? 512px : 456px;"),
        "高级选项展开 / 收起时窗口高度应跟着变（456 ↔ 512）"
    );

    // Rust 侧：和投屏 / 一键 ROOT 小窗同款 —— 单独 new 一个 RomToolsDialog、居中后 show，
    // 主窗菜单 / 安卓工具箱卡片经 show-rom-tools 打开。
    assert!(src.contains("let rom_tools_dialog = RomToolsDialog::new()?;"), "Rust 侧必须创建独立的 RomToolsDialog 窗口");
    assert!(src.contains("on_show_rom_tools("), "缺少 show-rom-tools 回调注册");
    assert!(src.contains("show_rom_tools_dialog_window(&a, &d)"), "show-rom-tools 必须打开独立窗口");
    assert!(src.contains("rom_tools_dialog.on_close_dialog("), "缺少小窗关闭回调");
    assert!(
        src.contains("center_window_before_show(d, Some(app.window()), (620.0, 456.0), WindowFrame::Resizable)"),
        "独立窗口必须像投屏一样居中后再 show，尺寸要和 .slint 的初始尺寸（620×456）一致"
    );
    assert!(
        src.contains("rom_tools_dialog.on_navigate("),
        "底栏「Payload 提取 / Super 合并」快捷链接必须接 navigate 回调（先关窗再切页）"
    );
    assert!(
        src.contains("rom_tools_dialog.global::<ActionBridge>().on_run("),
        "小窗自己的 ActionBridge 必须注册 on_run（否则点扫描 / 预检 / 解包没反应）"
    );
    assert!(
        src.contains("sync_theme_globals(&app.global::<Theme>(), &d.global::<Theme>());"),
        "独立窗口打开前应同步主窗主题（独立 Window 的 Theme 是另一份 global）"
    );
}

#[test]
fn rom_dialog_tabs_dispatch_real_cli_commands_and_stay_compact() {
    let dialog = read("ui/RomToolsDialog.slint");
    for needle in [
        "cli storage rom-scan --dir",
        "cli storage rom-build --dir",
        " --dry-run",
        " --yes",
        "cli storage ofp --file",
        " --list",
        "--out \\\"\" + root.ofp-out + \"\\\"",
        "ActionBridge.run",
        "sys pick-dir",
        "sys pick-file",
        "root.navigate(\"Payload\")",
        // 两个能力放在同一弹窗的页签里；可选的配置与输出默认折叠。
        "label: \"Meta Super 合成\"",
        "label: \"OFP 解包\"",
        "root.active-tab == \"meta\"",
        "root.active-tab == \"ofp\"",
        "if root.advanced-open : HorizontalLayout",
        "root.advanced-open = !root.advanced-open;",
        "height: root.advanced-open ? 222px : 162px;",
        "close-dialog",
    ] {
        assert!(dialog.contains(needle), "RomToolsDialog 缺少真实命令/弹窗接线：{needle}");
    }
    assert!(!dialog.contains("ActionBridge.run(\"placeholder:"), "ROM 弹窗不能放占位按钮");
    assert!(!dialog.contains("AndroidTools"), "ROM 工具箱底栏不应再指向已删除的安卓工具箱页");
    assert!(
        dialog.contains("IMEI 改写") && dialog.contains("不含"),
        "弹窗必须清楚说明未移植的敏感能力，不能默默伪装支持"
    );
}

#[test]
fn super_image_build_is_off_ui_thread_and_keeps_confirmation_gate() {
    let main_rs = read("src/main.rs");
    let start = main_rs
        .find("if cmd.starts_with(\"cli storage rom-build\")")
        .expect("main.rs 缺少 ROM 后台分支");
    let rest = &main_rs[start..];
    let end = rest.find("if cmd.starts_with(\"m:reboot-\")").unwrap_or(rest.len());
    let branch = &rest[..end];
    assert!(branch.contains("part == \"--yes\""), "后台分支只应接管用户已确认的写盘命令");
    assert!(branch.contains("std::thread::spawn"), "生成 super.img 必须在后台线程执行");
    assert!(branch.contains("set_progress(1.0)"), "后台完成必须回写进度/状态");

    // 异步分支必须在通用同步 dispatch 之前，否则仍会卡 UI。
    let sync_pos = main_rs
        .rfind("let (status, output) = dispatch_action(&command);")
        .expect("找不到同步 dispatch");
    let branch_pos = start;
    assert!(branch_pos < sync_pos, "ROM 后台分支必须位于同步派发之前");
}
