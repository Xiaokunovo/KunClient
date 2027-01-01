//! MTK 模式 UI 接线的契约测试。
//!
//! 用户要求（2026-12-13「ui 接完」）：MTK 模式的分区表必须来自
//! **本地 scatter 解析**，不能走高通 EDL 命令 —— MTK 设备上没有 Firehose，
//! 发 `edl read-gpt` 只会超时，用户看到的就是「点了没反应」。
//!
//! 同时 scatter 解析结果必须铺进左侧分区表（分区名 + 镜像 + 大小），
//! 否则用户解析完还是在日志里看文本。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

/// MTK 模式的四个动作按钮必须映射到 MTK 自己的命令。
#[test]
fn mtk_mode_buttons_map_to_mtk_commands() {
    let wb = read("ui/Workbench.slint");
    let start = wb.find("pure function op-command").expect("缺少 op-command");
    let body: String = wb[start..].chars().take(1200).collect();
    assert!(
        body.contains("root.mode == \"MTK\""),
        "op-command 必须先判断 MTK 模式"
    );
    for cmd in ["m:mtk-read-table", "m:mtk-read-partition", "m:mtk-erase-selected", "m:mtk-flash"] {
        assert!(body.contains(cmd), "MTK 模式缺少 {cmd} 映射");
    }
    // MTK 分支必须在通用兜底（m:connect-read-gpt）之前
    let mtk_pos = body.find("root.mode == \"MTK\"").unwrap();
    let edl_pos = body.find("m:connect-read-gpt").unwrap_or(usize::MAX);
    assert!(mtk_pos < edl_pos, "MTK 分支必须排在通用 EDL 兜底之前");
}

/// Rust 侧必须实现 MTK 的四个分支。
#[test]
fn rust_handles_all_mtk_mode_commands() {
    let src = read("src/main.rs");
    for branch in ["mtk-read-table", "mtk-read-partition", "mtk-erase-selected"] {
        assert!(
            src.contains(&format!("\"{branch}\" =>")),
            "main.rs 缺少 {branch} 分支"
        );
    }
}

/// scatter 解析结果必须铺进分区表（带镜像路径与大小）。
#[test]
fn scatter_result_fills_partition_table() {
    let src = read("src/main.rs");
    let start = src
        .find("fn apply_scatter_partitions")
        .expect("缺少 apply_scatter_partitions");
    let body: String = src[start..].chars().take(1800).collect();
    assert!(body.contains("part.name.clone()"), "必须写入分区名");
    assert!(body.contains("part.size"), "必须写入分区大小");
    assert!(
        body.contains("absolute_file_path"),
        "必须写入镜像绝对路径（能直接勾选刷写）"
    );
    assert!(
        body.contains("is_download"),
        "默认勾选应跟随 scatter 的 is_download"
    );
    assert!(body.contains("push_partitions_with"), "必须真正刷新 UI 表格");
}

/// 读分区/擦分区必须真正调用 CLI（`mtk read` / `mtk erase --yes`），
/// 不能再是「未实现」占位；擦除还必须带保护分区护栏。
#[test]
fn mtk_read_and_erase_actions_call_cli() {
    let src = read("src/main.rs");
    let read_start = src.find("\"mtk-read-partition\" =>").expect("缺少 mtk-read-partition");
    let read_body: String = src[read_start..].chars().take(4000).collect();
    assert!(read_body.contains("\"read\""), "读分区必须调用 CLI 的 mtk read");
    assert!(read_body.contains("--partition"), "读分区必须按分区名读取");
    assert!(read_body.contains("--out"), "读分区必须指定输出文件");
    assert!(read_body.contains("mtkRead"), "读分区必须解析 mtkRead 事件");
    assert!(!read_body.contains("功能未实现"), "读分区不能再是未实现占位");

    let erase_start = src.find("\"mtk-erase-selected\" =>").expect("缺少 mtk-erase-selected");
    let erase_body: String = src[erase_start..].chars().take(4000).collect();
    assert!(erase_body.contains("\"erase\""), "擦分区必须调用 CLI 的 mtk erase");
    assert!(erase_body.contains("--yes"), "擦分区必须带 --yes 显式确认");
    assert!(
        erase_body.contains("is_mtk_protected_partition"),
        "擦分区必须有保护分区护栏"
    );
    assert!(!erase_body.contains("功能未实现"), "擦分区不能再是未实现占位");
}

/// MTK 模式现在也显示分区表（设备 GPT 或 scatter 解析结果都铺进表里）。
#[test]
fn mtk_mode_shows_partition_table() {
    let wb = read("ui/Workbench.slint");
    let start = wb.find("pure function has-table(").expect("找不到 has-table");
    let body: String = wb[start..].chars().take(400).collect();
    assert!(body.contains("\"MTK\""), "MTK 模式必须显示分区表");
}

/// 「读分区表」在 MTK 下优先走设备分区表（CLI `mtk partitions`），失败回退 scatter。
#[test]
fn mtk_read_table_prefers_device_then_falls_back_to_scatter() {
    let src = read("src/main.rs");
    let start = src.find("\"mtk-read-table\" =>").expect("缺少 mtk-read-table");
    let body: String = src[start..].chars().take(8000).collect();
    assert!(body.contains("\"partitions\""), "必须先尝试 CLI mtk partitions");
    assert!(body.contains("mtkPartitions"), "必须解析 mtkPartitions 事件");
    assert!(body.contains("apply_scatter_partitions"), "失败时必须回退到 scatter");
}

/// MTK 模式必须有端口下拉 + 检测状态；「检测 MTK 端口」要把 COM 口写进
/// MtkBridge.ports 并自动选中第一项（否则端口永远停在「串口」，
/// 所有 MTK 设备动作都会报「缺少端口」）。
#[test]
fn mtk_port_selector_and_scan_are_wired() {
    let wb = read("ui/Workbench.slint");
    let state = read("ui/state.slint");
    let main_rs = read("src/main.rs");
    assert!(
        state.contains("in-out property <[string]> ports: []"),
        "MtkBridge 必须持有 MTK 端口列表"
    );
    assert!(
        state.contains("in-out property <string> device-stage:"),
        "MtkBridge 必须持有设备连接状态"
    );
    let pm = wb.find("property <[string]> port-model").expect("缺少 port-model");
    let pm_body: String = wb[pm..].chars().take(400).collect();
    assert!(
        pm_body.contains("MtkBridge.ports"),
        "port-model 在 MTK 模式下必须取 MtkBridge.ports"
    );
    let conn = wb.find("if root.mode == \"MTK\" : SelectBox").expect("MTK 连接行缺少端口下拉");
    let conn_body: String = wb[conn..].chars().take(500).collect();
    assert!(conn_body.contains("value <=> root.port"), "端口下拉必须绑定 root.port");
    assert!(conn_body.contains("option-rename-to: \"未检测\""), "未检测时应有占位文案");

    let scan = main_rs.find("\"mtk-scan\" =>").expect("缺少 mtk-scan 分支");
    let scan_body: String = main_rs[scan..].chars().take(4500).collect();
    assert!(scan_body.contains("set_ports"), "扫到的端口必须回填 MtkBridge.ports");
    assert!(scan_body.contains("set_wb_port"), "扫到端口后必须自动选中第一项");
    assert!(scan_body.contains("set_device_stage"), "扫描后必须更新连接状态");
}

/// 选中的 DA / Preloader / Auth 路径必须回显到界面（之前只存内部状态，
/// 路径框永远空白，用户以为没选上）。
#[test]
fn mtk_paths_echo_back_to_ui() {
    let state = read("ui/state.slint");
    let wb = read("ui/Workbench.slint");
    let main_rs = read("src/main.rs");
    for prop in ["da-path", "preloader-path", "auth-path"] {
        assert!(
            state.contains(&format!("in-out property <string> {prop}:")),
            "MtkBridge 缺少 {prop}"
        );
        assert!(
            wb.contains(&format!("MtkBridge.{prop}")),
            "MTK 引导文件行必须绑定 MtkBridge.{prop}"
        );
    }
    let choose = main_rs.find("app.on_choose_mtk_file").expect("缺少 on_choose_mtk_file");
    let choose_body: String = main_rs[choose..].chars().take(1800).collect();
    assert!(choose_body.contains("publish_mtk_files"), "选完文件必须刷新界面路径");
}

/// 「选刷机包 / 自动识别」在 MTK 模式下按固件目录处理：自动找 DA、Preloader、
/// scatter，并把 scatter 解析结果铺进分区表。
#[test]
fn mtk_dir_pick_auto_detects_firmware() {
    let wb = read("ui/Workbench.slint");
    let main_rs = read("src/main.rs");
    assert!(wb.contains("\"m:mtk-pick-dir\""), "MTK 目录行必须走文件夹选择命令");
    assert!(wb.contains("\"m:mtk-auto-detect\""), "MTK 自动识别按钮必须有独立命令");
    assert!(wb.contains("label: root.mode == \"MTK\" ? \"自动识别\" : \"自动选择\""));
    let pick = main_rs.find("\"mtk-pick-dir\" =>").expect("缺少 mtk-pick-dir 分支");
    assert!(main_rs[pick..].chars().take(400).collect::<String>().contains("spawn_mtk_dir_pick"));
    let apply = main_rs.find("fn apply_mtk_dir_ui").expect("缺少 apply_mtk_dir_ui");
    let body: String = main_rs[apply..].chars().take(3200).collect();
    assert!(body.contains("find_mtk_da"), "必须自动识别 DA");
    assert!(body.contains("find_mtk_preloader"), "必须自动识别 Preloader");
    assert!(body.contains("find_mtk_scatter"), "必须自动找 scatter");
    assert!(body.contains("apply_scatter_partitions"), "选目录后应直接铺分区表");
}

/// MTK 菜单要有真实的设备信息 / 重启入口，去掉与 MTK 无关的「修复OP底层」。
#[test]
fn mtk_menu_has_device_info_and_reboot() {
    let wb = read("ui/Workbench.slint");
    let main_rs = read("src/main.rs");
    let items = wb.find("property <[string]> mtk-items").expect("缺少 mtk-items");
    let items_body: String = wb[items..].chars().take(700).collect();
    for item in ["读取设备信息（BROM+DA）", "重启 MTK → 系统", "重启 MTK → Fastboot", "解析 DA 文件"] {
        assert!(items_body.contains(item), "MTK 菜单缺少「{item}」");
    }
    assert!(!items_body.contains("修复 OP 底层"), "MTK 菜单不应再有「修复 OP 底层」");
    for cmd in ["m:mtk-info", "m:mtk-reboot-normal", "m:mtk-reboot-fastboot"] {
        assert!(wb.contains(&format!("return \"{cmd}\"")), "menu-command 缺少 {cmd}");
    }
    for arm in ["\"mtk-info\" =>", "\"mtk-reboot-normal\" | \"mtk-reboot-fastboot\" =>"] {
        assert!(main_rs.contains(arm), "main.rs 缺少 {arm}");
    }
    let args = main_rs.find("fn mtk_device_args").expect("缺少 mtk_device_args");
    let args_body: String = main_rs[args..].chars().take(2600).collect();
    assert!(args_body.contains("\"--xml\""), "MTK 设备参数必须支持 --xml 选项");
}

/// MTK 选项行：去掉假的「生成XML」「修复OP底层」，换成真实的 XML 协议开关；
/// 保数据 / 自动重启 / XML 协议必须在 Rust 里真正生效。
#[test]
fn mtk_options_are_real() {
    let wb = read("ui/Workbench.slint");
    let main_rs = read("src/main.rs");
    assert!(wb.contains("label: \"XML 协议\""), "MTK 选项行应有 XML 协议开关");
    assert!(wb.contains("root.mtk-xml"), "XML 协议开关必须绑定 root.mtk-xml");
    let opt = wb.find("label: \"自动重启\"").expect("缺少选项行");
    let opt_body: String = wb[opt..].chars().take(1300).collect();
    assert!(!opt_body.contains("生成XML"), "不应再显示误导的「生成XML」");
    assert!(!opt_body.contains("修复OP底层"), "不应再显示与 MTK 无关的「修复OP底层」");

    let flash = main_rs.find("\"mtk-flash\" =>").expect("缺少 mtk-flash 分支");
    let flash_body: String = main_rs[flash..].chars().take(14000).collect();
    assert!(flash_body.contains("context.keep_data"), "保数据必须真正跳过分区");
    assert!(flash_body.contains("\"userdata\"") && flash_body.contains("\"metadata\""));
    assert!(flash_body.contains("context.auto_reboot"), "自动重启必须真正执行");
    assert!(flash_body.contains("mtk_device_args"), "刷写参数应统一走 mtk_device_args");
}

/// MTK 设备动作必须放后台线程跑（串口读/写动辄几十秒，不能卡死 UI）。
#[test]
fn mtk_device_actions_run_off_ui_thread() {
    let src = read("src/main.rs");
    let run = src.find("bridge_run.on_run").expect("缺少 on_run");
    let body: String = src[run..].chars().take(22000).collect();
    assert!(body.contains("let mtk_bg = matches!("), "MTK 动作应统一识别为后台任务");
    assert!(body.contains("MTK_BUSY.swap("), "MTK 后台任务必须防重入");
    assert!(body.contains("\"m:mtk-flash\""), "刷写必须在后台任务清单里");
    assert!(body.contains("set_cancelable(true)"), "后台执行时应压暗按钮");
}

/// 顶栏「MTK 刷机」要直接把工作台切到 MTK 模式，而不是停在 EDL。
#[test]
fn topbar_mtk_flash_switches_workbench_mode() {
    let shell = read("ui/Shell.slint");
    let main_slint = read("ui/main.slint");
    assert!(
        shell.contains("if (item == \"MTK 刷机\") { root.navigate(\"MTK\"); return; }"),
        "顶栏「MTK 刷机」必须带模式标记跳转"
    );
    assert!(main_slint.contains("in-out property <string> wb-mode:"), "根组件必须持有工作台模式");
    assert!(main_slint.contains("k == \"MTK\""), "导航处理器必须识别 MTK 模式键");
    assert!(main_slint.contains("mode <=> root.wb-mode"), "工作台模式必须与根组件双向绑定");
    assert!(main_slint.contains("port <=> root.wb-port"), "工作台端口必须与根组件双向绑定");
}
