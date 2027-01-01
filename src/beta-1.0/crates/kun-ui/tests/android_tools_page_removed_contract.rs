//! 「类似安卓工具箱这种卡片式界面全部删除」的契约测试（2027-01-01）。
//!
//! 用户看到 1.0.18 里还留着「安卓工具箱」整页卡片网格（ToolCard + 「打开 ›」），
//! 要求把这种界面全部删除，并把项目里类似的东西全部查一遍。
//!
//! 全项目排查结论（本测试锁死）：
//!   · ui/ 下只有 AndroidToolsPage.slint 这一处「工具卡片网格」界面（ToolCard / 「打开 ›」）；
//!   · 它已整页删除：文件不存在，main.slint 不再 import / 路由，ROM 工具箱底栏不再有「安卓工具箱」链接，
//!     plain_text 的页面名映射也同步移除；
//!   · 其它工具入口不受影响：仍从工作台菜单打开各自的一键 ROOT 同款独立小窗（不做卡片）。

use std::path::{Path, PathBuf};

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

fn ui_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("ui")
}

fn collect_files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_files(&p, ext, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some(ext) {
            out.push(p);
        }
    }
}

#[test]
fn android_tools_card_page_is_deleted_and_no_card_grid_page_remains_in_ui() {
    // 1) 原页面文件已删除。
    assert!(
        !Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/pages/AndroidToolsPage.slint").exists(),
        "安卓工具箱卡片页 AndroidToolsPage.slint 必须已删除"
    );

    // 2) 全 ui/ 再查一遍：不能残留 ToolCard / 「打开 ›」卡片网格 / AndroidToolsPage 引用。
    let mut files = Vec::new();
    collect_files(&ui_dir(), "slint", &mut files);
    assert!(files.len() > 20, "ui 目录应包含主窗、对话框与其余页面");
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap_or_default();
        let name = f.file_name().and_then(|s| s.to_str()).unwrap_or("");
        assert!(!text.contains("ToolCard"), "{name} 仍残留工具卡片网格 component ToolCard");
        assert!(!text.contains("打开 ›"), "{name} 仍残留「打开 ›」卡片入口");
        assert!(!text.contains("AndroidToolsPage"), "{name} 仍引用已删除的 AndroidToolsPage");
        assert!(
            !text.contains("current-page == \"AndroidTools\"") && !text.contains("navigate(\"AndroidTools\")"),
            "{name} 仍有指向已删除安卓工具箱页的路由"
        );
    }

    // 3) main.slint：不再 import / 路由；原 AndroidTools 分支位置不再残留任何页面组件。
    let main = read("ui/main.slint");
    assert!(!main.contains("AndroidToolsPage"));
    assert!(!main.contains("pages/AndroidToolsPage.slint"));
    assert!(!main.contains("\"AndroidTools\""), "main.slint 不应再出现 AndroidTools 页面 key");

    // 4) ROM 工具箱底栏：删掉「安卓工具箱」QuickLink，保留 Payload / Super 合并。
    let rom = read("ui/RomToolsDialog.slint");
    assert!(!rom.contains("安卓工具箱"), "RomToolsDialog 不应再有安卓工具箱入口");
    assert!(!rom.contains("AndroidTools"), "RomToolsDialog 不应再 navigate 到 AndroidTools");
    assert!(rom.contains("QuickLink { label: \"Payload 提取\"; clicked => root.navigate(\"Payload\"); }"));
    assert!(rom.contains("QuickLink { label: \"Super 合并\"; clicked => root.navigate(\"SuperMerge\"); }"));

    // 5) Rust 侧页面名映射同步移除。
    let plain = read("src/plain_text.rs");
    assert!(!plain.contains("\"AndroidTools\""), "plain_text 不应再保留 AndroidTools → 安卓工具箱 的映射");
}

#[test]
fn orphaned_cards_are_restored_to_top_menus() {
    // 2027-01-01 用户要求「这些对应重新放进顶部菜单栏」：原安卓工具箱卡片里
    // 只能从卡片进的 7 个工具，现在从顶部「辅助功能」菜单进入。
    let wb = read("ui/Workbench.slint");
    let main = read("ui/main.slint");
    let main_rs = read("src/main.rs");
    let plain = read("src/plain_text.rs");

    // ① 菜单项挂在「辅助功能」aux-items 的「安卓常用」分组里。
    let aux_start = wb.find("property <[string]> aux-items:").expect("找不到 aux-items");
    let aux_end = aux_start + wb[aux_start..].find("];").expect("aux-items 未闭合");
    let aux = &wb[aux_start..aux_end];
    assert!(aux.contains("\"── 安卓常用 ──\""), "辅助功能菜单应有「安卓常用」分组");
    for item in ["命令行", "APK 管理", "文件传输", "GPT 分区", "云端驱动", "固件校验"] {
        assert!(aux.contains(&format!("\"{item}\"")), "辅助功能菜单缺少「{item}」");
    }
    // 原有项保留（2027-01-01 去重删掉「ADB / Fastboot 直连」：命令行页已含同样的 adb/fastboot/cmd 三种模式）。
    for item in ["设备管理器", "检测 ADB 设备", "检测 Fastboot 设备", "EDL 串口枚举", "呼叫机主"] {
        assert!(aux.contains(&format!("\"{item}\"")), "辅助功能原有菜单项丢失：{item}");
    }

    // ② 2027-01-01 晚些时候用户再次要求「辅助功能里的这些功能不想要主窗页面，一个功能一个窗口」：
    //    page-key 不再把这 5 项映射到主窗整页；改为 run-menu 里的独立小窗 / 直连命令。
    for (item, old_page) in [
        ("命令行", "CommandConsole"),
        ("APK 管理", "AppManager"),
        ("文件传输", "FileTransfer"),
        ("GPT 分区", "VisualFlash"),
        ("云端驱动", "CloudDriver"),
    ] {
        assert!(
            !wb.contains(&format!("if (item == \"{item}\") {{ return \"{old_page}\"; }}")),
            "page-key 不应再把「{item}」映射到主窗整页 {old_page}"
        );
        assert!(
            !main.contains(&format!("if root.current-page == \"{old_page}\" :")),
            "main.slint 不应再挂载旧页面 {old_page}"
        );
    }
    for needle in [
        "if (item == \"命令行\") { ActionBridge.open-console(\"cmd.exe\", root.dir); return; }",
        "if (item == \"APK 管理\") { ActionBridge.show-app-manager(); return; }",
        "if (item == \"文件传输\") { ActionBridge.show-file-transfer(); return; }",
        "if (item == \"GPT 分区\") { ActionBridge.show-gpt-partition(); return; }",
        "if (item == \"云端驱动\") { ActionBridge.install-cloud-driver(); return; }",
    ] {
        assert!(wb.contains(needle), "run-menu 缺少辅助功能新入口：{needle}");
    }

    // ③ 固件校验：菜单命令 → Rust 分支 → 刷机记录可读名。
    assert!(wb.contains("if (item == \"固件校验\") { return \"m:verify-firmware\"; }"));
    let body_start = main_rs.find("fn handle_menu_action").expect("找不到 handle_menu_action");
    let body_end = main_rs[body_start..].find("\nfn ").map(|i| body_start + i).unwrap_or(main_rs.len());
    let body = &main_rs[body_start..body_end];
    assert!(body.contains("\"verify-firmware\" =>"), "handle_menu_action 缺少 verify-firmware 分支");
    assert!(body.contains("Sha256::new()"), "固件校验应真实计算 SHA-256");
    assert!(body.contains("choose_system_path("), "固件校验应先弹原生文件选择框");
    assert!(plain.contains("(\"m:verify-firmware\", \"固件校验（SHA-256）\")"), "plain_text 应有固件校验的操作名");
    // 本地文件校验不碰设备：必须放行订阅闸门、不进刷机记录。
    assert!(
        main_rs.contains("\"reset-selection\" | \"call-owner\" | \"verify-firmware\""),
        "固件校验是本地工具，必须在订阅闸门里放行"
    );
    assert!(
        main_rs.contains("\"m:shortcut-list\" | \"m:verify-firmware\""),
        "固件校验是本地文件校验，不应记进刷机记录"
    );
}

#[test]
fn tools_stay_reachable_from_workbench_menus_as_independent_windows() {
    // 删掉卡片页后，各工具仍从工作台菜单进入（入口不受影响）：一键 ROOT / 投屏 / ROM 功能 各窗口。
    let wb = read("ui/Workbench.slint");
    for needle in [
        "if (item == \"一键 ROOT\") { ActionBridge.show-root(); return; }",
        "if (item == \"快捷投屏\" || item == \"屏幕镜像\") { ActionBridge.show-mirror(); return; }",
        "if (item == \"Payload 提取\") { ActionBridge.show-payload(); return; }",
        "if (item == \"Super 合并\") { ActionBridge.show-super-merge(); return; }",
        "if (item == \"AVB 信息\") { ActionBridge.show-image-tools(\"avb-info\"); return; }",
        "if (item == \"AVB 签名\") { ActionBridge.show-image-tools(\"avb-sign\"); return; }",
        "if (item == \"镜像浏览\") { ActionBridge.show-image-tools(\"image-ls\"); return; }",
        "if (item == \"小米 OTA 查询\") { ActionBridge.show-image-tools(\"xiaomi-ota\"); return; }",
        "if (item == \"欧加 ROM 直链\") { ActionBridge.show-image-tools(\"oplus-rom\"); return; }",
        "if (item == \"scatter 转 XML\") { ActionBridge.show-image-tools(\"scatter-xml\"); return; }",
        "if (item == \"ROM 工具箱\") { return \"RomTools\"; }",
        "if (item == \"命令行\") { ActionBridge.open-console(\"cmd.exe\", root.dir); return; }",
        "if (item == \"APK 管理\") { ActionBridge.show-app-manager(); return; }",
        "if (item == \"文件传输\") { ActionBridge.show-file-transfer(); return; }",
        "if (item == \"GPT 分区\") { ActionBridge.show-gpt-partition(); return; }",
        "if (item == \"云端驱动\") { ActionBridge.install-cloud-driver(); return; }",
    ] {
        assert!(wb.contains(needle), "工作台菜单入口不应随卡片页删除而丢失：{needle}");
    }

    // 独立小窗仍以「一键 ROOT 同款 Window」形式存在（不是卡片 / 不是主窗页面）。
    for (file, comp) in [
        ("ui/RootDialog.slint", "export component RootDialog inherits Window"),
        ("ui/MirrorDialog.slint", "export component MirrorDialog inherits Window"),
        ("ui/PayloadDialog.slint", "export component PayloadDialog inherits Window"),
        ("ui/SuperMergeDialog.slint", "export component SuperMergeDialog inherits Window"),
        ("ui/RomToolsDialog.slint", "export component RomToolsDialog inherits Window"),
        ("ui/ImageToolsDialog.slint", "export component ImageToolsDialog inherits Window"),
        ("ui/AppManagerDialog.slint", "export component AppManagerDialog inherits Window"),
        ("ui/FileTransferDialog.slint", "export component FileTransferDialog inherits Window"),
        ("ui/GptPartitionDialog.slint", "export component GptPartitionDialog inherits Window"),
    ] {
        let text = read(file);
        assert!(text.contains(comp), "{file} 应保持独立顶层窗口（{comp}）");
    }
}
