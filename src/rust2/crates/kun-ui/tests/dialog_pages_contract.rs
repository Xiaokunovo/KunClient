//! 设置覆盖层 / 关于与账号入口删除 的契约测试。
//!
//! ## 背景
//!
//! - 2026-12-15：设置从独立 Window 改成主窗口内的覆盖层（Slint 的 global 是
//!   每个组件实例一份，独立 Window 里的 Theme 改不到主界面）。
//! - 2026-12-16：用户要求删除「关于」和「账号设置」——设置菜单只剩「设置」，
//!   关于弹窗、账号页入口、设置里的账号分区全部下线。
//!
//! ## 这些测试守住什么
//!
//! 1. 设置不再是整页，而是主窗内覆盖层，和主界面共享同一份 Theme；
//! 2. 设置弹窗组件存在且导出；
//! 3. 「关于」「账号」不再有任何入口与实现；
//! 4. 打开设置时从真实配置读取当前值。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

// ── 1. 设置是主窗内覆盖层 ─────────────────────────────────────────────────

#[test]
fn settings_is_overlay_inside_main_window() {
    let main = read("ui/main.slint");
    assert!(
        !main.contains("current-page == \"Settings\""),
        "设置不应再是整页"
    );
    assert!(
        !main.contains("current-page == \"About\""),
        "关于页面/弹窗已按用户要求删除"
    );
    assert!(
        !main.contains("export { SettingsDialog }"),
        "SettingsDialog 是覆盖层（Rectangle），不应 export —— Slint 只为 Window 生成类型，\
         导出一个 Rectangle 只会让 Rust 侧拿到不存在的类型"
    );

    let settings = read("ui/SettingsDialog.slint");
    assert!(
        settings.contains("export component SettingsDialog inherits Rectangle"),
        "SettingsDialog 必须是主窗内的覆盖层（Rectangle），不能再是独立 Window —— \
         独立 Window 会拿到另一份 Slint global，主题色/设置回调都不通"
    );
    assert!(
        main.contains("SettingsDialog {"),
        "SettingsDialog 必须作为覆盖层实现在 main.slint 里"
    );
    assert!(
        main.contains("settings-open"),
        "根组件缺少 settings-open 开合状态"
    );
}

// ── 2. 关于 / 账号已删除 ───────────────────────────────────────────────────

#[test]
fn about_and_account_are_removed() {
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    assert!(
        !ui.join("AboutDialog.slint").exists(),
        "AboutDialog.slint 已按用户要求删除"
    );
    assert!(
        !ui.join("pages/AccountPage.slint").exists(),
        "AccountPage.slint 已按用户要求删除"
    );

    let main = read("ui/main.slint");
    for needle in ["AboutDialog", "AccountPage", "open-about", "go-account", "refresh-profile", "logout"] {
        assert!(
            !main.contains(needle),
            "main.slint 里不应再出现「{needle}」（关于/账号已删除）"
        );
    }

    let workbench = read("ui/Workbench.slint");
    assert!(
        workbench.contains("settings-items: [\"订阅\", \"设置\"]"),
        "设置菜单应为「订阅 + 设置」两项（关于/账号已删除，订阅是 2026-12-18 新增）"
    );
    assert!(
        !workbench.contains("item == \"关于\""),
        "run-menu 不应再有「关于」分支"
    );
    assert!(
        !workbench.contains("item == \"账号\""),
        "page-key 不应再有「账号」分支"
    );
    assert!(
        !workbench.contains("callback open-about"),
        "Workbench 不应再声明 open-about 回调"
    );

    let settings = read("ui/SettingsDialog.slint");
    assert!(
        !settings.contains("go-account") && !settings.contains("callback logout"),
        "设置弹窗里不应再有账号详情/退出登录回调"
    );
    assert!(
        !settings.contains("label: \"账号\""),
        "设置左导航里不应再有「账号」分区"
    );

    let login = read("ui/LoginWindow.slint");
    assert!(
        !login.contains("\"关于\""),
        "登录窗里的「关于」标签页也应删除"
    );

    let src = read("src/main.rs");
    for needle in ["ABOUT_DIALOG", "on_open_about", "on_refresh_profile", "on_logout"] {
        assert!(
            !src.contains(needle),
            "Rust 侧不应再保留「{needle}」的接线（关于/账号已删除）"
        );
    }
}

#[test]
fn settings_dialog_has_three_sections() {
    let settings = read("ui/SettingsDialog.slint");
    // 2026-12-17 用户要求：设置页改简单、去掉侧边栏，三块内容在单列里顺序展示。
    assert!(
        !settings.contains("NavItem"),
        "设置弹窗不应再有左侧导航项"
    );
    assert!(
        !settings.contains("root.section =="),
        "设置弹窗不再用侧边栏分区切换"
    );
    for heading in ["外观", "刷机", "维护"] {
        assert!(
            settings.contains(&format!("text: \"{heading}\"")),
            "设置弹窗缺少分区标题 {heading}"
        );
    }
    assert!(
        settings.contains("Flickable"),
        "设置内容应放在单列滚动区域里"
    );
    assert!(
        !settings.contains("\"账号\""),
        "账号分区应已删除"
    );
}

// ── 3. 菜单入口 ────────────────────────────────────────────────────────────

#[test]
fn settings_menu_item_opens_overlay() {
    let workbench = read("ui/Workbench.slint");
    let menu_fn = workbench.find("function run-menu").expect("缺少 run-menu");
    let menu_body: String = workbench[menu_fn..].chars().take(900).collect();
    assert!(
        menu_body.contains("root.open-settings()"),
        "run-menu 必须把「设置」转给 open-settings"
    );

    let main = read("ui/main.slint");
    assert!(
        main.contains("callback open-settings()"),
        "根组件缺少 open-settings 回调声明"
    );
    assert!(
        main.contains("open-settings => { root.open-settings(); }"),
        "Workbench 没有把 open-settings 转给根组件"
    );
}

// ── 5. 订阅制（2026-12-18）──────────────────────────────────────────────

#[test]
fn subscription_dialog_and_gate_are_wired() {
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    assert!(ui.join("SubscriptionDialog.slint").exists(), "缺少订阅窗口 SubscriptionDialog.slint");

    let dialog = read("ui/SubscriptionDialog.slint");
    assert!(
        dialog.contains("export component SubscriptionDialog inherits Rectangle"),
        "订阅窗口必须是主窗内覆盖层（Rectangle），不能是独立 Window —— 否则拿不到同一份 BackendBridge"
    );
    for needle in ["sub-buy", "sub-claim", "sub-redeem", "sub-refresh", "sub-open-afdian", "sub-bind-afdian"] {
        assert!(dialog.contains(needle), "订阅窗口缺少 {needle} 入口");
    }
    // 绑定爱发电昵称：买家爱发电留言里写的是昵称而不是平台用户名。
    assert!(
        dialog.contains("sub-afdian-nick"),
        "订阅窗口缺少爱发电昵称绑定（sub-afdian-nick）"
    );

    let workbench = read("ui/Workbench.slint");
    assert!(
        workbench.contains("if BackendBridge.sub-open : Rectangle"),
        "Workbench 里缺少订阅覆盖层"
    );
    assert!(
        workbench.contains("SubscriptionDialog {"),
        "订阅窗口没有实例化"
    );

    let src = read("src/main.rs");
    assert!(src.contains("fn subscription_block"), "缺少订阅闸门判定");
    assert!(
        src.contains("/api/v2/subscription/afdian/link"),
        "main.rs 没有调爱发电昵称绑定接口（/api/v2/subscription/afdian/link）"
    );
    assert!(
        src.contains("subscription_block(&cmd)"),
        "on_run 入口没有接订阅闸门 —— 设备与刷机功能会漏放"
    );
    assert!(
        src.contains("MembershipService::ensure_allowed"),
        "闸门没有接到 kun-app 的 SubscriptionGate"
    );
    // 非设备功能必须放行：到期用户仍要能看日志、更新、找客服。
    let gate_fn = src.find("fn requires_subscription").expect("缺少 requires_subscription");
    let body: String = src[gate_fn..].chars().take(900).collect();
    for keep in ["stop", "open-settings"] {
        assert!(body.contains(keep), "非设备动作 {keep} 必须放行");
    }
}

// ── 4. 打开时读真实配置 ────────────────────────────────────────────────────

#[test]
fn dialogs_keep_state_between_opens() {
    let src = read("src/main.rs");
    assert!(
        src.contains("fn open_settings_overlay"),
        "缺少 open_settings_overlay"
    );
    let start = src.find("fn open_settings_overlay").expect("缺少 open_settings_overlay");
    let body: String = src[start..].chars().take(2000).collect();
    assert!(
        body.contains("set_settings_open(true)"),
        "打开设置必须复用主窗并置 settings-open"
    );
}

#[test]
fn settings_dialog_reads_real_config_values() {
    let src = read("src/main.rs");
    assert!(
        src.contains("fn engine_setting"),
        "缺少读引擎参数的函数"
    );
    let start = src.find("fn open_settings_overlay").expect("缺少 open_settings_overlay");
    let body: String = src[start..].chars().take(2500).collect();
    assert!(
        body.contains("engine_setting("),
        "打开设置覆盖层时必须从配置读取真实值"
    );
}