//! 刷机模式契约测试：FB / OS / Rec / FBD / MTK / EDL 六个模式，各自的按钮
//! 必须接到**该模式真正能用的命令**上。
//!
//! 背景（真机事故）：六个模式以前共用同一套命令 —— FB / OS / Rec 的「读分区表」
//! 发的是 `m:connect-read-gpt`，那要 9008 端口，在 Fastboot 模式下必然失败。
//! 用户看到的症状就是「切到 FB 模式，点什么都没反应」。
//!
//! 这里直接读源文件做核对，不依赖 GUI：
//!   · 每个模式的分区表显隐策略是有意为之（Rec / MTK 不能空着没表）；
//!   · 每个模式按钮映射出的命令，Rust 侧必须有处理分支；
//!   · FB / OS / Rec 三个模式绝不能落到 EDL 专用的读表命令上。

use std::collections::BTreeSet;
use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

/// 取出 `pure function op-command(...) -> string { ... }` 的函数体。
fn op_command_body(slint: &str) -> String {
    let start = slint
        .find("pure function op-command(")
        .expect("Workbench.slint 里找不到 op-command —— 按钮映射被改名了？");
    let rest = &slint[start..];
    let end = rest.find("\n    }").expect("op-command 函数体没有正常闭合");
    rest[..end].to_string()
}

/// 取出某个 `mode == "XX"` 分支下 return 的所有命令串。
fn commands_in_mode_branch(body: &str, mode: &str) -> Vec<String> {
    let needle = format!("root.mode == \"{mode}\"");
    let Some(pos) = body.find(&needle) else { return Vec::new() };
    // 该分支到下一个 `if (` 或函数结尾为止
    let rest = &body[pos..];
    let end = rest.find("\n        }\n").unwrap_or(rest.len());
    let branch = &rest[..end];
    let mut out = Vec::new();
    for piece in branch.split("return \"").skip(1) {
        if let Some(q) = piece.find('"') {
            out.push(piece[..q].to_string());
        }
    }
    out
}

/// `handle_menu_action` 里所有 `m:xxx` 命令分支（含字符串字面量匹配）。
fn handled_commands(main_rs: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(start) = main_rs.find("fn handle_menu_action") else {
        panic!("main.rs 里找不到 handle_menu_action");
    };
    let rest = &main_rs[start..];
    let end = rest.find("\nfn ").unwrap_or(rest.len());
    let body = &rest[..end];
    for line in body.lines() {
        // 形如 `        "fb-read-partitions" => {` 或 `"fb-devices" =>`
        let t = line.trim();
        let Some(rest) = t.strip_prefix('"') else { continue };
        let Some(q) = rest.find('"') else { continue };
        let name = &rest[..q];
        if !name.is_empty() {
            out.insert(name.to_string());
        }
    }
    out
}

#[test]
fn fastboot_modes_no_longer_use_edl_only_commands() {
    let slint = read("ui/Workbench.slint");
    let body = op_command_body(&slint);
    for mode in ["FB", "OS", "Rec"] {
        let cmds = commands_in_mode_branch(&body, mode);
        assert!(
            !cmds.is_empty(),
            "{mode} 模式没有任何专属按钮映射 —— 说明它又退回去共用 EDL 命令了"
        );
        // 这三个模式在真实设备上是 fastboot / adb 链路，不能用 EDL 读表
        assert!(
            !cmds.iter().any(|c| c == "m:connect-read-gpt"),
            "{mode} 模式不该发 EDL 专用的 m:connect-read-gpt（要 9008 端口，必然失败）：{cmds:?}"
        );
    }
}

#[test]
fn every_mode_button_command_has_a_rust_handler() {
    let slint = read("ui/Workbench.slint");
    let main_rs = read("src/main.rs");
    let handled = handled_commands(&main_rs);
    let body = op_command_body(&slint);

    // 抓 op-command 里所有 return 的命令串（不分模式）
    let mut cmds = BTreeSet::new();
    for piece in body.split("return \"").skip(1) {
        if let Some(q) = piece.find('"') {
            let cmd = &piece[..q];
            if cmd.starts_with("m:") {
                cmds.insert(cmd.to_string());
            }
        }
    }
    assert!(!cmds.is_empty(), "op-command 里没解析出任何命令");
    for cmd in cmds {
        let bare = cmd.trim_start_matches("m:");
        assert!(
            handled.contains(bare),
            "按钮命令 {cmd} 在 handle_menu_action 里没有处理分支 —— 点了会没反应"
        );
    }
}

#[test]
fn recovery_mode_shows_partition_table() {
    let slint = read("ui/Workbench.slint");
    let start = slint.find("pure function has-table(").expect("找不到 has-table");
    let rest = &slint[start..];
    let end = rest.find('\n').and_then(|_| rest.find("\n    }")).unwrap_or(rest.len());
    let body = &rest[..end];
    // Rec 模式要靠 fastboot erase 擦分区，没有表就无从勾选
    assert!(
        body.contains("\"Rec\""),
        "Rec 模式没显示分区表 —— 这个模式的擦分区/写分区将无法勾选任何行"
    );
}

#[test]
fn eeprom_modes_all_have_their_own_label_set() {
    let slint = read("ui/Workbench.slint");
    // op-labels 必须按模式给出不同的按钮文案，不能只有一套
    assert!(
        slint.contains("root.mode == \"FB\" ? [\"读分区表\""),
        "op-labels 里没有 FB 专属按钮行"
    );
    assert!(
        slint.contains("root.mode == \"FBD\" ? [\"分析分区表\""),
        "op-labels 里没有 FBD 专属按钮行"
    );
}
