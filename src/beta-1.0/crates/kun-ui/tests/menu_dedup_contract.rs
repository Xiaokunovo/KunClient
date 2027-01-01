//! 顶部菜单栏去重契约（2027-01-01）。
//!
//! 用户反馈「顶部菜单栏有很多重复的功能你删删掉」：把同能力多个入口的 10 个菜单项
//! 删掉，每个能力只留一个入口。本文件盯住三件事：
//! 1. 删掉的重复项不再出现在任何菜单数组里；
//! 2. 任何菜单项标签不会同时出现在两个菜单数组里（跨菜单重复）；
//! 3. 菜单里每个有映射的项，目标（页面 / m: 命令）互不相同（同菜单重复）；
//! 4. 被删项原来的能力仍能从留下的唯一入口到达（不是把功能删没了）。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

fn read(rel: &str) -> String {
    fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(rel))
        .unwrap_or_else(|e| panic!("读不到 {rel}：{e}"))
}

/// 取 `property <[string]> <menu>-items: [ ... ]` 数组里的字符串字面量（跳过注释里的文字）。
fn menu_items(slint: &str, menu: &str) -> Vec<String> {
    let needle = format!("{menu}-items:");
    let start = slint.find(&needle).unwrap_or_else(|| panic!("找不到菜单数组 {needle}"));
    let open = start + slint[start..].find('[').expect("菜单数组缺 [");
    let close = open + slint[open..].find(']').expect("菜单数组缺 ]");
    let body = &slint[open..close];
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(q) = rest.find('"') {
        let after = &rest[q + 1..];
        let Some(end) = after.find('"') else { break };
        out.push(after[..end].to_string());
        rest = &after[end + 1..];
    }
    out
}

fn is_group_header(item: &str) -> bool {
    item.starts_with("──")
}

fn all_menus(slint: &str) -> BTreeMap<&'static str, Vec<String>> {
    let mut map = BTreeMap::new();
    for menu in ["quick", "advanced", "aux", "mtk", "rom", "settings"] {
        map.insert(menu, menu_items(slint, menu));
    }
    map
}

/// 本轮删掉的 10 个重复项（标签）。
const REMOVED: &[&str] = &[
    // quick-items：与其它入口重复
    "MI 助手恢复出厂",   // ↔ advanced「恢复出厂」
    "ADB 切换文件传输",  // ↔ aux「文件传输」
    "安装 APK 文件",     // ↔ APK 管理页的「安装 APK（adb install -r）」
    // advanced-items：与 quick「重启到 …」重复
    "Firehose 重启到系统",
    "Firehose 重启到 Recovery",
    "Firehose 重启到 FastbootD",
    // aux-items
    "日志诊断",             // ↔ advanced「刷机记录」（同一个 Logs 页）
    "ADB / Fastboot 直连",  // ↔ aux「命令行」页已含 adb/fastboot/cmd 三种模式
    // rom-items：三个入口都只开 ROM 工具箱窗口同一页签
    "Meta Super 合成",  // 已在 ROM 工具箱窗口的页签里
    "OFP / OPS 解包",   // 同上
];

#[test]
fn removed_duplicates_are_gone_from_every_menu() {
    let wb = read("ui/Workbench.slint");
    let menus = all_menus(&wb);
    for (menu, items) in &menus {
        for removed in REMOVED {
            assert!(
                !items.iter().any(|i| i == removed),
                "{menu}-items 里仍残留已删除的重复项：{removed}"
            );
        }
    }
    // 映射/分支也一起删干净（不留死代码；不留「点了没反应」的隐性入口）。
    for stale in [
        "if (item == \"MI 助手恢复出厂\") { return \"m:mi-factory-reset\"; }",
        "if (item == \"ADB 切换文件传输\") { return \"m:adb-mtp\"; }",
        "if (item == \"安装 APK 文件\") { return \"m:install-apk\"; }",
        "if (item == \"Firehose 重启到系统\") { return \"m:edl-reboot-system\"; }",
        "if (item == \"Firehose 重启到 Recovery\") { return \"m:edl-reboot-recovery\"; }",
        "if (item == \"Firehose 重启到 FastbootD\") { return \"m:edl-reboot-fastbootd\"; }",
        "if (item == \"日志诊断\") { return \"Logs\"; }",
        "if (item == \"ADB / Fastboot 直连\") { ActionBridge.open-console(\"adb+fastboot\", root.dir); return; }",
        "item == \"MI 助手恢复出厂\"",
        "item == \"Meta Super 合成\"",
        "item == \"OFP / OPS 解包\"",
    ] {
        assert!(!wb.contains(stale), "Workbench.slint 仍残留已删菜单项的分支/映射：{stale}");
    }
}

#[test]
fn no_menu_label_appears_in_two_menu_arrays() {
    let wb = read("ui/Workbench.slint");
    let mut seen: BTreeMap<String, &str> = BTreeMap::new();
    for (menu, items) in all_menus(&wb) {
        let mut local = BTreeMap::new();
        for item in items {
            if is_group_header(&item) {
                continue;
            }
            if let Some(first) = local.insert(item.clone(), menu) {
                panic!("{menu}-items 内部重复菜单项：{item}（第一次在 {first}-items）");
            }
            if let Some(other) = seen.insert(item.clone(), menu) {
                panic!("菜单项「{item}」同时出现在 {other}-items 与 {menu}-items（跨菜单重复）");
            }
        }
    }
}

#[test]
fn menu_targets_are_unique() {
    // page-key + menu-command 里的映射：菜单项 → 目标。
    // 同一个目标被两个菜单项映射 = 点了效果一样的重复项。
    let wb = read("ui/Workbench.slint");
    let menu_items_set: std::collections::BTreeSet<String> = all_menus(&wb)
        .into_values()
        .flatten()
        .filter(|i| !is_group_header(i))
        .collect();
    let pk = wb.split_once("pure function page-key(").unwrap().1
        .split_once("pure function menu-command(").unwrap().0;
    let mc = wb.split_once("pure function menu-command(").unwrap().1
        .split_once("pure function is-dangerous(").unwrap().0;
    let mut targets: BTreeMap<String, String> = BTreeMap::new();
    for line in pk.lines().chain(mc.lines()) {
        let Some(rest) = line.trim_start().strip_prefix("if (item == \"") else { continue };
        let Some(close) = rest.find('"') else { continue };
        let item = &rest[..close];
        if !menu_items_set.contains(item) {
            continue; // 非菜单项（如旧「屏幕镜像」别名）不参与去重判定
        }
        let Some(target) = rest.split_once("return \"").and_then(|(_, t)| t.split_once('"')) else { continue };
        let target = target.0;
        if target.is_empty() {
            continue;
        }
        if let Some(prev) = targets.insert(target.to_string(), item.to_string()) {
            panic!("菜单项「{prev}」与「{item}」映射到同一个目标 {target}（重复入口）");
        }
    }
    assert!(targets.len() >= 30, "映射解析结果太少（{}），page-key/menu-command 结构可能变了", targets.len());
}

#[test]
fn removed_entries_keep_their_capability_via_the_single_remaining_entry() {
    let wb = read("ui/Workbench.slint");
    let main = read("ui/main.slint");
    let app_mgr = read("ui/pages/AppManagerPage.slint");
    let transfer = read("ui/pages/FileTransferPage.slint");
    let rom = read("ui/RomToolsDialog.slint");

    let menus = all_menus(&wb);
    let aux = &menus["aux"];
    let rom_items = &menus["rom"];
    let advanced = &menus["advanced"];

    // APK 安装：只留 APK 管理窗口里的入口（主窗不再有 AppManager 页面路由）。
    assert!(aux.iter().any(|i| i == "APK 管理"), "APK 管理入口必须在辅助功能菜单");
    assert!(app_mgr.contains("安装 APK"), "APK 管理页应保留「安装 APK（adb install -r）」能力");
    assert!(!main.contains("current-page == \"AppManager\""), "APK 管理不再占主窗整页，改为独立窗口");
    assert!(wb.contains("if (item == \"APK 管理\") { ActionBridge.show-app-manager(); return; }"));
    // 文件传输：只留「文件传输」独立窗口（主窗不再有 FileTransfer 页面路由）。
    assert!(aux.iter().any(|i| i == "文件传输"));
    assert!(transfer.contains("adb push") && transfer.contains("adb pull"), "文件传输能力仍在窗口内容里");
    assert!(!main.contains("current-page == \"FileTransfer\""), "文件传输不再占主窗整页，改为独立窗口");
    assert!(wb.contains("if (item == \"文件传输\") { ActionBridge.show-file-transfer(); return; }"));
    // 刷机记录 / 日志：只留 Logs 一个入口。
    assert!(advanced.iter().any(|i| i == "刷机记录"));
    assert!(main.contains("if root.current-page == \"Logs\" :"));
    // 命令行：不再有主窗页面，直接开 cmd 窗口（和之前命令行（新窗口）一致）。
    assert!(aux.iter().any(|i| i == "命令行"));
    assert!(!main.contains("current-page == \"CommandConsole\""), "命令行不再占主窗整页");
    assert!(
        wb.contains("if (item == \"命令行\") { ActionBridge.open-console(\"cmd.exe\", root.dir); return; }"),
        "命令行应直接调用 cmd.exe 窗口"
    );
    // 云端驱动：不再有主窗页面，点击直接下载并打开安装。
    assert!(aux.iter().any(|i| i == "云端驱动"));
    assert!(!main.contains("current-page == \"CloudDriver\""), "云端驱动不再占主窗整页");
    assert!(wb.contains("if (item == \"云端驱动\") { ActionBridge.install-cloud-driver(); return; }"));
    // 高通功能：恢复出厂只留「恢复出厂」；EDL 重启只留「Firehose 重启」。
    assert!(advanced.iter().any(|i| i == "恢复出厂"));
    assert!(advanced.iter().any(|i| i == "Firehose 重启"));
    // ROM 工具箱：只留一个入口，窗口里两个页签都在。
    assert_eq!(rom_items.iter().filter(|i| i.as_str() == "ROM 工具箱").count(), 1);
    assert!(!rom_items.iter().any(|i| i == "Meta Super 合成" || i == "OFP / OPS 解包"));
    assert!(rom.contains("label: \"Meta Super 合成\""), "ROM 工具箱窗口应保留 Meta Super 合成页签");
    assert!(rom.contains("label: \"OFP 解包\""), "ROM 工具箱窗口应保留 OFP 解包页签");
}
