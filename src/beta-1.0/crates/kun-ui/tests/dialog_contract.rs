//! 文件对话框的契约测试。
//!
//! 历史教训（两次真机故障，都表现为「点了没反应 / 弹出很慢」）：
//!
//! **第一次** —— `format!` 拼 PowerShell 时写成 `${multi}`，生成 `$$false`，
//! PowerShell 语法错误，脚本根本没跑。
//!
//! **第二次** —— 换成系统对话框后确实能弹了，但用户反馈「弹出速度好慢」：
//! PowerShell 冷启动 1274 ms + `Add-Type WinForms` 510 ms + 建对象 125 ms，
//! 合计约 **1.9 秒**才看到窗口。
//!
//! 现在改成直接调 `comdlg32!GetOpenFileNameW` / `shell32!SHBrowseForFolderW`，
//! 没有子进程也没有 .NET 冷启动。这些测试守住三件事：
//!   1. 不再有 PowerShell 依赖（性能与稳定性）；
//!   2. 原生绑定存在且被调用（功能）；
//!   3. 弹框不在 UI 线程上同步阻塞（否则窗口弹不出来）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

fn fn_body(src: &str, name: &str) -> String {
    let start = src
        .find(&format!("fn {name}("))
        .unwrap_or_else(|| panic!("找不到函数 {name}"));
    let rest = &src[start..];
    let end = rest
        .find("\n/// ")
        .or_else(|| rest.find("\nfn "))
        .unwrap_or(rest.len());
    rest[..end].to_string()
}

// ── 1. 性能：不能再用 PowerShell ──────────────────────────────────────────

/// `choose_system_path` 必须走原生 API，不能再启动 PowerShell。
///
/// 这是「弹出速度好慢」的根因：每次点按钮都要等一个新进程 + .NET 冷启动。
#[test]
fn choose_system_path_uses_native_api_not_powershell() {
    let body = fn_body(&read("src/main.rs"), "choose_system_path");
    assert!(
        body.contains("native_dialog::"),
        "choose_system_path 应调用 native_dialog 的原生实现"
    );
    assert!(
        !body.contains("powershell"),
        "choose_system_path 不该再启动 PowerShell（冷启动约 1.3 秒，用户要等近 2 秒才看到窗口）"
    );
    assert!(
        !body.contains("Add-Type"),
        "不该再拼 PowerShell + WinForms 脚本"
    );
}

/// 原生模块必须真的绑定了两个对话框 API。
#[test]
fn native_module_binds_comdlg32_and_shell32() {
    let src = read("src/native_dialog.rs");
    assert!(
        src.contains("fn GetOpenFileNameW"),
        "缺少 GetOpenFileNameW 绑定（打开文件对话框）"
    );
    assert!(
        src.contains("fn SHBrowseForFolderW"),
        "缺少 SHBrowseForFolderW 绑定（选择文件夹对话框）"
    );
    assert!(
        src.contains("#[link(name = \"comdlg32\")]"),
        "必须链接 comdlg32"
    );
    assert!(
        src.contains("#[link(name = \"shell32\")]"),
        "必须链接 shell32"
    );
}

/// 两个公开入口必须存在。
#[test]
fn native_module_exposes_both_pickers() {
    let src = read("src/native_dialog.rs");
    assert!(src.contains("pub fn pick_files("), "缺少 pick_files");
    assert!(src.contains("pub fn pick_folder("), "缺少 pick_folder");
}

// ── 2. 正确性：多选解析 ────────────────────────────────────────────────────

/// 多选时系统 API 写回的是 `目录\0名1\0名2\0\0`，必须正确拼回完整路径。
///
/// 拼错就会把「目录」当成文件名，或者只取到第一个文件。
#[test]
fn multi_select_parsing_handles_directory_prefix() {
    let src = read("src/native_dialog.rs");
    assert!(
        src.contains("fn parse_multi_sel("),
        "缺少多选解析函数"
    );
    // 必须 join 目录，而不是直接返回裸文件名
    assert!(
        src.contains("dir.join(p)"),
        "多选结果要把文件名 join 回目录，否则得到的是相对名而不是绝对路径"
    );
}

/// 打开文件必须带 OFN_NOCHANGEDIR —— 否则系统对话框会改进程当前目录，
/// 后续用相对路径调 adb/fastboot 会跑到别处去。
#[test]
fn open_file_preserves_working_directory() {
    let src = read("src/native_dialog.rs");
    assert!(
        src.contains("OFN_NOCHANGEDIR"),
        "缺少 OFN_NOCHANGEDIR：对话框会改进程 cwd，影响后续工具调用"
    );
    assert!(
        src.contains("OFN_FILEMUSTEXIST"),
        "应要求文件必须存在（避免用户手输不存在的路径）"
    );
}

/// 文件夹对话框必须只要真实目录，且用新式样式。
#[test]
fn folder_picker_uses_modern_style() {
    let src = read("src/native_dialog.rs");
    assert!(src.contains("BIF_RETURNONLYFSDIRS"), "只应允许选真实目录");
    assert!(src.contains("BIF_NEWDIALOGSTYLE"), "应使用新式文件夹对话框");
}

// ── 3. 线程：弹框不能阻塞 UI ──────────────────────────────────────────────

/// 弹框必须在后台线程执行，结果送回 UI 线程。
///
/// 同步阻塞 UI 事件线程时，系统对话框要靠消息泵才能显示，泵被占住就弹不出来
/// （真机上表现为「点了没反应」）。
#[test]
fn dialog_runs_on_background_thread() {
    let body = fn_body(&read("src/main.rs"), "open_pick_dialog");
    assert!(
        body.contains("thread::spawn"),
        "open_pick_dialog 必须在后台线程弹框"
    );
    assert!(
        body.contains("invoke_from_event_loop"),
        "选中结果要送回 UI 线程再更新状态"
    );
}

/// `choose_file`（给 `sys pick-file` 等旧入口用）不能加 `-WindowStyle Hidden`：
/// 它会连对话框一起隐藏，脚本异常退出。
#[test]
fn choose_file_does_not_hide_windows() {
    let src = read("src/main.rs");
    let body = fn_body(&src, "choose_file");
    assert!(
        !body.contains("-WindowStyle"),
        "choose_file 不能加 -WindowStyle Hidden：它会连对话框一起隐藏"
    );
    assert!(
        body.contains("CREATE_NO_WINDOW"),
        "隐藏控制台应该用 CREATE_NO_WINDOW（只影响 powershell 自己的控制台）"
    );
}

/// 历史坑：`format!` 模板里不能出现 `${`，否则生成 `$$xxx` 让 PowerShell 语法错误。
///
/// 即使现在主路径不用 PowerShell，`choose_file` 还在给其他入口用，
/// 这条仍然要守着。
#[test]
fn no_double_dollar_in_format_templates() {
    let src = read("src/main.rs");
    for (i, line) in src.lines().enumerate() {
        let t = line.trim();
        if t.starts_with("//") {
            continue;
        }
        assert!(
            !t.contains("${"),
            "第 {} 行出现 `${{`：format! 不认这种写法，会生成 `$$false` 让 PowerShell 语法错误\n  {t}",
            i + 1
        );
    }
}
