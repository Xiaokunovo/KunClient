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
        workbench.contains("settings-items: [\"设置\"]"),
        "设置菜单应只剩「设置」一项（订阅页面 2026-12-26 已按用户要求删除，关于/账号已删除）"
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

// ── 5. 订阅页面删除 + 未订阅提示弹窗（2026-12-26）────────────────────────────

#[test]
fn subscription_page_removed_and_notice_dialog_wired() {
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    assert!(
        !ui.join("SubscriptionDialog.slint").exists(),
        "订阅页面 SubscriptionDialog.slint 已按用户要求删除"
    );

    let workbench = read("ui/Workbench.slint");
    for needle in ["SubscriptionDialog", "sub-open", "sub-buy", "sub-claim", "sub-redeem", "sub-afdian"] {
        assert!(
            !workbench.contains(needle),
            "Workbench 里不应再出现订阅页面残留（{needle}）"
        );
    }
    assert!(
        workbench.contains("if BackendBridge.notice-open : Rectangle"),
        "Workbench 里缺少通用提示弹窗（未订阅提示用）"
    );
    assert!(
        workbench.contains("BackendBridge.notice-text"),
        "提示弹窗没有显示 notice-text 文案"
    );
    assert!(
        !workbench.contains("items: [\"订阅\", \"设置\"]"),
        "设置菜单不应再有「订阅」入口"
    );

    let state = read("ui/state.slint");
    for needle in ["sub-open", "sub-buy", "sub-claim", "sub-redeem", "sub-afdian", "sub-refresh"] {
        assert!(
            !state.contains(needle),
            "state.slint 不应再保留已删除订阅页面的属性/回调（{needle}）"
        );
    }
    assert!(
        state.contains("notice-open: false") && state.contains("notice-text"),
        "state.slint 缺少通用提示弹窗状态（notice-open / notice-text）"
    );

    let src = read("src/main.rs");
    assert!(src.contains("fn subscription_block"), "缺少订阅闸门判定");
    for needle in ["/api/v2/subscription/afdian/link", "show_subscription_dialog", "on_sub_buy"] {
        assert!(
            !src.contains(needle),
            "main.rs 不应再保留已删除订阅页面的接线（{needle}）"
        );
    }
    assert!(
        src.contains("subscription_block(&cmd)"),
        "on_run 入口没有接订阅闸门 —— 设备与刷机功能会漏放"
    );
    assert!(
        src.contains("MembershipService::ensure_allowed"),
        "闸门没有接到 kun-app 的 SubscriptionGate"
    );
    assert!(
        src.contains("show_notice_dialog("),
        "被订阅闸门拦截后必须弹出提示弹窗"
    );
    // 非设备功能必须放行：未订阅用户仍要能看日志、更新、找客服。
    let gate_fn = src.find("fn requires_subscription").expect("缺少 requires_subscription");
    let body: String = src[gate_fn..].chars().take(900).collect();
    for keep in ["stop", "open-settings"] {
        assert!(body.contains(keep), "非设备动作 {keep} 必须放行");
    }

    let billing = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../kun-app/src/billing_service.rs"),
    )
    .expect("读取 billing_service.rs 失败");
    assert!(
        billing.contains("pub const NO_SUBSCRIPTION_MESSAGE: &str = \"尊敬的用户您还没有订阅无法使用该功能\";"),
        "未订阅提示文案必须与用户要求逐字一致"
    );
    assert!(
        billing.contains("active_at(now)"),
        "订阅闸门必须按真实订阅有效期判定，不能登录即放行"
    );
}

#[test]
fn login_window_defaults_unchecked_and_blank() {
    let login = read("ui/LoginWindow.slint");
    for prop in [
        "in-out property <bool> remember: false;",
        "in-out property <bool> remember-key: false;",
        "in-out property <bool> key-auth: false;",
    ] {
        assert!(login.contains(prop), "登录窗必须默认不勾选任何选项：缺少 {prop}");
    }
    let src = read("src/main.rs");
    assert!(
        src.contains("fn reset_login_form"),
        "缺少登录表单重置函数"
    );
    // 首次启动（没有 credentials.dat / key.dat）时全部默认不勾选；
    // 但用户之前主动勾选「记住登录凭证」成功登录后留下的加密凭据，启动时必须回填并保持勾选，
    // 否则「记住登录凭证」会失效。
    assert!(
        src.contains("if let Some((u, p)) = load_remembered_credentials(&credentials_path)"),
        "启动时应读取已保存的登录凭据并回填登录窗（记住登录凭证不能失效）"
    );
    assert!(
        src.contains("if let Some(k) = load_remembered_key(&key_path)"),
        "启动时应读取已保存的 Key 并回填登录窗（记住密钥不能失效）"
    );
    let prefill = src
        .find("if let Some((u, p)) = load_remembered_credentials(&credentials_path)")
        .unwrap();
    let prefill_block: String = src[prefill..].chars().take(520).collect();
    for needle in ["login.set_username(u.into());", "login.set_password(p.into());", "login.set_remember(true);", "login.set_key(k.into());", "login.set_remember_key(true);", "login.set_key_auth(true);"] {
        assert!(prefill_block.contains(needle), "凭据回填块缺少 {needle}");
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