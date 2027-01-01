//! 「镜像与 ROM 工具」独立小窗的契约测试。
//!
//! 用户要求（2027-01-01）：
//! 1. 不做安卓工具箱里的卡片（「我不要你做卡片」）；
//! 2. 做成一键 ROOT 小窗（RootDialog）那种独立顶层窗口（ImageToolsDialog inherits Window），
//!    入口在工作台「ROM功能」菜单；
//! 3. 六个工具（AVB 信息 / AVB 签名 / 镜像浏览 / 小米 OTA 查询 / 欧加 ROM 直链 / scatter 转 XML）
//!    全部落到真实 kunclient-cli 子命令；执行在后台线程，状态 / 结果回写小窗自己的 global
//!    （Slint 的 global 每个窗口实例一份，不能挂到主窗的 bridge 上）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

/// 六个工具：菜单项名 / ActionBridge 的 tool key / 小窗页签 label。
const TOOLS: [(&str, &str, &str); 6] = [
    ("AVB 信息", "avb-info", "AVB 信息"),
    ("AVB 签名", "avb-sign", "AVB 签名"),
    ("镜像浏览", "image-ls", "镜像浏览"),
    ("小米 OTA 查询", "xiaomi-ota", "小米 OTA 查询"),
    ("欧加 ROM 直链", "oplus-rom", "欧加 ROM 直链"),
    ("scatter 转 XML", "scatter-xml", "scatter 转 XML"),
];

#[test]
fn image_tools_is_an_independent_window_not_cards_in_android_tools() {
    let main = read("ui/main.slint");
    let dlg = read("ui/ImageToolsDialog.slint");
    let wb = read("ui/Workbench.slint");

    // 独立窗口：main.slint 只导出类型，不能在主窗组件树里嵌。
    assert!(
        main.contains("export { ImageToolsDialog } from \"ImageToolsDialog.slint\";"),
        "main.slint 必须导出 ImageToolsDialog（Rust 侧 ImageToolsDialog::new() 需要）"
    );
    assert!(!main.contains("import { ImageToolsDialog }"), "ImageToolsDialog 是独立 Window，不能当子组件用");
    assert!(Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/ImageToolsDialog.slint").is_file());

    // 用户否决卡片方案，并要求把卡片式安卓工具箱页整页删除（2027-01-01）：
    // 页面文件不存在，主窗也不再引用它，更不会出现这些工具的卡片入口。
    assert!(
        !Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/pages/AndroidToolsPage.slint").exists(),
        "安卓工具箱卡片页（AndroidToolsPage.slint）已按用户要求删除"
    );
    assert!(!main.contains("AndroidToolsPage"), "main.slint 不应再引用已删除的安卓工具箱卡片页");
    assert!(!main.contains("current-page == \"AndroidTools\""), "不应再保留 AndroidTools 页面路由");

    // 和 RootDialog 同款独立 Window。
    assert!(
        dlg.contains("export component ImageToolsDialog inherits Window"),
        "ImageToolsDialog 必须和 RootDialog 一样是独立 Window，不能是卡片 / Rectangle 覆盖层"
    );
    assert!(dlg.contains("title: \"KunClient · 镜像与 ROM 工具\""), "独立窗口缺少标题");
    assert!(dlg.contains("icon: @image-url(\"assets/logo.png\");"), "独立窗口缺少窗口图标");
    assert!(dlg.contains("callback close-dialog();"), "小窗缺少 close-dialog 回调");

    // 六个工具页签 + 选中态 + 切换。
    for (_, key, label) in TOOLS {
        assert!(dlg.contains(&format!("label: \"{label}\"")), "小窗缺少「{label}」工具页签");
        assert!(dlg.contains(&format!("ActionBridge.image-tool == \"{key}\"")), "「{label}」未绑定选中态");
        assert!(dlg.contains(&format!("ActionBridge.image-tool = \"{key}\"")), "点「{label}」未切换工具");
    }

    // 六个工具全部落到真实 CLI 命令（与 kun-cli 子命令参数一致）。
    for needle in [
        "cli tools avb-info --file \\\"",
        "cli tools avb-hash-footer --image \\\"",
        "\\\" --key \\\"",
        "\\\" --partition ",
        "cli tools image-ls --file \\\"",
        "\\\" --path \\\"",
        "cli tools xiaomi-ota --codename ",
        " --version ",
        " --android ",
        "cli tools oplus-rom --search \\\"",
        "cli mtk scatter-xml --file \\\"",
        "ActionBridge.run(cmd, \"ImageTools\")",
        "ActionBridge.it-busy",
        "ActionBridge.pick-image-tool-file(\"avb\")",
        "ActionBridge.pick-image-tool-file(\"sign-image\")",
        "ActionBridge.pick-image-tool-file(\"sign-key\")",
        "ActionBridge.pick-image-tool-file(\"ls-file\")",
        "ActionBridge.pick-image-tool-file(\"scatter\")",
    ] {
        assert!(dlg.contains(needle), "ImageToolsDialog 缺少真实命令 / 接线：{needle}");
    }
    assert!(!dlg.contains("ActionBridge.run(\"placeholder:"), "小窗不能放占位按钮");

    // 入口：工作台「ROM功能」菜单里的分组 + 六个入口，各自直达对应工具。
    assert!(wb.contains("\"── 镜像与 ROM 工具 ──\""), "ROM 菜单缺少镜像与 ROM 工具分组");
    for (item, key, _) in TOOLS {
        assert!(
            wb.contains(&format!("if (item == \"{item}\") {{ ActionBridge.show-image-tools(\"{key}\"); return; }}")),
            "run-menu 缺少「{item}」→ ActionBridge.show-image-tools(\"{key}\") 分支"
        );
    }
}

#[test]
fn rust_side_wires_image_tools_window_with_own_bridge() {
    let src = read("src/main.rs");
    // 和 RootDialog / MirrorDialog 同款：单独 new 一个 Window，经 on_show_image_tools 打开并定位工具。
    assert!(
        src.contains("let image_tools_dialog = ImageToolsDialog::new()?;"),
        "Rust 侧必须创建独立的 ImageToolsDialog 窗口"
    );
    assert!(src.contains("on_show_image_tools("), "缺少 show-image-tools 回调注册");
    assert!(
        src.contains("show_image_tools_dialog_window(&a, &d, key.as_str())"),
        "show-image-tools 必须打开独立小窗并带上工具 key"
    );
    assert!(src.contains("image_tools_dialog.on_close_dialog("), "缺少小窗关闭回调");
    assert!(
        src.contains("center_window_before_show(d, Some(app.window()), (560.0, 600.0), WindowFrame::Fixed)"),
        "独立小窗必须像一键 ROOT 一样居中后再 show，尺寸要和 .slint 首选尺寸一致"
    );
    assert!(
        src.contains("sync_theme_globals(&app.global::<Theme>(), &d.global::<Theme>());"),
        "独立小窗打开前应同步主窗主题（独立 Window 的 Theme 是另一份 global）"
    );

    // 「选择…」按钮：小窗自己的回调，按 kind 打开系统文件对话框并写回小窗自己的 global。
    assert!(
        src.contains("image_tools_dialog.global::<ActionBridge>().on_pick_image_tool_file("),
        "缺少小窗自己的「选择…」回调注册"
    );
    for setter in [
        "g.set_it_avb_file(path.into())",
        "g.set_it_sign_image(path.into())",
        "g.set_it_sign_key(path.into())",
        "g.set_it_ls_file(path.into())",
        "g.set_it_scatter_file(path.into())",
    ] {
        assert!(src.contains(setter), "选择文件后未回写对应字段：{setter}");
    }

    // 小窗自己的 on_run：后台线程执行 + 回写小窗自己的 status / output / it-busy。
    let at = src
        .find("image_tools_dialog.global::<ActionBridge>().on_run(")
        .expect("小窗自己的 ActionBridge 必须注册 on_run（否则点按钮没反应）");
    let block: String = src[at..].chars().take(3200).collect();
    assert!(block.contains("std::thread::spawn(move ||"), "六个工具的执行必须放后台线程（大镜像 / 网络查询不卡窗口）");
    assert!(block.contains("g.set_it_busy(true);"), "开始时应置 it-busy");
    assert!(block.contains("g.set_it_busy(false);"), "完成后应解除 it-busy");
    assert!(block.contains("slint::invoke_from_event_loop"), "完成后必须回到 UI 线程回写状态 / 结果");
    assert!(block.contains("g.set_status(status.into());"), "未回写状态");
    assert!(block.contains("g.set_output(output.into());"), "未回写结果");
}
