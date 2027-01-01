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
//! ## 背景三：2027-01-01 合规整改
//!
//! 小米「内置免授权签名」的来源缺少许可证声明，已全部删除：
//! 弹窗不再提供「小米 · 内置签名」选项，`edl_session` 也不再自动尝试任何内置签名，
//! 小米机型一律由用户在「小米 · 自定义签名」里粘贴 256 字节签名。
//!
//! ## 这些测试守住什么
//!
//! 1. 左右两栏结构对称（用户反馈的问题不再回归）；
//! 2. 两种授权方式（小米自定义 / OPPO VIP）都可达，内置签名入口不再存在；
//! 3. 只选一个文件不算配置（与 CLI 判定一致）；
//! 4. 认证流程不会自动尝试任何内置签名。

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

// ── 2. 两种授权方式 ──────────────────────────────────────────────────────

/// 两种方式都必须能从界面上切到；「内置签名」入口必须彻底消失。
#[test]
fn dialog_offers_two_auth_modes_without_builtin() {
    let ui = read("ui/AuthDialog.slint");
    for mode in ["xiaomi-custom", "oplus"] {
        assert!(ui.contains(&format!("\"{mode}\"")), "缺少授权方式 {mode}");
    }
    // 只看代码行（注释里可能保留历史说明），不应再有内置签名选项或文案
    let ui_code: String = ui
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !ui_code.contains("xiaomi-builtin") && !ui_code.contains("内置签名"),
        "2027-01-01 合规整改后不应再出现「内置签名」选项或文案"
    );
    // 两个切换按钮
    assert_eq!(
        ui.matches("clicked => { root.mode =").count(),
        2,
        "应有两个模式切换按钮"
    );
    // 默认模式必须是小米自定义，不再是内置
    assert!(
        ui.contains("in-out property <string> mode: \"xiaomi-custom\""),
        "默认模式应为 xiaomi-custom"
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

// ── 3. 内置签名已彻底移除 ────────────────────────────────────────────────

/// 签名常量文件里不能再有任何内置签名数据/解码逻辑。
#[test]
fn xiaomi_sig_module_has_no_builtin_data() {
    let src = read("../kun-edl/src/xiaomi_sig.rs");
    assert!(
        src.contains("pub const SIGNATURE_LENGTH: usize = 256;"),
        "应保留 256 字节长度常量"
    );
    assert!(
        !src.contains("pub const BUILTIN_SIGNATURES"),
        "不得再定义内置签名常量"
    );
    assert!(!src.contains("pub fn decode_builtin"), "不得再保留内置签名解码函数");
    for (i, line) in src.lines().enumerate() {
        assert!(
            line.chars().count() <= 200,
            "xiaomi_sig.rs 第 {} 行过长，疑似残留签名数据",
            i + 1
        );
    }
}

/// `edl_session` 的认证失败分支不得自动尝试内置签名，只允许使用用户签名。
#[test]
fn configure_never_auto_tries_builtin_signatures() {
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
        !body.contains("authenticate_xiaomi_builtin"),
        "不得自动尝试内置签名"
    );
    assert!(
        !body.contains("BUILTIN_SIGNATURES") && !body.contains("chip_may_use_builtin"),
        "不得引用任何内置签名或适用芯片判断"
    );
    assert!(
        body.contains("let Some(signature) = xiaomi_signature else"),
        "未提供用户签名时应直接报错"
    );
    // 认证成功后再 configure 一次
    assert_eq!(
        body.matches("client.configure(storage)").count(),
        2,
        "认证前后各要 configure 一次（总共两处调用）"
    );

    // 整个 kun-edl 协议层也不应再有内置签名入口
    let edl = read("../kun-edl/src/firehose.rs");
    assert!(
        !edl.contains("authenticate_xiaomi_builtin"),
        "FirehoseClient 不应再提供 authenticate_xiaomi_builtin"
    );
}

/// 设置弹窗 / 主界面的提示文案与代码也不能再提「内置签名」。
#[test]
fn builtin_signature_ui_and_wiring_removed() {
    let settings = read("ui/SettingsDialog.slint");
    assert!(
        !settings.contains("内置签名"),
        "设置弹窗不应再出现内置签名文案"
    );

    let main = read("src/main.rs");
    assert!(!main.contains("XIAOMI_BUILTIN_AUTH"), "应移除内置签名开关");
    assert!(
        !main.contains("chip_may_use_builtin"),
        "主界面不应再判断内置签名适用芯片"
    );
    assert!(
        !main.contains("xiaomi-builtin"),
        "主界面不应再切到 xiaomi-builtin 模式"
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

// ── 4. 入口与接线 ────────────────────────────────────────────────────────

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
    // 小米自定义模式下必须把 digest 清空，
    // 否则上一次 OPPO 的配置残留会让 CLI 误走 OPPO 分支。
    assert!(
        body.contains("b.set_vip_digest(\"\".into())"),
        "小米自定义模式必须清空 digest，避免残留配置误走 OPPO 分支"
    );
}
