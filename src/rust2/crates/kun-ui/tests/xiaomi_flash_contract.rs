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