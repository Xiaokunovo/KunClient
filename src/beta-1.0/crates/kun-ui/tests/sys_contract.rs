//! 系统命令（`sys ...`）契约测试。
//!
//! 背景（真机反馈 2026-12-06）：点菜单「设备管理器」，状态栏显示
//! **「系统命令错误」** —— 因为 `sys` 前缀分支里只处理了
//! open-url / open-dir / hash / untgz / pick-file / pick-dir / choose-loader，
//! 漏了 `devmgmt`，于是落到「参数不认」的兜底分支。
//!
//! 这类 bug 的特征是：UI 映射看着对、命令也确实发出去了，但**后端没有对应分支**。
//! 所以这里直接读源文件，核对「UI 发出的 sys 子命令」与「Rust 侧处理的分支」一致。

use std::collections::BTreeSet;
use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

/// Slint 里所有 `ActionBridge.run("sys <sub> ...")` 的 sub。
fn sys_subcommands_from_ui(slint: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for piece in slint.split("\"sys ").skip(1) {
        let Some(end) = piece.find(|c: char| c == '"' || c.is_whitespace()) else { continue };
        let sub = &piece[..end];
        if !sub.is_empty() {
            out.insert(sub.to_string());
        }
    }
    out
}

/// `main.rs` 的 `sys ` 分支里处理了哪些 sub。
///
/// 两种写法都要认：
///   · `if sub == "devmgmt" { ... }`（前置特判）
///   · `let (program, args) = if sub == "open-url" { ... }`（程序分派表）
fn handled_subcommands(main_rs: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(start) = main_rs.find("if raw.starts_with(\"sys \")") else {
        panic!("main.rs 里找不到 `sys ` 分支");
    };
    let rest = &main_rs[start..];
    // 分支到下一个顶层代码段（设置持久化）结束；找不到时最多取 8000 字节，
    // 注意必须回退到 UTF-8 字符边界（源码含中文，8000 可能落在汉字中间把测试切崩）。
    let end = rest
        .find("// ── 设置持久化")
        .or_else(|| rest.find("// ── 快捷指令"))
        .unwrap_or_else(|| {
            let mut end = rest.len().min(8000);
            while end > 0 && !rest.is_char_boundary(end) {
                end -= 1;
            }
            end
        });
    let body = &rest[..end];
    for token in body.split("sub == \"").skip(1) {
        let Some(q) = token.find('"') else { continue };
        out.insert(token[..q].to_string());
    }
    out
}

#[test]
fn every_sys_subcommand_from_ui_has_a_rust_branch() {
    let slint = read("ui/Workbench.slint");
    let main_rs = read("src/main.rs");

    let from_ui = sys_subcommands_from_ui(&slint);
    assert!(!from_ui.is_empty(), "UI 里没解析到任何 sys 子命令");

    let handled = handled_subcommands(&main_rs);
    assert!(!handled.is_empty(), "main.rs 的 sys 分支没解析到任何子命令");

    for sub in &from_ui {
        assert!(
            handled.contains(sub),
            "UI 发了 `sys {sub}`，但 Rust 的 sys 分支里没有对应处理 —— \
             点了会显示「系统命令错误」。已处理：{handled:?}"
        );
    }
}

/// 设备管理器必须走自己的拉起逻辑，不能被塞进「按 program 名字 spawn」那张表。
#[test]
fn devmgmt_is_handled_before_program_dispatch() {
    let main_rs = read("src/main.rs");
    let start = main_rs
        .find("if raw.starts_with(\"sys \")")
        .expect("找不到 sys 分支");
    let body = &main_rs[start..];
    let devmgmt = body
        .find("sub == \"devmgmt\"")
        .expect("sys 分支里缺少 devmgmt 特判");
    // 必须出现在「程序分派表」之前 —— 表里的 program 是 mmc.exe 之外的常规程序。
    let dispatch = body
        .find("let (program, args)")
        .expect("找不到程序分派表");
    assert!(
        devmgmt < dispatch,
        "devmgmt 特判必须放在程序分派之前，否则会落进「系统命令错误」兜底分支"
    );
}

/// 兜底错误信息里要能看出「这个子命令没被支持」，而不是一句没头没尾的话。
#[test]
fn fallback_error_mentions_usage() {
    let main_rs = read("src/main.rs");
    let idx = main_rs
        .find("\"系统命令错误\"")
        .expect("找不到「系统命令错误」这个兜底提示");
    let window = &main_rs[idx..main_rs.len().min(idx + 400)];
    assert!(
        window.contains("用法："),
        "兜底提示应给用户可操作的信息（列出支持的子命令）"
    );
}
