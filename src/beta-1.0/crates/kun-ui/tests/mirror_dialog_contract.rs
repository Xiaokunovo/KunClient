//! 投屏小窗（MirrorDialog.slint）契约测试。
//!
//! ## 背景
//!
//! - 2026-12-20：用户「投屏做成单独的窗口简单小巧一点」→ 从 920×590 的双栏大弹窗
//!   拆成独立窗口。
//! - 2026-12-26：用户「投屏界面做的小巧一点简洁一点」→ 收紧到 320×288：
//!   系统原生标题栏；去掉日志面板，底部固定两行信息区；选项改紧凑胶囊。
//! - 2026-12-27：用户「投屏功能非常难用」→ 改成「选设备 → 点开始」的直接流程：
//!   · 设备下拉点选（`device-titles` / `device-serials`，自动选中第一台），不再手抄序列号；
//!   · 整行 44px 大主按钮「开始投屏 / 停止投屏」+ 次行「截图 / 高级设置」；
//!   · 模式 / 画质 / 帧率 / 码率 / 音频 / 置顶 / 无线连接收进「高级设置」折叠面板；
//!   · 截图走 `mirror-shot`（真实保存到电脑「图片\KunClient」）；
//!   · 无线连接走 `adb connect`；scrcpy 退出后台监听把按钮恢复为「开始投屏」。
//!
//! ## 这些测试守住什么
//!
//! 1. 宽度保持 320，默认只显示「设备下拉 + 大主按钮 + 截图/高级设置 + 状态区」
//!    （收起 224 高，展开高级设置 396 高），不把日志面板 / 第二层标题行塞回来；
//! 2. 三种模式与全部控件、真实 scrcpy / adb 命令都还在；
//! 3. 失败原因走底部状态区（detail-text），刷新设备时清掉旧原因。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

#[test]
fn mirror_dialog_stays_compact() {
    let ui = read("ui/MirrorDialog.slint");
    assert!(
        ui.contains("preferred-width: 320px;"),
        "投屏小窗宽度必须保持 320（2026-12-26 用户要求小巧一点）"
    );
    assert!(
        ui.contains("preferred-height: root.advanced-open ? 396px : 224px;"),
        "投屏小窗默认收起为 320×224，展开「高级设置」才长到 396 高"
    );
    assert!(
        ui.contains("min-width: 320px;") && ui.contains("min-height: root.advanced-open ? 396px : 224px;"),
        "投屏小窗的最小尺寸也要跟折叠状态一致，别被内容撑乱"
    );
    assert!(
        !ui.contains("LogPanel") && !ui.contains("panel-height"),
        "投屏小窗已去掉日志面板（失败原因在底部状态区显示），别再塞回来"
    );
    assert!(
        !ui.contains("text: \"手机投屏\"") && !ui.contains("text: \"关闭\""),
        "不要自绘第二层标题行：系统标题栏已显示「KunClient · 手机投屏」，关闭用标题栏的 ×"
    );
}

#[test]
fn mirror_dialog_keeps_all_actions() {
    let ui = read("ui/MirrorDialog.slint");
    for needle in [
        "label: \"ADB 投屏\"",
        "label: \"OTG 鼠标\"",
        "label: \"纯 OTG\"",
        "label: \"原始\"",
        "label: \"1080P\"",
        "label: \"720P\"",
        "label: \"8M\"",
        "label: \"4M\"",
        "label: \"2M\"",
        "label: \"音频\"",
        "label: \"置顶\"",
        "label: \"60\"",
        "label: \"30\"",
        "text: \"开始投屏\"",
        "text: \"停止投屏\"",
        "text: \"截图\"",
        "text: \"刷新\"",
        "text: \"检测 UHID\"",
    ] {
        assert!(ui.contains(needle), "投屏小窗缺少控件：{needle}");
    }
    // 真实命令仍经 ActionBridge 派发（不是假数据）
    assert!(
        ui.contains("ActionBridge.run(cmd, \"MirrorDialog\")"),
        "投屏小窗的动作必须仍走 ActionBridge.run(cmd, \"MirrorDialog\")"
    );
    for needle in [
        "--video-bit-rate",
        "--max-fps",
        "--keyboard=uhid --mouse=uhid",
        "--otg --keyboard=aoa --mouse=aoa --no-audio",
        "scrcpy-stop",
    ] {
        assert!(ui.contains(needle), "投屏小窗缺少真实 scrcpy 参数 / 动作：{needle}");
    }
}

#[test]
fn mirror_dialog_sets_titlebar_logo() {
    // 2026-12-26 用户反馈「左上角的 logo 没改啊」：改用原生标题栏后 MirrorDialog 没设 icon，
    // 左上角显示的是系统默认的空白程序图标。主窗 / 登录窗都设了 assets/logo.png，投屏小窗也必须设。
    let ui = read("ui/MirrorDialog.slint");
    assert!(
        ui.contains("icon: @image-url(\"assets/logo.png\");"),
        "投屏小窗必须设置窗口图标 icon: @image-url(\"assets/logo.png\")，否则标题栏左上角是系统默认空白图标"
    );
    for rel in ["ui/main.slint", "ui/LoginWindow.slint"] {
        let other = read(rel);
        assert!(
            other.contains("icon: @image-url(\"assets/logo.png\");"),
            "{rel} 也应设置同一个 logo 图标，保持三个窗口标题栏左上角一致"
        );
    }
}

#[test]
fn failure_reason_shows_in_footer_not_log_panel() {
    let ui = read("ui/MirrorDialog.slint");
    assert!(
        ui.contains("in-out property <string> detail-text"),
        "缺少底部状态区第二行的失败原因 / 输出属性 detail-text"
    );
    assert!(
        ui.contains("max-lines: 3"),
        "失败原因最多显示 3 行（省略号收尾），不能把 224 高的小窗撑破或裁掉"
    );
    // adb 的原始退出码状态对用户没意义：换成「xx完成」，输出放第二行。
    assert!(
        ui.contains("starts-with(\"adb 退出码\")"),
        "run() 应把 adb 退出码状态换成可读的动作结果"
    );
    let src = read("src/main.rs");
    assert!(
        src.contains("fn refresh_mirror_dialog_devices(d: &MirrorDialog)"),
        "缺少投屏小窗的刷新设备函数"
    );
    let start = src.find("fn refresh_mirror_dialog_devices").expect("缺少 refresh_mirror_dialog_devices");
    let body: String = src[start..].chars().take(4000).collect();
    assert!(
        body.contains("d.set_detail_text(\"\".into());"),
        "刷新设备时必须清掉上一条失败原因，否则第二行会一直挂着旧报错"
    );
}

/// 2026-12-27「投屏功能非常难用」的核心改动：
/// 设备下拉点选（不再手抄序列号）+ 主按钮整行 + 高级设置折叠 + 真截图 / 无线连接 / 退出同步。
#[test]
fn easy_mirror_flow_contract() {
    let ui = read("ui/MirrorDialog.slint");
    for needle in [
        "in-out property <[string]> device-titles",
        "in-out property <[string]> device-serials",
        "in-out property <string> device-label",
        "in-out property <bool> device-menu-open",
        "in-out property <bool> advanced-open",
        "in-out property <string> wireless-addr",
        "for title[idx] in root.device-titles",
        "text: root.advanced-open ? \"收起高级设置\" : \"高级设置\"",
        "component BigAction inherits Rectangle",
        "text: \"连接\"",
    ] {
        assert!(ui.contains(needle), "投屏小窗缺少易用化改造的界面要素：{needle}");
    }
    assert!(
        ui.contains("mirror-shot") && ui.contains("adb connect "),
        "投屏小窗的截图必须走 mirror-shot（保存到电脑）、无线连接必须走 adb connect"
    );
    assert!(
        !ui.contains("adb shell screencap -p /sdcard/kun_shot.png"),
        "旧截图只把图片留在手机 /sdcard，用户根本拿不到；必须改用 mirror-shot"
    );

    let src = read("src/main.rs");
    for needle in [
        "fn spawn_scrcpy_exit_watch",
        "static MIRROR_DIALOG_WEAK",
        "static SCRCPY_RUN_GEN",
        "d.set_device_titles(",
        "d.set_device_serials(",
        "d.set_device_label(",
        "tools::mirror_screenshot(",
        "tools::parse_adb_connect_output(",
        "\"mirror-shot\"",
        "\"adb connect \"",
    ] {
        assert!(src.contains(needle), "src/main.rs 缺少投屏易用化改造的 Rust 实现：{needle}");
    }

    let tools = read("../kun-app/src/external_tools.rs");
    for needle in ["pub fn parse_adb_connect_output", "pub fn mirror_screenshot", "pub fn screenshot_dir"] {
        assert!(tools.contains(needle), "external_tools.rs 缺少：{needle}");
    }
}