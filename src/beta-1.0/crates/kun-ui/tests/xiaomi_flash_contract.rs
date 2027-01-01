//! 小米线刷（FB 模式）脚本解析契约。
//!
//! 用户要求（2026-12-13）：fastboot 模式改成「小米线刷」，分区表改为
//! **解析本地刷机脚本**（rawprogram XML / flash_all.bat），不要求设备在线。
//!
//! 同时 MTK 模式不得显示高通 Firehose 引导框 —— MTK 走 BROM + DA，
//! 引导框在 MTK 页只会误导用户去找 firehose 文件。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

/// 「查找分区」按钮必须按模式分流：FB 走脚本解析，EDL 才连设备读 GPT。
#[test]
fn find_partitions_dispatches_by_mode() {
    let wb = read("ui/Workbench.slint");
    assert!(
        wb.contains("m:fb-parse-script"),
        "FB 模式必须走本地脚本解析（m:fb-parse-script）"
    );
    let start = wb.find("pure function find-command()").expect("缺少 find-command()");
    let body: String = wb[start..].chars().take(700).collect();
    assert!(
        body.contains("root.mode == \"FB\"") && body.contains("m:connect-read-gpt"),
        "查找分区必须按模式分流（FB=脚本，EDL=读 GPT）"
    );
    // 按钮本身走按模式分派的命令，不能再写死固定命令
    let btn = wb.find("label: root.find-label();").expect("缺少查找分区按钮");
    let btn_body: String = wb[btn..].chars().take(500).collect();
    assert!(
        btn_body.contains("root.find-command()"),
        "按钮点击必须调用 root.find-command() 按模式分流：{btn_body}"
    );
}

/// 模式下拉必须把 FB 显示成「小米线刷」，内部键保持 FB。
#[test]
fn fb_mode_displayed_as_xiaomi_flash() {
    let wb = read("ui/Workbench.slint");
    assert!(
        wb.contains("option-rename-from: \"FB\";"),
        "必须用 option-rename 改显示名（内部键 FB 不能改，Rust 分支都按它判断）"
    );
    assert!(
        wb.contains("option-rename-to: \"小米线刷\";"),
        "FB 模式显示名必须是「小米线刷」"
    );
}

/// MTK 模式必须隐藏高通引导框。
#[test]
fn mtk_mode_hides_qualcomm_programmer() {
    let wb = read("ui/Workbench.slint");
    let start = wb.find("引导 / 模式 一行").expect("缺少引导行注释");
    let body: String = wb[start..].chars().take(1600).collect();
    assert!(
        body.contains("if root.mode == \"EDL\" : PathBox"),
        "高通引导 PathBox 只在 EDL 模式显示（MTK / FB 等模式不显示）"
    );
    assert!(
        !body.contains("if root.mode != \"MTK\" : PathBox"),
        "不能再让 MTK 以外的所有模式都显示高通引导框"
    );
}

/// 小米线刷脚本解析：必须支持 flash_all*.bat 的 fastboot flash 行，
/// 且带镜像路径（可以直接勾选刷写）。
#[test]
fn fb_script_parser_supports_flash_all_bat() {
    let src = read("src/main.rs");
    // 解析逻辑在独立纯函数里（便于单测）：parse_fastboot_flash_lines
    let start = src
        .find("fn parse_fastboot_flash_lines")
        .expect("缺少 parse_fastboot_flash_lines");
    let body: String = src[start..].chars().take(2000).collect();
    assert!(
        body.contains("starts_with(\"fastboot flash \")"),
        "必须解析 flash_all.bat 的 fastboot flash 行"
    );
    // %%i 循环变量行必须跳过
    assert!(
        body.contains("%%"),
        "必须跳过 %%i 循环变量行"
    );
    // 扫描 flash_all*.bat
    assert!(
        src.contains("flash_all"),
        "必须扫描 flash_all*.bat 文件"
    );
    assert!(
        src.contains("fn merge_fastboot_script_rows"),
        "XML 与 bat 命中时必须合并（同名分区用脚本里的镜像路径覆盖）"
    );
    assert!(
        src.contains("fn apply_fastboot_script_rows"),
        "没有 XML 时必须能只按 bat 铺表"
    );
}

/// FB 模式「选刷机包」：必须弹**目录选择框**（不是只筛 rawprogram*.xml 的文件多选框），
/// 选完自动解析线刷包，并能自动识别目录里的 `.img` 镜像（用户 2026-12-19 反馈：
/// 「fastboot 模式无法选择 xml，需要自动识别里面的 img 文件」）。
#[test]
fn fb_choose_dir_picks_folder_and_scans_img() {
    let src = read("src/main.rs");
    let start = src.find("app.on_choose_dir").expect("缺少 on_choose_dir");
    let rest = &src[start..];
    let end = rest[12..].find("app.on_").map(|i| i + 12).unwrap_or(rest.len());
    let body = &rest[..end];
    assert!(
        body.contains("ctx().mode == \"FB\""),
        "FB 模式必须在「选择资料」里单独分流（否则还是弹 XML 文件框，用户根本选不到包）"
    );
    assert!(
        body.contains("choose_system_path(") && body.contains("\"dir\"") && body.contains("小米线刷包目录"),
        "FB 模式必须走目录选择（choose_system_path(\"dir\", …小米线刷包目录…)）"
    );
    assert!(
        body.contains("fb_parse_fastboot_package"),
        "FB 模式选好目录后必须自动解析线刷包（不用用户再点「解析刷机包」）"
    );
    assert!(
        src.contains("fn scan_fastboot_images"),
        "必须能从包目录自动扫描 .img 镜像（包根 / images/ 子目录）"
    );
    assert!(
        src.contains("fn fb_parse_fastboot_package"),
        "解析逻辑必须 XML / flash_all*.bat / .img 三路兜底"
    );
}

/// FastbootD（FBD 模式）「选镜像」：同样弹**目录选择框**，选完自动扫描目录里的
/// `.img` 铺表；「解析镜像 / 分析分区表」走 m:fbd-parse-images，刷入分区走 fastboot 批量刷。
/// 用户 2026-12-20 反馈：「fastbootd 也得目录里面 img 文件」。
#[test]
fn fbd_choose_dir_picks_folder_and_scans_img() {
    let src = read("src/main.rs");
    let start = src.find("app.on_choose_dir").expect("缺少 on_choose_dir");
    let rest = &src[start..];
    let end = rest[12..].find("app.on_").map(|i| i + 12).unwrap_or(rest.len());
    let body = &rest[..end];
    assert!(
        body.contains("ctx().mode == \"FBD\""),
        "FBD 模式必须在「选择资料」里单独分流（目录选择框），否则还是弹 XML 文件框"
    );
    assert!(
        body.contains("fbd_parse_package"),
        "FBD 模式选好目录后必须自动解析目录里的 .img"
    );
    assert!(src.contains("fn fbd_parse_package"), "缺少 FBD 的 .img 解析函数");
    assert!(
        src.contains("\"fbd-parse-images\" =>"),
        "handle_menu_action 缺少 fbd-parse-images 分支（点了会没反应）"
    );

    let wb = read("ui/Workbench.slint");
    let start = wb.find("pure function find-command()").expect("缺少 find-command()");
    let fcmd: String = wb[start..].chars().take(700).collect();
    assert!(
        fcmd.contains("root.mode == \"FBD\"") && fcmd.contains("m:fbd-parse-images"),
        "FBD 的「解析镜像」按钮必须走 m:fbd-parse-images：{fcmd}"
    );
    let start = wb.find("pure function op-command(").expect("缺少 op-command");
    let ops: String = wb[start..].chars().take(2600).collect();
    assert!(
        ops.contains("if (root.mode == \"FBD\")"),
        "FBD 的「分析分区表 / 刷入分区」要在 op-command 里按模式分支走 fastboot 链路"
    );
    let fbd_pos = ops.find("if (root.mode == \"FBD\")").unwrap();
    let fbd_branch: String = ops[fbd_pos..].chars().take(400).collect();
    assert!(
        fbd_branch.contains("m:fbd-parse-images") && fbd_branch.contains("m:fb-flash-package"),
        "FBD 分支：分析分区表=解析目录 .img（m:fbd-parse-images），刷入分区=fastboot 批量刷（m:fb-flash-package）：{fbd_branch}"
    );
}

/// 小米线刷选项：回锁 / 保数据 / 清除检测代码；清除后只留刷写命令，但必须保留切槽与自动重启。
#[test]
fn fb_options_relock_strip_checks_and_script_sanitize_rules() {
    let wb = read("ui/Workbench.slint");
    for needle in [
        "label: \"回锁\"",
        "label: \"清除检测代码\"",
        "label: \"保数据\"",
        "root.relock",
        "root.strip-checks",
    ] {
        assert!(wb.contains(needle), "Workbench.slint 缺少小米线刷勾选项：{needle}");
    }
    let call = wb
        .find("callback sync-ctx(")
        .expect("缺少 sync-ctx 回调");
    let sig: String = wb[call..].lines().next().unwrap_or("").to_string();
    assert_eq!(
        sig.matches("bool").count(),
        6,
        "sync-ctx 需在原有 4 个 bool 之外再带 relock / strip-checks 两个 bool：{sig}"
    );
    let main_slint = read("ui/main.slint");
    assert!(
        main_slint.contains("relock, strip"),
        "main.slint 的 sync-ctx 透传必须带上 relock / strip-checks"
    );

    let src = read("src/main.rs");
    for needle in [
        "fn strip_xiaomi_script_checks",
        "fn extract_xiaomi_set_active",
        "fn fastboot_post_commands",
        "flash_all_except_data_storage.bat",
        "flash_all_lock.bat",
        "\"flashing\".to_string()",
        "\"reboot\".to_string()",
    ] {
        assert!(src.contains(needle), "main.rs 缺少小米线刷脚本/钩子实现：{needle}");
    }
    let start = src
        .find("fn strip_xiaomi_script_checks")
        .expect("缺少 strip_xiaomi_script_checks");
    let body: String = src[start..].chars().take(7000).collect();
    assert!(
        body.contains("\"set_active\"") && body.contains("\"reboot\""),
        "清洗脚本时必须保留 set_active 切槽与 reboot 自动重启命令"
    );
    assert!(
        body.contains("crclist") && body.contains("sparsecrclist") && body.contains("getvar"),
        "清洗规则必须去掉 crclist / sparsecrclist / getvar 检测"
    );
    assert!(
        body.contains("||") && body.contains("exit /B"),
        "清洗规则必须截掉 || … exit /B 失败中止守卫"
    );
}