//! 「镜像与 ROM 工具」页面接线契约。
//!
//! 2026-12-31：把「值得拿的」工具（AVB 信息 / AVB 签名 / EXT4·EROFS 镜像浏览 /
//! 小米 OTA / 欧加 ROM 直链 / scatter → rawprogram.xml）接进 AndroidToolsPage。
//!
//! 这里守住三件事：
//!   1. 每张卡片都能打开自己的弹窗（`show-xxx` 开关 + 弹窗 `open:` 绑定）；
//!   2. 弹窗派发的命令前缀是真实 `cli ...` 子命令，不是占位；
//!   3. 新字段默认值一律留空（不写死假路径 / 假机型 / 假版本）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

/// (卡片名, 弹窗开关属性, 真实命令前缀) —— 前缀按 .slint 源码原文（含 `\"` 转义）比对。
const NEW_TOOLS: &[(&str, &str, &str)] = &[
    ("AVB 信息", "show-avb-info", "cli tools avb-info --file \\\""),
    ("AVB 签名", "show-avb-sign", "cli tools avb-hash-footer --image \\\""),
    ("镜像浏览", "show-image-ls", "cli tools image-ls --file \\\""),
    ("小米 OTA 查询", "show-xiaomi-ota", "cli tools xiaomi-ota --codename "),
    ("欧加 ROM 直链", "show-oplus-rom", "cli tools oplus-rom --search \\\""),
    ("scatter 转 XML", "show-scatter-xml", "cli mtk scatter-xml --file \\\""),
];

#[test]
fn android_tools_page_wires_image_and_rom_tools() {
    let page = read("ui/pages/AndroidToolsPage.slint");
    for (name, flag, cmd) in NEW_TOOLS {
        assert!(
            page.contains(&format!("name: \"{name}\"")),
            "缺少工具卡：{name}"
        );
        assert!(
            page.contains(&format!("root.{flag} = true")),
            "{name} 卡片没有设置打开开关 root.{flag}"
        );
        assert!(
            page.contains(&format!("open: root.{flag}")),
            "{name} 弹窗没有绑定 open: root.{flag}"
        );
        assert!(
            page.contains(&format!("close => {{ root.{flag} = false; }}")),
            "{name} 弹窗关闭时没有复位 root.{flag}"
        );
        assert!(page.contains(cmd), "{name} 弹窗的命令前缀应走真实 CLI：{cmd}");
    }
    // 三字段弹窗的中缀拼装（签名 / OTA）
    assert!(page.contains("command-middle1: \"\\\" --key \\\"\""));
    assert!(page.contains("command-middle2: \"\\\" --partition \""));
    assert!(page.contains("command-middle1: \" --version \""));
    assert!(page.contains("command-middle2: \" --android \""));
}

#[test]
fn new_tools_dispatch_to_real_cli_subcommands() {
    // kun-cli 侧必须真有对应分派（不是占位 / 未实现）
    let cli = read("../kun-cli/src/main.rs");
    for sub in ["avb-info", "avb-hash-footer", "image-ls", "xiaomi-ota", "oplus-rom"] {
        assert!(
            cli.contains(&format!("Some(\"{sub}\")")),
            "kun-cli 缺少 tools {sub} 分派"
        );
    }
    let mtk = read("../kun-cli/src/mtk_storage.rs");
    assert!(
        mtk.contains("Some(\"scatter-xml\")"),
        "kun-cli 缺少 mtk scatter-xml 分派"
    );
}

#[test]
fn android_tools_page_has_no_fake_defaults_for_new_fields() {
    let page = read("ui/pages/AndroidToolsPage.slint");
    for prop in [
        "avb-info-file",
        "avb-sign-image",
        "avb-sign-key",
        "avb-sign-partition",
        "image-file",
        "image-dir",
        "ota-codename",
        "ota-version",
        "ota-android",
        "oplus-query",
        "scatter-file",
    ] {
        assert!(
            page.contains(&format!("in-out property <string> {prop}: \"\";")),
            "字段 {prop} 必须默认留空（不能写死假路径 / 假机型）"
        );
    }
    for flag in [
        "show-avb-info",
        "show-avb-sign",
        "show-image-ls",
        "show-xiaomi-ota",
        "show-oplus-rom",
        "show-scatter-xml",
    ] {
        assert!(
            page.contains(&format!("in-out property <bool> {flag}: false;")),
            "开关 {flag} 必须默认关闭"
        );
    }
}
