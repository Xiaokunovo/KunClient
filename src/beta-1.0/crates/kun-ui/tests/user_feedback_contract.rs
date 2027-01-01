//! 用户反馈项的契约测试（2026-12-13 批量）。
//!
//! 覆盖这轮反馈的七件事：
//!   1. EDL 读分区表不应强制要求固件包（否则表格永远空白）；
//!   2. 文件对话框第二次打开不应自动预选上次文件；
//!   3. 版本号后带「by 小坤ovo」；
//!   4. 角色显示为开发者 / 管理员 / 普通用户；
//!   5. 日志字号 12px；
//!   6. 主题色贯穿日志；
//!   7. 双进度条：小=当前分区，大=整个任务。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

// ── 1. EDL 读分区表不该被固件包挡住 ───────────────────────────────────────

/// `read-gpt` 不得要求 package。
///
/// 设备已在 Firehose 时读分区表不需要固件包；旧实现在这里强制要求，
/// 用户点了「读分区表」只看到「请先选择固件包」—— 表格永远空白。
#[test]
fn read_gpt_does_not_require_package() {
    let src = read("src/edl_bridge.rs");
    let start = src.find("let needs_package").expect("缺少 needs_package");
    let body: String = src[start..].chars().take(400).collect();
    assert!(
        !body.contains("\"read-gpt\""),
        "read-gpt 不能出现在 needs_package 列表里：{body}"
    );
    assert!(
        body.contains("\"flash\"") && body.contains("\"erase\""),
        "flash / erase 仍必须要求固件包"
    );
}

// ── 2. 文件对话框不应自动预选 ─────────────────────────────────────────────

/// 选择资料必须用原生对话框（不预选文件），而不是 WinForms（会记住上次并预选）。
#[test]
fn file_picker_does_not_preselect_last_file() {
    let src = read("src/main.rs");
    let start = src.find("app.on_choose_dir").expect("缺少 on_choose_dir");
    // 只取 on_choose_dir 这个回调体（到下一个 app.on_ 为止），
    // 否则会误伤后面「自动选择」里仍在用的旧 WinForms 路径。
    let rest = &src[start..];
    let end = rest[12..]
        .find("app.on_")
        .map(|i| i + 12)
        .unwrap_or_else(|| rest.len().min(1200));
    let body: String = rest[..end].to_string();
    assert!(
        body.contains("choose_system_path"),
        "选择资料应走原生对话框（choose_system_path）"
    );
    // 只看代码行：注释里提到 WinForms 是为了说明「为什么不用它」，
    // 那不是实际调用。
    let code: String = body
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !code.contains("OpenFileDialog"),
        "不能再用 WinForms OpenFileDialog（它会记住并预选上次文件）：{code}"
    );
}

// ── 3. 版本号后缀 ──────────────────────────────────────────────────────────

#[test]
fn version_shows_author_suffix() {
    let state = read("ui/state.slint");
    let main_slint = read("ui/main.slint");
    assert!(
        state.contains("version-text"),
        "状态里必须有 version-text"
    );
    // 标题栏口径：KunClient · Ver x.y.z · 个性签名：<用户签名>
    assert!(
        main_slint.contains("个性签名："),
        "标题栏必须带「个性签名：」前缀"
    );
}

// ── 4. 角色中文映射 ───────────────────────────────────────────────────────

#[test]
fn role_names_are_localized() {
    let src = read("src/main.rs");
    let start = src.find("fn role_display_name").expect("缺少 role_display_name");
    let body: String = src[start..].chars().take(900).collect();
    assert!(body.contains("开发者"), "developer → 开发者");
    assert!(body.contains("管理员"), "admin → 管理员");
    assert!(body.contains("普通用户"), "user → 普通用户");
    assert!(body.contains("订阅用户"), "subscriber → 订阅用户");
    assert!(body.contains("\"subscriber\""), "必须识别 subscriber 角色 key");
}

// ── 5. 日志字号 ────────────────────────────────────────────────────────────

#[test]
fn log_text_is_12px() {
    let wb = read("ui/Workbench.slint");
    let start = wb.find("text: line.text").expect("缺少日志正文");
    let body: String = wb[start..].chars().take(300).collect();
    assert!(
        body.contains("font-size: 12px"),
        "日志正文应为 12px：{body}"
    );
}

// ── 6. 主题色贯穿日志 ──────────────────────────────────────────────────────

#[test]
fn accent_color_reaches_log_colors() {
    let theme = read("ui/theme/theme.slint");
    let start = theme.find("log-info:").expect("缺少 log-info");
    let body: String = theme[start..].chars().take(400).collect();
    assert!(
        body.contains("_accent-"),
        "log-info 必须跟随主题色（_accent-*）：{body}"
    );
    assert!(
        theme.contains("log-mark-ok:"),
        "必须有跟随主题色的 OKAY 标记色"
    );
    // 语义色不能跟主题走（红绿必须一眼可辨）：log-error 是固定色，不能引用 _accent-*
    let err_at = theme.find("log-error:").expect("缺少 log-error");
    let err_line: String = theme[err_at..].chars().take(120).collect::<String>();
    let err_line = err_line.lines().next().unwrap_or("").to_string();
    assert!(
        err_line.contains("dark ? #") && !err_line.contains("_accent-"),
        "log-error 必须是固定语义色（不随主题色变化）：{err_line}"
    );
}

// ── 7. 双进度条 ────────────────────────────────────────────────────────────

#[test]
fn two_progress_bars_with_distinct_roles() {
    let action = read("ui/action.slint");
    assert!(
        action.contains("total-progress"),
        "ActionBridge 必须有总任务进度属性"
    );
    assert!(
        action.contains("total-progress-text"),
        "必须有总进度的文字（如「3 / 12 分区」）"
    );

    let wb = read("ui/Workbench.slint");
    // 小进度条：任务栏内用 ActionBridge.progress（当前分区）
    let small = wb.find("text: ActionBridge.progress-text").expect("缺少小进度条标签");
    let small_body: String = wb[small..].chars().take(3000).collect();
    assert!(
        small_body.contains("value: ActionBridge.progress"),
        "任务栏里的小进度条应是分区级进度：{small_body}"
    );
    // 大进度条：底部全宽用 total-progress
    let big = wb.find("text: \"总进度\"").expect("缺少总进度标签");
    let big_body: String = wb[big..].chars().take(1200).collect();
    assert!(
        big_body.contains("value: ActionBridge.total-progress"),
        "底部大进度条应是总任务进度：{big_body}"
    );
    assert!(
        wb.contains("ActionBridge.total-progress-text"),
        "大进度条旁要显示分区计数"
    );
}

/// CLI 必须发 totalProgress 事件（大进度条的数据源）。
#[test]
fn cli_emits_total_progress_events() {
    let cli = read("../kun-cli/src/main.rs");
    assert!(
        cli.contains("fn emit_total_progress"),
        "CLI 必须有 totalProgress 事件发送函数"
    );
    assert!(
        cli.contains("\"fraction\": fraction"),
        "totalProgress 必须带当前分区 fraction，大进度条才能实时动"
    );
    assert!(
        cli.contains("firehose_for_with_total_progress"),
        "刷写/擦除要用带总进度的 FirehoseClient"
    );
}

// ── 8. 角色 ≠ 会员等级（2026-12-14 追加）─────────────────────────────────

/// /profile 的 role 与 vipLevelLabel 必须分开取、分开放。
///
/// 旧实现把第 3 个返回值（vipLevelLabel）当角色，
/// 界面上「角色」显示成「高级会员」而不是「管理员」。
#[test]
fn profile_role_is_not_vip_level() {
    let src = read("src/main.rs");
    let start = src.find("fn profile_fields").expect("缺少 profile_fields");
    let body: String = src[start..].chars().take(1600).collect();
    assert!(
        body.contains("str_of(d, \"role\")"),
        "profile_fields 必须取服务端的 role 字段"
    );
    assert!(
        body.contains("vipLevelLabel"),
        "会员等级应单独取 vipLevelLabel"
    );
    assert!(
        src.contains("struct ProfileFields"),
        "必须用独立结构区分 role / vip_label（结构定义在函数上方，不在窗口内）"
    );
    // 登录响应里角色能直接拿，但 VIP 字段不能写角色
    let login = src.find("角色暂用登录响应").unwrap_or(0);
    assert!(login > 0, "缺少 profile 回填分支");
}

/// 登录时不得把角色写进 vip / subscription 字段。
#[test]
fn login_does_not_write_role_into_vip_fields() {
    let src = read("src/main.rs");
    let start = src.find("g.set_role_text(role_for_ui").expect("缺少登录角色设置");
    let body: String = src[start..].chars().take(700).collect();
    assert!(
        !body.contains("set_vip_text(role_for_ui"),
        "不能把角色写进 vip-text"
    );
    assert!(
        !body.contains("set_subscription_text(role_for_ui"),
        "不能把角色写进 subscription-text"
    );
}

// ── 9. 日志行首统一 12px（2026-12-14 追加；12-17 结论标记移到行尾）──────

#[test]
fn log_line_header_is_12px() {
    let wb = read("ui/Workbench.slint");
    // 时间戳
    let t = wb.find("text: line.time;").expect("缺少时间戳");
    let t_body: String = wb[t..].chars().take(260).collect();
    assert!(
        t_body.contains("font-size: 12px"),
        "日志开头（时间戳）应为 12px：{t_body}"
    );
    // 正文 + 行尾结论标记（OKAY / ERROR 拼在正文最后，不能再放前面）
    let m = wb.find("text: line.text + (line.mark").expect("缺少正文与行尾结论标记");
    let m_body: String = wb[m..].chars().take(320).collect();
    assert!(
        m_body.contains("font-size: 12px"),
        "日志正文与结论标记应为 12px：{m_body}"
    );
}

// ── 10. 所有文件对话框都走原生（2026-12-14 追加）──────────────────────────

/// 全部文件/文件夹选择都走原生对话框，不再用 PowerShell + WinForms。
#[test]
fn all_file_dialogs_are_native() {
    let src = read("src/main.rs");
    // 只看代码行（注释会提到 WinForms 解释原因）
    let code: String = src
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !code.contains("System.Windows.Forms"),
        "仍有 WinForms 文件对话框（会预选上次文件且慢）"
    );
    assert!(
        !code.contains("OpenFileDialog"),
        "仍有 OpenFileDialog 调用"
    );
    // choose_file 这个旧入口应已无调用者（可保留函数签名供历史参考）
    let calls = code.matches("choose_file(").count();
    assert!(
        calls <= 1,
        "choose_file 只剩定义处（1 次），实际还有 {calls} 处调用"
    );
}

// ── 11. 擦除也有总任务进度（2026-12-14 追加）──────────────────────────────

#[test]
fn erase_emits_total_progress() {
    let cli = read("../kun-cli/src/main.rs");
    let start = cli
        .find("fn edl_erase_partitions")
        .expect("缺少 edl_erase_partitions");
    let body: String = cli[start..].chars().take(7000).collect();
    assert!(
        body.contains("emit_total_progress"),
        "擦除也要发 totalProgress（大进度条）"
    );
    assert!(
        body.contains("total_parts"),
        "擦除的总进度要有总分区数"
    );
}

// ── 12. 设置必须是主窗覆盖层（2026-12-15 追加）────────────────────────────

/// Slint 的 global 是「每个组件实例一份」。SettingsDialog 如果还是独立 Window，
/// 里面的 Theme / ActionBridge / BackendBridge 都是另一份实例：改主题、配色、
/// 字体只影响设置窗自己，主界面和日志完全不跟着变，`settings set` 也不会落盘。
#[test]
fn settings_is_overlay_inside_main_window() {
    let settings = read("ui/SettingsDialog.slint");
    assert!(
        settings.contains("export component SettingsDialog inherits Rectangle"),
        "设置必须是 Rectangle 覆盖层，不能再是独立 Window"
    );
    assert!(
        !settings.contains("export component SettingsDialog inherits Window"),
        "SettingsDialog 不能再继承 Window（global 会隔离）"
    );

    let main = read("ui/main.slint");
    assert!(
        main.contains("if root.settings-open : Rectangle"),
        "主窗必须有 settings-open 覆盖层"
    );
    assert!(
        main.contains("SettingsDialog {"),
        "覆盖层里要实例化 SettingsDialog"
    );
    assert!(
        main.contains("pick-custom-accent"),
        "主窗要把自定义取色器回调转发给 Rust"
    );

    let src = read("src/main.rs");
    assert!(
        !src.contains("SettingsDialog::new"),
        "Rust 不能再 new 一个独立 SettingsDialog 窗口"
    );
    assert!(
        src.contains("fn open_settings_overlay"),
        "打开设置应改为 set_settings_open(true)"
    );
}

/// 日志页（不是工作台右栏）的行首时间/正文也统一 12px，结论标记在正文行尾。
#[test]
fn logs_page_line_is_12px() {
    let logs = read("ui/pages/LogsPage.slint");
    for needle in ["text: line.time;", "text: line.text + (line.mark"] {
        let start = logs.find(needle).unwrap_or_else(|| panic!("缺少 {needle}"));
        let body: String = logs[start..].chars().take(340).collect();
        assert!(
            body.contains("font-size: 12px"),
            "{needle} 应为 12px：{body}"
        );
    }
}

/// 启动时不再回填上次固件目录 / 引导（2026-12-20 起「启动一律重置选择」）。
#[test]
fn startup_does_not_restore_package_dir() {
    let src = read("src/main.rs");
    let start = src.find("启动一律清空").expect("缺少启动重置选择注释");
    let body: String = src[start..].chars().take(1200).collect();
    assert!(
        body.contains("c.dir.clear()"),
        "启动时资料目录必须清空：{body}"
    );
    assert!(
        body.contains("remove_file(workbench_paths_file())"),
        "启动时必须删除持久化的 paths.json，不能再恢复上次选择：{body}"
    );
    assert!(
        !body.contains("app.set_dir(dir"),
        "启动时不能再把上次固件目录写回界面：{body}"
    );
}

/// 自定义主题色：取色器 + 持久化 + Theme 派生。
#[test]
fn custom_accent_color_is_wired() {
    let theme = read("ui/theme/theme.slint");
    assert!(theme.contains("accent-is-custom"), "Theme 要有自定义色开关");
    assert!(theme.contains("accent-custom-hex"), "要显示自定义色十六进制");

    let settings = read("ui/SettingsDialog.slint");
    assert!(
        settings.contains("pick-custom-accent"),
        "设置里要有「自定义…」入口"
    );

    let native = read("src/native_dialog.rs");
    assert!(native.contains("ChooseColorW"), "要调 Windows 原生取色器");

    let src = read("src/main.rs");
    assert!(
        src.contains("on_pick_custom_accent"),
        "Rust 要处理自定义取色回调"
    );
    assert!(
        src.contains("parse_hex_color"),
        "自定义色要支持 #RRGGBB 持久化"
    );
}

// ── 13. 2026-12-16 追加反馈 ────────────────────────────────────────────────

/// 「视窗」那格要显示真实 Windows 版本，而且必须走 RtlGetVersion（同步、微秒级），
/// 不能停在「检测中…」或调慢速外部命令。
#[test]
fn view_text_is_filled_fast_at_startup() {
    let src = read("src/main.rs");
    assert!(
        src.contains("set_view_text(kun_app::host_os::host_os_version_text()"),
        "启动时必须用 host_os_version_text() 填「视窗」读数"
    );
    let host = read("../kun-app/src/host_os.rs");
    assert!(
        host.contains("RtlGetVersion"),
        "Windows 版本必须走 ntdll RtlGetVersion，不能起子进程"
    );
}

/// 进度条填充必须固定从左边缘（x: 0）向右生长，不能有宽度过渡动画
/// （否则分区切换归零时会从右往左缩回去，看起来像倒着走）。
#[test]
fn progress_bar_grows_left_to_right() {
    let wb = read("ui/Workbench.slint");
    let start = wb.find("component ThinBar").expect("缺少 ThinBar");
    let body: String = wb[start..].chars().take(900).collect();
    assert!(body.contains("x: 0;"), "填充必须固定在左边缘：{body}");
    assert!(
        !body.contains("animate width"),
        "不能对宽度做过渡动画（归零时会从右往左缩）：{body}"
    );
}

/// 主题色要「改得多」：12 套以上预设（2026-12-23 起 2027 新岁特别版默认「新岁红 festive」）。
#[test]
fn theme_accent_tints_surfaces_and_offers_more_presets() {
    let theme = read("ui/theme/theme.slint");
    // 2026-12-23 用户要求：新年特别版主题色也改成新岁红（festive）；
    // 原有 13 套预设 + 新岁红共 14 套必须保留。
    assert!(
        theme.contains("in-out property <string> accent-choice: \"festive\""),
        "新年特别版默认主题色应为 festive（新岁红）"
    );
    // 读 Theme 属性的配色辅助函数不能标 pure，否则切换主题色不刷新绑定
    let base_fn = theme
        .find("function _accent-base()")
        .expect("缺少 _accent-base");
    assert!(
        !theme[..base_fn].trim_end().ends_with("pure"),
        "_accent-base 不能标 pure（会冻结主题色切换）"
    );
    assert!(
        theme.contains("out property <color> bg:"),
        "Theme 必须有页面底色 bg"
    );
    assert!(
        theme.contains("out property <color> surface:"),
        "Theme 必须有面板色 surface"
    );
    for key in ["festive", "sky", "cyan", "lime", "amber"] {
        assert!(
            theme.contains(&format!("accent-choice == \"{key}\"")),
            "Theme 缺少预设主题色 {key}"
        );
    }
    let swatches = read("ui/SettingsDialog.slint").matches("ColorSwatch {").count();
    assert!(
        swatches >= 12,
        "设置页至少要提供 12 个主题色圆点，实际 {swatches}"
    );
    let src = read("src/main.rs");
    for key in ["\"sky\"", "\"cyan\"", "\"lime\"", "\"amber\""] {
        assert!(src.contains(key), "Rust 侧预设白名单/恢复逻辑缺少 {key}");
    }
}

/// 勾选项必须自然宽度 + 统一间距（不能写死各项宽度导致空隙忽大忽小）。
#[test]
fn option_checkboxes_use_uniform_spacing() {
    let wb = read("ui/Workbench.slint");
    let start = wb.find("label: \"自动重启\"").expect("缺少选项行");
    let body: String = wb[start.saturating_sub(260)..start + 1200].to_string();
    assert!(
        body.contains("spacing: 14px"),
        "选项行应使用统一 spacing: 14px"
    );
    for line in body.lines().filter(|l| l.contains("CheckCell")) {
        assert!(
            !line.contains("width:"),
            "CheckCell 不应再写死 width（会令空隙不均匀）：{line}"
        );
    }
}

/// 2026-12-16：正式版也能收到 beta 更新 —— 更新检查/安装必须走统一的版本比较，
/// 不能写死当前版本或用 contains("1.0.0") 判断「已是最新」。
#[test]
fn stable_release_can_receive_beta_updates() {
    let src = read("src/main.rs");
    assert!(
        src.contains("kun_app::update::version_newer(&v, current)"),
        "检查更新必须用 version_newer 比较版本"
    );
    assert!(
        src.contains("let current = env!(\"CARGO_PKG_VERSION\");"),
        "当前版本必须取 Cargo 包版本（含 beta 标记），不能写死"
    );
    assert!(
        !src.contains("v.contains(\"1.0.0\")"),
        "不能再用 contains(\"1.0.0\") 判断已是最新（会误判 1.0.0-beta）"
    );
    assert!(
        !src.contains("service.run_and_apply(\"1.0.0\""),
        "更新应用不能把当前版本写死为 1.0.0"
    );
    let app = read("../kun-app/src/update.rs");
    assert!(
        app.contains("正式版收到 beta 更新") || app.contains("正式版能收到 beta 版本的更新"),
        "update.rs 需要写明正式版接收 beta 更新的规则"
    );
    let settings = read("ui/SettingsDialog.slint");
    assert!(settings.contains("正式版也会收到 Beta 更新"), "设置页应说明该策略");
}

/// 2026-12-20：「ADB / Fastboot 直连」窗口里中文全是乱码（用户截图：「ADB / Fastboot 鐩磋繛」
/// 「宸插姩鍏?adb 涓?fastboot 璺緞」）—— 临时 .cmd 是 UTF-8 写的，cmd.exe 默认按 GBK(936)
/// 读批处理。脚本必须先在 echo 中文之前 `chcp 65001 >nul` 切到 UTF-8 代码页。
#[test]
fn console_window_script_switches_to_utf8_codepage() {
    let src = read("src/main.rs");
    let start = src.find("fn open_console(").expect("缺少 open_console");
    let rest = &src[start..];
    let end = rest[5..].find("\nfn ").map(|i| i + 5).unwrap_or(rest.len());
    let body = &rest[..end];
    let chcp = body
        .find("chcp 65001 >nul")
        .expect("open_console 的临时 .cmd 缺少 chcp 65001 >nul —— 中文会按 GBK 解成乱码");
    let echo_zh = body
        .find("已加入 adb 与 fastboot 路径")
        .expect("缺少中文提示行（已加入 adb 与 fastboot 路径）");
    assert!(
        chcp < echo_zh,
        "chcp 65001 >nul 必须在 echo 中文之前执行（现在在中文提示之后）"
    );
    assert!(
        body.contains("String::from(\"@echo off\\r\\n\")"),
        "脚本第一行仍是 @echo off（不能加 UTF-8 BOM —— BOM 会被 cmd 当成第一条命令报错）"
    );
}
