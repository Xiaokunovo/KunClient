//! 删除项的契约测试（2026-12-13 用户要求）。
//!
//! 用户要求删掉三个功能入口：
//!   · 「修改分区」
//!   · 「分析 LUN」
//!   · 「Cust制作」
//!
//! 要求：
//!   1. 工作台「其他界面」页不再有这三个按钮；
//!   2. 菜单里也没有对应项；
//!   3. Rust 侧保留分支但**明确告知已下线**（外部脚本/快捷指令
//!      仍可能调用 `m:modify-partition` 等，不能静默变成「未知动作」）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

/// 三个按钮必须从工作台界面消失。
#[test]
fn removed_buttons_are_gone_from_workbench() {
    let wb = read("ui/Workbench.slint");
    // 只看代码行（注释里保留了解释为什么删）
    let code: String = wb
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for label in ["分析LUN", "修改分区", "Cust制作"] {
        assert!(
            !code.contains(label),
            "工作台仍显示「{label}」按钮 —— 用户要求删除"
        );
    }
    // 对应的命令也不能出现在界面里
    for cmd in ["m:analyze-lun", "m:modify-partition", "m:make-cust"] {
        assert!(
            !code.contains(cmd),
            "工作台仍引用 {cmd}"
        );
    }
}

/// 「其他界面」整页已删除（2026-12-14 用户要求）。
///
/// 之前只删了该页的三个按钮，用户反馈还要把整页拿掉 ——
/// 于是页签与页内所有按钮（附加功能/云提取/解包OFP/Rec功能/合并散包/
/// MTK辅助/修改Persist/修改Modem）一并移除。
#[test]
fn other_interface_page_is_gone() {
    let wb = read("ui/Workbench.slint");
    let code: String = wb
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    for label in [
        "附加功能", "云提取", "解包OFP", "Rec功能", "合并散包", "MTK辅助",
        "修改Persist", "修改Modem",
    ] {
        assert!(
            !code.contains(&format!("label: \"{label}\"")),
            "工作台仍有「{label}」按钮 —— 「其他界面」整页应已删除"
        );
    }
    assert!(
        !code.contains("其他界面"),
        "工作台仍显示「其他界面」页签"
    );
    // 对应的命令也不再被界面引用
    for cmd in [
        "m:extra-tools", "m:cloud-extract", "m:unpack-ofp", "m:rec-tools",
        "m:merge-scatter", "m:mtk-helper", "m:modify-persist", "m:modify-modem",
    ] {
        assert!(!code.contains(cmd), "工作台仍引用 {cmd}");
    }
    // 页签相关状态也要清掉
    assert!(!code.contains("debug-tab"), "工作台仍有 debug-tab 残留");
    assert!(!code.contains("active-tab"), "工作台仍有 active-tab 残留");
}

/// Rust 侧必须明确告知已下线，而不是静默失败或照常执行。
#[test]
fn removed_commands_report_offline() {
    let src = read("src/main.rs");
    for (branch, name) in [
        ("analyze-lun", "分析 LUN"),
        ("modify-partition", "修改分区"),
        ("make-cust", "Cust制作"),
    ] {
        let start = src
            .find(&format!("\"{branch}\" =>"))
            .unwrap_or_else(|| panic!("缺少 {branch} 分支"));
        let rest = &src[start..];
        let end = rest[12..]
            .find("\n        \"")
            .map(|i| i + 12)
            .unwrap_or_else(|| rest.len().min(800));
        let body: String = rest[..end].to_string();
        assert!(
            body.contains("已下线"),
            "{branch} 必须明确告知已下线：{body}"
        );
        assert!(
            !body.contains("run_cli_logged"),
            "{branch} 不该再真正执行命令"
        );
    }
}
