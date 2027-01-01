//! 「Payload 提取」「Super 合并」两个独立小窗的契约测试（2027-01-01）。
//!
//! 用户要求：
//! 1. 「payload 提取也改成这样（一键 ROOT 那种独立窗口），而且现在这个功能无法使用，合并 super 也无法使用」；
//! 2. 只针对 1.0.18 的 Rust 版本项目（本仓库）。
//!
//! 这里锁死三件事：
//!   · 两个入口不再折进 ROM 工具箱 / 旧 PayloadPage，而是各自打开独立顶层 Window；
//!   · 窗口里的按钮全部落到真实 `cli storage payload / payload-extract / super-merge` 命令，
//!     且都在后台线程执行、回写小窗自己的 ActionBridge（独立 Window 的 global 是另一份）；
//!   · payload 分区清单来自 `cli storage payload` 的 `list` 明细（不再是写死的 6 个假勾选框）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

#[test]
fn payload_and_super_merge_are_independent_windows() {
    let main = read("ui/main.slint");
    let wb = read("ui/Workbench.slint");
    let tools = read("ui/pages/AndroidToolsPage.slint");
    let rom = read("ui/RomToolsDialog.slint");
    let payload = read("ui/PayloadDialog.slint");
    let sm = read("ui/SuperMergeDialog.slint");

    // 独立窗口：main.slint 只导出类型，不在主窗组件树里嵌；旧 PayloadPage 路由已删除。
    assert!(main.contains("export { PayloadDialog } from \"PayloadDialog.slint\";"));
    assert!(main.contains("export { SuperMergeDialog } from \"SuperMergeDialog.slint\";"));
    assert!(main.contains("export { ActionBridge, PayloadPart } from \"action.slint\";"), "PayloadPart 必须从 action.slint 导出给 Rust 用");
    assert!(!main.contains("import { PayloadDialog }"), "PayloadDialog 是独立 Window，不能当子组件用");
    assert!(!main.contains("import { SuperMergeDialog }"), "SuperMergeDialog 是独立 Window，不能当子组件用");
    assert!(!main.contains("import { PayloadPage }"), "旧 PayloadPage（写死假分区）不能再被引入");
    assert!(!main.contains("PayloadPage {"), "旧 PayloadPage 页面实例不能再出现在主窗组件树里");
    assert!(!main.contains("current-page == \"Payload\""), "旧 Payload 页面路由应已删除");
    assert!(main.contains("} else if (k == \"Payload\") {\n            ActionBridge.show-payload();"));
    assert!(main.contains("} else if (k == \"SuperMerge\") {\n            ActionBridge.show-super-merge();"));

    // 两个窗口都必须是一键 ROOT 同款独立 Window。
    assert!(payload.contains("export component PayloadDialog inherits Window"));
    assert!(payload.contains("title: \"KunClient · Payload 提取\""));
    assert!(payload.contains("icon: @image-url(\"assets/logo.png\");"));
    assert!(payload.contains("callback close-dialog();"));
    assert!(payload.contains("callback navigate(string);"));
    assert!(sm.contains("export component SuperMergeDialog inherits Window"));
    assert!(sm.contains("title: \"KunClient · Super 合并\""));
    assert!(sm.contains("icon: @image-url(\"assets/logo.png\");"));
    assert!(sm.contains("callback close-dialog();"));
    assert!(sm.contains("callback navigate(string);"));

    // 工作台 ROM功能菜单：两项各自打开独立小窗；page-key 不能再把它们折进 RomTools。
    assert!(wb.contains("if (item == \"Payload 提取\") { ActionBridge.show-payload(); return; }"));
    assert!(wb.contains("if (item == \"Super 合并\") { ActionBridge.show-super-merge(); return; }"));
    assert!(wb.contains("if (item == \"ROM 工具箱\" || item == \"Meta Super 合成\" || item == \"OFP / OPS 解包\") { return \"RomTools\"; }"));
    assert!(!wb.contains("|| item == \"Payload 提取\""), "page-key 不能把「Payload 提取」折进 RomTools（里面没有它）");
    assert!(!wb.contains("|| item == \"Super 合并\""), "page-key 不能把「Super 合并」折进 RomTools");

    // 安卓工具箱：两张卡直达独立窗口；Super 合并旧的页内 ToolDialog（只有 --dry-run）已移除。
    assert!(tools.contains("opened => { root.navigate(\"SuperMerge\"); }"), "安卓工具箱 Super 合并卡片应打开独立窗口");
    assert!(tools.contains("opened => { root.navigate(\"Payload\"); }"), "安卓工具箱应有 Payload 提取卡片并打开独立窗口");
    assert!(tools.contains("name: \"Super 合并\"") && tools.contains("name: \"Payload 提取\""));
    assert!(!tools.contains("show-super"), "旧 Super 合并 ToolDialog 应已移除");
    assert!(!tools.contains("super-dir"), "旧 Super 合并 ToolDialog 的字段应已移除");
    assert!(!tools.contains("command-prefix: \"cli storage super-merge --dir \\\"\""), "命令不能还只在页内预演");

    // ROM 工具箱底栏：Payload 提取 / Super 合并 各自开小窗，安卓工具箱仍切主窗页面。
    assert!(rom.contains("QuickLink { label: \"Payload 提取\"; clicked => root.navigate(\"Payload\"); }"));
    assert!(rom.contains("QuickLink { label: \"Super 合并\"; clicked => root.navigate(\"SuperMerge\"); }"));
    assert!(rom.contains("QuickLink { label: \"安卓工具箱\"; clicked => root.navigate(\"AndroidTools\"); }"));
}

#[test]
fn payload_window_is_wired_to_real_storage_commands() {
    let payload = read("ui/PayloadDialog.slint");
    let src = read("src/main.rs");
    let cli = read("../kun-cli/src/mtk_storage.rs");

    // 小窗里的真实交互：选择文件 / 目录、解析清单、逐项勾选、全选、提取选中 / 全部提取。
    for needle in [
        "for part[i] in ActionBridge.payload-parts : PartRow",
        "part-name: part.name;",
        "part-size: part.size;",
        "part-detail: part.detail;",
        "checked: part.selected;",
        "toggled => { ActionBridge.payload-toggle(i); }",
        "ActionBridge.payload-parse();",
        "ActionBridge.pick-payload-file();",
        "ActionBridge.pick-payload-output();",
        "ActionBridge.payload-open-output();",
        "ActionBridge.payload-select-all(true);",
        "ActionBridge.payload-select-all(false);",
        "ActionBridge.payload-extract(all);",
        "root.extract(true);",
        "root.extract(false);",
        "ActionBridge.payload-summary",
        "ActionBridge.payload-busy",
        "ActionBridge.payload-parsed",
        "ActionBridge.payload-selected == 0",
        "\"全部提取\"",
        "\"提取选中分区\"",
        "\"解析清单\"",
        "--partitions",
    ] {
        assert!(payload.contains(needle), "PayloadDialog 缺少真实接线：{needle}");
    }
    // 旧页写死的 6 个分区勾选框不能出现在新窗口里。
    for fake in ["sel-boot", "sel-vendor-boot", "sel-dtbo", "sel-recovery"] {
        assert!(!payload.contains(fake), "新窗口不能残留旧页写死的假勾选框：{fake}");
    }

    // CLI：`storage payload` 必须带 list 明细（名称 / 大小 / 数据段数），`partitions` 数量字段保留。
    assert!(cli.contains("\"list\": list"), "cli storage payload 应输出 list 明细");
    assert!(cli.contains("\"manifestSize\": info.manifest_size"));
    assert!(cli.contains("\"partitions\": info.partitions.len()"), "partitions 数量字段要保留（旧调用方兼容）");
    assert!(cli.contains("\"name\": p.name") && cli.contains("\"dataBytes\": p.data_bytes") && cli.contains("\"operations\": p.operation_count"));

    // Rust 侧：独立窗口 + 自己的 ActionBridge 回调 + 后台线程 + 回写小窗 global。
    assert!(src.contains("let payload_dialog = PayloadDialog::new()?;"));
    assert!(src.contains("app.global::<ActionBridge>().on_show_payload(move || {"));
    assert!(src.contains("payload_dialog.global::<ActionBridge>().on_pick_payload_file("));
    assert!(src.contains("payload_dialog.global::<ActionBridge>().on_pick_payload_output("));
    assert!(src.contains("payload_dialog.global::<ActionBridge>().on_payload_open_output("));
    assert!(src.contains("payload_dialog.global::<ActionBridge>().on_payload_parse("));
    assert!(src.contains("payload_dialog.global::<ActionBridge>().on_payload_toggle("));
    assert!(src.contains("payload_dialog.global::<ActionBridge>().on_payload_select_all("));
    assert!(src.contains("payload_dialog.global::<ActionBridge>().on_payload_extract("));
    assert!(src.contains("payload_dialog.on_close_dialog("));
    assert!(src.contains("payload_dialog.on_navigate("));
    assert!(src.contains("show_payload_dialog_window(&a, &d)"));
    assert!(src.contains("center_window_before_show(d, Some(app.window()), (640.0, 670.0), WindowFrame::Fixed)"));
    assert!(src.contains("sync_theme_globals(&app.global::<Theme>(), &d.global::<Theme>());"));

    // 解析：真实 `cli storage payload --file …`（后台线程）→ 解析 list → 填 Rust 侧勾选状态 → 投影模型。
    let parse_at = src
        .find("payload_dialog.global::<ActionBridge>().on_payload_parse(")
        .expect("缺少解析清单回调");
    let parse_block: String = src[parse_at..].chars().take(4200).collect();
    for needle in [
        "cli storage payload --file \\\"{file}\\\"",
        "std::thread::spawn(move ||",
        "storage_tools_ui::parse_payload_manifest(&raw)",
        "sel.install(parts)",
        "g.set_payload_parsed(parsed);",
        "g.set_payload_busy(false);",
        "sync_payload_dialog_model(&g);",
        "slint::invoke_from_event_loop",
    ] {
        assert!(parse_block.contains(needle), "解析清单回调缺少：{needle}");
    }

    // 提取：真实 `cli storage payload-extract --file … --out … [--partitions "a,b"] --yes`（后台线程）。
    let extract_at = src
        .find("payload_dialog.global::<ActionBridge>().on_payload_extract(")
        .expect("缺少提取回调");
    let extract_block: String = src[extract_at..].chars().take(3600).collect();
    for needle in [
        "let names: Vec<String> = if all {",
        "storage_tools_ui::payload_extract_command(&file, &out, &names)",
        "std::thread::spawn(move ||",
        "storage_tools_ui::payload_extract_result(&raw)",
        "g.set_payload_busy(false);",
        "slint::invoke_from_event_loop",
    ] {
        assert!(extract_block.contains(needle), "提取回调缺少：{needle}");
    }
}

#[test]
fn super_merge_window_is_wired_to_real_super_merge_command() {
    let sm = read("ui/SuperMergeDialog.slint");
    let src = read("src/main.rs");

    for needle in [
        "cli storage super-merge --dir \\\"",
        " --dry-run",
        " --yes",
        " --def \\\"",
        " --out \\\"",
        "sys pick-dir",
        "ActionBridge.sm-busy",
        "\"预演计划\"",
        "\"生成 super.img\"",
        "sm-dir",
        "sm-def",
        "sm-out",
        "sm-advanced-open",
    ] {
        assert!(sm.contains(needle), "SuperMergeDialog 缺少真实接线：{needle}");
    }

    assert!(src.contains("let super_merge_dialog = SuperMergeDialog::new()?;"));
    assert!(src.contains("app.global::<ActionBridge>().on_show_super_merge(move || {"));
    assert!(src.contains("show_super_merge_dialog_window(&a, &d)"));
    assert!(src.contains("center_window_before_show(d, Some(app.window()), (620.0, 520.0), WindowFrame::Resizable)"));
    assert!(src.contains("super_merge_dialog.on_close_dialog("));
    assert!(src.contains("super_merge_dialog.global::<ActionBridge>().on_run("));

    let run_at = src
        .find("super_merge_dialog.global::<ActionBridge>().on_run(")
        .expect("Super 合并小窗必须注册自己的 on_run");
    let run_block: String = src[run_at..].chars().take(4800).collect();
    for needle in [
        "cmd.starts_with(\"cli storage super-merge\")",
        "cmd.ends_with(\" --dry-run\")",
        "std::thread::spawn(move ||",
        "g.set_sm_busy(true);",
        "g.set_sm_busy(false);",
        "storage_tools_ui::super_merge_report(&raw)",
        "storage_tools_ui::cli_error_message(&raw)",
        "slint::invoke_from_event_loop",
        "dispatch_action(&cmd)",
    ] {
        assert!(run_block.contains(needle), "Super 合并 on_run 缺少：{needle}");
    }
    // 三个固件小窗底栏互跳统一走 handle_rom_window_navigate（旧 PayloadPage 已不在）。
    assert!(src.contains("fn handle_rom_window_navigate("));
    assert!(src.contains("rom_tools_dialog.on_navigate("));
    assert!(src.contains("payload_dialog.on_navigate("));
    assert!(src.contains("super_merge_dialog.on_navigate("));
    assert!(src.contains("(\"Payload\", _, Some(p), _)"));
    assert!(src.contains("(\"SuperMerge\", _, _, Some(s))"));
}

#[test]
fn payload_selection_and_report_helpers_exist() {
    let helper = read("src/storage_tools_ui.rs");
    for needle in [
        "pub fn parse_payload_manifest",
        "pub struct PayloadSelection",
        "pub fn install(&mut self, parts: &[PayloadPartInfo])",
        "pub fn toggle(&mut self, index: usize)",
        "pub fn set_all(&mut self, on: bool)",
        "pub fn selected_names(&self) -> Vec<String>",
        "pub fn summary(&self) -> String",
        "pub fn payload_extract_result",
        "pub fn payload_extract_command",
        "pub fn super_merge_report",
        "pub fn cli_error_message",
    ] {
        assert!(helper.contains(needle), "storage_tools_ui 缺少：{needle}");
    }
    // 提取命令的真实形状（--partitions 可选 + 必带 --yes）。
    for needle in [
        "cli storage payload-extract --file \\\"{file}\\\" --out \\\"{out}\\\"",
        " --partitions \\\"{}\\\"",
        "names.join(\",\")",
        "cmd.push_str(\" --yes\")",
    ] {
        assert!(helper.contains(needle), "payload_extract_command 缺少：{needle}");
    }
    assert!(read("src/main.rs").contains("mod storage_tools_ui;"));
    assert!(read("src/main.rs").contains("fn sync_payload_dialog_model(g: &ActionBridge)"));
}
