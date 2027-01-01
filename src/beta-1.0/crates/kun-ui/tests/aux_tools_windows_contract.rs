//! 辅助功能「安卓常用」窗口化契约（2027-01-01）。
//!
//! 用户截图指着 安卓常用 的 6 项要求：
//!   · 这些功能不要再是主窗整页（「我不想要那么多页面」）：一个功能一个窗口；
//!   · 命令行和之前一样直接调用 cmd 窗口；
//!   · 云端驱动点击后直接下载并打开安装（不再进页面）；
//!   · APK 管理 / 文件传输 / GPT 分区 各开一个一键 ROOT 同款独立顶层窗口；
//!   · 固件校验仍走本地文件选择 → SHA-256（本来就不是页面）。
//!
//! 同时把历史上已经不可达的旧页（DeviceHome / ScreenMirror / EdlFlash / FastbootFlash /
//! RecoveryFlash / BatchFlash / OnePlusFlash / XiaomiFastboot）从主窗路由与文件目录里全部清掉，
//! 主窗只保留工作台 + 刷机记录（Logs） + 问题反馈（Feedback）。

use std::path::{Path, PathBuf};

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

fn ui_page(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/pages").join(name)
}

#[test]
fn aux_tools_are_windows_or_direct_actions_not_main_pages() {
    let wb = read("ui/Workbench.slint");
    let main = read("ui/main.slint");
    let action = read("ui/action.slint");

    // 1) page-key 不再把这 5 项映射为主窗整页。
    for (item, old_page) in [
        ("命令行", "CommandConsole"),
        ("APK 管理", "AppManager"),
        ("文件传输", "FileTransfer"),
        ("GPT 分区", "VisualFlash"),
        ("云端驱动", "CloudDriver"),
    ] {
        assert!(
            !wb.contains(&format!("if (item == \"{item}\") {{ return \"{old_page}\"; }}")),
            "「{item}」不应再路由到主窗页面 {old_page}"
        );
        assert!(
            !main.contains(&format!("if root.current-page == \"{old_page}\" :")),
            "main.slint 不应再挂载 {old_page} 页面"
        );
    }

    // 2) run-menu：命令行直接开 cmd.exe（和之前「命令行（新窗口）」同一调用），
    //    三个工具开独立窗口，云端驱动直接下载并拉起安装。
    for needle in [
        "if (item == \"命令行\") { ActionBridge.open-console(\"cmd.exe\", root.dir); return; }",
        "if (item == \"APK 管理\") { ActionBridge.show-app-manager(); return; }",
        "if (item == \"文件传输\") { ActionBridge.show-file-transfer(); return; }",
        "if (item == \"GPT 分区\") { ActionBridge.show-gpt-partition(); return; }",
        "if (item == \"云端驱动\") { ActionBridge.install-cloud-driver(); return; }",
    ] {
        assert!(wb.contains(needle), "Workbench run-menu 缺少：{needle}");
    }
    for cb in [
        "callback show-app-manager();",
        "callback show-file-transfer();",
        "callback show-gpt-partition();",
        "callback install-cloud-driver();",
    ] {
        assert!(action.contains(cb), "ActionBridge 缺少回调 {cb}");
    }

    // 3) 三个窗口：都是独立顶层 Window（与 RootDialog 同款），带关闭回调，内容复用原页面组件。
    for (file, comp, page, page_import) in [
        ("ui/AppManagerDialog.slint", "export component AppManagerDialog inherits Window", "AppManagerPage", "pages/AppManagerPage.slint"),
        ("ui/FileTransferDialog.slint", "export component FileTransferDialog inherits Window", "FileTransferPage", "pages/FileTransferPage.slint"),
        ("ui/GptPartitionDialog.slint", "export component GptPartitionDialog inherits Window", "VisualFlashPage", "pages/VisualFlashPage.slint"),
    ] {
        let text = read(file);
        assert!(text.contains(comp), "{file} 必须是独立 Window：{comp}");
        assert!(text.contains("callback close-dialog();"), "{file} 缺少关闭回调");
        assert!(text.contains("icon: @image-url(\"assets/logo.png\");"), "{file} 需要与一键 ROOT 同款窗口图标");
        assert!(text.contains(&format!("import {{ {page} }} from \"{page_import}\";")), "{file} 应复用 {page}");
        assert!(text.contains(&format!("{page} {{")), "{file} 未挂载 {page}");
    }

    // 4) main.slint 只导出窗口类型、不再在主窗树里挂这三页；主窗路由只剩 Logs / Feedback。
    for needle in [
        "export { AppManagerDialog } from \"AppManagerDialog.slint\";",
        "export { FileTransferDialog } from \"FileTransferDialog.slint\";",
        "export { GptPartitionDialog } from \"GptPartitionDialog.slint\";",
    ] {
        assert!(main.contains(needle), "main.slint 缺少窗口导出：{needle}");
    }
    assert!(!main.contains("import { AppManagerPage }"), "AppManagerPage 不应再直接挂在主窗");
    assert!(!main.contains("import { FileTransferPage }"), "FileTransferPage 不应再直接挂在主窗");
    assert!(!main.contains("import { VisualFlashPage }"), "VisualFlashPage 不应再直接挂在主窗");
    // 主窗当前页路由只允许 Logs / Feedback。
    let mut routes = Vec::new();
    for line in main.lines() {
        if let Some(rest) = line.trim().strip_prefix("if root.current-page == \"") {
            if let Some(end) = rest.find('"') {
                let key = &rest[..end];
                if !key.is_empty() {
                    routes.push(key.to_string());
                }
            }
        }
    }
    routes.sort();
    routes.dedup();
    assert_eq!(routes, vec!["Feedback".to_string(), "Logs".to_string()], "主窗只应保留 Logs / Feedback 两个整页入口");

    // 5) Rust 侧：三个窗口 new + 打开前同步主题/居中 + 关闭隐藏 + 本窗 ActionBridge::on_run 接线（真实命令 + 订阅闸门）。
    let src = read("src/main.rs");
    for needle in [
        "let app_manager_dialog = AppManagerDialog::new()?;",
        "let file_transfer_dialog = FileTransferDialog::new()?;",
        "let gpt_partition_dialog = GptPartitionDialog::new()?;",
        "on_show_app_manager(move ||",
        "on_show_file_transfer(move ||",
        "on_show_gpt_partition(move ||",
        "fn show_app_manager_dialog_window(app: &AppWindow, d: &AppManagerDialog)",
        "fn show_file_transfer_dialog_window(app: &AppWindow, d: &FileTransferDialog)",
        "fn show_gpt_partition_dialog_window(app: &AppWindow, d: &GptPartitionDialog)",
        "macro_rules! wire_aux_dialog_run_and_close",
        "wire_aux_dialog_run_and_close!(app_manager_dialog, app);",
        "wire_aux_dialog_run_and_close!(file_transfer_dialog, app);",
        "wire_aux_dialog_run_and_close!(gpt_partition_dialog, app);",
        "let (status, output) = dispatch_action(&cmd);",
        "if let Some(reason) = subscription_block(&cmd)",
        "$dialog.on_close_dialog(move ||",
        "sync_theme_globals(&app.global::<Theme>(), &d.global::<Theme>());",
    ] {
        assert!(src.contains(needle), "main.rs 缺少窗口化接线：{needle}");
    }
}

#[test]
fn cloud_driver_menu_downloads_and_opens_installer_directly() {
    let src = read("src/main.rs");
    let wb = read("ui/Workbench.slint");

    assert!(wb.contains("if (item == \"云端驱动\") { ActionBridge.install-cloud-driver(); return; }"));
    assert!(
        src.contains("app.global::<ActionBridge>().on_install_cloud_driver(move ||"),
        "主窗 ActionBridge 必须接住 install-cloud-driver（否则菜单点了没反应）"
    );
    assert!(src.contains("install_cloud_driver_direct(weak_driver_install.clone());"));
    let start = src.find("fn install_cloud_driver_direct").expect("缺少 install_cloud_driver_direct");
    let body: String = src[start..].chars().take(4200).collect();
    assert!(body.contains("api_request(\"GET\", \"/api/v2/packages/drivers\""), "直装流程要拉云端驱动清单");
    assert!(body.contains("safe_driver_name(&entry.name)"), "文件名仍要白名单校验");
    assert!(body.contains("driver_is_downloaded(&dir, &entry)"), "已下载过要直接拉起安装，不重复下载");
    assert!(body.contains("download_cloud_driver(weak, entry.url.clone(), true)"), "没下载过则下载并自动安装");
    assert!(body.contains("run_cloud_driver_installer(weak, name)"), "已下载时直接运行安装包");

    // 下载完成后自动拉起安装包；启动安装包走管理员权限（UAC）。
    let dl = src.find("fn download_cloud_driver").expect("缺少 download_cloud_driver");
    let dl_body: &str = &src[dl..dl + 9000.min(src.len() - dl)];
    assert!(dl_body.contains("auto_run: bool"), "download_cloud_driver 需要 auto_run 参数");
    assert!(dl_body.contains("run_cloud_driver_installer(weak_done.clone(), file_name_done)"), "下载完成后要自动打开安装程序");
    let run = src.find("fn run_cloud_driver_installer").expect("缺少 run_cloud_driver_installer");
    let run_body: &str = &src[run..run + 3200.min(src.len() - run)];
    assert!(run_body.contains("Start-Process -FilePath '{escaped}' -Verb RunAs"), "驱动安装包必须以管理员身份启动");
    assert!(run_body.contains("push_log(&weak, store"), "直装结果必须写进主窗操作日志，用户才看得到");
    // 云端驱动旧页面已删除，不再有切页刷新监听。
    assert!(!src.contains("page.as_str() == \"CloudDriver\""), "云端驱动页已删除，不应再监听切页刷新");
    assert!(!ui_page("CloudDriverPage.slint").exists(), "CloudDriverPage.slint 已删除");
}

#[test]
fn old_tool_pages_and_dead_pages_are_deleted() {
    // 主窗工具页全部撤掉；页面目录只留仍被窗口或主窗使用的 5 个内容组件。
    for dead in [
        "CommandConsolePage.slint",
        "CloudDriverPage.slint",
        "DeviceHomePage.slint",
        "ScreenMirrorPage.slint",
        "EdlFlashPage.slint",
        "FastbootFlashPage.slint",
        "RecoveryFlashPage.slint",
        "BatchFlashPage.slint",
        "OnePlusFlashPage.slint",
        "XiaomiFastbootPage.slint",
        "PayloadPage.slint",
    ] {
        assert!(!ui_page(dead).exists(), "{dead} 应已随页面清理删除");
    }
    for keep in [
        "AppManagerPage.slint",
        "FileTransferPage.slint",
        "VisualFlashPage.slint",
        "LogsPage.slint",
        "FeedbackPage.slint",
    ] {
        assert!(ui_page(keep).is_file(), "仍被窗口使用的 {keep} 不能误删");
    }
    // 全 ui/ 不得再引用这些已删除的页面组件。
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    let mut stack = vec![ui];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if p.extension().and_then(|s| s.to_str()) != Some("slint") {
                continue;
            }
            let text = std::fs::read_to_string(&p).unwrap_or_default();
            let code_lines: String = text
                .lines()
                .filter(|line| !line.trim_start().starts_with("//"))
                .collect::<Vec<_>>()
                .join("\n");
            for dead in [
                "CommandConsolePage",
                "CloudDriverPage",
                "DeviceHomePage",
                "ScreenMirrorPage",
                "EdlFlashPage",
                "FastbootFlashPage",
                "RecoveryFlashPage",
                "BatchFlashPage",
                "OnePlusFlashPage",
                "XiaomiFastbootPage",
                "PayloadPage",
            ] {
                assert!(!code_lines.contains(dead), "{} 仍引用已删除的 {dead}", p.display());
            }
        }
    }
    // plain_text 页面名映射同步瘦身，只保留仍在用的两个整页。
    let plain = read("src/plain_text.rs");
    let pn = plain.find("fn page_name(key: &str)").expect("缺少 page_name");
    let pn_body = &plain[pn..pn + 500.min(plain.len() - pn)];
    assert!(pn_body.contains("\"Logs\" => \"操作日志\""));
    assert!(pn_body.contains("\"Feedback\" => \"问题反馈\""));
    for dead_name in ["CommandConsole", "CloudDriver", "AppManager", "FileTransfer", "VisualFlash", "DeviceHome"] {
        assert!(!pn_body.contains(dead_name), "page_name 不应再保留已删页面 {dead_name}");
    }
}

#[test]
fn firmware_verify_and_cmd_console_remain_direct_commands() {
    let wb = read("ui/Workbench.slint");
    let src = read("src/main.rs");
    // 固件校验仍不是页面：菜单命令 → 原生文件框 → 流式 SHA-256。
    assert!(wb.contains("if (item == \"固件校验\") { return \"m:verify-firmware\"; }"));
    assert!(!wb.contains("if (item == \"固件校验\") { return \"VerifyFirmware\"; }"));
    assert!(src.contains("\"verify-firmware\" =>"));
    // 命令行：直连 cmd.exe 窗口，不再走 CommandConsole 页面。
    assert!(wb.contains("if (item == \"命令行\") { ActionBridge.open-console(\"cmd.exe\", root.dir); return; }"));
    let oc = src.find("bridge.on_open_console").expect("缺少 on_open_console 接线");
    let oc_body: &str = &src[oc..oc + 1800.min(src.len() - oc)];
    assert!(oc_body.contains("open_console(&program, &cwd)"), "open-console 必须真的开系统控制台窗口");
    assert!(src.contains("fn open_console("), "缺少 open_console 实现");
}
