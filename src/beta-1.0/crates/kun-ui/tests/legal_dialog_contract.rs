//! 使用条款同意弹窗 + 底部跑马灯网络资源提示 的契约测试。
//!
//! 守住四件事：
//! 1. Workbench 底部跑马灯包含「文件资源全部来自网络，仅供学习与参考」；
//! 2. 条款弹窗存在，列出三份规定且必须勾选后才能同意；
//! 3. 弹窗作为主窗最上层覆盖层接线，不能点遮罩绕过；
//! 4. Rust 侧把同意版本落盘，并能打开官网三份条款地址。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

#[test]
fn marquee_contains_network_resource_disclaimer() {
    let workbench = read("ui/Workbench.slint");
    assert!(
        workbench.contains("文件资源全部来自网络，仅供学习与参考"),
        "底部跑马灯缺少「文件资源全部来自网络，仅供学习与参考」"
    );
}

#[test]
fn legal_dialog_exists_and_requires_checkbox() {
    let dialog = read("ui/LegalDialog.slint");
    assert!(
        dialog.contains("export component LegalDialog inherits Rectangle"),
        "LegalDialog 必须是主窗内覆盖层（Rectangle）"
    );
    for label in ["《用户协议》", "《隐私政策》", "《免责声明》"] {
        assert!(dialog.contains(label), "条款弹窗缺少规定入口：{label}");
    }
    for key in ["\"terms\"", "\"privacy\"", "\"disclaimer\""] {
        assert!(dialog.contains(key), "条款弹窗缺少链接 key：{key}");
    }
    assert!(
        dialog.contains("enabled: root.checked"),
        "「同意并继续」必须由勾选状态控制（未勾选不可点）"
    );
    assert!(dialog.contains("不同意并退出"), "缺少「不同意并退出」按钮");
    assert!(dialog.contains("同意并继续"), "缺少「同意并继续」按钮");
    assert!(
        dialog.contains("文件资源全部来自网络，仅供学习与参考"),
        "条款弹窗摘要应说明文件资源来自网络、仅供学习与参考"
    );
}

#[test]
fn main_window_wires_legal_overlay() {
    let main = read("ui/main.slint");
    assert!(
        main.contains("import { LegalDialog } from \"LegalDialog.slint\""),
        "main.slint 必须导入 LegalDialog"
    );
    for needle in [
        "legal-open",
        "callback legal-agree",
        "callback legal-decline",
        "callback open-legal",
        "if root.legal-open",
        "agree => { root.legal-agree(); }",
        "decline => { root.legal-decline(); }",
        "open-legal(which) => { root.open-legal(which); }",
    ] {
        assert!(main.contains(needle), "main.slint 缺少条款弹窗接线：{needle}");
    }
    // 弹窗遮罩不能点击关闭（只能同意或退出）
    let overlay_start = main.find("if root.legal-open").expect("找不到 legal-open 覆盖层");
    let overlay = &main[overlay_start..];
    assert!(
        !overlay.contains("clicked => { root.legal-open = false"),
        "条款弹窗不应允许点击遮罩关闭"
    );
}

#[test]
fn rust_side_persists_acceptance_and_opens_official_urls() {
    let src = read("src/main.rs");
    for needle in [
        "const LEGAL_VERSION: i64 = 9;",
        "legal_needs_acceptance(s.legal_accepted_version)",
        "settings.legal_accepted_version = LEGAL_VERSION;",
        "app.on_legal_agree",
        "app.on_legal_decline",
        "app.on_open_legal",
        "https://kunawa.cn/terms",
        "https://kunawa.cn/privacy",
        "https://kunawa.cn/disclaimer",
    ] {
        assert!(src.contains(needle), "main.rs 缺少条款弹窗接线：{needle}");
    }
}