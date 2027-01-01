//! 合规回归测试：确认与 DISCLAIMER.md 承诺冲突的功能确实被移除或拒绝。
//!
//! 背景（2026-12-05）：免责声明承诺「不提供清除 FRP、解锁账号锁或绕过激活
//! 验证的功能」，而代码里曾有 `m:remove-frp` 下发 `fastboot erase frp`。
//! 二者不能并存，功能已移除。这些测试钉住「不会再悄悄加回来」。
//!
//! 🔴 判据要避开两类误报（都是实际踩过的）：
//!    · 测试文件自身就写着 `contains("erase") && contains("frp")`，
//!      扫源码时必须跳过 tests/ 目录，否则永远自我命中；
//!    · 合规移除后代码里必然留着说明性注释（「已移除 fastboot erase frp」）
//!      和拒绝分支名（"remove-frp"），两者都不算违规。

use std::path::{Path, PathBuf};

fn crate_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// 源码里不许出现 FRP 清除的**实际命令**。
///
/// 判据与 build-release.sh 的合规闸门一致：把一行里的所有字符串字面量拼起来，
/// 只有同时含 erase 与 frp 才算命中。注释里的说明文字和分支名都不会误报。
#[test]
fn no_frp_erase_command_in_source() {
    let crates_dir = crate_root().parent().expect("crates/ 上级目录").to_path_buf();
    let mut hits = Vec::new();
    walk_rs(&crates_dir, &mut hits);

    assert!(
        hits.is_empty(),
        "发现 FRP 清除命令，与 DISCLAIMER.md 的承诺冲突（见 docs/COMPLIANCE.md §3.1）：\n{}",
        hits.join("\n")
    );
}

fn walk_rs(dir: &Path, hits: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            // target：编译产物；tests：测试文件自身会提到这些关键字（自我命中）。
            if name == "target" || name == "tests" {
                continue;
            }
            walk_rs(&path, hits);
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        for (idx, line) in text.lines().enumerate() {
            // 整行注释直接跳过：说明性文字不构成违规。
            let trimmed = line.trim_start();
            if trimmed.starts_with("//") {
                continue;
            }
            let joined = string_literals(line).join(" ").to_ascii_lowercase();
            if joined.contains("erase") && joined.contains("frp") {
                hits.push(format!("{}:{}: {}", path.display(), idx + 1, trimmed));
            }
        }
    }
}

/// 抽出一行里所有 `"..."` 字面量的内容（够用即可，不处理原始字符串）。
fn string_literals(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(open) = rest.find('"') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('"') else { break };
        out.push(after[..close].to_string());
        rest = &after[close + 1..];
    }
    out
}

/// 菜单里不许再有「移除 FRP」这类**可点击入口**。
///
/// 只查菜单数组里的真实条目，不查注释：合规移除后注释里会写明「已移除
/// MI 移除 FRP」，那是说明不是入口。
#[test]
fn no_frp_menu_entry() {
    let slint = std::fs::read_to_string(crate_root().join("ui/Workbench.slint"))
        .expect("读取 Workbench.slint");

    // 取出 quick-items 等菜单数组的内容（去掉注释行后再查）。
    let mut clickable = String::new();
    for menu in ["quick", "advanced", "aux", "mtk", "settings"] {
        let needle = format!("{menu}-items:");
        let Some(start) = slint.find(&needle) else { continue };
        let Some(open) = slint[start..].find('[').map(|i| start + i) else { continue };
        let Some(close) = slint[open..].find(']').map(|i| open + i) else { continue };
        for line in slint[open..close].lines() {
            if line.trim_start().starts_with("//") {
                continue;
            }
            clickable.push_str(line);
            clickable.push('\n');
        }
    }

    for banned in ["MI 移除 FRP", "擦除Frp"] {
        assert!(
            !clickable.contains(banned),
            "菜单里仍有可点击的「{banned}」—— 与免责声明冲突，见 docs/COMPLIANCE.md §3.1"
        );
    }
}

/// 被移除的动作必须**明确拒绝**，而不是静默变成「未知动作」。
///
/// 老版本的快捷指令/外部脚本可能仍在调用 `m:remove-frp`。静默失败会让用户
/// 以为是程序坏了；必须给出「这是合规移除」的明确说明。
#[test]
fn removed_action_still_rejected_explicitly() {
    let main_rs = std::fs::read_to_string(crate_root().join("src/main.rs"))
        .expect("读取 main.rs");
    assert!(
        main_rs.contains("\"remove-frp\" =>"),
        "remove-frp 的拒绝分支不见了 —— 老脚本调用会落到「未知动作」"
    );
    assert!(
        main_rs.contains("不提供清除 FRP"),
        "拒绝文案必须说明是合规移除，而不是笼统报错"
    );
    // 拒绝分支里绝不能真的下发 fastboot 命令。
    let Some(start) = main_rs.find("\"remove-frp\" =>") else { return };
    let branch: String = main_rs[start..].chars().take(700).collect();
    assert!(
        !branch.contains("fastboot_chain"),
        "remove-frp 分支仍在执行 fastboot 命令 —— 功能没有真正移除"
    );
}

/// 免责声明必须随包分发，且明确写出 FRP 立场。
#[test]
fn disclaimer_exists_and_states_frp_policy() {
    // 目录层级：crates/kun-ui → crates → src/rust2 → src → 仓库根。
    // DISCLAIMER.md 在仓库根（与 LICENSE 同级），包内副本由 build-release.sh 拷入。
    let mut dir = crate_root();
    let mut path = None;
    for _ in 0..5 {
        let candidate = dir.join("DISCLAIMER.md");
        if candidate.is_file() {
            path = Some(candidate);
            break;
        }
        match dir.parent() {
            Some(parent) => dir = parent.to_path_buf(),
            None => break,
        }
    }
    let path = path.unwrap_or_else(|| {
        panic!(
            "找不到 DISCLAIMER.md（从 {} 向上找了 5 级）",
            crate_root().display()
        )
    });
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()));
    assert!(
        text.contains("不提供清除 FRP"),
        "DISCLAIMER.md 必须明确写出「不提供清除 FRP」，否则与功能不一致时无从对照"
    );
}
