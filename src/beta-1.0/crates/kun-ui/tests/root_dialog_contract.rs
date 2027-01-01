//! 一键 ROOT 小窗的契约测试。
//!
//! 用户要求：
//! 1. ROOT 页面做成一个窗口：简单、明了、好用、小巧（入口：快捷操作 → ROOT / ADB → 「一键 ROOT」）；
//! 2. 流程：选面具（Magisk / KernelSU / APatch）+ 选原厂镜像 + 选刷入方式（fb / fbd）→ 脱机修补 boot / init_boot →
//!    按所选方式重启并刷入 → 开机后安装并打开对应面具；
//! 3. 2026-12-31：小窗改成和投屏（MirrorDialog）一样的独立顶层窗口（RootDialog inherits Window），
//!    不再嵌在工作台里当覆盖层；
//! 4. 只认真实结果：Rust 侧后台执行 `oneclick_root::run` 并逐步回写阶段状态、结论与 root-busy；
//! 5. 不在小窗里堆分步诊断按钮，也不保留整页 Root / SU 入口；
//! 6. 追加：底栏「安装面具」只按当前选中的面具自动下载并安装对应 APK（不刷机）；
//!    「存放」行可选修补后 boot / init_boot 镜像的存放位置（默认 KunClientState/root-patch）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

#[test]
fn menu_entry_opens_independent_root_window() {
    let wb = read("ui/Workbench.slint");
    let main = read("ui/main.slint");
    let src = read("src/main.rs");
    assert!(wb.contains("\"一键 ROOT\""), "快捷操作菜单缺少「一键 ROOT」");
    assert!(
        wb.contains("if (item == \"一键 ROOT\") { ActionBridge.show-root(); return; }"),
        "run-menu 必须把「一键 ROOT」打开为独立小窗（ActionBridge.show-root）"
    );
    assert!(
        !wb.contains("import { RootDialog }"),
        "Workbench 不应再内嵌 RootDialog（它是独立窗口，不能当子组件用）"
    );
    assert!(!wb.contains("root-open"), "工作台不应再保留 root-open 覆盖层状态");
    assert!(
        main.contains("export { RootDialog } from \"RootDialog.slint\";"),
        "main.slint 必须导出 RootDialog（Rust 侧 RootDialog::new() 需要）"
    );
    assert!(!main.contains("RootSuPage"), "整页 Root / SU 入口应已撤掉，只保留独立小窗");

    // Rust 侧：和投屏小窗同款 —— 单独 new 一个 RootDialog、居中后 show，主窗菜单经 show-root 打开。
    assert!(src.contains("let root_dialog = RootDialog::new()?;"), "Rust 侧必须创建独立的 RootDialog 窗口");
    assert!(src.contains("on_show_root("), "缺少 show-root 回调注册");
    assert!(src.contains("show_root_dialog_window(&a, &d)"), "show-root 必须打开独立小窗");
    assert!(src.contains("root_dialog.on_close_dialog("), "缺少小窗关闭回调");
    assert!(
        src.contains("center_window_before_show(d, Some(app.window()), (468.0, 640.0), WindowFrame::Fixed)"),
        "独立小窗必须像投屏一样居中后再 show，尺寸要和 .slint 首选尺寸一致"
    );
    for needle in ["dst.set_dark(src.get_dark());", "dst.set_accent_choice(src.get_accent_choice());"] {
        assert!(src.contains(needle), "独立小窗打开前应同步主窗主题：{needle}");
    }
}

#[test]
fn root_dialog_is_compact_window_with_fb_fbd_choice() {
    let dlg = read("ui/RootDialog.slint");
    assert!(
        dlg.contains("export component RootDialog inherits Window"),
        "RootDialog 必须和投屏小窗（MirrorDialog）一样是独立 Window，不能再是 Rectangle 覆盖层"
    );
    assert!(dlg.contains("title: \"KunClient · 一键 ROOT\""), "独立窗口缺少标题");
    assert!(dlg.contains("callback close-dialog();"), "小窗缺少 close-dialog 回调");
    assert!(
        dlg.contains("ActionBridge.run(\"m:one-click-root\""),
        "小窗主按钮必须发 m:one-click-root"
    );
    assert!(dlg.contains("ActionBridge.status") && dlg.contains("ActionBridge.output"), "小窗必须显示状态与结论");
    // 多面具：六种面具的切换 chip，绑定到 ActionBridge.root-manager。
    for (label, id) in [
        ("Magisk", "magisk"),
        ("Magisk Alpha", "magisk_alpha"),
        ("APatch", "apatch"),
        ("KernelSU", "kernelsu"),
        ("KernelSU Next", "kernelsu_next"),
        ("SukiSU", "sukisu"),
    ] {
        assert!(dlg.contains(&format!("label: \"{label}\"")), "小窗缺少 {label} 面具选项");
        assert!(dlg.contains(&format!("ActionBridge.root-manager = \"{id}\"")), "点 {label} 未绑定 root-manager");
        assert!(
            dlg.contains(&format!("ActionBridge.root-manager == \"{id}\"")),
            "{label} 未绑定选中态"
        );
    }
    // 刷入方式：fb（Bootloader Fastboot）/ fbd（FastbootD 用户态），绑定到 ActionBridge.root-flash-mode。
    assert!(dlg.contains("label: \"Fastboot（fb）\""), "小窗缺少 fb 刷入方式选项");
    assert!(dlg.contains("label: \"FastbootD（fbd）\""), "小窗缺少 fbd 刷入方式选项");
    assert!(dlg.contains("ActionBridge.root-flash-mode = \"fb\""), "点 fb 未绑定 root-flash-mode");
    assert!(dlg.contains("ActionBridge.root-flash-mode = \"fbd\""), "点 fbd 未绑定 root-flash-mode");
    assert!(
        dlg.contains("ActionBridge.root-flash-mode == \"fbd\"")
            && dlg.contains("ActionBridge.root-flash-mode != \"fbd\""),
        "fb / fbd 未绑定选中态"
    );
    assert_eq!(dlg.matches("SelectChip {").count(), 8, "小窗应有 6 个面具 + 2 个刷入方式选项");
    assert!(dlg.contains("ActionBridge.pick-root-image()"), "小窗缺少「选择镜像…」入口");
    assert!(dlg.contains("ActionBridge.root-image-info"), "小窗必须显示已选镜像摘要");
    // 存放位置：默认由 Rust 填 root-patch，点「选择位置…」走 pick-root-output-dir。
    assert!(dlg.contains("ActionBridge.pick-root-output-dir()"), "小窗缺少「选择位置…」入口");
    assert!(dlg.contains("ActionBridge.root-output-dir"), "小窗必须显示修补后镜像的存放位置");
    // 底栏「安装面具」：只安装所选面具的 APK（不刷机）。
    assert!(
        dlg.contains("ActionBridge.run(\"m:root-install-manager\""),
        "小窗「安装面具」按钮必须发 m:root-install-manager"
    );
    assert!(dlg.contains("text: \"安装面具\""), "小窗底栏缺少「安装面具」按钮");
    assert!(dlg.contains("ActionBridge.root-busy"), "小窗必须用 root-busy 禁用执行中的操作");
    // 简单小巧：只保留一个主按钮 + 「选择镜像… / 选择位置… / 安装面具 / 关闭」四个辅助按钮，不堆分步诊断按钮。
    assert_eq!(dlg.matches("AccentButton {").count(), 1, "小窗只应有一个主按钮（AccentButton）");
    assert_eq!(
        dlg.matches("GhostButton {").count(),
        4,
        "小窗应有「选择镜像…」「选择位置…」「安装面具」「关闭」四个 GhostButton"
    );
    assert!(
        dlg.contains("text: \"选择镜像…\"")
            && dlg.contains("text: \"选择位置…\"")
            && dlg.contains("text: \"安装面具\"")
            && dlg.contains("text: \"关闭\""),
        "辅助按钮文案不符"
    );
    for removed in ["adb root\"", "检查当前权限", "adb devices", "一键 ROOT 小窗的遮罩"] {
        assert!(!dlg.contains(removed), "小窗不应再堆分步诊断按钮 / 覆盖层：{removed}");
    }
    // 整页 Root / SU 已撤掉：RootDialog 是 Window，不能再被页面当子组件嵌。
    assert!(
        !Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/pages/RootSuPage.slint").exists(),
        "RootSuPage.slint 应已随小窗独立窗口化撤掉"
    );
}

#[test]
fn rust_side_runs_one_click_root_in_background() {
    let src = read("src/main.rs");
    let engine = read("src/root_engine.rs");
    let flow = read("src/oneclick_root.rs");
    assert!(src.contains("mod oneclick_root;"), "main.rs 缺少 oneclick_root 模块");
    assert!(src.contains("mod root_engine;"), "main.rs 缺少 root_engine 模块");
    assert!(src.contains("\"one-click-root\" =>"), "handle_menu_action 缺少 one-click-root 分支");
    assert!(
        src.contains("let one_click = cmd == \"m:one-click-root\";")
            && src.contains("let install_only = cmd == \"m:root-install-manager\";"),
        "小窗 on_run 必须同时处理 m:one-click-root 与 m:root-install-manager"
    );
    assert!(src.contains("oneclick_root::run(&req, &mut log, &mut status_cb)"), "未调用新版 oneclick_root::run");
    assert!(
        src.contains("oneclick_root::install_manager(&req, &mut log, &mut status_cb)"),
        "「安装面具」未调用 oneclick_root::install_manager"
    );
    assert!(
        src.contains("let what = if one_click { \"一键 ROOT\" } else { \"安装面具\" };")
            && src.contains("record_non_edl_operation(what, report.ok, &report.status, \"\")"),
        "一键 ROOT / 安装面具 结果应写入刷机记录"
    );
    // 小窗自己的 ActionBridge（独立窗口各有一份 global，不能挂到主窗 bridge 上）：
    // 「选择镜像…」回调写到小窗自己的 ActionBridge.root-image / root-image-info。
    assert!(
        src.contains("root_dialog.global::<ActionBridge>().on_pick_root_image("),
        "缺少小窗自己的「选择镜像…」回调注册"
    );
    assert!(src.contains("g.set_root_image(path.clone().into());"), "选择镜像后未回写 root-image");
    // 「选择位置…」：目录选择（kind = "dir"）+ 写回 root-output-dir；启动时默认填 root-patch。
    assert!(
        src.contains("root_dialog.global::<ActionBridge>().on_pick_root_output_dir("),
        "缺少小窗自己的「选择位置…」回调注册"
    );
    assert!(
        src.contains("choose_system_path(\"dir\", \"选择修补后 boot / init_boot 镜像的存放位置\""),
        "「选择位置…」必须打开目录选择器"
    );
    assert!(
        src.contains("set_root_output_dir(path.clone().into())"),
        "选择位置后未回写 root-output-dir"
    );
    assert!(
        src.contains("set_root_output_dir(") && src.contains(".join(\"root-patch\")"),
        "启动时应把默认存放位置（KunClientState/root-patch）填进小窗"
    );
    assert!(
        src.contains("root_dialog.global::<ActionBridge>().on_run("),
        "小窗自己的 ActionBridge 必须注册 on_run（否则点一键 ROOT 没反应）"
    );
    // 后台分支必须用线程 + invoke_from_event_loop 回写 UI，并在结束/取消后解除 root-busy。
    let at = src
        .find("root_dialog.global::<ActionBridge>().on_run(")
        .expect("缺少小窗 on_run 注册");
    let block: String = src[at..].chars().take(9000).collect();
    assert!(block.contains("m:one-click-root"), "小窗 on_run 未处理 m:one-click-root");
    assert!(block.contains("m:root-install-manager"), "小窗 on_run 未处理 m:root-install-manager");
    assert!(block.contains("std::thread::spawn(move ||"), "一键 ROOT / 安装面具必须在后台线程执行");
    assert!(block.contains("g.set_root_busy(true);"), "开始时应置 root-busy");
    assert!(block.contains("g.set_root_busy(false);"), "结束（或取消）后应解除 root-busy");
    assert!(block.contains("slint::invoke_from_event_loop"), "完成后必须回到 UI 线程回写状态/结果");
    assert!(block.contains("g.set_status(status.into());"), "未回写状态");
    assert!(block.contains("g.set_output(output.into());"), "未回写结论");
    assert!(block.contains("g.get_root_manager()") && block.contains("g.get_root_image()"), "后台分支未读取面具/镜像选择");
    assert!(block.contains("g.get_root_flash_mode()"), "后台分支未读取刷入方式（fb / fbd）");
    assert!(block.contains("flash_mode: g.get_root_flash_mode().to_string()") || block.contains("flash_mode:"), "RootRequest 未带 flash_mode");
    assert!(block.contains("g.get_root_output_dir()"), "后台分支未读取修补后镜像的存放位置");
    assert!(block.contains("output_dir: g.get_root_output_dir().to_string()"), "RootRequest 未带 output_dir");

    // 刷入方式：fb = Bootloader Fastboot，fbd = FastbootD 用户态；用户选哪种就按哪种刷。
    assert!(engine.contains("pub enum FlashMode"), "root_engine 缺少 FlashMode 枚举");
    assert!(engine.contains("\"fbd\""), "FlashMode::from_id 未识别 fbd");
    assert!(engine.contains("AdbRebootMode::Fastboot"), "fbd 方式需支持 adb reboot fastboot 直接进 FastbootD");
    assert!(engine.contains("fastboot reboot fastboot") || engine.contains("&[\"reboot\", sub]"), "缺少 FastbootD 切换命令");
    assert!(engine.contains("is-userspace"), "等待 fastboot 模式时需核对 is-userspace");
    assert!(flow.contains("FlashMode::from_id(&req.flash_mode)"), "oneclick_root 未解析请求里的刷入方式");
    assert!(flow.contains("flash_mode,"), "oneclick_root 未把刷入方式传给 flash_patched");

    // 流程 = 脱机修补 → 校验 → 刷入 → 重启等开机 → 下载并安装面具；三种面具都要有动作。
    for step in [
        "discover_device",
        "prepare_stock_image",
        "patch_magisk",
        "patch_kernelsu",
        "patch_apatch",
        "verify_patched",
        "flash_patched",
        "fastboot_reboot",
        "wait_system_boot",
        "ensure_manager_apk",
        "install_and_open_manager",
    ] {
        assert!(flow.contains(step), "一键 ROOT 编排缺少步骤：{step}");
    }
    assert!(engine.contains("fastboot flash") || engine.contains("&[\"flash\""), "刷入必须走 fastboot flash");
    assert!(engine.contains("fastbootd"), "缺少 FastbootD 相关实现");
    assert!(engine.contains("root-patch") || flow.contains("root-patch"), "修补镜像应保留到 root-patch 目录");
    assert!(engine.contains("kunawa.cn/assets/root/") || engine.contains("apk_primary_url"), "面具 APK 应走官方托管地址");
    assert!(engine.contains("apk_sha256"), "面具 APK 应做 SHA256 校验");

    // 追加能力①：安装面具（独立动作，不刷机）——只允许 ADB 在线设备，下载校验 APK 后 adb install -r 并打开。
    assert!(flow.contains("pub fn install_manager("), "oneclick_root 缺少 install_manager（「安装面具」按钮）");
    let im_at = flow.find("fn install_manager_inner(").expect("缺少 install_manager_inner");
    let im_block: String = flow[im_at..].chars().take(4200).collect();
    assert!(im_block.contains("discover_device"), "安装面具需先检测设备");
    assert!(
        im_block.contains("DeviceMode::Adb"),
        "安装面具要求手机已开机在系统内（ADB 在线），否则给出明确提示"
    );
    assert!(im_block.contains("ensure_manager_apk"), "安装面具必须自动下载 / 校验当前所选面具的 APK");
    assert!(im_block.contains("install_and_open_manager"), "安装面具必须 adb install 并打开面具");
    assert!(
        im_block.contains("不会修改 boot / init_boot"),
        "安装面具结论需说明只装 App、不改 boot / init_boot"
    );

    // 追加能力②：修补后 boot / init_boot 的存放位置可选（空 = 默认 root-patch）。
    assert!(flow.contains("pub output_dir: String"), "RootRequest 缺少 output_dir 字段");
    assert!(
        flow.contains("req.output_dir.trim()"),
        "oneclick_root 未按请求里的 output_dir 决定修补后镜像存放位置"
    );
}
