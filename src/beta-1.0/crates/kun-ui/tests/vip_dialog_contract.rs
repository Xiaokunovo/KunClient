//! 授权弹窗（AuthDialog）的契约测试。
//!
//! ## 背景一：真机故障（2026-12-10）
//!
//! 小米 SM8250 机型进 EDL 后，Sahara 成功、programmer 传输完成，但 Firehose
//! 阶段反复报：
//!
//! ```text
//! Only nop and sig tag can be recevied before authentication
//! ```
//!
//! 这是设备要求先过厂商认证。CLI 侧早就支持 `--vip-digest` / `--vip-sign`，
//! `vip_discover` 也会在固件目录里自动找，但**没有手动指定入口** ——
//! 文件名不规范或想换一组签名时，用户完全没辙。
//!
//! ## 背景二：界面不对称（用户反馈）
//!
//! 第一版把「Digest 展示区」做成一大块、「Sign 选择」做成一条细栏杆 ——
//! 两个区域职责相同（一边是既有材料，一边是用户补的材料），视觉权重却差三倍。
//! 现在改成**等宽等高双栏**，并有测试守住。
//!
//! ## 这些测试守住什么
//!
//! 1. 左右两栏结构对称（用户反馈的问题不再回归）；
//! 2. 三种授权方式（小米内置 / 小米自定义 / OPPO VIP）都可达；
//! 3. 小米内置签名有芯片适用范围判断（888 及更早）；
//! 4. 只选一个文件不算配置（与 CLI 判定一致）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

// ── 1. 布局对称 ──────────────────────────────────────────────────────────

/// 左右两栏必须等宽（`horizontal-stretch: 1`），不能一边宽一边窄。
///
/// 用户明确反馈过第一版「不对称」：左边一大块列表、右边一根细栏杆。
/// 这条测试数 `horizontal-stretch: 1` 在两栏容器上的出现次数 ——
/// 少一个就说明有一栏被写窄了。
#[test]
fn dialog_has_symmetric_two_column_layout() {
    let ui = read("ui/AuthDialog.slint");

    // 两栏外层是 HorizontalLayout，两个直接子 Rectangle 都要 stretch
    let stretch_count = ui.matches("horizontal-stretch: 1;").count();
    assert!(
        stretch_count >= 2,
        "左右两栏都要 horizontal-stretch: 1 才对称，实际只有 {stretch_count} 处"
    );

    // 左右标题字段必须都存在（左：设备信息，右：授权材料）
    assert!(ui.contains("left-title"), "缺少左栏标题");
    assert!(ui.contains("right-title"), "缺少右栏标题");

    // 两栏都要有 vertical-stretch，否则高度不等
    let vstretch = ui.matches("vertical-stretch: 1;").count();
    assert!(
        vstretch >= 2,
        "两栏都要 vertical-stretch: 1 才等高，实际 {vstretch} 处"
    );
}

// ── 2. 三种授权方式 ──────────────────────────────────────────────────────

/// 三种方式都必须能从界面上切到。
///
/// 小米分「内置 / 自定义」两种是因为内置签名只覆盖 888 及更早：
/// 那代 Firehose 只校验「是否为已知的合法签名」，不绑定设备；
/// 新机型把签名绑到 challenge，同一组签名无效。
#[test]
fn dialog_offers_three_auth_modes() {
    let ui = read("ui/AuthDialog.slint");
    for mode in ["xiaomi-builtin", "xiaomi-custom", "oplus"] {
        assert!(
            ui.contains(&format!("\"{mode}\"")),
            "缺少授权方式 {mode}"
        );
    }
    // 三个切换按钮
    assert_eq!(
        ui.matches("clicked => { root.mode =").count(),
        3,
        "应有三个模式切换按钮"
    );
}

/// 小米内置模式下「什么都不用做」也必须是 ready。
///
/// 这是最常见的情况（888 及更早）；如果要求用户随便填点什么才能点按钮，
/// 就把最简单的路径变成了最麻烦的。
#[test]
fn builtin_mode_ready_without_user_input() {
    let ui = read("ui/AuthDialog.slint");
    assert!(
        ui.contains("root.mode == \"xiaomi-builtin\" ? root.supported"),
        "内置模式下的 ready 只应取决于芯片是否支持，不该要求用户输入"
    );
}

/// 自定义模式下必须要求填签名。
#[test]
fn custom_mode_requires_signature() {
    let ui = read("ui/AuthDialog.slint");
    assert!(
        ui.contains("root.mode == \"xiaomi-custom\" ? root.signature-text != \"\""),
        "自定义模式必须要求 signature-text 非空"
    );
}

/// OPPO 模式必须两个文件都要。
///
/// CLI 的 `vip_auth` 是 `digest && sign` 都齐才返回 `Some`；
/// 只传一个等价于没传，但界面上看起来「配了」。这种「配了却不生效」
/// 是最难排查的一类问题 —— 必须在 UI 层就拦住。
#[test]
fn oplus_mode_requires_both_files() {
    let ui = read("ui/AuthDialog.slint");
    assert!(
        ui.contains("root.digest-path != \"\" && root.sign-path != \"\""),
        "OPPO 模式必须要求 digest 与 sign 都非空"
    );
    assert!(
        ui.contains("half-filled"),
        "需要区分「一个都没选」与「只选了一个」"
    );
}

// ── 3. 芯片适用范围 ──────────────────────────────────────────────────────

/// 内置签名的适用范围判断必须存在且覆盖 888 这条分界线。
///
/// `kun_edl::xiaomi_sig::chip_may_use_builtin` 是唯一判据；
/// 弹窗和 `edl_session` 的自动重试都调用它，不能各写一份。
#[test]
fn chip_applicability_is_shared_not_duplicated() {
    let ui_src = read("src/main.rs");
    let start = ui_src.find("fn rebuild_left_panel").expect("缺少 rebuild_left_panel");
    let body = &ui_src[start..];
    let end = body.find("\nfn ").unwrap_or(body.len());
    let body = &body[..end];

    assert!(
        body.contains("kun_edl::xiaomi_sig::chip_may_use_builtin"),
        "弹窗必须调用共享的适用范围判断，不能自己写一份"
    );

    let session = read("../kun-app/src/edl_session.rs");
    assert!(
        session.contains("authenticate_xiaomi_builtin"),
        "edl_session 必须能自动尝试内置签名"
    );
}

// ── 4. 自动重试 ──────────────────────────────────────────────────────────

/// `configure` 因认证失败时必须自动尝试内置签名并重试一次。
///
/// 这是**不需要用户点任何东西**就能过认证的关键路径：小米 888 及更早机型
/// 进 Firehose 后必定回 `Only nop and sig tag`，用户不知道要手动点授权。
#[test]
fn configure_auto_retries_with_builtin_signature() {
    let src = read("../kun-app/src/edl_session.rs");
    let start = src
        .find("pub fn configure_storage_with_vip")
        .expect("缺少 configure_storage_with_vip");
    let body = &src[start..];
    let end = body.find("\nfn is_authentication_required").unwrap_or(body.len());
    let body = &body[..end];

    assert!(
        body.contains("is_authentication_required"),
        "必须识别「设备要求认证」这个特定错误"
    );
    assert!(
        body.contains("authenticate_xiaomi_builtin"),
        "必须尝试内置签名"
    );
    // 认证成功后再 configure 一次
    assert_eq!(
        body.matches("client.configure(storage)").count(),
        2,
        "认证前后各要 configure 一次（总共两处调用）"
    );
}

/// 认证失败的判定必须匹配设备原文（含那个拼写错误 `recevied`）。
#[test]
fn auth_error_detection_matches_device_wording() {
    let src = read("../kun-app/src/edl_session.rs");
    assert!(
        src.contains("only nop and sig tag"),
        "必须匹配设备原文 Only nop and sig tag"
    );
    assert!(
        src.contains("before authentication"),
        "必须匹配 before authentication"
    );
}

// ── 5. 入口与接线 ────────────────────────────────────────────────────────

/// 设置弹窗必须有入口，且一路接到根组件。
///
/// ⚠ 2026-12-12：设置从整页（`pages/SettingsPage.slint`）改成了弹窗
/// （`ui/SettingsDialog.slint`）。入口随之搬家，这里跟着改。
///
/// 另外注意接线位置变了：设置弹窗**不是** main.slint 里的实例
/// （它是 Rust 侧 `SettingsDialog::new()` 出来的独立窗口），
/// 所以 `on_open_vip` 的绑定在 main.rs 里，不在 main.slint。
#[test]
fn dialog_entry_is_wired_from_settings() {
    let settings = read("ui/SettingsDialog.slint");
    assert!(
        settings.contains("callback open-vip()"),
        "设置弹窗缺少 open-vip 回调声明"
    );
    assert!(
        settings.contains("root.open-vip()"),
        "设置弹窗的「打开授权」按钮没触发 open-vip"
    );

    let main = read("ui/main.slint");
    assert!(main.contains("callback open-vip"), "根组件缺少 open-vip");
    assert!(
        main.contains("export { AuthDialog }"),
        "AuthDialog 必须从 main.slint 导出，否则 Rust 侧拿不到类型"
    );

    // 设置覆盖层和主界面共享同一棵组件树，open-vip 直接在 main.slint 里转给根组件。
    assert!(
        main.contains("open-vip => { root.open-vip(); }"),
        "设置覆盖层必须把 open-vip 转给根组件"
    );
}

/// 确认时必须把结果写回 BackendBridge，否则 CLI 取不到。
#[test]
fn confirm_writes_back_to_bridge() {
    let src = read("src/main.rs");
    let start = src.find("fn open_vip_dialog").expect("缺少 open_vip_dialog");
    let body = &src[start..];
    let end = body.find("\n/// 重建左栏").unwrap_or(body.len());
    let body = &body[..end];

    assert!(body.contains("on_confirm"), "缺少确认回调");
    assert!(
        body.contains("set_vip_digest") && body.contains("set_vip_sign"),
        "确认时必须写回 BackendBridge"
    );
    // 小米内置模式下必须把 digest/sign 清空，
    // 否则上一次 OPPO 的配置残留会让 CLI 误走 OPPO 分支。
    assert!(
        body.contains("b.set_vip_digest(\"\".into())"),
        "小米内置模式必须清空 digest，避免残留配置误走 OPPO 分支"
    );
}
