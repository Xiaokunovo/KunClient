//! `kun-ui` — KunClient 1.0.0 beta 的 Slint 桌面壳（测试版本）。
//!
//! 启动流程：先显示登录窗口，**强制**向线上服务器发起真实签名登录；
//! 只有服务器返回成功才进入刷机工作台，签名/账号/会员信息均取自服务器响应。
//! 工作台按钮经 ActionBridge 派发真实的 cli / adb / fastboot / 服务器 API 命令；
//! 「Super 合并」「Payload 提取」「ROM 工具箱」「镜像与 ROM 工具」都是独立顶层小窗，全部落到真实
//! kunclient-cli 子命令（2027-01-01 起没有占位入口）。

// 双击 exe 时不弹出控制台/cmd 窗口（Slint 是 GUI 程序，不需要控制台）。
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

slint::include_modules!();

/// 当前使用条款版本：官网《用户协议》《隐私政策》《免责声明》有实质变更或弹窗摘要调整时 +1。
/// 与 settings.json 的 `legalAcceptedVersion` 比较；小于该版本时进入主窗即弹出条款同意弹窗。
const LEGAL_VERSION: i64 = 9;
/// 条款弹窗更新日期（与官网三份法务页「最后更新」保持一致）。
const LEGAL_UPDATED: &str = "2026-12-26";
/// 官网三份条款的公开地址（与官网 /terms /privacy /disclaimer 一致）。
const LEGAL_URL_TERMS: &str = "https://kunawa.cn/terms";
const LEGAL_URL_PRIVACY: &str = "https://kunawa.cn/privacy";
const LEGAL_URL_DISCLAIMER: &str = "https://kunawa.cn/disclaimer";

/// 在系统默认浏览器中打开网址（rundll32 url.dll,FileProtocolHandler，不弹黑框）。
fn open_url_in_browser(url: &str) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = url;
    }
}

/// 是否需要弹出条款同意弹窗：已同意的条款版本低于当前版本。
fn legal_needs_acceptance(accepted_version: i64) -> bool {
    accepted_version < LEGAL_VERSION
}

/// 条款弹窗链接 → 官网地址（未知 key 返回 None，不打开任何页面）。
fn legal_url_for(which: &str) -> Option<&'static str> {
    match which {
        "terms" => Some(LEGAL_URL_TERMS),
        "privacy" => Some(LEGAL_URL_PRIVACY),
        "disclaimer" => Some(LEGAL_URL_DISCLAIMER),
        _ => None,
    }
}

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use chrono::Local;
use slint::{ModelRc, VecModel};
use std::path::Path;

use kun_app::auth::{
    clear_remembered_credentials, clear_remembered_key, load_remembered_credentials,
    load_remembered_key, save_remembered_credentials, save_remembered_key, ApiClientTransport,
    AuthSession, LoginOutcome,
};
use kun_app::external_tools as tools;
use kun_app::net::{ApiClient, ApiResult};
use serde_json::{json, Value};

mod device_scan;
mod adb_storage_brand;
mod cloud_assets;
mod edl_bridge;
mod edl_job;
mod embedded_bundle;
mod mtk_readings;
mod native_dialog;
mod oneclick_root;
mod root_engine;
mod plain_text;
mod storage_tools_ui;
mod vip_discover;
mod cloud_loaders;

// 供 dispatch 层访问会话 token / UI（避免把参数透传到每个命令）
static AUTH_TOKEN: OnceLock<Arc<Mutex<Option<String>>>> = OnceLock::new();
static APP_WEAK: OnceLock<Mutex<slint::Weak<AppWindow>>> = OnceLock::new();
/// 上次使用的资料目录（settings.json 里的 last_loader_dir；空串 = 从未设置）。
fn last_workbench_dir() -> String {
    kun_app::config::settings::AppSettings::load().last_loader_dir
}

/// 取路径的文件名（无父目录）；空串安全返回空。
fn file_name_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// 取当前窗口的弱引用（供子模块用）。
pub(crate) fn app_weak() -> Option<slint::Weak<AppWindow>> {
    APP_WEAK.get().and_then(|g| g.lock().ok()).map(|g| g.clone())
}
static TASK_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// EDL 维护动作的共享状态（同一时刻只允许一个串口任务）。
static EDL_STATE: OnceLock<edl_job::EdlState> = OnceLock::new();
/// 界面上的「资料目录 / 模式 / LUN」等运营参数，由 UI 侧回写，供菜单动作使用。
static WORKBENCH_CTX: OnceLock<Mutex<WorkbenchCtx>> = OnceLock::new();
/// 小米线刷（FB）：解析脚本时识别到的切槽命令（set_active a/b），刷写成功后执行。
static XIAOMI_SCRIPT_SLOT: OnceLock<Mutex<Option<String>>> = OnceLock::new();
/// 分区表：从设备读回或从 XML 解析出来的行（勾选状态由 UI 改、容量由这里算）。
static PARTITIONS: OnceLock<Mutex<Vec<PartitionEntry>>> = OnceLock::new();
/// 用户在 UI 里展开的 LUN 分组（0 = LUN0）。分组折叠状态跨刷新保留。
static EXPANDED_LUNS: OnceLock<Mutex<Vec<i32>>> = OnceLock::new();
/// MTK 三个文件：(preloader, auth, da)。UI 只做展示，真实路径以这里为准。
static MTK_FILES: OnceLock<Mutex<(String, String, String)>> = OnceLock::new();
/// MTK scatter 行 → (物理地址, 区域)（按分区名小写索引；只在 scatter 铺表时填充）。
static MTK_MAP: OnceLock<Mutex<HashMap<String, (u64, String)>>> = OnceLock::new();
/// 分区动态状态（刷写/读回/擦除时逐行回填；空 = 按镜像/保护推导），色调 0 绿 / 1 琥珀 / 2 红。
static ROW_STATUS: OnceLock<Mutex<HashMap<String, (String, i32)>>> = OnceLock::new();
/// MTK 后台任务互斥与取消标志（串口同一时刻只能有一个使用者）。
static MTK_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static MTK_CANCEL: OnceLock<std::sync::atomic::AtomicBool> = OnceLock::new();
/// MTK 端口锁定：锁住的端口选择器（COMx / USB: 选择器）。
///
/// 端口锁定口径：MTK 的端口就是一个普通串口（和 EDL 的 9008 串口同一套枚举/下拉），
/// 但天玑 1200 及以下的机型在 BROM → Preloader → DA 之间会「跳端口」（Windows 重新
/// 绑定 usbser，COM 口号从 COM5 变成 COM7）。这里记住锁定的口，设备一跳口就按
/// `kun_mtk::device::relock_mtk_port` 跟到同一台 MTK 设备的新口上，而不是继续用旧口号。
static MTK_LOCKED_PORT: OnceLock<Mutex<String>> = OnceLock::new();
/// 最近一次由程序写进下拉框的 MTK 端口值：用来分辨「用户手动选了别的口」和「程序刚跟口写的值」。
static MTK_UI_LAST_PORT: OnceLock<Mutex<String>> = OnceLock::new();
/// 投屏小窗的弱引用：scrcpy 退出监听线程要通过它把「投屏已结束」写回界面。
static MIRROR_DIALOG_WEAK: OnceLock<Mutex<Option<slint::Weak<MirrorDialog>>>> = OnceLock::new();
/// 每次启动 / 停止 scrcpy 递增：旧进程的退出监听发现代数变了就不再回写界面。
static SCRCPY_RUN_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// 投屏组件（scrcpy）首次按需下载中标志：避免重复点击触发多个并发下载。
static SCRCPY_DOWNLOADING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 当前载入的 rawprogram XML（读回 GPT 后按 label 重新绑定镜像，对齐 C++ `m_selectedXmlPaths`）。
static SELECTED_XML: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

/// 云端引导库索引（服务端 /api/v2/loaders/firehose/index 拉回 / 本机缓存恢复）。
static CLOUD_LOADERS: OnceLock<Mutex<Vec<cloud_loaders::CloudLoader>>> = OnceLock::new();

/// 测试进程里 PARTITIONS / EXPANDED_LUNS 是全局 OnceLock，cargo test 默认并行；
/// 两个铺表用例同时清空/写入会互相踩（出现 len=6 或 PoisonError）。
/// 用这把锁把「铺表类」用例串行化。
#[cfg(test)]
static TEST_STORE_LOCK: Mutex<()> = Mutex::new(());

/// 分区表一行（与 Slint `PartitionRow` 对应；`status`/`size` 是派生显示值）。
#[derive(Clone, Debug)]
struct PartitionEntry {
    name: String,
    image: String,
    size_bytes: u64,
    checked: bool,
    /// 保护分区（保护开启时不允许擦/写）
    guarded: bool,
    /// 有 GPT 明细（XML 载入的行没有）
    has_gpt: bool,
    /// 来自哪个 LUN（表格按 LUN 分组）
    lun: u32,
}

/// UI 侧维护的运营参数快照（菜单动作在 Rust 线程里要用的那几项）。
#[derive(Clone)]
struct WorkbenchCtx {
    dir: String,
    mode: String,
    storage: String,
    port: String,
    lun: u32,
    protect: bool,
    keep_data: bool,
    auto_reboot: bool,
    /// 小米线刷（FB）：刷完后回锁 Bootloader（fastboot flashing lock）
    relock: bool,
    /// 小米线刷（FB）：解析脚本时清除检测 / 校验代码（默认开启）
    strip_checks: bool,
    /// EDL · A/B 分区通刷（`--ab-flash`）
    ab_flash: bool,
    programmer: String,
}

impl Default for WorkbenchCtx {
    fn default() -> Self {
        Self {
            dir: String::new(),
            mode: String::new(),
            storage: String::new(),
            port: String::new(),
            lun: 0,
            protect: false,
            keep_data: false,
            auto_reboot: false,
            relock: false,
            strip_checks: true,
            ab_flash: false,
            programmer: String::new(),
        }
    }
}

fn ctx() -> WorkbenchCtx {
    WORKBENCH_CTX
        .get()
        .and_then(|m| m.lock().ok())
        .map(|g| g.clone())
        .unwrap_or_default()
}

/// 统一 HTTP 调用：复用握手会话（必要时才新握手）+ 可选 Bearer，返回 (业务成功, 响应 JSON)。
///
/// 2026-12-19 提速：旧实现**每次**都新建 ApiClient 并重新握手（海外链路 DNS+TLS+握手
/// POST 实测 1.4–4.5 s）。订阅刷新一次连发 3 个请求就串行付 3 次、更新检查再付 1 次。
/// 现在复用全局缓存的握手会话（服务端 TTL 24 h，进程内一次握手全流程通用）；
/// 只有服务端回 `SIG_*`（会话过期 / 服务重启）才丢弃缓存重新握手并重试一次。
fn api_request(method: &str, path: &str, body: Option<&Value>) -> (bool, Value) {
    let base = kun_app::config::client_config::server_url();
    let auth = AUTH_TOKEN.get().and_then(|g| g.lock().ok()).and_then(|g| g.clone());
    let body_bytes = serde_json::to_vec(body.unwrap_or(&json!({}))).unwrap_or_default();
    let mut retried = false;
    loop {
        let mut api = ApiClient::new(&base);
        if api.ensure_session().is_err() {
            return (false, json!({ "message": "无法连接服务器，请检查网络" }));
        }
        if let Some(a) = auth.as_ref() {
            api.set_auth_token(a);
        }
        let res = if method == "GET" { api.get(path) } else { api.post_json(path, &body_bytes) };
        let doc = res.body_json().unwrap_or(Value::Null);
        let success = res.ok && doc.get("success").and_then(Value::as_bool).unwrap_or(false);
        if !success && (res.error_code.starts_with("SIG_") || res.error_code == "ENC_SESSION") && !retried {
            // 会话失效（服务端重启 / 过期）：丢掉旧会话，重新握手后再试一次。
            retried = true;
            api.invalidate_cached_session();
            continue;
        }
        return (success, doc);
    }
}

fn api_summary(doc: &Value) -> String {
    doc.get("message").and_then(Value::as_str).map(str::to_string)
        .unwrap_or_else(|| doc.get("data").map(|d| d.to_string()).unwrap_or_else(|| doc.to_string()))
}

/// 哪些命令属于「设备与刷机功能」——订阅到期后要锁的就是这些。
///
/// 非设备功能（登录、浏览、日志、反馈、更新、设置、资源下载）一律放行：
/// 到期用户仍然要能升级、看日志、找客服续费。
fn requires_subscription(command: &str) -> bool {
    let raw = command.trim();
    if raw.is_empty() {
        return false;
    }
    if let Some(action) = raw.strip_prefix("m:") {
        // 菜单动作里只有这几个不碰设备：
        //   stop          停止当前任务
        //   confirm-pending 危险项二次确认（只是弹确认条）
        //   open-settings 打开设置覆盖层
        //   unmapped      菜单项没配命令时的兜底提示
        //   verify-firmware 本地文件 SHA-256 校验（2027-01-01 从安卓工具箱卡片移到辅助功能菜单，不碰设备）
        return !matches!(action, "stop" | "confirm-pending" | "open-settings" | "unmapped" | "reset-selection" | "call-owner" | "verify-firmware");
    }
    let head = raw.split_whitespace().next().unwrap_or("");
    matches!(head, "edl" | "mtk" | "adb" | "fastboot" | "ocdt" | "scrcpy")
}

/// 订阅闸门：需要订阅的命令被拦时返回可读原因（不需要/已放行返回 None）。
fn subscription_block(command: &str) -> Option<String> {
    if !requires_subscription(command) {
        return None;
    }
    let module = command.trim().split_whitespace().next().unwrap_or("设备功能");
    if kun_app::billing_service::MembershipService::ensure_allowed(module, command) {
        return None;
    }
    Some(
        kun_app::billing_service::take_blocked_notice()
            .map(|n| n.reason)
            .unwrap_or_else(|| kun_app::billing_service::NO_SUBSCRIPTION_MESSAGE.to_string()),
    )
}

/// 被拦时弹通用提示窗（原订阅页面已删除；未订阅只弹提示文案）。
fn show_notice_dialog(ui: &AppWindow, reason: &str) {
    let b = ui.global::<BackendBridge>();
    b.set_notice_text(reason.into());
    b.set_notice_open(true);
    ui.global::<ActionBridge>().set_status(reason.into());
}

/// 把服务端下发的 entitlement 写进闸门 + 本地缓存（订阅页面已删除，不再维护界面字段）。
fn apply_subscription_entitlement(_a: &AppWindow, value: &Value) {
    if !value.is_object() {
        return;
    }
    kun_app::billing_service::sync_gate_from_entitlement(value, true);
    kun_app::billing_service::persist_entitlement_cache(value);
}

/// 后台刷新当前用户权益（GET /api/v2/subscription/me；网络在子线程，UI 只收结果）。
fn refresh_subscription_async(weak: slint::Weak<AppWindow>) {
    let weak_for_log = weak.clone();
    std::thread::spawn(move || {
        let (ok, doc) = api_request("GET", "/api/v2/subscription/me", None);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(a) = weak.upgrade() else { return };
            if !ok {
                let why = api_summary(&doc);
                if let Some(store) = LOG_STORE.get() {
                    push_log(
                        &weak_for_log,
                        store,
                        &format!("订阅状态刷新失败：{}", if why.is_empty() { "网络未响应" } else { why.as_str() }),
                        3,
                    );
                }
                return;
            }
            let data = doc.get("data").cloned().unwrap_or(Value::Null);
            let ent = data.get("entitlement").cloned().unwrap_or(data);
            apply_subscription_entitlement(&a, &ent);
        });
    });
}

fn fmt_local_date(ms: i64) -> String {
    use chrono::TimeZone;
    if ms <= 0 {
        return "—".to_string();
    }
    match chrono::Local.timestamp_millis_opt(ms).single() {
        Some(dt) => dt.format("%Y-%m-%d").to_string(),
        None => "—".to_string(),
    }
}

/// 派发一条界面命令；所有走同步派发的功能都在这里统一写入刷机记录。
fn dispatch_action(command: &str) -> (String, String) {
    let (status, output) = dispatch_action_inner(command);
    record_ui_command(command, &status);
    (status, output)
}

fn dispatch_action_inner(command: &str) -> (String, String) {
    let raw = command.trim();
    // 占位命令必须明确标注"未执行"，不能让用户误以为刷机成功。
    if let Some(rest) = raw.strip_prefix("placeholder:") {
        return (
            "测试版占位，未执行".to_string(),
            format!("{}：测试版占位，未连接真机，不会执行任何操作", rest),
        );
    }
    // `cmd1 && cmd2`：只在引号外识别 &&；单个 & 不拆分（URL 查询串 / JSON 值会用到）。
    let parts = edl_bridge::split_chain(raw);
    if parts.len() > 1 {
        let mut status = Vec::new();
        let mut output = Vec::new();
        let mut failed = false;
        for part in parts {
            let (s, o) = dispatch_single(&part);
            if s.contains("失败") || s.contains("占位") {
                failed = true;
            }
            status.push(format!("{} → {}", part, s));
            output.push(format!("$ {}\n{}", part, o));
        }
        return (
            if failed { "命令链存在失败项".to_string() } else { "命令链执行完成".to_string() },
            status.join("\n") + "\n" + &output.join("\n"),
        );
    }
    dispatch_single(raw)
}

fn dispatch_single(command: &str) -> (String, String) {
    let raw = command.trim();
    // 菜单/面板动作（`m:` 前缀）：同步返回的走这里；需要串口或长时间运行的
    // 由调用方在后台线程里跑（见 handle_menu_action）。
    if let Some(action) = raw.strip_prefix("m:") {
        return handle_menu_action(action);
    }
    // EDL 真机刷写：经 kunclient-cli 调用真实 Sahara/Firehose 协议栈
    if raw == "edl" || raw.starts_with("edl ") {
        let r = edl_bridge::run_ui_command(raw);
        return (r.status, r.output);
    }
    let paths = tools::ToolsPaths::detect();
    let tokens = edl_bridge::tokenize(raw);
    // ── 云端功能（真实网络） ────────────────────────────────────
    if raw == "update apply" || raw.starts_with("update apply ") {
        let (status, output, _) = cloud_update_apply(&|_, _| {});
        return (status, output);
    }
    if raw == "api firmware" {
        return firmware_catalog_text();
    }
    if raw == "logs upload" {
        return upload_session_logs();
    }
    // 刷机记录（本地 flash-history.jsonl）：转发给内嵌 CLI 的 history 子命令。
    if raw == "history" || raw.starts_with("history ") {
        let mut args: Vec<String> = tokens[1..].to_vec();
        // UI 侧已做二次确认（clear-history-armed）；CLI 仍要求显式 --yes。
        if args.first().map(String::as_str) == Some("clear") && !args.iter().any(|a| a == "--yes") {
            args.push("--yes".into());
        }
        return match edl_bridge::run_cli_command(&args) {
            Ok((status, output)) => (status, output),
            Err(e) => ("刷机记录命令失败".into(), e),
        };
    }
    if raw == "resource download" || raw.starts_with("resource download ") {
        let kind = raw.strip_prefix("resource download ").unwrap_or("").trim();
        return cloud_download_resource(kind);
    }
    if raw == "env report" {
        return environment_report();
    }
    // ── 服务器 API ──────────────────────────────────────────────
    if raw.starts_with("api ") {
        let sub = tokens.get(1).map(String::as_str).unwrap_or("");
        let (path, method, body): (String, &str, Option<Value>) = match sub {
            "site-info" => ("/api/v2/site/info".into(), "GET", None),
            "update-check" => ("/api/v2/app/version".into(), "GET", None),
            "plans" => ("/api/v2/subscription/plans".into(), "GET", None),
            "orders" => ("/api/v2/subscription/orders?limit=20".into(), "GET", None),
            "drivers" => ("/api/v2/packages/drivers".into(), "GET", None),
            "entitlement" => ("/api/v2/subscription/me".into(), "GET", None),
            "get" => (tokens.get(2).cloned().unwrap_or_default(), "GET", None),
            "send-code" => (
                "/api/v2/auth/send-code".into(),
                "POST",
                Some(json!({ "email": tokens.get(2).cloned().unwrap_or_default(), "type": "login", "app": "KunClient" })),
            ),
            "code-login" => (
                "/api/v2/auth/code-login".into(),
                "POST",
                Some(json!({ "email": tokens.get(2).cloned().unwrap_or_default(), "code": tokens.get(3).cloned().unwrap_or_default(), "app": "KunClient" })),
            ),
            "redeem" => (
                "/api/v2/subscription/redeem".into(),
                "POST",
                Some(json!({ "code": tokens.get(2).cloned().unwrap_or_default() })),
            ),
            "trial" => ("/api/v2/subscription/trial".into(), "POST", Some(json!({}))),
            "order" => (
                "/api/v2/subscription/orders".into(),
                "POST",
                Some(json!({ "planCode": tokens.get(2).cloned().unwrap_or_default() })),
            ),
            "feedback" => (
                "/api/v2/feedback".into(),
                "POST",
                Some(json!({
                    "category": tokens.get(2).cloned().unwrap_or_else(|| "bug".into()),
                    "title": tokens.get(3).cloned().unwrap_or_default(),
                    "content": tokens.get(4).cloned().unwrap_or_default(),
                })),
            ),
            "post" => {
                let json_text = tokens.get(3).map(String::as_str).unwrap_or("{}");
                let parsed = serde_json::from_str(json_text).ok();
                if parsed.is_none() {
                    return ("API 参数错误".into(), format!("JSON 解析失败：{}", json_text));
                }
                (
                    tokens.get(2).cloned().unwrap_or_default(),
                    "POST",
                    parsed,
                )
            },
            _ => return ("API 参数错误".into(), "用法：api get <path> | post <path> <json> | site-info | update-check | firmware | send-code <email> | code-login <email> <code> | redeem <code> | trial | order <planCode> | plans | orders | drivers | entitlement | feedback <category> <title> <content>".into()),
        };
        if path.is_empty() {
            return ("API 参数错误".into(), "缺少路径或参数".into());
        }
        let (ok, doc) = api_request(method, &path, body.as_ref());
        if !ok {
            return (format!("API 失败：{}", api_summary(&doc)), serde_json::to_string_pretty(&doc).unwrap_or_default());
        }
        // 登录成功：保存 token 并回填工作台
        if sub == "code-login" || path == "/api/v2/auth/code-login" {
            if let Some(t) = doc.get("data").and_then(|d| d.get("token")).and_then(Value::as_str) {
                if let Some(g) = AUTH_TOKEN.get() { if let Ok(mut lock) = g.lock() { *lock = Some(format!("Bearer {}", t)); } }
                if let Some(w) = APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade()) {
                    let w_weak = w.as_weak();
                    let username = str_of(doc.get("data").unwrap_or(&Value::Null), "username");
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(a) = w_weak.upgrade() {
                            let b = a.global::<BackendBridge>();
                            b.set_username_text(username.into());
                            b.set_vip_text("会员".into());
                            center_window_before_show(&a, None, (920.0, 590.0), WindowFrame::Resizable);
                            let _ = a.show();
                        }
                    });
                }
            }
        }
        if sub == "update-check" {
            let d = doc.get("data").unwrap_or(&Value::Null);
            let v = str_of(d, "version");
            let current = env!("CARGO_PKG_VERSION");
            // 2026-12-16：统一走 kun_app::update 的版本比较，不再用 contains("1.0.0")
            // 判断「已是最新」—— 那样会把 1.0.0-beta 误判成最新，正式版也收不到 beta 更新。
            let status = if v.is_empty() {
                "未获取到版本信息".to_string()
            } else if kun_app::update::version_newer(&v, current) {
                format!("发现新版本 {}（当前 {}）", v, current)
            } else {
                format!("已是最新版本 {}", v)
            };
            return (status, serde_json::to_string_pretty(d).unwrap_or_default());
        }
        return ("API 调用成功".into(), serde_json::to_string_pretty(&doc).unwrap_or_default());
    }

    // ── 通用 CLI（mtk / storage / tools / --version）──────────────
    if raw.starts_with("cli ") {
        let args: Vec<String> = tokens[1..].to_vec();
        match edl_bridge::run_cli_command(&args) {
            Ok(r) => return (r.0, r.1),
            Err(e) => return ("CLI 调用失败".into(), e),
        }
    }

    // ── 系统操作 ────────────────────────────────────────────────
    if raw.starts_with("sys ") {
        let sub = tokens.get(1).map(String::as_str).unwrap_or("");
        let target = tokens.get(2).cloned().unwrap_or_default();
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            // 🔴 devmgmt 特判必须在程序分派表**之前**：
            //    它走 mmc.exe devmgmt.msc，不是常规 program+args 形态；
            //    落进分派表会报「系统命令错误」（真机踩过，见 sys_contract.rs）。
            if sub == "devmgmt" {
                return open_device_manager();
            }
            // 原生「选择文件 / 选择文件夹」：页面在 ActionBridge.run 之后立刻同步读
            // status/output，所以这里保持同步返回（与 choose-loader 同一口径）。
            if sub == "pick-file" {
                let rest = raw.strip_prefix("sys pick-file").unwrap_or("").trim();
                let (title, filter) = split_pick_file_command(rest);
                return match choose_system_path("file", &title, &filter, false)
                    .and_then(|v| v.into_iter().next())
                {
                    Some(path) => ("已选择".into(), path),
                    None => ("已取消".into(), String::new()),
                };
            }
            if sub == "pick-dir" {
                let title = raw.strip_prefix("sys pick-dir").unwrap_or("").trim();
                let title = if title.is_empty() { "选择文件夹" } else { title };
                return match choose_system_path("dir", title, "", false)
                    .and_then(|v| v.into_iter().next())
                {
                    Some(path) => ("已选择".into(), path),
                    None => ("已取消".into(), String::new()),
                };
            }
            let (program, args): (&str, Vec<&str>) = if sub == "open-url" {
                ("rundll32.exe", vec!["url.dll,FileProtocolHandler", target.as_str()])
            } else if sub == "open-dir" {
                ("explorer.exe", vec![target.as_str()])
            } else if sub == "hash" {
                return match std::process::Command::new("certutil").arg("-hashfile").arg(&target).arg("SHA256").output() {
                    Ok(o) => {
                        let text = String::from_utf8_lossy(&o.stdout).into_owned();
                        ("文件校验完成".into(), text)
                    }
                    Err(e) => ("校验失败".into(), e.to_string()),
                };
            } else if sub == "untgz" {
                let dir = tokens.get(3).cloned().unwrap_or_default();
                return match std::process::Command::new("tar").args(["-xzf", &target, "-C", &dir]).output() {
                    Ok(o) if o.status.success() => ("解压完成".into(), format!("已解压到 {}", dir)),
                    Ok(o) => ("解压失败".into(), String::from_utf8_lossy(&o.stderr).into_owned()),
                    Err(e) => ("解压失败".into(), e.to_string()),
                };
            } else if sub == "choose-loader" {
                // 走原生对话框（不用 WinForms）：不预选上次文件、秒开；支持一次多选。
                let Some(chosen) = choose_system_path(
                    "file",
                    "选择引导文件（可多选）",
                    "引导程序 (*.elf;*.melf;*.mbn;*.bin)|*.elf;*.melf;*.mbn;*.bin|9008 多镜像引导清单 (*.xml)|*.xml|所有文件 (*.*)|*.*",
                    true,
                ) else {
                    return ("已取消".into(), "未选择引导文件".into());
                };
                let Some(path) = vip_discover::pick_programmer_from_selection(&chosen) else {
                    return ("已取消".into(), "未选择引导文件".into());
                };
                // 2026-12-17：VIP 改为选择引导时自动识别。
                // 只有 OPPO / 一加（realme）包才启用；普通引导清空上次残留状态。
                let is_xml = kun_app::sahara_programmer::is_programmer_xml(std::path::Path::new(&path));
                let vip = vip_discover::detect_for_programmer(&path);
                let effective_path = if is_xml {
                    path.clone()
                } else {
                    vip.as_ref().map(|p| p.programmer.clone()).unwrap_or_else(|| path.clone())
                };
                let mut vip_info = String::new();
                let (vip_digest, vip_sign, vip_ok) = match &vip {
                    Some(pkg) => (pkg.digest.clone(), pkg.sign.clone(), true),
                    None => (String::new(), String::new(), false),
                };
                if let Some(pkg) = &vip {
                    vip_info = format!("\n已自动识别 OPPO/一加 VIP 包：Digest={} Sign={}", pkg.digest, pkg.sign);
                }
                if let Some(w) = APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade()) {
                    let weak = w.as_weak();
                    let p = effective_path.clone();
                    let dig = vip_digest;
                    let sig = vip_sign;
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(a) = weak.upgrade() {
                            let g = a.global::<BackendBridge>();
                            g.set_vip_digest(dig.into());
                            g.set_vip_sign(sig.into());
                            g.set_vip_detected(vip_ok);
                            g.set_programmer_path(p.into());
                            enter_manual_loader_mode(&a);
                        }
                    });
                }
                let xml_info = if is_xml {
                    match kun_app::sahara_programmer::load(std::path::Path::new(&effective_path)) {
                        Ok(m) => format!("\n多镜像引导清单：{} 个镜像", m.images.len()),
                        Err(err) => format!("\n引导清单校验失败：{}", err.message),
                    }
                } else {
                    String::new()
                };
                return ("已选择引导".into(), format!("Programmer：{}{}{}", effective_path, vip_info, xml_info));
            } else {
                return ("系统命令错误".into(), "用法：sys open-url <url> | open-dir <path> | hash <file> | untgz <file> <dir> | pick-file <标题> [过滤器] | pick-dir <标题> | choose-loader | devmgmt".into());
            };
            return match std::process::Command::new(program).args(args).creation_flags(CREATE_NO_WINDOW).spawn() {
                Ok(_) => ("已打开".into(), target),
                Err(e) => ("打开失败".into(), e.to_string()),
            };
        }
        #[cfg(not(windows))]
        {
            let _ = (sub, target);
            return ("系统命令不可用".into(), "仅 Windows 支持".into());
        }
    }

    // ── 设置持久化（settings set <key> <value>）─────────────────
    //
    // 主题 / 字体 / 配色在弹窗里点一下就要**立即生效 + 落盘**：
    // 生效由 Slint 侧直接改 Theme global；这里负责写 settings.json，
    // 下次启动时 main() 读回来恢复。
    if raw == "settings set" || raw.starts_with("settings set ") {
        let key = tokens.get(2).map(String::as_str).unwrap_or("");
        let value = tokens.get(3).map(|s| s.as_str()).unwrap_or("");
        return apply_ui_setting(key, value);
    }

    // ── 设备信息聚合 ────────────────────────────────────────────
    if raw == "adb info-all" {
        let devices = tools::adb_devices(&paths).unwrap_or_default();
        let Some(d) = devices.first() else {
            return ("未发现 ADB 设备".into(), "请连接设备并开启 USB 调试".into());
        };
        let keys = [
            ("品牌", "ro.product.brand"), ("型号", "ro.product.model"), ("代号", "ro.product.name"),
            ("芯片", "ro.hardware.chipname"), ("Android", "ro.build.version.release"),
            ("版本", "ro.build.display.id"), ("序列号", "ro.serialno"),
        ];
        let mut out = String::new();
        for (label, key) in keys {
            let value = tools::adb_getprop(&paths, &d.serial, key).unwrap_or_else(|_| "未知".into());
            out.push_str(&format!("{}：{}\n", label, value.trim()));
        }
        out.push_str(&format!("Root：{}\n", if tools::adb_is_root(&paths, &d.serial) { "是" } else { "否" }));
        match tools::adb_shell(&paths, &d.serial, "df -h /data") {
            Ok(v) => out.push_str(&format!("存储：\n{}", v.combined())),
            Err(e) => out.push_str(&format!("存储读取失败：{}", e)),
        }
        return (format!("已读取 {} 项设备信息", keys.len() + 2), out);
    }
    if raw == "tools check" {
        let mut out = String::new();
        // 🔴 2026-12-20「环境检测直接卡死（未响应）」根因：
        //    以前对 fastboot 传的是 `version` 子命令 —— fastboot 不认识它，会把它当刷机命令
        //    然后挂在「等待设备」上永不退出（本机实测 15s+ 仍不退出）；这里又是在 UI 线程
        //    同步 `.output()` 等它 → 整个界面永久「未响应」。正确写法是 `--version`（实测
        //    0.2s 退出），并统一套 5s 超时兜底，任何工具异常都不会再冻住界面。
        for (name, exe) in [("adb", &paths.adb), ("fastboot", &paths.fastboot)] {
            match tools::run_timeout(exe, &["--version"], std::time::Duration::from_secs(5)) {
                Ok(v) => out.push_str(&format!("{}：{}\n", name, v.stdout.lines().next().unwrap_or("已就位"))),
                Err(_) => out.push_str(&format!("{}：未下载（登录后自动准备 ADB / Fastboot 工具）\n", name)),
            }
        }
        out.push_str(&format!("scrcpy：{}\n", if paths.scrcpy.is_some() { "已就位" } else { "未下载（首次打开「手机投屏」时自动下载，约 5 MB）" }));
        return ("工具检测完成".into(), out);
    }
    if raw == "adb devices" {
        return match tools::adb_devices(&paths) {
            Ok(devices) => (
                format!("发现 {} 台设备", devices.len()),
                devices.iter().map(|d| format!("{}  {}  {}", d.serial, d.model, if tools::adb_is_root(&paths, &d.serial) { "root" } else { "user" })).collect::<Vec<_>>().join("\n"),
            ),
            Err(e) => ("adb 查询失败".to_string(), e),
        };
    }
    // 无线调试：adb connect IP:端口。退出码不可靠（失败也常是 0），以输出文字判定成功失败。
    if raw.starts_with("adb connect ") {
        let addr = raw["adb connect ".len()..].trim();
        if addr.is_empty() {
            return (
                "无线连接失败".to_string(),
                "请填手机「无线调试」页面显示的 IP:端口，例如 192.168.1.5:5555".to_string(),
            );
        }
        return match tools::run_timeout(&paths.adb, &["connect", addr], std::time::Duration::from_secs(10)) {
            Ok(out) => {
                let text = out.combined();
                if tools::parse_adb_connect_output(&text) {
                    ("无线连接成功".to_string(), format!("已连接 {addr}，设备已加入设备列表"))
                } else {
                    let detail = text.trim();
                    (
                        "无线连接失败".to_string(),
                        format!(
                            "连不上 {addr}：{}\n请确认手机和电脑在同一 Wi-Fi、已开启「无线调试」并填对端口",
                            if detail.is_empty() { "adb 没有输出" } else { detail }
                        ),
                    )
                }
            }
            Err(e) => ("无线连接失败".to_string(), e),
        };
    }
    if raw.starts_with("adb ") {
        let parts = edl_bridge::tokenize(raw);
        let args: Vec<&str> = parts.iter().skip(1).map(String::as_str).collect();
        return match tools::run(&paths.adb, &args) {
            Ok(out) => (format!("adb 退出码 {:?}", out.status), out.combined()),
            Err(e) => ("adb 失败".to_string(), e),
        };
    }
    if raw == "fastboot devices" {
        return match tools::fastboot_devices(&paths) {
            Ok(devices) => (
                format!("发现 {} 台 fastboot 设备", devices.len()),
                if devices.is_empty() { "（无设备）".to_string() } else { devices.join("\n") },
            ),
            Err(e) => ("fastboot 查询失败".to_string(), e),
        };
    }
    if raw.starts_with("fastboot ") {
        let parts = edl_bridge::tokenize(raw);
        let args: Vec<&str> = parts.iter().skip(1).map(String::as_str).collect();
        return match tools::run(&paths.fastboot, &args) {
            Ok(out) => (format!("fastboot 退出码 {:?}", out.status), out.combined()),
            Err(e) => ("fastboot 失败".to_string(), e),
        };
    }
    // 截图：adb 截屏并拉回电脑「图片\KunClient」，状态输出保存路径（不是只留在手机 /sdcard）。
    if raw == "mirror-shot" || raw.starts_with("mirror-shot ") {
        let serial = raw.strip_prefix("mirror-shot").unwrap_or("").trim().to_string();
        let serial = if serial.is_empty() {
            tools::adb_devices(&paths).ok().and_then(|d| d.first().map(|x| x.serial.clone()))
        } else {
            Some(serial)
        };
        let Some(serial) = serial else {
            return (
                "截图失败".to_string(),
                "未发现 ADB 设备：请先连接手机并开启 USB 调试".to_string(),
            );
        };
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
        return match tools::mirror_screenshot(&paths, &serial, &stamp) {
            Ok(path) => ("截图已保存".to_string(), path.display().to_string()),
            Err(e) => ("截图失败".to_string(), e),
        };
    }
    if raw == "scrcpy-stop" {
        // 代数 +1：让在跑的旧进程退出监听作废（避免「停止」后又被「投屏已结束」覆盖状态）。
        SCRCPY_RUN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        return match tools::scrcpy_stop() {
            Ok(msg) => ("投屏已停止".to_string(), msg),
            Err(e) => ("停止投屏失败".to_string(), e),
        };
    }
    if raw == "scrcpy" || raw.starts_with("scrcpy ") {
        let parts = edl_bridge::tokenize(raw);
        let serial_pos = parts.iter().position(|p| p == "-s");
        let serial = if let Some(pos) = serial_pos {
            parts.get(pos + 1).map(|s| (*s).to_string())
        } else {
            tools::adb_devices(&paths).ok().and_then(|d| d.first().map(|x| x.serial.clone()))
        };
        let mut extra = Vec::new();
        for (idx, part) in parts.iter().enumerate().skip(1) {
            if Some(idx) == serial_pos || serial_pos.map_or(false, |sp| idx == sp + 1) {
                continue;
            }
            extra.push((*part).to_string());
        }
        // 没指定 -s 又没扫到可用设备：别把英文的「Could not find any ADB device」直接甩给用户，
        // 按 adb 看到的原始状态（没识别到 / 未授权 / offline）说清楚下一步该做什么。
        if serial_pos.is_none() && serial.is_none() {
            let states = tools::adb_device_states(&paths);
            if states.is_empty() {
                return (
                    "投屏启动失败".to_string(),
                    "未发现 ADB 设备：请确认手机已开机、已打开「USB 调试」，并用数据线连到电脑；首次连接要在手机上点「允许 USB 调试」".to_string(),
                );
            }
            let desc = states.iter().map(|(s, st)| format!("{}（{}）", s, st)).collect::<Vec<_>>().join("、");
            let hint = if states.iter().any(|(_, st)| st == "unauthorized") {
                "手机已被识别但未授权：请解锁手机，在「允许 USB 调试吗？」弹窗里点「允许」后重试"
            } else {
                "设备状态不是 device：请重新插拔 USB 线，或在手机上重新开关一次「USB 调试」"
            };
            return ("投屏启动失败".to_string(), format!("未发现可用的 ADB 设备：{}\n{}", desc, hint));
        }
        if paths.scrcpy.is_none() {
            return (
                "投屏启动失败".to_string(),
                "投屏组件尚未下载：请先打开「手机投屏」窗口，首次打开会自动下载 scrcpy（约 5 MB）并安装".to_string(),
            );
        }
        return match tools::scrcpy_start(&paths, serial.as_deref(), &extra) {
            Ok(child) => {
                // 挂进「父死子亡」作业对象：工具被强杀/崩溃时 scrcpy 也会一起结束。
                edl_bridge::adopt_child_into_job(&child);
                let pid = child.id();
                // 监听 scrcpy 退出：用户直接关掉投屏窗口时，小窗自动恢复成「开始投屏」。
                let run_gen = SCRCPY_RUN_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                spawn_scrcpy_exit_watch(child, run_gen);
                (
                    "投屏已启动".to_string(),
                    format!("scrcpy pid {}\n参数：{}\nscrcpy 日志：{}", pid, extra.join(" "), tools::scrcpy_log_path().display()),
                )
            }
            Err(e) => ("投屏启动失败".to_string(), e),
        };
    }
    ("本地预览动作".to_string(), format!("{}（测试版未接真机）", raw))
}

/// 后台等 scrcpy 退出：用户直接关掉投屏窗口时，把投屏小窗恢复成「开始投屏」并提示「投屏已结束」。
///
/// 只有代数仍是最新（期间没点过停止 / 没重新启动）且界面还处于 mirroring 才回写，
/// 避免「点停止投屏 → taskkill → 这里再报一句投屏已结束」把状态覆盖掉。
fn spawn_scrcpy_exit_watch(mut child: std::process::Child, run_gen: u64) {
    std::thread::spawn(move || {
        let _ = child.wait();
        if SCRCPY_RUN_GEN.load(std::sync::atomic::Ordering::SeqCst) != run_gen {
            return;
        }
        let weak = MIRROR_DIALOG_WEAK
            .get()
            .and_then(|g| g.lock().ok())
            .and_then(|g| g.clone());
        let Some(weak) = weak else { return; };
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(d) = weak.upgrade() {
                if d.get_mirroring() {
                    d.set_mirroring(false);
                    d.set_status_text("投屏已结束".into());
                    d.set_detail_text("投屏窗口已关闭，点「开始投屏」可重新打开".into());
                    d.set_device_menu_open(false);
                }
            }
        });
    });
}

fn fetch_json(url: &str) -> Option<serde_json::Value> {
    let resp = kun_app::route::with_agent(kun_app::route::AgentKind::Api, |agent| agent.get(url).call()).ok()?;
    let mut reader = resp.into_body().into_reader();
    let mut text = String::new();
    std::io::Read::read_to_string(&mut reader, &mut text).ok()?;
    serde_json::from_str(&text).ok()
}

/// 写入一条 UI 设置到 settings.json（theme / font / accent / baud / compat / verify）。
///
/// 只在 key 合法时写盘 —— 未知 key 返回错误，避免拼错命令时静默成功。
fn parse_hex_color(text: &str) -> Option<(u8, u8, u8)> {
    let s = text.trim().strip_prefix('#')?;
    if s.len() != 6 || !s.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

fn apply_ui_setting(key: &str, value: &str) -> (String, String) {
    let mut settings = kun_app::config::settings::AppSettings::load();
    match key {
        "theme" => {
            if value != "dark" && value != "light" {
                return ("设置失败".into(), format!("未知主题：{value}（dark / light）"));
            }
            settings.theme = value.to_string();
        }
        "font" => {
            if !matches!(value, "modern" | "yahei" | "deng" | "simhei" | "mono") {
                return ("设置失败".into(), format!("未知字体：{value}"));
            }
            settings.ui_font = value.to_string();
        }
        "accent" => {
            // 预设 14 套（2027 新岁特别版默认新岁红 festive）+ 自定义 #RRGGBB（Windows 取色器）
            if !matches!(value, "festive" | "pink" | "blue" | "sky" | "cyan" | "green" | "lime" | "teal" | "indigo" | "purple" | "orange" | "amber" | "rose" | "graphite")
                && parse_hex_color(value).is_none()
            {
                return ("设置失败".into(), format!("未知配色：{value}"));
            }
            settings.ui_accent = value.to_string();
        }
        // 标题栏装饰：猫耳朵开关（设置 → 外观 → 标题栏装饰）
        "cat-ears" => settings.titlebar_cat_ears = value == "1" || value == "true" || value == "on",
        // 2027 新岁：节日元素总开关（设置 → 外观 → 标题栏装饰）
        "newyear" => settings.titlebar_newyear = value == "1" || value == "true" || value == "on",
        // 2027 新岁：问候「新岁启封」已读标记（关闭问候后落盘，下次启动不再自动弹出）
        "newyear-greeting" => settings.newyear_greeting_seen = value == "1" || value == "true" || value == "on",
        "baud" => {
            match value.parse::<i64>() {
                Ok(b) if (9600..=4_000_000).contains(&b) => settings.engine_mtk_baud = b,
                _ => return ("设置失败".into(), format!("波特率超出范围：{value}")),
            }
        }
        "compat" => settings.engine_compat_mode = value == "1" || value == "true",
        "verify" => settings.edl_post_flash_verify = value.to_string(),
        "env-check" => settings.env_check_enabled = value == "1" || value == "true",
        _ => return ("设置失败".into(), format!("未知设置项：{key}")),
    }
    match settings.save() {
        Ok(()) => ("设置已保存".into(), format!("{key} = {value}")),
        Err(e) => ("设置保存失败".into(), e.to_string()),
    }
}

/// 用系统文件对话框选一个镜像文件（取消返回 None）。
///
/// 🔴 走原生 `GetOpenFileNameW`，**不走** PowerShell + WinForms：
///    WinForms 的 OpenFileDialog 会记住上次目录并预选上次文件
///    （用户反馈「选过文件后第二次打开还是会自动选择」），
///    而且冷启动要 ~2 秒。原生对话框没有预选、几十毫秒就出。
fn choose_image(partition: &str) -> Option<String> {
    choose_system_path(
        "file",
        &format!("选择 {partition} 的镜像"),
        "镜像文件 (*.img;*.bin)|*.img;*.bin|所有文件 (*.*)|*.*",
        false,
    )
    .and_then(|v| v.first().cloned())
}

/// 「查找分区」状态：用户输入的分区名 + 回车循环到第几个匹配。
#[derive(Clone, Default)]
struct PartitionFindState {
    /// 输入的关键字（已 trim + 转小写）
    query: String,
    /// 回车循环的游标（0 = 第一个匹配）
    cursor: usize,
}

static PARTITION_FIND: OnceLock<Mutex<PartitionFindState>> = OnceLock::new();

fn partition_find_state() -> &'static Mutex<PartitionFindState> {
    PARTITION_FIND.get_or_init(|| Mutex::new(PartitionFindState::default()))
}

/// 「查找分区」：分区名是否命中关键字（空串不命中；英文不区分大小写）。
/// 和表格「查找文字」一样是「包含」匹配：输入 `boot` 能查到 `boot_a` / `boot_b`。
fn partition_name_matches(name: &str, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    !q.is_empty() && name.to_lowercase().contains(&q)
}

/// 「查找分区」纯逻辑的结果（下标 = PARTITIONS 下标 = 表格行号，表格是扁平 1:1 渲染）。
struct PartitionFindOutcome {
    /// 名字命中关键字的行
    matched: Vec<usize>,
    /// 这次真正勾上的个数（select = false 时恒为 0）
    checked: usize,
    /// 因「保护分区」开启而跳过的个数
    protected_skipped: usize,
}

/// 「查找分区」纯逻辑：按名字匹配；`select = true` 时把命中的分区勾上
/// （受保护分区在「保护分区」开启时跳过，和「全选」同口径）。
fn partition_find(
    entries: &mut [PartitionEntry],
    query: &str,
    select: bool,
    protect: bool,
) -> PartitionFindOutcome {
    let matched: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| partition_name_matches(&e.name, query))
        .map(|(i, _)| i)
        .collect();
    let mut checked = 0usize;
    let mut protected_skipped = 0usize;
    if select {
        for &i in &matched {
            let e = &mut entries[i];
            if e.guarded && protect {
                protected_skipped += 1;
                continue;
            }
            e.checked = true;
            checked += 1;
        }
    }
    PartitionFindOutcome { matched, checked, protected_skipped }
}

/// 「查找分区」输入框右边的结果提示（空串 = 还没输入）。
fn partition_find_status(total: usize, matched: usize, query: &str) -> String {
    if query.trim().is_empty() {
        return String::new();
    }
    if total == 0 {
        return "先读分区表".to_string();
    }
    if matched == 0 {
        return "没找到".to_string();
    }
    format!("找到 {matched} 个")
}

/// 把命中的分区名拼成一句日志（最多列 8 个，后面用「等」收尾）。
fn partition_find_names(names: &[String]) -> String {
    const MAX_SHOW: usize = 8;
    let shown: Vec<&str> = names.iter().take(MAX_SHOW).map(String::as_str).collect();
    if names.len() > MAX_SHOW {
        format!("{} 等", shown.join("、"))
    } else {
        shown.join("、")
    }
}

fn push_partitions_with(window_hint: Option<&slint::Weak<AppWindow>>) {
    let Some(store) = PARTITIONS.get() else {
        diag_partition("push: PARTITIONS 未初始化");
        return;
    };
    let entries = store.lock().map(|g| g.clone()).unwrap_or_default();
    let sector_size: u64 = if ctx().storage.eq_ignore_ascii_case("emmc") { 512 } else { 4096 };

    let total = entries.len();
    let bound = entries.iter().filter(|e| !e.image.is_empty()).count();
    let checked: Vec<&PartitionEntry> = entries.iter().filter(|e| e.checked).collect();
    let checked_count = checked.len();
    let checked_bytes: u64 = checked.iter().map(|e| e.size_bytes).sum();

    let summary = if total == 0 {
        "尚未载入分区 · 先选 rawprogram XML 或连接设备读取分区表".to_string()
    } else if checked_count == 0 {
        format!("共 {total} 个分区 · 已绑定镜像 {bound} · 未勾选")
    } else {
        format!(
            "共 {total} 个分区 · 已绑定镜像 {bound} · 已选 {checked_count} 个 · 合计 {}",
            edl_job::human_bytes(checked_bytes)
        )
    };
    let all_checked = total > 0 && checked_count == total;
    // sector_size 仅用于兜底计算（size_bytes 已在载入时按它算好）
    let _ = sector_size;

    // 🔴 2026-12-13 用户要求「分区表显示还是像 C++ 版的」：
    //    C++ 是**扁平 5 列**（勾选 / 分区名 / 镜像 / 大小 / 状态），没有 LUN 分组树。
    //    分组树让分区名被缩进、LUN 头占行，读起来像文件树而不是分区表。
    //    现在按 C++ 口径：每行一个分区，状态列带颜色。
    //    LUN 信息保留在行里（tooltip 显示「LUN n · 起始扇区…」）。
    let mut rows: Vec<LockedPartitionRow> = Vec::with_capacity(entries.len());
    let mtk_mode = ctx().mode == "MTK";
    // 「查找分区」关键字：命中名字的行高亮（found），不改勾选
    let find_query = partition_find_state()
        .lock()
        .map(|g| g.query.clone())
        .unwrap_or_default();
    for (idx, e) in entries.iter().enumerate() {
        // 动态状态优先（MTK 刷写/读回/擦除时逐行回填），否则按镜像/保护推导。
        let dynamic = ROW_STATUS
            .get()
            .and_then(|s| s.lock().ok())
            .and_then(|m| m.get(&e.name.to_ascii_lowercase()).cloned());
        // MTK 设备 GPT 行默认没有绑定镜像：提示双击选镜像（与 EDL 视觉刷写同口径）。
        let need_image = mtk_mode && e.image.is_empty();
        let status = if let Some((s, _)) = &dynamic {
            s.clone()
        } else if !e.image.is_empty() {
            "镜像已选择".to_string()
        } else if e.guarded {
            "保护已开启".to_string()
        } else if need_image {
            "双击选择镜像".to_string()
        } else {
            "就绪".to_string()
        };
        // C++ 的状态列配色：保护=琥珀，就绪/已选=绿；任务中=琥珀，成功=绿，失败=红。
        let tone = if let Some((_, t)) = &dynamic {
            *t
        } else if e.guarded || need_image {
            1
        } else {
            0
        };
        rows.push(LockedPartitionRow {
            name: e.name.clone(),
            file: e.image.clone(),
            size: if e.size_bytes > 0 { edl_job::human_bytes(e.size_bytes) } else { "—".to_string() },
            status: status.to_string(),
            tone,
            checked: e.checked,
            lun: e.lun as i32,
            is_group: false,
            expanded: true,
            entry_index: idx as i32,
            found: partition_name_matches(&e.name, &find_query),
        });
    }

    diag_partition(&format!("push: entries={total} hint={}", window_hint.is_some()));
    // 优先用调用方给的窗口弱引用（EDL 工作线程的 UiSink 自带一个，已被日志验证可用），
    // APP_WEAK 只作兜底 —— 这样即使全局弱引用在某次登录后被换掉，分区表也能刷新。
    let weak = window_hint.cloned().or_else(|| {
        APP_WEAK.get().and_then(|m| m.lock().ok()).and_then(|g| g.upgrade()).map(|w| w.as_weak())
    });
    let Some(weak) = weak else {
        diag_partition("push: 没有可用的窗口弱引用，跳过 UI 回填");
        return;
    };
    let queued = slint::invoke_from_event_loop(move || {
        diag_partition("push: UI 闭包开始");
        if let Some(app) = weak.upgrade() {
            diag_partition("push: UI 闭包升级窗口成功");
            use slint::Model as _;
            let bridge = app.global::<PartitionBridge>();
            let model: Vec<PartitionRow> = rows
                .iter()
                .map(|r| PartitionRow {
                    name: r.name.clone().into(),
                    file: r.file.clone().into(),
                    size: r.size.clone().into(),
                    status: r.status.clone().into(),
                    status_tone: r.tone,
                    checked: r.checked,
                    lun: r.lun,
                    is_group: r.is_group,
                    expanded: r.expanded,
                    entry_index: r.entry_index,
                    found: r.found,
                })
                .collect();
            let count = model.len();
            bridge.set_rows(ModelRc::new(VecModel::from(model)));
            bridge.set_summary(summary.into());
            diag_partition(&format!(
                "push: 已 set_rows={count}，UI 实际行数={}",
                bridge.get_rows().row_count()
            ));
            let workbench_all = all_checked;
            let _ = workbench_all;
        } else {
            diag_partition("push: UI 闭包升级窗口失败");
        }
    });
    diag_partition(&format!("push: invoke_from_event_loop ok={}", queued.is_ok()));
}

/// 把分区表状态推给 UI（行 + 统计行 + 表头全选态）。
///
/// 统计文案与 C++ `updateCheckedCount()` 同口径：
///   · 空表：「尚未载入分区 · 先选 rawprogram XML 或连接设备读取分区表」
///   · 未勾选：「共 N 个分区 · 已绑定镜像 M · 未勾选」
///   · 有勾选：「共 N 个分区 · 已绑定镜像 M · 已选 K 个 · 合计 X」
fn push_partitions() {
    // 所有 UI 刷新都走同一个分组渲染路径，避免 XML / fastboot / GPT 回填时
    // 只显示扁平行、且把多个 LUN 合并后又丢掉分组字段。
    push_partitions_with(None);
}

/// C++ `isProtectedPartitionName`：基线指纹/校准分区写坏不可恢复，保护开启时标琥珀。
fn is_protected_partition(name: &str) -> bool {
    let base = name.trim().to_ascii_lowercase();
    let base = base.strip_suffix("_a").or_else(|| base.strip_suffix("_b")).unwrap_or(&base);
    matches!(
        base,
        "persist" | "persistbak" | "ocdt" | "modemst1" | "modemst2" | "fsg" | "fsc"
            | "oplusdycnvbk" | "oplusstanvbk" | "oplusreserve4" | "oplusreserve5"
            | "param" | "preisp_otp" | "preisp_dt" | "preisp_dt_bk"
    )
}

/// rawprogram XML → 分区表。`has_gpt` 行只按 label 绑镜像；没有 GPT 行时
/// 直接把 XML 条目铺成表（对齐 C++ `bindXmlImagesToGptRows` + XML 空表分支）。
fn bind_xml_to_rows(plan: &kun_storage::rawprogram::RawProgramPlan) {
    bind_xml_to_rows_with(plan, None);
}

/// 同 `bind_xml_to_rows`，但用调用方给的窗口弱引用推送（EDL 工作线程带 UiSink.window）。
fn bind_xml_to_rows_with(
    plan: &kun_storage::rawprogram::RawProgramPlan,
    window_hint: Option<&slint::Weak<AppWindow>>,
) {
    let Some(store) = PARTITIONS.get() else { return };
    let Ok(mut rows) = store.lock() else { return };
    let protect = ctx().protect;
    let all = plan.entries.iter().chain(plan.erase_only_entries.iter());
    if rows.is_empty() {
        for entry in all {
            let label = if entry.label.is_empty() { &entry.filename } else { &entry.label };
            let name = if label.is_empty() { "未命名分区" } else { label.as_str() };
            let image = if entry.source_path.is_empty() {
                entry.filename.clone()
            } else {
                entry.source_path.clone()
            };
            rows.push(PartitionEntry {
                name: name.to_string(),
                image,
                size_bytes: entry.sector_count.saturating_mul(entry.sector_size as u64),
                checked: false,
                guarded: protect && is_protected_partition(name),
                has_gpt: false,
                lun: 0,
            });
        }
    } else {
        // 设备 GPT 行已在：按 label 大小写不敏感精确匹配，不清空行、不勾选。
        for entry in all {
            if entry.source_path.is_empty() && entry.filename.is_empty() { continue; }
            let label = if entry.label.is_empty() { &entry.filename } else { &entry.label };
            if let Some(row) = rows.iter_mut().find(|r| r.name.eq_ignore_ascii_case(label)) {
                if entry.source_path.is_empty() {
                    row.image.clear();
                } else {
                    row.image = entry.source_path.clone();
                }
                if row.size_bytes == 0 {
                    row.size_bytes = entry.sector_count.saturating_mul(entry.sector_size as u64);
                }
                row.guarded = protect && is_protected_partition(&row.name);
            }
        }
    }
    drop(rows);
    push_partitions_with(window_hint);
}

/// 载入用户选中的 rawprogram XML（可多选）：解析 → 填表/绑镜像 → 记录路径。
pub(crate) fn load_rawprogram_xml_paths(paths: &[String]) -> std::result::Result<usize, String> {
    let plan = kun_storage::rawprogram::parse(paths).map_err(|e| e.message)?;
    if let Some(store) = SELECTED_XML.get().and_then(|m| m.lock().ok()) {
        // 已在 parse 里校验过，这里只记录，供读回 GPT 后重绑
        let mut guard = store;
        *guard = plan.xml_paths.clone();
    }
    bind_xml_to_rows(&plan);
    Ok(plan.entries.len() + plan.erase_only_entries.len())
}

/// CLI `gpt` 事件 → 分区表（C++ `showPartitions`：名字 + 容量，镜像随后按 XML 回填）。
pub(crate) fn apply_gpt_partitions(
    lun: u32,
    sector_size: u64,
    items: &[Value],
    window_hint: Option<&slint::Weak<AppWindow>>,
) -> usize {
    apply_gpt_luns(&[(lun, sector_size, items.to_vec())], window_hint)
}

/// 当前 PARTITIONS 里的行数 / 带 GPT 明细的行数（诊断 + 兜底判断用）。
fn partition_row_stats() -> (usize, usize) {
    PARTITIONS
        .get()
        .and_then(|s| s.lock().ok())
        .map(|g| (g.len(), g.iter().filter(|r| r.has_gpt).count()))
        .unwrap_or((0, 0))
}

/// 一组「(LUN, 扇区大小, 分区 JSON 列表)」合并进 PARTITIONS（每个 LUN 只替换自己的行，
/// 其它 LUN 保留），再按已载入的 rawprogram XML 回绑镜像并推给 UI。
///
/// 2026-12-20 用户反馈「能读到分区表了但表格不显示」后改为：
///   · 优先用调用方给的 `window_hint`（EDL 工作线程的 UiSink 弱引用，日志已证明可用）；
///   · 每一批都写 diag-partitions.log（gpt: 合并… / PARTITIONS 现有…），下次有据可查；
///   · CLI 读完会把所有 LUN 汇总成一条 `gptAll` 事件 + 落盘，事件丢了也能回填。
pub(crate) fn apply_gpt_luns(
    luns: &[(u32, u64, Vec<Value>)],
    window_hint: Option<&slint::Weak<AppWindow>>,
) -> usize {
    let protect = ctx().protect;
    let mut per_lun_rows: Vec<(u32, Vec<PartitionEntry>)> = Vec::new();
    // MTK 设备 GPT 读回项自带的物理地址 / 区域（EDL 事件里没有这两个字段）。
    let mut mtk_map_entries: Vec<(String, u64, String)> = Vec::new();
    for (lun, sector_size, items) in luns {
        let mut indexed: Vec<(u64, PartitionEntry)> = Vec::with_capacity(items.len());
        for item in items {
            let name = str_of(item, "name");
            if name.is_empty() { continue; }
            let first = item.get("firstLba").and_then(Value::as_u64).unwrap_or(0);
            let last = item.get("lastLba").and_then(Value::as_u64).unwrap_or(first);
            let sectors = last.saturating_sub(first).saturating_add(1);
            let addr = item.get("addr").and_then(Value::as_u64).unwrap_or(0);
            let region = str_of(item, "region");
            if addr > 0 && !region.is_empty() {
                mtk_map_entries.push((name.to_ascii_lowercase(), addr, region));
            }
            indexed.push((first, PartitionEntry {
                name: name.clone(),
                image: String::new(),
                size_bytes: sectors.saturating_mul(*sector_size),
                checked: false,
                guarded: protect && is_protected_partition(&name),
                has_gpt: true,
                lun: *lun,
            }));
        }
        // 同一 LUN 内按起始扇区排：GPT 条目顺序偶尔不是 LBA 顺序，界面看着「排序有点怪」。
        indexed.sort_by_key(|(first, _)| *first);
        let rows: Vec<PartitionEntry> = indexed.into_iter().map(|(_, r)| r).collect();
        // 空 LUN（partitions=[]）是正常现象：不要用空集合替换已有数据。
        if !rows.is_empty() {
            per_lun_rows.push((*lun, rows));
        }
    }
    if per_lun_rows.is_empty() {
        return 0;
    }
    let is_mtk = !mtk_map_entries.is_empty();
    if is_mtk {
        if let Ok(mut map) = MTK_MAP.get_or_init(|| Mutex::new(HashMap::new())).lock() {
            for (name, addr, region) in mtk_map_entries {
                map.insert(name, (addr, region));
            }
        }
    }
    let count: usize = per_lun_rows.iter().map(|(_, rows)| rows.len()).sum();
    if let Some(store) = PARTITIONS.get() {
        if let Ok(mut guard) = store.lock() {
            // read-gpt 默认遍历全部 LUN（CLI 每个 LUN 一条 gpt 事件 + 最后一条 gptAll）。
            // 🔴 不能 `*guard = rows`：每个事件都会覆盖上个 LUN；只替换当前 LUN。
            for (lun, rows) in &per_lun_rows {
                let mut merged: Vec<PartitionEntry> = guard.drain(..).filter(|r| r.lun != *lun).collect();
                merged.extend(rows.iter().cloned());
                *guard = merged;
            }
            // 合并时后读到的 LUN 会被追加到末尾，重读一次顺序就乱：统一按 LUN0 → LUN7
            // 摆好（稳定排序，同一 LUN 内保持上面排好的起始扇区顺序）。
            guard.sort_by_key(|r| r.lun);
            // MTK 设备 GPT：资料目录里有 scatter 时按分区名把镜像绑到行上（对齐 EDL 读 GPT +
            // rawprogram 绑镜像），勾选即可写；没有 scatter 时保持空镜像，双击行手动选择。
            if is_mtk {
                bind_mtk_scatter_images(&mut guard, &ctx().dir);
            }
        }
    }
    let (total_rows, gpt_rows) = partition_row_stats();
    diag_partition(&format!(
        "gpt: 应用 {} 个 LUN 共 {} 个分区 → PARTITIONS {total_rows} 行（其中 GPT {gpt_rows}）hint={}",
        per_lun_rows.len(),
        count,
        window_hint.is_some()
    ));
    // 设备读表覆盖了 XML 表体：按已载入的 rawprogram 重新绑一次镜像（C++ 同款）。
    if let Some(paths) = SELECTED_XML.get().and_then(|m| m.lock().ok()) {
        if !paths.is_empty() {
            if let Ok(plan) = kun_storage::rawprogram::parse(&paths) {
                bind_xml_to_rows_with(&plan, window_hint);
                return count;
            }
        }
    }
    push_partitions_with(window_hint);
    count
}

/// MTK 设备 GPT 行铺好后：若资料目录里带 scatter，按分区名把镜像路径/容量绑到行上。
///
/// 对应 EDL「读 GPT → 按 rawprogram 绑镜像」的流程：读设备分区表后不用逐个双击选镜像，
/// 直接勾选就能写；scatter 里没有的分区保持空镜像（双击手动选）。
fn bind_mtk_scatter_images(rows: &mut [PartitionEntry], dir: &str) {
    if dir.trim().is_empty() {
        return;
    }
    let Some(scatter) = find_mtk_scatter(dir) else { return };
    let info = kun_mtk::scatter::parse_file(&scatter);
    if !info.valid {
        return;
    }
    for part in &info.partitions {
        let Some(row) = rows.iter_mut().find(|r| r.name.eq_ignore_ascii_case(&part.name)) else {
            continue;
        };
        if row.image.is_empty() {
            if !part.absolute_file_path.is_empty()
                && std::path::Path::new(&part.absolute_file_path).is_file()
            {
                row.image = part.absolute_file_path.clone();
            } else if !part.file_name.is_empty() {
                row.image = part.file_name.clone();
            }
        }
        if row.size_bytes == 0 && part.size > 0 {
            row.size_bytes = part.size;
        }
    }
}

/// 读分区表结果的落盘路径（CLI `--gpt-json` 写、UI 任务结束后读，兜底回填用）。
fn gpt_report_path() -> std::path::PathBuf {
    state_dir().join("workbench").join("last-gpt.json")
}

/// 解析 `{ "sectorSize": 4096, "luns": [ { "lun": 0, "partitions": [...] }, ... ] }`。
pub(crate) fn parse_gpt_report(doc: &Value) -> Vec<(u32, u64, Vec<Value>)> {
    let sector = doc.get("sectorSize").and_then(Value::as_u64).unwrap_or(4096);
    doc.get("luns")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|l| {
                    let lun = l.get("lun").and_then(Value::as_u64)? as u32;
                    let parts = l.get("partitions").and_then(Value::as_array).cloned().unwrap_or_default();
                    Some((lun, sector, parts))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `read-gpt` 任务成功收尾后的兜底回填：CLI 把全部 LUN 的分区落盘到 `last-gpt.json`，
/// 这里无条件重放一遍（幂等）。逐 LUN 的 `gpt` / `gptAll` 事件流正常时代价只是一次重算；
/// 事件流丢了时就是表格还能显示数据的最后一道保险。
pub(crate) fn apply_gpt_report_fallback(sink: &edl_job::UiSink) {
    let path = gpt_report_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        diag_partition(&format!("fallback: 读不到 {}", path.display()));
        return;
    };
    let Ok(doc) = serde_json::from_str::<Value>(&text) else {
        diag_partition("fallback: last-gpt.json 不是合法 JSON");
        return;
    };
    let luns = parse_gpt_report(&doc);
    let (before_rows, before_gpt) = partition_row_stats();
    let count = apply_gpt_luns(&luns, Some(&sink.window));
    let (after_rows, after_gpt) = partition_row_stats();
    diag_partition(&format!(
        "fallback: luns={} count={count} rows {before_rows}→{after_rows}（GPT {before_gpt}→{after_gpt}）",
        luns.len()
    ));
    // 事件流没把 GPT 行填进去（此前一行 GPT 都没有）→ 在这里补一句可见日志。
    if before_gpt == 0 && count > 0 {
        sink.log(&format!("分区表已回填：{count} 个分区"), 1);
    }
}

/// push_partitions 内部用的中间结构（避免在闭包里拼 Slint 类型）。
struct LockedPartitionRow {
    name: String,
    file: String,
    size: String,
    status: String,
    tone: i32,
    checked: bool,
    lun: i32,
    is_group: bool,
    expanded: bool,
    entry_index: i32,
    /// 「查找分区」命中的行（高亮用）
    found: bool,
}

fn str_of(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// 更新通道：正式版号（无预发布后缀，如 `1.0.0`）走 Stable 通道；
/// 含 `-` 的测试版号（如 `1.0.0-beta-…`）继续走 Beta 通道。
fn update_channel() -> &'static str {
    if env!("CARGO_PKG_VERSION").contains('-') { "beta" } else { "stable" }
}

/// 启动自动检查更新（后台线程调用，不阻塞主界面）：
/// 服务端版本比当前新才弹窗；强制更新弹「更新并退出」，
/// 非强制弹「立即更新 / 以后再说」，关闭弹窗不影响继续使用。
fn check_beta_update_once(weak: slint::Weak<AppWindow>) {
    let base = kun_app::config::client_config::server_url();
    let mut api = ApiClient::new(&base);
    // 复用登录时已建立的握手会话：更新检查只剩一次 GET（旧实现每次重握手，多 1.4–4.5 s）。
    if api.ensure_session().is_err() {
        return;
    }
    if let Some(token) = AUTH_TOKEN.get().and_then(|g| g.lock().ok()).and_then(|g| g.clone()) {
        api.set_auth_token(&token);
    }
    let endpoint = format!("/api/v2/app/version?channel={}", update_channel());
    let res = api.get(&endpoint);
    if !res.ok {
        return;
    }
    let Some(doc) = res.body_json() else { return };
    if !doc.get("success").and_then(Value::as_bool).unwrap_or(false) {
        return;
    }
    let data = doc.get("data").unwrap_or(&Value::Null);
    let remote = str_of(data, "version");
    if remote.is_empty() {
        return;
    }
    let current = env!("CARGO_PKG_VERSION");
    if !kun_app::update::version_newer(&remote, current) {
        return;
    }
    let force = data.get("forceUpdate").and_then(Value::as_bool).unwrap_or(false);
    let url = str_of(data, "downloadUrl");
    // 弹窗高度固定，说明最多放 12 行，多余的截断
    let note = data
        .get("changelog")
        .and_then(Value::as_str)
        .unwrap_or("")
        .lines()
        .take(12)
        .collect::<Vec<_>>()
        .join("\n");
    let _ = slint::invoke_from_event_loop(move || {
        let Some(a) = weak.upgrade() else { return };
        let b = a.global::<BackendBridge>();
        b.set_update_checking(false);
        b.set_update_latest(false);
        b.set_update_version(remote.into());
        b.set_update_note(note.into());
        b.set_update_url(url.into());
        b.set_update_force(force);
        b.set_update_message("".into());
        b.set_update_message_error(false);
        a.set_update_open(true);
    });
}

/// 设置 › 检查更新（手动）：走与启动自动检测相同的版本接口和同一个更新弹窗。
///
/// · 有新版本 → 弹「发现新版本」（立即更新 / 以后再说）；
/// · 已是最新 → 弹「检查更新 · 当前已是最新版本」；
/// · 查询失败 → 弹「检查更新」并说明失败原因，不再把原始 JSON 倒进设置页输出框。
fn check_update_manual(weak: slint::Weak<AppWindow>, store: LogStore, source: String) {
    // 1) 查询服务端对应通道版本（正式版 → Stable，测试版 → Beta；后台线程里调用）
    let outcome: Result<Option<(String, String, String, bool)>, String> = (|| {
        let base = kun_app::config::client_config::server_url();
        let mut api = ApiClient::new(&base);
        if api.ensure_session().is_err() {
            return Err("无法连接更新服务器，请检查网络后重试".to_string());
        }
        if let Some(token) = AUTH_TOKEN.get().and_then(|g| g.lock().ok()).and_then(|g| g.clone()) {
            api.set_auth_token(&token);
        }
        let endpoint = format!("/api/v2/app/version?channel={}", update_channel());
        let res = api.get(&endpoint);
        if !res.ok {
            return Err(format!("更新服务器返回错误（{}）", res.status));
        }
        let Some(doc) = res.body_json() else {
            return Err("更新服务器返回内容无法识别，请稍后重试".to_string());
        };
        if !doc.get("success").and_then(Value::as_bool).unwrap_or(false) {
            return Err(api_summary(&doc));
        }
        let data = doc.get("data").unwrap_or(&Value::Null);
        let v = str_of(data, "version");
        if v.is_empty() {
            return Err("更新服务器未返回版本号，请稍后重试".to_string());
        }
        let current = env!("CARGO_PKG_VERSION");
        // 统一走 kun_app::update 的版本比较（与自动检测同一口径），不能写死版本号。
        if !kun_app::update::version_newer(&v, current) {
            return Ok(None);
        }
        let force = data.get("forceUpdate").and_then(Value::as_bool).unwrap_or(false);
        let url = str_of(data, "downloadUrl");
        // 弹窗高度固定，说明最多放 12 行，多余的截断
        let note = data
            .get("changelog")
            .and_then(Value::as_str)
            .unwrap_or("")
            .lines()
            .take(12)
            .collect::<Vec<_>>()
            .join("\n");
        Ok(Some((v, note, url, force)))
    })();

    let (log_text, level) = match &outcome {
        Ok(Some((v, _, _, _))) => (format!("[{source}] update check：发现新版本 {v}"), 1),
        Ok(None) => (format!("[{source}] update check：已是最新版本"), 1),
        Err(e) => (format!("[{source}] update check：检查失败：{e}"), 3),
    };
    push_log(&weak, &store, &log_text, level);
    let update_summary = match &outcome {
        Ok(Some((v, _, _, _))) => format!("发现新版本 {v}"),
        Ok(None) => "当前已是最新版本".to_string(),
        Err(e) => format!("检查更新失败：{e}"),
    };
    record_non_edl_operation("检查更新", level != 3, &update_summary, "");

    let _ = slint::invoke_from_event_loop(move || {
        let Some(a) = weak.upgrade() else { return };
        let b = a.global::<BackendBridge>();
        b.set_update_checking(false);
        b.set_update_progress(-1.0);
        b.set_update_progress_text("".into());
        b.set_update_message_error(false);
        match outcome {
            Ok(Some((v, note, url, force))) => {
                b.set_update_latest(false);
                b.set_update_version(v.into());
                b.set_update_note(note.into());
                b.set_update_url(url.into());
                b.set_update_force(force);
                b.set_update_message("".into());
                a.set_settings_status("发现新版本".into());
                a.global::<ActionBridge>().set_status("发现新版本".into());
                a.set_update_open(true);
            }
            Ok(None) => {
                b.set_update_latest(true);
                b.set_update_version("".into());
                b.set_update_note("".into());
                b.set_update_url("".into());
                b.set_update_force(false);
                b.set_update_message("".into());
                a.set_settings_status("当前已是最新版本".into());
                a.global::<ActionBridge>().set_status("当前已是最新版本".into());
                a.set_update_open(true);
            }
            Err(e) => {
                b.set_update_latest(true);
                b.set_update_version("".into());
                b.set_update_note("请检查网络连接后重试。".into());
                b.set_update_url("".into());
                b.set_update_force(false);
                b.set_update_message(format!("检查更新失败：{e}").into());
                b.set_update_message_error(true);
                a.set_settings_status("检查更新失败".into());
                a.global::<ActionBridge>().set_status("检查更新失败".into());
                a.set_update_open(true);
            }
        }
    });
}

/// 云端固件目录：服务端清单优先，拉取/解析失败回落内置官方入口。
fn firmware_catalog_text() -> (String, String) {
    let base = kun_app::config::client_config::server_url();
    let catalog = kun_app::cloud::load_or_builtin(&base);
    let mut output = format!("固件目录（{} 条，更新于 {}）\n", catalog.entries.len(), catalog.updated_at);
    for (i, e) in catalog.entries.iter().enumerate() {
        output.push_str(&format!("{}. [{}] {} — {}\n   {}\n", i + 1, e.brand, e.name, e.url, e.note));
    }
    (
        format!("已获取 {} 条官方固件入口", catalog.entries.len()),
        output,
    )
}

/// 云端自更新总控：签名清单 → 版本比较 → 分段下载 → SHA-256 + ECDSA P-256 双层验签 → 安装脚本。
/// 验签公钥未配置时失败关闭，绝不执行未验签包。
///
/// 返回值第三项 `need_restart`：true 表示更新包已验签并已启动安装脚本，调用方必须让程序退出
///（否则脚本等 exe 解锁 30 秒后会回滚失败）。`progress(已下载字节, 总字节)` 在下载更新包时持续回调。
fn cloud_update_apply(progress: &dyn Fn(u64, u64)) -> (String, String, bool) {
    use kun_app::update_service::{HttpUpdateSource, UpdateOutcome, UpdateService};

    let base = kun_app::config::client_config::server_url();
    // 版本接口需签名会话，拿到 checksum/票据/清单地址后再下载。
    // 通道按当前版本号分流：正式版（如 1.0.0）走 Stable，测试版（含 -beta-）走 Beta。
    let endpoint = format!("/api/v2/app/version?channel={}", update_channel());
    let (ok, doc) = api_request("GET", &endpoint, None);
    if !ok {
        return ("更新失败".into(), format!("获取版本信息失败：{}", api_summary(&doc)), false);
    }
    let data = doc.get("data").unwrap_or(&Value::Null);
    let manifest_path = str_of(data, "updateManifestUrl");
    if manifest_path.is_empty() {
        return ("更新不可用".into(), "服务端未下发签名清单地址".into(), false);
    }
    let package_url = str_of(data, "packageUrl");
    let mut source = HttpUpdateSource::new(base.as_str(), manifest_path.as_str());
    if let Some(token) = AUTH_TOKEN.get().and_then(|g| g.lock().ok()).and_then(|g| g.clone()) {
        source = source.with_auth_token(token);
    }
    if !package_url.is_empty() {
        source = source.with_package_url(package_url);
    }
    let verifier = kun_app::update::P256Verifier::from_env();
    if !verifier.configured() {
        return (
            "更新已禁用".into(),
            "更新验签公钥未配置（KUN_UPDATE_PUBLIC_KEY_BASE64 / KUN_UPDATE_PUBLIC_KEY_FILE），按安全口径拒绝更新".into(),
            false,
        );
    }
    let dir = std::env::temp_dir().join("KunClientState").join("updates");
    let service = UpdateService::new(source, verifier, dir);
    let exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("KunClient.exe"));
    // 当前版本取自 Cargo 包版本（含 -beta-日期 标记），不再写死 "1.0.0"：
    // 写死稳定版会让 beta 版每次都把自己当成正式版，反复提示同一个 beta 更新。
    let current = env!("CARGO_PKG_VERSION");
    match service.run_and_apply_with_progress(current, &exe, progress) {
        UpdateOutcome::UpToDate { current } => ("已是最新版本".into(), format!("当前版本 {current}，无需更新"), false),
        UpdateOutcome::Downloaded { version, path, verify, .. } => (
            format!("已下载新版本 {version}，正在安装"),
            format!(
                "更新包：{}\nSHA-256 校验：{}\nECDSA P-256 签名校验：{}\n安装脚本已启动，程序即将退出，请等待自动重启。",
                path.display(),
                if verify.hash_ok { "通过" } else { "未通过" },
                if verify.sig_ok { "通过" } else { "未通过" }
            ),
            true,
        ),
        UpdateOutcome::Failed { reason } => ("更新失败".into(), reason, false),
    }
}

/// 启动应用内云端更新（带进度条）：更新弹窗「立即更新 / 更新并退出」与设置「一键更新并安装」共用。
///
/// 后台线程跑 [`cloud_update_apply`]，下载过程中（节流后）把进度写到：
///   · `BackendBridge.update-progress` / `update-progress-text`（更新弹窗、设置窗里的进度条）
///   · `ActionBridge.progress` / `progress-text` / `status`（主窗底部进度条 + 日志）
///   · 设置窗底栏 `settings-status`
/// 成功后停留 1.2 秒让界面显示「正在安装并重启…」，再退出事件循环（退出清理会跳过更新包目录），
/// 由安装脚本等旧进程退出 → 替换 exe → 拉起新版本。
fn start_cloud_update(weak: slint::Weak<AppWindow>, store: &LogStore, source: String) -> bool {
    use std::sync::atomic::Ordering;
    if UPDATE_RUNNING.swap(true, Ordering::SeqCst) {
        return false; // 已有更新在跑，忽略重复点击
    }
    push_log(
        &weak,
        store,
        &format!("[{source}] 云端更新：开始（签名清单 → 分段下载 → 双层验签 → 安装）"),
        2,
    );
    if let Some(a) = weak.upgrade() {
        let b = a.global::<BackendBridge>();
        b.set_update_message("".into());
        b.set_update_message_error(false);
        b.set_update_progress(0.0);
        b.set_update_progress_text("正在检查版本信息…".into());
        let g = a.global::<ActionBridge>();
        g.set_status("正在检查更新…".into());
        g.set_output("".into());
        g.set_progress(0.0);
        g.set_progress_text("更新包 0%".into());
        a.set_settings_status("正在检查更新…".into());
    }

    let weak_ui = weak.clone();
    let weak_log = weak.clone();
    let store_log = store.clone();
    std::thread::spawn(move || {
        let weak_progress = weak_ui.clone();
        let last_emit = std::cell::Cell::new(std::time::Instant::now() - std::time::Duration::from_secs(1));
        let last_pct = std::cell::Cell::new(-1i32);
        let progress = move |done: u64, total: u64| {
            let frac = if total > 0 { (done.min(total) as f64 / total as f64) as f32 } else { 0.0 };
            let pct = (frac * 100.0).round().clamp(0.0, 100.0) as i32;
            let now = std::time::Instant::now();
            let finished = pct >= 100;
            // 节流：≥120ms 且百分比有变化；100% 必报（切到「正在校验」阶段）
            if finished {
                if last_pct.get() >= 100 {
                    return;
                }
            } else {
                let since = now.duration_since(last_emit.get()).as_millis();
                if since < 120 || (pct == last_pct.get() && since < 600) {
                    return;
                }
            }
            last_pct.set(pct);
            last_emit.set(now);
            let short_text = if finished {
                "正在校验更新包（SHA-256 + ECDSA 签名）…".to_string()
            } else if total > 0 {
                format!("正在下载更新包 {:.1} / {:.1} MB", done as f64 / 1048576.0, total as f64 / 1048576.0)
            } else {
                "正在下载更新包…".to_string()
            };
            let status_text = if finished {
                short_text.clone()
            } else if total > 0 {
                format!("正在下载更新包 {}% · {:.1} / {:.1} MB", pct, done as f64 / 1048576.0, total as f64 / 1048576.0)
            } else {
                format!("正在下载更新包 {}%", pct)
            };
            let w = weak_progress.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = w.upgrade() {
                    let b = ui.global::<BackendBridge>();
                    b.set_update_progress(if finished { 1.0 } else { frac });
                    b.set_update_progress_text(short_text.clone().into());
                    let g = ui.global::<ActionBridge>();
                    g.set_status(status_text.clone().into());
                    g.set_progress(if finished { 1.0 } else { frac });
                    g.set_progress_text(format!("更新包 {}%", pct).into());
                    ui.set_settings_status(status_text.into());
                }
            });
        };
        let (status, output, need_restart) = cloud_update_apply(&progress);
        let level = if status.contains("失败") || status.contains("禁用") || status.contains("不可用") { 3 } else { 1 };
        push_log(&weak_log, &store_log, &format!("[{source}] 云端更新：{status}"), level);

        let msg = if need_restart {
            "更新包已下载并通过校验，正在安装并重启…".to_string()
        } else if level == 1 {
            status.clone()
        } else {
            let first = output.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").to_string();
            if first.is_empty() { status.clone() } else { format!("{status}：{first}") }
        };
        let settings_msg = if need_restart || level == 1 {
            msg.clone()
        } else {
            let short: String = msg.chars().take(60).collect();
            if msg.chars().count() > 60 {
                format!("{short}…（详情见主界面日志）")
            } else {
                format!("{short}（详情见主界面日志）")
            }
        };
        let status_for_ui = status.clone();
        let output_for_ui = output.clone();
        let msg_for_ui = msg.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak_ui.upgrade() {
                let b = ui.global::<BackendBridge>();
                b.set_update_progress(-1.0);
                b.set_update_progress_text("".into());
                b.set_update_message(msg_for_ui.clone().into());
                b.set_update_message_error(!need_restart && level != 1);
                let g = ui.global::<ActionBridge>();
                g.set_status(status_for_ui.into());
                g.set_output(output_for_ui.into());
                if need_restart {
                    g.set_progress(1.0);
                    g.set_progress_text("更新包 100%".into());
                } else {
                    g.set_progress(0.0);
                    g.set_progress_text("".into());
                }
                ui.set_settings_status(settings_msg.into());
            }
            if need_restart {
                // 保持 UPDATE_RUNNING=true：等待退出这 1.2 秒内再点「立即更新」也会被忽略。
                // 标记「安装中」：quit_event_loop 后 cleanup_runtime_on_exit 不再删更新包。
                UPDATE_INSTALL_PENDING.store(true, Ordering::SeqCst);
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(1200));
                    let _ = slint::invoke_from_event_loop(|| {
                        if slint::quit_event_loop().is_err() {
                            std::process::exit(0);
                        }
                    });
                });
            } else {
                // 已是新版 / 失败 / 未配置验签：允许再次点更新重试。
                UPDATE_RUNNING.store(false, Ordering::SeqCst);
            }
        });
    });
    true
}

/// 服务器下发的角色值 → 中文展示名。
///
/// 服务端用 `developer` / `admin` / `subscriber` / `user` 这类英文标识；
/// 界面要显示「开发者 / 管理员 / 订阅用户 / 普通用户」。未知值原样返回（不猜测）。
fn role_display_name(raw: &str) -> String {
    let key = raw.trim().to_ascii_lowercase();
    match key.as_str() {
        "developer" | "dev" | "owner" | "开发者" => "开发者".to_string(),
        "admin" | "administrator" | "superadmin" | "moderator" | "operator"
        | "管理员" | "超级管理员" => "管理员".to_string(),
        // 2026-12-31：订阅用户角色（服务端有生效订阅时自动授予）单独显示，不能落到普通用户。
        "subscriber" | "订阅用户" => "订阅用户".to_string(),
        // 普通账号。会员等级不是权限角色，服务端即使下发 vip/premium 也归到普通用户。
        "user" | "member" | "normal" | "vip" | "premium" | "pro" | "plus"
        | "普通用户" | "用户" | "" => "普通用户".to_string(),
        // 已经是中文（或服务端直接下发中文）就原样用
        _ => raw.trim().to_string(),
    }
}

/// 从云端下载运行时资源（platform-tools / scrcpy）：meta → 分段下载 → SHA-256 → 解压安装。
fn cloud_download_resource(kind: &str) -> (String, String) {
    use kun_app::resource_download::ResourceKind;

    let Some(parsed) = ResourceKind::parse(kind) else {
        return ("资源类型错误".into(), "只支持 tools / platform-tools / scrcpy".into());
    };
    let base = kun_app::config::client_config::server_url();
    let messages: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = messages.clone();
    let result = kun_app::resource_download::download_and_install(&base, parsed, &move |line| {
        if let Ok(mut g) = sink.lock() {
            g.push(line.to_string());
        }
    });
    let output = messages
        .lock()
        .map(|g| g.join("\n"))
        .unwrap_or_default();
    match result {
        Ok(msg) => ("资源安装成功".into(), format!("{output}\n{msg}")),
        Err(e) => ("资源安装失败".into(), format!("{output}\n{e}")),
    }
}

// ── 云端驱动：真实清单 / 下载 / 运行安装包 ────────────────────────────────

/// 一个云端驱动条目（`GET /api/v2/packages/drivers` 的 `data[]`）。
#[derive(Clone)]
struct CloudDriverEntry {
    name: String,
    size: u64,
    updated: String,
    /// 服务端返回的原始 url（可能为相对路径）
    url: String,
    /// 按当前服务器地址拼好的绝对下载地址
    abs_url: String,
}

static CLOUD_DRIVERS: OnceLock<Mutex<Vec<CloudDriverEntry>>> = OnceLock::new();
static DRIVER_DOWNLOADING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static DRIVER_FETCHING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn drivers_cache_dir() -> std::path::PathBuf {
    kun_app::config::paths::cache("drivers")
}

/// 驱动文件名白名单：只允许纯文件名（禁止路径分隔符 / 盘符 / 通配符），
/// 防止服务端清单或回调参数把文件写到驱动目录之外。
fn safe_driver_name(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control())
    {
        return None;
    }
    if trimmed.ends_with('.') || trimmed.ends_with(' ') {
        return None;
    }
    Some(trimmed.to_string())
}

fn driver_format_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / 1_073_741_824.0)
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn driver_format_date(raw: &str) -> String {
    let text = raw.trim();
    if text.is_empty() {
        return String::new();
    }
    match chrono::DateTime::parse_from_rfc3339(text) {
        Ok(dt) => dt.with_timezone(&Local).format("%Y-%m-%d").to_string(),
        Err(_) => text.chars().take(10).collect(),
    }
}

fn driver_abs_url(raw: &str, base: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let abs = if raw.starts_with("http://") || raw.starts_with("https://") {
        raw.to_string()
    } else if let Some(rest) = raw.strip_prefix('/') {
        format!("{}/{}", base.trim_end_matches('/'), rest)
    } else {
        format!("{}/{}", base.trim_end_matches('/'), raw)
    };
    Some(abs)
}

fn driver_is_downloaded(dir: &Path, entry: &CloudDriverEntry) -> bool {
    let Some(name) = safe_driver_name(&entry.name) else { return false };
    match std::fs::metadata(dir.join(name)) {
        Ok(meta) if meta.is_file() => entry.size == 0 || meta.len() == entry.size,
        _ => false,
    }
}

fn driver_items_model(entries: &[CloudDriverEntry], dir: &Path) -> ModelRc<DriverItem> {
    let items: Vec<DriverItem> = entries
        .iter()
        .map(|e| DriverItem {
            name: e.name.clone().into(),
            size: driver_format_size(e.size).into(),
            updated: e.updated.clone().into(),
            url: e.url.clone().into(),
            downloaded: driver_is_downloaded(dir, e),
        })
        .collect();
    ModelRc::new(VecModel::from(items))
}

/// 解析云端驱动清单（纯函数，便于单测与排查）。
fn parse_cloud_drivers(doc: &Value, base: &str) -> Vec<CloudDriverEntry> {
    let mut out = Vec::new();
    let Some(list) = doc.get("data").and_then(Value::as_array) else { return out };
    for item in list {
        let Some(name) = item.get("name").and_then(Value::as_str).and_then(safe_driver_name) else { continue };
        let Some(raw_url) = item.get("url").and_then(Value::as_str) else { continue };
        let Some(abs_url) = driver_abs_url(raw_url, base) else { continue };
        let size = item.get("size").and_then(Value::as_u64).unwrap_or(0);
        let updated = item
            .get("updatedAt")
            .and_then(Value::as_str)
            .map(driver_format_date)
            .unwrap_or_default();
        out.push(CloudDriverEntry {
            name,
            size,
            updated,
            url: raw_url.trim().to_string(),
            abs_url,
        });
    }
    out
}

fn append_driver_log(b: &DriverBridge, line: &str) {
    let prev = b.get_log().to_string();
    let next = if prev.is_empty() || prev.ends_with('\n') {
        format!("{prev}{line}\n")
    } else {
        format!("{prev}\n{line}\n")
    };
    b.set_log(next.into());
}

/// 重新拉取 `/api/v2/packages/drivers` 并把真实条目写进 DriverBridge。
fn refresh_cloud_drivers(weak: slint::Weak<AppWindow>) {
    let dir = drivers_cache_dir();
    if let Some(a) = weak.upgrade() {
        let b = a.global::<DriverBridge>();
        b.set_loading(true);
        b.set_status("正在获取云端驱动列表…".into());
        b.set_download_dir(dir.to_string_lossy().to_string().into());
    }
    let base = kun_app::config::client_config::server_url();
    std::thread::spawn(move || {
        let (ok, doc) = api_request("GET", "/api/v2/packages/drivers", None);
        let entries = if ok { parse_cloud_drivers(&doc, &base) } else { Vec::new() };
        let err_msg = doc.get("message").and_then(Value::as_str).unwrap_or("").to_string();
        if let Some(g) = CLOUD_DRIVERS.get() {
            if let Ok(mut g) = g.lock() {
                *g = entries.clone();
            }
        }
        let dir = drivers_cache_dir();
        let count = entries.len();
        let names = entries.iter().map(|e| e.name.clone()).collect::<Vec<_>>().join("、");
        let (status_text, log_line) = if ok {
            if count == 0 {
                ("暂无云端驱动".to_string(), "[驱动] 云端驱动列表为空".to_string())
            } else {
                (
                    format!("共 {count} 个云端驱动"),
                    format!("[驱动] 已获取云端驱动列表：{names}"),
                )
            }
        } else {
            (
                "获取失败，可点击「刷新列表」重试".to_string(),
                format!(
                    "[驱动] 获取云端驱动列表失败：{}",
                    if err_msg.is_empty() { "网络未响应" } else { err_msg.as_str() }
                ),
            )
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(a) = weak.upgrade() else { return };
            let b = a.global::<DriverBridge>();
            b.set_loading(false);
            b.set_download_dir(dir.to_string_lossy().to_string().into());
            b.set_items(driver_items_model(&entries, &dir));
            b.set_status(status_text.into());
            append_driver_log(&b, &log_line);
        });
    });
}

/// 下载云端驱动到本地缓存目录（8 段并发 + 真实进度）。
/// auto_run = true：下载完成后自动以管理员身份拉起驱动安装包（辅助功能菜单「云端驱动」直装路径）。
fn download_cloud_driver(weak: slint::Weak<AppWindow>, url_key: String, auto_run: bool) {
    use std::sync::atomic::Ordering as AtomicOrdering;
    if DRIVER_DOWNLOADING.swap(true, AtomicOrdering::SeqCst) {
        if let Some(a) = weak.upgrade() {
            let b = a.global::<DriverBridge>();
            append_driver_log(&b, "[驱动] 已有驱动正在下载，请稍候…");
        }
        return;
    }
    let entry = CLOUD_DRIVERS
        .get()
        .and_then(|g| g.lock().ok())
        .and_then(|g| g.iter().find(|e| e.url == url_key || e.abs_url == url_key).cloned());
    let Some(entry) = entry else {
        DRIVER_DOWNLOADING.store(false, AtomicOrdering::SeqCst);
        if let Some(a) = weak.upgrade() {
            let b = a.global::<DriverBridge>();
            append_driver_log(&b, "[驱动] 下载失败：驱动条目不存在，请先刷新列表");
            b.set_status("驱动条目不存在，请刷新列表".into());
        }
        return;
    };
    let Some(file_name) = safe_driver_name(&entry.name) else {
        DRIVER_DOWNLOADING.store(false, AtomicOrdering::SeqCst);
        if let Some(a) = weak.upgrade() {
            let b = a.global::<DriverBridge>();
            append_driver_log(&b, "[驱动] 下载失败：驱动文件名非法，已拒绝");
            b.set_status("驱动文件名非法".into());
        }
        return;
    };
    if let Some(a) = weak.upgrade() {
        let b = a.global::<DriverBridge>();
        b.set_busy(true);
        b.set_active(entry.url.clone().into());
        b.set_progress(0.0);
        b.set_progress_text("准备下载…".into());
        b.set_status(format!("正在下载 {file_name}…").into());
        append_driver_log(
            &b,
            &format!("[驱动] 开始下载：{file_name}（{}）", driver_format_size(entry.size)),
        );
    }
    let dir = drivers_cache_dir();
    let target = dir.join(&file_name);
    std::thread::spawn(move || {
        let sink: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_cb = sink.clone();
        let log_cb = move |line: &str| {
            if let Ok(mut g) = sink_cb.lock() {
                g.push(line.to_string());
            }
        };
        let weak_p = weak.clone();
        let weak_milestone = weak.clone();
        let total_hint = entry.size;
        let last_pct = std::cell::Cell::new(-1i64);
        let last_milestone = std::cell::Cell::new(0i64);
        let progress = move |done: i64, total: i64| {
            let total = if total > 0 { total } else { total_hint as i64 };
            let pct = if total > 0 { (done.max(0).saturating_mul(100) / total).clamp(0, 100) } else { 0 };
            if pct == last_pct.get() {
                return;
            }
            last_pct.set(pct);
            let frac = (pct as f32) / 100.0;
            let text = if total > 0 {
                format!(
                    "{} / {}（{}%）",
                    driver_format_size(done.max(0) as u64),
                    driver_format_size(total as u64),
                    pct
                )
            } else {
                format!("{pct}%")
            };
            if auto_run {
                let milestone = if pct >= 75 { 75 } else if pct >= 50 { 50 } else if pct >= 25 { 25 } else { 0 };
                if milestone > last_milestone.get() {
                    last_milestone.set(milestone);
                    if let Some(store) = LOG_STORE.get() {
                        push_log(
                            &weak_milestone,
                            store,
                            &format!("[云端驱动] 下载中 {pct}% · {text}"),
                            0,
                        );
                    }
                }
            }
            let weak_p = weak_p.clone();
            let _ = slint::invoke_from_event_loop(move || {
                let Some(a) = weak_p.upgrade() else { return };
                let b = a.global::<DriverBridge>();
                b.set_progress(frac);
                b.set_progress_text(text.into());
            });
        };
        let result = kun_app::resource_download::download_driver_with_progress(
            &entry.abs_url,
            &target,
            entry.size,
            Some(&progress),
            None,
            &log_cb,
        );
        let lines = sink.lock().map(|g| g.join("\n")).unwrap_or_default();
        let dir_now = drivers_cache_dir();
        let entries_now: Vec<CloudDriverEntry> = CLOUD_DRIVERS
            .get()
            .and_then(|g| g.lock().ok())
            .map(|g| g.clone())
            .unwrap_or_default();
        let ok = result.is_ok();
        let bytes = result.as_ref().copied().unwrap_or(0);
        let error = result.err().unwrap_or_default();
        let final_line = if ok {
            format!(
                "[驱动] {file_name} 下载完成（{}），可点击「运行安装包」安装驱动",
                driver_format_size(bytes)
            )
        } else {
            format!("[驱动] {file_name} 下载失败：{error}")
        };
        let status_text = if ok {
            format!("{file_name} 下载完成，可点击「运行安装包」")
        } else {
            format!("下载失败：{error}")
        };
        DRIVER_DOWNLOADING.store(false, AtomicOrdering::SeqCst);
        let weak_done = weak.clone();
        let file_name_done = file_name.clone();
        let error_done = error.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(a) = weak_done.upgrade() else { return };
            let b = a.global::<DriverBridge>();
            b.set_items(driver_items_model(&entries_now, &dir_now));
            b.set_busy(false);
            b.set_active("".into());
            if ok {
                b.set_progress(1.0);
                b.set_progress_text(format!("{}（100%）", driver_format_size(bytes)).into());
            } else {
                b.set_progress(0.0);
                b.set_progress_text("".into());
            }
            b.set_status(status_text.into());
            if !lines.is_empty() {
                append_driver_log(&b, &lines);
            }
            append_driver_log(&b, &final_line);
            if auto_run {
                if let Some(store) = LOG_STORE.get() {
                    if ok {
                        push_log(
                            &weak_done,
                            store,
                            &format!("[云端驱动] {file_name_done} 下载完成，正在启动安装程序…"),
                            1,
                        );
                    } else {
                        push_log(
                            &weak_done,
                            store,
                            &format!("[云端驱动] {file_name_done} 下载失败：{error_done}"),
                            3,
                        );
                    }
                }
                if ok {
                    run_cloud_driver_installer(weak_done.clone(), file_name_done);
                }
            }
        });
    });
}

/// 以管理员身份启动已下载的驱动安装包（驱动安装需要 UAC 提权）。
fn run_cloud_driver_installer(weak: slint::Weak<AppWindow>, name: String) {
    let Some(a) = weak.upgrade() else { return };
    let b = a.global::<DriverBridge>();
    let Some(safe_name) = safe_driver_name(&name) else {
        append_driver_log(&b, "[驱动] 启动失败：驱动文件名非法，已拒绝");
        b.set_status("驱动文件名非法".into());
        if let Some(store) = LOG_STORE.get() {
            push_log(&weak, store, "[云端驱动] 启动失败：驱动文件名非法，已拒绝", 3);
        }
        return;
    };
    let path = drivers_cache_dir().join(&safe_name);
    if !path.is_file() {
        append_driver_log(&b, &format!("[驱动] 请先下载 {safe_name}，再运行安装包"));
        b.set_status("请先下载驱动安装包".into());
        if let Some(store) = LOG_STORE.get() {
            push_log(&weak, store, &format!("[云端驱动] 未找到安装包 {safe_name}，请稍后重试"), 3);
        }
        return;
    }
    let escaped = path.to_string_lossy().replace('\'', "''");
    let script = format!("Start-Process -FilePath '{escaped}' -Verb RunAs");
    let mut cmd = std::process::Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script]);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    match cmd.spawn() {
        Ok(_) => {
            append_driver_log(
                &b,
                &format!(
                    "[驱动] 已启动安装程序：{}（如系统弹出权限确认，请点「是」）",
                    path.display()
                ),
            );
            b.set_status("已启动驱动安装程序，请按安装向导完成安装".into());
            if let Some(store) = LOG_STORE.get() {
                push_log(
                    &weak,
                    store,
                    &format!("[云端驱动] 已打开驱动安装程序：{safe_name}（如系统弹出权限确认，请点「是」）"),
                    1,
                );
            }
        }
        Err(e) => {
            append_driver_log(&b, &format!("[驱动] 启动安装程序失败：{e}"));
            b.set_status("启动安装程序失败".into());
            if let Some(store) = LOG_STORE.get() {
                push_log(&weak, store, &format!("[云端驱动] 启动安装程序失败：{e}"), 3);
            }
        }
    }
}

/// 辅助功能「云端驱动」一键直装（2027-01-01 用户要求：不再打开云端驱动页面，
/// 点击后直接获取云端驱动清单 → 没下载就下载到缓存目录 → 以管理员身份拉起安装包）。
fn install_cloud_driver_direct(weak: slint::Weak<AppWindow>) {
    use std::sync::atomic::Ordering as AtomicOrdering;
    if DRIVER_DOWNLOADING.load(AtomicOrdering::SeqCst) || DRIVER_FETCHING.swap(true, AtomicOrdering::SeqCst) {
        if let Some(store) = LOG_STORE.get() {
            push_log(&weak, store, "[云端驱动] 驱动正在下载或准备中，请稍候…", 0);
        }
        return;
    }
    if let Some(store) = LOG_STORE.get() {
        push_log(&weak, store, "[云端驱动] 正在获取云端驱动列表…", 0);
    }
    let base = kun_app::config::client_config::server_url();
    std::thread::spawn(move || {
        let (ok, doc) = api_request("GET", "/api/v2/packages/drivers", None);
        let entries = if ok { parse_cloud_drivers(&doc, &base) } else { Vec::new() };
        if let Some(g) = CLOUD_DRIVERS.get() {
            if let Ok(mut g) = g.lock() {
                *g = entries.clone();
            }
        }
        let err_msg = doc.get("message").and_then(Value::as_str).unwrap_or("").to_string();
        // 云端驱动列表目前只有「刷机驱动（第一次刷机必须安装）.exe」一个条目；优先选名字带「驱动」的，
        // 否则取第一个，避免以后列表里多出文件时选错。
        let chosen = entries
            .iter()
            .find(|e| e.name.contains("驱动") || e.name.to_ascii_lowercase().ends_with(".exe"))
            .or_else(|| entries.first())
            .cloned();
        let _ = slint::invoke_from_event_loop(move || {
            DRIVER_FETCHING.store(false, AtomicOrdering::SeqCst);
            let Some(entry) = chosen else {
                let why = if err_msg.is_empty() { "网络未响应或云端驱动列表为空".to_string() } else { err_msg };
                if let Some(store) = LOG_STORE.get() {
                    push_log(&weak, store, &format!("[云端驱动] 获取驱动列表失败：{why}"), 3);
                }
                return;
            };
            let Some(name) = safe_driver_name(&entry.name) else {
                if let Some(store) = LOG_STORE.get() {
                    push_log(&weak, store, "[云端驱动] 驱动文件名非法，已拒绝", 3);
                }
                return;
            };
            let dir = drivers_cache_dir();
            let _ = std::fs::create_dir_all(&dir);
            if driver_is_downloaded(&dir, &entry) {
                if let Some(store) = LOG_STORE.get() {
                    push_log(&weak, store, &format!("[云端驱动] {name} 已下载，直接启动安装程序…"), 1);
                }
                run_cloud_driver_installer(weak, name);
            } else {
                if let Some(store) = LOG_STORE.get() {
                    push_log(
                        &weak,
                        store,
                        &format!("[云端驱动] 开始下载 {name}（{}）…", driver_format_size(entry.size)),
                        0,
                    );
                }
                download_cloud_driver(weak, entry.url.clone(), true);
            }
        });
    });
}

fn open_drivers_dir(weak: slint::Weak<AppWindow>) {
    let dir = drivers_cache_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Some(a) = weak.upgrade() {
        let b = a.global::<DriverBridge>();
        b.set_download_dir(dir.to_string_lossy().to_string().into());
    }
    let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
}

/// 一键上传日志（2026-12-31 改）：把 logs 目录下最近的日志**一次打包**上传
///（优先当天会话日志，最多 5 个文件、合计 ≤ 7.5 MB），服务端再按账号自动归并成同一份日志包。
/// 之前一次只传当天一个文件，用户排查问题要反复点很多次，控制台里一个用户也被拆成好几条。
///
/// 2026-12-22 用户反馈「上传日志 官网控制台要能看到整个日志」：
/// 旧实现只取内存里最后 96KB（`tail_within_bytes`），更早的记录根本传不上去；
/// 内存日志面板还只保留最近 2000 条。现在优先上传磁盘上当天的完整会话日志
/// `logs/session-YYYYMMDD.log`（`push_log` 每行同步追加，包含界面之外的完整历史），
/// 文件不存在时退回内存日志全量；两者都不再截断。
fn upload_session_logs() -> (String, String) {
    let token = match AUTH_TOKEN.get().and_then(|g| g.lock().ok()).and_then(|g| g.clone()) {
        Some(t) => t,
        None => return ("上传失败".into(), "请先登录后再上传日志".into()),
    };
    let logs_dir = kun_app::config::paths::combine("logs");
    let today = format!("session-{}.log", Local::now().format("%Y%m%d"));
    let mut found: Vec<(std::time::SystemTime, std::path::PathBuf)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&logs_dir) {
        for ent in rd.filter_map(Result::ok) {
            let p = ent.path();
            if !p.is_file() { continue; }
            let name = match p.file_name().and_then(|s| s.to_str()) {
                Some(n) => n.to_string(),
                None => continue,
            };
            if !name.to_ascii_lowercase().ends_with(".log") { continue; }
            if !kun_app::diag_extra::valid_log_file_name(&name) { continue; }
            let meta = match std::fs::metadata(&p) { Ok(m) => m, Err(_) => continue };
            if meta.len() == 0
                || meta.len() > kun_app::diag_extra::LOG_UPLOAD_MAX_SINGLE_BYTES as u64
            {
                continue;
            }
            let mtime = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            found.push((mtime, p));
        }
    }
    // 当天会话日志排最前，其余按修改时间从新到旧
    found.sort_by(|a, b| {
        let an = a.1.file_name().and_then(|s| s.to_str()).unwrap_or("");
        let bn = b.1.file_name().and_then(|s| s.to_str()).unwrap_or("");
        (bn == today).cmp(&(an == today)).then_with(|| b.0.cmp(&a.0))
    });
    let mut paths: Vec<std::path::PathBuf> = Vec::new();
    let mut total: u64 = 0;
    for (_t, p) in found {
        if paths.len() >= kun_app::diag_extra::LOG_UPLOAD_MAX_FILES { break; }
        let len = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        if len == 0 { continue; }
        // 合计留余量，别撞服务端 8MB 上限
        if total + len > 7_500_000 { continue; }
        total += len;
        paths.push(p);
    }
    if paths.is_empty() {
        // 磁盘上没有可用日志 → 退回内存日志全量
        let lines = LOG_STORE.get().and_then(|m| m.lock().ok()).map(|g| g.clone()).unwrap_or_default();
        let text = lines
            .iter()
            .map(|l| format!("{} [{}] {}", l.time.to_string(), l.level, l.text.to_string()))
            .collect::<Vec<_>>()
            .join("\n");
        let path = std::env::temp_dir().join(format!("kunclient-session-{}.log", std::process::id()));
        if let Err(e) = std::fs::write(&path, text.as_bytes()) {
            return ("上传失败".into(), format!("写入临时日志失败：{e}"));
        }
        total = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        paths.push(path);
    }
    let size_text = if total >= 1024 * 1024 {
        format!("{:.1} MB", total as f64 / 1048576.0)
    } else {
        format!("{:.1} KB", total as f64 / 1024.0)
    };
    let names: Vec<String> = paths
        .iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    let base = kun_app::config::client_config::server_url();
    match kun_app::diag_extra::upload_log_files(
        &base,
        Some(&token),
        &paths,
        env!("CARGO_PKG_VERSION"),
        "客户端会话日志（一次打包，服务端按账号自动归并）",
    ) {
        Ok(msg) => (
            "日志已上传".into(),
            format!("{msg}\n本次打包 {} 个文件（{size_text}）：{}", names.len(), names.join("、")),
        ),
        Err(e) => ("上传失败".into(), e),
    }
}

/// 最小环境上报：默认关闭，只有设置 KUN_ENV_REPORT=1 才发包；不采集路径/用户/IP/指纹。
fn environment_report() -> (String, String) {
    if !kun_app::env_report::enabled() {
        return ("环境上报未开启".into(), "KUN_ENV_REPORT≠1，按隐私口径不采集、不上报".into());
    }
    let token = AUTH_TOKEN.get().and_then(|g| g.lock().ok()).and_then(|g| g.clone());
    if kun_app::env_report::report_basic_with_token(env!("CARGO_PKG_VERSION"), token.as_deref()) {
        ("环境上报成功".into(), "仅上报 OS / 架构 / 应用版本（默认关闭）".into())
    } else {
        ("环境上报失败".into(), "挑战获取或上报失败，请检查网络/登录态".into())
    }
}

// ═══════════════════════════════════════════════════════════════════════════
//  菜单动作（`m:` 前缀）
//
//  两类语义：
//    · 快动作（adb/fastboot/打开窗口）→ 同步执行，直接回状态；
//    · 串口动作（EDL 维护）→ 立刻回「已提交」，由后台线程跑并把日志逐行写进
//      操作日志（`edl_job::spawn`）。UI 线程绝不能被串口阻塞。
// ═══════════════════════════════════════════════════════════════════════════

/// 把当前 UI 参数同步进上下文（每次菜单动作前调用）。
fn menu_ctx() -> WorkbenchCtx {
    ctx()
}

/// 当前动作该用的 Firehose 引导：上下文里手选的优先，否则从资料目录自动发现。
fn resolve_programmer(context: &WorkbenchCtx) -> Option<String> {
    if !context.programmer.is_empty() && std::path::Path::new(&context.programmer).is_file() {
        return Some(context.programmer.clone());
    }
    if !context.dir.is_empty() {
        return edl_job::find_programmer(&context.dir);
    }
    None
}

// ── 云端引导下载闸门：「先下载引导 → 再发引导」 ────────────────────────────
//
// 2026-12-19 真机日志（beta-19.13）：选完云端引导「欧加 · 8Gen3」马上点「连接并读分区」，
// 此时 3 个文件刚下到 1/3，WORKBENCH_CTX.programmer 还是空的 → 直接报
// 「缺少引导：请先在左侧资料目录双击选择固件包目录」，用户只能等下完再点第二次。
// 现在：云端引导下载进行中时，EDL 动作先排队登记，等下载成功完成后自动继续执行。

#[derive(Default)]
struct CloudLoaderDownloadState {
    /// 正在下载的云端引导显示名（None = 空闲）。
    active: Option<String>,
    /// 最近一次下载是否成功（等待方醒来后据此决定继续还是放弃）。
    last_ok: Option<bool>,
}

struct CloudLoaderGate {
    inner: Mutex<CloudLoaderDownloadState>,
    cv: std::sync::Condvar,
}

static CLOUD_LOADER_GATE: OnceLock<CloudLoaderGate> = OnceLock::new();

fn cloud_loader_gate() -> &'static CloudLoaderGate {
    CLOUD_LOADER_GATE.get_or_init(|| CloudLoaderGate {
        inner: Mutex::new(CloudLoaderDownloadState::default()),
        cv: std::sync::Condvar::new(),
    })
}

fn cloud_loader_begin(label: &str) {
    let gate = cloud_loader_gate();
    let mut st = gate.inner.lock().unwrap_or_else(|e| e.into_inner());
    st.active = Some(label.to_string());
}

fn cloud_loader_finish(ok: bool) {
    let gate = cloud_loader_gate();
    let mut st = gate.inner.lock().unwrap_or_else(|e| e.into_inner());
    st.active = None;
    st.last_ok = Some(ok);
    gate.cv.notify_all();
}

/// 正在下载的云端引导显示名；空闲返回 None。
fn cloud_loader_downloading() -> Option<String> {
    let gate = cloud_loader_gate();
    let st = gate.inner.lock().unwrap_or_else(|e| e.into_inner());
    st.active.clone()
}

/// 等云端引导下载结束（最多 `timeout`），返回下载是否成功；已经空闲时直接返回最近一次结果。
fn wait_cloud_loader_download(timeout: std::time::Duration) -> bool {
    let gate = cloud_loader_gate();
    let deadline = std::time::Instant::now() + timeout;
    let mut st = gate.inner.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if st.active.is_none() {
            return st.last_ok.unwrap_or(false);
        }
        let Some(remain) = deadline.checked_duration_since(std::time::Instant::now()) else {
            return false;
        };
        let (g, res) = gate.cv.wait_timeout(st, remain).unwrap_or_else(|e| e.into_inner());
        st = g;
        if res.timed_out() && st.active.is_some() {
            return false;
        }
    }
}

/// 下载线程的闸门守卫：无论正常结束、提前 return 还是 panic，Drop 都会清掉「下载中」
/// 并唤醒等待中的 EDL 动作。
struct CloudLoaderDownloadGuard {
    ok: bool,
}

impl CloudLoaderDownloadGuard {
    fn start(label: &str) -> Self {
        cloud_loader_begin(label);
        Self { ok: false }
    }
    fn mark_ok(&mut self) {
        self.ok = true;
    }
}

impl Drop for CloudLoaderDownloadGuard {
    fn drop(&mut self) {
        cloud_loader_finish(self.ok);
    }
}

/// 等云端引导下载完成后要自动补发的 EDL 动作。
struct PendingCloudEdl {
    label: String,
    sub: String,
    extra: Vec<String>,
}

static PENDING_CLOUD_EDL: OnceLock<Mutex<Option<PendingCloudEdl>>> = OnceLock::new();
static CLOUD_WAITER_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn pending_cloud_edl() -> &'static Mutex<Option<PendingCloudEdl>> {
    PENDING_CLOUD_EDL.get_or_init(|| Mutex::new(None))
}

/// 云端引导还在下载：不直接报「缺少引导」，而是登记这笔动作，等下载完成后自动继续
/// （先下载引导 → 再发引导）。连续点击只保留最后一次动作。
fn defer_until_cloud_loader_ready(
    label: &str,
    sub: &str,
    extra: Vec<String>,
    loading: &str,
) -> (String, String) {
    if let Some(sink) = ui_sink() {
        sink.log(
            &format!("云端引导「{loading}」还在下载，完成后会自动继续…"),
            2,
        );
    }
    let spawn = {
        let mut q = pending_cloud_edl().lock().unwrap_or_else(|e| e.into_inner());
        *q = Some(PendingCloudEdl {
            label: label.to_string(),
            sub: sub.to_string(),
            extra,
        });
        let already = CLOUD_WAITER_ACTIVE.load(std::sync::atomic::Ordering::SeqCst);
        if !already {
            CLOUD_WAITER_ACTIVE.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        !already
    };
    if spawn {
        std::thread::spawn(cloud_edl_waiter_loop);
    }
    (
        "等待云端引导下载".to_string(),
        format!("云端引导「{loading}」正在下载，下载完成后会自动继续"),
    )
}

fn cloud_edl_waiter_loop() {
    loop {
        let ok = wait_cloud_loader_download(std::time::Duration::from_secs(600));
        let pending = {
            let mut q = pending_cloud_edl().lock().unwrap_or_else(|e| e.into_inner());
            match q.take() {
                Some(p) => p,
                None => {
                    // 队列为空：在同一把锁里清「等待中」标志 → 之后落进来的新动作会自己再起线程。
                    CLOUD_WAITER_ACTIVE.store(false, std::sync::atomic::Ordering::SeqCst);
                    return;
                }
            }
        };
        if !ok {
            if let Some(sink) = ui_sink() {
                sink.log(
                    "云端引导下载失败，本次操作已取消，请重新选择云端引导后再试",
                    3,
                );
                sink.set_status("还没有完成（云端引导下载失败）".into());
            }
            continue;
        }
        // 回到 UI 线程再走一遍 submit_edl（它要读写界面状态：VIP 三件套、引导路径等）。
        let _ = slint::invoke_from_event_loop(move || {
            let _ = submit_edl(&pending.label, &pending.sub, pending.extra);
        });
    }
}

/// EDL 维护动作的公共入口：组参数 → 后台线程执行。
fn submit_edl(label: &str, sub: &str, mut extra: Vec<String>) -> (String, String) {
    let Some(state) = EDL_STATE.get() else {
        return ("设备还没有准备好".into(), "请重启软件后再试".into());
    };
    let Some(sink) = ui_sink() else {
        return ("界面还没有准备好".into(), "请重启软件后再试".into());
    };
    let context = menu_ctx();
    if sub != "ports" && sub != "reset" {
        // 云端引导还在下载：先下载引导 → 再发引导（不要半路报「缺少引导」让用户再点一次）。
        // 已经选了本地固件包目录的走本地流程，不拦。
        if let Some(loading) = cloud_loader_downloading() {
            if resolve_programmer(&context).is_none() || context.dir.is_empty() {
                return defer_until_cloud_loader_ready(label, sub, extra, &loading);
            }
        }
        let Some(programmer) = resolve_programmer(&context) else {
            let message = if context.dir.is_empty() {
                "还没有选择固件：请在左侧「资料目录」选择固件文件夹，或在上方「云端引导」里选择机型"
            } else {
                "这个文件夹里没找到引导文件，请点「选引导」手动选择"
            };
            sink.log(&format!("✗ {message}"), 3);
            return ("缺少引导文件".to_string(), message.to_string());
        };
        // VIP 兜底（2026-12-19）：界面状态里还没有 Digest/Sign 时，拿解析到的引导文件
        // 现场再自动识别一次并写回界面。之前只有「选择引导」会识别 —— 自动选择固件包、
        // 选择资料或重启恢复后直接刷写，都不会带 VIP，发送引导后 configure 被设备拒绝
        //（`Only nop and sig tag can be recevied before authentication`）。
        if discovered_vip().is_none() && discovered_xiaomi_signature().is_none() {
            if let Some(pkg) = vip_discover::detect_for_programmer(&programmer) {
                if let Some(w) = APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade()) {
                    install_vip_state(&w.as_weak(), Some(&pkg));
                }
                sink.log("已识别到专用签名，刷写时会自动使用", 1);
            }
        }
        extra.push("--programmer".into());
        extra.push(programmer);
    }
    if !context.port.is_empty() && context.port != "串口" {
        extra.push("--port".into());
        extra.push(context.port.clone());
    }
    if context.storage.eq_ignore_ascii_case("emmc") {
        extra.push("--storage".into());
        extra.push("emmc".into());
    }
    // 🔴 LUN 选择已移除（2026-12-13 用户反馈）：读分区表要**全部 LUN**。
    //    只对破坏性动作保留显式 LUN（安全：擦/写必须精确指定）；
    //    读类动作不带 --lun，CLI 默认遍历全部 LUN 并合并分区表。
    if matches!(sub, "erase-part" | "format-disk" | "erase-lun" | "write-gpt") {
        extra.push("--lun".into());
        extra.push(context.lun.to_string());
    }
    // 🔴 VIP 认证材料必须**自动**带上：只要自动发现过 Digest/Sign，
    //    每个 EDL 动作都带 —— 否则 configure 在未认证状态下被设备拒绝
    //    （`Only nop and sig tag can be recevied before authentication`）。
    if let Some((digest, sign)) = discovered_vip() {
        extra.push("--vip-digest".into());
        extra.push(digest);
        extra.push("--vip-sign".into());
        extra.push(sign);
    } else if let Some(sig_path) = discovered_xiaomi_signature() {
        // 授权弹窗「小米自定义」：把用户签名的临时文件交给 CLI 做 <sig> 认证。
        extra.push("--xiaomi-sign".into());
        extra.push(sig_path);
    }
    // 擦/写/清零类必须显式确认：菜单那边已经做过一次内联二次确认，
    // 这里的 --yes 是第二道闸（CLI 侧也会再校验一次）。
    if matches!(
        sub,
        "flash"
            | "erase-part"
            | "format-disk"
            | "erase-lun"
            | "write-gpt"
            | "clear-bcb"
            | "reboot-to"
            | "factory-reset"
            | "oem-unlock"
    ) {
        extra.push("--yes".into());
    }
    // 读分区表：让 CLI 把全部 LUN 的解析结果落盘一份（`last-gpt.json`）。
    // 任务结束后 UI 会重放这份文件兜底回填表格 —— 事件流丢了也不会空表。
    if sub == "read-gpt" && !extra.iter().any(|a| a == "--gpt-json") {
        extra.push("--gpt-json".into());
        extra.push(gpt_report_path().to_string_lossy().into_owned());
    }
    match edl_job::spawn(state, sink.clone(), label, sub, extra) {
        Ok(()) => ("已开始".to_string(), format!("{label} 已开始，请稍候…")),
        Err(e) => {
            sink.log(&format!("✗ {e}"), 3);
            (format!("没有启动：{e}"), e)
        }
    }
}

/// 读取自动发现的 VIP 材料（BackendBridge 里存着）。
///
/// 来源：选择引导文件时 vip_discover 扫描目录自动填进去的。这里只是把它交给每个 EDL 动作。
fn discovered_vip() -> Option<(String, String)> {
    let w = APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade())?;
    let b = w.global::<BackendBridge>();
    let digest = b.get_vip_digest().to_string();
    let sign = b.get_vip_sign().to_string();
    if digest.is_empty() || sign.is_empty() {
        return None;
    }
    Some((digest, sign))
}

/// 授权弹窗「小米自定义」写入的 256 字节签名文件路径（digest 为空、sign 非空、已标记检测）。
fn discovered_xiaomi_signature() -> Option<String> {
    let w = APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade())?;
    let b = w.global::<BackendBridge>();
    if !b.get_vip_detected() {
        return None;
    }
    if !b.get_vip_digest().is_empty() {
        return None;
    }
    let sign = b.get_vip_sign().to_string();
    if sign.is_empty() {
        None
    } else {
        Some(sign)
    }
}

/// 把 VIP 自动识别结果写进界面状态（`None` = 关闭 VIP 并清掉上一次残留的 Digest/Sign）。
///
/// 统一入口：启动恢复引导、自动选择/选择资料、选择引导、刷写前兜底都走这里，
/// 避免「只有手动点选引导才识别 VIP」——那样自动选固件包/重启后第一次刷写
/// 发送引导时不会带 Digest/Sign，设备直接回
/// `Only nop and sig tag can be recevied before authentication`。
/// 返回写入前界面是否处于「VIP 已就绪」（调用方据此决定要不要写「已关闭」日志）。
fn install_vip_state(weak: &slint::Weak<AppWindow>, pkg: Option<&vip_discover::VipPackage>) -> bool {
    let Some(a) = weak.upgrade() else { return false; };
    let b = a.global::<BackendBridge>();
    let had = b.get_vip_detected();
    match pkg {
        Some(p) => {
            b.set_vip_digest(p.digest.clone().into());
            b.set_vip_sign(p.sign.clone().into());
            b.set_vip_detected(true);
        }
        None => {
            b.set_vip_digest("".into());
            b.set_vip_sign("".into());
            b.set_vip_detected(false);
        }
    }
    had
}

/// 从固件包目录自动识别 OPPO / 一加 VIP 三件套
///（对齐 C++ `MainWindow::loadFirmwareXml` 里的 `OplusVipSession::discoverPackage`）：
///   · XML 在 `IMAGES` 子目录里时，包根目录是上一级；根目录没凑齐再回退 XML 所在目录；
///   · 必须真的同时存在 Programmer + Digest + Sign 才算 VIP 包，不依赖路径里带 oppo 字样。
fn detect_vip_for_firmware_dir(xml_dir: &str) -> Option<vip_discover::VipPackage> {
    let dir = std::path::Path::new(xml_dir);
    if dir.as_os_str().is_empty() {
        return None;
    }
    let is_images = dir
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.eq_ignore_ascii_case("IMAGES"))
        .unwrap_or(false);
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if is_images {
        if let Some(parent) = dir.parent() {
            candidates.push(parent.to_path_buf());
        }
    }
    candidates.push(dir.to_path_buf());
    for c in candidates {
        if let Some(pkg) = vip_discover::discover(&c, None, true) {
            return Some(pkg);
        }
    }
    None
}

/// 写一条「已自动识别 OPPO/一加 VIP 包」的操作日志（只报结论，不再列 Digest / Sign 文件名）。
fn log_vip_detected(weak: &slint::Weak<AppWindow>, store: &LogStore, prefix: &str, _pkg: &vip_discover::VipPackage) {
    push_log(
        weak,
        store,
        &format!("{prefix}：已识别 OPPO/一加 VIP 包，刷写时会自动使用对应签名"),
        1,
    );
}

// ── 云端引导库（EDL 工作台「云端引导」下拉） ─────────────────────────────

/// 云端引导下拉第一项「自选引导」的固定值：选中它 = 自由选择本地引导文件（默认模式）。
const MANUAL_LOADER_VALUE: &str = "__manual__";

/// 切回「自选引导」模式：上方引导框恢复可手动选择（本地选文件 / 自动选择后调用）。
fn enter_manual_loader_mode(app: &AppWindow) {
    let cb = app.global::<CloudBridge>();
    if cb.get_loader_selected() != MANUAL_LOADER_VALUE || !cb.get_loader_label().is_empty() {
        cb.set_loader_selected(MANUAL_LOADER_VALUE.into());
        cb.set_loader_label("".into());
    }
}

/// 把云端引导库铺进下拉：第一项固定「自选引导」，其余按品牌分组（分组头不可点），
/// 条目 `value` = 服务端条目 name。
/// 选中高亮由 Slint 侧用 `CloudBridge.loader-selected` 现算，切换选中时不重建列表。
fn build_cloud_loader_rows(entries: &[cloud_loaders::CloudLoader]) -> Vec<LoaderOption> {
    let mut rows: Vec<LoaderOption> = Vec::new();
    // 用户要求：云端引导下拉最上面加「自选引导」——选它时上方引导框可自由选择本地文件。
    rows.push(LoaderOption {
        label: "自选引导（自由选择本地引导文件）".into(),
        value: MANUAL_LOADER_VALUE.into(),
        header: false,
    });
    if entries.is_empty() {
        rows.push(LoaderOption {
            label: "── 云端引导库暂无数据（检查网络后重启软件）──".into(),
            value: "".into(),
            header: true,
        });
    } else {
        rows.push(LoaderOption {
            label: "── 云端引导库 ──".into(),
            value: "".into(),
            header: true,
        });
    }
    let mut i = 0usize;
    while i < entries.len() {
        let brand = entries[i].brand.clone();
        let mut j = i;
        while j < entries.len() && entries[j].brand == brand {
            j += 1;
        }
        rows.push(LoaderOption {
            label: format!("── {}（{}）──", brand, j - i).into(),
            value: "".into(),
            header: true,
        });
        for e in &entries[i..j] {
            rows.push(LoaderOption {
                label: e.display_model().into(),
                value: e.name.clone().into(),
                header: false,
            });
        }
        i = j;
    }
    rows
}

fn apply_cloud_loader_model(app: &AppWindow, entries: &[cloud_loaders::CloudLoader]) {
    let rows = build_cloud_loader_rows(entries);
    app.global::<CloudBridge>()
        .set_loader_options(ModelRc::new(VecModel::from(rows)));
}

/// 后台刷新云端引导库索引（匿名接口，不依赖登录态；成功写本机缓存，失败保留缓存）。
fn refresh_cloud_loaders_async(weak: slint::Weak<AppWindow>, store: LogStore) {
    std::thread::spawn(move || {
        push_log(&weak, &store, "正在刷新云端引导…", 0);
        let base = kun_app::config::client_config::server_url();
        match cloud_loaders::fetch_index(&base) {
            Ok(entries) => {
                cloud_loaders::save_cache(&entries);
                let count = entries.len();
                if let Some(slot) = CLOUD_LOADERS.get() {
                    if let Ok(mut g) = slot.lock() {
                        *g = entries.clone();
                    }
                }
                let weak_ui = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(a) = weak_ui.upgrade() {
                        apply_cloud_loader_model(&a, &entries);
                    }
                });
                push_log(
                    &weak,
                    &store,
                    &format!("云端引导已更新：共 {count} 条"),
                    1,
                );
            }
            Err(err) => {
                push_log(
                    &weak,
                    &store,
                    &format!("云端引导刷新失败：{err}（继续使用上次的列表）"),
                    2,
                );
            }
        }
    });
}

/// 云端引导下拉选中 → 后台下载整套引导 → 写回引导路径 + 自动识别 OPPO VIP / 多镜像清单。
fn wire_cloud_loader_bridge(app: &AppWindow, log_store: LogStore) {
    let weak = app.as_weak();
    let store = log_store;
    app.global::<CloudBridge>().on_loader_pick(move |value| {
        let name = value.to_string();
        // 选中最上面的「自选引导」：恢复手动选择本地引导文件（不下载任何东西）。
        if name == MANUAL_LOADER_VALUE {
            if let Some(a) = weak.upgrade() {
                let cb = a.global::<CloudBridge>();
                if cb.get_loader_busy() {
                    return;
                }
                cb.set_loader_selected(MANUAL_LOADER_VALUE.into());
                cb.set_loader_label("".into());
            }
            push_log(
                &weak,
                &store,
                "已切换为自选引导：双击上方引导框可选择本地引导文件（支持多选）",
                2,
            );
            return;
        }
        if name.is_empty() {
            return;
        }
        let entry = CLOUD_LOADERS
            .get()
            .and_then(|m| m.lock().ok())
            .and_then(|g| g.iter().find(|e| e.name == name).cloned());
        let Some(entry) = entry else {
            push_log(&weak, &store, "找不到这个云端引导，请重启软件后重试", 3);
            return;
        };
        let Some(a) = weak.upgrade() else { return };
        let cb = a.global::<CloudBridge>();
        if cb.get_loader_busy() {
            return;
        }
        let prev_label = cb.get_loader_label().to_string();
        let prev_selected = cb.get_loader_selected().to_string();
        let had_vip_before = a.global::<BackendBridge>().get_vip_detected();
        cb.set_loader_busy(true);
        cb.set_loader_label(entry.label().into());
        cb.set_loader_progress(0.0);
        cb.set_loader_progress_text("".into());
        drop(a);

        // 先下载引导 → 再发引导：下载期间用户点「连接并读分区」等 EDL 动作会等这里完成再自动继续。
        let mut dl_guard = CloudLoaderDownloadGuard::start(&entry.label());
        push_log(
            &weak,
            &store,
            &format!(
                "正在下载云端引导：{}（{:.1} MB）",
                entry.label(),
                entry.total_bytes() as f64 / 1048576.0
            ),
            1,
        );
        let weak_done = weak.clone();
        let store_done = store.clone();
        let entry_done = entry.clone();
        let weak_progress = weak.clone();
        std::thread::spawn(move || {
            let base = kun_app::config::client_config::server_url();
            let mut last_reported = usize::MAX;
            // 进度条节流：下载线程按 ~120ms 汇总上报，这里再按「百分比变化且间隔 ≥80ms，
            // 或文件数变化/收尾」才投递到 UI 线程，避免事件队列被刷爆。
            let mut last_emit = std::time::Instant::now() - std::time::Duration::from_secs(1);
            let mut last_pct: i32 = -1;
            let mut last_files: usize = usize::MAX;
            let result = cloud_loaders::download_package_with_progress(
                &base,
                &entry_done,
                |idx, total, _fname| {
                    if idx != last_reported {
                        last_reported = idx;
                        push_log(
                            &weak_done,
                            &store_done,
                            &format!("已下载 {}/{} 个文件", idx + 1, total),
                            1,
                        );
                    }
                },
                |p| {
                    let pct = (p.fraction() * 100.0).round().clamp(0.0, 100.0) as i32;
                    let now = std::time::Instant::now();
                    let finished = p.files_total > 0 && p.files_done >= p.files_total;
                    let unchanged = pct == last_pct && p.files_done == last_files;
                    let too_soon = now.duration_since(last_emit).as_millis() < 80;
                    if unchanged && too_soon {
                        return;
                    }
                    if too_soon && !finished {
                        return;
                    }
                    last_pct = pct;
                    last_files = p.files_done;
                    last_emit = now;
                    let frac = p.fraction();
                    let text = format!("{}/{} · {}%", p.files_done, p.files_total, pct);
                    let w = weak_progress.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(a) = w.upgrade() {
                            let cb = a.global::<CloudBridge>();
                            cb.set_loader_progress(frac);
                            cb.set_loader_progress_text(text.into());
                        }
                    });
                },
            );
            match result {
                Ok(main_path) => {
                    let path_str = main_path.to_string_lossy().into_owned();
                    if let Some(m) = WORKBENCH_CTX.get() {
                        if let Ok(mut c) = m.lock() {
                            c.programmer = path_str.clone();
                        }
                    }
                    save_workbench_paths();
                    // VIP / 多镜像清单识别都是本地文件读取，后台线程先算好再回 UI 线程写状态
                    let vip = vip_discover::detect_for_programmer(&path_str);
                    let is_xml = kun_app::sahara_programmer::is_programmer_xml(&main_path);
                    let xml_msg = if is_xml {
                        match kun_app::sahara_programmer::load(&main_path) {
                            Ok(manifest) => Some((
                                format!(
                                    "已识别多镜像引导文件：包含 {} 个镜像",
                                    manifest.images.len()
                                ),
                                1,
                            )),
                            Err(err) => Some((format!("引导文件校验失败：{}", err.message), 3)),
                        }
                    } else {
                        None
                    };
                    let label = entry_done.label();
                    let label_for_ui = label.clone();
                    let entry_name = entry_done.name.clone();
                    let path_for_ui = path_str.clone();
                    let vip_for_ui = vip.clone();
                    let weak_ui = weak_done.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        let Some(a) = weak_ui.upgrade() else { return };
                        a.global::<BackendBridge>()
                            .set_programmer_path(path_for_ui.clone().into());
                        let cb = a.global::<CloudBridge>();
                        cb.set_loader_busy(false);
                        cb.set_loader_selected(entry_name.clone().into());
                        cb.set_loader_label(label_for_ui.clone().into());
                        cb.set_loader_progress(0.0);
                        cb.set_loader_progress_text("".into());
                        // VIP 状态写回界面（识别不到就关掉上一次残留的 Digest/Sign）
                        install_vip_state(&a.as_weak(), vip_for_ui.as_ref());
                    });
                    push_log(
                        &weak_done,
                        &store_done,
                        &format!("已选择云端引导：{}", label),
                        1,
                    );
                    record_non_edl_operation("下载云端引导", true, &format!("已下载：{label}"), "");
                    if let Some((msg, level)) = &xml_msg {
                        push_log(&weak_done, &store_done, msg, *level);
                    }
                    if let Some(pkg) = &vip {
                        log_vip_detected(&weak_done, &store_done, "自动识别", pkg);
                    } else if had_vip_before {
                        push_log(
                            &weak_done,
                            &store_done,
                            "当前引导不是 OPPO/一加 VIP 包，已关闭 VIP 签名",
                            2,
                        );
                    }
                    // 下载成功：Drop 时唤醒等待中的 EDL 动作，自动接着发送引导。
                    dl_guard.mark_ok();
                }
                Err(err) => {
                    let weak_ui = weak_done.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(a) = weak_ui.upgrade() {
                            let cb = a.global::<CloudBridge>();
                            cb.set_loader_busy(false);
                            cb.set_loader_selected(prev_selected.clone().into());
                            cb.set_loader_label(prev_label.clone().into());
                            cb.set_loader_progress(0.0);
                            cb.set_loader_progress_text("".into());
                        }
                    });
                    push_log(
                        &weak_done,
                        &store_done,
                        &format!("云端引导下载失败：{}", err),
                        3,
                    );
                    record_non_edl_operation("下载云端引导", false, &format!("下载失败：{err}"), "");
                }
            }
        });
    });
}
/// 同步执行一条 adb/fastboot 命令并把结果写进操作日志。
/// 把一条非 EDL 的刷机/维护操作也记进历史并上报服务器。
///
/// EDL 的动作走 `edl_job::record_history`（那里有完整的 sub/耗时），
/// 但 Fastboot 刷写、擦除、MTK 刷写不经过那条路径 —— 用户要求
/// 「所有操作记录均可回溯」，这些也必须记上。
fn record_non_edl_operation(operation: &str, ok: bool, message: &str, partitions: &str) {
    let ctx = ctx();
    let record = kun_app::diag::FlashRecord {
        time_ms: kun_app::billing_service::unix_now_ms(),
        operation: operation.to_string(),
        device: if ctx.port.is_empty() || ctx.port == "串口" {
            String::new()
        } else {
            ctx.port.clone()
        },
        package: ctx.dir.clone(),
        partitions: partitions.to_string(),
        success: ok,
        message: message.chars().take(2000).collect(),
        duration_ms: 0,
    };
    let _ = kun_app::diag::FlashHistory::new().append(record.clone());
    edl_job::report_flash_record_public(record);
}

/// 这条同步界面命令的结果是否算失败（用于刷机记录 success 字段）。
fn command_status_failed(status: &str) -> bool {
    [
        "失败", "错误", "缺少", "请先", "占位", "不可用", "未发现", "未选择", "已取消", "超时",
        "拒绝", "异常", "没有成功", "无法", "未找到", "没有发现", "不支持", "未检测到", "不存在",
    ]
    .iter()
    .any(|k| status.contains(k))
}

/// 这类同步命令是否要写进刷机记录（内部 UI 动作 / 已由专门链路记录的跳过）。
fn should_record_ui_command(command: &str, status: &str) -> bool {
    let cmd = command.trim();
    if cmd.is_empty() || cmd.contains(" && ") {
        return false;
    }
    // 取消 / 界面未就绪 / 没任务可停：不是一次实际功能操作
    if status.contains("已取消")
        || status.contains("界面未就绪")
        || status.contains("界面还没有准备好")
        || status.contains("设备还没有准备好")
        || status == "没有可停止的任务"
    {
        return false;
    }
    // 异步任务（EDL / MTK / 后台线程）真正结束时由各自链路记录最终结果，这里不记「已开始」
    if status.starts_with("已开始") || status.ends_with("：已开始") {
        return false;
    }
    if cmd.starts_with("placeholder:") || cmd.starts_with("m:unmapped:") {
        return false;
    }
    // 纯界面设置 / 弹窗状态 / 文件对话框 / 数据查询不算功能记录
    if cmd.starts_with("settings set")
        || cmd.starts_with("api ")
        || cmd.starts_with("history ")
        || cmd == "history"
        || matches!(cmd, "m:reset-selection" | "m:confirm-pending" | "m:open-settings" | "m:shortcut-list" | "m:verify-firmware")
        || cmd.starts_with("sys pick-file")
        || cmd.starts_with("sys pick-dir")
        || cmd.starts_with("sys open-url")
        || cmd.starts_with("sys open-dir")
        || cmd.starts_with("sys hash")
        || cmd.starts_with("sys untgz")
        || cmd == "ocdt pick-osig"
        || cmd == "ocdt clear-osig"
    {
        return false;
    }
    // 这两个处理函数内部已经带着分区明细记录，避免重复
    if matches!(cmd, "m:fb-flash-package" | "m:fb-erase-selected") {
        return false;
    }
    true
}

/// 统一记录一条界面命令（所有功能的刷机记录兜底出口）。
fn record_ui_command(command: &str, status: &str) {
    if !should_record_ui_command(command, status) {
        return;
    }
    let operation = plain_text::operation_name(command);
    let ok = !command_status_failed(status);
    record_non_edl_operation(&operation, ok, &plain_text::humanize(status), "");
}

fn ui_sink() -> Option<edl_job::UiSink> {
    let window = APP_WEAK
        .get()
        .and_then(|m| m.lock().ok())
        .and_then(|g| g.upgrade())?
        .as_weak();
    let lines = LOG_STORE.get()?.clone();
    Some(edl_job::UiSink { window, lines })
}

/// 把检测到的 9008 串口列表写进端口下拉（只在 UI 线程调用）。
///
/// 需求（2026-12-26）：端口下拉默认空白，**只有识别到 9008（QDLoader）串口才显示 COM 几**；
/// 非 9008 串口（COM1 通信端口等）已在 `edl_bridge::list_serial_ports` 过滤掉，传进来的是空列表。
/// · 列表没变：只在当前选中值已失效时纠正；
/// · 列表变了：真实 COM 口仍在线就保留用户手选；否则选第一个检测到的口；
///   若是新冒出来的 9008 口（如 COM3 刚插上），直接切过去；
/// · 没有 9008 串口：列表与选中值都清空 → 下拉显示空白。
fn apply_detected_ports(app: &AppWindow, ports: &[String]) {
    let bridge = app.global::<DeviceBridge>();
    let old_ports: Vec<String> = {
        use slint::Model as _;
        bridge.get_ports().iter().map(|p| p.to_string()).collect()
    };
    let current = bridge.get_port_value().to_string();
    let current_valid = !current.is_empty() && ports.iter().any(|p| p == &current);
    if old_ports == ports {
        if !current.is_empty() && !current_valid {
            let next = ports.first().cloned().unwrap_or_default();
            bridge.set_port_value(next.into());
        }
        return;
    }
    let model: Vec<slint::SharedString> = ports.iter().map(|p| p.as_str().into()).collect();
    bridge.set_ports(ModelRc::new(VecModel::from(model)));
    let first_is_new = ports
        .first()
        .map(|p| !old_ports.iter().any(|o| o == p))
        .unwrap_or(false);
    if !current_valid || first_is_new {
        let next = ports.first().cloned().unwrap_or_default();
        bridge.set_port_value(next.into());
    }
}

// ── MTK 端口锁定 ─────────────────────────────────────────────────────────────
// MTK 的端口就是一个普通串口（与 EDL 的 9008 串口同一套枚举/下拉），但天玑 1200
// 及以下机型在 BROM → Preloader → DA 之间会「跳端口」（Windows 重新绑定 usbser，
// 口号常常从 COM5 变成 COM7）。这里维护一个锁定的口：设备一跳口就按
// `kun_mtk::device::relock_mtk_port` 跟到同一台 MTK 设备的新口上。

fn mtk_locked_port_cell() -> &'static Mutex<String> {
    MTK_LOCKED_PORT.get_or_init(|| Mutex::new(String::new()))
}

fn mtk_locked_port() -> String {
    mtk_locked_port_cell().lock().map(|g| g.clone()).unwrap_or_default()
}

/// 记下锁定的 MTK 端口并返回它。
fn lock_mtk_port(selector: &str) -> String {
    if let Ok(mut g) = mtk_locked_port_cell().lock() {
        *g = selector.to_string();
    }
    selector.to_string()
}

fn mtk_ui_last_port_cell() -> &'static Mutex<String> {
    MTK_UI_LAST_PORT.get_or_init(|| Mutex::new(String::new()))
}

/// 把 MTK 串口列表 + 锁定口写进「串口」下拉（只在 UI 线程调用）。
///
/// 与 EDL 的 [`apply_detected_ports`] 共用同一个 `DeviceBridge.ports / port-value`：
/// MTK 模式的端口选择体验与 EDL 串口一致。差别是 MTK 这边由「锁端口」说了算：
/// 设备跳口（COMx → COMy）时锁定口跟着变、下拉选中值也跟着变；用户手动改选时以
/// 用户选择为准（改锁到用户选的口）。
fn apply_mtk_ports(app: &AppWindow, ports: &[String], locked: &str) {
    let bridge = app.global::<DeviceBridge>();
    let old_ports: Vec<String> = {
        use slint::Model as _;
        bridge.get_ports().iter().map(|p| p.to_string()).collect()
    };
    let current = bridge.get_port_value().to_string();
    let last_pushed = mtk_ui_last_port_cell().lock().map(|g| g.clone()).unwrap_or_default();
    let mut target = locked.to_string();
    // 下拉里的值既不是程序上次写的、也不是锁定的口 → 用户手动选了别的口，改锁到它。
    if !current.is_empty()
        && !current.eq_ignore_ascii_case(&last_pushed)
        && !current.eq_ignore_ascii_case(&target)
        && ports.iter().any(|p| p.eq_ignore_ascii_case(&current))
    {
        target = lock_mtk_port(&current);
    }
    if old_ports != ports {
        let model: Vec<slint::SharedString> = ports.iter().map(|p| p.as_str().into()).collect();
        bridge.set_ports(ModelRc::new(VecModel::from(model)));
    }
    if !current.eq_ignore_ascii_case(&target) {
        bridge.set_port_value(target.clone().into());
    }
    if let Ok(mut g) = mtk_ui_last_port_cell().lock() {
        *g = target;
    }
}

/// 任意线程都可调用：把锁定的 MTK 端口写回界面上的「串口」下拉。
fn publish_mtk_port_to_ui(selector: &str) {
    let sel = selector.to_string();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(app) = app_weak().and_then(|w| w.upgrade()) {
            let b = app.global::<DeviceBridge>();
            if b.get_port_value().to_string() != sel {
                b.set_port_value(sel.clone().into());
            }
            if let Ok(mut g) = mtk_ui_last_port_cell().lock() {
                *g = sel;
            }
        }
    });
}

/// MTK 模式后台轮询：扫描 MTK 串口、按锁定口径跟口，返回（下拉列表, 锁定口）。
fn mtk_scan_and_lock() -> (Vec<String>, String) {
    let devs = kun_mtk::device::scan_mtk_devices();
    let locked = mtk_locked_port();
    let mut next = locked.clone();
    match kun_mtk::device::relock_mtk_port(&locked, &devs) {
        kun_mtk::device::PortLock::Same(_) => {}
        kun_mtk::device::PortLock::Jumped { from, to } => {
            next = to.port_selector();
            if let Some(sink) = ui_sink() {
                sink.log(
                    &format!(
                        "锁端口：{from} 已不在，同一台 MTK 设备跳到了 {next}（{} 阶段），自动跟随",
                        to.stage.name()
                    ),
                    2,
                );
            }
        }
        kun_mtk::device::PortLock::New(d) => {
            next = d.port_selector();
            if let Some(sink) = ui_sink() {
                sink.log(&format!("端口已锁定：{next}（{} 阶段）", d.stage.name()), 1);
            }
        }
        kun_mtk::device::PortLock::Missing => {}
    }
    if !next.eq_ignore_ascii_case(&locked) {
        lock_mtk_port(&next);
    }
    let mut ports: Vec<String> = Vec::new();
    for d in &devs {
        let s = d.port_selector();
        if !s.is_empty() && !ports.iter().any(|p| p.eq_ignore_ascii_case(&s)) {
            ports.push(s);
        }
    }
    // 锁定的口暂时不在扫描结果里（跳口途中 / 掉线）也留在列表里，别让下拉闪空。
    if !next.is_empty() && !ports.iter().any(|p| p.eq_ignore_ascii_case(&next)) {
        ports.push(next.clone());
    }
    (ports, next)
}

/// 立即重新扫描 MTK 口并刷新下拉（「检测 MTK 端口」按钮 / 解析出新口后调用）。
fn refresh_mtk_ports_now() {
    let (ports, locked) = mtk_scan_and_lock();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(app) = app_weak().and_then(|w| w.upgrade()) {
            apply_mtk_ports(&app, &ports, &locked);
        }
    });
}

/// 后台轮询端口：
/// · MTK 模式：扫描 MTK 串口并按「端口锁定」口径跟口（0.6s 一次）；
/// · 其它模式：轮询 9008 串口（约 1.2s 一次），检测到 9008 口就显示成 COM 口，
///   拔掉自动清空；非 9008 串口不显示（保持空白）；不刷日志（手动点「扫描端口」才写日志）。
fn start_port_watcher(weak: slint::Weak<AppWindow>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(600));
        if ctx().mode == "MTK" {
            let (ports, locked) = mtk_scan_and_lock();
            let w = weak.clone();
            let sent = slint::invoke_from_event_loop(move || {
                if let Some(app) = w.upgrade() {
                    apply_mtk_ports(&app, &ports, &locked);
                }
            });
            if sent.is_err() {
                break;
            }
            continue;
        }
        let Ok(ports) = edl_bridge::list_serial_ports() else { continue };
        let w = weak.clone();
        let sent = slint::invoke_from_event_loop(move || {
            if let Some(app) = w.upgrade() {
                apply_detected_ports(&app, &ports);
            }
        });
        if sent.is_err() {
            break; // 事件循环已退出（窗口关闭）
        }
    });
}

/// 在用户选的父目录下建 `KunClient-回读-<时间戳>` 子目录（对齐 C++ chooseBackup）。
fn create_readback_dir(parent: &Path) -> Result<std::path::PathBuf, String> {
    let base = format!("KunClient-回读-{}", Local::now().format("%Y%m%d-%H%M%S"));
    let mut dir = parent.join(&base);
    let mut suffix = 2;
    while dir.exists() {
        dir = parent.join(format!("{base}-{suffix:02}"));
        suffix += 1;
    }
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建回读文件夹失败：{e}"))?;
    Ok(dir)
}

/// 同步执行一条 adb/fastboot 命令并把结果写进操作日志。
fn run_tool_logged(label: &str, exe: &std::path::Path, args: &[&str]) -> (String, String) {
    let result = tools::run(exe, args);
    let (status, output) = match result {
        Ok(out) => (
            if out.ok { "已完成".to_string() } else { format!("没有成功（退出码 {:?}）", out.status) },
            out.combined(),
        ),
        Err(e) => ("操作失败".to_string(), e),
    };
    if let Some(sink) = ui_sink() {
        sink.log(&format!("{label}：{status}"), if status.contains("失败") || status.contains("没有成功") { 3 } else { 1 });
    }
    (status, output)
}

/// 打开一个独立命令行窗口。GUI 程序没有控制台，`cmd /c start <裸命令>` 在
/// platform-tools 不在 PATH 时会闪退；这里根据 ToolsPaths 解析绝对路径，写一个
/// 临时 .cmd 脚本，用 `cmd /D /K` + CREATE_NEW_CONSOLE 打开并保持窗口。
fn open_console(program: &str, cwd: &str) -> (String, String) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

        let fallback = std::env::var("USERPROFILE").unwrap_or_else(|_| String::from("."));
        let dir = if !cwd.is_empty() && std::path::Path::new(cwd).is_dir() {
            cwd.to_string()
        } else {
            fallback
        };
        let paths = tools::ToolsPaths::detect();
        let lower = program.to_ascii_lowercase();
        let combined = lower == "adb+fastboot" || lower == "adb_fastboot";
        // (显示给用户的程序名, 需要塞进 PATH 的目录列表, 打开后是否自动执行一次)
        let (exe, tool_dirs, auto_run): (String, Vec<String>, bool) = match lower.as_str() {
            "adb" => (
                paths.adb.to_string_lossy().into_owned(),
                paths.adb.parent().map(|p| vec![p.to_string_lossy().into_owned()]).unwrap_or_default(),
                true,
            ),
            "fastboot" => (
                paths.fastboot.to_string_lossy().into_owned(),
                paths.fastboot.parent().map(|p| vec![p.to_string_lossy().into_owned()]).unwrap_or_default(),
                true,
            ),
            "adb+fastboot" | "adb_fastboot" => {
                let mut dirs = Vec::new();
                if let Some(p) = paths.adb.parent() {
                    dirs.push(p.to_string_lossy().into_owned());
                }
                if let Some(p) = paths.fastboot.parent() {
                    let d = p.to_string_lossy().into_owned();
                    if !dirs.contains(&d) {
                        dirs.push(d);
                    }
                }
                ("adb / fastboot".to_string(), dirs, false)
            }
            "cmd" | "cmd.exe" => ("cmd.exe".to_string(), Vec::new(), false),
            other if std::path::Path::new(other).is_file() => (
                std::path::Path::new(other).canonicalize().unwrap_or_else(|_| other.into()).to_string_lossy().into_owned(),
                std::path::Path::new(other).parent().map(|p| vec![p.to_string_lossy().into_owned()]).unwrap_or_default(),
                true,
            ),
            other => (other.to_string(), Vec::new(), true),
        };

        // 批处理里 % 会被展开（路径含 %VAR% 会被改写）—— 插入脚本前统一转义为 %%。
        let batch_escape = |s: &str| s.replace('%', "%%");
        let dir = batch_escape(&dir);
        let escaped_exe = batch_escape(&exe);
        let tool_dirs: Vec<String> = tool_dirs.iter().map(|d| batch_escape(d)).collect();
        let mut script = String::from("@echo off\r\n");
        // 用户反馈（2026-12-20）：窗口里中文全是乱码（「ADB / Fastboot 直连」显示成
        // 「ADB / Fastboot 鐩磋繛」、「已加入…」变「宸插姩鍏?…」）。原因：临时 .cmd 是
        // UTF-8 写的，cmd.exe 默认按系统 OEM 代码页（中文 Windows = GBK 936）读批处理，
        // 中文被按 GBK 解了。先切 UTF-8 代码页再 echo（同 update.rs 的更新脚本做法），
        // 不写 BOM（BOM 会被 cmd 当成第一行命令报错）。
        script.push_str("chcp 65001 >nul\r\n");
        if !tool_dirs.is_empty() {
            let joined = tool_dirs.join(";");
            script.push_str(&format!("set \"PATH={};%PATH%\"\r\n", joined));
        }
        script.push_str(&format!("cd /d \"{}\"\r\n", dir));
        let title_name = if combined { "ADB / Fastboot 直连".to_string() } else { program.to_string() };
        script.push_str(&format!("title KunClient - {}\r\n", title_name));
        script.push_str(&format!("echo KunClient: {} @ {}\r\n", title_name, dir));
        if combined {
            script.push_str("echo 已加入 adb 与 fastboot 路径，可直接输入 adb / fastboot 命令。\r\n");
        }
        script.push_str("echo.\r\n");
        if auto_run && !exe.trim().is_empty() {
            script.push_str(&format!("\"{}\"\r\n", escaped_exe));
        }
        // 清理本进程之前留下的临时脚本（以前每次点击都生成新 .cmd 且从不删除）。
        let temp_root = std::env::temp_dir();
        let own_prefix = format!("kunclient-console-{}-", std::process::id());
        if let Ok(entries) = std::fs::read_dir(&temp_root) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().starts_with(&own_prefix) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let script_path = temp_root.join(format!("kunclient-console-{}-{}.cmd", std::process::id(), stamp));
        if let Err(e) = std::fs::write(&script_path, script.as_bytes()) {
            return ("打开命令行失败".to_string(), format!("写入临时脚本失败：{e}"));
        }

        match std::process::Command::new("cmd.exe")
            .args(["/D", "/K"])
            .arg(&script_path)
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
        {
            Ok(_) => ("已打开命令行窗口".to_string(), format!("{exe} @ {dir}")),
            Err(e) => ("打开命令行失败".to_string(), e.to_string()),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (program, cwd);
        ("仅 Windows 支持".to_string(), String::new())
    }
}

/// 打开设备管理器：走 ShellExecute 让系统按 .msc 关联拉起（等价于开始菜单/运行里
/// 输入 devmgmt.msc），比直接 CreateProcess mmc.exe 更可靠；失败再退回 mmc.exe。
fn open_device_manager() -> (String, String) {
    #[cfg(windows)]
    {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
        let msc_path = std::path::Path::new(&root).join("System32").join("devmgmt.msc");
        let mmc = std::path::Path::new(&root).join("System32").join("mmc.exe");
        let target = if msc_path.is_file() {
            msc_path.to_string_lossy().into_owned()
        } else {
            "devmgmt.msc".to_string()
        };
        let mut errors: Vec<String> = Vec::new();
        // 设备管理器需要管理员权限，必须走 ShellExecute 让系统弹 UAC 提权；
        // 直接 CreateProcess 会被系统以 740（需要提升）拒绝。
        #[link(name = "shell32")]
        unsafe extern "system" {
            fn ShellExecuteW(
                hwnd: isize,
                lp_operation: *const u16,
                lp_file: *const u16,
                lp_parameters: *const u16,
                lp_directory: *const u16,
                n_show_cmd: i32,
            ) -> isize;
        }
        let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
        let file: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
        let rc = unsafe {
            ShellExecuteW(
                0,
                verb.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1, // SW_SHOWNORMAL
            )
        };
        if rc > 32 {
            return ("已打开设备管理器".to_string(), target);
        }
        errors.push(format!("ShellExecute={rc}"));
        // 兜底：已经是管理员权限时直接启动完整路径的 mmc.exe。
        let mmc = std::path::Path::new(&root).join("System32").join("mmc.exe");
        let direct = if mmc.is_file() {
            std::process::Command::new(&mmc).arg(&msc_path).spawn()
        } else {
            std::process::Command::new("mmc.exe").arg("devmgmt.msc").spawn()
        };
        match direct {
            Ok(_) => return ("已打开设备管理器".to_string(), target),
            Err(e) => errors.push(format!("mmc：{e}")),
        }
        // 最后再用 cmd.exe /C start 作为兜底。
        let shell = std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "start", ""])
            .arg(&target)
            .spawn();
        match shell {
            Ok(_) => ("已打开设备管理器".to_string(), target),
            Err(e) => {
                errors.push(format!("cmd start：{e}"));
                (
                    "打开设备管理器失败".to_string(),
                    format!("{}（{}）", errors.join("；"), target),
                )
            }
        }
    }
    #[cfg(not(windows))]
    {
        ("仅 Windows 支持".to_string(), String::new())
    }
}


/// OCDT 生成参数（来自「生成 OCDT」弹窗）。
struct OcdtRequest {
    platform: kun_storage::ocdt::OcdtPlatform,
    variant: kun_storage::ocdt::OcdtVariant,
    model: String,
    project_id: i32,
    osig: String,
}

/// 解析 `ocdt generate --platform ... --variant ... --model ... --project ... --osig ...`。
fn parse_ocdt_generate_command(cmd: &str) -> Result<OcdtRequest, String> {
    let tokens = edl_bridge::tokenize(cmd);
    let mut platform_arg = String::new();
    let mut variant_arg = String::new();
    let mut model = String::new();
    let mut project_arg = String::new();
    let mut osig = String::new();
    let mut i = 2usize;
    while i < tokens.len() {
        match tokens[i].as_str() {
            "--platform" => {
                i += 1;
                if let Some(v) = tokens.get(i) { platform_arg = v.clone(); }
            }
            "--variant" => {
                i += 1;
                if let Some(v) = tokens.get(i) { variant_arg = v.clone(); }
            }
            "--model" => {
                i += 1;
                if let Some(v) = tokens.get(i) { model = v.clone(); }
            }
            "--project" => {
                i += 1;
                if let Some(v) = tokens.get(i) { project_arg = v.clone(); }
            }
            "--osig" => {
                i += 1;
                if let Some(v) = tokens.get(i) { osig = v.clone(); }
            }
            _ => {}
        }
        i += 1;
    }
    let model = model.trim().to_string();
    let platform = if platform_arg.trim().is_empty() {
        kun_storage::ocdt::parse_platform(&model).unwrap_or(kun_storage::ocdt::OcdtPlatform::Mtk8Mb)
    } else {
        kun_storage::ocdt::parse_platform(&platform_arg)
            .ok_or_else(|| format!("不认识的平台：{}", platform_arg.trim()))?
    };
    let project_id = if project_arg.trim().is_empty() {
        kun_storage::ocdt::try_get_project_id(&model)
            .ok_or_else(|| "请填写项目号（1 ~ 65535），或输入内置机型代号自动带出".to_string())?
    } else {
        let n: i32 = project_arg
            .trim()
            .parse()
            .map_err(|_| format!("项目号必须是数字：{}", project_arg.trim()))?;
        if !(1..=65535).contains(&n) {
            return Err(format!("项目号必须在 1 ~ 65535 之间（当前：{n}）"));
        }
        n
    };
    let variant = if variant_arg.trim().is_empty() || variant_arg.trim().eq_ignore_ascii_case("auto") {
        kun_storage::ocdt::recommended_variant(&model)
    } else {
        kun_storage::ocdt::parse_variant(&variant_arg)
            .ok_or_else(|| format!("不认识的配置变体：{}", variant_arg.trim()))?
    };
    let osig = osig.trim().to_string();
    if !osig.is_empty() && !std::path::Path::new(&osig).is_file() {
        return Err(format!("OSIG 备份镜像不存在：{osig}"));
    }
    Ok(OcdtRequest {
        platform,
        variant,
        model,
        project_id,
        osig,
    })
}

/// 弹系统保存框拿到输出路径，再调用 CLI 真正生成 OCDT 镜像。
/// 需在后台线程调用（系统保存框是模态的，会跑自己的消息循环）。
fn execute_ocdt_generate(req: &OcdtRequest) -> (String, String) {
    let default_name = kun_storage::ocdt::default_file_name(req.project_id, req.platform);
    let initial = std::env::var("USERPROFILE").unwrap_or_default();
    #[cfg(target_os = "windows")]
    let picked = native_dialog::save_file(
        "保存 OCDT 镜像",
        &[("OCDT 镜像", "*.img"), ("所有文件", "*.*")],
        &default_name,
        "img",
        &initial,
    );
    #[cfg(not(target_os = "windows"))]
    let picked: Option<std::path::PathBuf> = {
        let _ = (&default_name, &initial);
        None
    };
    let Some(out) = picked else {
        return ("生成 OCDT：已取消".to_string(), String::new());
    };
    let out_text = out.to_string_lossy().into_owned();
    let mut args: Vec<String> = vec![
        "storage".to_string(),
        "ocdt-generate".to_string(),
        "--platform".to_string(),
        kun_storage::ocdt::platform_key(req.platform).to_string(),
        "--project".to_string(),
        req.project_id.to_string(),
        "--variant".to_string(),
        kun_storage::ocdt::variant_key(req.variant).to_string(),
        "--out".to_string(),
        out_text.clone(),
    ];
    if !req.model.is_empty() {
        args.push("--model".to_string());
        args.push(req.model.clone());
    }
    if !req.osig.is_empty() {
        args.push("--osig".to_string());
        args.push(req.osig.clone());
    }
    match edl_bridge::run_cli_command(&args) {
        Ok((status, output)) => {
            let ok = !status.contains("失败") && !status.contains("错误");
            let summary = if ok {
                "生成 OCDT 完成".to_string()
            } else {
                let reason = summarize_cli_output(&output)
                    .into_iter()
                    .find_map(|l| l.strip_prefix("✗ ").map(str::to_string))
                    .unwrap_or_else(|| plain_text::failure_reason(&output));
                format!("生成 OCDT 失败：{reason}")
            };
            let detail = format!(
                "输出文件：{out_text}\n平台：{} · 项目号：{} · 变体：{}",
                kun_storage::ocdt::platform_key(req.platform),
                req.project_id,
                kun_storage::ocdt::variant_key(req.variant),
            );
            if ok {
                (summary, detail)
            } else {
                (summary, format!("{detail}\n{output}"))
            }
        }
        Err(e) => ("生成 OCDT 失败".to_string(), e),
    }
}

/// 独立顶层窗口的边框类别：只影响「窗口还没创建时」估算外框用哪种窗口样式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowFrame {
    /// 无边框（主窗 no-frame）：外框 = 客户区。
    None,
    /// 系统标题栏 + 固定尺寸不可缩放（登录窗 372×372）。
    Fixed,
    /// 系统标题栏 + 可缩放（投屏 / VIP 授权 / FDL 签名这些独立弹窗）。
    Resizable,
}

/// 取 Slint 窗口的原生 Win32 HWND；窗口还没创建（首次 show 之前）返回 None。
#[cfg(target_os = "windows")]
fn window_hwnd(window: &slint::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let wh = window.window_handle();
    let handle = wh.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(w) => Some(w.hwnd.get() as isize),
        _ => None,
    }
}

/// 居中的纯计算：把窗口外框 `outer` 放进显示器工作区 `work` 的正中（都是物理像素，
/// work = left/top/right/bottom）。窗口比工作区还大时贴工作区左上角，保证标题栏在屏内可见。
#[cfg(target_os = "windows")]
fn centered_origin(work: (i32, i32, i32, i32), outer: (i32, i32)) -> (i32, i32) {
    let (left, top, right, bottom) = work;
    let (w, h) = outer;
    (
        left + (right - left - w).max(0) / 2,
        top + (bottom - top - h).max(0) / 2,
    )
}

/// 首次显示前估算窗口外框（物理像素）：客户区 = 逻辑尺寸 × 该屏 DPI 缩放；
/// 带系统标题栏的窗口再用与 winit 建窗一致的样式，通过 `AdjustWindowRectExForDpi`
/// 把标题栏 / 边框算进去（225% 之类的非整数缩放也能对上）。
#[cfg(target_os = "windows")]
fn estimated_outer_size(logical_size: (f32, f32), dpi: u32, frame: WindowFrame) -> (i32, i32) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        WS_BORDER, WS_CAPTION, WS_CLIPSIBLINGS, WS_EX_ACCEPTFILES, WS_EX_APPWINDOW, WS_EX_WINDOWEDGE,
        WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SIZEBOX, WS_SYSMENU,
    };
    let scale = dpi as f32 / 96.0;
    let cw = ((logical_size.0 * scale).round() as i32).max(1);
    let ch = ((logical_size.1 * scale).round() as i32).max(1);
    if frame == WindowFrame::None {
        // 主窗 no-frame：winit 用 WM_NCCALCSIZE 去掉了非客户区（实测外框 == 客户区 920×590）
        return (cw, ch);
    }
    let mut style = WS_CAPTION | WS_BORDER | WS_CLIPSIBLINGS | WS_SYSMENU | WS_MINIMIZEBOX;
    if frame == WindowFrame::Resizable {
        style |= WS_SIZEBOX | WS_MAXIMIZEBOX;
    }
    let ex_style = WS_EX_WINDOWEDGE | WS_EX_ACCEPTFILES | WS_EX_APPWINDOW;
    let mut rc = RECT { left: 0, top: 0, right: cw, bottom: ch };
    if unsafe { AdjustWindowRectExForDpi(&mut rc, style, 0, ex_style, dpi) } != 0 {
        ((rc.right - rc.left).max(cw), (rc.bottom - rc.top).max(ch))
    } else {
        (cw, ch)
    }
}

/// 把顶层窗口居中到目标显示器的工作区（Windows 物理像素口径）。
///
/// 用户反馈「有的设备点开页面位置不在中心」的根因，全在这里统一修掉：
///   · 旧代码把 `GetSystemMetrics` 的**物理像素**直接当 Slint `LogicalPosition` 传，
///     Slint 又按系统缩放乘了一遍：125% / 150% / 200% 缩放的电脑上窗口整体偏右下
///     （150% 的 1080p 上登录窗偏右 500 多像素、下边还跑出屏幕）；
///   · 登录窗尺寸写死成旧值 320×400（实际 372×372）；只认主屏、不扣任务栏；
///   · 投屏 / VIP 授权 / FDL 签名三个独立弹窗从来没设过位置，弹到哪里全看系统默认，
///     每台电脑（甚至每次）都不一样。
///
/// 现在的口径：
///   · 目标显示器：有锚点窗口（主窗）就跟主窗走，否则主显示器 —— 拖到副屏也居中；
///   · 工作区取 `rcWork`（扣掉任务栏 / 停靠栏），窗口不会压在任务栏下面；
///   · 窗口已有 HWND：`GetWindowRect` 读真实外框；首次显示：按逻辑尺寸 × 该屏 DPI 估算；
///   · 最终以 `PhysicalPosition` 交给 Slint/winit —— 物理坐标不参与逻辑换算，缩放多少都不跑偏。
///
/// `logical_size` 只在窗口还没创建（首次显示）时用，要和 .slint 的首选尺寸一致。
fn center_window_on_work_area(
    window: &slint::Window,
    anchor: Option<&slint::Window>,
    logical_size: (f32, f32),
    frame: WindowFrame,
) {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, anchor, logical_size, frame);
    }
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
            MONITOR_DEFAULTTONEAREST,
        };
        use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
        use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;

        let self_hwnd = window_hwnd(window);
        let anchor_hwnd = anchor.and_then(window_hwnd);

        // 1) 目标显示器：锚点窗口所在屏 → （已创建的话）窗口自己所在屏 → 主显示器
        let monitor = unsafe {
            match (anchor_hwnd, self_hwnd) {
                (Some(h), _) | (None, Some(h)) => MonitorFromWindow(h as HWND, MONITOR_DEFAULTTONEAREST),
                (None, None) => MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY),
            }
        };
        if monitor.is_null() {
            return;
        }

        // 2) 工作区（rcWork：扣掉任务栏后的可用区域）
        let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return;
        }
        let work = (info.rcWork.left, info.rcWork.top, info.rcWork.right, info.rcWork.bottom);

        // 3) 该屏的 DPI：锚点窗口的 DPI 最准（混合缩放的多屏，弹窗按主窗所在那块屏算）
        let dpi = unsafe {
            match anchor_hwnd {
                Some(h) => GetDpiForWindow(h as HWND),
                None => {
                    let (mut dx, mut dy) = (0u32, 0u32);
                    if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0 {
                        dx
                    } else {
                        0
                    }
                }
            }
        };
        let dpi = if dpi == 0 { 96 } else { dpi };

        // 4) 窗口外框（物理像素）：已创建 → 实测；首次显示 → 按样式估算
        let measured = match self_hwnd {
            Some(h) => {
                let mut rc: RECT = unsafe { std::mem::zeroed() };
                if unsafe { GetWindowRect(h as HWND, &mut rc) } != 0 && rc.right > rc.left && rc.bottom > rc.top {
                    (rc.right - rc.left, rc.bottom - rc.top)
                } else {
                    (0, 0)
                }
            }
            None => (0, 0),
        };
        let outer = if measured.0 > 0 && measured.1 > 0 {
            measured
        } else {
            estimated_outer_size(logical_size, dpi, frame)
        };

        // 5) 物理坐标直接交给 Slint：还没创建的窗口在建窗时按这个坐标落位（winit 不对物理坐标做换算）
        let (x, y) = centered_origin(work, outer);
        window.set_position(slint::PhysicalPosition::new(x, y));
    }
}

/// 显示后补一次精确定位：首次显示时原生窗口要等事件循环首帧才创建，预置坐标用的是
/// 估算外框；窗口建好后（50ms 足够首帧 + 系统的 DPI 变化消息处理完）按实测外框和
/// 窗口实际所在显示器再校一次。正常情况算出来的坐标不变，不会闪、不会来回跳。
fn settle_window_center<H: slint::ComponentHandle + 'static>(
    handle: &H,
    logical_size: (f32, f32),
    frame: WindowFrame,
) {
    let weak = handle.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(50), move || {
        if let Some(h) = weak.upgrade() {
            // 弹窗跟随主窗所在显示器居中；登录窗 / 首次显示还没建主窗时回落到主显示器
            let anchor = APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade());
            center_window_on_work_area(h.window(), anchor.as_ref().map(|a| a.window()), logical_size, frame);
        }
    });
}

/// 窗口居中的统一入口：show 之前预置位置 + show 之后按真实外框校准一次。
/// 登录窗 / 主窗 / 投屏小窗 / VIP 授权 / FDL 签名弹窗全部走这里。
fn center_window_before_show<H: slint::ComponentHandle + 'static>(
    handle: &H,
    anchor: Option<&slint::Window>,
    logical_size: (f32, f32),
    frame: WindowFrame,
) {
    center_window_on_work_area(handle.window(), anchor, logical_size, frame);
    settle_window_center(handle, logical_size, frame);
}

/// 「呼叫机主」提示音（内嵌在 exe 里，不依赖用户目录；来源：OCDT分区音频.mp3，
/// 已离线转为 16kHz 单声道 WAV，便于 Windows 自带 winmm 直接播放、零启动延迟）。
const CALL_OWNER_AUDIO: &[u8] = include_bytes!("../assets/call-owner.wav");

#[cfg(windows)]
#[link(name = "winmm")]
unsafe extern "system" {
    /// 播放 WAV；`SND_ASYNC` 异步返回，重复调用会自动打断上一段从头播放。
    fn PlaySoundW(psz_sound: *const u16, hmod: *mut std::ffi::c_void, fdw_sound: u32) -> i32;
}

/// 播放「呼叫机主」提示音（同步写缓存文件 + 异步播放，立即出声、不弹任何窗口）。
#[cfg(windows)]
fn play_call_owner_audio() -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    const SND_ASYNC: u32 = 0x0001;
    const SND_NODEFAULT: u32 = 0x0002;
    const SND_FILENAME: u32 = 0x0002_0000;
    let cache_dir = kun_app::config::paths::combine("cache");
    std::fs::create_dir_all(&cache_dir).map_err(|e| format!("创建缓存目录失败：{e}"))?;
    let audio_path = cache_dir.join("call-owner.wav");
    let need_write = std::fs::metadata(&audio_path)
        .map(|m| m.len() as usize != CALL_OWNER_AUDIO.len())
        .unwrap_or(true);
    if need_write {
        std::fs::write(&audio_path, CALL_OWNER_AUDIO)
            .map_err(|e| format!("写入语音文件失败：{e}"))?;
    }
    let wide: Vec<u16> = audio_path.as_os_str().encode_wide().chain(Some(0)).collect();
    let ok = unsafe {
        PlaySoundW(
            wide.as_ptr(),
            std::ptr::null_mut(),
            SND_FILENAME | SND_ASYNC | SND_NODEFAULT,
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err("系统没有可用的音频输出设备".to_string())
    }
}

#[cfg(not(windows))]
fn play_call_owner_audio() -> Result<(), String> {
    Err("当前系统不支持播放提示音".to_string())
}

fn handle_menu_action(action: &str) -> (String, String) {
    let context = menu_ctx();
    match action {
        // ── 窗口 / 系统 ──────────────────────────────────────────────
        "devmgmt" => open_device_manager(),
        // 辅助功能 · 呼叫机主：播放内嵌的提示音（本地音频，不碰设备/订阅）
        "call-owner" => match play_call_owner_audio() {
            Ok(()) => {
                if let Some(sink) = ui_sink() {
                    sink.log("正在播放「呼叫机主」语音…", 1);
                }
                ("正在呼叫机主".to_string(), "已播放提示音".to_string())
            }
            Err(e) => {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("呼叫机主失败：{e}"), 3);
                }
                ("呼叫机主失败".to_string(), e)
            }
        },
        "confirm-pending" => ("等待再次点击确认".to_string(), String::new()),
        // 切换模式 / 启动时清空上一次的选择（资料目录 / 引导 / 分区表 / 绑定镜像）。
        // 2026-12-20 用户反馈：两个模式切换时文件不清空，直接沿用上一模式的包会报错。
        "reset-selection" => {
            reset_workbench_selection();
            ("已清空选择".to_string(), String::new())
        }
        "stop" => {
            // MTK 后台任务（读回/写/擦）：置取消标志，CLI 子进程在下一个输出点被 taskkill。
            if MTK_BUSY.load(std::sync::atomic::Ordering::SeqCst) {
                if let Some(cancel) = MTK_CANCEL.get() {
                    cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                    if let Some(sink) = ui_sink() {
                        sink.log("正在停止 MTK 任务，请稍候…", 2);
                    }
                    return ("已请求停止".to_string(), "正在等待当前数据块结束".to_string());
                }
            }
            let Some(state) = EDL_STATE.get() else {
                return ("没有可停止的任务".into(), String::new());
            };
            match ui_sink() {
                Some(sink) => {
                    if edl_job::request_cancel(state, &sink) {
                        ("已请求停止".to_string(), "正在等待当前数据块结束".to_string())
                    } else {
                        sink.log("当前没有正在运行的任务", 2);
                        ("没有可停止的任务".to_string(), String::new())
                    }
                }
                None => ("没有可停止的任务".to_string(), String::new()),
            }
        }
        // ── 端口 / 设备检测 ──────────────────────────────────────────
        "scan-ports" => {
            let Some(sink) = ui_sink() else {
                return ("界面未就绪".into(), String::new());
            };
            match edl_bridge::list_serial_ports() {
                Ok(ports) if ports.is_empty() => {
                    sink.log("[端口] 没有发现串口：请确认设备已进入 9008 刷机模式，并检查驱动是否装好", 2);
                    let window = sink.window.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(app) = window.upgrade() {
                            apply_detected_ports(&app, &[]);
                        }
                    });
                    ("未发现可用串口".to_string(), "（空）".to_string())
                }
                Ok(ports) => {
                    sink.log(&format!("[端口] 发现 {} 个串口：{}", ports.len(), ports.join("、")), 1);
                    let window = sink.window.clone();
                    let list = ports.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(app) = window.upgrade() {
                            apply_detected_ports(&app, &list);
                        }
                    });
                    (format!("发现 {} 个串口", ports.len()), ports.join("\n"))
                }
                Err(e) => {
                    sink.log(&format!("[端口] 读取串口失败：{e}"), 3);
                    ("端口枚举失败".to_string(), e)
                }
            }
        }
        "edl-ports" => handle_menu_action("scan-ports"),
        "adb-devices" => {
            let paths = tools::ToolsPaths::detect();
            match tools::adb_devices(&paths) {
                Ok(devices) if devices.is_empty() => {
                    if let Some(sink) = ui_sink() {
                        sink.log("没有发现 ADB 设备：请检查 USB 连接，并确认已开启 USB 调试、点了允许授权", 2);
                    }
                    ("没有发现设备".to_string(), String::new())
                }
                Ok(devices) => {
                    let list: Vec<String> = devices
                        .iter()
                        .map(|d| format!("{}  {}  {}", d.serial, d.model, d.device))
                        .collect();
                    if let Some(sink) = ui_sink() {
                        let names: Vec<String> = devices
                            .iter()
                            .map(|d| {
                                if d.model.is_empty() {
                                    d.serial.clone()
                                } else {
                                    format!("{}（{}）", d.model, d.serial)
                                }
                            })
                            .collect();
                        sink.log(&format!("[ADB] 已发现 {} 台设备：{}", devices.len(), names.join("、")), 1);
                    }
                    let first = devices[0].clone();
                    let window = ui_sink().map(|s| s.window);
                    if let Some(window) = window {
                        let serial = first.serial.clone();
                        let model = first.model.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(app) = window.upgrade() {
                                let bridge = app.global::<DeviceBridge>();
                                bridge.set_mode("ADB".into());
                                bridge.set_product_name(format!("{model} · {serial}").trim().to_string().into());
                                if !model.is_empty() {
                                    bridge.set_brand(model.into());
                                }
                                bridge.set_connected(true);
                                bridge.set_footer_status("●  已连接".into());
                            }
                        });
                    }
                    (format!("发现 {} 台设备", devices.len()), list.join("\n"))
                }
                Err(e) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[ADB] 检测失败：{e}"), 3);
                    }
                    ("检测失败".to_string(), e)
                }
            }
        }
        "fastboot-devices" => {
            let paths = tools::ToolsPaths::detect();
            match tools::fastboot_devices(&paths) {
                Ok(devices) if devices.is_empty() => {
                    if let Some(sink) = ui_sink() {
                        sink.log("没有发现 Fastboot 设备：请确认设备已进入 Bootloader 模式", 2);
                    }
                    ("没有发现设备".to_string(), String::new())
                }
                Ok(devices) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[Fastboot] 已发现 {} 台设备：{}", devices.len(), devices.join("、")), 1);
                    }
                    if let Some(sink) = ui_sink() {
                        let window = sink.window.clone();
                        let serial = devices[0].clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(app) = window.upgrade() {
                                let bridge = app.global::<DeviceBridge>();
                                bridge.set_mode("FASTBOOT".into());
                                bridge.set_product_name(serial.into());
                                bridge.set_connected(true);
                                bridge.set_footer_status("●  已连接".into());
                            }
                        });
                    }
                    (format!("发现 {} 台设备", devices.len()), devices.join("\n"))
                }
                Err(e) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[Fastboot] 检测失败：{e}"), 3);
                    }
                    ("检测失败".to_string(), e)
                }
            }
        }
        "device-info" => dispatch_single("adb info-all"),
        "tools-check" => dispatch_single("tools check"),
        // ── 投屏 ────────────────────────────────────────────────────
        "scrcpy-start" => {
            let paths = tools::ToolsPaths::detect();
            if paths.scrcpy.is_none() {
                if let Some(sink) = ui_sink() {
                    sink.log("[投屏] 投屏组件尚未下载，请打开「手机投屏」窗口自动下载", 3);
                }
                return ("投屏启动失败".to_string(), "投屏组件尚未下载：请先打开「手机投屏」窗口，首次打开会自动下载 scrcpy（约 5 MB）并安装".to_string());
            }
            let serial = tools::adb_devices(&paths).ok().and_then(|d| d.first().map(|x| x.serial.clone()));
            match tools::scrcpy_start(&paths, serial.as_deref(), &[]) {
                Ok(child) => {
                    edl_bridge::adopt_child_into_job(&child);
                    if let Some(sink) = ui_sink() {
                        sink.log("[投屏] 已启动", 1);
                    }
                    ("投屏已启动".to_string(), format!("pid {}", child.id()))
                }
                Err(e) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[投屏] 启动失败：{e}"), 3);
                    }
                    ("投屏启动失败".to_string(), e)
                }
            }
        }
        "scrcpy-stop" => match tools::scrcpy_stop() {
            Ok(msg) => {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[投屏] {msg}"), 1);
                }
                ("投屏已停止".to_string(), msg)
            }
            Err(e) => {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[投屏] 停止失败：{e}"), 3);
                }
                ("停止投屏失败".to_string(), e)
            }
        },
        // ── 重启到各模式：adb 优先，失败再试 fastboot ──────────────────
        "reboot-system" => reboot_chain("SYSTEM"),
        "reboot-fastboot" => reboot_chain("FASTBOOT"),
        "reboot-fastbootd" => reboot_chain("FASTBOOTD"),
        "reboot-recovery" => reboot_chain("REC"),
        "reboot-edl" => {
            // EDL/9008 是高通模式。MTK 设备上 adb reboot edl 不会进入 BROM，
            // 以前日志却显示「已发送重启指令」，用户会以为设备已经进了刷机模式，
            // 随后检测 MTK 端口当然全空。MTK 要关机后按键插入 USB 进 BROM/Preloader。
            if menu_ctx().mode == "MTK" {
                let message = "MTK 模式不使用高通 EDL(9008)：请把手机关机，按住音量键（或音量+与电源键）再插入 USB，进入 BROM/Preloader 后点「检测 MTK 端口」";
                if let Some(sink) = ui_sink() {
                    sink.log(message, 2);
                }
                ("MTK 模式不执行 EDL 重启".to_string(), message.to_string())
            } else {
                reboot_chain("EDL")
            }
        }
        "connect-read-gpt" => {
            // 「读分区表」操作按钮 / 菜单共用：连接设备 → 读 GPT（LUN0 → LUN6/7）→ 回填分区表。
            // 「查找分区」按钮不走这里：它是在已经铺好的分区表里按名字查找并勾选（见
            // `on_find_partition` / `on_find_partition_next` 回调）。
            // FBD 模式点「分析分区表」也走这里（EDL/Firehose 链路）：
            // 设备在 fastbootd 状态时打不开 9008 端口，先提示清楚。
            let mode = menu_ctx().mode;
            if mode == "FBD" {
                if let Some(sink) = ui_sink() {
                    sink.log("正在读取分区表：请先让手机进入 9008 刷机模式（FastbootD 模式下无法读取）", 2);
                }
            }
            submit_edl("读取分区表", "read-gpt", Vec::new())
        }
        "clear-log" => {
            if let Some(store) = LOG_STORE.get() {
                if let Ok(mut guard) = store.lock() {
                    guard.clear();
                }
            }
            if let Some(window) = APP_WEAK.get().and_then(|m| m.lock().ok()).and_then(|g| g.upgrade()) {
                let weak = window.as_weak();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(app) = weak.upgrade() {
                        app.global::<LogBus>().set_lines(ModelRc::new(VecModel::from(
                            Vec::<WorkLogLine>::new(),
                        )));
                    }
                });
            }
            ("日志已清空".to_string(), String::new())
        }
        "export-log" => {
            let lines = LOG_STORE
                .get()
                .and_then(|m| m.lock().ok())
                .map(|g| g.clone())
                .unwrap_or_default();
            let text: String = lines
                .iter()
                .map(|l| format!("{} [{}] {}\n", l.time, l.level, l.text))
                .collect();
            let path = std::env::var_os("USERPROFILE")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("Desktop")
                .join(format!(
                    "KunClient-EDL日志-{}.txt",
                    Local::now().format("%Y%m%d-%H%M%S")
                ));
            match std::fs::write(&path, text) {
                Ok(_) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("操作日志已导出：{}", path.display()), 1);
                    }
                    ("日志已导出".to_string(), path.display().to_string())
                }
                Err(e) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("操作日志导出失败：{e}"), 3);
                    }
                    ("导出日志失败".to_string(), e.to_string())
                }
            }
        }
        "preflight" => {
            let context = menu_ctx();
            if context.dir.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("请先选择固件文件夹（资料目录）再预检", 3);
                }
                return ("预检：缺少资料目录".to_string(), String::new());
            }
            // 预检只做离线检查：不连设备、不刷写（C++ preflightXmlPlan 同口径）
            let args = vec![
                "storage".to_string(),
                "rawprogram".to_string(),
                "--dir".to_string(),
                context.dir.clone(),
            ];
            match edl_bridge::run_cli_command(&args) {
                Ok((status, output)) => {
                    let ok = !status.contains("失败");
                    let summary = summarize_cli_output(&output);
                    if let Some(sink) = ui_sink() {
                        if ok {
                            sink.log("预检完成：", 1);
                            for line in summary.iter().take(6) {
                                sink.log(&format!("  {line}"), 0);
                            }
                        } else {
                            sink.log("预检没有通过", 3);
                            for line in summary.iter().take(6) {
                                sink.log(&format!("  {line}"), 3);
                            }
                        }
                    }
                    (if ok { "预检完成".to_string() } else { "预检没有通过".to_string() }, output)
                }
                Err(e) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("预检失败：{e}"), 3);
                    }
                    ("预检失败".to_string(), e)
                }
            }
        }
        // ── EDL 维护动作（后台 + 逐行日志）───────────────────────────
        "read-gpt" => submit_edl("读取分区表", "read-gpt", Vec::new()),
        "read-gpt-file" => {
            // 「读取 GPT 文件」：读 GPT 并把原始 bin 落到状态目录
            let out_dir = state_dir().join("gpt");
            let _ = std::fs::create_dir_all(&out_dir);
            let out = out_dir.join(format!("gpt_main{}.bin", context.lun));
            submit_edl(
                "读取分区表文件",
                "read-gpt",
                vec!["--output".into(), out.to_string_lossy().into_owned()],
            )
        }
        "export-gpt-csv" | "export-gpt-txt" => {
            // 导出走当前分区表（读回来之后才有内容）
            let rows = PARTITIONS
                .get()
                .and_then(|m| m.lock().ok())
                .map(|g| g.clone())
                .unwrap_or_default();
            if rows.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("还没有分区表，请先读取分区表", 3);
                }
                return ("导出分区表：还没有数据".to_string(), String::new());
            }
            let csv = action == "export-gpt-csv";
            let mut text = String::new();
            if csv {
                // CSV 带 BOM，Excel 双击直接打开（C++ exportPartitionTable(true) 同口径）
                text.push('\u{feff}');
                text.push_str("分区名,大小(字节),镜像\n");
                for row in &rows {
                    text.push_str(&format!("{},{},{}\n", row.name, row.size_bytes, row.image));
                }
            } else {
                text.push_str("分区名\t大小\t镜像\n");
                for row in &rows {
                    let size = if row.size_bytes > 0 {
                        edl_job::human_bytes(row.size_bytes)
                    } else {
                        "—".to_string()
                    };
                    text.push_str(&format!("{}\t{}\t{}\n", row.name, size, row.image));
                }
            }
            let ext = if csv { "csv" } else { "txt" };
            let path = std::env::var_os("USERPROFILE")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("Desktop")
                .join(format!(
                    "KunClient-分区表-{}.{ext}",
                    Local::now().format("%Y%m%d-%H%M%S")
                ));
            match std::fs::write(&path, text) {
                Ok(_) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("分区表已导出：{}", path.display()), 1);
                    }
                    ("分区表已导出".to_string(), path.display().to_string())
                }
                Err(e) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("导出分区表失败：{e}"), 3);
                    }
                    ("导出失败".to_string(), e.to_string())
                }
            }
        }
        "read-version" => submit_edl("读取版本信息", "read-version", Vec::new()),
        "storage-info" => submit_edl("读取存储信息", "storage-info", Vec::new()),
        "chip-info" => submit_edl("读取存储芯片信息", "chip-info", Vec::new()),
        // 2027-01-01：ADB 读取字库牌子（诊断日志口径）。工作台菜单走 on_run 的后台线程分支，
        // 这里保留同步入口供控制台 / 其它派发路径复用。
        "adb-storage-brand" => match ui_sink() {
            Some(sink) => adb_storage_brand::run_probe_to_sink(&sink),
            None => ("界面未就绪".to_string(), String::new()),
        },
        "edl-info" => submit_edl("读取设备信息", "info", Vec::new()),
        "edl-reboot" => submit_edl("重启设备", "reboot", Vec::new()),
        "edl-reboot-system" => submit_edl(
            "重启到系统",
            "reboot-to",
            vec!["--target".into(), "system".into()],
        ),
        "edl-reboot-recovery" => submit_edl(
            "重启到 Recovery 模式",
            "reboot-to",
            vec!["--target".into(), "recovery".into()],
        ),
        "edl-reboot-fastbootd" => submit_edl(
            "重启到 FastbootD 模式",
            "reboot-to",
            vec!["--target".into(), "fastbootd".into()],
        ),
        "check-bcb" => submit_edl("检查启动残留", "check-bcb", Vec::new()),
        "sample-verify" => submit_edl("抽样校验分区", "sample", Vec::new()),
        "factory-reset" => submit_edl("恢复出厂设置", "factory-reset", Vec::new()),
        "oem-unlock" => submit_edl("开启 OEM 解锁", "oem-unlock", Vec::new()),
        "format-disk" => submit_edl("格式化磁盘", "format-disk", Vec::new()),
        "erase-lun" => submit_edl("整盘清零", "erase-lun", Vec::new()),
        "clear-bcb" => submit_edl("清除启动残留", "clear-bcb", Vec::new()),
        "erase-part" => {
            let partitions = protected_or_default(&context);
            if partitions.is_empty() {
                return ("擦除分区：没有可擦的分区".into(), "请先读分区表".into());
            }
            let mut extra = Vec::new();
            for name in &partitions {
                extra.push("--partition".into());
                extra.push(name.clone());
            }
            if !context.protect {
                extra.push("--no-protect".into());
            }
            submit_edl("擦除分区", "erase-part", extra)
        }
        "read-partition" => {
            // FB / OS / Rec / FBD 模式点「读分区/提取分区」走的也是 EDL 读回：
            // fastboot 协议本身没有读分区能力。设备不在 9008 时 EDL 打不开端口，
            // 先提示清楚，避免用户以为按钮坏了。
            let mode = menu_ctx().mode;
            if matches!(mode.as_str(), "FB" | "OS" | "Rec" | "FBD") {
                if let Some(sink) = ui_sink() {
                    sink.log(
                        &format!(
                            "当前是 {mode} 模式：读取分区需要 EDL，请先让手机进入 9008 刷机模式"
                        ),
                        2,
                    );
                }
                return (
                    "当前模式不支持读取分区".into(),
                    format!("当前是 {mode} 模式，请让手机进入 9008 刷机模式后再读取分区"),
                );
            }
            // 2026-12-26 用户反馈：EDL 回读分区没有选回读分区/回读保存位置，点下去只报
            // 「至少给一个 --partition <分区名>」。对齐 C++ MainWindow::readPartitions：
            // ① 必须先在分区表勾选要回读的分区；② 弹目录选择框选回读保存位置。
            let names = checked_partition_names();
            if names.is_empty() {
                let has_table = PARTITIONS
                    .get()
                    .and_then(|s| s.lock().ok())
                    .map(|rows| !rows.is_empty())
                    .unwrap_or(false);
                let message = if has_table {
                    "请先在分区表勾选要回读的分区（勾选后再点「读分区」）"
                } else {
                    "还没有分区表：请先点「读分区表」读取设备分区并勾选要回读的分区"
                };
                if let Some(sink) = ui_sink() {
                    sink.log(message, 3);
                }
                return ("没有勾选分区".into(), message.to_string());
            }
            let Some(parent) = choose_system_path("dir", "选择回读文件夹的保存位置", "", false)
                .and_then(|v| v.into_iter().next())
            else {
                if let Some(sink) = ui_sink() {
                    sink.log("已取消读取分区", 2);
                }
                return ("已取消".into(), String::new());
            };
            let out = match create_readback_dir(Path::new(&parent)) {
                Ok(dir) => dir.to_string_lossy().into_owned(),
                Err(e) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&e, 3);
                    }
                    return ("创建回读文件夹失败".into(), e);
                }
            };
            if let Some(sink) = ui_sink() {
                sink.log(&format!("回读保存目录：{out}"), 1);
                sink.log(
                    &format!("开始回读 {} 个分区：{}", names.len(), names.join("、")),
                    1,
                );
            }
            let mut extra = vec!["--out".to_string(), out];
            for name in &names {
                extra.push("--partition".into());
                extra.push(name.clone());
            }
            submit_edl("读取分区", "read", extra)
        }
        "baseband-backup" => {
            let out = state_dir()
                .join("baseband")
                .join(Local::now().format("%Y%m%d-%H%M%S").to_string())
                .to_string_lossy()
                .into_owned();
            submit_edl("备份基带分区", "baseband-backup", vec!["--out".into(), out.clone()])
        }
        "write-gpt" => {
            let name = format!("gpt_main{}.bin", context.lun);
            let candidate = if context.dir.is_empty() {
                state_dir().join(&name)
            } else {
                std::path::Path::new(&context.dir).join(&name)
            };
            if !candidate.is_file() {
                let message = "找不到要写入的分区表文件，请先用「读取分区表文件」导出一份并放到固件文件夹里".to_string();
                if let Some(sink) = ui_sink() {
                    sink.log(&message, 3);
                }
                return ("缺少分区表文件".to_string(), message);
            }
            submit_edl(
                "写入分区表",
                "write-gpt",
                vec!["--file".into(), candidate.to_string_lossy().into_owned()],
            )
        }
        "export-gpt" => {
            // 导出需要先读一次分区表并落盘成 CSV；这里复用 read-gpt 的原始 bin + 解析。
            let out = state_dir().join(format!("gpt_main{}.bin", context.lun));
            if let Some(dir) = Some(state_dir()) {
                let _ = std::fs::create_dir_all(&dir);
            }
            submit_edl(
                "读取分区表文件",
                "read-gpt",
                vec!["--output".into(), out.to_string_lossy().into_owned()],
            )
        }
        "mtk-da" => {
            if context.dir.is_empty() {
                return ("请先选择 MTK 固件文件夹".into(), String::new());
            }
            let da = find_first_with_ext(&context.dir, &["bin", "da"]);
            match da {
                Some(path) => {
                    dispatch_single(&format!("cli mtk da --file \"{}\"", path.display()))
                }
                None => ("没有找到 MTK 引导文件".into(), "请确认固件文件夹里包含 MTK 引导文件".into()),
            }
        }
        // ── MTK 模式按钮（BROM/DA + scatter）──────────────────────
        //
        // 🔴 这些必须走 MTK 自己的链路。之前 MTK 模式的「读分区表」走的是
        //    m:connect-read-gpt（高通 EDL），在 MTK 设备上必然超时 ——
        //    用户看到的就是「点了没反应」。
        //
        // 「读分区表」在 MTK 下 = **解析 scatter 文件**（本地、不需要设备），
        // 把分区名 / 镜像 / 大小铺进左侧表格，与线刷包内容一一对应。
        "mtk-read-table" => {
            let context = menu_ctx();
            if !context.dir.is_empty() {
                if let Some(scatter) = find_mtk_scatter(&context.dir) {
                    if let Some(sink) = ui_sink() {
                        sink.log("正在读取分区表文件…", 2);
                    }
                    let info = kun_mtk::scatter::parse_file(&scatter);
                    if !info.valid {
                        let message = if info.error_message.is_empty() {
                            "分区表文件解析失败".to_string()
                        } else {
                            info.error_message.clone()
                        };
                        if let Some(sink) = ui_sink() {
                            sink.log(&format!("分区表文件解析失败：{message}"), 3);
                        }
                        return ("分区表文件无效".into(), message);
                    }
                    let count = apply_scatter_partitions(&info);
                    let total: u64 = info.partitions.iter().map(|p| p.size).sum();
                    let summary = format!(
                        "已读取分区表：{} 个分区（{} / {}，共 {}）",
                        count,
                        if info.chip_name.is_empty() { "未知" } else { &info.chip_name },
                        if info.storage_name.is_empty() { "未知" } else { &info.storage_name },
                        human_size(total)
                    );
                    if let Some(sink) = ui_sink() {
                        sink.log(&summary, 1);
                    }
                    return ("完成".into(), summary);
                }
            }
            // 没有 scatter：与 EDL 一样直接从设备读 GPT（需要 BROM + DA）。
            if let Some(sink) = ui_sink() {
                sink.log("资料目录里没有 scatter 分区表，改为从设备读取分区表（BROM → DA）…", 2);
            }
            mtk_read_device_gpt()
        }
        // MTK功能 › 从设备读分区表：不依赖本地 scatter，走 BROM → DA → 读 GPT
        // （参考 LiteMtk / penumbra 的 device_info().partitions，得到设备真实分区表）。
        "mtk-read-gpt" => mtk_read_device_gpt(),
        // MTK 读分区：按勾选分区从设备读回字节（真实 BROM + DA 读回链路，参考 penumbra readPartition）
        "mtk-read-partition" => {
            let context = menu_ctx();
            if checked_partition_names().is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("请先勾选要读取的分区", 3);
                }
                return ("没有勾选分区".into(), String::new());
            }
            let port = match resolve_mtk_port(&context) {
                Ok(p) => p,
                Err(message) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("读取 MTK 分区：{message}"), 3);
                    }
                    return ("没有发现 MTK 端口".into(), message);
                }
            };
            let (preloader, _, da) = mtk_files_snapshot();
            let da = if da.is_empty() {
                find_mtk_da(&context.dir).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
            } else {
                da
            };
            if da.is_empty() {
                let message = "缺少 MTK 引导文件（DA）：请选择含 DA 的固件文件夹，或在「引导文件」里手动选择";
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("读取 MTK 分区：{message}"), 3);
                }
                return ("缺少 MTK 引导文件".into(), message.to_string());
            }
            let (jobs, skipped) = mtk_checked_jobs();
            if jobs.is_empty() {
                if let Some(sink) = ui_sink() {
                    let detail = if skipped.is_empty() {
                        "请先点「读分区表」读取分区信息".to_string()
                    } else {
                        skipped.iter().take(3).cloned().collect::<Vec<_>>().join("、")
                    };
                    sink.log(&format!("勾选的分区还不能读取：{detail}"), 3);
                }
                return ("缺少分区信息".into(), String::new());
            }
            // 读回目录：资料目录下 readback/，与 SP Flash Tool 的读回产物习惯一致；
            // 没选资料目录（设备 GPT 模式）时落到状态目录，仍然可读。
            let out_dir = if context.dir.trim().is_empty() {
                state_dir().join("mtk-readback")
            } else {
                std::path::Path::new(&context.dir).join("readback")
            };
            if let Err(e) = std::fs::create_dir_all(&out_dir) {
                let message = format!("创建保存文件夹失败：{e}");
                if let Some(sink) = ui_sink() {
                    sink.log(&message, 3);
                }
                return ("创建保存文件夹失败".into(), message);
            }
            let jobs_path = state_dir().join("mtk-read-jobs.json");
            let body = serde_json::Value::Array(jobs.clone());
            if let Err(e) = std::fs::write(
                &jobs_path,
                serde_json::to_string_pretty(&body).unwrap_or_default(),
            ) {
                let message = format!("准备读取任务失败：{e}");
                if let Some(sink) = ui_sink() {
                    sink.log(&message, 3);
                }
                return ("读取任务准备失败".into(), message);
            }
            if let Some(sink) = ui_sink() {
                sink.log(
                    &format!("开始读取 {} 个分区，保存到：{}", jobs.len(), out_dir.display()),
                    1,
                );
                if !skipped.is_empty() {
                    sink.log(&format!("已跳过 {} 个分区：{}", skipped.len(), skipped.iter().take(3).cloned().collect::<Vec<_>>().join("、")), 2);
                }
            }
            clear_partition_row_status();
            let mut args = vec![
                "mtk".to_string(),
                "read".to_string(),
                "--port".to_string(),
                port,
                "--da".to_string(),
                da,
                "--jobs".to_string(),
                jobs_path.to_string_lossy().into_owned(),
                "--out".to_string(),
                out_dir.to_string_lossy().into_owned(),
            ];
            if !preloader.is_empty() {
                args.push("--preloader".into());
                args.push(preloader);
            }
            run_mtk_task("读取 MTK 分区", "读取 MTK 分区", args)
        }
        // MTK 擦分区：按勾选分区走 BROM/DA FORMAT 擦除（不可回滚，UI 已做二次确认）
        "mtk-erase-selected" => {
            let context = menu_ctx();
            if checked_partition_names().is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("请先勾选要擦除的分区", 3);
                }
                return ("没有勾选分区".into(), String::new());
            }
            let port = match resolve_mtk_port(&context) {
                Ok(p) => p,
                Err(message) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("擦除 MTK 分区：{message}"), 3);
                    }
                    return ("没有发现 MTK 端口".into(), message);
                }
            };
            let (preloader, _, da) = mtk_files_snapshot();
            let da = if da.is_empty() {
                find_mtk_da(&context.dir).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
            } else {
                da
            };
            if da.is_empty() {
                let message = "缺少 MTK 引导文件（DA）：请选择含 DA 的固件文件夹，或在「引导文件」里手动选择";
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("擦除 MTK 分区：{message}"), 3);
                }
                return ("缺少 MTK 引导文件".into(), message.to_string());
            }
            let (jobs, skipped) = mtk_checked_jobs();
            if jobs.is_empty() {
                if let Some(sink) = ui_sink() {
                    let detail = if skipped.is_empty() {
                        "请先点「读分区表」读取分区信息".to_string()
                    } else {
                        skipped.iter().take(3).cloned().collect::<Vec<_>>().join("、")
                    };
                    sink.log(&format!("勾选的分区还不能擦除：{detail}"), 3);
                }
                return ("缺少分区信息".into(), String::new());
            }
            let jobs_path = state_dir().join("mtk-erase-jobs.json");
            let body = serde_json::Value::Array(jobs.clone());
            if let Err(e) = std::fs::write(
                &jobs_path,
                serde_json::to_string_pretty(&body).unwrap_or_default(),
            ) {
                let message = format!("准备擦除任务失败：{e}");
                if let Some(sink) = ui_sink() {
                    sink.log(&message, 3);
                }
                return ("擦除任务准备失败".into(), message);
            }
            if let Some(sink) = ui_sink() {
                sink.log(
                    &format!("开始擦除 {} 个分区（擦除后无法恢复）", jobs.len()),
                    2,
                );
                if !skipped.is_empty() {
                    sink.log(&format!("已跳过 {} 个分区：{}", skipped.len(), skipped.iter().take(3).cloned().collect::<Vec<_>>().join("、")), 2);
                }
            }
            clear_partition_row_status();
            let mut args = vec![
                "mtk".to_string(),
                "erase".to_string(),
                "--port".to_string(),
                port,
                "--da".to_string(),
                da,
                "--jobs".to_string(),
                jobs_path.to_string_lossy().into_owned(),
                "--yes".to_string(),
            ];
            if !preloader.is_empty() {
                args.push("--preloader".into());
                args.push(preloader);
            }
            run_mtk_task("擦除 MTK 分区", "擦除 MTK 分区", args)
        }
        // MTK 写分区（可视化刷写）：
        //   · 勾选了分区 → 只写勾选项，每行用各自绑定的镜像（双击行可换镜像）；
        //   · 没勾选 → 沿用整包刷写（scatter 全量），菜单「开始刷写」直接可用。
        "mtk-flash" => {
            let context = menu_ctx();
            if !checked_partition_names().is_empty() {
                let (jobs, skipped) = mtk_checked_write_jobs(&context.dir);
                if jobs.is_empty() {
                    let detail = if skipped.is_empty() {
                        "勾选的分区都缺少写入信息".to_string()
                    } else {
                        skipped.iter().take(3).cloned().collect::<Vec<_>>().join("、")
                    };
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("无法写入：{detail}"), 3);
                    }
                    return ("没有可写入的分区".into(), detail);
                }
                let port = match resolve_mtk_port(&context) {
                    Ok(p) => p,
                    Err(message) => {
                        if let Some(sink) = ui_sink() {
                            sink.log(&format!("写 MTK 分区：{message}"), 3);
                        }
                        return ("没有发现 MTK 端口".into(), message);
                    }
                };
                let (preloader, _, da) = mtk_files_snapshot();
                let da = if da.is_empty() {
                    find_mtk_da(&context.dir)
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default()
                } else {
                    da
                };
                if da.is_empty() {
                    let message = "缺少 MTK 引导文件（DA）：请选择含 DA 的固件文件夹，或在「引导文件」里手动选择";
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("写 MTK 分区：{message}"), 3);
                    }
                    return ("缺少 MTK 引导文件".into(), message.to_string());
                }
                let jobs_path = state_dir().join("mtk-jobs.json");
                let _ = std::fs::create_dir_all(state_dir());
                let body = serde_json::Value::Array(jobs.clone());
                if let Err(e) = std::fs::write(
                    &jobs_path,
                    serde_json::to_string_pretty(&body).unwrap_or_default(),
                ) {
                    let message = format!("准备刷写任务失败：{e}");
                    if let Some(sink) = ui_sink() {
                        sink.log(&message, 3);
                    }
                    return ("刷写任务准备失败".into(), message);
                }
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("准备写入 {} 个分区（按勾选与绑定镜像）", jobs.len()), 1);
                    if !skipped.is_empty() {
                        sink.log(
                            &format!(
                                "已跳过 {} 个分区：{}",
                                skipped.len(),
                                skipped.iter().take(3).cloned().collect::<Vec<_>>().join("、")
                            ),
                            2,
                        );
                    }
                }
                let mut args = vec![
                    "mtk".to_string(),
                    "flash".to_string(),
                    "--port".to_string(),
                    port,
                    "--da".to_string(),
                    da,
                    "--jobs".to_string(),
                    jobs_path.to_string_lossy().into_owned(),
                    "--yes".to_string(),
                ];
                if !preloader.is_empty() {
                    args.push("--preloader".into());
                    args.push(preloader);
                }
                // 后台执行 + NDJSON 实时回填：进度条与分区状态列同步走（可视化刷写）。
                clear_partition_row_status();
                return run_mtk_task("刷写 MTK 分区", "刷写 MTK 分区", args);
            }
            // 没勾选任何分区：整包刷写（原有 scatter 全量链路，菜单「开始刷写」）。
            if context.dir.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("请先勾选要写入的分区，或选择 MTK 固件文件夹整包刷写", 3);
                }
                return ("请先选择固件文件夹".into(), String::new());
            }
            let Some(scatter) = find_mtk_scatter(&context.dir) else {
                if let Some(sink) = ui_sink() {
                    sink.log("这个文件夹里没有找到分区表文件", 3);
                }
                return ("找不到分区表文件".into(), String::new());
            };
            if let Some(sink) = ui_sink() {
                sink.log("正在读取分区表文件…", 2);
            }
            let info = kun_mtk::scatter::parse_file(&scatter);
            if !info.valid {
                let message = if info.error_message.is_empty() {
                    "分区表文件解析失败".to_string()
                } else {
                    info.error_message.clone()
                };
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("分区表文件解析失败：{message}"), 3);
                }
                return ("分区表文件无效".into(), message);
            }
            if let Some(sink) = ui_sink() {
                sink.log(
                    &format!(
                        "已读取分区表：{} 个分区（{} / {}）",
                        info.partitions.len(),
                        if info.chip_name.is_empty() { "未知" } else { &info.chip_name },
                        if info.storage_name.is_empty() { "未知" } else { &info.storage_name },
                    ),
                    1,
                );
            }

            // 生成 jobs.json（只保留有镜像文件且文件真实存在的分区）
            let mut jobs = Vec::new();
            let mut skipped = Vec::new();
            for part in &info.partitions {
                if part.name.trim().is_empty() {
                    continue;
                }
                let path = if part.absolute_file_path.is_empty() {
                    std::path::Path::new(&context.dir).join(&part.file_name)
                } else {
                    std::path::PathBuf::from(&part.absolute_file_path)
                };
                if !path.is_file() {
                    skipped.push(format!("{}（文件缺失）", part.name));
                    continue;
                }
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                if size == 0 {
                    skipped.push(format!("{}（空文件）", part.name));
                    continue;
                }
                jobs.push(serde_json::json!({
                    "name": part.name,
                    "file_path": path.to_string_lossy(),
                    "addr": part.start_address,
                    "size": part.size,
                    "region": part.region,
                }));
            }
            if jobs.is_empty() {
                let message = "分区表里没有可以刷写的分区（镜像文件缺失或为空）".to_string();
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("无法刷写：{message}"), 3);
                }
                return ("没有可刷写的分区".into(), message);
            }
            if let Some(sink) = ui_sink() {
                sink.log(
                    &format!("准备刷写 {} 个分区", jobs.len()),
                    1,
                );
                if !skipped.is_empty() {
                    sink.log(&format!("已跳过 {} 个分区：{}", skipped.len(), skipped.iter().take(3).cloned().collect::<Vec<_>>().join("、")), 2);
                }
            }

            let jobs_path = state_dir().join("mtk-jobs.json");
            let _ = std::fs::create_dir_all(state_dir());
            let body = serde_json::Value::Array(jobs.clone());
            if let Err(e) = std::fs::write(
                &jobs_path,
                serde_json::to_string_pretty(&body).unwrap_or_default(),
            ) {
                let message = format!("准备刷写任务失败：{e}");
                if let Some(sink) = ui_sink() {
                    sink.log(&message, 3);
                }
                return ("刷写任务准备失败".into(), message);
            }

            // 端口 + DA
            let port = match resolve_mtk_port(&context) {
                Ok(p) => p,
                Err(message) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("刷写 MTK 固件：{message}"), 3);
                    }
                    return ("没有发现 MTK 端口".into(), message);
                }
            };
            let (preloader, _, da) = mtk_files_snapshot();
            // 与 mtk-read/erase 一致：界面没手动选 DA 时按固件目录自动发现。
            let da = if da.is_empty() {
                find_mtk_da(&context.dir)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default()
            } else {
                da
            };
            if da.is_empty() {
                let message = "缺少 MTK 引导文件（DA）：请选择含 DA 的固件文件夹，或在「引导文件」里手动选择";
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("刷写 MTK 固件：{message}"), 3);
                }
                return ("缺少 MTK 引导文件".into(), message.to_string());
            }

            let mut args = vec![
                "mtk".to_string(),
                "flash".to_string(),
                "--port".to_string(),
                port,
                "--da".to_string(),
                da,
                "--jobs".to_string(),
                jobs_path.to_string_lossy().into_owned(),
                "--yes".to_string(),
            ];
            if !preloader.is_empty() {
                args.push("--preloader".into());
                args.push(preloader);
            }
            // 后台执行 + NDJSON 实时回填：进度条与分区状态列同步走（可视化刷写）。
            clear_partition_row_status();
            run_mtk_task("刷写 MTK 固件", "刷写 MTK 固件", args)
        }
        "flash-package" => {
            // 勾选了分区行：只写所选分区绑定的镜像（单刷一个 img 也走这里）。
            // 没有勾选行才按旧逻辑整包刷 rawprogram 配置。
            let picked = match checked_edl_image_jobs(&context.dir) {
                Ok(v) => v,
                Err(message) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("写入分区：{message}"), 3);
                    }
                    return ("不能写入所选分区".into(), message);
                }
            };
            if !picked.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("按勾选写入 {} 个分区（只写绑定的镜像）", picked.len()), 2);
                }
                let mut extra = Vec::new();
                for (name, path) in &picked {
                    extra.push("--image".into());
                    extra.push(format!("{name}={path}"));
                }
                if context.auto_reboot {
                    extra.push("--reboot".into());
                }
                return submit_edl("写入分区", "flash", extra);
            }
            if context.dir.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("请先在「资料目录」选择固件文件夹", 3);
                }
                return ("请先选择固件文件夹".into(), String::new());
            }
            // FBD 模式点「刷入分区」走的是 EDL/Firehose 刷写：
            // 设备在 fastbootd 状态时打不开 9008，先提示清楚。
            if context.mode == "FBD" {
                if let Some(sink) = ui_sink() {
                    sink.log("正在通过 EDL 刷入固件：请确认设备已进入 9008 刷机模式（FastbootD 模式下无法刷入）", 2);
                }
            }
            let mut extra = vec!["--package".into(), context.dir.clone()];
            if context.keep_data {
                // 保数据：跳过 userdata / metadata（由 CLI 的 rawprogram 过滤实现）
                extra.push("--keep-data".into());
            }
            if context.auto_reboot {
                extra.push("--reboot".into());
            }
            if context.ab_flash {
                // A/B 通刷：整包里只有单槽（xxx_a）镜像时，另一个槽位 xxx_b 也写同一份。
                extra.push("--ab-flash".into());
            }
            submit_edl("写入分区", "flash", extra)
        }

        // ═══ 快捷操作（图10）══════════════════════════════════════════
        // 这些都要真的能跑：能落地的走 adb/fastboot/CLI，落不了的明确说明原因，
        // 不做「点了没反应」的假按钮。

        // ── 一键进 EDL ──────────────────────────────────────────
        "kick-edl-mi" => kick_edl_mi(),
        "kick-edl-lenovo" => kick_edl_lenovo(),
        "kick-edl-oem" => adb_then_fastboot(
            "免 BL 进 EDL",
            &[&["reboot", "edl"]],
            &[&["oem", "edl"]],
        ),
        // ── 解锁与清锁 ──────────────────────────────────────────
        "mi-factory-reset" => {
            if let Some(sink) = ui_sink() {
                sink.log("恢复出厂设置需要设备处于 Fastboot 模式，且会清除所有用户数据", 2);
            }
            fastboot_chain("小米助手恢复出厂", &[&["-w"]])
        }
        // ── Fastboot 工具 ───────────────────────────────────────
        "fb-switch-slot" => {
            let (a, b) = fastboot_slot_state();
            let target = if b > a { "a" } else { "b" };
            if let Some(sink) = ui_sink() {
                sink.log(&format!("当前槽位：a={a}，b={b}；正在切换到 {target} 槽"), 2);
            }
            fastboot_chain("切换 A/B 槽位", &[&["--set-active", target]])
        }
        "fb-getvar-all" => run_tool_logged(
            "FB 改机 · getvar all",
            &tools::ToolsPaths::detect().fastboot,
            &["getvar", "all"],
        ),
        // ── FB 快捷操作（模式区按钮）────────────────────────────
        // 读分区表：`fastboot getvar all` 拿不到分区 —— 用 `fastboot fetch` 太慢，
        // 直接读 lu 表的办法只有 loader 特定命令；这里用「列出分区 + 大小」的
        // 近似实现（tools::fastboot_partitions 走 `fastboot getvar partition-size:*`）。
        "fb-read-partitions" => {
            let paths = tools::ToolsPaths::detect();
            match tools::fastboot_partitions(&paths) {
                Ok(list) => {
                    apply_fastboot_partitions(&list);
                    let total: u64 = list.iter().map(|(_, n)| *n).sum();
                    (
                        format!("读到 {} 个分区（共 {}）", list.len(), human_size(total)),
                        list.iter().map(|(n, s)| format!("{n}\t{}", human_size(*s))).collect::<Vec<_>>().join("\n"),
                    )
                }
                Err(e) => ("读分区表失败：{e}".to_string().replace("{e}", &e), e),
            }
        }
        "fb-flash-package" => flash_fastboot_selected("写分区"),
        "fb-erase-selected" => erase_fastboot_selected(),
        // ── 小米线刷（FB 模式「选刷机包」/「解析刷机包」）────────────
        //
        // 小米线刷 / fastboot 包通常**没有 rawprogram XML**（用户反馈：「fastboot 模式
        // 无法选择 xml，需要自动识别里面的 img 文件」）。解析顺序：
        //   ① rawprogram*.xml —— 有就与 EDL 同一份解析器；
        //   ② flash_all*.bat  —— `fastboot [%*] flash <分区> <镜像>`；
        //   ③ 目录里的 *.img  —— XML / bat 都没有时按文件名（去 .img）自动铺分区表。
        // 具体实现在 `fb_parse_fastboot_package`（on_choose_dir 的 FB 分支也调它）。
        "fb-parse-script" => {
            let context = menu_ctx();
            let sink = ui_sink();
            let opts = XiaomiFlashOptions {
                relock: context.relock,
                keep_data: context.keep_data,
                strip_checks: context.strip_checks,
            };
            fb_parse_fastboot_package(&context.dir, &opts, &|text, level| {
                if let Some(s) = &sink {
                    s.log(text, level);
                }
            })
        }
        // ── FastbootD（FBD 模式「选镜像 / 解析镜像」）──────────────
        // 用户反馈（2026-12-20）：「fastbootd 也得目录里面 img 文件」。
        // FastbootD 的包 = OTA 解包后的 *.img 目录；同样按 flash_all*.bat → .img 自动铺表
        //（不认识 rawprogram XML —— 那是 9008/EDL 包用的）。
        "fbd-parse-images" => {
            let context = menu_ctx();
            let sink = ui_sink();
            fbd_parse_package(&context.dir, &|text, level| {
                if let Some(s) = &sink {
                    s.log(text, level);
                }
            })
        }
        "shortcut-list" => {
            // 快捷指令清单：把所有 m: 动作列出来（给「快捷指令」菜单项用）
            let items: &[&str] = &[
                "m:reboot-system", "m:reboot-edl", "m:reboot-recovery", "m:reboot-fastbootd",
                "m:reboot-fastboot", "m:kick-edl-mi", "m:kick-edl-lenovo", "m:kick-edl-oem",
                "m:mi-factory-reset", "m:fb-switch-slot", "m:fb-getvar-all",
                "m:one-click-root", "m:root-adb-enable", "m:root-diag-port", "m:adb-mtp", "m:install-apk",
                "m:scrcpy-start", "m:gen-ocdt",
            ];
            (
                format!("共 {} 条快捷指令", items.len()),
                items.iter().map(|s| s.trim_start_matches("m:")).collect::<Vec<_>>().join("\n"),
            )
        }
        // ── ROOT / ADB ──────────────────────────────────────────
        // 一键 ROOT：脱机修补 boot / init_boot → Fastboot / FastbootD 刷入 → 开机装面具。
        // 需要先在小窗里选好面具与镜像，界面入口（on_run）在后台线程执行；这里保留同步分支给 dispatch_action 直调。
        "one-click-root" => {
            let mut log = |text: &str, level: i32| {
                if let Some(sink) = ui_sink() {
                    sink.log(text, level);
                }
            };
            let mut status = |_: &str| {};
            let report = oneclick_root::run(
                &oneclick_root::RootRequest::default(),
                &mut log,
                &mut status,
            );
            (report.status, report.output)
        }
        "root-adb-enable" => {
            // 先 adb root，再改 adb_enabled / development_settings_enabled
            let paths = tools::ToolsPaths::detect();
            let Some(serial) = first_adb_serial(&paths) else {
                if let Some(sink) = ui_sink() {
                    sink.log("没有发现 ADB 设备，请先连接手机并开启 USB 调试", 3);
                }
                return ("没有发现 ADB 设备".to_string(), String::new());
            };
            if let Some(sink) = ui_sink() {
                sink.log("正在获取 root 权限…", 2);
            }
            let _ = tools::run(&paths.adb, &["-s", &serial, "root"]);
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let cmds = [
                "settings put global adb_enabled 1",
                "settings put global development_settings_enabled 1",
                "setprop persist.adb.notify 1",
            ];
            let mut out = Vec::new();
            for cmd in cmds {
                match tools::adb_shell(&paths, &serial, cmd) {
                    Ok(o) => out.push(format!("$ {cmd}\n{}", o.combined().trim())),
                    Err(e) => out.push(format!("$ {cmd}\n✗ {e}")),
                }
            }
            if let Some(sink) = ui_sink() {
                sink.log("已开启 USB 调试（部分机型需重启手机后生效）", 1);
            }
            ("已开启 USB 调试".to_string(), out.join("\n"))
        }
        "root-diag-port" => {
            // 开高通诊断端口（基带端口），改 persist.sys.usb.config
            let paths = tools::ToolsPaths::detect();
            let Some(serial) = first_adb_serial(&paths) else {
                if let Some(sink) = ui_sink() {
                    sink.log("没有发现 ADB 设备，请先连接手机并开启 USB 调试", 3);
                }
                return ("没有发现 ADB 设备".to_string(), String::new());
            };
            let cmds = [
                "setprop persist.sys.usb.config diag,adb",
                "setprop sys.usb.config diag,adb",
                "start diag_mdlog 2>/dev/null || true",
            ];
            let mut out = Vec::new();
            for cmd in cmds {
                match tools::adb_shell(&paths, &serial, cmd) {
                    Ok(o) => out.push(format!("$ {cmd}\n{}", o.combined().trim())),
                    Err(e) => out.push(format!("$ {cmd}\n✗ {e}")),
                }
            }
            if let Some(sink) = ui_sink() {
                sink.log("已开启高通基带端口，设备管理器里应出现 Qualcomm HS-USB Diagnostics", 1);
            }
            ("已开启诊断端口".to_string(), out.join("\n"))
        }
        "adb-mtp" => {
            // 切到文件传输（MTP）
            let paths = tools::ToolsPaths::detect();
            let Some(serial) = first_adb_serial(&paths) else {
                if let Some(sink) = ui_sink() {
                    sink.log("没有发现 ADB 设备，请先连接手机并开启 USB 调试", 3);
                }
                return ("没有发现 ADB 设备".to_string(), String::new());
            };
            let cmds = [
                "setprop persist.sys.usb.config mtp,adb",
                "setprop sys.usb.config mtp,adb",
            ];
            let mut out = Vec::new();
            for cmd in cmds {
                match tools::adb_shell(&paths, &serial, cmd) {
                    Ok(o) => out.push(o.combined().trim().to_string()),
                    Err(e) => out.push(format!("✗ {e}")),
                }
            }
            if let Some(sink) = ui_sink() {
                sink.log("已切换为文件传输模式（MTP）", 1);
            }
            ("已切换到文件传输".to_string(), out.join("\n"))
        }
        "install-apk" => {
            let Some(path) = choose_system_path(
                "file",
                "选择 APK",
                "APK (*.apk)|*.apk|所有文件 (*.*)|*.*",
                false,
            )
            .and_then(|v| v.first().cloned()) else {
                if let Some(sink) = ui_sink() {
                    sink.log("已取消安装 APK", 2);
                }
                return ("已取消安装".to_string(), String::new());
            };
            run_tool_logged("安装 APK", &tools::ToolsPaths::detect().adb, &["install", "-r", &path])
        }
        // ── 固件校验（SHA-256）──────────────────────────────────
        // 2027-01-01：安卓工具箱卡片页删除后，原「固件校验」卡片没有入口了；
        // 用户要求把这类工具重新放进顶部菜单（辅助功能 → 固件校验）。
        // 弹原生文件框选文件 → 流式算 SHA-256 → 结果写进操作日志 + 状态栏输出。
        "verify-firmware" => {
            use sha2::{Digest, Sha256};
            let Some(path) = choose_system_path(
                "file",
                "选择要校验的固件/镜像文件",
                "固件与镜像 (*.img;*.bin;*.zip;*.ofp;*.ops;*.ozip;*.pac;*.tar;*.md5)|*.img;*.bin;*.zip;*.ofp;*.ops;*.ozip;*.pac;*.tar;*.md5|所有文件 (*.*)|*.*",
                false,
            )
            .and_then(|v| v.into_iter().next()) else {
                return ("已取消".to_string(), String::new());
            };
            let digest = (|| -> std::io::Result<(u64, String)> {
                use std::io::Read;
                let mut file = std::fs::File::open(&path)?;
                let mut hasher = Sha256::new();
                let mut buf = vec![0u8; 1024 * 1024];
                let mut total = 0u64;
                loop {
                    let n = file.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                    total += n as u64;
                }
                Ok((total, format!("{:x}", hasher.finalize())))
            })();
            match digest {
                Ok((size, hex)) => {
                    let name = std::path::Path::new(&path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.clone());
                    if let Some(sink) = ui_sink() {
                        sink.log(
                            &format!(
                                "固件校验 {}（{}）：SHA-256 {}",
                                name,
                                edl_job::human_bytes(size),
                                hex
                            ),
                            1,
                        );
                    }
                    (
                        format!("SHA-256：{hex}"),
                        format!("{}\n大小：{}\nSHA-256：{hex}", path, edl_job::human_bytes(size)),
                    )
                }
                Err(e) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("固件校验失败：{e}"), 3);
                    }
                    ("校验失败".to_string(), e.to_string())
                }
            }
        }
        // ── 生成 OCDT ──────────────────────────────────────────
        // 真正的参数由「生成 OCDT」弹窗收集（ocdt generate 命令在 on_run 里处理）。
        // 这里仅保留菜单映射的兜底提示，不能再写死机型/项目号。
        "gen-ocdt" => (
            "请选择 OCDT 生成参数".to_string(),
            "请从「快捷操作 → 生成 OCDT」打开参数窗口。".to_string(),
        ),
        // ── 其他界面（图1）──────────────────────────────────────
        "extra-tools" => {
            run_cli_logged(
                "附加功能",
                &["storage".to_string(), "rawprogram".to_string(), "--dir".to_string(), menu_ctx().dir],
                "附加功能",
            )
        }
        // 🔴 2026-12-13 用户要求删除「分析 LUN」入口 —— 该按钮已从工作台移除。
        //    保留分支只为兼容外部脚本/快捷指令调用；未知动作会明确报错。
        "analyze-lun" => {
            if let Some(sink) = ui_sink() {
                sink.log("该功能已下线", 3);
            }
            ("该功能已下线".to_string(), String::new())
        }
        "cloud-extract" => {
            if let Some(sink) = ui_sink() {
                sink.log("请先从云端下载固件；当前版本只支持本地解包，请使用「解包OFP」", 2);
            }
            ("需要先下载固件".to_string(), String::new())
        }
        "unpack-ofp" => {
            let dir = menu_ctx().dir;
            if dir.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("请先在「资料目录」选择包含 OFP 安装包的文件夹", 3);
                }
                return ("请先选择固件文件夹".to_string(), String::new());
            }
            match find_first_with_ext(&dir, &["ofp", "ops", "ozip"]) {
                Some(file) => {
                    let file_label = file
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| file.display().to_string());
                    if let Some(sink) = ui_sink() {
                        sink.log(
                            &format!(
                                "正在解包 {}（{}）…",
                                file_label,
                                std::fs::metadata(&file)
                                    .map(|m| edl_job::human_bytes(m.len()))
                                    .unwrap_or_else(|_| "未知大小".to_string())
                            ),
                            1,
                        );
                    }
                    // 真实解析（kun-storage::oppackage，有单测）
                    let info = match kun_storage::oppackage::inspect(&file) {
                        Ok(v) => v,
                        Err(e) => {
                            if let Some(sink) = ui_sink() {
                                sink.log(&format!("解包失败：{e}"), 3);
                            }
                            return ("解包失败".to_string(), e);
                        }
                    };
                    if let Some(sink) = ui_sink() {
                        sink.log(
                            &format!(
                                "安装包格式：{}，共 {} 个文件（其中镜像 {} 个，合计 {}）",
                                info.kind.label(),
                                info.entries.len(),
                                info.images().count(),
                                edl_job::human_bytes(info.total_image_bytes())
                            ),
                            1,
                        );
                        if !info.device.is_empty() || !info.version.is_empty() {
                            sink.log(
                                &format!("机型：{}，版本：{}",
                                    if info.device.is_empty() { "未知" } else { &info.device },
                                    if info.version.is_empty() { "未知" } else { &info.version }),
                                2,
                            );
                        }
                    }
                    if info.kind == kun_storage::oppackage::PackageKind::Raw {
                        if let Some(sink) = ui_sink() {
                            sink.log("这个文件不是有效的 OFP / OPS 安装包（可能已损坏）", 3);
                        }
                        return ("不是有效的安装包".to_string(), String::new());
                    }
                    let out_dir = std::path::Path::new(&dir).join("ofp-out");
                    let (ok, failed) = kun_storage::oppackage::extract_all_images(&file, &out_dir);
                    if let Some(sink) = ui_sink() {
                        for e in &failed {
                            sink.log(&format!("解出失败：{e}"), 3);
                        }
                        if !ok.is_empty() {
                            sink.log(&format!("已解出 {} 个镜像，保存到：{}", ok.len(), out_dir.display()), 1);
                        }
                    }
                    if ok.is_empty() {
                        return ("没有解出镜像".to_string(), failed.join("\n"));
                    }
                    (
                        format!("已解出 {} 个镜像", ok.len()),
                        ok.join("\n"),
                    )
                }
                None => {
                    if let Some(sink) = ui_sink() {
                        sink.log("这个文件夹里没有找到 OFP / OPS / OZIP 安装包", 3);
                    }
                    ("找不到安装包".to_string(), String::new())
                }
            }
        }
        // 🔴 2026-12-13 用户要求删除「修改分区」「Cust制作」入口 —— 按钮已移除。
        //    保留分支只为兼容外部脚本调用，且明确告知已下线。
        "modify-partition" => {
            if let Some(sink) = ui_sink() {
                sink.log("该功能已下线", 3);
            }
            ("该功能已下线".to_string(), String::new())
        }
        "rec-tools" => {
            if let Some(sink) = ui_sink() {
                sink.log("刷入 Recovery 需要 recovery.img，并让手机处于 Fastboot 模式", 2);
            }
            let dir = menu_ctx().dir;
            let img = std::path::Path::new(&dir).join("recovery.img");
            if !img.is_file() {
                if let Some(sink) = ui_sink() {
                    sink.log("找不到 recovery.img，请把它放到固件文件夹里", 3);
                }
                return ("找不到 recovery.img".to_string(), String::new());
            }
            fastboot_chain("刷入 Recovery", &[&["flash", "recovery", &img.to_string_lossy()]])
        }
        "merge-scatter" => {
            run_cli_logged(
                "合并散包",
                &["storage".to_string(), "rawprogram".to_string(), "--dir".to_string(), menu_ctx().dir],
                "合并散包",
            )
        }
        "make-cust" => {
            if let Some(sink) = ui_sink() {
                sink.log("该功能已下线", 3);
            }
            ("该功能已下线".to_string(), String::new())
        }
        "mtk-helper" => {
            run_cli_logged("MTK辅助", &["mtk".to_string(), "scan".to_string()], "MTK辅助")
        }
        // ── 敏感分区（persist / modem）：真实读写，强制备份 + 回读校验 ──
        //
        // 这两项以前是直接拒绝。现在实现了，但流程是「先备份、再写、再回读」：
        //   · 没选镜像文件 → 提示先选（修改自己的备份）；
        //   · 带 --partition 时如果给了 --file 就走写回，否则只做读取+十六进制查看。
        // 真正的安全规则在 kun-storage::senspart（有单测）和 CLI 的 sens-write 里。
        "modify-persist" => sensitive_partition_action("persist"),
        "modify-modem" => sensitive_partition_action("modem"),
        // ── MTK 菜单 ────────────────────────────────────────────
        // 四个只读解析命令：弹系统文件框选本地镜像，解析结果回填 MtkBridge。
        // 不碰设备，所以不需要 --yes / 订阅闸门。
        "mtk-gpt-parse" => {
            let Some(path) = pick_mtk_image("GPT 镜像（分区表）") else {
                return ("解析分区表：已取消".into(), String::new());
            };
            run_mtk_parse("解析分区表", &["mtk".into(), "gpt-parse".into(), "--file".into(), path])
        }
        "mtk-bootctrl" => {
            let Some(path) = pick_mtk_image("bootctrl 镜像（A/B 槽位）") else {
                return ("读取 A/B 槽位：已取消".into(), String::new());
            };
            run_mtk_parse("读取 A/B 槽位", &["mtk".into(), "bootctrl".into(), "--file".into(), path])
        }
        "mtk-seccfg" => {
            let Some(path) = pick_mtk_image("seccfg 镜像（安全配置）") else {
                return ("读取安全配置：已取消".into(), String::new());
            };
            run_mtk_parse("读取安全配置", &["mtk".into(), "seccfg".into(), "--file".into(), path])
        }
        "mtk-rpmb" => {
            let Some(path) = pick_mtk_image("RPMB 帧镜像") else {
                return ("读取 RPMB：已取消".into(), String::new());
            };
            run_mtk_parse("读取 RPMB", &["mtk".into(), "rpmb".into(), "--file".into(), path])
        }
        "mtk-scan" => {
            let result = run_cli_logged("检测 MTK 端口", &["mtk".to_string(), "scan".to_string()], "检测 MTK 端口");
            // 端口锁定：扫描结果立刻同步到「串口」下拉框并锁定（之后 watcher 会持续跟口）。
            refresh_mtk_ports_now();
            result
        }
        "mtk-da-info" => {
            let (_, _, da) = MTK_FILES
                .get()
                .and_then(|m| m.lock().ok())
                .map(|g| g.clone())
                .unwrap_or_default();
            // 只选了固件目录、没单独选 DA 时：自动在目录里找 DA（与读分区/刷写同一兜底）。
            // 不能把目录路径直接当文件传给解析器（会报 io 错误）。
            let da = if da.is_empty() {
                find_mtk_da(&menu_ctx().dir).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
            } else {
                da
            };
            if da.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("请先选择 MTK 引导文件", 3);
                }
                return ("缺少 MTK 引导文件".to_string(), String::new());
            }
            run_cli_logged(
                "读取引导信息",
                &["mtk".to_string(), "da".to_string(), "--file".to_string(), da],
                "读取引导信息",
            )
        }
        "repair-fbd" => {
            // FBD 修复：主要是重新刷 vbmeta / 关闭验证
            if let Some(sink) = ui_sink() {
                sink.log("正在关闭系统校验并刷入 vbmeta…", 2);
            }
            fastboot_chain(
                "修复 FastbootD",
                &[&["--disable-verity", "--disable-verification", "flash", "vbmeta", "vbmeta.img"]],
            )
        }
        "repair-op" => {
            if let Some(sink) = ui_sink() {
                sink.log("修复 OPPO 底层需要刷入官方完整固件，单独修复分区风险过高，已停止操作", 3);
            }
            (
                "需要刷入官方完整固件".to_string(),
                "OPPO 底层分散在多个分区，单独修复风险很高，请刷官方完整固件".to_string(),
            )
        }

        // 🔴 `remove-frp` 已按合规要求移除：官网免责声明承诺
        //    「不提供清除 FRP、解锁账号锁或绕过激活验证的功能」。
        //    保留这个匹配分支（而不是彻底删掉）是为了让老的快捷指令/外部脚本
        //    调 `m:remove-frp` 时得到**明确拒绝**，而不是静默落到 `未知动作`。
        //    删除详情见 docs/COMPLIANCE.md §3.1。
        "remove-frp" => {
            if let Some(sink) = ui_sink() {
                sink.log(
                    "该功能已下线：本工具不提供清除开机锁/账号锁的功能（详见免责声明）",
                    3,
                );
            }
            (
                "移除 FRP：该功能未开放".to_string(),
                "已按合规要求移除（不提供清除 FRP / 账号锁功能），详见免责声明".to_string(),
            )
        }

        // 菜单项与命令映射漏配时的显式上报（Slint 侧 `m:unmapped:<item>`）。
        // 必须有处理分支：静默落到「未知动作」会让用户以为点了没反应。
        cmd if cmd.starts_with("unmapped:") => {
            let item = cmd.trim_start_matches("unmapped:");
            let message = format!("菜单项「{item}」还没有对应功能，请反馈给开发者");
            if let Some(sink) = ui_sink() {
                sink.log(&message, 3);
            }
            ("菜单项暂未开放".to_string(), message)
        }

        other => (format!("未知动作：{other}"), String::new()),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
//  快捷操作 / 其他界面 用的辅助函数
// ═══════════════════════════════════════════════════════════════════════════

/// 联想/安卓：先识别 fastboot，再识别 ADB；分别使用对应命令进 EDL。
fn kick_edl_lenovo() -> (String, String) {
    let paths = tools::ToolsPaths::detect();
    let mut trace = Vec::new();
    let fb = tools::run(&paths.fastboot, &["devices"])
        .ok()
        .map(|o| o.ok && o.combined().lines().any(|l| l.to_ascii_lowercase().contains("fastboot")))
        .unwrap_or(false);
    trace.push(format!("识别 fastboot：{fb}"));
    if fb {
        let out = tools::run(&paths.fastboot, &["oem", "reboot-edl"]);
        let ok = out.as_ref().map(|o| o.ok).unwrap_or(false);
        trace.push(format!("fastboot oem reboot-edl：{ok}"));
        return (if ok { "已发送进入 EDL 指令".to_string() } else { "进入 EDL 没有成功，请确认设备处于 Fastboot 模式".to_string() }, trace.join("\n"));
    }
    if let Some(serial) = first_adb_serial(&paths) {
        trace.push(format!("识别 ADB：{serial}"));
        let out = tools::run(&paths.adb, &["-s", &serial, "reboot", "edl"]);
        let ok = out.as_ref().map(|o| o.ok).unwrap_or(false);
        trace.push(format!("adb reboot edl：{ok}"));
        return (if ok { "已发送进入 EDL 指令".to_string() } else { "进入 EDL 没有成功，请确认设备已开启 USB 调试".to_string() }, trace.join("\n"));
    }
    ("没有检测到手机：请先连接手机（Fastboot 或 ADB 模式）".into(), trace.join("\n"))
}

/// 小米踢 EDL：已解锁走 `fastboot oem edl`；未解锁走 FDL 签名流程。
///
/// 2026-12-28 用户反馈「MI 踢 EDL 无法使用」：旧实现直接 `fastboot getvar unlocked`，
/// 既没有超时又在 UI 线程同步执行——手机不在 Fastboot（还在系统里 / 没连上）时
/// fastboot 会一直挂在 `< waiting for any device >` 上不退出，整个界面直接卡死。
/// 现在先带超时探测 `fastboot devices`；没有 Fastboot 设备但检测到 ADB 设备时
/// 自动 `adb reboot bootloader` 并等它进 Fastboot（最多 20 秒）；都没有就明确
/// 报「没有检测到 Fastboot 设备」，不再卡死，也不再弹一个空白的签名窗。
fn kick_edl_mi() -> (String, String) {
    let paths = tools::ToolsPaths::detect();
    let mut fb_devs = tools::fastboot_devices(&paths).unwrap_or_default();

    // 手机还在系统（ADB）里：先重启到 Bootloader，再继续小米的 FDL / oem edl 流程。
    if fb_devs.is_empty() {
        if let Some(serial) = first_adb_serial(&paths) {
            if let Some(sink) = ui_sink() {
                sink.log("检测到手机处于 ADB（系统）模式，正在重启到 Fastboot…", 2);
            }
            let _ = tools::run_timeout(
                &paths.adb,
                &["-s", &serial, "reboot", "bootloader"],
                std::time::Duration::from_secs(15),
            );
            for _ in 0..20 {
                std::thread::sleep(std::time::Duration::from_secs(1));
                fb_devs = tools::fastboot_devices(&paths).unwrap_or_default();
                if !fb_devs.is_empty() {
                    break;
                }
            }
        }
    }

    if fb_devs.is_empty() {
        let msg = "没有检测到 Fastboot 设备：请先让手机进入 Fastboot 模式（或在系统里开启 USB 调试后重试）";
        if let Some(sink) = ui_sink() { sink.log(msg, 3); }
        return ("未检测到 Fastboot 设备".into(), msg.into());
    }

    let serial = fb_devs[0].clone();
    let mut base: Vec<&str> = Vec::new();
    if !serial.is_empty() {
        base.push("-s");
        base.push(serial.as_str());
    }
    let mut getvar = base.clone();
    getvar.extend_from_slice(&["getvar", "unlocked"]);
    let unlocked = tools::run_timeout(&paths.fastboot, &getvar, std::time::Duration::from_secs(15))
        .ok()
        .map(|o| {
            let s = o.combined().to_ascii_lowercase();
            s.contains("unlocked: yes") || s.contains("unlocked yes")
        });
    if unlocked == Some(true) {
        if let Some(sink) = ui_sink() { sink.log("手机已解锁，正在发送进入 EDL 指令…", 2); }
        let mut edl = base.clone();
        edl.extend_from_slice(&["oem", "edl"]);
        if let Ok(out) = tools::run_timeout(&paths.fastboot, &edl, std::time::Duration::from_secs(15)) {
            if out.ok {
                return ("已发送进入 EDL 指令".into(), out.combined());
            }
        }
        if let Some(sink) = ui_sink() { sink.log("没有直接成功，正在尝试 FDL 签名方式进入 EDL…", 2); }
    } else if let Some(sink) = ui_sink() {
        sink.log("手机 BL 未解锁，需要 FDL 签名进入 EDL：正在读取设备信息…", 2);
    }
    fdl_mi_flow()
}

/// 第一个在线 ADB 设备的序列号。
fn first_adb_serial(paths: &tools::ToolsPaths) -> Option<String> {
    tools::adb_devices(paths).ok().and_then(|d| d.first().map(|x| x.serial.clone()))
}

/// MI 踢 EDL：走 C++ 版 FDL 全流程（getvar token → 用户签名 → stage → oem edl → 等 9008）。
/// 与简单 `adb reboot edl` 不同：BL 锁住的机型必须先读设备 blob 并由用户提供 sig。
// Slint 组件句柄不是 Send/Sync，只能放在 UI 线程局部；回调都经 invoke_from_event_loop。
thread_local! {
    static FDL_DIALOG: std::cell::RefCell<Option<FdlDialog>> = const { std::cell::RefCell::new(None) };
    /// 授权弹窗（小米签名 / OPPO VIP 三件套）。顶层函数 open_vip_dialog 使用。
    static VIP_DIALOG: std::cell::RefCell<Option<AuthDialog>> = const { std::cell::RefCell::new(None) };
}

fn fdl_mi_flow() -> (String, String) {
    let Some(sink) = ui_sink() else {
        return ("FDL 未就绪".into(), "界面未就绪，无法打开签名窗".into());
    };
    sink.log("正在读取手机信息…", 2);
    let token_log = sink.clone();
    std::thread::spawn(move || {
        let argv: Vec<String> = ["edl", "fdl-mi", "--phase", "token"]
            .iter().map(|s| s.to_string()).collect();
        let (status, output) = edl_bridge::run_cli_command(&argv)
            .unwrap_or_else(|e| (format!("读取失败：{e}"), e));
        token_log.log(&format!("读取手机信息：{status}"), if status.contains("失败") { 3 } else { 2 });

        let mut blob = String::new();
        let mut unlocked = false;
        let mut error = String::new();
        for line in output.lines() {
            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
            match v["type"].as_str().unwrap_or("") {
                "fdlToken" => {
                    blob = v["data"]["blob"].as_str().unwrap_or("").to_string();
                    unlocked = v["data"]["unlocked"].as_bool().unwrap_or(false);
                }
                "error" => error = v["data"]["message"].as_str().unwrap_or("").to_string(),
                _ => {}
            }
        }
        let log_for_dialog = token_log.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let Ok(dlg) = FdlDialog::new() else { return; };
            dlg.set_blob(blob.into());
            dlg.set_unlocked(unlocked);
            dlg.set_status(error.into());
            let weak_close = dlg.as_weak();
            dlg.on_close_dialog(move || {
                if let Some(d) = weak_close.upgrade() { let _ = d.hide(); }
            });

            let weak_submit = dlg.as_weak();
            let submit_log = log_for_dialog.clone();
            dlg.on_submit(move |sig: slint::SharedString| {
                let sig = sig.to_string();
                if let Some(d) = weak_submit.upgrade() { let _ = d.hide(); }
                submit_log.log("正在提交签名，请稍候…", 2);
                std::thread::spawn({
                    let log = submit_log.clone();
                    move || {
                        let argv: Vec<String> = vec![
                            "edl".into(), "fdl-mi".into(), "--phase".into(), "enter".into(),
                            "--sig".into(), sig, "--yes".into(),
                        ];
                        let (st, out) = edl_bridge::run_cli_command(&argv)
                            .unwrap_or_else(|e| (format!("提交失败：{e}"), e));
                        // CLI 的 NDJSON 里带结果明细（已进入 9008 的端口 / 没等到端口的原因），
                        // 以前只打「完成 / 失败」两个字，用户看不出卡在哪。
                        let mut detail = String::new();
                        for line in out.lines() {
                            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
                            match v["type"].as_str().unwrap_or("") {
                                "result" => {
                                    if v["data"]["enteredEdl"].as_bool() == Some(true) {
                                        detail = match v["data"]["port"].as_str() {
                                            Some(p) if !p.is_empty() => format!("已进入 EDL（9008）：{p}"),
                                            _ => "已进入 EDL（9008）".to_string(),
                                        };
                                    } else if let Some(n) = v["data"]["note"].as_str() {
                                        detail = n.to_string();
                                    }
                                }
                                "error" => {
                                    if let Some(m) = v["data"]["message"].as_str() { detail = m.to_string(); }
                                }
                                _ => {}
                            }
                        }
                        let msg = if detail.is_empty() {
                            st.clone()
                        } else if st == "完成" {
                            detail
                        } else {
                            format!("{st}：{detail}")
                        };
                        log.log(&msg, if st.contains("失败") { 3 } else { 1 });
                        let _ = slint::invoke_from_event_loop(move || {
                            FDL_DIALOG.with(|c| {
                                if let Some(d) = c.borrow().as_ref() { d.set_status(msg.clone().into()); }
                            });
                        });
                    }
                });
            });

            FDL_DIALOG.with(|c| {
                *c.borrow_mut() = Some(dlg);
                if let Some(d) = c.borrow().as_ref() {
                    // 独立弹窗：居中到主窗所在显示器（以前从没设过位置，弹到哪里看系统默认）
                    let anchor = APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade());
                    center_window_before_show(d, anchor.as_ref().map(|a| a.window()), (620.0, 360.0), WindowFrame::Resizable);
                    let _ = d.show();
                }
            });
        });
    });
    ("已弹出签名窗口，请按窗口提示完成操作".into(), "读取手机信息后需要填写签名".into())
}

/// 先试 adb 的若干组命令，全失败再试 fastboot 的若干组。
///
/// 用于「踢 EDL」这类目标：设备可能在系统里（adb），也可能已经在 Bootloader（fastboot）。
fn adb_then_fastboot(label: &str, adb_cmds: &[&[&str]], fb_cmds: &[&[&str]]) -> (String, String) {
    let paths = tools::ToolsPaths::detect();
    let mut trail: Vec<String> = Vec::new();

    if let Some(serial) = first_adb_serial(&paths) {
        for cmd in adb_cmds {
            let mut argv: Vec<&str> = vec!["-s", &serial];
            argv.extend_from_slice(cmd);
            let r = run_tool_bounded(&paths.adb, &argv, 12_000);
            let line = format!("adb {} → {:?}", cmd.join(" "), r.as_ref().map(|o| o.ok).unwrap_or(false));
            trail.push(line.clone());
            if let Ok(out) = &r {
                if out.ok {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("{label}：已通过 ADB 发送指令"), 1);
                    }
                    return ("已发送指令".to_string(), trail.join("\n"));
                }
            }
        }
    }

    for cmd in fb_cmds {
        let r = run_tool_bounded(&paths.fastboot, cmd, 12_000);
        let ok = r.as_ref().map(|o| o.ok).unwrap_or(false);
        trail.push(format!("fastboot {} → {ok}", cmd.join(" ")));
        if ok {
            let out = r.map(|o| o.combined()).unwrap_or_default();
            if let Some(sink) = ui_sink() {
                sink.log(&format!("{label}：已通过 Fastboot 发送指令"), 1);
            }
            return ("已发送指令".to_string(), format!("{}\n{out}", trail.join("\n")));
        }
    }

    if let Some(sink) = ui_sink() {
        sink.log(
            &format!("{label}：操作没有成功，请确认手机已连接并处于对应模式"),
            3,
        );
    }
    ("操作失败".to_string(), trail.join("\n"))
}

/// 依次试若干组 fastboot 命令，第一组成功就返回。
fn fastboot_chain(label: &str, cmds: &[&[&str]]) -> (String, String) {
    let paths = tools::ToolsPaths::detect();
    let mut trail = Vec::new();
    for cmd in cmds {
        let r = tools::run(&paths.fastboot, cmd);
        let ok = r.as_ref().map(|o| o.ok).unwrap_or(false);
        let text = r.as_ref().map(|o| o.combined()).unwrap_or_default();
        trail.push(format!("$ fastboot {}\n{text}", cmd.join(" ")));
        if ok {
            if let Some(sink) = ui_sink() {
                sink.log(&format!("{label}：已完成"), 1);
            }
            return ("完成".to_string(), trail.join("\n"));
        }
    }
    if let Some(sink) = ui_sink() {
        sink.log(&format!("{label}：没有成功，请确认手机已进入 Fastboot 模式并连接电脑"), 3);
    }
    ("失败".to_string(), trail.join("\n"))
}

/// 读当前 A/B 插槽状态（`fastboot getvar current-slot`）。
fn fastboot_slot_state() -> (i32, i32) {
    let paths = tools::ToolsPaths::detect();
    let cur = tools::fastboot_getvar(&paths, "current-slot").unwrap_or_default();
    // 只用来判断「当前非 a 则切 a，否则切 b」
    if cur.trim() == "a" { (1, 0) } else { (0, 1) }
}

/// 跑一条 CLI 命令并把输出写进操作日志（其他界面那几个工具共用）。
/// MTK 只读解析：跑 CLI 命令并把结果回填到 MtkBridge（MTK 页读数区）。
///
/// 与 `run_cli_logged` 的区别：后者只写日志；这里还调
/// [`apply_mtk_readings`] 把结构化读数（分区表 / A/B 槽位 / 锁状态）灌进 UI。
fn run_mtk_parse(label: &str, args: &[String]) -> (String, String) {
    let (status, output) = run_cli_logged(label, args, label);
    apply_mtk_readings(&output);
    (status, output)
}

/// 弹系统文件框选 MTK 镜像（GPT / bootctrl / seccfg / RPMB 的本地副本）。
fn pick_mtk_image(what: &str) -> Option<String> {
    let picked = native_dialog::pick_files(
        &format!("选择 {what}"),
        &[("镜像文件", "*.*"), ("所有文件", "*.*")],
        false,
        "",
    );
    let path = picked.first()?.to_string_lossy().to_string();
    if path.is_empty() { None } else { Some(path) }
}

fn run_cli_logged(label: &str, args: &[String], _tag: &str) -> (String, String) {
    match edl_bridge::run_cli_command(&args) {
        Ok((status, output)) => {
            let ok = !status.contains("失败");
            if let Some(sink) = ui_sink() {
                let summary = summarize_cli_output(&output);
                let no_mtk_devices = output.lines().any(|line| {
                    serde_json::from_str::<Value>(line.trim())
                        .ok()
                        .filter(|v| v.get("type").and_then(Value::as_str) == Some("mtkDevices"))
                        .and_then(|v| v.pointer("/data/devices").cloned())
                        .is_some_and(|devices| devices.as_array().is_some_and(|a| a.is_empty()))
                });
                if ok && no_mtk_devices {
                    sink.log(&format!("{label}：未发现 MTK 设备"), 2);
                    for l in summary.iter().take(6) {
                        sink.log(&format!("  {l}"), 0);
                    }
                } else if ok {
                    sink.log(&format!("{label}：成功"), 1);
                    for l in summary.iter().take(6) {
                        sink.log(&format!("  {l}"), 0);
                    }
                } else {
                    let reason = summary
                        .iter()
                        .find(|l| l.starts_with("✗"))
                        .cloned()
                        .unwrap_or_else(|| plain_text::failure_reason(&output));
                    sink.log(&format!("{label}：{reason}"), 3);
                }
            }
            (status, output)
        }
        Err(e) => {
            if let Some(sink) = ui_sink() {
                sink.log(&format!("{label}：失败（{e}）"), 3);
            }
            (format!("{label}：失败"), e)
        }
    }
}

/// 把 CLI 的 NDJSON 输出翻成几句人话：只取结论，不把原始 JSON / 地址细节写进操作日志。
fn summarize_cli_output(output: &str) -> Vec<String> {
    let mut lines = Vec::new();
    for raw in output.lines() {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(t) else {
            if !t.starts_with('{') && !t.starts_with('[') {
                lines.push(t.to_string());
            }
            continue;
        };
        let kind = v.get("type").and_then(Value::as_str).unwrap_or("");
        let data = v.get("data").cloned().unwrap_or(Value::Null);
        let text = |k: &str| data.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let num = |k: &str| data.get(k).and_then(Value::as_u64).unwrap_or(0);
        match kind {
            "log" => {
                let m = text("message");
                if !m.is_empty() {
                    lines.push(plain_text::humanize(&m));
                }
            }
            "error" => {
                let m = text("message");
                let label = if m.is_empty() { "操作没有成功" } else { m.as_str() };
                lines.push(format!("✗ {}", plain_text::failure_reason(label)));
            }
            "rawprogram" => {
                lines.push(format!(
                    "找到 {} 个刷机配置文件，共 {} 个条目",
                    num("files"),
                    num("entries")
                ));
                if let Some(errs) = data.get("errors").and_then(Value::as_array) {
                    for e in errs.iter().filter_map(|x| x.as_str()).take(3) {
                        lines.push(format!("注意：{}", plain_text::humanize(e)));
                    }
                }
            }
            "mtkDevices" => {
                let devs = data.get("devices").and_then(Value::as_array).cloned().unwrap_or_default();
                if devs.is_empty() {
                    lines.push("没有发现 MTK 设备，请确认手机已通过 USB 连接并处于关机/引导状态".to_string());
                } else {
                    let list: Vec<String> = devs
                        .iter()
                        .map(|d| {
                            let com = d.get("com").and_then(Value::as_str).unwrap_or("");
                            let path = d.get("path").and_then(Value::as_str).unwrap_or("");
                            let pid = d.get("pid").and_then(Value::as_str).unwrap_or("");
                            let stage = d.get("stage").and_then(Value::as_str).unwrap_or("");
                            if !com.is_empty() {
                                format!("{com}（{stage}）")
                            } else if path.starts_with("USB:") {
                                format!("USB {pid} 无 COM 口（{stage}，将尝试 LibUsb 直连）")
                            } else {
                                format!("{stage} {pid}")
                            }
                        })
                        .collect();
                    lines.push(format!("发现 {} 个 MTK 设备：{}", devs.len(), list.join("、")));
                }
            }
            "mtkDa" => lines.push("已读取 MTK 引导文件".to_string()),
            "gptParse" | "gpt" => {
                let count = data.get("partitions").and_then(Value::as_array).map(|a| a.len()).unwrap_or(0);
                lines.push(format!("解析到 {count} 个分区"));
            }
            "bootctrl" => {
                let active = text("activeByPriority");
                let a = data.pointer("/slotA/priority").and_then(Value::as_u64).unwrap_or(0);
                let b = data.pointer("/slotB/priority").and_then(Value::as_u64).unwrap_or(0);
                let cur = if active.is_empty() { "未知".to_string() } else { format!("{active} 槽") };
                lines.push(format!("当前从 {cur} 启动（A 槽优先级 {a}，B 槽优先级 {b}）"));
            }
            "seccfg" => {
                let locked = text("lockState") == "locked";
                lines.push(if locked { "安全配置：已锁定".to_string() } else { "安全配置：已解锁".to_string() });
            }
            "rpmb" => {
                let txt = text("resultText");
                lines.push(format!("RPMB 状态：{}", if txt.is_empty() { "未知".to_string() } else { txt }));
            }
            _ => {}
        }
    }
    lines
}

/// 后台跑一条 MTK 任务（读回/写/擦），NDJSON 事件实时回填进度条与分区状态列。
///
/// 与 EDL 的 `edl_job::spawn` 同款体验：大/小进度条 + 停止按钮 + 刷机历史。
/// 同一时刻只允许一个 MTK 任务（串口排他）。
fn run_mtk_task(label: &str, sub: &str, args: Vec<String>) -> (String, String) {
    let Some(sink) = ui_sink() else {
        return ("界面未就绪".into(), String::new());
    };
    if MTK_BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return ("已有 MTK 任务正在进行".into(), "请等它结束后再试".into());
    }
    let cancel = MTK_CANCEL.get_or_init(|| std::sync::atomic::AtomicBool::new(false));
    cancel.store(false, std::sync::atomic::Ordering::SeqCst);
    let label_own = label.to_string();
    let sub_own = sub.to_string();
    // 进度详情走事件日志（worker 的用户日志 / progress 事件）；
    // 起始那一行由按钮回调的「读取 MTK 分区：已开始」承担，这里不重复刷屏。
    sink.set_info(|app| {
        let bridge = app.global::<crate::ActionBridge>();
        bridge.set_progress(0.0);
        bridge.set_progress_text("".into());
        bridge.set_total_progress(0.0);
        bridge.set_total_progress_text("".into());
        bridge.set_cancelable(true);
    });
    let _handle = std::thread::spawn(move || {
        let ok = edl_bridge::spawn_mtk_events(&args, cancel, |event| {
            let _ = edl_job::handle_event(&sink, event, false);
        });
        let (ok, status) = match ok {
            Ok(true) => (true, String::new()),
            Ok(false) => (false, "操作没有成功".to_string()),
            Err(e) => (false, e),
        };
        let level = if ok { 1 } else { 3 };
        let text = if ok {
            label_own.clone()
        } else {
            let reason = crate::plain_text::failure_reason(&status);
            let extra = crate::plain_text::dedupe_label(&label_own, &reason);
            if extra.is_empty() { label_own.clone() } else { format!("{label_own}：{extra}") }
        };
        sink.log(&text, level);
        sink.set_info(move |app| {
            let bridge = app.global::<crate::ActionBridge>();
            bridge.set_cancelable(false);
            let had_total = !bridge.get_total_progress_text().is_empty() || bridge.get_total_progress() > 0.0;
            if ok {
                bridge.set_progress(1.0);
                bridge.set_progress_text("完成".into());
                if had_total {
                    let prev = bridge.get_total_progress_text().to_string();
                    bridge.set_total_progress(1.0);
                    let text = if prev.is_empty() || prev.starts_with("完成") {
                        "完成".to_string()
                    } else {
                        format!("完成 · {prev}")
                    };
                    bridge.set_total_progress_text(text.into());
                }
            } else {
                let prev = bridge.get_progress_text().to_string();
                bridge.set_progress_text(
                    if prev.is_empty() { "已中止".to_string() } else { format!("已中止 · {prev}") }.into(),
                );
                if had_total {
                    let prev_total = bridge.get_total_progress_text().to_string();
                    bridge.set_total_progress_text(format!("已中止 · {prev_total}").into());
                }
            }
        });
        // 2026-12-22 用户要求「所有功能的记录」：MTK 的读取/检测/刷写/擦除全部记录。
        record_non_edl_operation(&sub_own, ok, &status, &label_own);
        MTK_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
    });
    (format!("{label}：已开始"), String::new())
}

/// 敏感分区（persist / modem）的交互入口。
///
/// 设计：**默认只读**。点一次先做「读取 + 十六进制查看」，让用户看到真实内容；
/// 想写回时再选镜像文件。这样即使误点，也不会直接改写校准/基带数据。
fn sensitive_partition_action(partition: &str) -> (String, String) {
    let backup_dir = state_dir().join("sensitive-backup");
    let _ = std::fs::create_dir_all(&backup_dir);

    // 先读 + 备份（安全动作）
    let mut args = vec![
        "--partition".to_string(),
        partition.to_string(),
        "--out".to_string(),
        backup_dir.to_string_lossy().into_owned(),
    ];
    let context = menu_ctx();
    if !context.port.is_empty() && context.port != "串口" {
        args.push("--port".into());
        args.push(context.port.clone());
    }
    args.push("--lun".into());
    args.push(context.lun.to_string());

    if let Some(sink) = ui_sink() {
        sink.log(
            &format!("正在读取并备份 {partition}（只读，不会修改手机数据）…"),
            2,
        );
    }
    let (ok, output) = match EDL_STATE.get() {
        Some(state) => {
            let sink = ui_sink();
            match sink {
                Some(s) => edl_job::spawn(state, s, &format!("备份 {partition}"), "sens-read", args)
                    .map(|_| (true, String::new()))
                    .unwrap_or_else(|e| (false, e)),
                None => (false, "界面未就绪".to_string()),
            }
        }
        None => (false, "EDL 未初始化".to_string()),
    };
    let _ = output;

    if !ok {
        return ("读取没有启动".to_string(), output);
    }

    // 再问用户要不要写回（选文件；取消就到此为止）
    let Some(path) = choose_system_path(
        "file",
        &format!("选择要写回 {partition} 的镜像（取消 = 只备份不写入）"),
        "分区镜像 (*.bin;*.img)|*.bin;*.img|所有文件 (*.*)|*.*",
        false,
    )
    .and_then(|v| v.first().cloned()) else {
        if let Some(sink) = ui_sink() {
            sink.log(
                &format!("已取消写入：{partition} 没有改动，备份保存在 {}", backup_dir.display()),
                2,
            );
        }
        return (
            "已备份，没有写入".to_string(),
            "用户取消写入，设备未改动".to_string(),
        );
    };

    // 写回（CLI 侧还有 --yes 闸门 + 强制备份 + 回读校验）
    let mut write_args = vec![
        "--partition".to_string(),
        partition.to_string(),
        "--file".to_string(),
        path.clone(),
        "--backup-dir".to_string(),
        backup_dir.to_string_lossy().into_owned(),
    ];
    if !context.port.is_empty() && context.port != "串口" {
        write_args.push("--port".into());
        write_args.push(context.port.clone());
    }
    write_args.push("--lun".into());
    write_args.push(context.lun.to_string());

    if let Some(sink) = ui_sink() {
        sink.log(
            &format!("正在写回 {partition}（写入前会自动备份，写入后会读回校验）"),
            2,
        );
    }
    match EDL_STATE.get().and_then(|state| ui_sink().map(|s| (state, s))) {
        Some((state, sink)) => {
            match edl_job::spawn(state, sink, &format!("写入 {partition}"), "sens-write", write_args) {
                Ok(()) => ("已开始写入".to_string(), format!("{partition} 写入已在后台开始")),
                Err(e) => (format!("写入没有启动：{e}"), e),
            }
        }
        None => ("没有启动写入".to_string(), "设备还没有连接好，请重新连接后重试".to_string()),
    }
}

/// EDL「擦分区」要擦哪些分区：用界面上勾选的分区（保护分区由 CLI 侧清单再兜底）。
/// 以前这里无论什么条件都返回空 Vec，导致 m:erase-part 永远报「没有可擦的分区」。
fn protected_or_default(_context: &WorkbenchCtx) -> Vec<String> {
    checked_partition_names()
}

/// 把 GUI 勾选的分区行转成 EDL 单镜像写入作业（分区名, 绝对镜像路径）。
///
/// · 没有勾选任何行 → `Ok(空)`，调用方走「整包刷写 rawprogram」旧逻辑；
/// · 有勾选但缺镜像 / 勾了受保护分区 → `Err` 明确原因，绝不静默回退成整包刷写。
fn checked_edl_image_jobs(dir: &str) -> std::result::Result<Vec<(String, String)>, String> {
    let Some(store) = PARTITIONS.get() else { return Ok(Vec::new()) };
    let Ok(rows) = store.lock() else { return Err("分区表被占用，请稍后重试".into()) };
    let checked: Vec<&PartitionEntry> = rows.iter().filter(|r| r.checked).collect();
    if checked.is_empty() {
        return Ok(Vec::new());
    }
    let mut jobs = Vec::new();
    let mut guarded = Vec::new();
    let mut missing = Vec::new();
    for r in checked {
        if r.guarded {
            guarded.push(r.name.clone());
            continue;
        }
        let raw = r.image.trim();
        if raw.is_empty() {
            missing.push(format!("{}（未选择镜像）", r.name));
            continue;
        }
        let path = Path::new(raw);
        let full = if path.is_absolute() {
            path.to_path_buf()
        } else if !dir.trim().is_empty() {
            Path::new(dir).join(path)
        } else {
            path.to_path_buf()
        };
        if !full.is_file() {
            missing.push(format!("{}（{} 不存在）", r.name, raw));
            continue;
        }
        jobs.push((r.name.clone(), full.to_string_lossy().into_owned()));
    }
    if !guarded.is_empty() {
        return Err(format!(
            "勾选了受保护分区：{}；请取消勾选或关闭「保护分区」后再写入",
            guarded.join("、")
        ));
    }
    if !missing.is_empty() {
        return Err(format!(
            "以下分区的镜像不可用：{}。请双击对应行重新选择镜像，或取消勾选后刷整包",
            missing.join("、")
        ));
    }
    Ok(jobs)
}

/// 拆分 `sys pick-file <标题> <过滤器 label|pattern>`（标题与过滤器都可能含空格）。
fn split_pick_file_command(rest: &str) -> (String, String) {
    let rest = rest.trim();
    const DEFAULT_FILTER: &str = "所有文件 (*.*)|*.*";
    if rest.is_empty() {
        return ("选择文件".to_string(), DEFAULT_FILTER.to_string());
    }
    if let Some(pipe) = rest.rfind('|') {
        if let Some(space) = rest[..pipe].rfind(' ') {
            let candidate_filter = rest[space + 1..].trim();
            if candidate_filter.contains('|') {
                let title = rest[..space].trim();
                if !title.is_empty() {
                    return (title.to_string(), candidate_filter.to_string());
                }
            }
        }
    }
    (rest.to_string(), DEFAULT_FILTER.to_string())
}

/// 重启到指定模式：adb 优先（ADB 在就说明系统起来了），失败再试 fastboot。
/// 快捷操作「一键重启」的 adb 参数（始终真调用 adb，无论是否探测到在线设备）。
fn reboot_adb_args(target: &str) -> Vec<&'static str> {
    match target {
        "SYSTEM" => vec!["reboot"],
        "FASTBOOT" => vec!["reboot", "bootloader"],
        "FASTBOOTD" => vec!["reboot", "fastboot"],
        "REC" => vec!["reboot", "recovery"],
        _ => vec!["reboot", "edl"],
    }
}

/// 上一条 adb 失败后的 fastboot 兜底参数。
fn reboot_fastboot_args(target: &str) -> Vec<&'static str> {
    match target {
        "SYSTEM" => vec!["reboot"],
        "FASTBOOT" => vec!["reboot-bootloader"],
        "FASTBOOTD" => vec!["reboot", "fastboot"],
        "REC" => vec!["reboot", "recovery"],
        _ => vec!["oem", "edl"],
    }
}

/// `adb reboot` 在部分设备/adb 版本上会一直等设备断链，输出到管道时 `output()` 永不返回。
/// 用后台线程 + 超时把它框住：超时只放弃等待，不阻塞 UI 线程。
fn run_tool_bounded(exe: &Path, args: &[&str], timeout_ms: u64) -> Result<kun_app::external_tools::ToolOutput, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = cmd.spawn().map_err(|e| format!("启动 {} 失败：{e}", exe.display()))?;
    // 并发排空两路管道：输出超过管道缓冲（fastboot getvar all 很常见）时子进程会阻塞在写，
    // 以前只在退出后 read_to_string → 必然等到超时被杀，被误判成「没有响应」。
    let stdout_reader = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_reader = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("工具 {} 超时（{timeout_ms}ms，已终止进程）", exe.display()));
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(e) => return Err(format!("等待 {} 失败：{e}", exe.display())),
        }
    };
    let out = stdout_reader
        .map(|h| String::from_utf8_lossy(&h.join().unwrap_or_default()).into_owned())
        .unwrap_or_default();
    let err = stderr_reader
        .map(|h| String::from_utf8_lossy(&h.join().unwrap_or_default()).into_owned())
        .unwrap_or_default();
    Ok(kun_app::external_tools::ToolOutput {
        ok: status.success(),
        status: status.code(),
        stdout: out,
        stderr: err,
    })
}

/// 可注入执行器的核心：**一定**先跑 adb，失败再跑 fastboot，不因"没探测到设备"提前返回。
/// 两条工具调用都有硬超时，避免 UI 被设备断链卡死。
fn reboot_chain_with<F>(
    target: &str,
    adb: &Path,
    fastboot: &Path,
    serial: Option<&str>,
    mut run_tool: F,
) -> (String, String)
where
    F: FnMut(&Path, &[&str]) -> Result<kun_app::external_tools::ToolOutput, String>,
{
    let adb_args = reboot_adb_args(target);
    let mut argv: Vec<&str> = Vec::new();
    if let Some(s) = serial {
        argv.push("-s");
        argv.push(s);
    }
    argv.extend(adb_args.iter().copied());
    let adb_status = match run_tool(adb, &argv) {
        Ok(out) if out.ok => {
            return ("已发送重启指令".to_string(), out.combined());
        }
        Ok(out) => format!("ADB 没有成功（退出码 {:?}）", out.status),
        Err(e) => format!("ADB 没有响应：{e}"),
    };
    let fb_args = reboot_fastboot_args(target);
    let (fb_status, output) = match run_tool(fastboot, &fb_args) {
        Ok(out) if out.ok => ("已发送重启指令".to_string(), out.combined()),
        Ok(out) => (format!("Fastboot 没有成功（退出码 {:?}）", out.status), out.combined()),
        Err(e) => (format!("Fastboot 没有响应：{e}"), e),
    };
    (
        format!("{adb_status}；{fb_status}"),
        output,
    )
}

fn reboot_chain(target: &str) -> (String, String) {
    let paths = tools::ToolsPaths::detect();
    // 探测只用于给 adb 指定 -s 和写诊断日志，**不再**用来跳过工具调用。
    let devices = tools::adb_devices(&paths).unwrap_or_default();
    let serial = devices.first().map(|d| d.serial.clone());
    let action = match target {
        "SYSTEM" => "重启到系统",
        "FASTBOOT" => "重启到 Fastboot",
        "FASTBOOTD" => "重启到 FastbootD",
        "REC" => "重启到 Recovery",
        _ => "重启到 EDL",
    };
    if serial.is_none() {
        if let Some(sink) = ui_sink() {
            sink.log("没有检测到 ADB 设备，正在尝试其他方式重启…", 2);
        }
    }
    let (mut status, mut output) = reboot_chain_with(
        target,
        &paths.adb,
        &paths.fastboot,
        serial.as_deref(),
        |exe, args| run_tool_bounded(exe, args, 12_000),
    );

    // adb/fastboot 都没有设备时，真机可能停在 9008（EDL）——这时两条工具链天然够不到它。
    // 走同目录 CLI 的 EDL 复位通道，保证「重启」在任何设备模式下都有出路。
    if status.contains("没有成功") || status.contains("没有响应") || status.contains("退出码") || status.contains("超时") {
        // available_ports() 只返回 9008/QDLoader 端口（非 9008 串口已过滤，名字本身不含 9008）。
        if let Ok(ports) = edl_bridge::available_ports() {
            for port in ports {
                if port.eq_ignore_ascii_case("COM1") {
                    continue; // 系统占位口，跳过
                }
                let argv: Vec<String> = vec!["edl".into(), "reset".into(), "--port".into(), port.clone()];
                match edl_bridge::run_cli_command(&argv) {
                    Ok((st, out))
                        if !st.contains("失败") && !st.contains("找不到") =>
                    {
                        status = "已发送重启指令".to_string();
                        output.push_str(&format!("\n[EDL reset] {out}"));
                        break;
                    }
                    Ok((st, _)) => status = format!("{status}；EDL 复位 {port}：{st}"),
                    Err(e) => status = format!("{status}；EDL 复位 {port} 失败：{e}"),
                }
            }
        }
    }

    if let Some(sink) = ui_sink() {
        sink.log(
            &format!("{action}：{status}"),
            if status.contains("失败") || status.contains("退出码") || status.contains("没有") { 3 } else { 1 },
        );
    }
    (status, output)
}

/// 本地状态目录（与 kun-app 的路径口径一致）。
fn state_dir() -> std::path::PathBuf {
    kun_app::config::paths::combine("workbench")
}

/// 上次用的资料目录 / 引导：App 重启后不用重新选一遍（否则「连接并读分区」
/// 会因为找不到引导直接失败，看起来像设备没连上）。
fn workbench_paths_file() -> std::path::PathBuf {
    state_dir().join("paths.json")
}

fn save_workbench_paths() {
    let c = ctx();
    let doc = serde_json::json!({ "dir": c.dir, "programmer": c.programmer });
    let _ = std::fs::create_dir_all(state_dir());
    let _ = std::fs::write(workbench_paths_file(), doc.to_string());
}

/// 2026-12-20：启动「一律重置选择」后不再恢复 —— 保留函数仅供排查/测试时手动读。
#[allow(dead_code)]
fn load_workbench_paths() -> (String, String) {
    let Ok(text) = std::fs::read_to_string(workbench_paths_file()) else {
        return (String::new(), String::new());
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return (String::new(), String::new());
    };
    (str_of(&v, "dir"), str_of(&v, "programmer"))
}

fn find_first_with_ext(dir: &str, extensions: &[&str]) -> Option<std::path::PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut fallback: Option<std::path::PathBuf> = None;
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
        if extensions
            .iter()
            .any(|ext| name.ends_with(&format!(".{ext}")))
        {
            if name.contains("da") || name.contains("download") {
                return Some(path);
            }
            fallback.get_or_insert(path);
        }
    }
    fallback
}

fn first_nonempty(a: String, b: String) -> String {
    if a.is_empty() { b } else { a }
}

type LogStore = Arc<Mutex<Vec<WorkLogLine>>>;

/// 全局操作日志容器：UI 线程、菜单动作线程、EDL 后台线程共用同一份。
static LOG_STORE: OnceLock<LogStore> = OnceLock::new();

fn now_stamp() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// 完整操作日志文本：优先读磁盘当日会话日志（`push_log` 逐行追加，包含界面
/// 2000 行上限之外的全部历史），读不到再退回内存日志。
pub(crate) fn full_session_log_text() -> String {
    let path = kun_app::config::paths::combine("logs")
        .join(format!("session-{}.log", Local::now().format("%Y%m%d")));
    if let Ok(text) = std::fs::read_to_string(&path) {
        if !text.trim().is_empty() {
            return text;
        }
    }
    session_log_text()
}

/// 把当前内存里的操作日志（最近 2000 行）拼成纯文本。
pub(crate) fn session_log_text() -> String {
    let Some(store) = LOG_STORE.get() else {
        return String::new();
    };
    let lines = match store.lock() {
        Ok(g) => g.clone(),
        Err(_) => return String::new(),
    };
    let mut out = String::new();
    for line in lines {
        out.push('[');
        out.push_str(&line.time);
        out.push(']');
        if !line.mark.is_empty() {
            out.push(' ');
            out.push_str(&line.mark);
        }
        out.push(' ');
        out.push_str(&line.text);
        out.push('\n');
    }
    out
}

/// 界面日志行首的短时间（HH:MM:SS）：日志列宽 66px，放完整日期会溢出/错位。
fn now_clock() -> String {
    Local::now().format("%H:%M:%S").to_string()
}

/// 人类可读容量（分区大小展示用）。
fn human_size(bytes: u64) -> String {
    const U: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{bytes} B") } else { format!("{v:.1} {}", U[i]) }
}

/// Fastboot 读到的分区列表 → 分区表（让 FB / OS 模式也有表格可看）。
fn apply_fastboot_partitions(list: &[(String, u64)]) {
    let Some(store) = PARTITIONS.get() else { return };
    let Ok(mut rows) = store.lock() else { return };
    rows.clear();
    let protect = ctx().protect;
    for (name, size) in list {
        rows.push(PartitionEntry {
            name: name.clone(),
            image: String::new(), // fastboot 只给分区名和大小，没有镜像路径
            size_bytes: *size,
            // 没有镜像就不能勾选刷写；勾了会去打一个不存在的文件。
            checked: false,
            guarded: protect && is_protected_partition(name),
            // Fastboot 只暴露分区名与大小，没有 GPT 头信息
            has_gpt: false,
            lun: 0,
        });
    }
    drop(rows);
    push_partitions_with(None);
}

/// 解析 flash_all*.bat 里的 `fastboot flash <分区> <镜像>` 行。
///
/// 返回 `(分区名, 镜像路径原文)`。规则：
///   · 只认 `fastboot ... flash <分区> <镜像>`（大小写不敏感）：既支持
///     `fastboot flash boot boot.img`，也支持小米官方脚本的
///     `fastboot %* flash boot %~dp0images\boot.img`（`%*` 是脚本透传参数；
///     `-s <serial>` 这类带值的 fastboot 全局参数也允许出现在 `flash` 前面）；
///   · 跳过 `%%i` 循环变量行（小米脚本用 `for %%i in (...)` 批量刷）；
///   · `fastboot flashing lock` / `erase` / `getvar` 等不是分区行，天然被排除。
fn parse_fastboot_flash_lines(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("%%") {
            continue;
        }
        // 先挡掉非 fastboot 行：最常见的 `fastboot flash <分区> <镜像>` 与
        // 小米脚本的 `fastboot %* flash ...` 都在这里放行，后面统一按 token 解析。
        let direct = lower.starts_with("fastboot flash ");
        if !direct && !lower.starts_with("fastboot ") {
            continue;
        }
        let mut tokens = trimmed.split_whitespace();
        let _fastboot = tokens.next();
        let mut part: Option<String> = None;
        let mut image: Option<String> = None;
        let mut skip_value = false;
        for tok in tokens.by_ref() {
            if skip_value {
                skip_value = false;
                continue;
            }
            let t = tok.trim_matches('"');
            if t.eq_ignore_ascii_case("flash") {
                part = tokens.next().map(|s| s.trim_matches('"').to_string());
                image = tokens.next().map(|s| s.trim_matches('"').to_string());
                break;
            }
            if t == "%*" {
                continue; // 小米脚本的 %* 透传参数
            }
            if ["-s", "-S", "-c"].iter().any(|f| t.eq_ignore_ascii_case(f)) {
                skip_value = true; // 带值的 fastboot 全局参数：连值一起跳过
                continue;
            }
            if t.starts_with('-') {
                continue;
            }
            // 其它子命令（getvar / oem / reboot / flashing / erase …）不是刷机行
            break;
        }
        let (Some(part), Some(image)) = (part, image) else {
            continue;
        };
        if part.is_empty() || image.is_empty() || part.contains("%%") || image.contains("%%") {
            continue;
        }
        out.push((part, image));
    }
    out
}

/// 把 flash_all 脚本里的镜像写法（`boot.img` / `images\boot.img` /
/// `%~dp0images\boot.img` / 带引号）解析成包目录下的真实路径。
fn resolve_fastboot_image_path(dir: &Path, raw: &str) -> std::path::PathBuf {
    let trimmed = raw.trim().trim_matches('"');
    // 批处理路径前缀：%~dp0 = 脚本所在目录，%cd% = 当前目录，都换成包目录相对路径
    let lower = trimmed.to_ascii_lowercase();
    let rel = if lower.starts_with("%~dp0") {
        &trimmed["%~dp0".len()..]
    } else if lower.starts_with("%cd%") {
        &trimmed["%cd%".len()..]
    } else {
        trimmed
    };
    let rel = rel.trim_start_matches(|c| c == '\\' || c == '/');
    // 脚本里是 Windows 反斜杠；统一成当前平台分隔符（Windows 上仍是反斜杠）
    let normalized: String = rel
        .chars()
        .map(|c| if c == '\\' || c == '/' { std::path::MAIN_SEPARATOR } else { c })
        .collect();
    let p = Path::new(&normalized);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        dir.join(p)
    }
}

/// 把 flash_all*.bat 解析出的（分区, 镜像路径, 大小）合并进现有分区表。
///
/// 与 [`apply_fastboot_partitions`] 的区别：脚本行**带镜像路径**，可以直接勾选刷写；
/// XML 行先铺好，同名分区用脚本里的镜像路径覆盖（那正是线刷脚本要刷的文件）。
fn merge_fastboot_script_rows(rows: Vec<(String, String, u64)>) {
    if rows.is_empty() {
        return;
    }
    let Some(store) = PARTITIONS.get() else { return };
    let Ok(mut guard) = store.lock() else { return };
    let protect = ctx().protect;
    for (name, image, size) in rows {
        if let Some(existing) = guard.iter_mut().find(|r| r.name.eq_ignore_ascii_case(&name)) {
            existing.image = image;
            if size > 0 {
                existing.size_bytes = size;
            }
            continue;
        }
        let protected = protect && is_protected_partition(&name);
        guard.push(PartitionEntry {
            name,
            image,
            size_bytes: size,
            checked: false,
            guarded: protected,
            has_gpt: false,
            lun: 0,
        });
    }
    drop(guard);
    push_partitions_with(None);
}

/// 没有 XML 时只按 flash_all 脚本铺表（每行 = 分区 + 镜像路径 + 大小）。
fn apply_fastboot_script_rows(rows: &[(String, String, u64)]) {
    let Some(store) = PARTITIONS.get() else { return };
    let Ok(mut guard) = store.lock() else { return };
    guard.clear();
    let protect = ctx().protect;
    for (name, image, size) in rows {
        guard.push(PartitionEntry {
            name: name.clone(),
            image: image.clone(),
            size_bytes: *size,
            checked: false,
            guarded: protect && is_protected_partition(name),
            has_gpt: false,
            lun: 0,
        });
    }
    drop(guard);
    push_partitions_with(None);
}

/// 把目录扫描到的 `.img` 行补进分区表：**只补缺、不覆盖**已有的行。
///
/// 与 [`merge_fastboot_script_rows`] 的区别：XML / flash_all 脚本已经给出的分区
/// 保持原样（脚本里的分区名与镜像路径才是权威），只把脚本没提到的镜像按文件名
/// 补成新行。返回实际补进来的行数。
fn merge_fastboot_image_rows(rows: Vec<(String, String, u64)>) -> usize {
    if rows.is_empty() {
        return 0;
    }
    let Some(store) = PARTITIONS.get() else { return 0 };
    let Ok(mut guard) = store.lock() else { return 0 };
    let protect = ctx().protect;
    let mut added = 0usize;
    for (name, image, size) in rows {
        if guard.iter().any(|r| r.name.eq_ignore_ascii_case(&name)) {
            continue;
        }
        let guarded = protect && is_protected_partition(&name);
        guard.push(PartitionEntry {
            name,
            image,
            size_bytes: size,
            checked: false,
            guarded,
            has_gpt: false,
            lun: 0,
        });
        added += 1;
    }
    drop(guard);
    if added > 0 {
        push_partitions_with(None);
    }
    added
}

/// 从 fastboot / 小米线刷包目录自动识别 `.img` 镜像，返回（分区名, 镜像绝对路径, 大小）。
///
/// 🔴 用户反馈（2026-12-19）：「fastboot 模式无法选择 xml，需要自动识别里面的 img 文件」。
/// fastboot 包通常没有 rawprogram XML，只有 `images/*.img`（或直接散在包根）。
/// 规则：
///   · 分区名 = 镜像文件名去掉 `.img` 后缀（boot.img → boot、init_boot.img → init_boot、
///     vbmeta.img → vbmeta …）—— 与 `fastboot flash <分区> <镜像>` 的分区命名一致；
///   · 扫描顺序：包根 → `images/` 子目录 → 包根下唯一的一级子目录及其 `images/`
///     （官方 tgz 解压后常多套一层外壳目录）；同名分区先扫到的优先；
///   · 忽略隐藏文件（`.` 开头）与 0 字节空文件（空文件刷不了）；
///   · 结果按分区名字母序返回，保证每次铺表顺序稳定。
fn scan_fastboot_images(dir: &Path) -> Vec<(String, String, u64)> {
    fn scan_dir(d: &Path, found: &mut BTreeMap<String, (String, String, u64)>) {
        let Ok(entries) = std::fs::read_dir(d) else { return };
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { continue };
            if name.starts_with('.') {
                continue;
            }
            let is_img = path.extension().map(|e| e.eq_ignore_ascii_case("img")).unwrap_or(false);
            if !is_img {
                continue;
            }
            let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().trim().to_string()) else { continue };
            if stem.is_empty() {
                continue;
            }
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if size == 0 {
                continue;
            }
            found
                .entry(stem.to_ascii_lowercase())
                .or_insert((stem, path.to_string_lossy().into_owned(), size));
        }
    }
    let mut found = BTreeMap::new();
    scan_dir(dir, &mut found);
    let images = dir.join("images");
    if images.is_dir() {
        scan_dir(&images, &mut found);
    }
    // 分包 / 多目录的线刷包（用户反馈「分过包的和没分过包的都不行」）：
    //   · 官方 tgz 解压后常多套一层外壳目录（根目录只有它一个子目录）；
    //   · 有的包是 `images/` + `全分区/` 这样平级拆开放；
    //   · 还有把若干镜像再拆进子目录的。
    // 以前只在「根 + images 都没扫到任何 .img」时才下钻一层单目录 —— 只要 images 里有
    // 一个 img 就再也不看别的子目录。现在浅层（根 → images）扫完后，剩余子目录
    // 一律再下钻最多两层（同名分区浅层优先、不覆盖），改名/分开放的包都能认出来。
    fn scan_nested(d: &Path, found: &mut BTreeMap<String, (String, String, u64)>, depth: u32) {
        if depth == 0 {
            return;
        }
        let mut subs: Vec<std::path::PathBuf> = std::fs::read_dir(d)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .filter(|p| {
                        let n = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                        !n.starts_with('.') && n != "meta-inf" && n != "__macosx" && n != "images"
                    })
                    .collect()
            })
            .unwrap_or_default();
        subs.sort();
        for sub in subs {
            scan_dir(&sub, found);
            let sub_images = sub.join("images");
            if sub_images.is_dir() {
                scan_dir(&sub_images, found);
            }
            scan_nested(&sub, found, depth - 1);
        }
    }
    scan_nested(dir, &mut found, 2);
    found.into_values().collect()
}

/// 收集目录（含一级子目录）里的 flash_all*.bat。
fn collect_flash_all_bats(dir: &Path) -> Vec<std::path::PathBuf> {
    fn bats_in(d: &Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for p in rd.filter_map(|e| e.ok()).map(|e| e.path()) {
            if !p.is_file() {
                continue;
            }
            let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            if name.starts_with("flash_all") && name.ends_with(".bat") {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    bats_in(dir, &mut out);
    // 分包：脚本可能在包根的一级子目录里（如 `全分区/flash_all.bat`）
    if let Ok(rd) = std::fs::read_dir(dir) {
        let mut subs: Vec<std::path::PathBuf> = rd
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .filter(|p| {
                let n = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
                !n.starts_with('.') && n != "meta-inf" && n != "__macosx" && n != "images"
            })
            .collect();
        subs.sort();
        for sub in subs {
            bats_in(&sub, &mut out);
        }
    }
    // 根目录脚本优先（同一分区先到先得，见下面 bat_rows 去重）
    out.sort_by_key(|p| (p.parent().map(|pp| pp != dir).unwrap_or(true), p.clone()));
    out
}

/// 小米线刷（FB 模式）的解析 / 刷写选项（来自界面勾选框）。
#[derive(Clone, Copy, Debug)]
struct XiaomiFlashOptions {
    /// 刷写完成后回锁 Bootloader（fastboot flashing lock）
    relock: bool,
    /// 使用「保留所有数据」脚本（flash_all_except_data_storage.bat）
    keep_data: bool,
    /// 解析前清除脚本里的检测 / 校验代码（默认开启）
    strip_checks: bool,
}

impl Default for XiaomiFlashOptions {
    fn default() -> Self {
        Self { relock: false, keep_data: false, strip_checks: true }
    }
}

fn xiaomi_unquote(s: &str) -> &str {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() >= 2
        && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\''))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// token 是不是某个可执行文件（fastboot / fastboot.exe / %~dp0fastboot.exe / zstd …）。
fn is_xiaomi_exe_token(token: &str, exe_lower: &str) -> bool {
    let s = xiaomi_unquote(token).to_ascii_lowercase().replace('\\', "/");
    let base = s.rsplit('/').next().unwrap_or(&s);
    base == format!("{exe_lower}.exe") || base == exe_lower
}

/// 净化 flash_all*.bat 的结果。
#[derive(Clone, Debug, Default)]
struct XiaomiSanitizeResult {
    /// 净化后的脚本：只含刷写 / 擦除 / 切槽 / 重启 / 回锁 / 解压 / 切目录命令
    text: String,
    /// 保留下来的命令数
    kept: usize,
    /// 清掉的检测 / 校验行数（机型校验、防回滚、crclist / sparsecrclist 等）
    removed_checks: usize,
    /// 去掉的 `|| … exit /B 1` 失败中止守卫数
    removed_guards: usize,
    /// 被清掉的检测行示例（最多 8 条，写日志用）
    samples: Vec<String>,
}

/// 清除小米线刷脚本里的检测 / 校验代码，只保留刷写命令。
///
/// 与 C++ 客户端 `sanitizeXiaomiFlashScript` 同口径：
///   · 丢注释、防回滚检测（anti_version / getvar anti / %version% 等）；
///   · 丢机型 / 设备状态检测（getvar / findstr / oem device-info）；
///   · 截掉 `|| @echo "..." && exit /B 1` 失败中止守卫（只留命令本身，单条失败不中断后续刷写）；
///   · 丢 `flash crclist` / `flash sparsecrclist` / `flash crc` 校验写入；
///   · **保留** `flash` / `erase` / `format` / `wipe` / `set_active` / `setactive` /
///     `reboot` / `reboot-*` / `flashing lock*` / `oem lock*` 以及 `zstd` / `cd` 辅助命令。
fn strip_xiaomi_script_checks(content: &str) -> XiaomiSanitizeResult {
    let mut r = XiaomiSanitizeResult::default();

    // ① 归一化换行 + 合并行尾 ^ 续行
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let normalized = normalized.strip_prefix('\u{feff}').unwrap_or(&normalized);
    let mut lines: Vec<String> = Vec::new();
    let mut pending = String::new();
    for raw in normalized.lines() {
        if let Some(head) = raw.strip_suffix('^') {
            pending.push_str(head.trim());
            pending.push(' ');
            continue;
        }
        if pending.is_empty() {
            lines.push(raw.to_string());
        } else {
            let joined = format!("{}{}", pending, raw.trim());
            pending.clear();
            lines.push(joined);
        }
    }
    if !pending.is_empty() {
        lines.push(pending);
    }

    let mut kept: Vec<String> = Vec::new();
    for raw in &lines {
        let t = raw.trim();
        if t.is_empty() {
            continue;
        }
        let lower = t.to_ascii_lowercase();

        // 注释（:: / rem / @rem）直接丢
        if lower.starts_with("::")
            || lower == "rem"
            || lower.starts_with("rem ")
            || lower.starts_with("rem\t")
            || lower.starts_with("@rem ")
            || lower.starts_with("@rem\t")
        {
            continue;
        }

        // ② 防回滚检测整段
        if lower.contains("anti_version")
            || lower.contains("antirollback")
            || lower.contains("anticheck")
            || lower.contains("current_anti_ver")
            || lower.contains("getvar anti")
            || lower.contains("%version%")
        {
            r.removed_checks += 1;
            if r.samples.len() < 8 {
                r.samples.push(t.to_string());
            }
            continue;
        }

        // ③ 机型 / 设备状态检测
        if lower.contains("getvar") || lower.contains("findstr") {
            r.removed_checks += 1;
            if r.samples.len() < 8 {
                r.samples.push(t.to_string());
            }
            continue;
        }

        // 截掉 `|| @echo "..." && exit /B 1` 失败中止守卫：只留命令本身
        let mut left = t;
        let mut had_guard = false;
        if let Some(pos) = left.find("||") {
            had_guard = true;
            left = left[..pos].trim();
        }
        if let Some(stripped) = left.strip_prefix('@') {
            left = stripped.trim();
        }
        let toks: Vec<&str> = left.split_whitespace().collect();
        if toks.is_empty() {
            continue;
        }

        // ④ fastboot 命令：看子命令决定留还是丢
        if let Some(fb_idx) = toks.iter().position(|tk| is_xiaomi_exe_token(tk, "fastboot")) {
            let mut k = fb_idx + 1;
            while k < toks.len() {
                let tk = xiaomi_unquote(toks[k]);
                if tk == "%*" {
                    k += 1;
                    continue;
                }
                if tk.starts_with('-') {
                    // 跳过 fastboot 选项；-s <serial> 还要带走后面的 serial
                    k += if tk.eq_ignore_ascii_case("-s") && k + 1 < toks.len() { 2 } else { 1 };
                    continue;
                }
                break;
            }
            let sub = toks.get(k).map(|s| xiaomi_unquote(s).to_ascii_lowercase()).unwrap_or_default();
            let arg = toks
                .get(k + 1)
                .map(|s| xiaomi_unquote(s).to_ascii_lowercase())
                .unwrap_or_default();

            if sub == "flash" {
                // crclist / sparsecrclist 是「校验写入」：降级时最容易在这里失败退出 → 卡 Fastboot
                if arg == "crclist" || arg == "sparsecrclist" || arg == "crc" {
                    r.removed_checks += 1;
                    if r.samples.len() < 8 {
                        r.samples.push(t.to_string());
                    }
                    continue;
                }
                kept.push(left.to_string());
                if had_guard {
                    r.removed_guards += 1;
                }
                continue;
            }

            let write_cmd = sub == "erase"
                || sub == "format"
                || sub == "wipe"
                || sub == "set_active"
                || sub == "setactive"
                || sub == "reboot"
                || sub.starts_with("reboot-")
                || (sub == "flashing" && arg.starts_with("lock"))
                || (sub == "oem" && arg.starts_with("lock"));
            if write_cmd {
                kept.push(left.to_string());
                if had_guard {
                    r.removed_guards += 1;
                }
                continue;
            }
            if sub == "oem" {
                // oem device-info 之类的只读检测
                r.removed_checks += 1;
                if r.samples.len() < 8 {
                    r.samples.push(t.to_string());
                }
            }
            // 其它 fastboot 子命令（flashing unlock / devices …）不是刷写代码
            continue;
        }

        // ⑤ 非 fastboot：只留前置辅助命令（zstd 解压 / cd 切目录）
        let first = xiaomi_unquote(toks[0]);
        if is_xiaomi_exe_token(first, "zstd")
            || first.eq_ignore_ascii_case("cd")
            || first.eq_ignore_ascii_case("chdir")
            || first.eq_ignore_ascii_case("pushd")
        {
            kept.push(left.to_string());
            if had_guard {
                r.removed_guards += 1;
            }
            continue;
        }
        // 其余（echo / set / if / exit / pause / 未知命令）全是噪声
    }

    // 固定 ASCII 头 + 按原顺序拼回保留命令
    let mut out = String::from(
        "@ECHO OFF\r\n:: KunClient auto-sanitized flash script: checks stripped, flash commands only.\r\nsetlocal\r\nset PATH=%PATH%;%~dp0\r\n\r\n",
    );
    for line in &kept {
        out.push_str(line);
        out.push_str("\r\n");
    }
    r.kept = kept.len();
    r.text = out;
    r
}

/// 从脚本里找切槽命令（`fastboot [%*] set_active a` / `--set-active=a` / `setactive a`）。
fn extract_xiaomi_set_active(script: &str) -> Option<String> {
    for raw in script.lines() {
        let line = raw.trim().trim_start_matches('@').trim();
        let lower = line.to_ascii_lowercase();
        if !lower.contains("set_active") && !lower.contains("setactive") && !lower.contains("--set-active") {
            continue;
        }
        let toks: Vec<&str> = line.split_whitespace().collect();
        let Some(fb_idx) = toks.iter().position(|tk| is_xiaomi_exe_token(tk, "fastboot")) else {
            continue;
        };
        let mut k = fb_idx + 1;
        while k < toks.len() {
            let tk = xiaomi_unquote(toks[k]);
            let tl = tk.to_ascii_lowercase();
            if tl == "%*" {
                k += 1;
                continue;
            }
            if let Some(v) = tl.strip_prefix("--set-active=") {
                let v = v.trim();
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
            if tl.starts_with('-') {
                k += if tl == "-s" && k + 1 < toks.len() { 2 } else { 1 };
                continue;
            }
            if tl == "set_active" || tl == "setactive" {
                if let Some(v) = toks.get(k + 1) {
                    let v = xiaomi_unquote(v).trim().to_ascii_lowercase();
                    if !v.is_empty() && !v.starts_with('-') {
                        return Some(v);
                    }
                }
            }
            break;
        }
    }
    None
}

fn xiaomi_script_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

/// 按勾选项挑 flash_all 脚本：
///   · 保数据 → 只认 `flash_all_except_data_storage.bat`（没有就返回 None，由调用方报错）；
///   · 回锁   → 优先 `flash_all_lock.bat` / `flash_all_lock_crclist.bat`，没有则退回普通脚本
///              （刷写完成后仍会单独执行 `fastboot flashing lock`）；
///   · 默认   → `flash_all.bat`（其次任意非 lock / 非保数据脚本）。
fn pick_xiaomi_flash_script(
    scripts: &[std::path::PathBuf],
    relock: bool,
    keep_data: bool,
) -> Option<std::path::PathBuf> {
    let find = |name: &str| {
        scripts
            .iter()
            .find(|p| xiaomi_script_name(p) == name)
            .cloned()
    };
    if keep_data {
        return find("flash_all_except_data_storage.bat");
    }
    if relock {
        if let Some(p) = find("flash_all_lock.bat").or_else(|| find("flash_all_lock_crclist.bat")) {
            return Some(p);
        }
    }
    if let Some(p) = find("flash_all.bat") {
        return Some(p);
    }
    scripts
        .iter()
        .find(|p| {
            let n = xiaomi_script_name(p);
            !n.contains("lock") && !n.contains("except")
        })
        .cloned()
        .or_else(|| scripts.first().cloned())
}

/// 读 flash_all*.bat：官方脚本可能是 GBK / UTF-8，一律按字节读并宽松解码（命令都是 ASCII）。
fn read_xiaomi_script_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// 刷写成功后按勾选要执行的 fastboot 命令：切槽（脚本里的 set_active）→ 回锁 → 自动重启。
fn fastboot_post_commands(
    relock: bool,
    auto_reboot: bool,
    slot: Option<&str>,
) -> Vec<(String, Vec<String>)> {
    let mut cmds: Vec<(String, Vec<String>)> = Vec::new();
    if let Some(slot) = slot.map(str::trim).filter(|s| !s.is_empty()) {
        cmds.push((
            format!("切换槽位 → {slot}"),
            vec!["--set-active".to_string(), slot.to_string()],
        ));
    }
    if relock {
        cmds.push((
            "回锁 Bootloader".to_string(),
            vec!["flashing".to_string(), "lock".to_string()],
        ));
    }
    if auto_reboot {
        cmds.push(("自动重启设备".to_string(), vec!["reboot".to_string()]));
    }
    cmds
}

/// FB（小米线刷 / fastboot）包解析：rawprogram XML → flash_all*.bat → 自动识别 `.img`。
///
/// 「选刷机包」（FB 模式选目录）和「解析刷机包」（`m:fb-parse-script`）共用这一份逻辑：
///   ① 有 rawprogram XML → 与 EDL 同一份解析器铺表（带 LUN / 扇区）；
///   ② 有 flash_all*.bat  → 解析 `fastboot [%*] flash <分区> <镜像>` 行（%~dp0 相对包根）；
///   ③ 没有 XML、bat 也没有可解析行 → 自动扫描目录里的 `.img`（包根 / images/），
///      文件名去扩展名即分区名。
/// bat 与 img 都存在时：bat 行先铺（脚本才是权威），img 只补脚本没列到的分区。
/// `log` 用来写操作日志（级别同 push_log：1 成功 / 2 普通 / 3 错误）。
fn fb_parse_fastboot_package(
    dir_str: &str,
    opts: &XiaomiFlashOptions,
    log: &dyn Fn(&str, i32),
) -> (String, String) {
    let dir_str = dir_str.trim();
    if dir_str.is_empty() {
        log("[小米线刷] ✗ 请先在「资料目录」选小米线刷包目录", 3);
        return ("小米线刷：缺少刷机包目录".into(), String::new());
    }
    let dir = std::path::PathBuf::from(dir_str);
    if !dir.is_dir() {
        log(&format!("[小米线刷] ✗ 目录不存在：{dir_str}"), 3);
        return ("小米线刷：目录不存在".into(), String::new());
    }

    // ① 目录里的 rawprogram XML（可能没有 —— fastboot 包通常只有脚本或一堆 img）
    let xml_paths = kun_storage::rawprogram::discover(dir_str)
        .map(|found| found.paths)
        .unwrap_or_default();

    // ② flash_all*.bat：由勾选项决定用哪个脚本：
    //    · 保数据 → flash_all_except_data_storage.bat（没有就明确报错，不能偷偷全刷清数据）；
    //    · 回锁   → 优先 flash_all_lock*.bat（没有 lock 脚本则用普通脚本，完成后单独 flashing lock）；
    //    · 默认   → flash_all.bat。
    let bat_files_list: Vec<std::path::PathBuf> = collect_flash_all_bats(&dir);
    let chosen_bat = pick_xiaomi_flash_script(&bat_files_list, opts.relock, opts.keep_data);
    let mut bat_rows: Vec<(String, String, u64)> = Vec::new();
    let mut bat_lines_seen = 0usize;
    let mut chosen_name = String::new();
    let mut sanitize_note = String::new();
    if opts.keep_data && !bat_files_list.is_empty() && chosen_bat.is_none() {
        let message =
            "包内没有保留所有数据的脚本（flash_all_except_data_storage.bat），请取消「保数据」后重试"
                .to_string();
        log(&format!("[小米线刷] ✗ {message}"), 3);
        return ("小米线刷：缺少保数据脚本".into(), message);
    }
    if let Some(path) = &chosen_bat {
        chosen_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // 脚本在子目录里时，`%~dp0images\boot.img` 是相对脚本自己所在目录的。
        let bat_dir = path.parent().unwrap_or(dir.as_path());
        if let Some(body) = read_xiaomi_script_text(path) {
            bat_lines_seen = body.lines().count();
            let (parse_body, sanitized) = if opts.strip_checks {
                let clean = strip_xiaomi_script_checks(&body);
                (clean.text.clone(), Some(clean))
            } else {
                (body, None)
            };
            // 记录脚本里的切槽命令（set_active a / setactive b），刷写成功后执行。
            let slot = extract_xiaomi_set_active(&parse_body);
            let slot_store = XIAOMI_SCRIPT_SLOT.get_or_init(|| Mutex::new(None));
            if let Ok(mut g) = slot_store.lock() {
                *g = slot;
            }
            if let Some(clean) = &sanitized {
                sanitize_note = format!("已清除检测代码 {} 处", clean.removed_checks);
                if clean.removed_guards > 0 {
                    sanitize_note.push_str(&format!("、失败中止守卫 {} 处", clean.removed_guards));
                }
                if let Some(sample) = clean.samples.first() {
                    let short: String = sample.chars().take(56).collect();
                    sanitize_note.push_str(&format!("（如：{short}）"));
                }
            } else {
                sanitize_note = "未清除检测代码".to_string();
            }
            for (part, image) in parse_fastboot_flash_lines(&parse_body) {
                if bat_rows.iter().any(|(p, _, _)| p.eq_ignore_ascii_case(&part)) {
                    continue;
                }
                // 脚本里的镜像写法可能是 `boot.img` / `images\boot.img` / `%~dp0images\boot.img`
                let image_path = resolve_fastboot_image_path(bat_dir, &image);
                let size = std::fs::metadata(&image_path).map(|m| m.len()).unwrap_or(0);
                bat_rows.push((part, image_path.to_string_lossy().into_owned(), size));
            }
        }
    } else if let Some(m) = XIAOMI_SCRIPT_SLOT.get() {
        if let Ok(mut g) = m.lock() {
            *g = None;
        }
    }

    // ③ 目录里的 .img 镜像（fastboot 包没有 XML / bat 时的主力，bat 存在时用来补缺）
    let mut img_rows = scan_fastboot_images(&dir);
    if opts.keep_data {
        // 保数据：镜像兜底也不能把 userdata / metadata 补回分区表
        img_rows.retain(|(n, _, _)| {
            !n.eq_ignore_ascii_case("userdata") && !n.eq_ignore_ascii_case("metadata")
        });
    }

    // 铺表：XML 命中则用 rawprogram 计划（带 LUN / 扇区），bat 行合并进去。
    if !xml_paths.is_empty() {
        match load_rawprogram_xml_paths(&xml_paths) {
            Ok(count) => {
                let bat_count = bat_rows.len();
                merge_fastboot_script_rows(bat_rows);
                let mut message = format!("已解析刷机脚本：{} 个 XML（{count} 项）", xml_paths.len());
                if !chosen_name.is_empty() {
                    message.push_str(&format!(
                        " + 脚本 {chosen_name}（{bat_count} 条 flash 命令，{sanitize_note}）"
                    ));
                }
                log(&format!("[小米线刷] {message}"), 1);
                return ("小米线刷：脚本解析完成".into(), message);
            }
            Err(err) => {
                log(&format!("[小米线刷] XML 解析失败：{err}；退回 flash_all / img 解析"), 3);
            }
        }
    }
    if bat_rows.is_empty() && img_rows.is_empty() {
        let message = format!(
            "目录里没有 rawprogram XML，也没有可解析的 flash_all*.bat（扫过 {bat_lines_seen} 行），也没有找到 .img 镜像"
        );
        log(&format!("[小米线刷] ✗ {message}"), 3);
        return ("小米线刷：没有可解析脚本".into(), message);
    }
    if bat_rows.is_empty() {
        // 没有 XML 也没有可用 bat：直接按目录里的 .img 铺表（文件名去扩展名 = 分区名）。
        let img_count = img_rows.len();
        apply_fastboot_script_rows(&img_rows);
        let message = if chosen_name.is_empty() {
            format!(
                "目录里没有 rawprogram XML / flash_all 脚本，已自动识别 {img_count} 个 .img 镜像并按文件名铺好分区表"
            )
        } else {
            format!(
                "脚本 {chosen_name} 没有解析出 flash 命令，已自动识别 {img_count} 个 .img 镜像并按文件名铺好分区表（{sanitize_note}）"
            )
        };
        log(&format!("[小米线刷] {message}"), 1);
        return ("小米线刷：已识别镜像".into(), message);
    }
    let bat_count = bat_rows.len();
    let img_count = img_rows.len();
    apply_fastboot_script_rows(&bat_rows);
    let img_added = merge_fastboot_image_rows(img_rows);
    let mut message =
        format!("已选脚本 {chosen_name}：{bat_count} 条 flash 命令（无 XML）；{sanitize_note}");
    if opts.keep_data {
        message.push_str("；保数据模式（使用保留所有数据脚本）");
    }
    if opts.relock {
        if chosen_name.to_ascii_lowercase().contains("lock") {
            message.push_str("；刷写完成后执行回锁");
        } else {
            message.push_str("；包内没有回锁专用脚本，刷写完成后执行 fastboot flashing lock");
        }
    }
    if img_count > 0 {
        message.push_str(&format!("；另识别到 {img_count} 个 .img 镜像，补充 {img_added} 个分区"));
    }
    log(&format!("[小米线刷] {message}"), 1);
    ("小米线刷：脚本解析完成".into(), message)
}

/// FastbootD（FBD）包解析：目录里的 flash_all*.bat + `.img` 镜像 → 分区表。
///
/// 用户反馈（2026-12-20）：「fastbootd 也得目录里面 img 文件」。FastbootD 是用户态
/// fastboot（fastbootd），刷写走 `fastboot flash <分区> <镜像>`，包就是 OTA 解包后的
/// 镜像目录（`images/*.img`，或分包的平级子目录）。
///
/// 与 FB（[`fb_parse_fastboot_package`]）的区别：**不认 rawprogram XML** —— XML 是
/// 9008（EDL）刷机包的东西，FastbootD 用不上；只按「flash_all*.bat（有就以脚本里的
/// 分区→镜像映射为准）→ 目录里 .img 文件名（去扩展名）= 分区名」铺表。镜像扫描复用
/// [`scan_fastboot_images`]：根 → images/ → 子目录最多两层、分包平级目录也能扫到、
/// 同名分区浅层优先。
fn fbd_parse_package(dir_str: &str, log: &dyn Fn(&str, i32)) -> (String, String) {
    let dir_str = dir_str.trim();
    if dir_str.is_empty() {
        log("[FastbootD] ✗ 请先在「资料目录」选镜像目录（含 *.img）", 3);
        return ("FastbootD：缺少镜像目录".into(), String::new());
    }
    let dir = std::path::PathBuf::from(dir_str);
    if !dir.is_dir() {
        log(&format!("[FastbootD] ✗ 目录不存在：{dir_str}"), 3);
        return ("FastbootD：目录不存在".into(), String::new());
    }

    // ① flash_all*.bat（可选）：脚本里写着每个分区该刷哪个镜像，比按文件名猜更准。
    let mut bat_rows: Vec<(String, String, u64)> = Vec::new();
    let mut bat_files = 0usize;
    for path in &collect_flash_all_bats(&dir) {
        bat_files += 1;
        let Ok(body) = std::fs::read_to_string(path) else { continue };
        let bat_dir = path.parent().unwrap_or(dir.as_path());
        for (part, image) in parse_fastboot_flash_lines(&body) {
            if bat_rows.iter().any(|(p, _, _)| p.eq_ignore_ascii_case(&part)) {
                continue;
            }
            let image_path = resolve_fastboot_image_path(bat_dir, &image);
            let size = std::fs::metadata(&image_path).map(|m| m.len()).unwrap_or(0);
            bat_rows.push((part, image_path.to_string_lossy().into_owned(), size));
        }
    }

    // ② 目录里的 .img 镜像（主力）
    let img_rows = scan_fastboot_images(&dir);
    if bat_rows.is_empty() && img_rows.is_empty() {
        // 常见坑：选的是 OTA 压缩包解出来的目录，里面只有 payload.bin，没有 img。
        let message = if dir.join("payload.bin").is_file() {
            "目录里只有 payload.bin，没有 .img 镜像 —— 先把 payload.bin 解包出 images/*.img（或用官方工具解开 OTA 包）后再选这个目录"
                .to_string()
        } else {
            "目录里没有 flash_all*.bat，也没有找到 .img 镜像".to_string()
        };
        log(&format!("[FastbootD] ✗ {message}"), 3);
        return ("FastbootD：没有可解析镜像".into(), message);
    }
    if bat_rows.is_empty() {
        let img_count = img_rows.len();
        apply_fastboot_script_rows(&img_rows);
        let message = format!("已自动识别 {img_count} 个 .img 镜像并按文件名铺好分区表");
        log(&format!("[FastbootD] {message}"), 1);
        return ("FastbootD：已识别镜像".into(), message);
    }
    let bat_count = bat_rows.len();
    let img_count = img_rows.len();
    apply_fastboot_script_rows(&bat_rows);
    let img_added = merge_fastboot_image_rows(img_rows);
    let mut message = format!("已解析 {bat_files} 个 flash_all 脚本：{bat_count} 条 flash 命令");
    if img_count > 0 {
        message.push_str(&format!("；另识别到 {img_count} 个 .img 镜像，补充 {img_added} 个分区"));
    }
    log(&format!("[FastbootD] {message}"), 1);
    ("FastbootD：镜像解析完成".into(), message)
}

/// 固件目录递归枚举（最多 3 层）：Dimensity 1200 等 OEM 包常把 scatter / DA /
/// preloader 放在 `images/`、`firmware/`、`MT6893/` 子目录，旧实现只看一层，
/// 于是目录明明有文件却报「资料目录里没有分区表」。
fn mtk_collect_files(root: &std::path::Path, max_depth: usize) -> Vec<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, depth: usize, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.filter_map(|e| e.ok()) {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_file() {
                out.push(path);
            } else if ft.is_dir() && depth > 0 {
                walk(&path, depth - 1, out);
            }
        }
    }
    let mut out = Vec::new();
    if root.is_dir() {
        walk(root, max_depth, &mut out);
    }
    out.sort_by(|a, b| a.to_string_lossy().to_lowercase().cmp(&b.to_string_lossy().to_lowercase()));
    out
}

/// MTK：从固件目录（含子目录）里找**真正能解析**的 scatter 文件。
///
/// 旧实现只返回第一个 `.txt/.xml`，既会把 rawprogram.xml 当分区表，又只看根目录。
/// 现在逐个用真正的解析器验证，优先文件名带 scatter 的候选。
fn find_mtk_scatter(dir: &str) -> Option<std::path::PathBuf> {
    let root = std::path::Path::new(dir);
    if !root.is_dir() {
        return None;
    }
    let mut named = Vec::new();
    let mut valid_other = Vec::new();
    for path in mtk_collect_files(root, 3) {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()) else { continue };
        if !(name.ends_with(".txt") || name.ends_with(".xml")) {
            continue;
        }
        if name.starts_with("rawprogram") || name.starts_with("patch") || name == "androidmanifest.xml" {
            continue;
        }
        let info = kun_mtk::scatter::parse_file(&path);
        if !info.valid || info.partitions.is_empty() {
            continue;
        }
        if name.contains("scatter") {
            named.push(path);
        } else {
            valid_other.push(path);
        }
    }
    named.into_iter().next().or_else(|| valid_other.into_iter().next())
}

/// MTK：从固件目录（含子目录）里找 **真正的 DA 文件**。
///
/// 绝不能再用「第一个 .bin」兜底：那会把 preloader / boot / modem 当 DA，
/// 到设备端才报「不像 DA 文件」。这里先按 DA 常见命名排序，再读文件头验证
/// `MTK_DOWNLOAD_AGENT` / `MTK_DA` 标识，找不到就明确返回 None。
fn find_mtk_da(dir: &str) -> Option<std::path::PathBuf> {
    let root = std::path::Path::new(dir);
    if !root.is_dir() {
        return None;
    }
    let mut ranked: Vec<(u8, std::path::PathBuf)> = Vec::new();
    for path in mtk_collect_files(root, 3) {
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()) else { continue };
        if !(name.ends_with(".bin") || name.ends_with(".da")) {
            continue;
        }
        let rank = if name.contains("mtk_allinone") || name.contains("allinone") {
            0
        } else if name.contains("mtk_da") || name == "da.bin" || name == "da_pl.bin"
            || name.starts_with("da_") || name.contains("_da_") || name.ends_with("_da.bin")
        {
            1
        } else if name.contains("download_agent") || name.contains("downloadagent") || name.ends_with(".da") {
            2
        } else {
            3
        };
        ranked.push((rank, path));
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().find_map(|(_, path)| {
        if matches!(kun_mtk::da_file::looks_like_da_file(&path), Ok(true)) {
            Some(path)
        } else {
            None
        }
    })
}

fn find_mtk_preloader(dir: &str) -> Option<std::path::PathBuf> {
    let root = std::path::Path::new(dir);
    if !root.is_dir() {
        return None;
    }
    mtk_collect_files(root, 3).into_iter().find(|path| {
        let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        name.ends_with(".bin") && (name.contains("preloader") || name.contains("pre-loader"))
    })
}

fn find_mtk_auth(dir: &str) -> Option<std::path::PathBuf> {
    let root = std::path::Path::new(dir);
    if !root.is_dir() {
        return None;
    }
    let mut candidates: Vec<std::path::PathBuf> = mtk_collect_files(root, 3)
        .into_iter()
        .filter(|path| {
            path.extension()
                .map(|e| e.to_string_lossy().eq_ignore_ascii_case("auth"))
                .unwrap_or(false)
        })
        .collect();
    candidates.sort_by_key(|p| {
        let name = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if name.contains("auth_sv5") { 0 } else if name.contains("auth") { 1 } else { 2 }
    });
    candidates.into_iter().next()
}

fn looks_like_mtk_firmware_dir(dir: &str) -> bool {
    find_mtk_scatter(dir).is_some() || find_mtk_preloader(dir).is_some()
}

/// 一次 MTK 固件目录解析的结果（给「选择资料 / 自动选择」共用）。
struct MtkPackageDiscovery {
    scatter: Option<std::path::PathBuf>,
    scatter_info: Option<kun_mtk::types::ScatterInfo>,
    da: Option<String>,
    preloader: Option<String>,
    auth: Option<String>,
}

fn discover_mtk_package(dir: &str) -> MtkPackageDiscovery {
    let scatter = find_mtk_scatter(dir);
    let scatter_info = scatter.as_ref().map(|p| kun_mtk::scatter::parse_file(p));
    let path_string = |p: Option<std::path::PathBuf>| p.map(|v| v.to_string_lossy().into_owned());
    MtkPackageDiscovery {
        scatter,
        scatter_info,
        da: path_string(find_mtk_da(dir)),
        preloader: path_string(find_mtk_preloader(dir)),
        auth: path_string(find_mtk_auth(dir)),
    }
}

/// 把发现的 MTK 文件写回全局快照 / 界面 PathBox，并把 scatter 铺进分区表。
/// 返回给操作日志的 (消息, 级别) 列表。
fn apply_mtk_package_dir(app: Option<&AppWindow>, dir: &str, pkg: &MtkPackageDiscovery) -> Vec<(String, i32)> {
    let mut logs = Vec::new();
    if let Some(store) = MTK_FILES.get() {
        if let Ok(mut g) = store.lock() {
            *g = (
                pkg.preloader.clone().unwrap_or_default(),
                pkg.auth.clone().unwrap_or_default(),
                pkg.da.clone().unwrap_or_default(),
            );
        }
    }
    if let Some(a) = app {
        a.set_mtk_da(pkg.da.clone().unwrap_or_default().into());
        a.set_mtk_preloader(pkg.preloader.clone().unwrap_or_default().into());
        a.set_mtk_auth(pkg.auth.clone().unwrap_or_default().into());
    }

    if let Some(info) = &pkg.scatter_info {
        if info.valid && !info.partitions.is_empty() {
            let count = apply_scatter_partitions(info);
            let total: u64 = info.partitions.iter().map(|p| p.size).sum();
            logs.push((
                format!(
                    "已自动载入 MTK 分区表：{count} 个分区（{} / {}，共 {}）",
                    if info.chip_name.is_empty() { "未知" } else { &info.chip_name },
                    if info.storage_name.is_empty() { "未知" } else { &info.storage_name },
                    human_size(total),
                ),
                1,
            ));
        } else {
            logs.push(("分区表文件解析失败：scatter 中没有可用分区".to_string(), 3));
        }
    } else {
        if let Some(store) = PARTITIONS.get() {
            if let Ok(mut rows) = store.lock() { rows.clear(); }
        }
        if let Some(mut map) = MTK_MAP.get_or_init(|| Mutex::new(HashMap::new())).lock().ok() {
            map.clear();
        }
        if let Some(a) = app {
            let weak = a.as_weak();
            push_partitions_with(Some(&weak));
        } else {
            push_partitions_with(None);
        }
        logs.push((
            format!("资料目录里没有找到可解析的 MTK 分区表文件（scatter.txt / *.xml）：{dir}"),
            2,
        ));
    }

    if let Some(da) = &pkg.da {
        logs.push((format!("已自动识别 MTK 引导文件（DA）：{}", file_name_of(da)), 1));
    } else {
        logs.push((
            "没有找到 MTK 引导文件（DA）：固件包里缺少 MTK_AllInOne_DA.bin / DA_PL.bin 时，请点「引导文件」手动选择；不要拿 preloader 当 DA".to_string(),
            2,
        ));
    }
    if let Some(p) = &pkg.preloader {
        logs.push((format!("已自动识别预引导文件：{}", file_name_of(p)), 1));
    }
    if let Some(a) = &pkg.auth {
        logs.push((format!("已自动识别 Auth 校验文件：{}", file_name_of(a)), 1));
    }
    let _ = pkg.scatter.as_ref();
    logs
}

/// 当前勾选的分区名。
fn checked_partition_names() -> Vec<String> {
    let Some(store) = PARTITIONS.get() else { return Vec::new() };
    let Ok(rows) = store.lock() else { return Vec::new() };
    rows.iter().filter(|r| r.checked).map(|r| r.name.clone()).collect()
}

/// 按分区名更新状态列（MTK 刷写/读回/擦除时由 CLI 的 rowStatus 事件驱动）。
pub fn set_partition_row_status(name: &str, status: &str, tone: i32) {
    let Some(store) = ROW_STATUS.get() else { return };
    {
        let Ok(mut map) = store.lock() else { return };
        map.insert(name.to_ascii_lowercase(), (status.to_string(), tone));
    }
    push_partitions_with(None);
}

/// 开始新一轮 MTK 任务前清掉上一轮的动态状态（回到「镜像已选择/就绪」）。
fn clear_partition_row_status() {
    if let Some(store) = ROW_STATUS.get() {
        if let Ok(mut map) = store.lock() {
            map.clear();
        }
    }
    push_partitions_with(None);
}

/// 清空工作台「上一次的选择」：资料目录 / 引导（含 VIP）/ 云端引导选中项 / 分区表 / 绑定镜像。
///
/// 触发点：
///   ① 切换模式（Workbench `changed mode` → `m:reset-selection`）—— 2026-12-20 用户反馈
///      「两个模式切换文件不清空重选，直接用容易报错」；
///   ② 程序启动（启动一律重置选择，见 main() 里删掉 paths.json 的那段）。
fn reset_workbench_selection() {
    if let Some(store) = PARTITIONS.get() {
        if let Ok(mut g) = store.lock() { g.clear(); }
    }
    if let Some(luns) = EXPANDED_LUNS.get() {
        if let Ok(mut g) = luns.lock() { g.clear(); }
    }
    if let Some(xml) = SELECTED_XML.get() {
        if let Ok(mut g) = xml.lock() { g.clear(); }
    }
    if let Some(rows) = ROW_STATUS.get() {
        if let Ok(mut g) = rows.lock() { g.clear(); }
    }
    if let Some(map) = MTK_MAP.get() {
        if let Ok(mut g) = map.lock() { g.clear(); }
    }
    if let Some(slot) = XIAOMI_SCRIPT_SLOT.get() {
        if let Ok(mut g) = slot.lock() { *g = None; }
    }
    if let Some(m) = WORKBENCH_CTX.get() {
        if let Ok(mut c) = m.lock() {
            c.dir.clear();
            c.programmer.clear();
        }
    }
    if let Some(app) = APP_WEAK.get().and_then(|m| m.lock().ok()).and_then(|g| g.upgrade()) {
        app.global::<BackendBridge>().set_programmer_path("".into());
        install_vip_state(&app.as_weak(), None);
        let cb = app.global::<CloudBridge>();
        cb.set_loader_selected(MANUAL_LOADER_VALUE.into());
        cb.set_loader_label("".into());
    }
    push_partitions_with(None);
}

/// 分区名 → (物理地址, 区域)。来源可以是 scatter 铺表，也可以是设备 GPT 读回。
fn mtk_partition_addr(name: &str) -> Option<(u64, String)> {
    MTK_MAP
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .ok()?
        .get(&name.to_ascii_lowercase())
        .cloned()
}

/// 把勾选分区转成 MTK 读回/擦除作业。缺地址、保护分区会进 skipped 列表并说明原因。
fn mtk_checked_jobs() -> (Vec<serde_json::Value>, Vec<String>) {
    let Some(store) = PARTITIONS.get() else {
        return (Vec::new(), Vec::new());
    };
    let Ok(rows) = store.lock() else {
        return (Vec::new(), Vec::new());
    };
    let mut jobs = Vec::new();
    let mut skipped = Vec::new();
    for r in rows.iter().filter(|r| r.checked) {
        if r.guarded {
            skipped.push(format!("{}（受保护）", r.name));
            continue;
        }
        let Some((addr, region)) = mtk_partition_addr(&r.name) else {
            skipped.push(format!("{}（缺少分区信息）", r.name));
            continue;
        };
        if addr == 0 || r.size_bytes == 0 {
            skipped.push(format!("{}（位置信息无效）", r.name));
            continue;
        }
        jobs.push(json!({
            "name": r.name,
            "addr": addr,
            "size": r.size_bytes,
            "region": region,
        }));
    }
    (jobs, skipped)
}

/// MTK 三个已选文件快照（preloader, auth, da）。
fn mtk_files_snapshot() -> (String, String, String) {
    MTK_FILES
        .get()
        .and_then(|m| m.lock().ok())
        .map(|g| g.clone())
        .unwrap_or_default()
}

/// 解析 MTK 串口（端口锁定的入口）。
///
/// MTK 的端口就是一个普通串口：下拉里选中的 / 上次锁定的口优先；扫到了 MTK 设备
/// 但锁定的口不在了（天玑 1200 及以下在 BROM → Preloader → DA 会跳端口）时，
/// 按 `kun_mtk::device::relock_mtk_port` 跟到同一台 MTK 设备的新口并把锁改过去；
/// 还没锁过时按 BROM > Preloader > DA 锁一个。
fn resolve_mtk_port(context: &WorkbenchCtx) -> Result<String, String> {
    let devs = kun_mtk::device::scan_mtk_devices();
    let explicit = (!context.port.is_empty() && context.port != "串口")
        .then(|| context.port.clone());
    let locked = mtk_locked_port();
    let prefer = explicit.clone().or_else(|| (!locked.is_empty()).then_some(locked.clone()));
    if let Some(p) = prefer {
        if devs.is_empty() {
            // 一个 MTK 设备都没扫到（驱动枚举失败 / 拔掉了）：保留用户手选的口，让 CLI 给出具体错误。
            return Ok(lock_mtk_port(&p));
        }
        match kun_mtk::device::relock_mtk_port(&p, &devs) {
            kun_mtk::device::PortLock::Same(d) => return Ok(lock_mtk_port(&d.port_selector())),
            kun_mtk::device::PortLock::Jumped { from, to } => {
                let selector = lock_mtk_port(&to.port_selector());
                // 之前锁的就是这个口（或者根本没手选）才提示「跳口」；随手选了别的口不刷这条提示。
                if from.eq_ignore_ascii_case(&locked) || explicit.is_none() {
                    if let Some(sink) = ui_sink() {
                        sink.log(
                            &format!(
                                "锁端口：{from} 已不在，同一台 MTK 设备跳到了 {selector}（{} 阶段），已自动跟随锁定",
                                to.stage.name()
                            ),
                            2,
                        );
                    }
                }
                publish_mtk_port_to_ui(&selector);
                return Ok(selector);
            }
            kun_mtk::device::PortLock::New(d) => {
                let selector = lock_mtk_port(&d.port_selector());
                publish_mtk_port_to_ui(&selector);
                return Ok(selector);
            }
            kun_mtk::device::PortLock::Missing => {}
        }
        // 扫到了设备但都没有可用选择器（或匹配不上）：沿用原来的口兜底。
        return Ok(lock_mtk_port(&p));
    }
    // 完全没锁过：按 BROM > Preloader > DA 锁一个
    match kun_mtk::device::relock_mtk_port("", &devs) {
        kun_mtk::device::PortLock::New(d) => {
            let selector = lock_mtk_port(&d.port_selector());
            publish_mtk_port_to_ui(&selector);
            Ok(selector)
        }
        _ => Err("没有发现 MTK 端口：请确认手机已关机并通过 USB 连接（BROM 模式需按住音量键插入），且已安装 MTK VCOM 驱动。若设备管理器里已有 MTK/Preloader 但本程序仍看不到，请重新安装驱动或换一个 USB 2.0 数据口".to_string()),
    }
}

/// 把行里绑定的镜像解析成真实文件路径：绝对路径直接用，文件名按资料目录拼。
fn resolve_mtk_image_path(dir: &str, image: &str) -> Option<std::path::PathBuf> {
    let image = image.trim();
    if image.is_empty() {
        return None;
    }
    let p = std::path::Path::new(image);
    if p.is_file() {
        return Some(p.to_path_buf());
    }
    if !dir.trim().is_empty() {
        let joined = std::path::Path::new(dir).join(image);
        if joined.is_file() {
            return Some(joined);
        }
    }
    None
}

/// 把勾选分区转成 MTK **写入**作业（可视化刷写：每行用各自绑定的镜像，可双击换镜像）。
///
/// 缺镜像 / 缺地址 / 保护分区进 skipped 并写明原因；调用方在 jobs 为空时把原因告知用户。
/// 与读回/擦除的关键差别：作业带 `file_path`，每条只写该行绑定的镜像。
fn mtk_checked_write_jobs(dir: &str) -> (Vec<serde_json::Value>, Vec<String>) {
    let Some(store) = PARTITIONS.get() else {
        return (Vec::new(), Vec::new());
    };
    let Ok(rows) = store.lock() else {
        return (Vec::new(), Vec::new());
    };
    let mut jobs = Vec::new();
    let mut skipped = Vec::new();
    for r in rows.iter().filter(|r| r.checked) {
        if r.guarded {
            skipped.push(format!("{}（受保护）", r.name));
            continue;
        }
        let Some((addr, region)) = mtk_partition_addr(&r.name) else {
            skipped.push(format!("{}（缺少分区地址，请先读取分区表）", r.name));
            continue;
        };
        if addr == 0 || r.size_bytes == 0 {
            skipped.push(format!("{}（位置/容量信息无效）", r.name));
            continue;
        }
        let Some(path) = resolve_mtk_image_path(dir, &r.image) else {
            skipped.push(format!("{}（缺少镜像，双击该行选择）", r.name));
            continue;
        };
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if len == 0 {
            skipped.push(format!("{}（镜像为空）", r.name));
            continue;
        }
        jobs.push(json!({
            "name": r.name,
            "file_path": path.to_string_lossy().into_owned(),
            "addr": addr,
            "size": r.size_bytes,
            "region": region,
        }));
    }
    (jobs, skipped)
}

/// 从设备读取 MTK 分区表（BROM → DA → GPT），供「读分区表」无 scatter 时回退、
/// 以及「MTK功能 › 从设备读分区表」共用。
///
/// 对齐 EDL 的「连接并读分区表」与 LiteMtk 的 `device_info().partitions`：
/// 读回来的分区带地址/区域，铺进左侧表格后即可勾选读回 / 写入 / 擦除。
fn mtk_read_device_gpt() -> (String, String) {
    let context = menu_ctx();
    let port = match resolve_mtk_port(&context) {
        Ok(p) => p,
        Err(message) => {
            if let Some(sink) = ui_sink() {
                sink.log(&format!("从设备读分区表：{message}"), 3);
            }
            return ("没有发现 MTK 端口".into(), message);
        }
    };
    let (preloader, _, da) = mtk_files_snapshot();
    let da = if da.is_empty() {
        find_mtk_da(&context.dir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        da
    };
    if da.is_empty() {
        let message = "缺少 MTK 引导文件（DA）：请选择含 DA 的固件文件夹，或在「引导文件」里手动选择";
        if let Some(sink) = ui_sink() {
            sink.log(&format!("从设备读分区表：{message}"), 3);
        }
        return ("缺少 MTK 引导文件".into(), message.to_string());
    }
    // 重读设备分区表前清空旧表/旧地址，避免和上一轮 scatter 行混在一起。
    if let Some(store) = PARTITIONS.get() {
        if let Ok(mut g) = store.lock() {
            g.clear();
        }
    }
    if let Ok(mut map) = MTK_MAP.get_or_init(|| Mutex::new(HashMap::new())).lock() {
        map.clear();
    }
    clear_partition_row_status();
    if let Some(sink) = ui_sink() {
        sink.log(&format!("正在通过 {port} 读取设备分区表（BROM → DA）…"), 2);
    }
    let mut args = vec![
        "mtk".to_string(),
        "read-gpt".to_string(),
        "--port".to_string(),
        port,
        "--da".to_string(),
        da,
    ];
    if !preloader.is_empty() {
        args.push("--preloader".into());
        args.push(preloader);
    }
    run_mtk_task("读取设备分区表", "读取设备分区表", args)
}

/// 把 scatter 解析结果铺进左侧分区表。
///
/// 与 `apply_gpt_partitions` 的区别：scatter 来自**本地固件包**，
/// 每条都带镜像文件名与真实大小 —— 所以镜像列直接有值，可以勾选就刷。
fn apply_scatter_partitions(info: &kun_mtk::types::ScatterInfo) -> usize {
    let Some(store) = PARTITIONS.get() else { return 0 };
    let Ok(mut rows) = store.lock() else { return 0 };
    rows.clear();
    // scatter 重铺表 = 地址/区域全量刷新（读回/擦除/写作业从这里取物理地址）。
    if let Ok(mut m) = MTK_MAP
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        m.clear();
        for part in &info.partitions {
            if part.name.trim().is_empty() {
                continue;
            }
            m.insert(
                part.name.to_ascii_lowercase(),
                (part.start_address, part.region.clone()),
            );
        }
    }
    let protect = ctx().protect;
    for part in &info.partitions {
        if part.name.trim().is_empty() {
            continue;
        }
        // 镜像路径：scatter 解析时已给出绝对路径；文件不存在时退回文件名（供 UI 显示）
        let image = if part.absolute_file_path.is_empty() || !part.file_exists {
            part.file_name.clone()
        } else {
            part.absolute_file_path.clone()
        };
        rows.push(PartitionEntry {
            name: part.name.clone(),
            image,
            size_bytes: part.size,
            // scatter 的 is_download 决定默认勾选（与 MTK 官方工具一致）
            checked: part.is_download,
            guarded: protect && is_protected_partition(&part.name),
            has_gpt: false,
            lun: 0,
        });
    }
    let count = rows.len();
    drop(rows);
    push_partitions_with(None);
    count
}

/// FB / OS 模式「写分区」：把勾选的分区用 fastboot 刷。
///
/// 与 EDL 的整包刷写不同，fastboot 是按分区 `flash`，所以这里必须
/// **每个分区都有镜像文件**才动手；否则先报清楚哪几个缺文件，不盲刷。
///
/// ## 为什么改成一次进程刷全部分区
///
/// 原实现每个分区 spawn 一次 `fastboot.exe`：进程启动 + USB 设备枚举约 300ms，
/// 小米线刷 40+ 分区光进程开销就 12 秒以上。`fastboot flash p1 f1 p2 f2 …`
/// 一次进程刷完，设备只枚举一次。
///
/// 失效回退：批量调用整体失败（例如输出里一个 `Writing` 段都没有）时，
/// 退回逐分区模式 —— 这样单个分区失败不会连累其余分区、也能拿到具体原因。
fn flash_fastboot_selected(label: &str) -> (String, String) {
    let Some(store) = PARTITIONS.get() else {
        return (format!("{label}：分区表未就绪"), String::new());
    };
    let picked: Vec<(String, String)> = {
        let Ok(rows) = store.lock() else {
            return (format!("{label}：分区表被占用"), String::new());
        };
        rows.iter()
            .filter(|r| r.checked)
            .map(|r| (r.name.clone(), r.image.clone()))
            .collect()
    };
    if picked.is_empty() {
        return (
            format!("{label}：没有勾选任何分区"),
            "请先在分区表里勾选要刷写的分区".to_string(),
        );
    }
    let missing: Vec<&str> = picked
        .iter()
        .filter(|(_, img)| img.is_empty() || !Path::new(img).is_file())
        .map(|(n, _)| n.as_str())
        .collect();
    if !missing.is_empty() {
        return (
            format!("{label}：{} 个分区没有镜像文件", missing.len()),
            format!("缺少镜像：{}", missing.join("、")),
        );
    }

    // 小米线刷（FB）勾选项：切槽（脚本里的 set_active）→ 回锁 → 自动重启，全部刷写成功后执行。
    let opts = ctx();
    let is_fb = opts.mode == "FB";
    let want_relock = is_fb && opts.relock;
    let script_slot = if is_fb {
        XIAOMI_SCRIPT_SLOT
            .get()
            .and_then(|m| m.lock().ok())
            .and_then(|g| g.clone())
    } else {
        None
    };
    let wanted_post = fastboot_post_commands(want_relock, opts.auto_reboot, script_slot.as_deref());
    if want_relock {
        if let Some(sink) = ui_sink() {
            sink.log(
                "[小米线刷] 已勾选「回锁」：全部刷写成功后将执行 fastboot flashing lock（请确认系统能正常开机）",
                2,
            );
        }
    }
    let paths = tools::ToolsPaths::detect();
    let names: Vec<String> = picked.iter().map(|(n, _)| n.clone()).collect();
    // 多设备时指定 serial，避免 fastboot 选错设备（也省一次枚举歧义）。
    let serial = tools::adb_devices(&paths)
        .ok()
        .and_then(|d| d.first().map(|x| x.serial.clone()));
    let items: Vec<(String, std::path::PathBuf)> = picked
        .iter()
        .map(|(name, image)| (name.clone(), std::path::PathBuf::from(image)))
        .collect();

    if let Some(sink) = ui_sink() {
        sink.log(&format!("正在刷写 {} 个分区…", items.len()), 2);
    }

    let mut ok = 0usize;
    let mut failed: Vec<String> = Vec::new();
    let mut log = String::new();
    match tools::fastboot_flash_batch(&paths, &items, serial.as_deref()) {
        Ok(outcome) if !outcome.details.is_empty() => {
            ok = outcome.ok_count;
            failed = outcome.failed.clone();
            for (name, detail) in &outcome.details {
                log.push_str(&format!("{name}：{detail}\n"));
            }
        }
        // 批量调用的输出解析不出逐分区结果（老版本 fastboot / 异常退出）：
        // 退回逐分区，保证「每个分区都有明确结论」。
        other => {
            if let Err(_e) = &other {
                if let Some(sink) = ui_sink() {
                    sink.log("正在逐个分区刷写…", 2);
                }
            }
            for (name, image) in &picked {
                match tools::fastboot_flash(&paths, name, Path::new(image)) {
                    Ok(out) if out.ok => {
                        ok += 1;
                        log.push_str(&format!("{name}：完成\n"));
                    }
                    Ok(out) => {
                        failed.push(name.clone());
                        log.push_str(&format!("{name}：{}\n", out.combined().trim()));
                    }
                    Err(e) => {
                        failed.push(name.clone());
                        log.push_str(&format!("{name}：{e}\n"));
                    }
                }
            }
        }
    }
    let mut status = if failed.is_empty() {
        "全部刷写完成".to_string()
    } else {
        format!("已刷写 {ok} 个，失败 {} 个（{}）", failed.len(), failed.join("、"))
    };
    let mut post_failed: Vec<String> = Vec::new();
    if failed.is_empty() {
        for (what, args) in &wanted_post {
            let mut argv: Vec<String> = Vec::new();
            if let Some(s) = &serial {
                argv.push("-s".to_string());
                argv.push(s.clone());
            }
            argv.extend(args.iter().cloned());
            let argv_refs: Vec<&str> = argv.iter().map(|s| s.as_str()).collect();
            match tools::run(&paths.fastboot, &argv_refs) {
                Ok(out) if out.ok => {
                    log.push_str(&format!(
                        "$ fastboot {}\n{}\n",
                        args.join(" "),
                        out.combined().trim()
                    ));
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("{what}：完成"), 1);
                    }
                }
                Ok(out) => {
                    post_failed.push(what.clone());
                    log.push_str(&format!(
                        "$ fastboot {}\n{}\n",
                        args.join(" "),
                        out.combined().trim()
                    ));
                }
                Err(e) => {
                    post_failed.push(what.clone());
                    log.push_str(&format!("$ fastboot {} → {e}\n", args.join(" ")));
                }
            }
        }
    }
    if !post_failed.is_empty() {
        status.push_str(&format!("；{}失败", post_failed.join("、")));
        if let Some(sink) = ui_sink() {
            sink.log(
                &format!("[小米线刷] ✗ {}失败，请检查设备连接与当前状态", post_failed.join("、")),
                3,
            );
        }
    } else if failed.is_empty() && !wanted_post.is_empty() {
        let done: Vec<&str> = wanted_post.iter().map(|(what, _)| what.as_str()).collect();
        status.push_str(&format!("；{}完成", done.join("、")));
    }
    let result = (status, log);
    // 记进历史并上报：Fastboot 刷写不经过 EDL 那条路径，必须单独补上。
    record_non_edl_operation(
        label,
        failed.is_empty() && post_failed.is_empty(),
        &result.0,
        &names.join(","),
    );
    result
}

/// FB / OS 模式「擦分区」：擦掉勾选的分区。
fn erase_fastboot_selected() -> (String, String) {
    let Some(store) = PARTITIONS.get() else {
        return ("分区表还没有准备好".to_string(), String::new());
    };
    let names: Vec<String> = {
        let Ok(rows) = store.lock() else {
            return ("分区表正忙，请稍后再试".to_string(), String::new());
        };
        rows.iter().filter(|r| r.checked).map(|r| r.name.clone()).collect()
    };
    if names.is_empty() {
        return (
            "请先勾选要擦除的分区".to_string(),
            "在左侧分区表里勾选要擦除的分区后再试".to_string(),
        );
    }
    let paths = tools::ToolsPaths::detect();
    let mut ok = 0usize;
    let mut failed: Vec<String> = Vec::new();
    let mut log = String::new();
    for name in &names {
        match tools::fastboot_erase(&paths, name) {
            Ok(out) if out.ok => {
                ok += 1;
                log.push_str(&format!("{name}：已擦除\n"));
            }
            Ok(out) => {
                failed.push(name.clone());
                log.push_str(&format!("{name}：{}\n", out.combined().trim()));
            }
            Err(e) => {
                failed.push(name.clone());
                log.push_str(&format!("{name}：{e}\n"));
            }
        }
    }
    let result = if failed.is_empty() {
        ("所选分区已擦除".to_string(), log)
    } else {
        (
            format!("已擦除 {ok} 个，失败 {} 个（{}）", failed.len(), failed.join("、")),
            log,
        )
    };
    // 擦除同样是破坏性操作，必须可回溯。
    record_non_edl_operation("擦分区", failed.is_empty(), &result.0, &names.join(","));
    result
}


/// 分区表回填的诊断日志（真机上查「读到分区但表格仍空」用）。
pub(crate) fn diag_partition(msg: &str) {
    diag_file("diag-partitions.log", msg);
}

fn diag_menu(msg: &str) {
    diag_file("diag-menu.log", msg);
}

fn diag_file(name: &str, msg: &str) {
    use std::io::Write;
    let path = state_dir().join(name);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} {}", now_stamp(), msg);
    }
}
/// 用 PowerShell 弹一个系统文件选择框（不弹控制台窗口），取消返回 None。
///
/// 🔴 不能用 `-WindowStyle Hidden`：它会把**对话框一起藏起来**（对话框也是
///    这个 powershell 进程的窗口），表现为点了没反应。
///    隐藏控制台用 CREATE_NO_WINDOW —— 只作用于 powershell 自己的控制台。
fn choose_file(script: &str) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if path.is_empty() { None } else { Some(path) }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = script;
        None
    }
}

fn open_vip_dialog() {
    let Ok(dlg) = AuthDialog::new() else { return };

    // ── 芯片信息与默认授权方式 ──
    //
    // 2027-01-01 合规整改：内置免授权签名已全部移除，小米机型一律由用户自行提供签名，
    // 默认模式固定为「小米 · 自定义签名」（用户可手动切到 OPPO VIP）。
    let chip = current_chip_name().unwrap_or_default();
    dlg.set_chip(chip.clone().into());
    dlg.set_mode("xiaomi-custom".into());

    // 左栏内容：把已知芯片信息列出来（用户核对用）
    rebuild_left_panel(&dlg, &chip);

    // 回填已有配置（可能是先前自动发现的）
    if let Some(w) = APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade()) {
        let b = w.global::<BackendBridge>();
        dlg.set_digest_path(b.get_vip_digest());
        dlg.set_sign_path(b.get_vip_sign());
    }
    let dir = last_workbench_dir();
    dlg.set_search_dir(dir.clone().into());
    dlg.set_can_auto_find(!dir.is_empty());

    let weak_close = dlg.as_weak();
    dlg.on_close_dialog(move || {
        if let Some(d) = weak_close.upgrade() {
            let _ = d.hide();
        }
    });

    // ── 选择 digest（OPPO）──
    let weak_pick_d = dlg.as_weak();
    dlg.on_pick_digest(move || {
        let Some(d) = weak_pick_d.upgrade() else { return };
        let initial = d.get_search_dir().to_string();
        let picked = native_dialog::pick_files(
            "选择 OPPO VIP Digest 文件",
            &[("认证文件", "*.bin;*.txt;*.dat;*.*"), ("所有文件", "*.*")],
            false,
            &initial,
        );
        let Some(p) = picked.first() else { return };
        let path = p.to_string_lossy().to_string();
        d.set_digest_path(path.clone().into());

        // 解析出「分区标签 → 签名文件名」显示在左栏 ——
        // VIP 失败时设备只回一句 authentication 报错，用户看不出是选错了包。
        let (count, summary) = kun_edl::vip::summarize_digest(std::path::Path::new(&path));
        d.set_left_title("Digest 内容".into());
        d.set_left_text(
            if count == 0 {
                "⚠ 这个文件里没有解析出有效的分区记录 —— 可能选错了文件。".to_string()
            } else {
                format!("已解析 {count} 条分区记录：\n\n{summary}")
            }
            .into(),
        );
        d.set_status(if d.get_sign_path().is_empty() {
            "已选 Digest，还需要选择 Sign".into()
        } else {
            "".into()
        });
    });

    // ── 选择 sign（OPPO）──
    let weak_pick_s = dlg.as_weak();
    dlg.on_pick_sign(move || {
        let Some(d) = weak_pick_s.upgrade() else { return };
        let initial = d.get_search_dir().to_string();
        let picked = native_dialog::pick_files(
            "选择 OPPO VIP Sign 文件",
            &[("认证文件", "*.bin;*.txt;*.dat;*.*"), ("所有文件", "*.*")],
            false,
            &initial,
        );
        let Some(p) = picked.first() else { return };
        d.set_sign_path(p.to_string_lossy().to_string().into());
        d.set_status(if d.get_digest_path().is_empty() {
            "已选 Sign，还需要选择 Digest".into()
        } else {
            "".into()
        });
    });

    // ── 自动查找（OPPO）──
    let weak_auto = dlg.as_weak();
    dlg.on_auto_find(move || {
        let Some(d) = weak_auto.upgrade() else { return };
        let dir = last_workbench_dir();
        if dir.is_empty() {
            d.set_status("还没有资料目录 —— 先在刷机界面选择资料".into());
            return;
        }
        d.set_status("正在查找…".into());
        let weak = d.as_weak();
        std::thread::spawn(move || {
            let found = vip_discover::discover(std::path::Path::new(&dir), None, true);
            let _ = slint::invoke_from_event_loop(move || {
                let Some(d) = weak.upgrade() else { return };
                match found {
                    Some(pkg) => {
                        let (count, summary) =
                            kun_edl::vip::summarize_digest(std::path::Path::new(&pkg.digest));
                        d.set_digest_path(pkg.digest.clone().into());
                        d.set_sign_path(pkg.sign.clone().into());
                        d.set_left_title("Digest 内容".into());
                        d.set_left_text(
                            if count == 0 {
                                format!("Digest：{}\n\n（未解析出分区记录）", file_name_of(&pkg.digest))
                            } else {
                                format!("已解析 {count} 条分区记录：\n\n{summary}")
                            }
                            .into(),
                        );
                        d.set_status(
                            format!(
                                "找到：{} / {}",
                                file_name_of(&pkg.digest),
                                file_name_of(&pkg.sign)
                            )
                            .into(),
                        );
                    }
                    None => {
                        d.set_status(format!("在 {dir} 里没找到 digest/sign，请手动选择").into());
                    }
                }
            });
        });
    });

    // ── 应用 ──
    let weak_ok = dlg.as_weak();
    dlg.on_confirm(move || {
        let Some(d) = weak_ok.upgrade() else { return };
        let mode = d.get_mode().to_string();

        match mode.as_str() {
            // 小米自定义：用户粘贴的签名要落成临时文件给 CLI 用。
            //
            // 🔴 这里要把 digest 清空：否则上一次 OPPO 的配置会残留，
            //    CLI 会误走 OPPO VIP 分支而不是小米路径。
            //   （2027-01-01 起「小米 · 内置签名」已随合规整改移除。）
            "xiaomi-custom" => {
                let text = d.get_signature_text().to_string();
                if text.trim().is_empty() {
                    d.set_status("请先粘贴签名（256 字节，十六进制或 Base64）".into());
                    return;
                }
                let Some(bytes) = parse_signature_text(&text) else {
                    d.set_status("签名格式不认识（支持十六进制与 Base64）".into());
                    return;
                };
                if bytes.len() != kun_edl::xiaomi_sig::SIGNATURE_LENGTH {
                    d.set_status(
                        format!(
                            "签名长度应为 {} 字节，实际 {}",
                            kun_edl::xiaomi_sig::SIGNATURE_LENGTH,
                            bytes.len()
                        )
                        .into(),
                    );
                    return;
                }
                match write_xiaomi_signature(&bytes) {
                    Ok(path) => {
                        if let Some(w) =
                            APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade())
                        {
                            let b = w.global::<BackendBridge>();
                            b.set_vip_digest("".into());
                            b.set_vip_sign(path.clone().into());
                            b.set_vip_detected(true);
                        }
                        if let Some(sink) = ui_sink() {
                            sink.log("已保存小米自定义签名", 1);
                        }
                        let _ = d.hide();
                    }
                    Err(err) => d.set_status(format!("保存签名失败：{err}").into()),
                }
            }
            // OPPO VIP：digest 与 sign 两个文件都必须有。
            _ => {
                let digest = d.get_digest_path().to_string();
                let sign = d.get_sign_path().to_string();
                if digest.is_empty() || sign.is_empty() {
                    d.set_status("digest 与 sign 必须都选，只选一个不会生效".into());
                    return;
                }
                if let Some(w) =
                    APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade())
                {
                    let b = w.global::<BackendBridge>();
                    b.set_vip_digest(digest.clone().into());
                    b.set_vip_sign(sign.clone().into());
                    b.set_vip_detected(true);
                }
                if let Some(sink) = ui_sink() {
                    sink.log(
                        &format!(
                            "已设置 OPPO VIP 签名：{} / {}",
                            file_name_of(&digest),
                            file_name_of(&sign)
                        ),
                        1,
                    );
                }
                let _ = d.hide();
            }
        }
    });

    VIP_DIALOG.with(|c| {
        *c.borrow_mut() = Some(dlg);
        if let Some(d) = c.borrow().as_ref() {
            // 独立弹窗：居中到主窗所在显示器（以前从没设过位置，弹到哪里看系统默认）
            let anchor = APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade());
            center_window_before_show(d, anchor.as_ref().map(|a| a.window()), (780.0, 560.0), WindowFrame::Resizable);
            let _ = d.show();
        }
    });
}

/// 重建左栏（设备信息）。模式切换与首次打开都调用。
fn rebuild_left_panel(dlg: &AuthDialog, chip: &str) {
    if chip.is_empty() {
        dlg.set_left_title("设备信息".into());
        dlg.set_left_text("尚未识别到芯片 —— 请先连接设备。".into());
        return;
    }
    let display = kun_edl::chip::qualcomm_chip_display_name(chip);
    let text = format!(
        "芯片：{display}\n\n\
         本版本不内置任何免授权签名：若设备要求授权（Only nop and sig tag …），\n\
         请在右栏粘贴与该机型匹配的 256 字节签名（十六进制或 Base64）。"
    );
    dlg.set_left_title("设备信息".into());
    dlg.set_left_text(text.into());
}

/// 当前会话识别到的芯片名（无设备时返回空）。
fn current_chip_name() -> Option<String> {
    let w = APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade())?;
    let d = w.global::<DeviceBridge>();
    // DeviceBridge.chip：由读设备信息的路径写入（如 "SM8250"），未连接时是「未连接」。
    let info = d.get_chip().to_string();
    if info.is_empty() || info == "未连接" {
        return None;
    }
    // 芯片值可能是「高通 SM8250 (SDM845 兼容)」这类展示文本，
    // 逐个已知芯片名去匹配 —— 比解析自由文本可靠。
    for chip in [
        "SM8750", "SM8650", "SM8550", "SM8475", "SM8450", "SM8350", "SM8250", "SM8150", "SDM845",
        "SM7325", "SM7250", "SM7150", "SM7125", "SM6115",
    ] {
        if info.contains(chip) {
            return Some(chip.to_string());
        }
    }
    None
}

/// 解析用户粘贴的签名文本（十六进制或 Base64）。
fn parse_signature_text(text: &str) -> Option<Vec<u8>> {
    let cleaned: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() {
        return None;
    }
    // 十六进制：全 0-9a-fA-F 且长度为偶数
    if cleaned.len() % 2 == 0 && cleaned.chars().all(|c| c.is_ascii_hexdigit()) {
        let mut out = Vec::with_capacity(cleaned.len() / 2);
        let bytes = cleaned.as_bytes();
        for i in (0..bytes.len()).step_by(2) {
            let hi = (bytes[i] as char).to_digit(16)?;
            let lo = (bytes[i + 1] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    // Base64（标准字母表）
    base64_decode_text(&cleaned)
}

/// 最小 Base64 解码（标准字母表）。与 kun-edl 的那个一致，但这里要能处理
/// 用户粘贴的带换行文本（已在上层清掉空白）。
fn base64_decode_text(input: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut data = input.as_bytes();
    let mut padding = 0usize;
    while let [rest @ .., b'='] = data {
        data = rest;
        padding += 1;
    }
    if padding > 2 || (data.len() + padding) % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let mut chunk = [0u8; 4];
    for group in data.chunks(4) {
        let len = group.len();
        if len == 0 {
            break;
        }
        for (i, &b) in group.iter().enumerate() {
            chunk[i] = value(b)?;
        }
        for slot in chunk.iter_mut().skip(len) {
            *slot = 0;
        }
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        if len > 2 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
        }
        if len > 3 {
            out.push((chunk[2] << 6) | chunk[3]);
        }
    }
    if out.is_empty() { None } else { Some(out) }
}

/// 把小米签名写到状态目录，返回路径。
fn write_xiaomi_signature(bytes: &[u8]) -> std::io::Result<String> {
    let dir = state_dir().join("cache");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("xiaomi-sign.bin");
    std::fs::write(&path, bytes)?;
    Ok(path.to_string_lossy().to_string())
}

/// 用**原生**系统对话框选文件/目录（不走 PowerShell）。
///
/// 🔴 性能：PowerShell 冷启动约 1.3 秒 + WinForms 加载 0.5 秒 ——
///    用户点按钮后要等近 2 秒才看到窗口。原生 `GetOpenFileNameW` /
///    `SHBrowseForFolderW` 是毫秒级（见 native_dialog.rs）。
///    新代码一律用这个入口；`choose_file` 只留给历史 PowerShell 脚本路径。
fn choose_system_path(kind: &str, title: &str, filter: &str, multi: bool) -> Option<Vec<String>> {
    #[cfg(target_os = "windows")]
    {
        // dir 与 file 的返回类型不同，先各自算成 Vec<String> 再统一。
        let picked: Option<Vec<String>> = if kind == "dir" {
            native_dialog::pick_folder(title, "").map(|p| vec![p.to_string_lossy().into_owned()])
        } else {
            let filters: Vec<(&str, &str)> = filter
                .split('|')
                .collect::<Vec<_>>()
                .chunks(2)
                .filter_map(|c| if c.len() == 2 { Some((c[0], c[1])) } else { None })
                .collect();
            Some(
                native_dialog::pick_files(title, &filters, multi, "")
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect::<Vec<_>>(),
            )
        };
        match picked {
            Some(v) if !v.is_empty() => Some(v),
            _ => None,
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (kind, title, filter, multi);
        None
    }
}

/// 在后台线程弹系统对话框，选中结果经事件循环送回 UI（避免阻塞 UI 线程）。
///
/// 系统对话框需要自己的消息泵；在 UI 事件线程上同步弹会跟 Slint 的事件泵打架
/// （真机表现为点了没反应）。所以：spawn 后台线程 → 弹框 → invoke_from_event_loop 回填。
fn open_pick_dialog(title: &str, on_picked: Box<dyn FnOnce(Option<String>) + Send>) {
    let title = title.to_string();
    std::thread::spawn(move || {
        let picked = native_dialog::pick_files(&title, &[("所有文件", "*.*")], false, "")
            .first()
            .map(|p| p.to_string_lossy().into_owned());
        let _ = slint::invoke_from_event_loop(move || on_picked(picked));
    });
}

/// 把 MTK 解析结果写进 `MtkBridge`。
///
/// 写在 main.rs 里是因为 `global()` 需要 `slint::api::Component` trait ——
/// kun-ui 的 slint 依赖是 `default-features = false`，该 trait 不在顶层导出
/// （`use slint::api::Component` 编译不过）。而 main.rs 能用，是因为
/// `include_modules!` 生成的代码自带了 trait 导入。
fn apply_mtk_readings(output: &str) {
    let readings = mtk_readings::parse_readings(output);
    let Some(window) = app_weak().and_then(|w| w.upgrade()) else {
        return;
    };
    let bridge = window.global::<MtkBridge>();
    use slint::{ModelRc, VecModel};

    if let Some(v) = &readings.storage_kind {
        bridge.set_storage_kind(v.as_str().into());
    }
    if let Some(rows) = readings.partitions {
        let mut model = VecModel::<MtkPartitionRow>::default();
        for row in rows {
            model.push(row);
        }
        bridge.set_partitions(ModelRc::new(model));
    }
    if let Some(v) = &readings.partition_status {
        bridge.set_partition_status(v.as_str().into());
    }
    if let Some(v) = readings.slot_count {
        bridge.set_slot_count(v);
    }
    if let Some(v) = &readings.active_slot {
        bridge.set_active_slot(v.as_str().into());
    }
    if let Some(v) = readings.slot_a_priority {
        bridge.set_slot_a_priority(v);
    }
    if let Some(v) = readings.slot_b_priority {
        bridge.set_slot_b_priority(v);
    }
    if let Some(v) = readings.slot_a_tries {
        bridge.set_slot_a_tries(v);
    }
    if let Some(v) = readings.slot_b_tries {
        bridge.set_slot_b_tries(v);
    }
    if let Some(v) = readings.seccfg_version {
        bridge.set_seccfg_version(v);
    }
    if let Some(v) = &readings.seccfg_algo {
        bridge.set_seccfg_algo(v.as_str().into());
    }
    if let Some(v) = &readings.seccfg_lock {
        bridge.set_seccfg_lock(v.as_str().into());
    }
    if let Some(v) = &readings.seccfg_critical_lock {
        bridge.set_seccfg_critical_lock(v.as_str().into());
    }
    if let Some(v) = &readings.rpmb_status {
        bridge.set_rpmb_status(v.as_str().into());
    }
}

/// 会话日志写盘锁：操作日志会从 UI 线程、菜单线程、EDL 后台线程并发进来，
/// 用一把锁串行化「建文件 + 追加」，避免同一天的首行 header 被并发写坏。
static SESSION_LOG_LOCK: Mutex<()> = Mutex::new(());

/// 把一行操作日志同步追加到 `%LOCALAPPDATA%\KunClientState\logs\session-YYYYMMDD.log`。
///
/// 2026-12-19：测试版此前只把日志放在内存里（界面 2000 行 + 刷机记录上传），退出即丢；
/// 排查真机 9008 问题时用户机器上的 `session-20261219.log` 停在旧版客户端最后一次写入，
/// 完全看不到 beta 19.16 的握手过程。这里与旧客户端保持同一路径与 `[时间] [级别] 文本` 格式：
/// 每次启动/首行写 `==== KunClient <版本> | 时间 | 系统 ====` 头，之后逐行追加。
/// 写盘失败静默（日志不能反过来影响主流程）。
fn append_session_log(level: i32, text: &str) {
    let _guard = SESSION_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = kun_app::config::paths::combine("logs");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let now = Local::now();
    let path = dir.join(format!("session-{}.log", now.format("%Y%m%d")));
    let need_header = std::fs::metadata(&path).map(|m| m.len() == 0).unwrap_or(true);
    let tag = match level {
        1 => "OK",
        2 => "WARN",
        3 => "ERROR",
        4 => "BRAND",
        _ => "INFO",
    };
    let stamp = now.format("%Y-%m-%d %H:%M:%S");
    let mut out = String::new();
    if need_header {
        let os = kun_app::host_os::host_os_version_text();
        out.push_str(&format!(
            "==== KunClient {} | {stamp} | {os} ====\n",
            env!("CARGO_PKG_VERSION")
        ));
    }
    for line in text.lines() {
        out.push_str(&format!("[{stamp}] [{tag}] {line}\n"));
    }
    if out.is_empty() {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write as _;
        let _ = file.write_all(out.as_bytes());
    }
}

/// 关闭工具时清理运行环境：随包展开/下载的运行时工具（platform-tools、scrcpy）、
/// 云端引导缓存（`cache/loaders`，含已下载的引导文件与索引）以及临时目录
/// `%TEMP%\KunClientState`（更新包下载等）都删掉。
///
/// 保留：账号/设置/刷机记录/预刷备份/壁纸/workbench 记录（用户数据，不是运行环境）。
/// 返回值仅用于日志/测试：是否至少删掉了一个目录。删除全部为 best-effort，
/// 个别文件被占用（例如刚拉起的 adb）时忽略失败，下次启动会自动补齐。
fn cleanup_runtime_paths(cache_root: &Path, temp_state_root: &Path) -> bool {
    let mut removed_any = false;
    for dir in [cache_root, temp_state_root] {
        removed_any |= remove_dir_best_effort(dir);
    }
    removed_any
}

/// 尽力删除一个目录（Windows 上 remove_dir_all 偶发「目录不是空的（os error 145）」/
/// 文件被短暂占用：逐项再删一遍并重试几次）。返回是否真的删掉了内容。
fn remove_dir_best_effort(dir: &Path) -> bool {
    if !dir.exists() {
        return false;
    }
    let mut removed_any = false;
    if std::fs::remove_dir_all(dir).is_ok() {
        return true;
    }
    for _ in 0..4 {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.filter_map(Result::ok) {
                let p = entry.path();
                let removed = if p.is_dir() {
                    std::fs::remove_dir_all(&p).is_ok()
                } else {
                    std::fs::remove_file(&p).is_ok()
                };
                if removed {
                    removed_any = true;
                }
            }
        }
        if std::fs::remove_dir_all(dir).is_ok() || std::fs::remove_dir(dir).is_ok() {
            removed_any = true;
            break;
        }
        if !dir.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    removed_any
}

/// 清空所有运行日志：`logs/`（会话日志 / scrcpy 日志 / EDL 日志 / shell 错误日志）、
/// `workbench/` 下的诊断日志（*.log），以及 `%TEMP%` 里本工具产生的临时日志。
///
/// 2026-12-26 用户要求：关闭程序后清理所有相关产物（包括日志），重新启动时从空白开始，
/// 不再把上一轮的日志接着追加进同一个文件。
fn clear_logs(logs_dir: &Path, workbench_dir: &Path) -> bool {
    let mut removed = remove_dir_best_effort(logs_dir);
    if let Ok(entries) = std::fs::read_dir(workbench_dir) {
        for entry in entries.filter_map(Result::ok) {
            let p = entry.path();
            let is_log = p
                .extension()
                .map(|e| e.eq_ignore_ascii_case("log"))
                .unwrap_or(false);
            if is_log && p.is_file() && std::fs::remove_file(&p).is_ok() {
                removed = true;
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
        for entry in entries.filter_map(Result::ok) {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if name.starts_with("kun-log-copy-") || name.starts_with("kunclient-session-") {
                if std::fs::remove_file(entry.path()).is_ok() {
                    removed = true;
                }
            }
        }
    }
    removed
}

/// 清理旧版客户端遗留在状态目录里的可执行产物：旧安装包目录（`update/`）与旧版 root
/// 运行库（`root-runtime/`）。当前版本不依赖它们；「关闭程序后清理所有相关程序」顺带
/// 清掉，避免状态目录里长期躺着一堆 exe。
fn cleanup_legacy_runtime(state_root: &Path) -> bool {
    let mut removed = false;
    for name in ["update", "root-runtime"] {
        removed |= remove_dir_best_effort(&state_root.join(name));
    }
    removed
}

/// 结束本工具启动/拉起过的关联进程（退出时调用）：
///   · EXE 位于本工具状态目录下的进程（cache 展开的 platform-tools / scrcpy / 旧 runtime）；
///   · 当前进程的直接子进程（`当前exe edl/storage …` 的 CLI 子进程）；
///   · 与本工具同目录的 adb / fastboot / scrcpy（便携目录布局）。
///
/// 不按镜像名全机 taskkill：避免误伤用户其它程序（如 Android Studio 的 adb）。
#[cfg(windows)]
fn terminate_related_processes(state_root: &Path, exe_dir: Option<&Path>) {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };

    let norm = |p: &Path| -> String {
        let mut s = p.to_string_lossy().replace('/', "\\").to_ascii_lowercase();
        while s.ends_with('\\') {
            s.pop();
        }
        s
    };
    let root_prefix = format!("{}\\", norm(state_root));
    let exe_prefix = exe_dir.map(|d| format!("{}\\", norm(d)));
    let me = std::process::id();
    let is_bundled_tool = |name: &str| {
        name.eq_ignore_ascii_case("adb.exe")
            || name.eq_ignore_ascii_case("fastboot.exe")
            || name.eq_ignore_ascii_case("scrcpy.exe")
    };
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut entry);
        while ok != 0 {
            let pid = entry.th32ProcessID;
            let ppid = entry.th32ParentProcessID;
            if pid != 0 && pid != me {
                let name_end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..name_end]);
                let mut kill = ppid == me;
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE, 0, pid);
                if !h.is_null() {
                    if !kill {
                        let mut buf = [0u16; 1024];
                        let mut len = buf.len() as u32;
                        if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0 {
                            let path = String::from_utf16_lossy(&buf[..len as usize])
                                .replace('/', "\\")
                                .to_ascii_lowercase();
                            if path.starts_with(&root_prefix)
                                || exe_prefix
                                    .as_deref()
                                    .is_some_and(|p| path.starts_with(p) && is_bundled_tool(&name))
                            {
                                kill = true;
                            }
                        }
                    }
                    if kill {
                        let _ = TerminateProcess(h, 1);
                    }
                    CloseHandle(h);
                }
            }
            ok = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
    }
}

#[cfg(not(windows))]
fn terminate_related_processes(_state_root: &Path, _exe_dir: Option<&Path>) {}

/// 应用内云端更新是否正在跑（防止重复点「立即更新 / 一键更新并安装」并发下载）。
static UPDATE_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// 更新包已验签、程序即将退出交给安装脚本：退出清理时**不能**删 `%TEMP%\KunClientState\updates`
///（脚本还要把里面的新 exe copy 过去；删了就会 30 秒后回滚，旧版本就是这样更新不成功的）。
static UPDATE_INSTALL_PENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 关闭工具时自动上传完整会话日志到云端（在官网「刷机记录」里按账号可查看）。
///
/// 2026-12-22 用户要求：「当关闭工具自动上传云端，用户可以查看很详细的日志包括记录」。
/// 先等在途的操作记录上报完（最多 1.2 秒），再同步发一条「关闭工具」记录附带
/// 当天完整 `session-YYYYMMDD.log`（最多等 2.5 秒，断网也不会卡住退出）。
static EXIT_LOG_UPLOAD_ATTEMPTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn maybe_upload_exit_log() {
    if EXIT_LOG_UPLOAD_ATTEMPTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    // 只在已登录时上传：官网刷机记录按账号展示，未登录的匿名记录用户看不到。
    let logged_in = AUTH_TOKEN
        .get()
        .and_then(|g| g.lock().ok())
        .and_then(|g| g.clone())
        .map(|t| !t.trim().is_empty())
        .unwrap_or(false);
    if !logged_in {
        return;
    }
    let log = full_session_log_text();
    if log.trim().is_empty() {
        return;
    }
    let context = ctx();
    let record = kun_app::diag::FlashRecord {
        time_ms: kun_app::billing_service::unix_now_ms(),
        operation: "关闭工具（自动上传完整日志）".to_string(),
        device: if context.port.is_empty() || context.port == "串口" {
            String::new()
        } else {
            context.port
        },
        package: context.dir,
        partitions: String::new(),
        success: true,
        message: format!("工具关闭时自动上传完整操作日志（{} 字符）", log.chars().count()),
        duration_ms: 0,
    };
    edl_job::wait_pending_reports(std::time::Duration::from_millis(1200));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let ok = edl_job::report_flash_record_blocking(record);
        let _ = tx.send(ok);
    });
    let _ = rx.recv_timeout(std::time::Duration::from_millis(2500));
}

/// 关闭工具时调用：自动上传完整日志 + 清理所有相关运行产物。
///
/// 2026-12-26 用户要求：「在关闭程序过后应该清理掉所有有关的程序包括日志，
/// 在重新启动的时候重新开始」。这里按顺序：
///   1. 自动上传完整会话日志（要在删日志之前）；
///   2. 结束关联进程（adb 服务 / scrcpy 投屏 / CLI 子进程）；
///   3. 删运行环境（cache + 临时更新目录）；
///   4. 删全部日志（logs/、workbench/*.log、%TEMP% 临时日志）；
///   5. 删旧版遗留的可执行产物（update/、root-runtime/）。
/// 更新安装中（[`UPDATE_INSTALL_PENDING`]）跳过清理，把更新包留给安装脚本。
fn cleanup_runtime_on_exit() {
    if UPDATE_INSTALL_PENDING.load(std::sync::atomic::Ordering::SeqCst) {
        maybe_upload_exit_log();
        return;
    }
    maybe_upload_exit_log();
    let state_root = kun_app::config::paths::root();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    terminate_related_processes(&state_root, exe_dir.as_deref());
    let cache_root = kun_app::config::paths::cache_root();
    let temp_state_root = std::env::temp_dir().join("KunClientState");
    let _ = cleanup_runtime_paths(&cache_root, &temp_state_root);
    let _ = clear_logs(
        &kun_app::config::paths::combine("logs"),
        &kun_app::config::paths::combine("workbench"),
    );
    let _ = cleanup_legacy_runtime(&state_root);
}

/// 启动时（GUI 路径）先把上一轮留下的日志与旧版运行残留清掉，
/// 保证「重新启动的时候重新开始」——即使上次是被强杀/崩溃没走退出清理。
fn prepare_clean_start() {
    let state_root = kun_app::config::paths::root();
    let _ = clear_logs(
        &kun_app::config::paths::combine("logs"),
        &kun_app::config::paths::combine("workbench"),
    );
    let _ = cleanup_legacy_runtime(&state_root);
}

/// 由真实事件写入操作日志（不在 Slint 里写死任何一行）。
fn push_log(weak: &slint::Weak<AppWindow>, store: &LogStore, text: &str, level: i32) {
    // 2026-12-20 用户反馈「日志要普通用户看得懂，有些没必要写上去」：
    // 交互状态类记录（reset-selection / confirm-pending / 页面跳转）不进操作日志，
    // 既不写界面也不写会话日志，避免刷屏。
    if plain_text::is_internal_noise(text) {
        return;
    }
    // 2026-12-16 用户反馈「操作日志改的普通人都看的懂」：
    // 2026-12-16 用户反馈「OKAY/ERROR改回去」：
    // 正文仍翻成人话，但行首的结果标记保持原来的 OKAY / ERROR。
    let mark = match level { 1 => "OKAY", 3 => "ERROR", _ => "" };
    let display = plain_text::friendly_line(text);
    append_session_log(level, &display);
    let entry = WorkLogLine { time: now_clock().into(), text: display.into(), level, mark: mark.into() };
    let snapshot = {
        let mut lines = store.lock().unwrap();
        lines.push(entry);
        // 日志必须可回看：以前只留 18 条，前面的日志会被真的 drain 掉，
        // 用户看到的就是「旧日志消失」。现在保留最近 2000 条，界面用 Flickable
        // 滚动查看历史，导出日志也会带上完整记录。
        const MAX_LOG_LINES: usize = 2000;
        if lines.len() > MAX_LOG_LINES {
            let extra = lines.len() - MAX_LOG_LINES;
            lines.drain(0..extra);
        }
        lines.clone()
    };
    let w = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(app) = w.upgrade() {
            let bus = app.global::<LogBus>();
            bus.set_lines(ModelRc::new(VecModel::from(snapshot)));
            bus.set_revision(bus.get_revision() + 1);
        }
    });
}

/// 首次使用投屏时后台下载 scrcpy 云端资源包（约 5 MB）。
///
/// 1.0.24 起 scrcpy 不再内嵌进 exe：打开投屏小窗 / 点开始投屏时若缓存里没有，
/// 自动触发下载 + SHA-256 校验 + 解压安装；进度写进操作日志，结果回写投屏小窗状态区。
/// 已在下载则不重复起线程，返回 false（调用方仍可把「正在下载」状态显示出来）。
fn ensure_scrcpy_async(
    dialog: slint::Weak<MirrorDialog>,
    app: slint::Weak<AppWindow>,
) -> bool {
    if SCRCPY_DOWNLOADING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return false;
    }
    if let Some(d) = dialog.upgrade() {
        d.set_status_text("正在下载投屏组件…".into());
        d.set_detail_text("首次使用投屏会自动下载 scrcpy（约 5 MB），完成后点「开始投屏」即可".into());
    }
    if let Some(store) = LOG_STORE.get() {
        push_log(&app, store, "投屏：首次使用，正在下载投屏组件（scrcpy，约 5 MB）…", 2);
    }
    std::thread::spawn(move || {
        let mut lines: Vec<String> = Vec::new();
        let result = {
            let mut log = |line: &str| lines.push(line.to_string());
            crate::cloud_assets::ensure_scrcpy(&mut log)
        };
        if let Some(store) = LOG_STORE.get() {
            for line in &lines {
                push_log(&app, store, &format!("投屏：{line}"), 2);
            }
        }
        let ok = result.is_ok();
        let (status, detail) = match &result {
            Ok(dir) => (
                "投屏组件已就绪".to_string(),
                format!("投屏组件已下载并安装完成，请再点一次「开始投屏」\n{}", dir.display()),
            ),
            Err(e) => ("下载投屏组件失败".to_string(), e.clone()),
        };
        record_non_edl_operation("下载投屏组件（scrcpy）", ok, &status, "");
        if let Some(store) = LOG_STORE.get() {
            push_log(&app, store, &format!("投屏：{status}"), if ok { 1 } else { 3 });
        }
        SCRCPY_DOWNLOADING.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(d) = dialog.upgrade() {
                d.set_status_text(status.into());
                d.set_detail_text(detail.into());
            }
        });
    });
    true
}

/// 1.0.25 起 platform-tools（adb / fastboot）不再内嵌进 exe，登录成功后需确认其已就位。
fn adb_tools_ready() -> bool {
    let paths = tools::ToolsPaths::detect();
    paths.adb_exists() && paths.fastboot_exists()
}

/// 投屏弹窗的「刷新设备」：把 `adb devices` 结果写进设备下拉模型 / device-hint / status-text / 投屏日志。
///
/// 没有可用设备时再看 `adb devices` 的原始状态：`unauthorized`（没点「允许 USB 调试」）和
/// `offline` 不能被一句「未发现设备」糊弄过去，要直接告诉用户差哪一步。
///
/// 设备下拉：`device-titles` = 「型号 · 序列号」，`device-serials` = 同下标的序列号。
/// 自动选中规则：当前选中的序列号还在列表里就保留；否则选第一台；一台都没有就清空。
fn refresh_mirror_dialog_devices(d: &MirrorDialog) {
    let paths = tools::ToolsPaths::detect();
    let mut titles: Vec<slint::SharedString> = Vec::new();
    let mut serials: Vec<slint::SharedString> = Vec::new();
    let (status, hint) = match tools::adb_devices(&paths) {
        Ok(devices) if devices.is_empty() => {
            let states = tools::adb_device_states(&paths);
            if states.is_empty() {
                ("未发现 ADB 设备".to_string(), "请开启 USB 调试并在设备上点「允许」".to_string())
            } else {
                let desc = states.iter().map(|(s, st)| format!("{}（{}）", s, st)).collect::<Vec<_>>().join("、");
                let hint = if states.iter().any(|(_, st)| st == "unauthorized") {
                    format!("{}：请在手机上点「允许 USB 调试」", desc)
                } else {
                    format!("{}：设备不在可用状态，请重新插拔 USB 线或重开 USB 调试", desc)
                };
                ("设备未授权 / 不可用".to_string(), hint)
            }
        }
        Ok(devices) => {
            for dev in &devices {
                let name = if dev.model.is_empty() { dev.product.clone() } else { dev.model.clone() };
                let title = if name.is_empty() { dev.serial.clone() } else { format!("{} · {}", name, dev.serial) };
                titles.push(title.into());
                serials.push(dev.serial.clone().into());
            }
            (
                format!("发现 {} 台设备", devices.len()),
                devices
                    .iter()
                    .map(|d| format!("{} · {}", d.serial, if d.model.is_empty() { d.product.clone() } else { d.model.clone() }))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        }
        Err(e) => ("读取设备失败".to_string(), e),
    };
    d.set_device_hint(hint.clone().into());
    // 先写标题再写序列号：避免界面上出现「标题多、序列号少」的半更新下标越界。
    let has_devices = !serials.is_empty();
    d.set_device_titles(ModelRc::new(VecModel::from(titles.clone())));
    d.set_device_serials(ModelRc::new(VecModel::from(serials.clone())));
    let cur = d.get_serial().to_string();
    if !has_devices {
        d.set_serial("".into());
        d.set_device_label("".into());
    } else if let Some(idx) = serials.iter().position(|s| s.as_str() == cur) {
        d.set_device_label(titles[idx].clone());
    } else {
        d.set_serial(serials[0].clone());
        d.set_device_label(titles[0].clone());
    }
    d.set_device_menu_open(false);
    // 投屏进行中（关掉小窗再打开会走到这里）：只更新设备列表，不拿「发现 N 台设备」覆盖「投屏已启动」。
    if d.get_mirroring() {
        return;
    }
    d.set_status_text(status.clone().into());
    // 投屏小窗去掉了日志面板：刷新设备后清掉上一条失败原因，第二行回到设备提示。
    d.set_detail_text("".into());
    let log = format!("{}\n[投屏] {}\n{}\n", d.get_log().to_string(), status, hint);
    d.set_log(log.into());
}

/// 把主窗当前的 Theme global 同步到独立顶层窗口。
///
/// 独立 Window 的 Theme 是另一份 global：打开前不同步的话，深色模式 / 新岁装饰 /
/// 主题色 / 字体都会退回默认（浅色）—— 见 MirrorDialog / RootDialog 旁的注释。
fn sync_theme_globals(src: &Theme, dst: &Theme) {
    dst.set_dark(src.get_dark());
    dst.set_newyear(src.get_newyear());
    dst.set_accent_choice(src.get_accent_choice());
    dst.set_accent_is_custom(src.get_accent_is_custom());
    dst.set_accent_custom(src.get_accent_custom());
    dst.set_accent_custom_hex(src.get_accent_custom_hex());
    dst.set_font_choice(src.get_font_choice());
}

/// 打开独立的「一键 ROOT」小窗（2026-12-31 用户要求：和投屏小窗一样做成独立顶层窗口）。
///
/// 独立窗口的 Theme / ActionBridge 都是另一份 global：
///   · 打开前把主窗当前主题（深浅色 / 新岁装饰 / 强调色 / 字体）同步过去，深色模式下小窗不会还是浅色；
///   · 上一次没在跑时把状态 / 结果区清干净，保证每次打开都是干净的一次；正在跑则保留进度，关掉再打开能接着看；
///   · 和投屏小窗一样居中到主窗所在显示器（以前在工作台里是覆盖层，现在由 center_window_before_show 定位）。
fn show_root_dialog_window(app: &AppWindow, d: &RootDialog) {
    sync_theme_globals(&app.global::<Theme>(), &d.global::<Theme>());
    {
        let g = d.global::<ActionBridge>();
        if !g.get_root_busy() {
            g.set_status("空闲".into());
            g.set_output("".into());
            g.set_progress(0.0);
            d.set_started(false);
        }
    }
    center_window_before_show(d, Some(app.window()), (468.0, 700.0), WindowFrame::Fixed);
    let _ = d.show();
}

/// 打开独立的 ROM 工具箱窗口（Meta Super 合成 / OFP 解包）。
///
/// 2027-01-01 用户要求：和「一键 ROOT」小窗一样，从主窗覆盖层（Rectangle）改成独立顶层窗口。
/// 与 RootDialog 同款：
///   · 先同步主窗主题（独立 Window 的 Theme 是另一份 global）；
///   · 上一次没在后台生成 super.img 时把状态 / 输出清干净；生成中则保留状态，关掉再打开能接着看；
///   · 居中到主窗所在显示器（高级选项收起 620×456；展开后 .slint 自己长高到 512）。
fn show_rom_tools_dialog_window(app: &AppWindow, d: &RomToolsDialog) {
    sync_theme_globals(&app.global::<Theme>(), &d.global::<Theme>());
    {
        let g = d.global::<ActionBridge>();
        // 重新打开时清掉上一次的读取结果；后台生成 super.img 中则保留状态以便接续显示。
        if !g.get_status().starts_with("正在后台生成") {
            g.set_status("就绪".into());
            g.set_output("".into());
        }
    }
    center_window_before_show(d, Some(app.window()), (620.0, 456.0), WindowFrame::Resizable);
    let _ = d.show();
}

/// 打开独立的「镜像与 ROM 工具」窗口（AVB 信息 / AVB 签名 / 镜像浏览 / 小米 OTA 查询 /
/// 欧加 ROM 直链 / scatter 转 XML）。
///
/// 2027-01-01 用户要求：不做卡片，做成一键 ROOT 小窗（RootDialog）那种独立顶层窗口；
/// 入口在工作台「ROM功能」菜单（6 个工具各自直达），tool 为空时保持上次选中的工具。
fn show_image_tools_dialog_window(app: &AppWindow, d: &ImageToolsDialog, tool: &str) {
    {
        let g = d.global::<ActionBridge>();
        if !tool.is_empty() {
            g.set_image_tool(tool.to_string().into());
        }
        // 上一次还在跑（关掉小窗又点开）就保留状态；否则每次打开都是干净的一次。
        if !g.get_it_busy() {
            g.set_status("空闲".into());
            g.set_output("".into());
            g.set_progress(0.0);
            d.set_started(false);
        }
    }
    sync_theme_globals(&app.global::<Theme>(), &d.global::<Theme>());
    center_window_before_show(d, Some(app.window()), (560.0, 600.0), WindowFrame::Fixed);
    let _ = d.show();
}

/// Payload 提取小窗的分区勾选状态（Rust 侧持有真实数据；Slint 的 payload-parts 模型是它的投影）。
///
/// 为什么不在 Slint 侧直接改模型：`--partitions "a,b"` 要用 manifest 里的原始分区名，
/// 「已选 3 / 4 个分区 · 合计 2.10 GB」要按原始字节数累加（Slint 的 float 只有 f32，装不下大字节数）。
static PAYLOAD_SELECTION: OnceLock<Mutex<storage_tools_ui::PayloadSelection>> = OnceLock::new();

fn payload_selection() -> &'static Mutex<storage_tools_ui::PayloadSelection> {
    PAYLOAD_SELECTION.get_or_init(|| Mutex::new(storage_tools_ui::PayloadSelection::default()))
}

/// 把 Rust 侧勾选状态投影成小窗的 Slint 模型 + 计数 / 统计文案（必须在 UI 线程调用）。
fn sync_payload_dialog_model(g: &ActionBridge) {
    let (rows, count, selected, summary) = {
        let sel = payload_selection().lock().unwrap_or_else(|e| e.into_inner());
        let rows: Vec<PayloadPart> = sel
            .entries
            .iter()
            .zip(&sel.selected)
            .map(|(part, checked)| PayloadPart {
                name: part.name.clone().into(),
                size: storage_tools_ui::human_bytes(part.size).into(),
                detail: storage_tools_ui::payload_detail_text(part).into(),
                selected: *checked,
            })
            .collect();
        (rows, sel.len() as i32, sel.selected_count() as i32, sel.summary())
    };
    g.set_payload_parts(ModelRc::new(VecModel::from(rows)));
    g.set_payload_part_count(count);
    g.set_payload_selected(selected);
    g.set_payload_summary(summary.into());
}

/// 打开独立的「Payload 提取」窗口（2027-01-01 用户要求：payload 提取也做成一键 ROOT 同款独立顶层窗口，
/// 且要真正可用 —— 旧入口只打开 ROM 工具箱，旧 PayloadPage 的 6 个勾选框还是写死的假数据）。
///
/// 与 RootDialog / ImageToolsDialog 同款：
///   · 先同步主窗主题（独立 Window 的 Theme 是另一份 global）；
///   · 解析 / 提取还在跑时保留状态（关掉再打开能接着看），空闲时复位状态 / 输出；
///   · 保留上次选的 payload.bin、输出目录和已解析清单（重开不用再选一遍）。
fn show_payload_dialog_window(app: &AppWindow, d: &PayloadDialog) {
    sync_theme_globals(&app.global::<Theme>(), &d.global::<Theme>());
    {
        let g = d.global::<ActionBridge>();
        if !g.get_payload_busy() {
            g.set_status(if g.get_payload_parsed() { "清单已就绪".into() } else { "就绪".into() });
            g.set_output("".into());
            g.set_progress(0.0);
        }
    }
    center_window_before_show(d, Some(app.window()), (640.0, 670.0), WindowFrame::Fixed);
    let _ = d.show();
}

/// 打开独立的「Super 合并」窗口（2027-01-01 用户要求：工作台「ROM功能 → Super 合并」以前只打开
/// ROM 工具箱的 Meta Super 页签，里面没有它 → 点了没反应；
/// 现在独立顶层窗口，预演 / 写盘都是真实 `cli storage super-merge`）。
fn show_super_merge_dialog_window(app: &AppWindow, d: &SuperMergeDialog) {
    sync_theme_globals(&app.global::<Theme>(), &d.global::<Theme>());
    {
        let g = d.global::<ActionBridge>();
        if !g.get_sm_busy() {
            g.set_status("就绪".into());
            g.set_output("".into());
            g.set_progress(0.0);
        }
    }
    center_window_before_show(d, Some(app.window()), (620.0, 520.0), WindowFrame::Resizable);
    let _ = d.show();
}

/// 辅助功能三个独立小窗（APK 管理 / 文件传输 / GPT 分区）：各自 new 一个顶层 Window，
/// 打开前同步主窗主题并居中（与 RootDialog 同款）；关闭按钮直接隐藏窗口。
fn show_app_manager_dialog_window(app: &AppWindow, d: &AppManagerDialog) {
    sync_theme_globals(&app.global::<Theme>(), &d.global::<Theme>());
    center_window_before_show(d, Some(app.window()), (1160.0, 690.0), WindowFrame::Resizable);
    let _ = d.show();
}

fn show_file_transfer_dialog_window(app: &AppWindow, d: &FileTransferDialog) {
    sync_theme_globals(&app.global::<Theme>(), &d.global::<Theme>());
    center_window_before_show(d, Some(app.window()), (1100.0, 700.0), WindowFrame::Resizable);
    let _ = d.show();
}

fn show_gpt_partition_dialog_window(app: &AppWindow, d: &GptPartitionDialog) {
    sync_theme_globals(&app.global::<Theme>(), &d.global::<Theme>());
    center_window_before_show(d, Some(app.window()), (1040.0, 720.0), WindowFrame::Resizable);
    let _ = d.show();
}

/// 独立小窗的 ActionBridge 是「本窗自己的一份 global」：页面的「刷新 / 安装 / 推送 / 读取分区表…
/// 都靠 ActionBridge.run 同步拿 status/output，这里给本窗的 global 注册 on_run：走同一套
/// subscription_block 闸门 + dispatch_action，同步写回本窗 global，并同步记到主窗操作日志。
macro_rules! wire_aux_dialog_run_and_close {
    ($dialog:expr, $app:expr) => {{
        let weak_dlg_run = $dialog.as_weak();
        let weak_app_run = $app.as_weak();
        $dialog.global::<ActionBridge>().on_run(move |command, source| {
            let cmd = command.trim().to_string();
            if cmd.is_empty() {
                return;
            }
            if let Some(reason) = subscription_block(&cmd) {
                if let Some(d) = weak_dlg_run.upgrade() {
                    let g = d.global::<ActionBridge>();
                    g.set_status(reason.clone().into());
                    g.set_output("".into());
                }
                if let Some(a) = weak_app_run.upgrade() {
                    show_notice_dialog(&a, &reason);
                }
                return;
            }
            let (status, output) = dispatch_action(&cmd);
            if let Some(d) = weak_dlg_run.upgrade() {
                let g = d.global::<ActionBridge>();
                g.set_status(status.clone().into());
                g.set_output(output.clone().into());
                g.set_progress(1.0);
            }
            if let Some(store) = LOG_STORE.get() {
                let level = if command_status_failed(&status) { 3 } else { 1 };
                push_log(&weak_app_run, store, &format!("[{source}] {cmd}：{status}"), level);
            }
        });
        let weak_dlg_close = $dialog.as_weak();
        $dialog.on_close_dialog(move || {
            if let Some(d) = weak_dlg_close.upgrade() {
                let _ = d.hide();
            }
        });
    }};
}

/// 三个固件小窗（ROM 工具箱 / Payload 提取 / Super 合并）底栏的互相跳转：
/// 先把三个小窗都收起（点的是其中一个小窗的底栏链接），再打开目标小窗；
/// 其它页面名（如 "Logs"）照旧交回主窗切页（set_current_page + invoke_navigate）。
/// （2027-01-01 起安卓工具箱卡片页已整页删除，不再有 "AndroidTools" 目标。）
fn handle_rom_window_navigate(
    page: slint::SharedString,
    weak_app: slint::Weak<AppWindow>,
    weak_rt: slint::Weak<RomToolsDialog>,
    weak_payload: slint::Weak<PayloadDialog>,
    weak_sm: slint::Weak<SuperMergeDialog>,
) {
    let Some(a) = weak_app.upgrade() else { return };
    let rt = weak_rt.upgrade();
    let payload = weak_payload.upgrade();
    let sm = weak_sm.upgrade();
    if let Some(d) = &rt {
        let _ = d.hide();
    }
    if let Some(d) = &payload {
        let _ = d.hide();
    }
    if let Some(d) = &sm {
        let _ = d.hide();
    }
    let opened = match (page.as_str(), &rt, &payload, &sm) {
        ("RomTools", Some(r), _, _) => {
            show_rom_tools_dialog_window(&a, r);
            true
        }
        ("Payload", _, Some(p), _) => {
            show_payload_dialog_window(&a, p);
            true
        }
        ("SuperMerge", _, _, Some(s)) => {
            show_super_merge_dialog_window(&a, s);
            true
        }
        _ => false,
    };
    if !opened {
        a.set_current_page(page.clone());
        a.invoke_navigate(page);
    }
}

/// 退出/重新登录时清空登录窗状态，避免旧卡密/密码残留。
fn reset_login_form(l: &LoginWindow) {
    l.set_username("".into());
    l.set_password("".into());
    l.set_key("".into());
    l.set_key_auth(false);
    l.set_remember_key(false);
    l.set_remember(false);
    l.set_busy(false);
    l.set_message("".into());
    l.set_message_error(false);
}

/// 退出/重新登录时清空工作台展示的账号信息。
fn reset_backend_display(w: &AppWindow) {
    let b = w.global::<BackendBridge>();
    b.set_username_text("未登录".into());
    b.set_signature_text("".into());
    b.set_vip_text("".into());
    b.set_expiry_text("".into());
    b.set_subscription_text("未登录".into());
    // 提示弹窗也回到空状态，不能残留上一个账号的拦截文案。
    b.set_notice_open(false);
    b.set_notice_text("".into());
}

/// `/api/v2/profile` 返回的账号展示信息：签名、用户名、会员等级、到期时间。
/// `/api/v2/profile` 的关键字段。
///
/// 🔴 2026-12-14 用户反馈「角色应该是开发者/管理员/普通用户」——
///    旧实现把第 3 个返回值当"角色"，但它取的是 `vipLevelLabel`（会员等级：
///    普通用户 / 高级会员 / 特权会员），于是界面上的「角色」显示成「高级会员」。
///    服务端其实同时下发了 `role`（developer / admin / user），必须分开取。
struct ProfileFields {
    signature: String,
    username: String,
    /// 账号角色：developer / admin / user（原始英文，展示时再翻译）。
    role: String,
    /// 会员等级标签（普通用户 / 高级会员 / 特权会员）。
    vip_label: String,
    /// 到期时间。
    expiry: String,
}

fn profile_fields(res: &ApiResult) -> Option<ProfileFields> {
    if !res.ok {
        return None;
    }
    let doc = res.body_json()?;
    if !doc.get("success").and_then(Value::as_bool).unwrap_or(false) {
        return None;
    }
    let d = doc.get("data")?;
    let signature = str_of(d, "signature");
    let username = str_of(d, "username");
    // 角色：服务端 normalize_role 只产出 developer / admin / user。
    let role = str_of(d, "role");
    // 会员等级：与角色是两回事，别混用。
    let vip_label = first_nonempty(str_of(d, "vipLevelLabel"), str_of(d, "vipLevel"));
    let raw_expiry = first_nonempty(str_of(d, "vipExpireAt"), str_of(d, "vip_expire_at"));
    let expiry = if raw_expiry.is_empty() {
        "未开通".to_string()
    } else if raw_expiry.starts_with("2099") {
        "永久".to_string()
    } else {
        raw_expiry.chars().take(10).collect()
    };
    Some(ProfileFields { signature, username, role, vip_label, expiry })
}

fn main() -> Result<(), slint::PlatformError> {
    // ── 单文件 busybox 模式 ────────────────────────────────────────────
    // 带参数启动 → 直接跑 CLI（NDJSON 到 stdout），不开界面；
    // 无参数双击 → 正常开界面。
    //
    // 这样发布只需要一个 exe：界面里的 EDL 动作会以
    // `当前exe edl …` 的形式调自己（见 edl_bridge::cli_exe）。
    let argv: Vec<String> = std::env::args().skip(1).collect();
    if !argv.is_empty() {
        // GUI 子系统的 exe 被 `cmd`/批处理拉起时**没有** stdout 句柄：
        // 只 AttachConsole 是不够的 —— 进程启动时它那三个标准句柄就是无效的，
        // 附着控制台后也不会自动变好，写 NDJSON 就全进虚空（表现为「命令跑了
        // 但什么都没输出」）。必须显式把 stdout/stderr 重开到 CONOUT$。
        #[cfg(windows)]
        unsafe {
            unsafe extern "system" {
                fn AttachConsole(dw_process_id: u32) -> i32;
                fn GetConsoleWindow() -> isize;
                fn GetStdHandle(n_std_handle: u32) -> isize;
                fn SetStdHandle(n_std_handle: u32, h: isize) -> i32;
                fn CreateFileW(
                    name: *const u16,
                    access: u32,
                    share: u32,
                    sec: *const core::ffi::c_void,
                    disposition: u32,
                    flags: u32,
                    template: isize,
                ) -> isize;
            }
            const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
            const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
            const STD_ERROR_HANDLE: u32 = 0xFFFF_FFF4;
            const GENERIC_WRITE: u32 = 0x4000_0000;
            const FILE_SHARE_READ: u32 = 1;
            const FILE_SHARE_WRITE: u32 = 2;
            const OPEN_EXISTING: u32 = 3;
            const INVALID_HANDLE: isize = -1;

            if GetConsoleWindow() == 0 {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
            let mut out_valid = GetStdHandle(STD_OUTPUT_HANDLE);
            let mut err_valid = GetStdHandle(STD_ERROR_HANDLE);
            if out_valid == 0 || out_valid == INVALID_HANDLE || err_valid == 0 || err_valid == INVALID_HANDLE {
                // "CONOUT$" 的 UTF-16 字面量
                let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
                let handle = CreateFileW(
                    name.as_ptr(),
                    GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    core::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    0,
                );
                if handle != INVALID_HANDLE && handle != 0 {
                    SetStdHandle(STD_OUTPUT_HANDLE, handle);
                    SetStdHandle(STD_ERROR_HANDLE, handle);
                    out_valid = handle;
                    err_valid = handle;
                }
            }
            let _ = (out_valid, err_valid);
        }
        std::process::exit(kun_cli::run_args(&argv));
    }

    // ── 1.0.26 起渲染后端改为 Vulkan（FemtoVG on wgpu），不再使用 OpenGL ──
    // 显式指定 winit + femtovg-wgpu + Vulkan，避免驱动缺失时静默回退到 OpenGL。
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("femtovg-wgpu".into())
        .require_vulkan()
        .select()?;

    // ── 重新启动从干净状态开始 ──────────────────────────────────────
    // 清掉上一轮留下的日志（session-*.log / 诊断日志 / 临时日志）与旧版运行残留；
    // 正常退出时 cleanup_runtime_on_exit 已经清过，这里兜底强杀/崩溃/旧版本遗留。
    // 🔴 必须在任何 push_log / 会话日志写入之前。
    prepare_clean_start();

    // ── 登录握手预热（2026-12-19 提速）───────────────────────────────
    // 登录 = 握手（DNS + TCP + TLS + POST /client/handshake）→ POST /api/v2/login 两个往返，
    // 其中冷握手实测 1.4–4.5 s（波动最大的一环）。在窗口初始化 + 用户输入账密的这段时间里
    // 先把握手做完、放进全局会话缓存；用户点「登录」时 `ensure_session` 直接命中缓存，
    // 只剩一次 POST /login（同一 keep-alive 连接，0.4–1.1 s）。
    // 必须早于随包工具展开/窗口创建之后的其他网络动作；用线程做，不拖慢首屏显示。
    // ── 智能线路探测（直连源站 vs Cloudflare）：后台并发测速，登录/下载走更快的线路 ──
    kun_app::route::start_probe();
    {
        let base = kun_app::config::client_config::server_url();
        std::thread::spawn(move || ApiClient::prewarm_session(&base));
    }

    // ── 单文件模式：展开随包工具 ────────────────────────────────────
    // exe 尾部内嵌了 platform-tools / scrcpy 的 ZIP（build-single-exe.sh 追加）。
    // 展开到 %LOCALAPPDATA%\KunClientState\cache\，已在（版本标记一致）则跳过。
    // 🔴 必须在任何窗口创建之前：登录窗一显示用户就可能点「工具体检」。
    //    失败不让程序起不来 —— 打日志继续，用户可用云端下载补齐。
    {
        let version = env!("CARGO_PKG_VERSION").to_string();
        match embedded_bundle::ensure_installed(&version) {
            Ok(true) => eprintln!("随包工具已展开"),
            Ok(false) => {}
            Err(e) => eprintln!("随包工具展开失败：{e}（可用云端下载补齐）"),
        }
    }

    let login = LoginWindow::new()?;
    {
        // 登录窗底部「当前版本」显示完整版本号（1.0.0-beta-20261219.5 · by 小坤ovo）
        let lb = login.global::<BackendBridge>();
        lb.set_version_text(format!("{} · by 小坤ovo", env!("CARGO_PKG_VERSION")).into());
    }
    let app = AppWindow::new()?;

    // 独立投屏弹窗：ADB / OTG 鼠标(UHID) / 纯 OTG(AOA) 三种模式。
    // 与工作台共用 ActionBridge 全局，所以按钮调用的仍是真实 scrcpy / adb 命令。
    let mirror_dialog = MirrorDialog::new()?;
    // 给 scrcpy 退出监听线程留弱引用：投屏窗口被关掉 → 小窗自动恢复「开始投屏」。
    let _ = MIRROR_DIALOG_WEAK.set(Mutex::new(Some(mirror_dialog.as_weak())));
    {
        let bridge = app.global::<ActionBridge>();
        let weak_dialog = mirror_dialog.as_weak();
        let weak_mirror_gate = app.as_weak();
        bridge.on_show_mirror(move || {
            // 投屏吃 ADB 设备，同样属于设备功能。
            if let Some(reason) = subscription_block("scrcpy") {
                if let Some(w) = weak_mirror_gate.upgrade() {
                    show_notice_dialog(&w, &reason);
                }
                return;
            }
            if let Some(d) = weak_dialog.upgrade() {
                // 打开就扫一次 ADB 设备：直接显示序列号 / 未授权提示，不用先手点「刷新」。
                refresh_mirror_dialog_devices(&d);
                // 1.0.24 起 scrcpy 不再内嵌在 exe 里：首次打开投屏小窗自动后台下载安装。
                if tools::ToolsPaths::detect().scrcpy.is_none() {
                    if !ensure_scrcpy_async(d.as_weak(), weak_mirror_gate.clone()) {
                        d.set_status_text("正在下载投屏组件…".into());
                        d.set_detail_text("首次使用投屏会自动下载 scrcpy（约 5 MB），完成后点「开始投屏」即可".into());
                    }
                }
                // 投屏小窗也是独立顶层窗口：居中到主窗所在显示器（以前从没设过位置，弹到哪里看系统默认）
                center_window_before_show(&d, weak_mirror_gate.upgrade().as_ref().map(|w| w.window()), (320.0, 224.0), WindowFrame::Resizable);
                let _ = d.show();
            }
        });
        let weak_dialog_close = mirror_dialog.as_weak();
        mirror_dialog.on_close_dialog(move || {
            if let Some(d) = weak_dialog_close.upgrade() {
                let _ = d.hide();
            }
        });
        let weak_devices = mirror_dialog.as_weak();
        mirror_dialog.on_refresh_devices(move || {
            if let Some(d) = weak_devices.upgrade() {
                refresh_mirror_dialog_devices(&d);
            }
        });
        // 🔴 2026-12-20「点开始投屏连不上」根因：Slint 的 global 是「每个组件实例一份」
        // （见 main.slint 设置覆盖层旁的注释）——MirrorDialog 的 ActionBridge 不是主窗注册
        // on_run 的那一份。只给 app 的 ActionBridge 挂 on_run 时，弹窗里「开始投屏 / 停止投屏 /
        // 截图 / 云端下载」调 ActionBridge.run 没有任何处理器：点了没反应，什么进程都不会起。
        // 这里给弹窗自己的 ActionBridge 注册处理器：同步派发并把 status / output 写回它的 global
        // （MirrorDialog.slint 的 run() 紧接着读 ActionBridge.status / output 填进小窗底部状态区）。
        let weak_dlg_run = mirror_dialog.as_weak();
        let weak_dlg_log = app.as_weak();
        mirror_dialog.global::<ActionBridge>().on_run(move |command, source| {
            let cmd = command.trim().to_string();
            if cmd.is_empty() { return; }
            // 1.0.24 起 scrcpy 按需下载：缓存里没有时不直接报「找不到 scrcpy.exe」，
            // 而是自动开始后台下载（约 5 MB），下载完成后提示再点一次「开始投屏」。
            if cmd == "scrcpy" || cmd.starts_with("scrcpy ") {
                let paths = tools::ToolsPaths::detect();
                if paths.scrcpy.is_none() {
                    if !ensure_scrcpy_async(weak_dlg_run.clone(), weak_dlg_log.clone()) {
                        if let Some(d) = weak_dlg_run.upgrade() {
                            d.set_status_text("正在下载投屏组件…".into());
                            d.set_detail_text("首次使用投屏会自动下载 scrcpy（约 5 MB），完成后点「开始投屏」即可".into());
                        }
                    }
                    let status = "正在下载投屏组件";
                    let detail = "首次使用投屏会自动下载 scrcpy（约 5 MB），完成后点「开始投屏」即可";
                    if let Some(d) = weak_dlg_run.upgrade() {
                        let g = d.global::<ActionBridge>();
                        g.set_status(status.into());
                        g.set_output(detail.into());
                        g.set_progress(1.0);
                    }
                    if let Some(store) = LOG_STORE.get() {
                        push_log(&weak_dlg_log, store, &format!("[{source}] 开始投屏：投屏组件未安装，已自动开始下载"), 2);
                    }
                    return;
                }
            }
            let (status, output) = dispatch_action(&cmd);
            if let Some(d) = weak_dlg_run.upgrade() {
                let g = d.global::<ActionBridge>();
                g.set_status(status.clone().into());
                g.set_output(output.clone().into());
                g.set_progress(1.0);
            }
            if let Some(store) = LOG_STORE.get() {
                let level = if status.contains("失败") || status.contains("错误") || status.contains("退出") { 3 } else { 1 };
                push_log(&weak_dlg_log, store, &format!("[{}] {}：{}", source, cmd, status), level);
            }
        });
    }

    // ── 独立一键 ROOT 小窗（2026-12-31 用户要求：和投屏一样做成独立顶层窗口，不再嵌在工作台当覆盖层）──
    // 和 MirrorDialog 同款接线：Slint 的 global 每个窗口实例一份，RootDialog 的 ActionBridge
    // 不是主窗注册 on_run 的那一份 —— 打开小窗的入口 show-root 在主窗 bridge 上，
    // 小窗自己的「选择镜像 / 一键 ROOT」回调则必须挂在小窗自己的 ActionBridge 上，
    // 状态 / 结果 / 进度也全部回写小窗自己的 global（否则点了没反应）。
    let root_dialog = RootDialog::new()?;
    // 修补后镜像的默认存放位置（KunClientState/root-patch）；小窗里点「选择位置…」可更换。
    root_dialog.global::<ActionBridge>().set_root_output_dir(
        kun_app::config::paths::root()
            .join("root-patch")
            .to_string_lossy()
            .to_string()
            .into(),
    );
    {
        // 主窗菜单「一键 ROOT」→ ActionBridge.show-root() → 打开独立小窗（订阅闸门与投屏一致，弹主窗提示）。
        let weak_app_show = app.as_weak();
        let weak_root_show = root_dialog.as_weak();
        app.global::<ActionBridge>().on_show_root(move || {
            if let Some(reason) = subscription_block("m:one-click-root") {
                if let Some(w) = weak_app_show.upgrade() {
                    show_notice_dialog(&w, &reason);
                }
                return;
            }
            if let (Some(a), Some(d)) = (weak_app_show.upgrade(), weak_root_show.upgrade()) {
                show_root_dialog_window(&a, &d);
            }
        });

        // 小窗「关闭」按钮 → 隐藏窗口（后台任务若在跑继续跑，重新打开还能看到进度）。
        let weak_root_close = root_dialog.as_weak();
        root_dialog.on_close_dialog(move || {
            if let Some(d) = weak_root_close.upgrade() {
                let _ = d.hide();
            }
        });

        // 小窗「选择镜像…」：打开文件选择器，选完把路径 / 摘要写回小窗自己的 global。
        let weak_root_pick = root_dialog.as_weak();
        root_dialog.global::<ActionBridge>().on_pick_root_image(move || {
            let Some(path) = choose_system_path(
                "file",
                "选择原厂 boot / init_boot 镜像（或含 payload.bin 的 OTA 包）",
                "镜像 / OTA 包 (*.img;*.zip;*.bin)|*.img;*.zip;*.bin|所有文件 (*.*)|*.*",
                false,
            )
            .and_then(|v| v.into_iter().next())
            else {
                if let Some(sink) = ui_sink() {
                    sink.log("已取消选择一键 ROOT 镜像", 2);
                }
                return;
            };
            let info = root_engine::describe_image_choice(std::path::Path::new(&path));
            if let Some(d) = weak_root_pick.upgrade() {
                let g = d.global::<ActionBridge>();
                g.set_root_image(path.clone().into());
                g.set_root_image_info(info.clone().into());
            }
            if let Some(sink) = ui_sink() {
                sink.log(&format!("一键 ROOT：已选择镜像 {info}"), 1);
            }
        });

        // 小窗「选择位置…」：选修补后 boot / init_boot 镜像的存放目录，写回小窗自己的 global。
        let weak_root_out = root_dialog.as_weak();
        root_dialog.global::<ActionBridge>().on_pick_root_output_dir(move || {
            let Some(path) = choose_system_path("dir", "选择修补后 boot / init_boot 镜像的存放位置", "", false)
                .and_then(|v| v.into_iter().next())
            else {
                if let Some(sink) = ui_sink() {
                    sink.log("已取消选择修补后镜像的存放位置", 2);
                }
                return;
            };
            if let Some(d) = weak_root_out.upgrade() {
                d.global::<ActionBridge>().set_root_output_dir(path.clone().into());
            }
            if let Some(sink) = ui_sink() {
                sink.log(&format!("一键 ROOT：修补后镜像将保存到 {path}"), 1);
            }
        });

        // 小窗「随机」按钮：生成一个 10 位字母+数字的超级密钥填进「密钥」输入框。
        let weak_root_key = root_dialog.as_weak();
        root_dialog.global::<ActionBridge>().on_generate_root_superkey(move || {
            let key = root_engine::generate_superkey();
            if let Some(d) = weak_root_key.upgrade() {
                d.global::<ActionBridge>().set_root_superkey(key.into());
            }
        });

        // 小窗「一键 ROOT」主按钮 + 「安装面具」按钮：
        //   · m:one-click-root       读小窗自己的面具 / 镜像 / 存放位置 / 刷入方式（fb / fbd），
        //                            后台执行（脱机修补 + 刷入 + 开机 + 装面具要几分钟）；
        //   · m:root-install-manager 只按当前选中的面具自动下载并安装对应 APK（不刷机、不需要镜像）。
        // 阶段状态实时回写小窗自己的 global。
        let weak_root_run = root_dialog.as_weak();
        let weak_app_run = app.as_weak();
        root_dialog.global::<ActionBridge>().on_run(move |command, source| {
            let cmd = command.trim().to_string();
            let one_click = cmd == "m:one-click-root";
            let install_only = cmd == "m:root-install-manager";
            if !one_click && !install_only {
                return;
            }
            let Some(dialog) = weak_root_run.upgrade() else { return };
            if let Some(reason) = subscription_block(&cmd) {
                if let Some(w) = weak_app_run.upgrade() {
                    show_notice_dialog(&w, &reason);
                }
                dialog.global::<ActionBridge>().set_status(reason.into());
                return;
            }
            let req = {
                let g = dialog.global::<ActionBridge>();
                oneclick_root::RootRequest {
                    manager: g.get_root_manager().to_string(),
                    image_path: g.get_root_image().to_string(),
                    flash_mode: g.get_root_flash_mode().to_string(),
                    output_dir: g.get_root_output_dir().to_string(),
                    superkey: g.get_root_superkey().to_string(),
                }
            };
            let task_id = TASK_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let w_root = weak_root_run.clone();
            let w_log = weak_app_run.clone();
            let w_store = LOG_STORE.get().cloned();
            let src = source.to_string();
            let what = if one_click { "一键 ROOT" } else { "安装面具" };
            let prefix = format!("{what}：");
            if let Some(store) = &w_store {
                let detail = if one_click {
                    format!(
                        "{}，刷入方式 {}，镜像：{}，存放：{}，密钥：{}",
                        req.manager,
                        req.flash_mode,
                        if req.image_path.is_empty() { "未选择" } else { req.image_path.as_str() },
                        if req.output_dir.is_empty() { "默认" } else { req.output_dir.as_str() },
                        if req.superkey.trim().is_empty() { "自动生成" } else { "自定义" }
                    )
                } else {
                    format!("{}（只下载并安装对应面具 APK，不刷机）", req.manager)
                };
                push_log(&w_log, store, &format!("[{src}] {what}：开始（{detail}）…"), 2);
            }
            {
                let g = dialog.global::<ActionBridge>();
                g.set_root_busy(true);
                g.set_status(format!("{prefix}正在准备…").into());
                g.set_output("".into());
                g.set_progress(0.0);
            }
            std::thread::spawn(move || {
                let w_prog = w_log.clone();
                let store_prog = w_store.clone();
                let log_what = what.to_string();
                let mut log = move |text: &str, level: i32| {
                    if let Some(store) = &store_prog {
                        push_log(&w_prog, store, &format!("[{log_what}] {text}"), level);
                    }
                };
                let w_stat = w_root.clone();
                let stat_prefix = prefix.clone();
                let mut status_cb = move |text: &str| {
                    let text = text.to_string();
                    let w_stat_inner = w_stat.clone();
                    let stat_prefix = stat_prefix.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                            if let Some(a) = w_stat_inner.upgrade() {
                                a.global::<ActionBridge>().set_status(format!("{stat_prefix}{text}").into());
                            }
                        }
                    });
                };
                let report = if one_click {
                    oneclick_root::run(&req, &mut log, &mut status_cb)
                } else {
                    oneclick_root::install_manager(&req, &mut log, &mut status_cb)
                };
                record_non_edl_operation(what, report.ok, &report.status, "");
                if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                    if let Some(store) = &w_store {
                        push_log(&w_log, store, &format!("[{src}] {}", report.status), report.level);
                    }
                }
                let status = report.status;
                let output = report.output;
                let _ = slint::invoke_from_event_loop(move || {
                    let same_task = TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id;
                    if let Some(a) = w_root.upgrade() {
                        let g = a.global::<ActionBridge>();
                        g.set_root_busy(false);
                        if same_task {
                            g.set_status(status.into());
                            g.set_output(output.into());
                            g.set_progress(1.0);
                        }
                    }
                });
            });
        });
    }

    // ── 独立 ROM 工具箱窗口（2027-01-01 用户要求：把 OFP 解包 / Meta Super 合成从主窗覆盖层做成独立顶层窗口）──
    // 与 RootDialog 同款：单独 new 一个 Window，主窗「ROM功能」菜单经
    // ActionBridge.show-rom-tools() 打开（2027-01-01 起安卓工具箱卡片页已删除）。
    // 🔴 独立窗口的 ActionBridge / Theme 都是另一份 global（见上方 MirrorDialog 注释）：
    //    on_run / on_close_dialog / on_navigate 必须挂在小窗自己的 global 上，状态也回写小窗自己的 global。
    let rom_tools_dialog = RomToolsDialog::new()?;
    {
        let weak_app_show = app.as_weak();
        let weak_rt_show = rom_tools_dialog.as_weak();
        app.global::<ActionBridge>().on_show_rom_tools(move || {
            if let (Some(a), Some(d)) = (weak_app_show.upgrade(), weak_rt_show.upgrade()) {
                show_rom_tools_dialog_window(&a, &d);
            }
        });
        // 小窗「关闭」按钮 → 隐藏窗口（后台生成若在跑继续跑，重新打开还能看到状态）。
        let weak_rt_close = rom_tools_dialog.as_weak();
        rom_tools_dialog.on_close_dialog(move || {
            if let Some(d) = weak_rt_close.upgrade() {
                let _ = d.hide();
            }
        });
        // 底栏「Payload 提取 / Super 合并」快捷链接的 on_navigate 在下方三个小窗
        // 都建好之后统一接线（见 handle_rom_window_navigate：两项各开独立小窗）。
        // 小窗自己的 ActionBridge.on_run：扫描 / 预检 / OFP 查看条目都是同步派发并写回小窗 global；
        // 生成 super.img（--yes）可能写数 GB，必须后台线程，完成后回写小窗自己的 global
        // （同主窗 bridge 的写法：先置「正在后台生成…」，线程结束再 invoke_from_event_loop 回写状态 / 输出 / 进度）。
        let weak_rt_run = rom_tools_dialog.as_weak();
        let weak_rt_log = app.as_weak();
        rom_tools_dialog.global::<ActionBridge>().on_run(move |command, source| {
            let cmd = command.trim().to_string();
            if cmd.is_empty() {
                return;
            }
            if cmd.starts_with("cli storage rom-build") && cmd.split_whitespace().any(|part| part == "--yes") {
                if let Some(d) = weak_rt_run.upgrade() {
                    let g = d.global::<ActionBridge>();
                    g.set_status("正在后台生成 super.img…".into());
                    g.set_output("".into());
                    g.set_progress(0.0);
                }
                let w_ui = weak_rt_run.clone();
                let w_log = weak_rt_log.clone();
                let src = source.to_string();
                let cmd_owned = cmd.clone();
                std::thread::spawn(move || {
                    let (status, output) = dispatch_action(&cmd_owned);
                    let level = if command_status_failed(&status) { 3 } else { 1 };
                    if let Some(store) = LOG_STORE.get() {
                        push_log(&w_log, store, &format!("[{src}] {cmd_owned}：{status}"), level);
                    }
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(d) = w_ui.upgrade() {
                            let g = d.global::<ActionBridge>();
                            g.set_status(status.into());
                            g.set_output(output.into());
                            g.set_progress(1.0);
                        }
                    });
                });
                return;
            }
            let (status, output) = dispatch_action(&cmd);
            if let Some(d) = weak_rt_run.upgrade() {
                let g = d.global::<ActionBridge>();
                g.set_status(status.clone().into());
                g.set_output(output.clone().into());
                g.set_progress(1.0);
            }
            if let Some(store) = LOG_STORE.get() {
                let level = if command_status_failed(&status) { 3 } else { 1 };
                push_log(&weak_rt_log, store, &format!("[{source}] {cmd}：{status}"), level);
            }
        });
    }

    // ── 独立「镜像与 ROM 工具」窗口（2027-01-01 用户要求：不做卡片，做成一键 ROOT 小窗那种独立顶层窗口）──
    // 六个工具全部落到真实 kunclient-cli 子命令（与检查器同一套实现）；执行都在后台线程，
    // 状态 / 结果回写小窗自己的 global（ActionBridge.it-busy / status / output）。
    let image_tools_dialog = ImageToolsDialog::new()?;
    {
        let weak_app_it_show = app.as_weak();
        let weak_it_show = image_tools_dialog.as_weak();
        app.global::<ActionBridge>().on_show_image_tools(move |key| {
            if let (Some(a), Some(d)) = (weak_app_it_show.upgrade(), weak_it_show.upgrade()) {
                show_image_tools_dialog_window(&a, &d, key.as_str());
            }
        });
        let weak_it_close = image_tools_dialog.as_weak();
        image_tools_dialog.on_close_dialog(move || {
            if let Some(d) = weak_it_close.upgrade() {
                let _ = d.hide();
            }
        });
        // 小窗「选择…」按钮：按 kind 打开系统文件对话框，选完把路径写回小窗自己的 global。
        let weak_it_pick = image_tools_dialog.as_weak();
        image_tools_dialog.global::<ActionBridge>().on_pick_image_tool_file(move |kind| {
            let (title, filter) = match kind.as_str() {
                "avb" => (
                    "选择带 AVB footer 的镜像（boot / vbmeta 等）或裸 vbmeta blob",
                    "镜像 / vbmeta (*.img;*.bin)|*.img;*.bin|所有文件 (*.*)|*.*",
                ),
                "sign-image" => (
                    "选择要追加 AVB hash footer 的镜像",
                    "镜像 (*.img;*.bin)|*.img;*.bin|所有文件 (*.*)|*.*",
                ),
                "sign-key" => (
                    "选择 RSA 私钥（PKCS#8 PEM）",
                    "PEM 私钥 (*.pem;*.key)|*.pem;*.key|所有文件 (*.*)|*.*",
                ),
                "ls-file" => (
                    "选择 EXT4 / EROFS 分区镜像",
                    "分区镜像 (*.img)|*.img|所有文件 (*.*)|*.*",
                ),
                "scatter" => (
                    "选择 MTK scatter 分散表",
                    "MTK scatter (*.txt)|*.txt|所有文件 (*.*)|*.*",
                ),
                _ => return,
            };
            let Some(path) = choose_system_path("file", title, filter, false)
                .and_then(|v| v.into_iter().next())
            else {
                return;
            };
            let Some(d) = weak_it_pick.upgrade() else { return };
            let g = d.global::<ActionBridge>();
            match kind.as_str() {
                "avb" => g.set_it_avb_file(path.into()),
                "sign-image" => g.set_it_sign_image(path.into()),
                "sign-key" => g.set_it_sign_key(path.into()),
                "ls-file" => g.set_it_ls_file(path.into()),
                "scatter" => g.set_it_scatter_file(path.into()),
                _ => {}
            }
        });
        // 小窗自己的 ActionBridge.on_run：六个工具都在后台线程执行（大镜像解析 / 小米 OTA 网络查询
        // 可能几秒到几十秒，不能卡住窗口），完成后回到 UI 线程写回小窗自己的 status / output / it-busy。
        let weak_it_run = image_tools_dialog.as_weak();
        let weak_it_log = app.as_weak();
        image_tools_dialog.global::<ActionBridge>().on_run(move |command, source| {
            let cmd = command.trim().to_string();
            if cmd.is_empty() {
                return;
            }
            if let Some(d) = weak_it_run.upgrade() {
                let g = d.global::<ActionBridge>();
                g.set_it_busy(true);
                g.set_status("正在执行…".into());
                g.set_output("".into());
                g.set_progress(0.0);
            }
            let w_ui = weak_it_run.clone();
            let w_log = weak_it_log.clone();
            let src = source.to_string();
            std::thread::spawn(move || {
                let (status, output) = dispatch_action(&cmd);
                let level = if command_status_failed(&status) { 3 } else { 1 };
                if let Some(store) = LOG_STORE.get() {
                    push_log(&w_log, store, &format!("[{src}] {cmd}：{status}"), level);
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(d) = w_ui.upgrade() {
                        let g = d.global::<ActionBridge>();
                        g.set_it_busy(false);
                        g.set_status(status.into());
                        g.set_output(output.into());
                        g.set_progress(1.0);
                    }
                });
            });
        });
    }

    // ── 独立「Payload 提取」窗口（2027-01-01 用户要求：payload 提取也做成一键 ROOT 同款独立顶层窗口，
    //    且要真正可用 —— 以前工作台「ROM功能 → Payload 提取」被 page-key 折进 ROM 工具箱，但工具箱里
    //    没有它；旧 PayloadPage 的 6 个分区勾选框还是写死的假数据）──
    // 现在整条链路都是真的：
    //   · 「选择…」payload.bin / 输出目录 → 系统原生对话框（choose_system_path）；
    //   · 「解析清单」→ 后台线程跑 `cli storage payload --file …`，把 `payload` 事件的 `list` 明细填进
    //     Rust 侧 PAYLOAD_SELECTION，再投影成小窗可勾选的 payload-parts 模型（默认全选）；
    //   · 勾选 / 全选 / 全不选 → 只改 PAYLOAD_SELECTION 并重新投影（不跑 CLI）；
    //   · 「提取选中分区」→ `cli storage payload-extract … --partitions "a,b" --yes`；
    //     「全部提取」→ 不带 --partitions（CLI 口径：空 = 全部）；都在后台线程，结果回写小窗自己的 global。
    let payload_dialog = PayloadDialog::new()?;
    {
        let weak_app_show_payload = app.as_weak();
        let weak_payload_show = payload_dialog.as_weak();
        app.global::<ActionBridge>().on_show_payload(move || {
            if let (Some(a), Some(d)) = (weak_app_show_payload.upgrade(), weak_payload_show.upgrade()) {
                show_payload_dialog_window(&a, &d);
            }
        });
        let weak_payload_close = payload_dialog.as_weak();
        payload_dialog.on_close_dialog(move || {
            if let Some(d) = weak_payload_close.upgrade() {
                let _ = d.hide();
            }
        });
        // 「选择…」payload.bin：换成新文件时清掉旧清单（避免拿上一个包的勾选去提取）。
        let weak_payload_pick = payload_dialog.as_weak();
        payload_dialog.global::<ActionBridge>().on_pick_payload_file(move || {
            let Some(d) = weak_payload_pick.upgrade() else { return };
            if d.global::<ActionBridge>().get_payload_busy() {
                return;
            }
            let Some(path) = choose_system_path(
                "file",
                "选择 OTA payload.bin",
                "payload 固件 (*.bin)|*.bin|所有文件 (*.*)|*.*",
                false,
            )
            .and_then(|v| v.into_iter().next())
            else {
                return;
            };
            payload_selection().lock().unwrap_or_else(|e| e.into_inner()).clear();
            let g = d.global::<ActionBridge>();
            g.set_payload_file(path.into());
            g.set_payload_parsed(false);
            sync_payload_dialog_model(&g);
            g.set_status("已选择 payload.bin，点「解析清单」读取分区".into());
            g.set_output("".into());
        });
        // 「选择…」输出目录
        let weak_payload_out = payload_dialog.as_weak();
        payload_dialog.global::<ActionBridge>().on_pick_payload_output(move || {
            let Some(d) = weak_payload_out.upgrade() else { return };
            if d.global::<ActionBridge>().get_payload_busy() {
                return;
            }
            let Some(dir) = choose_system_path("dir", "选择提取输出目录", "", false)
                .and_then(|v| v.into_iter().next())
            else {
                return;
            };
            let g = d.global::<ActionBridge>();
            g.set_payload_out(dir.into());
            g.set_status("已选择输出目录".into());
            g.set_output("".into());
        });
        // 「打开」：在资源管理器里打开输出目录（sys open-dir；不覆盖解析摘要 / 提取清单）。
        let weak_payload_open = payload_dialog.as_weak();
        let weak_payload_open_log = app.as_weak();
        payload_dialog.global::<ActionBridge>().on_payload_open_output(move || {
            let Some(d) = weak_payload_open.upgrade() else { return };
            let out = d.global::<ActionBridge>().get_payload_out().to_string();
            if out.trim().is_empty() {
                return;
            }
            let cmd = format!("sys open-dir \"{out}\"");
            let (status, _output) = dispatch_action(&cmd);
            if let Some(store) = LOG_STORE.get() {
                let level = if command_status_failed(&status) { 3 } else { 1 };
                push_log(&weak_payload_open_log, store, &format!("[Payload] {cmd}：{status}"), level);
            }
        });
        // 「解析清单」：真实 `cli storage payload --file …`（后台线程；解析器只读 CrAU 头 + manifest，通常很快）
        let weak_payload_parse = payload_dialog.as_weak();
        let weak_payload_parse_log = app.as_weak();
        payload_dialog.global::<ActionBridge>().on_payload_parse(move || {
            let Some(d) = weak_payload_parse.upgrade() else { return };
            let file = d.global::<ActionBridge>().get_payload_file().to_string();
            if file.trim().is_empty() {
                let g = d.global::<ActionBridge>();
                g.set_status("请先选择 payload.bin".into());
                g.set_output("".into());
                return;
            }
            {
                let g = d.global::<ActionBridge>();
                if g.get_payload_busy() {
                    return;
                }
                g.set_payload_busy(true);
                g.set_status("正在解析清单…".into());
                g.set_output("".into());
                g.set_progress(0.0);
            }
            let cmd = format!("cli storage payload --file \"{file}\"");
            let w_ui = weak_payload_parse.clone();
            let w_log = weak_payload_parse_log.clone();
            std::thread::spawn(move || {
                let (status, raw) = dispatch_action(&cmd);
                let failed = command_status_failed(&status);
                // 普通 Rust 数据（String / Vec）可跨线程带回；Slint 的 PayloadPart 模型在 UI 线程里建。
                let manifest = if failed {
                    None
                } else {
                    storage_tools_ui::parse_payload_manifest(&raw)
                };
                let (final_status, output_text, install) = if failed {
                    let msg = storage_tools_ui::cli_error_message(&raw).unwrap_or_else(|| raw.clone());
                    ("失败".to_string(), msg, None)
                } else if let Some(m) = manifest {
                    let text = storage_tools_ui::payload_manifest_text(&m);
                    let st = format!("解析完成 · {} 个分区", m.parts.len());
                    (st, text, Some(m.parts))
                } else {
                    // CLI 成功但输出里没有 list 明细（旧版 CLI / 异常输出）：如实提示，不造空清单。
                    (
                        "失败".to_string(),
                        "CLI 没有返回分区清单明细（payload.list 缺失），请确认 kun-cli 已是新版。".to_string(),
                        None,
                    )
                };
                if let Some(store) = LOG_STORE.get() {
                    let level = if final_status.starts_with("失败") { 3 } else { 1 };
                    push_log(&w_log, store, &format!("[Payload] {cmd}：{final_status}"), level);
                }
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(d) = w_ui.upgrade() else { return };
                    {
                        let mut sel = payload_selection().lock().unwrap_or_else(|e| e.into_inner());
                        match &install {
                            Some(parts) => sel.install(parts),
                            None => sel.clear(),
                        }
                    }
                    let parsed = install.is_some();
                    let g = d.global::<ActionBridge>();
                    g.set_payload_busy(false);
                    g.set_payload_parsed(parsed);
                    sync_payload_dialog_model(&g);
                    g.set_status(final_status.into());
                    g.set_output(output_text.into());
                    g.set_progress(1.0);
                });
            });
        });
        // 勾选 / 全选 / 全不选：只改 Rust 侧勾选状态并重新投影模型（不跑 CLI）。
        let weak_payload_toggle = payload_dialog.as_weak();
        payload_dialog.global::<ActionBridge>().on_payload_toggle(move |index| {
            let Some(d) = weak_payload_toggle.upgrade() else { return };
            if d.global::<ActionBridge>().get_payload_busy() || index < 0 {
                return;
            }
            payload_selection()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .toggle(index as usize);
            sync_payload_dialog_model(&d.global::<ActionBridge>());
        });
        let weak_payload_all = payload_dialog.as_weak();
        payload_dialog.global::<ActionBridge>().on_payload_select_all(move |on| {
            let Some(d) = weak_payload_all.upgrade() else { return };
            if d.global::<ActionBridge>().get_payload_busy() {
                return;
            }
            payload_selection().lock().unwrap_or_else(|e| e.into_inner()).set_all(on);
            sync_payload_dialog_model(&d.global::<ActionBridge>());
        });
        // 「提取选中分区 / 全部提取」：真实 `cli storage payload-extract … --yes`（后台线程）。
        let weak_payload_extract = payload_dialog.as_weak();
        let weak_payload_extract_log = app.as_weak();
        payload_dialog.global::<ActionBridge>().on_payload_extract(move |all| {
            let Some(d) = weak_payload_extract.upgrade() else { return };
            let g = d.global::<ActionBridge>();
            if g.get_payload_busy() {
                return;
            }
            let file = g.get_payload_file().to_string();
            let out = g.get_payload_out().to_string();
            if file.trim().is_empty() {
                g.set_status("请先选择 payload.bin".into());
                g.set_output("".into());
                return;
            }
            if out.trim().is_empty() {
                g.set_status("请选择输出目录".into());
                g.set_output("".into());
                return;
            }
            if !g.get_payload_parsed() {
                g.set_status("请先点「解析清单」".into());
                g.set_output("".into());
                return;
            }
            let names: Vec<String> = if all {
                Vec::new()
            } else {
                payload_selection().lock().unwrap_or_else(|e| e.into_inner()).selected_names()
            };
            if !all && names.is_empty() {
                g.set_status("请先勾选要提取的分区".into());
                g.set_output("".into());
                return;
            }
            // names 为空（全部提取）= 不带 --partitions；具体拼法与单测在 storage_tools_ui。
            let cmd = storage_tools_ui::payload_extract_command(&file, &out, &names);
            g.set_payload_busy(true);
            g.set_status("正在提取…".into());
            g.set_output("".into());
            g.set_progress(0.0);
            let w_ui = weak_payload_extract.clone();
            let w_log = weak_payload_extract_log.clone();
            std::thread::spawn(move || {
                let (status, raw) = dispatch_action(&cmd);
                let failed = command_status_failed(&status);
                let (final_status, output_text) = if failed {
                    let msg = storage_tools_ui::cli_error_message(&raw).unwrap_or_else(|| raw.clone());
                    ("失败".to_string(), msg)
                } else if let Some((out_dir, files)) = storage_tools_ui::payload_extract_result(&raw) {
                    (
                        format!("完成 · 写出 {} 个镜像", files.len()),
                        storage_tools_ui::payload_extract_text(&out_dir, &files),
                    )
                } else {
                    ("完成".to_string(), raw.clone())
                };
                if let Some(store) = LOG_STORE.get() {
                    let level = if final_status.starts_with("失败") { 3 } else { 1 };
                    push_log(&w_log, store, &format!("[Payload] {cmd}：{final_status}"), level);
                }
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(d) = w_ui.upgrade() {
                        let g = d.global::<ActionBridge>();
                        g.set_payload_busy(false);
                        g.set_status(final_status.into());
                        g.set_output(output_text.into());
                        g.set_progress(1.0);
                    }
                });
            });
        });
    }

    // ── 独立「Super 合并」窗口（2027-01-01 用户要求：「合并 super 也无法使用」→ 工作台 ROM功能 菜单
    //    以前只打开 ROM 工具箱的 Meta Super 页签，里面没有它，等于点了没反应；现在独立顶层窗口）──
    //   · 「选择…」→ sys pick-dir（经本窗自己的 ActionBridge.run 同步派发，输出路径回填 sm-dir）；
    //   · 「预演计划」→ cli storage super-merge --dir … [--def …] [--out …] --dry-run；
    //   · 「生成 super.img」→ 同上 + --yes（后台线程写盘）；
    //   · 两者都在后台线程执行，结果由 storage_tools_ui::super_merge_report 整理成可读报告，
    //     回写本窗自己的 status / output / sm-busy。
    let super_merge_dialog = SuperMergeDialog::new()?;
    {
        let weak_app_show_sm = app.as_weak();
        let weak_sm_show = super_merge_dialog.as_weak();
        app.global::<ActionBridge>().on_show_super_merge(move || {
            if let (Some(a), Some(d)) = (weak_app_show_sm.upgrade(), weak_sm_show.upgrade()) {
                show_super_merge_dialog_window(&a, &d);
            }
        });
        let weak_sm_close = super_merge_dialog.as_weak();
        super_merge_dialog.on_close_dialog(move || {
            if let Some(d) = weak_sm_close.upgrade() {
                let _ = d.hide();
            }
        });
        let weak_sm_run = super_merge_dialog.as_weak();
        let weak_sm_log = app.as_weak();
        super_merge_dialog.global::<ActionBridge>().on_run(move |command, source| {
            let cmd = command.trim().to_string();
            if cmd.is_empty() {
                return;
            }
            if cmd.starts_with("cli storage super-merge") {
                // 「预演计划」在 .slint 里固定以「 --dry-run」结尾；用 ends_with 而不是 split_whitespace，
                // 免得目录名里恰好带 "--dry-run" 字样时误判。
                let dry_run = cmd.ends_with(" --dry-run");
                if let Some(d) = weak_sm_run.upgrade() {
                    let g = d.global::<ActionBridge>();
                    if g.get_sm_busy() {
                        return;
                    }
                    g.set_sm_busy(true);
                    g.set_status(if dry_run {
                        "正在预演计划…".into()
                    } else {
                        "正在后台生成 super.img…".into()
                    });
                    g.set_output("".into());
                    g.set_progress(0.0);
                }
                let w_ui = weak_sm_run.clone();
                let w_log = weak_sm_log.clone();
                let src = source.to_string();
                std::thread::spawn(move || {
                    let (status, raw) = dispatch_action(&cmd);
                    let failed = command_status_failed(&status);
                    let (final_status, output_text) = if failed {
                        let msg = storage_tools_ui::cli_error_message(&raw).unwrap_or_else(|| raw.clone());
                        ("失败".to_string(), msg)
                    } else if let Some(report) = storage_tools_ui::super_merge_report(&raw) {
                        let st = if dry_run {
                            "预演完成（未写盘）".to_string()
                        } else {
                            "完成 · 已写出 super.img".to_string()
                        };
                        (st, report)
                    } else {
                        (status.clone(), raw.clone())
                    };
                    if let Some(store) = LOG_STORE.get() {
                        let level = if final_status.starts_with("失败") { 3 } else { 1 };
                        push_log(&w_log, store, &format!("[{src}] {cmd}：{final_status}"), level);
                    }
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(d) = w_ui.upgrade() {
                            let g = d.global::<ActionBridge>();
                            g.set_sm_busy(false);
                            g.set_status(final_status.into());
                            g.set_output(output_text.into());
                            g.set_progress(1.0);
                        }
                    });
                });
                return;
            }
            // 辅助命令（sys pick-dir 等）：同步派发并回写本窗自己的 global（与 RomToolsDialog 同款）。
            let (status, output) = dispatch_action(&cmd);
            if let Some(d) = weak_sm_run.upgrade() {
                let g = d.global::<ActionBridge>();
                g.set_status(status.clone().into());
                g.set_output(output.clone().into());
                g.set_progress(1.0);
            }
            if let Some(store) = LOG_STORE.get() {
                let level = if command_status_failed(&status) { 3 } else { 1 };
                push_log(&weak_sm_log, store, &format!("[{source}] {cmd}：{status}"), level);
            }
        });
    }

    // ── 三个固件小窗（ROM 工具箱 / Payload 提取 / Super 合并）底栏的互相跳转 ────────────────
    // 以前 rom_tools_dialog.on_navigate 只把主窗切到目标页面；旧 PayloadPage 删掉后，
    // 底栏「Payload 提取」「Super 合并」改为打开各自独立小窗（2027-01-01 起安卓工具箱页也已删除）。
    {
        // ROM 工具箱
        let w_app1 = app.as_weak();
        let w_rt1 = rom_tools_dialog.as_weak();
        let w_pay1 = payload_dialog.as_weak();
        let w_sm1 = super_merge_dialog.as_weak();
        rom_tools_dialog.on_navigate(move |page| {
            handle_rom_window_navigate(page, w_app1.clone(), w_rt1.clone(), w_pay1.clone(), w_sm1.clone());
        });
        // Payload 提取
        let w_app2 = app.as_weak();
        let w_rt2 = rom_tools_dialog.as_weak();
        let w_pay2 = payload_dialog.as_weak();
        let w_sm2 = super_merge_dialog.as_weak();
        payload_dialog.on_navigate(move |page| {
            handle_rom_window_navigate(page, w_app2.clone(), w_rt2.clone(), w_pay2.clone(), w_sm2.clone());
        });
        // Super 合并
        let w_app3 = app.as_weak();
        let w_rt3 = rom_tools_dialog.as_weak();
        let w_pay3 = payload_dialog.as_weak();
        let w_sm3 = super_merge_dialog.as_weak();
        super_merge_dialog.on_navigate(move |page| {
            handle_rom_window_navigate(page, w_app3.clone(), w_rt3.clone(), w_pay3.clone(), w_sm3.clone());
        });
    }

    // ── 辅助功能三个独立顶层小窗（2027-01-01 用户要求：APK 管理 / 文件传输 / GPT 分区
    //    不再占主窗整页，做成和一键 ROOT 一样的独立窗口；内容仍复用原页面，命令走真实 adb / cli）──
    let app_manager_dialog = AppManagerDialog::new()?;
    {
        wire_aux_dialog_run_and_close!(app_manager_dialog, app);
        let weak_app_show = app.as_weak();
        let weak_dlg_show = app_manager_dialog.as_weak();
        app.global::<ActionBridge>().on_show_app_manager(move || {
            if let (Some(a), Some(d)) = (weak_app_show.upgrade(), weak_dlg_show.upgrade()) {
                show_app_manager_dialog_window(&a, &d);
            }
        });
    }
    let file_transfer_dialog = FileTransferDialog::new()?;
    {
        wire_aux_dialog_run_and_close!(file_transfer_dialog, app);
        let weak_app_show = app.as_weak();
        let weak_dlg_show = file_transfer_dialog.as_weak();
        app.global::<ActionBridge>().on_show_file_transfer(move || {
            if let (Some(a), Some(d)) = (weak_app_show.upgrade(), weak_dlg_show.upgrade()) {
                show_file_transfer_dialog_window(&a, &d);
            }
        });
    }
    let gpt_partition_dialog = GptPartitionDialog::new()?;
    {
        wire_aux_dialog_run_and_close!(gpt_partition_dialog, app);
        let weak_app_show = app.as_weak();
        let weak_dlg_show = gpt_partition_dialog.as_weak();
        app.global::<ActionBridge>().on_show_gpt_partition(move || {
            if let (Some(a), Some(d)) = (weak_app_show.upgrade(), weak_dlg_show.upgrade()) {
                show_gpt_partition_dialog_window(&a, &d);
            }
        });
    }

    // 云端驱动（2027-01-01 用户要求：不再打开云端驱动页面）：主窗「云端驱动」菜单直接走
    // install_cloud_driver_direct —— 拉清单 → 必要时下载 → 以管理员身份拉起安装包。
    // DriverBridge 的刷新 / 下载 / 运行安装包回调保留给下载完成自动拉起复用。
    {
        let bridge_driver = app.global::<DriverBridge>();
        let weak_driver_refresh = app.as_weak();
        bridge_driver.on_refresh(move || {
            refresh_cloud_drivers(weak_driver_refresh.clone());
        });
        let weak_driver_download = app.as_weak();
        bridge_driver.on_download(move |url| {
            download_cloud_driver(weak_driver_download.clone(), url.to_string(), false);
        });
        let weak_driver_open = app.as_weak();
        bridge_driver.on_open_dir(move || {
            open_drivers_dir(weak_driver_open.clone());
        });
        let weak_driver_run = app.as_weak();
        bridge_driver.on_run_installer(move |name| {
            run_cloud_driver_installer(weak_driver_run.clone(), name.to_string());
        });
        bridge_driver
            .set_download_dir(drivers_cache_dir().to_string_lossy().to_string().into());
        let weak_driver_install = app.as_weak();
        app.global::<ActionBridge>().on_install_cloud_driver(move || {
            install_cloud_driver_direct(weak_driver_install.clone());
        });
    }

    // 登录窗默认空白：没有保存过凭据时，所有选项默认不勾选（记住登录凭证 / Key 认证 /
    // 记住密钥 全部 false）。只有用户之前主动勾选并成功登录留下的 DPAPI 加密凭据/密钥，
    // 才在启动时回填并把对应选项勾上 —— 否则「记住登录凭证」看起来就像失效了。
    let credentials_path = kun_app::config::paths::combine("credentials.dat");
    let key_path = kun_app::config::paths::combine("key.dat");
    if let Some((u, p)) = load_remembered_credentials(&credentials_path) {
        login.set_username(u.into());
        login.set_password(p.into());
        login.set_remember(true);
    }
    if let Some(k) = load_remembered_key(&key_path) {
        login.set_key(k.into());
        login.set_remember_key(true);
        login.set_key_auth(true);
    }

    // 登录窗居中显示：按主显示器工作区的物理像素口径居中（高 DPI / 各种分辨率 / 任务栏都对得上），
    // 显示后再按真实外框校准一次。
    center_window_before_show(&login, None, (372.0, 372.0), WindowFrame::Fixed);

    // 操作日志：全部由事件写入（启动事件在这里产生）
    let log_store: LogStore = Arc::new(Mutex::new(Vec::new()));
    LOG_STORE.set(log_store.clone()).ok();
    EDL_STATE.set(edl_job::EdlState::default()).ok();
    WORKBENCH_CTX.set(Mutex::new(WorkbenchCtx::default())).ok();
    PARTITIONS.set(Mutex::new(Vec::new())).ok();
    EXPANDED_LUNS.set(Mutex::new(Vec::new())).ok();
    SELECTED_XML.set(Mutex::new(Vec::new())).ok();
    CLOUD_LOADERS.set(Mutex::new(Vec::new())).ok();
    MTK_FILES.set(Mutex::new((String::new(), String::new(), String::new()))).ok();
    // MTK 分区地址/区域映射与逐行状态表：以前从未初始化，get() 恒为 None →
    // 读分区/擦分区/写分区拿不到地址，界面状态列也永远不更新。
    MTK_MAP.set(Mutex::new(HashMap::new())).ok();
    ROW_STATUS.set(Mutex::new(HashMap::new())).ok();
    // 恢复上次的主题 / 字体 / 配色（settings.json → Theme global）。
    //
    // 🔴 必须在窗口显示**之前**恢复，否则用户会先看到默认浅色再闪一下变成深色。
    {
        let s = kun_app::config::settings::AppSettings::load();
        let theme = app.global::<Theme>();
        theme.set_dark(s.theme == "dark");
        theme.set_font_choice(match s.ui_font.as_str() {
            "yahei" => "yahei",
            "simhei" => "simhei",
            "deng" => "deng",
            "mono" => "mono",
            _ => "modern",
        }.into());
        theme.set_accent_choice(match s.ui_accent.as_str() {
            "festive" => "festive",
            "pink" => "pink",
            "blue" => "blue",
            "sky" => "sky",
            "cyan" => "cyan",
            "green" => "green",
            "lime" => "lime",
            "teal" => "teal",
            "indigo" => "indigo",
            "graphite" => "graphite",
            "purple" => "purple",
            "orange" => "orange",
            "amber" => "amber",
            "rose" => "rose",
            // 2027 新岁特别版默认「新岁红」；标准外观仍回落蓝色
            _ => if s.titlebar_newyear { "festive" } else { "blue" },
        }.into());
        // 标题栏装饰：猫耳朵开关（标题栏底色已固定跟随深浅色/主题色，不再有 classic/follow 切换）
        theme.set_cat_ears(s.titlebar_cat_ears);
        // 2027 新岁：节日元素开关 + 首次启动的「新岁启封」问候（看过一次后不再自动弹）
        theme.set_newyear(s.titlebar_newyear);
        app.set_newyear_greeting_open(s.titlebar_newyear && !s.newyear_greeting_seen);
        // 使用条款：未同意当前条款版本（含首次安装 / 条款升级）→ 主窗显示后立即弹出同意弹窗
        app.set_legal_open(legal_needs_acceptance(s.legal_accepted_version));
        app.set_legal_version_text(format!("v{LEGAL_VERSION}").into());
        app.set_legal_updated_text(LEGAL_UPDATED.into());
        // 自定义 #RRGGBB：恢复成自定义色，并把十六进制显示串也带上
        if let Some((r, g, b)) = parse_hex_color(&s.ui_accent) {
            theme.set_accent_is_custom(true);
            theme.set_accent_custom(slint::Color::from_rgb_u8(r, g, b));
            theme.set_accent_custom_hex(s.ui_accent.as_str().into());
        } else {
            theme.set_accent_is_custom(false);
        }
        app.set_settings_baud(
            if s.engine_mtk_baud > 0 { s.engine_mtk_baud.to_string() } else { "921600".to_string() }.into()
        );
        app.set_settings_compat_mode(s.engine_compat_mode);
        app.set_settings_post_verify(s.edl_post_flash_verify != "off");
        app.set_settings_env_check(s.env_check_enabled);
    }
    // 「视窗」那格直接填宿主 Windows 版本：`host_os_version_text()` 走 ntdll 的
    // RtlGetVersion（纯内存调用，微秒级），不再依赖外部命令。
    // 之前这格一直停在「检测中…」，用户反馈「检查 windows 版本太慢了」。
    app.global::<DeviceBridge>().set_view_text(kun_app::host_os::host_os_version_text().into());
    // 当前会话 token（不依赖"记住登录"，刷新权益时用）
    let auth_token: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    AUTH_TOKEN.set(auth_token.clone()).ok();
    APP_WEAK.set(Mutex::new(app.as_weak())).ok();
    // 串口下拉默认空白；后台轮询识别到 COM 口后自动显示（如 COM3）。
    start_port_watcher(app.as_weak());
    // 2026-12-20 用户反馈「启动工具需要自动重置选择」：
    // 以前会把上次的「引导」路径从 paths.json 恢复回来（资料目录从空开始），
    // 用户希望每次启动都是全新状态 —— 带着上次的引导/云端选中项容易用旧包误刷。
    // 现在启动一律清空：删掉持久化的 paths.json，上下文全部归零，不做任何回填。
    // （会话内的「上次资料目录」仍写盘，供 VIP 弹窗等会话内功能用，只是启动不读。）
    let _ = std::fs::remove_file(workbench_paths_file());
    {
        if let Some(m) = WORKBENCH_CTX.get() {
            if let Ok(mut c) = m.lock() {
                c.dir.clear();
                c.programmer.clear();
            }
        }
        app.global::<BackendBridge>().set_programmer_path("".into());
        install_vip_state(&app.as_weak(), None);
    }
    let app_weak_for_log = app.as_weak();
    push_log(
        &app_weak_for_log,
        &log_store,
        &format!("Kun Client {} · by 小坤ovo", env!("CARGO_PKG_VERSION")),
        0,
    );

    // 云端引导库：先用本机缓存把「云端引导」下拉铺上（离线也能看到列表），
    // 再后台刷新最新索引；恢复的引导若来自云端缓存，回显到下拉选中项。
    {
        let cached = cloud_loaders::load_cache();
        let programmer_now = app.global::<BackendBridge>().get_programmer_path().to_string();
        let selected_entry =
            cloud_loaders::match_entry_by_main_path(&cached, Path::new(&programmer_now)).cloned();
        if let Some(slot) = CLOUD_LOADERS.get() {
            if let Ok(mut g) = slot.lock() {
                *g = cached.clone();
            }
        }
        apply_cloud_loader_model(&app, &cached);
        if let Some(e) = &selected_entry {
            let cb = app.global::<CloudBridge>();
            cb.set_loader_selected(e.name.clone().into());
            cb.set_loader_label(e.label().into());
        } else {
            enter_manual_loader_mode(&app);
        }
        wire_cloud_loader_bridge(&app, log_store.clone());
        refresh_cloud_loaders_async(app.as_weak(), log_store.clone());
    }

    // 全局桥接：真实 adb/fastboot 命令 + 事件日志
    {
        let weak = app.as_weak();
        let weak_log = app.as_weak();
        let store = log_store.clone();
        let bridge = app.global::<ActionBridge>();
        // 辅助功能里的「点了直接出 cmd 框」：真开一个独立控制台窗口。
        let weak_console = app.as_weak();
        let store_console = log_store.clone();
        bridge.on_open_console(move |program, cwd| {
            let program = program.to_string();
            let cwd = cwd.to_string();
            // 「ADB / Fastboot 直连」是设备功能：订阅无效时不放行（普通 cmd 不受限）。
            if program == "adb+fastboot" {
                if let Some(reason) = subscription_block("adb devices") {
                    push_log(&weak_console, &store_console, &format!("已拦截：{reason}"), 3);
                    if let Some(w) = weak_console.upgrade() {
                        show_notice_dialog(&w, &reason);
                    }
                    return;
                }
            }
            let (status, output) = open_console(&program, &cwd);
            let level = if status.contains("失败") { 3 } else { 1 };
            let line = if level == 3 {
                format!("{status}：{output}")
            } else {
                status.clone()
            };
            push_log(&weak_console, &store_console, &line, level);
            if let Some(w) = weak_console.upgrade() {
                w.global::<ActionBridge>().set_status(status.into());
            }
        });
        // 底部「停止」：请求取消当前长任务
        let weak_stop = app.as_weak();
        let store_stop = log_store.clone();
        bridge.on_stop(move || {
            let Some(state) = EDL_STATE.get() else {
                push_log(&weak_stop, &store_stop, "停止：没有可停止的任务", 2);
                return;
            };
            let Some(sink) = ui_sink() else { return };
            if !edl_job::request_cancel(state, &sink) {
                sink.log("停止：当前没有在跑的长任务", 2);
            }
        });
        let bridge_run = app.global::<ActionBridge>();
        bridge_run.on_run(move |command, source| {
            let cmd = command.trim().to_string();
            let task_id = TASK_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            // 订阅闸门：设备与刷机功能需要有效订阅。
            // 未登录 / 未订阅都在这里统一拦下，并弹出提示窗。
            if let Some(reason) = subscription_block(&cmd) {
                let w_ui = weak.clone();
                let w_log = weak_log.clone();
                let w_store = store.clone();
                push_log(&w_log, &w_store, &format!("已拦截：{reason}"), 3);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(a) = w_ui.upgrade() {
                        show_notice_dialog(&a, &reason);
                    }
                });
                return;
            }
            // 设备扫描（检测 ADB / Fastboot 设备）：后台线程跑，结果回写工作台。
            if let Some(scan) = device_scan::DeviceScan::menu_command(&cmd) {
                let w_ui = weak.clone();
                let store_scan = store.clone();
                let op = if cmd == "m:fastboot-devices" { "检测 Fastboot 设备" } else { "检测 ADB 设备" };
                std::thread::spawn(move || {
                    let report = scan.run();
                    let level = report.level;
                    let status = report.status.clone();
                    let output = report.output.clone();
                    record_non_edl_operation(op, !command_status_failed(&status), &status, "");
                    if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                        push_log(&w_ui, &store_scan, &status, level);
                    }
                    let _ = slint::invoke_from_event_loop(move || {
                        if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                            if let Some(a) = w_ui.upgrade() {
                                let g = a.global::<ActionBridge>();
                                g.set_status(status.into());
                                g.set_output(output.into());
                                g.set_progress(1.0);
                            }
                        }
                    });
                });
                return;
            }
            // 2027-01-01：ADB 读取字库牌子（诊断日志）：dmesg/logcat/su 可能较慢，放到后台线程跑，
            // 进度与最终牌子（level 4 醒目行）直接写进操作日志。
            if cmd == "m:adb-storage-brand" {
                let w_ui = weak.clone();
                let w_log = weak_log.clone();
                let w_store = store.clone();
                match ui_sink() {
                    Some(sink) => {
                        std::thread::spawn(move || {
                            let (status, output) = adb_storage_brand::run_probe_to_sink(&sink);
                            let ok = !command_status_failed(&status);
                            record_non_edl_operation("用 ADB 读取字库牌子", ok, &status, "");
                            let _ = slint::invoke_from_event_loop(move || {
                                if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                                    if let Some(a) = w_ui.upgrade() {
                                        let g = a.global::<ActionBridge>();
                                        g.set_status(status.into());
                                        g.set_output(output.into());
                                        g.set_progress(1.0);
                                    }
                                }
                            });
                        });
                    }
                    None => {
                        push_log(&w_log, &w_store, "ADB 读取字库牌子：界面尚未就绪，请稍后重试", 3);
                    }
                }
                return;
            }
            // 云端资源下载含大包下载 + 解压，必须后台执行，避免 UI 线程卡死。
            if cmd == "resource download" || cmd.starts_with("resource download ") {
                let w_ui = weak.clone();
                let w_log = weak_log.clone();
                let w_store = store.clone();
                let src = source.to_string();
                let kind = cmd.strip_prefix("resource download ").unwrap_or("").trim().to_string();
                push_log(&weak_log, &store, &format!("[{src}] 云端下载资源：{kind}"), 2);
                if let Some(w) = weak.upgrade() {
                    let g = w.global::<ActionBridge>();
                    g.set_status("云端下载中…".into());
                    g.set_output("".into());
                }
                std::thread::spawn(move || {
                    let (status, output) = cloud_download_resource(&kind);
                    let level = if status.contains("失败") || status.contains("错误") { 3 } else { 1 };
                    let op = if kind.is_empty() { "下载资源".to_string() } else { format!("下载资源：{kind}") };
                    record_non_edl_operation(&op, level != 3, &status, "");
                    if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                        push_log(&w_log, &w_store, &format!("[{src}] {status}"), level);
                    }
                    let _ = slint::invoke_from_event_loop(move || {
                        if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                            if let Some(a) = w_ui.upgrade() {
                                let g = a.global::<ActionBridge>();
                                g.set_status(status.into());
                                g.set_output(output.into());
                            }
                        }
                    });
                });
                return;
            }
            // 设置 › 检查更新：后台查一次版本，结果统一用更新弹窗展示
            //（和启动自动检测同一个弹窗：有新版本弹「发现新版本」，已是最新/失败弹「检查更新」）。
            if cmd == "update check" {
                if let Some(w) = weak.upgrade() {
                    let b = w.global::<BackendBridge>();
                    if b.get_update_checking() {
                        return;
                    }
                    b.set_update_checking(true);
                    w.set_settings_status("正在检查更新…".into());
                    w.global::<ActionBridge>().set_status("正在检查更新…".into());
                    w.global::<ActionBridge>().set_output("".into());
                }
                let w_ui = weak.clone();
                let w_store = store.clone();
                let src = source.to_string();
                push_log(&weak_log, &store, &format!("[{src}] update check：正在检查…"), 2);
                std::thread::spawn(move || {
                    check_update_manual(w_ui, w_store, src);
                });
                return;
            }
            // 云端更新（下载更新包 → 验签 → 安装）：统一走 start_cloud_update，后台线程 + 进度条
            //（更新弹窗 / 设置窗 / 主窗底部进度条），成功后自动退出让安装脚本替换 exe 并重启。
            if cmd == "update apply" {
                record_non_edl_operation("更新软件", true, "开始下载更新包", "");
                start_cloud_update(weak.clone(), &store, source.to_string());
                return;
            }
            // 上传日志要连服务器（TLS 握手 ~2 s + 签名握手 + POST，到服务器上行只有
            // ~70–140 KB/s），旧实现同步跑在 UI 线程上：点「上传日志」整个界面卡死、
            // 状态栏还停在旧文案，用户反馈「太慢了」。改为后台线程 + 立刻回「正在上传日志…」，
            // 完成后回写状态/输出/设置窗底栏 + 记一条操作日志（上传完整当日会话日志，不截断）。
            if cmd == "logs upload" {
                let w_ui = weak.clone();
                let w_log = weak_log.clone();
                let w_store = store.clone();
                push_log(&weak_log, &store, "正在上传日志…", 2);
                if let Some(w) = weak.upgrade() {
                    let g = w.global::<ActionBridge>();
                    g.set_status("正在上传日志…".into());
                    g.set_output("".into());
                    w.set_settings_status("正在上传日志…".into());
                }
                std::thread::spawn(move || {
                    let (status, output) = upload_session_logs();
                    let ok = !status.contains("失败");
                    record_non_edl_operation("上传日志", ok, &status, "");
                    if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                        push_log(&w_log, &w_store, &status, if ok { 1 } else { 3 });
                    }
                    let _ = slint::invoke_from_event_loop(move || {
                        if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                            if let Some(a) = w_ui.upgrade() {
                                let g = a.global::<ActionBridge>();
                                g.set_status(status.clone().into());
                                g.set_output(output.clone().into());
                                // 设置窗底栏：成功显示简短结果，失败把第一行原因带上
                                let footer = if ok {
                                    format!("{status} ✓")
                                } else {
                                    format!("{status}：{}", output.lines().next().unwrap_or(""))
                                };
                                a.set_settings_status(footer.into());
                            }
                        }
                    });
                });
                return;
            }
            // 长 EDL 操作后台执行；API 保持同步以便页面立即拿到结果。
            if cmd.starts_with("edl ") && !cmd.starts_with("edl ports") {
                let w_ui = weak.clone();
                let w_log = weak_log.clone();
                let w_store = store.clone();
                let src = source.to_string();
                push_log(&weak_log, &store, &format!("[{}] {}：开始执行（后台线程）", source, cmd), 2);
                if let Some(w) = weak.upgrade() {
                    let g = w.global::<ActionBridge>();
                    g.set_status("EDL 执行中…".into());
                    g.set_output("".into());
                    g.set_progress(0.0);
                    g.set_progress_text("".into());
                    g.set_total_progress(0.0);
                    g.set_total_progress_text("".into());
                }
                std::thread::spawn(move || {
                    let w_progress = w_ui.clone();
                    let mut last_sample: Option<(std::time::Instant, u64)> = None;
                    let result = edl_bridge::run_ui_command_with(&cmd, move |event| {
                        let kind = event.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        // 控制台 / EdlFlashPage 直跑 `edl …` 同样实时回填工作台信息网格
                        //（引导完成即更新品牌/芯片/CPUID/储存空间，不等命令结束）。
                        if kind == "device" || kind == "result" {
                            edl_job::apply_device_event(event);
                        }
                        let mut msg = None;
                        let mut progress = None;
                        let mut progress_text = None;
                        let mut total = None;
                        if kind == "progress" {
                            let done = event.get("data").and_then(|d| d.get("done")).and_then(|v| v.as_u64()).unwrap_or(0);
                            let total_bytes = event.get("data").and_then(|d| d.get("total")).and_then(|v| v.as_u64()).unwrap_or(0);
                            let label = event.get("data").and_then(|d| d.get("label")).and_then(|v| v.as_str()).unwrap_or("");
                            if total_bytes > 0 {
                                let ratio = (done as f32 / total_bytes as f32).clamp(0.0, 1.0);
                                progress = Some(ratio);
                                let pct = (ratio * 100.0).round() as i32;
                                progress_text = Some(if label.is_empty() { format!("{pct}%") } else { format!("{label} {pct}%") });
                            }
                            // 速率读数：按采样窗口内的字节增量实时写 DeviceBridge.speed-text
                            // （此前该属性从没人写，界面永远显示「速率 0.00 MB/s」假读数）。
                            let now = std::time::Instant::now();
                            if let Some((t0, d0)) = last_sample {
                                let elapsed = now.duration_since(t0).as_secs_f64();
                                if elapsed >= 0.4 {
                                    let speed = done.saturating_sub(d0) as f64 / elapsed;
                                    last_sample = Some((now, done));
                                    let text = format!("速率 {:>5.2} MB/s", speed / (1024.0 * 1024.0));
                                    let w_speed = w_progress.clone();
                                    let _ = slint::invoke_from_event_loop(move || {
                                        if let Some(a) = w_speed.upgrade() {
                                            a.global::<DeviceBridge>().set_speed_text(text.into());
                                        }
                                    });
                                }
                            } else {
                                last_sample = Some((now, done));
                            }
                        } else if kind == "totalProgress" {
                            let done = event.get("data").and_then(|d| d.get("done")).and_then(|v| v.as_u64()).unwrap_or(0);
                            let total_parts = event.get("data").and_then(|d| d.get("total")).and_then(|v| v.as_u64()).unwrap_or(0);
                            let fraction = event.get("data").and_then(|d| d.get("fraction")).and_then(|v| v.as_f64()).unwrap_or(0.0).clamp(0.0, 1.0);
                            let label = event.get("data").and_then(|d| d.get("label")).and_then(|v| v.as_str()).unwrap_or("");
                            if total_parts > 0 {
                                let ratio = ((done as f64 + fraction) / total_parts as f64).clamp(0.0, 1.0) as f32;
                                let text = if done >= total_parts {
                                    format!("完成 · {total_parts} 个分区")
                                } else if !label.is_empty() {
                                    format!("{done} / {total_parts} 分区 · {label}")
                                } else {
                                    format!("{done} / {total_parts} 分区")
                                };
                                total = Some((ratio, text));
                            }
                        } else if kind == "log" || kind == "plan" {
                            msg = event.get("data").and_then(|d| d.get("message")).and_then(|v| v.as_str()).map(str::to_string);
                        }
                        if let Some(text) = msg {
                            let w = w_progress.clone();
                            let p = progress.unwrap_or(-1.0);
                            let pt = progress_text.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                                    if let Some(a) = w.upgrade() {
                                        let g = a.global::<ActionBridge>();
                                        let text_copy = text.clone();
                                        g.set_status(text.into());
                                        let mut out = g.get_output().to_string();
                                        out.push_str(&text_copy);
                                        out.push('\n');
                                        g.set_output(out.into());
                                        if p >= 0.0 { g.set_progress(p); }
                                        if let Some(pt) = pt { g.set_progress_text(pt.into()); }
                                    }
                                }
                            });
                        }
                        if let Some((ratio, text)) = total {
                            let w = w_progress.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                                    if let Some(a) = w.upgrade() {
                                        let g = a.global::<ActionBridge>();
                                        g.set_total_progress(ratio);
                                        g.set_total_progress_text(text.into());
                                    }
                                }
                            });
                        }
                    });
                    let level = if result.ok { 1 } else { 3 };
                    let status = result.status.clone();
                    let output = result.output.clone();
                    let op = plain_text::operation_name(&cmd);
                    record_non_edl_operation(&op, result.ok, &status, "");
                    let current = TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id;
                    if current {
                        push_log(&w_log, &w_store, &format!("[{}] {}：{}", src, cmd, status), level);
                    }
                    let _ = slint::invoke_from_event_loop(move || {
                        if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                            if let Some(a) = w_ui.upgrade() {
                                let g = a.global::<ActionBridge>();
                                g.set_status(status.into());
                                g.set_output(output.into());
                                if result.ok {
                                    g.set_progress(1.0);
                                    if !g.get_total_progress_text().is_empty() {
                                        let prev = g.get_total_progress_text().to_string();
                                        g.set_total_progress(1.0);
                                        let text: slint::SharedString = if prev.starts_with("完成") {
                                            prev.into()
                                        } else {
                                            format!("完成 · {prev}").into()
                                        };
                                        g.set_total_progress_text(text);
                                    }
                                }
                            }
                        }
                    });
                });
                return;
            }
            // ── 生成 OCDT：选 OSIG / 清 OSIG / 弹保存框并生成 ────────
            if cmd == "ocdt pick-osig" {
                let w_ui = weak.clone();
                let w_log = weak_log.clone();
                let store_pick = store.clone();
                std::thread::spawn(move || {
                    let picked = native_dialog::pick_files(
                        "选择 OSIG 备份镜像",
                        &[("OSIG 镜像", "*.img;*.bin;*.mbn"), ("所有文件", "*.*")],
                        false,
                        "",
                    );
                    if let Some(p) = picked.first() {
                        let path = p.to_string_lossy().into_owned();
                        push_log(&w_log, &store_pick, &format!("已选择 OCDT 备份镜像：{path}"), 1);
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(a) = w_ui.upgrade() {
                                a.global::<BackendBridge>().set_ocdt_osig_path(path.into());
                            }
                        });
                    }
                });
                return;
            }
            if cmd == "ocdt clear-osig" {
                if let Some(w) = weak.upgrade() {
                    w.global::<BackendBridge>().set_ocdt_osig_path("".into());
                }
                push_log(&weak_log, &store, "已清除 OCDT 备份镜像", 2);
                return;
            }
            if cmd == "ocdt generate" || cmd.starts_with("ocdt generate ") {
                match parse_ocdt_generate_command(&cmd) {
                    Ok(req) => {
                        let w_ui = weak.clone();
                        let w_log = weak_log.clone();
                        let store_gen = store.clone();
                        let src = source.to_string();
                        if let Some(w) = weak.upgrade() {
                            let g = w.global::<ActionBridge>();
                            g.set_status("生成 OCDT：请选择保存位置…".into());
                            g.set_output("".into());
                        }
                        std::thread::spawn(move || {
                            let (status, output) = execute_ocdt_generate(&req);
                            let canceled = status.contains("已取消");
                            let ok = status.contains("完成");
                            let level = if canceled { 2 } else if ok { 1 } else { 3 };
                            if !canceled {
                                record_non_edl_operation("生成 OCDT", ok, &status, "");
                            }
                            push_log(&w_log, &store_gen, &format!("[{src}] {status}"), level);
                            if !output.is_empty() {
                                for line in output.lines().take(12) {
                                    if !line.trim().is_empty() {
                                        push_log(&w_log, &store_gen, &format!("  {line}"), if ok { 0 } else { 3 });
                                    }
                                }
                            }
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(a) = w_ui.upgrade() {
                                    let g = a.global::<ActionBridge>();
                                    g.set_status(status.clone().into());
                                    g.set_output(output.into());
                                    if ok {
                                        g.set_progress(1.0);
                                    }
                                }
                            });
                        });
                    }
                    Err(msg) => {
                        push_log(&weak_log, &store, &format!("生成 OCDT 失败：{msg}"), 3);
                        if let Some(w) = weak.upgrade() {
                            let g = w.global::<ActionBridge>();
                            g.set_status(format!("生成 OCDT：{msg}").into());
                            g.set_output(msg.into());
                        }
                    }
                }
                return;
            }
            // 重启类动作会等外部工具，不能在 UI 线程同步跑（adb 可能卡几十秒）。
            // ROM 的 Meta Super 实际写盘（带 --yes）可能生成数 GB 的 super.img，
            // 必须后台执行；否则整个 Slint 窗口会卡到写完为止。
            if cmd.starts_with("cli storage rom-build") && cmd.split_whitespace().any(|part| part == "--yes") {
                let w_ui = weak.clone();
                let w_log = weak_log.clone();
                let w_store = store.clone();
                let cmd_owned = cmd.clone();
                if let Some(w) = weak.upgrade() {
                    let g = w.global::<ActionBridge>();
                    g.set_status("正在后台生成 super.img…".into());
                    g.set_output("".into());
                    g.set_progress(0.0);
                }
                push_log(&weak_log, &store, "[ROM] Meta Super 生成已转入后台；完成后状态栏会更新", 2);
                std::thread::spawn(move || {
                    let (status, output) = dispatch_action(&cmd_owned);
                    let level = if command_status_failed(&status) { 3 } else { 1 };
                    push_log(&w_log, &w_store, &format!("[ROM] Meta Super 生成：{status}"), level);
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(a) = w_ui.upgrade() {
                            let g = a.global::<ActionBridge>();
                            g.set_status(status.into());
                            g.set_output(output.into());
                            g.set_progress(1.0);
                        }
                    });
                });
                return;
            }
            if cmd.starts_with("m:reboot-")
                || matches!(cmd.as_str(), "m:kick-edl-mi" | "m:kick-edl-lenovo" | "m:kick-edl-oem")
            {
                let w_ui = weak.clone();
                let w_log = weak_log.clone();
                let w_store = store.clone();
                let src = source.to_string();
                let cmd_owned = command.clone();
                push_log(&weak_log, &store, &format!("[{src}] {cmd_owned}：后台执行中…"), 2);
                std::thread::spawn(move || {
                    let (status, output) = dispatch_action(&cmd_owned);
                    let level = if status.contains("失败")
                        || status.contains("错误")
                        || status.contains("缺少")
                        || status.contains("退出码")
                    {
                        3
                    } else {
                        1
                    };
                    push_log(&w_log, &w_store, &format!("[{src}] {cmd_owned}：{status}"), level);
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = w_ui.upgrade() {
                            let g = w.global::<ActionBridge>();
                            g.set_status(status.into());
                            g.set_output(output.into());
                            g.set_progress(1.0);
                        }
                    });
                });
                return;
            }
            let (status, output) = dispatch_action(&command);
            let is_placeholder = status.contains("占位");
            let level = if status.contains("失败")
                || status.contains("错误")
                || status.contains("缺少")
                || status.contains("请先")
                || is_placeholder
            {
                3
            } else {
                2
            };
            let text = if is_placeholder {
                format!("[{}] {}：{}（未执行，测试版占位）", source, command, status)
            } else {
                format!("[{}] {}：{}", source, command, status)
            };
            if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                push_log(&weak_log, &store, &text, level);
                if let Some(w) = weak.upgrade() {
                    let g = w.global::<ActionBridge>();
                    g.set_status(status.into());
                    g.set_output(output.into());
                    g.set_progress(1.0);
                }
            }
        });
    }

    // 2026-12-20 用户反馈「日志要普通用户看得懂，有些没必要写上去」：
    // 页面跳转不再记进操作日志（「进入设备首页」对用户没有任何价值，还会把
    // 真正的操作记录顶出视野）。on_navigate 仅保留给其它 UI 侧逻辑使用。

    // 设置 ›「打开授权」：以前从没接线（open_vip_dialog 是死代码），点了没反应。
    app.on_open_vip(|| {
        open_vip_dialog();
    });

    // 日志页 ›「刷新本地」（读取真实 flash-history.jsonl 并写进 ActionBridge）。
    {
        let weak = app.as_weak();
        app.on_refresh_history(move || {
            let history = kun_app::diag::FlashHistory::new();
            let records = history.records();
            let output = if records.is_empty() {
                "暂无本地刷机记录".to_string()
            } else {
                let mut text = format!("共 {} 条记录（{}）\n", records.len(), history.file_path().display());
                for r in records.iter().take(100) {
                    let stamp = fmt_local_date(r.time_ms);
                    text.push_str(&format!(
                        "{stamp}  {}  {}  {}\n",
                        r.operation,
                        if r.success { "成功" } else { "失败" },
                        r.device
                    ));
                }
                text
            };
            if let Some(a) = weak.upgrade() {
                let g = a.global::<ActionBridge>();
                g.set_status(format!("已读取 {} 条刷机记录", records.len()).into());
                g.set_output(output.into());
            }
        });
    }

    // 日志页 ›「云端记录」：后台拉取 /api/v2/client/flash-records（跟账号走）。
    {
        let weak = app.as_weak();
        app.on_remote_history(move || {
            let weak_ui = weak.clone();
            if let Some(a) = weak.upgrade() {
                a.global::<ActionBridge>().set_status("正在获取云端刷机记录…".into());
            }
            std::thread::spawn(move || {
                let (ok, doc) = api_request("GET", "/api/v2/client/flash-records?limit=50", None);
                let (status, output) = if ok {
                    let items = doc
                        .get("data")
                        .and_then(|d| d.get("items"))
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    let mut text = format!("云端共 {} 条记录\n", items.len());
                    for item in items.iter() {
                        let op = item.get("operation").and_then(Value::as_str).unwrap_or("");
                        let ok_flag = item
                            .get("success")
                            .map(|v| {
                                v.as_bool().unwrap_or_else(|| v.as_i64().map(|n| n != 0).unwrap_or(false))
                            })
                            .unwrap_or(false);
                        let dev = item.get("device").and_then(Value::as_str).unwrap_or("");
                        text.push_str(&format!(
                            "{}  {}  {}  {}\n",
                            item.get("created_at").and_then(Value::as_str).unwrap_or(""),
                            op,
                            if ok_flag { "成功" } else { "失败" },
                            dev
                        ));
                    }
                    (format!("已获取云端记录 {} 条", items.len()), text)
                } else {
                    (
                        format!("云端记录获取失败：{}", api_summary(&doc)),
                        serde_json::to_string_pretty(&doc).unwrap_or_default(),
                    )
                };
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(a) = weak_ui.upgrade() {
                        let g = a.global::<ActionBridge>();
                        g.set_status(status.into());
                        g.set_output(output.into());
                    }
                });
            });
        });
    }

    // 复制全部日志到剪贴板（工作台「复制」按钮）。
    //
    // 🔴 之前这个 callback 从没接线 —— 按钮点了没反应。
    //    写临时文件再 PowerShell Set-Clipboard：避免引入剪贴板 crate，
    //    PS 只在点按钮时启动一次（<300ms），比常驻依赖轻。
    {
        let store = log_store.clone();
        let weak = app.as_weak();
        app.global::<ActionBridge>().on_copy_log(move || {
            let text = store.lock()
                .map(|lines| lines.iter().map(|l| format!("{} {} {}", l.time, l.mark, l.text)).collect::<Vec<_>>().join("\n"))
                .unwrap_or_default();
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let path = std::env::temp_dir().join(format!("kun-log-copy-{}.txt", std::process::id()));
                if std::fs::write(&path, text.as_bytes()).is_ok() {
                    let ps = format!("Set-Clipboard -Value (Get-Content -Raw -Encoding UTF8 '{}')", path.to_string_lossy());
                    let _ = std::process::Command::new("powershell.exe")
                        .args(["-NoProfile", "-STA", "-WindowStyle", "Hidden", "-Command", &ps])
                        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                        .status();
                    let _ = std::fs::remove_file(&path);
                }
            }
            #[cfg(not(windows))]
            let _ = (text, &weak);
        });
    }

    // 日志：真实清空 / 导出（写桌面文件，不再只改状态文本）
    {
        let weak = app.as_weak();
        let store = log_store.clone();
        app.on_clear_logs(move || {
            if let Ok(mut lines) = store.lock() { lines.clear(); }
            if let Some(w) = weak.upgrade() {
                w.global::<LogBus>().set_lines(slint::ModelRc::new(slint::VecModel::from(Vec::<WorkLogLine>::new())));
                push_log(&w.as_weak(), &store, "操作日志已清空", 2);
            }
        });
    }
    {
        let weak = app.as_weak();
        let store = log_store.clone();
        app.on_export_logs(move || {
            let lines: Vec<WorkLogLine> = store.lock().map(|g| g.clone()).unwrap_or_default();
            let text = lines.iter().map(|l| format!("{} [{}] {}\n", l.time, l.level, l.text)).collect::<String>();
            let path = std::env::var_os("USERPROFILE")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("Desktop")
                .join("kun-operation-log.txt");
            match std::fs::write(&path, text) {
                Ok(_) => push_log(&weak, &store, &format!("操作日志已导出：{}", path.display()), 1),
                Err(e) => push_log(&weak, &store, &format!("操作日志导出失败：{}", e), 3),
            }
        });
    }
    {
        let weak = app.as_weak();
        let store = log_store.clone();
        app.on_export_diag(move || {
            let doc = serde_json::json!({
                "product": "KunClient",
                "version": env!("CARGO_PKG_VERSION"),
                "os": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
                "log_count": store.lock().map(|g| g.len()).unwrap_or(0),
            });
            let path = std::env::var_os("USERPROFILE")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("Desktop")
                .join("kun-diagnostics.json");
            match std::fs::write(&path, serde_json::to_string_pretty(&doc).unwrap_or_default()) {
                Ok(_) => push_log(&weak, &store, &format!("诊断包已导出：{}", path.display()), 1),
                Err(e) => push_log(&weak, &store, &format!("诊断包导出失败：{}", e), 3),
            }
        });
    }

    // ── 设置覆盖层（2026-12-16 用户要求删除「关于」和「账号设置」）──────
    //
    // 设置是主窗内覆盖层：独立 Window 里的 Theme/ActionBridge/BackendBridge
    // 是另一份 Slint global 实例，改了主界面根本不生效（2026-12 用户反馈）。
    // 关于弹窗与账号页入口已按用户要求移除。

    // 打开设置时**从真实配置读初始值**：波特率 / 兼容模式 / 回读校验 / 环境检测。
    // 设置覆盖层常驻，但每次打开都回填，避免用户改过配置后显示旧值。
    fn engine_setting() -> (String, bool, bool, bool) {
        let s = kun_app::config::settings::AppSettings::load();
        (
            if s.engine_mtk_baud > 0 { s.engine_mtk_baud.to_string() } else { "921600".to_string() },
            s.engine_compat_mode,
            s.edl_post_flash_verify != "off",
            s.env_check_enabled,
        )
    }

    fn open_settings_overlay() {
        let (baud, compat, verify, envchk) = engine_setting();
        if let Some(w) = app_weak().and_then(|w| w.upgrade()) {
            w.set_settings_status("".into());
            w.set_settings_baud(baud.into());
            w.set_settings_compat_mode(compat);
            w.set_settings_post_verify(verify);
            w.set_settings_env_check(envchk);
            w.set_settings_open(true);
        }
    }

    {
        app.on_open_settings(move || { open_settings_overlay(); });

        // ── 更新弹窗主按钮（启动自动检查 Beta 通道后弹窗）──────────────
        // 非强制：打开浏览器下载页 + 关弹窗，程序继续用；
        // 强制：打开下载页 + 退出程序（用户要求「强制更新关闭程序」）。
        let weak_upd = app.as_weak();
        let store_upd = log_store.clone();
        app.on_update_primary(move || {
            // 点「立即更新 / 更新并退出」→ 应用内下载更新包（弹窗里有进度条）→ 验签 → 安装并重启。
            // 之前走 open_in_browser 打开相对路径 /assets/...exe，不仅没进度，还经常什么都没发生。
            let Some(w) = weak_upd.upgrade() else { return };
            // 「已是最新 / 检查失败」结果弹窗的主键是「知道了」：直接关掉
            if w.global::<BackendBridge>().get_update_latest() {
                w.set_update_open(false);
                w.global::<BackendBridge>().set_update_latest(false);
                w.global::<BackendBridge>().set_update_message("".into());
                return;
            }
            if w.global::<BackendBridge>().get_update_version().is_empty() {
                w.set_update_open(false);
                return;
            }
            start_cloud_update(w.as_weak(), &store_upd, "更新弹窗".to_string());
        });

        // ── 使用条款同意弹窗 ─────────────────────────────────────────
        // 同意：把当前条款版本写入 settings.json（legalAcceptedVersion），下次启动不再弹。
        let weak_legal_ok = app.as_weak();
        let store_legal = log_store.clone();
        app.on_legal_agree(move || {
            let mut settings = kun_app::config::settings::AppSettings::load();
            settings.legal_accepted_version = LEGAL_VERSION;
            if let Err(e) = settings.save() {
                push_log(&weak_legal_ok, &store_legal, &format!("条款同意记录保存失败：{e}"), 3);
            }
            if let Some(w) = weak_legal_ok.upgrade() {
                w.set_legal_open(false);
            }
        });
        // 不同意：与关闭主窗口一致，清理运行环境并退出程序。
        let weak_legal_no = app.as_weak();
        let store_legal_no = log_store.clone();
        app.on_legal_decline(move || {
            push_log(&weak_legal_no, &store_legal_no, "未同意使用条款，程序退出", 2);
            cleanup_runtime_on_exit();
            if slint::quit_event_loop().is_err() {
                std::process::exit(0);
            }
        });
        // 点击《用户协议》/《隐私政策》/《免责声明》→ 在系统默认浏览器打开官网全文。
        app.on_open_legal(move |which| {
            if let Some(url) = legal_url_for(which.as_str()) {
                open_url_in_browser(url);
            }
        });

        // 设置 → 主题色 → 自定义…：Windows 原生取色器。
        // 取色是阻塞式模态框，放到后台线程，选完再回 UI 线程改 Theme 并落盘。
        let weak_color = app.as_weak();
        app.on_pick_custom_accent(move || {
            let Some(w) = weak_color.upgrade() else { return };
            let rgba = w.global::<Theme>().get_accent_custom().to_argb_u8();
            let initial = (rgba.red, rgba.green, rgba.blue);
            let weak = weak_color.clone();
            std::thread::spawn(move || {
                let Some((r, g, b)) = native_dialog::pick_color(initial) else { return };
                let hex = format!("#{r:02X}{g:02X}{b:02X}");
                let _ = slint::invoke_from_event_loop(move || {
                    let Some(w) = weak.upgrade() else { return };
                    let theme = w.global::<Theme>();
                    theme.set_accent_custom(slint::Color::from_rgb_u8(r, g, b));
                    theme.set_accent_is_custom(true);
                    theme.set_accent_custom_hex(hex.as_str().into());
                    let (status, detail) = apply_ui_setting("accent", &hex);
                    let msg = if status == "设置已保存" {
                        format!("主题色 → 自定义 {hex}（已保存）")
                    } else {
                        format!("{status}：{detail}")
                    };
                    w.set_settings_status(msg.as_str().into());
                    w.global::<ActionBridge>().set_status(msg.into());
                });
            });
        });
    }

    // 2026-12-16 用户要求删除「关于」与「账号设置」：原账号页的
    // 刷新权益 / 退出登录入口和关于弹窗一起下线（相关能力仍保留在 Rust 层）。

    // 「选择资料」：对齐 C++ MainWindow::chooseFirmwareDirectory —— 多选 rawprogram*.xml，
    // 解析后按 label 绑到 GPT 行（没读表就直接铺成表），目录取 XML 所在目录。
    {
        let weak = app.as_weak();
        let store = log_store.clone();
        app.on_choose_dir(move || {
            // FB（小米线刷 · Fastboot）模式：线刷包是「目录 + flash_all.bat / images/*.img」，
            // 没有 rawprogram XML —— 用户反馈「fastboot 模式无法选择 xml，需要自动识别里面
            // 的 img 文件」。所以 FB 模式改弹**目录选择框**（不再弹只筛 rawprogram*.xml 的
            // 文件多选框），选完立刻解析：bat 脚本 → 没有就自动识别目录里的 .img 铺表。
            if ctx().mode == "FB" {
                let Some(dir) = choose_system_path(
                    "dir",
                    "选择小米线刷包目录（含 flash_all.bat / images / *.img）",
                    "",
                    false,
                )
                .and_then(|v| v.first().cloned()) else {
                    push_log(&weak, &store, "已取消选择刷机包", 2);
                    return;
                };
                if let Some(w) = weak.upgrade() { w.set_dir(dir.clone().into()); }
                if let Some(m) = WORKBENCH_CTX.get() {
                    if let Ok(mut c) = m.lock() { c.dir = dir.clone(); }
                }
                save_workbench_paths();
                push_log(&weak, &store, &format!("已选择小米线刷包目录：{dir}"), 1);
                // 选完自动解析（XML / flash_all*.bat / 目录里的 .img），不用再手动点「解析刷机包」
                let c = ctx();
                let opts = XiaomiFlashOptions {
                    relock: c.relock,
                    keep_data: c.keep_data,
                    strip_checks: c.strip_checks,
                };
                let _ = fb_parse_fastboot_package(&dir, &opts, &|text, level| push_log(&weak, &store, text, level));
                return;
            }
            // FBD（FastbootD）模式：用户反馈「fastbootd 也得目录里面 img 文件」。FastbootD 是
            // 用户态 fastboot，刷写走 `fastboot flash <分区> <镜像>`，包就是 OTA 解包出来的一堆
            // *.img —— 与 FB 一样弹**目录选择框**，选完自动扫描目录里的 .img 铺进分区表。
            if ctx().mode == "FBD" {
                let Some(dir) = choose_system_path(
                    "dir",
                    "选择 FastbootD 镜像目录（含 *.img 的文件夹）",
                    "",
                    false,
                )
                .and_then(|v| v.first().cloned()) else {
                    push_log(&weak, &store, "已取消选择镜像文件夹", 2);
                    return;
                };
                if let Some(w) = weak.upgrade() { w.set_dir(dir.clone().into()); }
                if let Some(m) = WORKBENCH_CTX.get() {
                    if let Ok(mut c) = m.lock() { c.dir = dir.clone(); }
                }
                save_workbench_paths();
                push_log(&weak, &store, &format!("已选择 FastbootD 镜像目录：{dir}"), 1);
                // 选完自动解析目录里的 .img / flash_all*.bat，不用再手动点「解析镜像」
                let _ = fbd_parse_package(&dir, &|text, level| push_log(&weak, &store, text, level));
                return;
            }
            // MTK 模式：固件包是「目录 + scatter/preloader/DA/img」，不是 rawprogram
            // XML。界面文案一直叫「选刷机包 / 选择 MTK 刷机包目录」，但处理器以前
            // 没写这个分支，仍然弹出 rawprogram 文件框 → 用户只能取消（日志里的
            // 「已取消选择资料」）。现在直接选目录并自动识别三类文件 + 分区表。
            if ctx().mode == "MTK" {
                let Some(dir) = choose_system_path(
                    "dir",
                    "选择 MTK 刷机包目录（含 scatter / preloader / DA / 镜像）",
                    "",
                    false,
                )
                .and_then(|v| v.first().cloned()) else {
                    push_log(&weak, &store, "已取消选择 MTK 刷机包目录", 2);
                    return;
                };
                if let Some(w) = weak.upgrade() {
                    w.set_dir(dir.clone().into());
                }
                if let Some(m) = WORKBENCH_CTX.get() {
                    if let Ok(mut c) = m.lock() { c.dir = dir.clone(); }
                }
                save_workbench_paths();
                push_log(&weak, &store, &format!("已选择 MTK 刷机包目录：{dir}"), 1);
                let pkg = discover_mtk_package(&dir);
                let app_now = weak.upgrade();
                for (msg, level) in apply_mtk_package_dir(app_now.as_ref(), &dir, &pkg) {
                    push_log(&weak, &store, &msg, level);
                }
                return;
            }
            // 🔴 用原生对话框：WinForms 的 OpenFileDialog 会记住上次目录并
            //    自动预选上次的文件（用户反馈「选过文件后第二次打开还是会
            //    自动选择」）。原生对话框传空文件名缓冲，不会预选任何文件。
            let picked = choose_system_path(
                "file",
                "选择刷机 XML（标准 / 非标准可混选）",
                "刷机 XML (rawprogram*.xml)|rawprogram*.xml|所有文件 (*.*)|*.*",
                true,
            )
            .and_then(|v| {
                if v.is_empty() {
                    None
                } else {
                    Some(v.join("\n"))
                }
            });
            let Some(picked) = picked else {
                push_log(&weak, &store, "已取消选择资料", 2);
                return;
            };
            let paths: Vec<String> = picked.lines().map(str::trim).filter(|s| !s.is_empty())
                .map(str::to_string).collect();
            if paths.is_empty() { return; }
            match load_rawprogram_xml_paths(&paths) {
                Ok(count) => {
                    let dir = Path::new(&paths[0]).parent().map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    if let Some(w) = weak.upgrade() { w.set_dir(dir.clone().into()); }
                    if let Some(m) = WORKBENCH_CTX.get() {
                        if let Ok(mut c) = m.lock() { c.dir = dir.clone(); }
                    }
                    save_workbench_paths();
                    push_log(&weak, &store, &format!("已载入 {} 个刷机配置文件（{} 个分区），分区表已更新", paths.len(), count), 1);
                    record_non_edl_operation(
                        "载入刷机配置文件",
                        true,
                        &format!("已载入 {} 个刷机配置文件（{} 个分区）", paths.len(), count),
                        "",
                    );
                    // 对齐 C++ loadFirmwareXml → discoverPackage：载入 XML 后立刻按固件包目录
                    //（XML 在 IMAGES 子目录时看上一级）自动识别 OPPO/一加 VIP 三件套，
                    // 识别到就把引导框换成包里的 Programmer 并带上 Digest/Sign。
                    // 之前这里完全不识别 VIP，用户「选择资料」后刷写直接失败。
                    if let Some(pkg) = detect_vip_for_firmware_dir(&dir) {
                        if let Some(w) = weak.upgrade() {
                            w.global::<BackendBridge>().set_programmer_path(pkg.programmer.clone().into());
                            enter_manual_loader_mode(&w);
                        }
                        if let Some(m) = WORKBENCH_CTX.get() {
                            if let Ok(mut c) = m.lock() { c.programmer = pkg.programmer.clone(); }
                        }
                        install_vip_state(&weak, Some(&pkg));
                        log_vip_detected(&weak, &store, "自动识别", &pkg);
                    }
                }
                Err(err) => {
                    push_log(&weak, &store, &format!("XML 资料解析失败：{err}"), 3);
                    let looks_mtk = paths.first()
                        .and_then(|p| Path::new(p).parent())
                        .map(|p| looks_like_mtk_firmware_dir(&p.to_string_lossy()))
                        .unwrap_or(false);
                    if looks_mtk {
                        push_log(
                            &weak,
                            &store,
                            "这个目录是 MTK 固件包（含 scatter/preloader），不是高通 rawprogram XML。请把工作台模式切换到「MTK」，再点「选刷机包」选择固件目录；不要用「选择资料」加载 scatter.xml。",
                            2,
                        );
                    }
                    record_non_edl_operation("载入刷机配置文件", false, &format!("解析失败：{err}"), "");
                }
            }
        });
    }

    // 「自动选择」：对齐 C++ MainWindow::autoSelectFirmwareXml —— 选包目录，自动找齐
    // rawprogram XML，同时把目录里的引导（含 9008devprg 多镜像清单）填进引导框。
    {
        let weak = app.as_weak();
        let store = log_store.clone();
        app.on_auto_select_xml(move || {
            if ctx().mode == "MTK" {
                let Some(dir) = choose_system_path(
                    "dir",
                    "自动选择 MTK 刷机包目录（自动发现 scatter / preloader / DA）",
                    "",
                    false,
                )
                .and_then(|v| v.first().cloned()) else {
                    push_log(&weak, &store, "已取消自动选择 MTK 刷机包", 2);
                    return;
                };
                if let Some(w) = weak.upgrade() {
                    w.set_dir(dir.clone().into());
                }
                if let Some(m) = WORKBENCH_CTX.get() {
                    if let Ok(mut c) = m.lock() { c.dir = dir.clone(); }
                }
                save_workbench_paths();
                let pkg = discover_mtk_package(&dir);
                let app_now = weak.upgrade();
                for (msg, level) in apply_mtk_package_dir(app_now.as_ref(), &dir, &pkg) {
                    push_log(&weak, &store, &msg, level);
                }
                return;
            }
            let Some(dir) = choose_system_path(
                "dir",
                "选择刷机包目录（自动发现 rawprogram XML）",
                "",
                false,
            )
            .and_then(|v| v.first().cloned()) else {
                push_log(&weak, &store, "已取消自动选择", 2);
                return;
            };
            let found = match kun_storage::rawprogram::discover(&dir) {
                Ok(v) => v,
                Err(err) => {
                    push_log(&weak, &store, &format!("自动选择失败：{}", err.message), 3);
                    if looks_like_mtk_firmware_dir(&dir) {
                        push_log(
                            &weak,
                            &store,
                            "这个目录是 MTK 固件包（含 scatter/preloader），不是高通线刷包。请把工作台模式切换到「MTK」，再点「自动选择」或「选刷机包」。",
                            2,
                        );
                    }
                    return;
                }
            };
            if found.paths.is_empty() {
                push_log(&weak, &store, &format!("自动选择：{} 里没有找到刷机配置文件", found.used_directory), 3);
                return;
            }
            if let Some(w) = weak.upgrade() { w.set_dir(found.used_directory.clone().into()); }
            if let Some(m) = WORKBENCH_CTX.get() {
                if let Ok(mut c) = m.lock() { c.dir = found.used_directory.clone(); }
            }
            match load_rawprogram_xml_paths(&found.paths) {
                Ok(count) => {
                    push_log(&weak, &store, &format!("自动选择：找到 {} 个刷机配置文件（{} 个分区）", found.paths.len(), count), 1);
                    record_non_edl_operation(
                        "自动选择刷机包",
                        true,
                        &format!("找到 {} 个刷机配置文件（{} 个分区）", found.paths.len(), count),
                        "",
                    );
                }
                Err(err) => push_log(&weak, &store, &format!("刷机配置文件解析失败：{err}"), 3),
            }
            // 先按固件包目录自动识别 OPPO/一加 VIP 三件套（对齐 C++ autoSelectFirmwareXml →
            // discoverPackage）：识别到就用包里的 Programmer 填引导框，并加载 Digest/Sign。
            // 之前这里只调 find_programmer、从不识别 VIP —— 用户「自动选择」固件包后
            // 刷写发送引导，configure 直接被设备拒绝（Only nop and sig tag...）。
            let vip = detect_vip_for_firmware_dir(&found.used_directory);
            if let Some(pkg) = &vip {
                if let Some(w) = weak.upgrade() {
                    w.global::<BackendBridge>().set_programmer_path(pkg.programmer.clone().into());
                    enter_manual_loader_mode(&w);
                }
                if let Some(m) = WORKBENCH_CTX.get() {
                    if let Ok(mut c) = m.lock() { c.programmer = pkg.programmer.clone(); }
                }
                install_vip_state(&weak, Some(pkg));
                log_vip_detected(&weak, &store, "自动识别", pkg);
            } else {
                // C++ 自动选包时顺手把同目录引导填进引导框（含 qsahara 多镜像清单）
                let prog = edl_job::find_programmer(&found.used_directory);
                let prog_vip = prog.as_deref().and_then(vip_discover::detect_for_programmer);
                if let Some(p) = &prog_vip {
                    if let Some(w) = weak.upgrade() {
                        w.global::<BackendBridge>().set_programmer_path(p.programmer.clone().into());
                        enter_manual_loader_mode(&w);
                    }
                    if let Some(m) = WORKBENCH_CTX.get() {
                        if let Ok(mut c) = m.lock() { c.programmer = p.programmer.clone(); }
                    }
                    install_vip_state(&weak, Some(p));
                    log_vip_detected(&weak, &store, "自动识别", p);
                } else if let Some(prog) = &prog {
                    if let Some(w) = weak.upgrade() {
                        w.global::<BackendBridge>().set_programmer_path(prog.clone().into());
                        enter_manual_loader_mode(&w);
                    }
                    if let Some(m) = WORKBENCH_CTX.get() {
                        if let Ok(mut c) = m.lock() { c.programmer = prog.clone(); }
                    }
                    push_log(&weak, &store, &format!("已自动选择引导文件：{}", file_name_of(prog)), 1);
                    // 换了非 VIP 固件包 → 关掉上一次残留的 VIP 签名，避免把别的包的 Digest/Sign 带过去
                    if install_vip_state(&weak, None) {
                        push_log(&weak, &store, "当前固件包不是 OPPO/一加 VIP 包，已关闭 VIP 签名", 2);
                    }
                }
            }
            save_workbench_paths();
        });
    }

    // 选择引导：只在「资料目录里找不到 firehose」时用；选中后写回 BackendBridge + 上下文
    {
        let weak = app.as_weak();
        let store = log_store.clone();
        app.on_choose_programmer(move || {
            // 使用云端引导时禁用手动选择（界面上的引导框已置灰；这里再兜一道，
            // 防止快捷键/旧入口绕过）。
            if weak
                .upgrade()
                .map(|a| !a.global::<CloudBridge>().get_loader_manual())
                .unwrap_or(false)
            {
                push_log(
                    &weak,
                    &store,
                    "正在使用云端引导：请先在云端引导下拉里选择「自选引导」后再手动选择",
                    2,
                );
                return;
            }
            let picked = choose_system_path(
                "file",
                "选择引导文件（可多选）",
                "引导程序 (*.elf;*.melf;*.mbn;*.bin)|*.elf;*.melf;*.mbn;*.bin|9008 多镜像引导清单 (*.xml)|*.xml|所有文件 (*.*)|*.*",
                true,
            );
            let Some(chosen) = picked else {
                push_log(&weak, &store, "已取消选择引导", 2);
                return;
            };
            // 多选（例如同时选 Programmer + Digest + Sign，或多个编号 Programmer）：
            // 跳配套文件、按关键字优先选真正的引导主文件。
            let Some(picked_path) = vip_discover::pick_programmer_from_selection(&chosen) else {
                push_log(&weak, &store, "已取消选择引导", 2);
                return;
            };
            if chosen.len() > 1 {
                push_log(
                    &weak,
                    &store,
                    &format!(
                        "已从选中的 {} 个文件中选用引导文件：{}",
                        chosen.len(),
                        file_name_of(&picked_path)
                    ),
                    2,
                );
            }
            // 2026-12-17：VIP 改为在选引导文件时自动识别。
            // 兼容用户直接点 Digest / Sign 文件：自动找回同目录真正的引导文件。
            // 不是 OPPO / 一加（realme）的普通引导不启用，并清掉上次残留的 VIP 状态。
            let is_xml = kun_app::sahara_programmer::is_programmer_xml(std::path::Path::new(&picked_path));
            let vip = vip_discover::detect_for_programmer(&picked_path);
            let path = if is_xml {
                picked_path.clone()
            } else {
                vip.as_ref().map(|p| p.programmer.clone()).unwrap_or_else(|| picked_path.clone())
            };
            push_log(&weak, &store, &format!("已选择引导文件：{}", file_name_of(&path)), 1);
            if path != picked_path {
                push_log(
                    &weak,
                    &store,
                    &format!("已自动切换为 OPPO/一加 VIP 引导文件：{}", file_name_of(&path)),
                    1,
                );
            }
            // 9008devprg 这类包选中的是 qsahara_device_programmer.xml（多镜像清单）：
            // 当场解析并核对同级镜像，缺文件在这里就说清楚，别等到设备卡在 Sahara。
            let xml_path = std::path::Path::new(&path);
            if is_xml {
                match kun_app::sahara_programmer::load(xml_path) {
                    Ok(manifest) => {
                        push_log(
                            &weak,
                            &store,
                            &format!("已识别多镜像引导文件：包含 {} 个镜像", manifest.images.len()),
                            1,
                        );
                    }
                    Err(err) => {
                        push_log(&weak, &store, &format!("引导文件校验失败：{}", err.message), 3);
                    }
                }
            }
            if let Some(g) = WORKBENCH_CTX.get().and_then(|m| m.lock().ok()) {
                let mut guard = g;
                guard.programmer = path.clone();
            }
            if let Some(a) = weak.upgrade() {
                a.global::<BackendBridge>().set_programmer_path(path.clone().into());
                enter_manual_loader_mode(&a);
            }
            // 顺手把引导所在目录当作资料目录（用户通常两者在一起）
            if let Some(parent) = std::path::Path::new(&path).parent() {
                if let Some(a) = weak.upgrade() {
                    a.set_dir(parent.to_string_lossy().into_owned().into());
                }
                if let Some(g) = WORKBENCH_CTX.get().and_then(|m| m.lock().ok()) {
                    let mut guard = g;
                    guard.dir = parent.to_string_lossy().into_owned();
                }
            }
            save_workbench_paths();
            record_non_edl_operation("选择引导文件", true, &format!("已选择引导文件：{}", file_name_of(&path)), "");
            // 选择引导后立刻自动识别 OPPO / 一加 VIP 配套文件（无需再点「OPPO VIP 验证」）。
            if let Some(pkg) = &vip {
                push_log(
                    &weak,
                    &store,
                    "已自动识别 OPPO/一加 VIP 包，刷写时会自动使用对应签名",
                    1,
                );
                if let Some(a) = weak.upgrade() {
                    let b = a.global::<BackendBridge>();
                    b.set_vip_digest(pkg.digest.clone().into());
                    b.set_vip_sign(pkg.sign.clone().into());
                    b.set_vip_detected(true);
                }
            } else {
                let had_vip = weak
                    .upgrade()
                    .map(|a| a.global::<BackendBridge>().get_vip_detected())
                    .unwrap_or(false);
                if had_vip {
                    push_log(&weak, &store, "当前引导不是 OPPO/一加 VIP 包，已关闭 VIP 签名", 2);
                }
                if let Some(a) = weak.upgrade() {
                    let b = a.global::<BackendBridge>();
                    b.set_vip_digest("".into());
                    b.set_vip_sign("".into());
                    b.set_vip_detected(false);
                }
            }
        });
    }

    // 工作台参数 → Rust 侧上下文（菜单动作要用）
    {
        let weak = app.as_weak();
        app.on_sync_ctx(move |dir, mode, storage, port, lun, protect, keep_data, auto_reboot, ab_flash, relock, strip_checks| {
            let _ = weak.upgrade();
            if let Some(guard) = WORKBENCH_CTX.get().and_then(|m| m.lock().ok()) {
                let mut guard = guard;
                guard.dir = dir.to_string();
                guard.mode = mode.to_string();
                guard.storage = storage.to_string();
                guard.port = port.to_string();
                guard.lun = lun as u32;
                guard.protect = protect;
                guard.keep_data = keep_data;
                guard.auto_reboot = auto_reboot;
                guard.ab_flash = ab_flash;
                guard.relock = relock;
                guard.strip_checks = strip_checks;
            }
        });
    }

    // MTK 文件选择：DA / Preloader / Auth
    {
        let weak = app.as_weak();
        let store = log_store.clone();
        app.on_choose_mtk_file(move |kind| {
            let kind = kind.to_string();
            let (title, filter, label) = match kind.as_str() {
                "preloader" => ("选择 Preloader 文件", "Preloader (*.bin)|*.bin|所有文件 (*.*)|*.*", "预引导文件"),
                "auth" => ("选择 Auth 文件", "Auth (*.auth;*.bin)|*.auth;*.bin|所有文件 (*.*)|*.*", "Auth 校验文件"),
                _ => ("选择 MTK DA 文件", "DA (*.bin;*.da)|*.bin;*.da|所有文件 (*.*)|*.*", "引导文件"),
            };
            let Some(path) = choose_system_path("file", title, filter, false)
                .and_then(|v| v.first().cloned()) else {
                push_log(&weak, &store, &format!("已取消选择{label}"), 2);
                return;
            };
            if kind == "da" {
                match kun_mtk::da_file::looks_like_da_file(std::path::Path::new(&path)) {
                    Ok(true) => {}
                    Ok(false) => {
                        push_log(&weak, &store, "这个文件不是 MTK 引导文件（DA）：没有 MTK_DOWNLOAD_AGENT / MTK_DA 标识", 3);
                        return;
                    }
                    Err(err) => {
                        push_log(&weak, &store, &format!("无法读取 MTK 引导文件（DA）：{}", err.message), 3);
                        return;
                    }
                }
            }
            push_log(&weak, &store, &format!("已选择{label}：{}", file_name_of(&path)), 1);
            {
                // 直接存进上下文，UI 侧通过 ctx 回读
                if let Some(guard) = MTK_FILES.get().and_then(|m| m.lock().ok()) {
                    let mut guard = guard;
                    match kind.as_str() {
                        "preloader" => guard.0 = path.clone(),
                        "auth" => guard.1 = path.clone(),
                        _ => guard.2 = path.clone(),
                    }
                }
            }
            // 把选中路径回写到工作台页面（mtk-da / mtk-preloader / mtk-auth 属性）——
            // 以前只写 MTK_FILES 从不回写 UI，PathBox 永远空白像没选上。
            if let Some(a) = weak.upgrade() {
                match kind.as_str() {
                    "preloader" => a.set_mtk_preloader(path.clone().into()),
                    "auth" => a.set_mtk_auth(path.clone().into()),
                    _ => a.set_mtk_da(path.clone().into()),
                }
            }
        });
    }

    // 分区表：勾选 / 全选 / 双击选镜像
    {
        let bridge = app.global::<ActionBridge>();
        bridge.on_toggle_partition(move |index| {
            if let Some(store) = PARTITIONS.get() {
                if let Ok(mut guard) = store.lock() {
                    if let Some(entry) = guard.get_mut(index.max(0) as usize) {
                        entry.checked = !entry.checked;
                    }
                }
            }
            push_partitions();
        });
        bridge.on_toggle_lun_group(move |lun| {
            if let Some(state) = EXPANDED_LUNS.get() {
                if let Ok(mut expanded) = state.lock() {
                    let key = lun;
                    if expanded.contains(&key) {
                        expanded.retain(|v| *v != key);
                    } else {
                        expanded.push(key);
                    }
                }
            }
            push_partitions();
        });
        bridge.on_select_all_partitions(move |checked| {
            if let Some(store) = PARTITIONS.get() {
                if let Ok(mut guard) = store.lock() {
                    for entry in guard.iter_mut() {
                        // 保护分区在保护开启时不允许被批量勾上（与 C++ 同口径）
                        if checked && entry.guarded && ctx().protect {
                            entry.checked = false;
                        } else {
                            entry.checked = checked;
                        }
                    }
                }
            }
            push_partitions();
        });
        // 「一键 ROOT」小窗的「选择镜像…」回调不在这里：它是独立窗口（RootDialog），
        // 用的是小窗自己的 ActionBridge global —— 处理器在 main() 里的 root_dialog 接线块注册。
        bridge.on_pick_partition_image(move |index| {
            let index = index.max(0) as usize;
            let name = PARTITIONS
                .get()
                .and_then(|m| m.lock().ok())
                .and_then(|g| g.get(index).map(|e| e.name.clone()))
                .unwrap_or_default();
            let Some(path) = choose_image(&name) else {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("已取消选择 {name} 的镜像"), 2);
                }
                return;
            };
            if let Some(store) = PARTITIONS.get() {
                if let Ok(mut guard) = store.lock() {
                    if let Some(entry) = guard.get_mut(index) {
                        entry.image = path.clone();
                        entry.checked = true;
                        // 分区容量是设备/scatter 口径，不能因为换了镜像就把容量改成镜像大小
                        // （MTK 写入校验按分区容量判断镜像是否放得下）；只有未知容量时才用镜像大小兜底。
                        if entry.size_bytes == 0 {
                            if let Ok(meta) = std::fs::metadata(&path) {
                                entry.size_bytes = meta.len();
                            }
                        }
                    }
                }
            }
            if let Some(sink) = ui_sink() {
                sink.log(&format!("已为 {name} 选择镜像：{}", file_name_of(&path)), 1);
            }
            push_partitions();
        });

        // 「查找分区」：像表格的「查找文字」——
        //   输入框文字变了 → 实时匹配、高亮命中的行、滚到第一个匹配；
        //   按回车 → 把命中的分区勾上，并把高亮游标挪到下一个匹配（连续回车逐个走一遍）。
        let weak_find = app.as_weak();
        bridge.on_find_partition(move |query| {
            let q = query.trim().to_lowercase();
            {
                let mut st = partition_find_state().lock().unwrap_or_else(|e| e.into_inner());
                if st.query != q {
                    st.cursor = 0;
                }
                st.query = q.clone();
            }
            let (total, matched) = match PARTITIONS.get().and_then(|m| m.lock().ok()) {
                Some(mut guard) => {
                    let total = guard.len();
                    let out = partition_find(&mut guard, &q, false, false);
                    (total, out.matched)
                }
                None => (0, Vec::new()),
            };
            if let Some(app) = weak_find.upgrade() {
                let pb = app.global::<PartitionBridge>();
                pb.set_find_status(partition_find_status(total, matched.len(), &q).into());
                pb.set_find_target(matched.first().map(|&i| i as i32).unwrap_or(-1));
                pb.set_find_seq(pb.get_find_seq().wrapping_add(1));
            }
            push_partitions();
        });
        let weak_next = app.as_weak();
        bridge.on_find_partition_next(move || {
            let q = partition_find_state().lock().map(|g| g.query.clone()).unwrap_or_default();
            if q.is_empty() {
                if let Some(app) = weak_next.upgrade() {
                    app.global::<PartitionBridge>().set_find_status("先输入分区名".into());
                }
                return;
            }
            let protect = ctx().protect;
            let (total, out, names) = match PARTITIONS.get().and_then(|m| m.lock().ok()) {
                Some(mut guard) => {
                    let total = guard.len();
                    let out = partition_find(&mut guard, &q, true, protect);
                    let names: Vec<String> = out
                        .matched
                        .iter()
                        .filter_map(|&i| guard.get(i).map(|e| e.name.clone()))
                        .collect();
                    (total, out, names)
                }
                None => (
                    0,
                    PartitionFindOutcome { matched: Vec::new(), checked: 0, protected_skipped: 0 },
                    Vec::new(),
                ),
            };
            let status = partition_find_status(total, out.matched.len(), &q);
            let target = if out.matched.is_empty() {
                -1
            } else {
                let mut st = partition_find_state().lock().unwrap_or_else(|e| e.into_inner());
                let next = (st.cursor + 1) % out.matched.len();
                st.cursor = next;
                out.matched[next] as i32
            };
            if let Some(app) = weak_next.upgrade() {
                let pb = app.global::<PartitionBridge>();
                pb.set_find_status(status.into());
                pb.set_find_target(target);
                pb.set_find_seq(pb.get_find_seq().wrapping_add(1));
            }
            let (msg, level) = if total == 0 {
                ("还没有分区表，先点「读分区表」再查找".to_string(), 2)
            } else if out.matched.is_empty() {
                (format!("没有找到名字包含「{q}」的分区"), 2)
            } else if out.checked > 0 {
                let mut s = format!(
                    "已勾选 {} 个匹配「{q}」的分区：{}",
                    out.checked,
                    partition_find_names(&names)
                );
                if out.protected_skipped > 0 {
                    s.push_str(&format!("（{} 个受保护分区未勾选）", out.protected_skipped));
                }
                (s, 1)
            } else {
                (format!("匹配「{q}」的 {} 个分区都受保护，未勾选", out.matched.len()), 2)
            };
            if let Some(sink) = ui_sink() {
                sink.log(&msg, level);
            }
            push_partitions();
        });
    }

    // 分区表来源：读分区表成功后由 Rust 填表（此处只初始化空态）
    push_partitions();

    // ── 真实登录：签名握手 + POST /api/v2/login（或 key-login）+ profile ──
    let login_cred_path = credentials_path.clone();
    let login_token = auth_token.clone();
    let login_key_path = key_path.clone();
    {
        let weak_login = login.as_weak();
        let weak_app = app.as_weak();
        let log_store_login = log_store.clone();
        let base = kun_app::config::client_config::server_url();
        login.on_login(move |username, password, key, remember, key_auth, remember_key| {
            let username = username.trim().to_string();
            let password = password.trim().to_string();
            let key = key.trim().to_string();
            if key_auth && key.is_empty() {
                if let Some(l) = weak_login.upgrade() {
                    l.set_message("请输入卡密 / 密钥".into());
                    l.set_message_error(true);
                    l.set_busy(false);
                }
                return;
            }
            if !key_auth && (username.is_empty() || password.is_empty()) {
                if let Some(l) = weak_login.upgrade() {
                    l.set_message("请输入用户名和密码".into());
                    l.set_message_error(true);
                    l.set_busy(false);
                }
                return;
            }
            if let Some(l) = weak_login.upgrade() {
                l.set_message("正在向服务器验证账号…".into());
                l.set_message_error(false);
                l.set_busy(true);
            }

            let wl = weak_login.clone();
            let wa = weak_app.clone();
            let wa_log = weak_app.clone();
            let store_log = log_store_login.clone();
            let server = base.clone();
            let cred_path = login_cred_path.clone();
            let k_path = login_key_path.clone();
            let token_store = login_token.clone();
            std::thread::spawn(move || {
                let api = ApiClient::new(&server);
                let mut transport = ApiClientTransport(api);
                let mut session = AuthSession::new();
                let (path, body) = if key_auth {
                    (
                        "/api/v2/auth/key-login",
                        json!({ "key": key, "app": "KunClient" }),
                    )
                } else {
                    (
                        "/api/v2/login",
                        json!({ "username": username, "password": password, "app": "KunClient" }),
                    )
                };

                let result = session.login(&mut transport, path, &body, remember);
                if result.ok() {
                    // 凭据/密钥分别按勾选状态加密落盘或清除（失败时不改盘）。
                    if key_auth {
                        if remember_key {
                            let _ = save_remembered_key(&k_path, &key);
                        } else {
                            clear_remembered_key(&k_path);
                        }
                        clear_remembered_credentials(&cred_path);
                    } else {
                        if remember {
                            let _ = save_remembered_credentials(&cred_path, &username, &password);
                        } else {
                            clear_remembered_credentials(&cred_path);
                        }
                        if !remember_key {
                            clear_remembered_key(&k_path);
                        }
                    }
                }
                if !result.ok() {
                    let message = if result.outcome == LoginOutcome::BadCredentials {
                        "用户名或密码错误".to_string()
                    } else if result.message.is_empty() {
                        "登录失败，请检查账号密码或网络".to_string()
                    } else {
                        result.message.clone()
                    };
                    push_log(&wa_log, &store_log, &format!("登录账户: 登录失败：{}", message), 3);
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(l) = wl.upgrade() {
                            l.set_message(message.into());
                            l.set_message_error(true);
                            l.set_busy(false);
                        }
                    });
                    return;
                }

                // 1.0.25 起 platform-tools（adb / fastboot）不再内嵌进 exe：登录成功后先确认工具就绪；
                // 缓存里没有就自动下载并校验（约 3.3 MB），完成后再进入主窗，保证后续功能立即可用。
                if !adb_tools_ready() {
                    let wl_tools = wl.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(l) = wl_tools.upgrade() {
                            l.set_message("正在准备 ADB / Fastboot 工具（约 3.3 MB，仅首次需要）…".into());
                            l.set_message_error(false);
                            l.set_busy(true);
                        }
                    });
                    let mut tool_lines: Vec<String> = Vec::new();
                    let mut tool_log = |line: &str| {
                        tool_lines.push(line.to_string());
                        eprintln!("{line}");
                    };
                    if let Err(e) = crate::cloud_assets::ensure_platform_tools(&mut tool_log) {
                        let message = format!("ADB / Fastboot 工具准备失败：{e}");
                        push_log(&wa_log, &store_log, &format!("登录账户: {message}"), 3);
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(l) = wl.upgrade() {
                                l.set_message(message.into());
                                l.set_message_error(true);
                                l.set_busy(false);
                            }
                        });
                        return;
                    }
                    for line in tool_lines {
                        push_log(&wa_log, &store_log, &format!("工具准备：{line}"), 2);
                    }
                }

                // 登录响应本身已经包含用户名与角色；先立即显示并进入主窗，
                // 不再串行等待 profile（慢网络时用户会误以为角色窗口卡住）。
                // profile 只补齐签名/套餐到期等次要资料，随后后台回填。
                let signature = session.signature().to_string();
                let account = if result.username.is_empty() { session.username().to_string() } else { result.username.clone() };
                let role = role_display_name(if result.role.is_empty() { "" } else { &result.role });
                let auth = session.authorization_header();
                if let Ok(mut g) = token_store.lock() { *g = Some(auth.clone()); }
                if let Some(g) = AUTH_TOKEN.get() { if let Ok(mut t) = g.lock() { *t = Some(auth.clone()); } }
                // 订阅闸门：登录响应里的 entitlement 立即生效。
                // 只靠后台刷新的话，登录后头几秒点刷机会被「未订阅」误拦。
                let ent_on_login = session.entitlement().clone();
                if ent_on_login.is_object() {
                    kun_app::billing_service::sync_gate_from_entitlement(&ent_on_login, true);
                    kun_app::billing_service::persist_entitlement_cache(&ent_on_login);
                }
                let message = result.message.clone();
                let account_for_ui = account.clone();
                let role_for_ui = role.clone();
                let signature_for_ui = signature.clone();
                let ent_for_ui = ent_on_login.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(a) = wa.upgrade() {
                        let g = a.global::<BackendBridge>();
                        g.set_signature_text(if signature_for_ui.is_empty() { "（该用户未设置签名）".into() } else { signature_for_ui.into() });
                        g.set_username_text(account_for_ui.into());
                        g.set_role_text(role_for_ui.clone().into());
                        // 🔴 VIP / 订阅栏显示的是**会员等级**，不是角色。
                        //    旧实现把角色写进这两个字段 → 界面出现「VIP: 开发者」。
                        //    登录响应里没有会员等级，先显示「普通用户」，
                        //    profile 回来后由后台线程用真实等级覆盖。
                        g.set_vip_text("普通用户".into());
                        g.set_expiry_text("从服务器获取".into());
                        g.set_subscription_text("普通用户".into());
                        apply_subscription_entitlement(&a, &ent_for_ui);
                        // 主窗居中到登录窗所在显示器（用户把登录窗拖到副屏的话跟着过去；主窗首次显示还没建 HWND 时回落到主屏）
                        center_window_before_show(&a, wl.upgrade().as_ref().map(|l| l.window()), (920.0, 590.0), WindowFrame::Resizable);
                        a.show().ok();
                    }
                    if let Some(l) = wl.upgrade() {
                        l.set_message(format!("{}，正在进入…", message).into());
                        l.set_message_error(false);
                        l.set_busy(false);
                        l.hide().ok();
                    }
                });
                // ── 启动自动检查更新（Beta 通道）─────────────────────
                // 后台查一次服务端：有新版本弹窗；强制更新只能「更新并退出」。
                // 稍等 1 秒让主窗先画出来，弹窗不盖在登录过渡帧上。
                // （握手会话已缓存，这次检查只剩 1 个 GET 往返，弹窗比旧版早 3–5 秒出现。）
                let weak_update = wa_log.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(1000));
                    check_beta_update_once(weak_update);
                });
                let api_client = transport.0;
                let weak_profile = wa_log.clone();
                let store_profile = store_log.clone();
                std::thread::spawn(move || {
                    let mut api = api_client;
                    api.set_auth_token(&auth);
                    if let Some(info) = profile_fields(&api.get("/api/v2/profile")) {
                        let weak_ui = weak_profile.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(a) = weak_ui.upgrade() {
                                let g = a.global::<BackendBridge>();
                                if !info.signature.is_empty() {
                                    g.set_signature_text(info.signature.into());
                                }
                                if !info.username.is_empty() {
                                    g.set_username_text(info.username.into());
                                }
                                // 角色：developer / admin / user → 开发者 / 管理员 / 普通用户
                                let role = role_display_name(&info.role);
                                if !role.is_empty() {
                                    g.set_role_text(role.into());
                                }
                                // 会员等级：与角色分开，别把「高级会员」写进角色栏。
                                let vip = if info.vip_label.is_empty() {
                                    "普通用户".to_string()
                                } else {
                                    info.vip_label.clone()
                                };
                                g.set_vip_text(vip.clone().into());
                                g.set_subscription_text(vip.into());
                                g.set_expiry_text(info.expiry.into());
                            }
                        });
                        push_log(&weak_profile, &store_profile, "角色及个人资料已刷新", 1);
                    } else {
                        push_log(&weak_profile, &store_profile, "角色暂用登录响应；个人资料刷新失败，稍后可重试", 2);
                    }
                    // profile 里的到期日是旧会员字段，订阅状态以 /subscription/me 为准，
                    // 所以这里再刷一次，用真实权益覆盖（同时预热订阅窗口的套餐价格）。
                    refresh_subscription_async(weak_profile.clone());
                });
            });
        });
    }

    // 工作台 → 重新登录（仍然强制真实登录）
    {
        let weak_login = login.as_weak();
        let weak_app = app.as_weak();
        let clear_token = auth_token.clone();
        app.on_show_login(move || {
            if let Ok(mut g) = clear_token.lock() { *g = None; }
            clear_remembered_credentials(&credentials_path);
            clear_remembered_key(&key_path);
            // 登出同时清掉 login.dat：之前勾过「记住登录凭证」留下的 token 文件若不清，
            // CLI 子进程的登录闸门会以为还登录着（读了新的 subscription 缓存也不该放行）。
            AuthSession::new().logout();
            // 订阅闸门：登出即清空权益与缓存，避免下一个用户继承上一个的订阅。
            kun_app::billing_service::clear_gate_for_logout();
            if let Some(l) = weak_login.upgrade() {
                reset_login_form(&l);
                l.set_message("请重新登录".into());
                center_window_before_show(&l, None, (372.0, 372.0), WindowFrame::Fixed);
                l.show().ok();
            }
            if let Some(a) = weak_app.upgrade() {
                reset_backend_display(&a);
                a.hide().ok();
            }
        });
    }

    // 线上服务器状态（真实 site/info 探测）
    {
        let weak = app.as_weak();
        let base = kun_app::config::client_config::server_url();
        let fetch_base = base.clone();
        std::thread::spawn(move || {
            let ok = fetch_json(&format!("{}/api/v2/site/info", fetch_base.trim_end_matches('/'))).is_some();
            let text = if ok {
                "服务器通信状态：正常".to_string()
            } else {
                "服务器通信状态：异常".to_string()
            };
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(w) = weak.upgrade() {
                    w.global::<BackendBridge>().set_online_text(text.into());
                }
            });
        });
        let display = base
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/')
            .to_string();
        app.global::<BackendBridge>().set_server_text(display.into());
    }

    // 正式版版本号：与 Cargo.toml 保持一致，保留作者后缀。
    app.global::<BackendBridge>().set_version_text(env!("CARGO_PKG_VERSION").into());
    app.global::<BackendBridge>().set_username_text("未登录".into());
    app.global::<BackendBridge>().set_vip_text("".into());

    // 开发期布局预览（仅 debug 构建）：`KUN_UI_PREVIEW=1` 直接进工作台，
    // 跳过真实登录，用来核对布局与菜单。**release 构建里整段被编译掉**，
    // 发布版仍然必须先登录。
    #[cfg(debug_assertions)]
    if std::env::var("KUN_UI_PREVIEW").map(|v| v == "1").unwrap_or(false) {
        let b = app.global::<BackendBridge>();
        // 仅 debug 截图验收：`KUN_UI_PREVIEW_PAGE=AndroidTools` 直接打开指定功能页。
        if let Ok(page) = std::env::var("KUN_UI_PREVIEW_PAGE") {
            let page = page.trim();
            if !page.is_empty() {
                app.set_current_page(page.into());
            }
        }
        // 截图验收用：`KUN_UI_SHOT=1` 换上展示用身份；`KUN_UI_DARK=1` 切深色；
        // `KUN_UI_ACCENT=orange` 临时试主题色；`KUN_UI_NO_EARS=1` 关猫耳朵；
        // `KUN_UI_TITLEBAR=follow|classic` 临时试顶部任务栏配色；`KUN_UI_SETTINGS=1` 打开设置弹层（都不落盘，仅 debug）。
        // `KUN_UI_EDL_DEMO=1`：用合成的 device 快照 + chip-info result 走真实的
        // `edl_job::apply_device_event`（parse_device_readout → DeviceBridge.storage-model），
        // 工作台切到 EDL 后能核对信息网格的「字库」格显示 brandTitle（如「三星 Samsung」）。仅 debug。
        if std::env::var("KUN_UI_EDL_DEMO").map(|v| v == "1").unwrap_or(false) {
            let demo_device = serde_json::json!({
                "type": "device",
                "data": {
                    "brand": "OPLUS",
                    "model": "SM8650 (Snapdragon 8 Gen 3)",
                    "hwid": "000008b000720001",
                    "storageVendor": "SAMSUNG",
                    "storageProduct": "KLUFG8RHHD",
                    "lun0Bytes": 274877906944u64
                }
            });
            edl_job::apply_device_event(&demo_device);
            let demo_chip_info = serde_json::json!({
                "type": "result",
                "data": {
                    "brandTitle": "三星 Samsung",
                    "vendor": "SAMSUNG",
                    "type": "ufs",
                    "product": "KLUDG4UHDB-B2D1",
                    "chipSerial": "5678",
                    "lun0Bytes": 137438953472u64
                }
            });
            edl_job::apply_device_event(&demo_chip_info);
        }
        let shot = std::env::var("KUN_UI_SHOT").map(|v| v == "1").unwrap_or(false);
        b.set_username_text(if shot { "小坤ovo".into() } else { "预览用户".into() });
        // `KUN_UI_SIGNATURE=__none__` 预览「没有个性签名」时的标题栏排布（仅 debug）。
        let preview_signature: String = match std::env::var("KUN_UI_SIGNATURE") {
            Ok(v) if v == "__none__" => String::new(),
            Ok(v) if !v.is_empty() => v,
            _ => {
                if shot { "小坤ovo QQ:2089449185".into() } else { "布局预览（未登录，仅 debug 构建）".into() }
            }
        };
        b.set_signature_text(preview_signature.into());
        b.set_vip_text("预览".into());
        b.set_subscription_text("会员 · 预览".into());
        b.set_expiry_text("2099-12-31".into());
        b.set_role_text(if shot { "开发者".into() } else { "普通用户".into() });
        app.global::<DeviceBridge>().set_ports(ModelRc::new(VecModel::from(
            vec![slint::SharedString::from("COM3"), slint::SharedString::from("COM12")],
        )));
        {
            let theme = app.global::<Theme>();
            if std::env::var("KUN_UI_DARK").map(|v| v == "1").unwrap_or(false) {
                theme.set_dark(true);
            }
            if let Ok(acc) = std::env::var("KUN_UI_ACCENT") {
                if !acc.is_empty() {
                    theme.set_accent_is_custom(false);
                    theme.set_accent_choice(acc.as_str().into());
                }
            }
            if std::env::var("KUN_UI_NO_EARS").map(|v| v == "1").unwrap_or(false) {
                theme.set_cat_ears(false);
            }
            // `KUN_UI_CAT_EARS=1`：预览「顶部栏上方一对猫耳朵」（默认关闭）。
            if std::env::var("KUN_UI_CAT_EARS").map(|v| v == "1").unwrap_or(false) {
                theme.set_cat_ears(true);
            }
            // 2027 新岁：`KUN_UI_NEWYEAR=0` 关掉节日元素（对比标准外观）；
            // `KUN_UI_NEWYEAR_GREETING=1` 预览「新岁启封」问候覆盖层（仅 debug）。
            if std::env::var("KUN_UI_NEWYEAR").map(|v| v == "0" || v == "off").unwrap_or(false) {
                theme.set_newyear(false);
            }
        }
        app.set_newyear_greeting_open(
            std::env::var("KUN_UI_NEWYEAR_GREETING").map(|v| v == "1").unwrap_or(false),
        );
        // 截图验收使用条款弹窗：`KUN_UI_LEGAL=1`（仅 debug；预览默认不弹，避免干扰其他截图）。
        app.set_legal_open(std::env::var("KUN_UI_LEGAL").map(|v| v == "1").unwrap_or(false));
        // 截图验收 ROM 工具箱小窗（2027-01-01 起是独立顶层窗口）：`KUN_UI_ROM_TOOLS=1`；
        // `KUN_UI_ROM_TAB=ofp` 切到 OFP 解包；`KUN_UI_ROM_ADVANCED=1` 展开 Meta 高级选项（仅 debug）。
        if std::env::var("KUN_UI_ROM_TOOLS").map(|v| v == "1").unwrap_or(false) {
            if let Ok(tab) = std::env::var("KUN_UI_ROM_TAB") {
                if !tab.is_empty() {
                    rom_tools_dialog.set_active_tab(tab.into());
                }
            }
            if std::env::var("KUN_UI_ROM_ADVANCED").map(|v| v == "1").unwrap_or(false) {
                rom_tools_dialog.set_advanced_open(true);
            }
            show_rom_tools_dialog_window(&app, &rom_tools_dialog);
        }
        // 截图验收「镜像与 ROM 工具」小窗：`KUN_UI_IMAGE_TOOLS=avb-info|avb-sign|image-ls|xiaomi-ota|oplus-rom|scatter-xml`
        // （仅 debug；直接打开小窗并定位到对应工具）。
        if let Ok(tool) = std::env::var("KUN_UI_IMAGE_TOOLS") {
            let tool = tool.trim().to_string();
            if !tool.is_empty() {
                show_image_tools_dialog_window(&app, &image_tools_dialog, &tool);
            }
        }
        // 截图验收「Payload 提取」小窗（2027-01-01 新增）：`KUN_UI_PAYLOAD=1` 打开窗口；
        // `KUN_UI_PAYLOAD_FILE=<payload.bin>` 跑一次真实 `cli storage payload` 把结果灌进界面
        // （清单是真实解析出来的，不是手写假数据）；`KUN_UI_PAYLOAD_OUT=<目录>` 预填输出目录；
        // `KUN_UI_PAYLOAD_UNCHECK=1` 取消勾选第 3 行用于核对混合勾选态的统计文案（仅 debug）。
        if std::env::var("KUN_UI_PAYLOAD").map(|v| v == "1").unwrap_or(false) {
            show_payload_dialog_window(&app, &payload_dialog);
            if let Ok(out) = std::env::var("KUN_UI_PAYLOAD_OUT") {
                if !out.trim().is_empty() {
                    payload_dialog.global::<ActionBridge>().set_payload_out(out.into());
                }
            }
            if let Ok(file) = std::env::var("KUN_UI_PAYLOAD_FILE") {
                let file = file.trim().to_string();
                if !file.is_empty() {
                    let (status, raw) = dispatch_action(&format!("cli storage payload --file \"{file}\""));
                    if !command_status_failed(&status) {
                        if let Some(m) = storage_tools_ui::parse_payload_manifest(&raw) {
                            {
                                let mut sel = payload_selection().lock().unwrap_or_else(|e| e.into_inner());
                                sel.install(&m.parts);
                                if std::env::var("KUN_UI_PAYLOAD_UNCHECK").map(|v| v == "1").unwrap_or(false) {
                                    sel.toggle(2);
                                }
                            }
                            let g = payload_dialog.global::<ActionBridge>();
                            g.set_payload_file(file.into());
                            g.set_payload_parsed(true);
                            sync_payload_dialog_model(&g);
                            g.set_status(format!("解析完成 · {} 个分区", m.parts.len()).into());
                            g.set_output(storage_tools_ui::payload_manifest_text(&m).into());
                        }
                    } else {
                        payload_dialog.global::<ActionBridge>().set_status("失败".into());
                        payload_dialog.global::<ActionBridge>().set_output(
                            storage_tools_ui::cli_error_message(&raw).unwrap_or(raw).into(),
                        );
                    }
                }
            }
        }
        // 截图验收「Super 合并」小窗（2027-01-01 新增）：`KUN_UI_SUPER_MERGE=1` 打开窗口；
        // `KUN_UI_SM_DIR=<固件目录>` 跑一次真实 `cli storage super-merge --dir … --dry-run` 并灌入报告；
        // `KUN_UI_SM_ADVANCED=1` 展开高级选项（仅 debug）。
        if std::env::var("KUN_UI_SUPER_MERGE").map(|v| v == "1").unwrap_or(false) {
            if std::env::var("KUN_UI_SM_ADVANCED").map(|v| v == "1").unwrap_or(false) {
                super_merge_dialog.set_sm_advanced_open(true);
            }
            show_super_merge_dialog_window(&app, &super_merge_dialog);
            if let Ok(dir) = std::env::var("KUN_UI_SM_DIR") {
                let dir = dir.trim().to_string();
                if !dir.is_empty() {
                    super_merge_dialog.set_sm_dir(dir.clone().into());
                    let (status, raw) =
                        dispatch_action(&format!("cli storage super-merge --dir \"{dir}\" --dry-run"));
                    let g = super_merge_dialog.global::<ActionBridge>();
                    if command_status_failed(&status) {
                        g.set_status("失败".into());
                        g.set_output(storage_tools_ui::cli_error_message(&raw).unwrap_or(raw).into());
                    } else if let Some(report) = storage_tools_ui::super_merge_report(&raw) {
                        g.set_status("预演完成（未写盘）".into());
                        g.set_output(report.into());
                    }
                }
            }
        }
        if std::env::var("KUN_UI_SETTINGS").map(|v| v == "1").unwrap_or(false) {
            app.set_settings_open(true);
        }
        if std::env::var("KUN_UI_UPDATE").map(|v| v == "1").unwrap_or(false) {
            let b = app.global::<BackendBridge>();
            b.set_update_version("1.0.0-beta-20261299.0".into());
            // 截图验收「更新说明超长时可滚动」：`KUN_UI_UPDATE_LONG=1`（仅 debug）。
            let note = if std::env::var("KUN_UI_UPDATE_LONG").map(|v| v == "1").unwrap_or(false) {
                let mut s = String::new();
                for i in 1..=24 {
                    s.push_str(&format!(
                        "· 第 {i} 条更新说明：这是一段用于验证更新弹窗文字滚动效果的较长说明文字，内容超出弹窗可视区域时应能滚动查看。\n"
                    ));
                }
                s
            } else {
                "· 启动后自动检查云端更新\n· 强制更新 → 更新并退出\n· 非强制 → 关闭弹窗不影响使用\n（预览样例，仅本地调试显示）"
                    .to_string()
            };
            b.set_update_note(note.into());
            b.set_update_url("https://kunawa.cn/".into());
            b.set_update_force(
                std::env::var("KUN_UI_UPDATE_FORCE").map(|v| v == "1").unwrap_or(false),
            );
            app.set_update_open(true);
        }
        // 截图验收「检查更新 · 已是最新」结果弹窗：`KUN_UI_UPDATE_LATEST=1`（仅 debug）。
        if std::env::var("KUN_UI_UPDATE_LATEST").map(|v| v == "1").unwrap_or(false) {
            let b = app.global::<BackendBridge>();
            b.set_update_latest(true);
            b.set_update_note("".into());
            b.set_update_message("".into());
            b.set_update_message_error(false);
            app.set_update_open(true);
        }
        // 截图验收应用内自更新进度条：`KUN_UI_UPDATE_PROGRESS=0.42` 强制进下载中状态（仅 debug）。
        // 配合 `KUN_UI_UPDATE=1` 看更新弹窗，配合 `KUN_UI_SETTINGS=1` 看设置窗。
        if let Ok(v) = std::env::var("KUN_UI_UPDATE_PROGRESS") {
            if let Ok(frac) = v.trim().parse::<f32>() {
                let frac = frac.clamp(0.0, 1.0);
                let b = app.global::<BackendBridge>();
                b.set_update_version("1.0.0-beta-20261219.19".into());
                b.set_update_note("· 云端更新带实时进度条（下载 → 校验 → 安装）\n· 下载完成后自动安装并重启\n（预览样例，仅本地调试显示）".into());
                // 保留 KUN_UI_UPDATE_FORCE=1 的组合（强制更新 + 下载中 截图验收），不再无条件置 false。
                b.set_update_force(std::env::var("KUN_UI_UPDATE_FORCE").map(|v| v == "1").unwrap_or(false));
                b.set_update_progress(frac);
                b.set_update_progress_text(format!("正在下载更新包 {:.1} / 19.7 MB", 19.7 * frac).into());
                b.set_update_message("".into());
                b.set_update_message_error(false);
                let g = app.global::<ActionBridge>();
                g.set_status(format!("正在下载更新包 {}% · {:.1} / 19.7 MB", (frac * 100.0).round() as i32, 19.7 * frac).into());
                g.set_progress(frac);
                g.set_progress_text(format!("更新包 {}%", (frac * 100.0).round() as i32).into());
                app.set_settings_status(format!("正在下载更新包 {}% · {:.1} / 19.7 MB", (frac * 100.0).round() as i32, 19.7 * frac).into());
            }
        }
        // 截图验收云端引导下载进度条：`KUN_UI_CLOUD_PROGRESS=0.42` 强制进下载中状态（仅 debug）。
        if let Ok(v) = std::env::var("KUN_UI_CLOUD_PROGRESS") {
            if let Ok(frac) = v.trim().parse::<f32>() {
                let frac = frac.clamp(0.0, 1.0);
                let pct = (frac * 100.0).round() as i32;
                let cb = app.global::<CloudBridge>();
                cb.set_loader_busy(true);
                cb.set_loader_label("联想Y700引导 · Y700 无极骁龙8e5".into());
                cb.set_loader_progress(frac);
                cb.set_loader_progress_text(format!("4/9 · {pct}%").into());
            }
        }
        // 截图验收「正在使用云端引导 → 手动选择引导框置灰禁用」：`KUN_UI_CLOUD_SELECTED=1`（仅 debug）。
        if std::env::var("KUN_UI_CLOUD_SELECTED").map(|v| v == "1").unwrap_or(false) {
            let cb = app.global::<CloudBridge>();
            cb.set_loader_selected("debug/selected".into());
            cb.set_loader_label("欧加 · 8Gen3".into());
        }
        // 截图验收「日志溢出时的滚动条 / 上翻不被吸底拽回」：`KUN_UI_PREVIEW_LOGS=200`（仅 debug）。
        if let Ok(v) = std::env::var("KUN_UI_PREVIEW_LOGS") {
            if let Ok(n) = v.trim().parse::<usize>() {
                if let Some(store) = LOG_STORE.get() {
                    for i in 1..=n.min(2000) {
                        push_log(
                            &app.as_weak(),
                            store,
                            &format!("预览日志 #{i}：检查滚动条数量与吸底行为（内容需要超过一屏才能看出溢出）"),
                            2,
                        );
                    }
                }
            }
        }
        // 截图验收「上翻看历史时新日志到达不把视图拽回底部」：`KUN_UI_PREVIEW_LATE_LOGS=10`
        // 启动 8 秒后补推 10 条日志（仅 debug）。
        if let Ok(v) = std::env::var("KUN_UI_PREVIEW_LATE_LOGS") {
            if let Ok(n) = v.trim().parse::<usize>() {
                if let Some(store) = LOG_STORE.get() {
                    let w = app.as_weak();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_secs(8));
                        for i in 1..=n.min(200) {
                            push_log(
                                &w,
                                store,
                                &format!("延迟日志 #{i}：新日志到达后，上翻中的视图应保持原位"),
                                1,
                            );
                            std::thread::sleep(std::time::Duration::from_millis(120));
                        }
                    });
                }
            }
        }
        // 截图验收「投屏小窗收紧」：`KUN_UI_MIRROR=1` 直接打开 MirrorDialog（仅 debug）。
        // 可选 `KUN_UI_MIRROR_STATE=menu|adv|otg|mode2|error|mirror|shot` 切到各状态看排版。
        if std::env::var("KUN_UI_MIRROR").map(|v| v == "1").unwrap_or(false) {
            let preset_title = "一加 13 · 5A2B3C4D";
            mirror_dialog.set_device_titles(ModelRc::new(VecModel::from(vec![slint::SharedString::from(preset_title)])));
            mirror_dialog.set_device_serials(ModelRc::new(VecModel::from(vec![slint::SharedString::from("5A2B3C4D")])));
            mirror_dialog.set_serial("5A2B3C4D".into());
            mirror_dialog.set_device_label(preset_title.into());
            mirror_dialog.set_device_hint("5A2B3C4D · 一加 13".into());
            mirror_dialog.set_status_text("发现 1 台设备".into());
            match std::env::var("KUN_UI_MIRROR_STATE").unwrap_or_default().as_str() {
                "menu" => {
                    mirror_dialog.set_device_titles(ModelRc::new(VecModel::from(vec![
                        slint::SharedString::from("一加 13 · 5A2B3C4D"),
                        slint::SharedString::from("Xiaomi 15 · 9F7A1C2E"),
                    ])));
                    mirror_dialog.set_device_serials(ModelRc::new(VecModel::from(vec![
                        slint::SharedString::from("5A2B3C4D"),
                        slint::SharedString::from("9F7A1C2E"),
                    ])));
                    mirror_dialog.set_serial("9F7A1C2E".into());
                    mirror_dialog.set_device_label("Xiaomi 15 · 9F7A1C2E".into());
                    mirror_dialog.set_device_menu_open(true);
                    mirror_dialog.set_status_text("发现 2 台设备".into());
                    mirror_dialog.set_device_hint("5A2B3C4D · 一加 13\n9F7A1C2E · Xiaomi 15".into());
                }
                "adv" => { mirror_dialog.set_advanced_open(true); }
                "otg" => {
                    mirror_dialog.set_advanced_open(true);
                    mirror_dialog.set_mode(1);
                }
                "mode2" => {
                    mirror_dialog.set_advanced_open(true);
                    mirror_dialog.set_mode(2);
                }
                "error" => {
                    mirror_dialog.set_mirroring(false);
                    mirror_dialog.set_status_text("投屏启动失败".into());
                    mirror_dialog.set_detail_text("未发现可用的 ADB 设备：5A2B3C4D（unauthorized）\n手机已被识别但未授权：请解锁手机，在「允许 USB 调试吗？」弹窗里点「允许」后重试".into());
                }
                "mirror" => {
                    mirror_dialog.set_mirroring(true);
                    mirror_dialog.set_status_text("投屏已启动".into());
                }
                "shot" => {
                    mirror_dialog.set_mirroring(true);
                    mirror_dialog.set_status_text("截图已保存".into());
                    mirror_dialog.set_detail_text("C:\\Users\\Administrator\\Pictures\\KunClient\\KunShot-20261227-201500.png".into());
                }
                _ => {}
            }
            center_window_before_show(&mirror_dialog, Some(app.window()), (320.0, 224.0), WindowFrame::Resizable);
            let _ = mirror_dialog.show();
        }
        center_window_before_show(&app, None, (920.0, 590.0), WindowFrame::Resizable);
        app.show()?;
        // 调试快照：`KUN_UI_SNAPSHOT=<out.ppm>` 在窗口完成首帧后直接从 Slint
        // 渲染器取像素写入 PPM 并结束进程。用于无桌面/窗口被遮挡时的排版验收，
        // 不依赖系统截屏；release 构建中整段会被编译掉。
        // `KUN_UI_SNAPSHOT_WINDOW=image|rom|payload|super` 改抓独立小窗
        // （ImageToolsDialog / RomToolsDialog / PayloadDialog / SuperMergeDialog）的快照，
        // 配合 KUN_UI_IMAGE_TOOLS / KUN_UI_ROM_TOOLS / KUN_UI_PAYLOAD / KUN_UI_SUPER_MERGE 验收独立窗口排版（2027-01-01）。
        if let Ok(out) = std::env::var("KUN_UI_SNAPSHOT") {
            if !out.is_empty() {
                let snapshot_which = std::env::var("KUN_UI_SNAPSHOT_WINDOW").unwrap_or_default();
                let weak = app.as_weak();
                let weak_rom = rom_tools_dialog.as_weak();
                let weak_image = image_tools_dialog.as_weak();
                let weak_payload = payload_dialog.as_weak();
                let weak_super = super_merge_dialog.as_weak();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(2500));
                    let _ = slint::invoke_from_event_loop(move || {
                        let surface = if snapshot_which == "rom" {
                            weak_rom.upgrade().map(|d| d.window().take_snapshot())
                        } else if snapshot_which == "image" {
                            weak_image.upgrade().map(|d| d.window().take_snapshot())
                        } else if snapshot_which == "payload" {
                            weak_payload.upgrade().map(|d| d.window().take_snapshot())
                        } else if snapshot_which == "super" {
                            weak_super.upgrade().map(|d| d.window().take_snapshot())
                        } else {
                            weak.upgrade().map(|a| a.window().take_snapshot())
                        };
                        match surface {
                            Some(Ok(buf)) => {
                                use std::io::Write as _;
                                let mut file = std::fs::File::create(&out)
                                    .map_err(|e| format!("create {out} failed: {e}"))
                                    .and_then(|mut f| {
                                        let header = format!("P6\n{} {}\n255\n", buf.width(), buf.height());
                                        f.write_all(header.as_bytes()).map_err(|e| e.to_string())?;
                                        for px in buf.as_slice() {
                                            f.write_all(&[px.r, px.g, px.b]).map_err(|e| e.to_string())?;
                                        }
                                        f.flush().map_err(|e| e.to_string())
                                    });
                                if let Err(e) = file {
                                    eprintln!("SNAPSHOT_FAIL {e}");
                                }
                            }
                            Some(Err(e)) => eprintln!("SNAPSHOT_FAIL {e}"),
                            None => eprintln!("SNAPSHOT_FAIL window gone"),
                        }
                        std::process::exit(0);
                    });
                });
            }
        }
        let result = app.run();
        cleanup_runtime_on_exit();
        return result.map_err(|e| {
            eprintln!("界面退出：{e}");
            slint::PlatformError::from(e.to_string())
        });
    }

    // 首屏：只显示登录窗；未登录不能进入工作台。
    app.hide()?;
    let result = login.run();
    // 关窗 / 退出事件循环后的兜底清理（幂等）：覆盖不走自定义关闭按钮的退出路径。
    cleanup_runtime_on_exit();
    result?;
    Ok(())
}

#[cfg(test)]
mod mtk_scatter_tests {
    use super::*;

    /// 真实 scatter 文件：解析出平台/存储 + 分区清单，且镜像路径可定位。
    ///
    /// 这个测试包是 `tmp/mtk_fw`（由 make_mtk_fw.py 生成）；
    /// CI 上没有该目录时自动跳过。
    #[test]
    fn parses_real_scatter_and_fills_rows() {
        let _guard = TEST_STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::path::PathBuf::from(r"E:\flashtool\tmp\mtk_fw");
        if !dir.is_dir() {
            return;
        }
        let scatter = find_mtk_scatter(dir.to_string_lossy().as_ref()).expect("应找到 scatter");
        let info = kun_mtk::scatter::parse_file(&scatter);
        assert!(info.valid, "scatter 应解析成功：{}", info.error_message);
        assert_eq!(info.chip_name, "MT6768");
        assert!(info.partitions.len() >= 5, "应解析出至少 5 个分区");

        // 关键分区必须在，且带镜像路径
        let boot = info.partitions.iter().find(|p| p.name == "boot").expect("缺少 boot");
        assert_eq!(boot.size, 0x2000000, "boot 分区大小应为 32 MiB");
        assert!(boot.absolute_file_path.ends_with("boot.img"));

        // userdata 的 file_name 是 NONE 且 is_download=false —— 不该被默认勾选
        let userdata = info.partitions.iter().find(|p| p.name == "userdata").expect("缺少 userdata");
        assert!(!userdata.is_download, "userdata 默认不应勾选");

        // 铺表：分区名/大小/镜像 都要进表
        if let Some(store) = PARTITIONS.get() {
            store.lock().unwrap().clear();
        } else {
            PARTITIONS.set(Mutex::new(Vec::new())).ok();
        }
        if let Some(luns) = EXPANDED_LUNS.get() {
            luns.lock().unwrap().clear();
        } else {
            EXPANDED_LUNS.set(Mutex::new(Vec::new())).ok();
        }
        let count = apply_scatter_partitions(&info);
        assert!(count >= 5, "应铺入至少 5 行");
        let rows = PARTITIONS.get().unwrap().lock().unwrap();
        let boot_row = rows.iter().find(|r| r.name == "boot").expect("表里缺 boot");
        assert_eq!(boot_row.size_bytes, 0x2000000);
        assert!(boot_row.image.ends_with("boot.img"), "镜像路径应写入：{}", boot_row.image);
        assert!(boot_row.checked, "is_download=true 的分区应默认勾选");
        let ud = rows.iter().find(|r| r.name == "userdata").expect("表里缺 userdata");
        assert!(!ud.checked, "userdata 不应默认勾选");
    }

    /// 目录里没有 scatter 时，find_mtk_scatter 返回 None（调用方据此报错）。
    #[test]
    fn missing_scatter_returns_none() {
        let empty = std::env::temp_dir().join("kun-mtk-empty-test");
        let _ = std::fs::create_dir_all(&empty);
        assert!(find_mtk_scatter(empty.to_string_lossy().as_ref()).is_none());
    }

    #[test]
    fn mt6893_scatter_and_da_are_found_in_nested_oem_package() {
        let dir = std::env::temp_dir().join(format!("kun-mtk-mt6893-pkg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let images = dir.join("images");
        std::fs::create_dir_all(&images).unwrap();

        // 根目录先放一个无关 txt（旧实现会误把它当 scatter）与非 DA 的 preloader。
        std::fs::write(dir.join("readme.txt"), "not a scatter").unwrap();
        std::fs::write(dir.join("preloader_k6893v1_64_k419.bin"), vec![0x55u8; 128]).unwrap();
        std::fs::write(
            images.join("MT6893_Android_scatter.txt"),
            "- platform: MT6893\n\
             - storage: UFS\n\
             \n\
             - partition_index: SYS0\n\
               partition_name: boot\n\
               file_name: boot.img\n\
               is_download: true\n\
               type: NORMAL_ROM\n\
               linear_start_addr: 0x0\n\
               physical_start_addr: 0x0\n\
               partition_size: 0x2000000\n\
               region: UFS_LU0\n",
        )
        .unwrap();
        let mut da = vec![0u8; 0x100];
        da[0x10..0x10 + b"MTK_DOWNLOAD_AGENT".len()].copy_from_slice(b"MTK_DOWNLOAD_AGENT");
        std::fs::write(images.join("MTK_AllInOne_DA.bin"), &da).unwrap();
        std::fs::write(images.join("auth_sv5.auth"), vec![0u8; 16]).unwrap();
        std::fs::write(images.join("preloader_k6893v1_64_k419.bin"), vec![0u8; 16]).unwrap();

        let pkg = discover_mtk_package(dir.to_string_lossy().as_ref());
        let scatter = pkg.scatter.as_ref().expect("应递归找到 scatter");
        assert!(scatter.ends_with("MT6893_Android_scatter.txt"));
        let info = pkg.scatter_info.as_ref().expect("应解析 scatter");
        assert!(info.valid);
        assert_eq!(info.chip_name, "MT6893");
        assert_eq!(info.partitions.len(), 1);
        let found_da = pkg.da.as_ref().expect("应找到真正的 DA，而不是拿任意 .bin 兜底");
        assert!(found_da.ends_with("MTK_AllInOne_DA.bin"));
        assert!(pkg.preloader.as_ref().is_some_and(|p| p.ends_with("preloader_k6893v1_64_k419.bin")));
        assert!(pkg.auth.as_ref().is_some_and(|p| p.ends_with("auth_sv5.auth")));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn non_da_bin_is_not_mistaken_for_da() {
        let dir = std::env::temp_dir().join(format!("kun-mtk-no-da-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("preloader_k6893v1_64_k419.bin"), vec![0u8; 256]).unwrap();
        assert!(find_mtk_da(dir.to_string_lossy().as_ref()).is_none());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 可视化写入作业：只包含勾选行、每行用自己绑定的镜像；缺镜像/保护的进 skipped 并带原因。
    #[test]
    fn checked_write_jobs_use_per_row_images() {
        let _guard = TEST_STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("kun-mtk-write-jobs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let boot_img = dir.join("boot.img");
        std::fs::write(&boot_img, vec![0xAAu8; 1024]).unwrap();

        let rows = PARTITIONS.get_or_init(|| Mutex::new(Vec::new()));
        rows.lock().unwrap().clear();
        {
            let mut r = rows.lock().unwrap();
            r.push(PartitionEntry {
                name: "boot".into(),
                image: "boot.img".into(), // 相对文件名，按资料目录解析
                size_bytes: 4096,
                checked: true,
                guarded: false,
                has_gpt: true,
                lun: 0,
            });
            r.push(PartitionEntry {
                name: "system".into(),
                image: String::new(), // 没选镜像 → skipped
                size_bytes: 8192,
                checked: true,
                guarded: false,
                has_gpt: true,
                lun: 0,
            });
            r.push(PartitionEntry {
                name: "userdata".into(),
                image: "userdata.img".into(),
                size_bytes: 8192,
                checked: false, // 未勾选 → 不处理
                guarded: false,
                has_gpt: true,
                lun: 0,
            });
        }
        let map = MTK_MAP.get_or_init(|| Mutex::new(HashMap::new()));
        {
            let mut m = map.lock().unwrap();
            m.clear();
            m.insert("boot".into(), (0x1000, "UFS_LU0".into()));
            m.insert("system".into(), (0x2000, "UFS_LU0".into()));
            m.insert("userdata".into(), (0x4000, "UFS_LU0".into()));
        }

        let (jobs, skipped) = mtk_checked_write_jobs(dir.to_string_lossy().as_ref());
        assert_eq!(jobs.len(), 1, "只应写入勾选且镜像存在的 boot");
        assert_eq!(jobs[0]["name"], "boot");
        assert_eq!(jobs[0]["addr"], 0x1000);
        assert_eq!(jobs[0]["size"], 4096);
        assert_eq!(jobs[0]["region"], "UFS_LU0");
        assert!(jobs[0]["file_path"].as_str().unwrap().ends_with("boot.img"));
        assert!(skipped.iter().any(|s| s.contains("system") && s.contains("缺少镜像")), "缺镜像必须说明原因：{skipped:?}");
        assert!(!jobs.iter().any(|j| j["name"] == "userdata"), "未勾选行不能进作业");

        rows.lock().unwrap().clear();
        map.lock().unwrap().clear();
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod xiaomi_flash_tests {
    use super::*;

    /// 小米 flash_all.bat 的真实行形态：分区 + 镜像，含 rem 注释、
    /// %%i 循环变量行、`fastboot flashing lock` 等非分区命令。
    #[test]
    fn parses_flash_all_bat_lines() {
        let script = "@echo off\r\n\
            rem 小米线刷脚本\r\n\
            set /a MODULE_NAME=\r\n\
            fastboot flash boot boot.img\r\n\
            FASTBOOT FLASH system system.img\r\n\
            fastboot flash vendor vendor.img\r\n\
            fastboot flashing lock\r\n\
            fastboot flash cust cust.img\r\n\
            for %%i in (a b) do fastboot flash slot%%i slot.img\r\n";
        let rows = parse_fastboot_flash_lines(script);
        let names: Vec<&str> = rows.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(names, vec!["boot", "system", "vendor", "cust"]);
        // 镜像名只取文件名部分（%%i 变量行整条被跳过）
        assert_eq!(rows[0].1, "boot.img");
        assert_eq!(rows[3].1, "cust.img");
        // %%i 循环行必须跳过（否则分区名会变成 slot%%i）
        assert!(!names.iter().any(|n| n.contains("%%")));
        // flashing lock 不是分区行
        assert!(!names.iter().any(|n| n.eq_ignore_ascii_case("flashing")));
    }

    #[test]
    fn ignores_non_flash_commands() {
        let rows = parse_fastboot_flash_lines("fastboot devices\r\nfastboot erase boot\r\nfastboot flash boot boot.img\r\n");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "boot");
    }

    /// 真实小米包目录：两个 flash_all 脚本 → 分区 + 镜像路径 + 大小。
    #[test]
    fn parses_real_xiaomi_package_directory() {
        let dir = std::path::PathBuf::from(r"E:\flashtool\tmp\xiaomi_flash");
        if !dir.is_dir() {
            // 测试包不存在时跳过（CI 环境没有该目录）
            return;
        }
        let mut rows: Vec<(String, String, u64)> = Vec::new();
        for entry in std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()) {
            let path = entry.path();
            let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            if !(name.starts_with("flash_all") && name.ends_with(".bat")) || !path.is_file() {
                continue;
            }
            let body = std::fs::read_to_string(&path).unwrap();
            for (part, image) in parse_fastboot_flash_lines(&body) {
                let image_path = dir.join(&image);
                let size = std::fs::metadata(&image_path).map(|m| m.len()).unwrap_or(0);
                rows.push((part, image_path.to_string_lossy().into_owned(), size));
            }
        }
        // flash_all.bat 有 boot/system/vendor/cust 四条，lock 脚本重复 boot。
        assert!(rows.len() >= 4, "应至少解析出 4 条 flash 命令，实际 {}", rows.len());
        let boot = rows.iter().find(|(p, _, _)| p == "boot").expect("缺少 boot 分区");
        assert!(boot.1.ends_with("boot.img"), "boot 镜像路径不对：{}", boot.1);
        assert!(boot.2 > 0, "boot.img 应读到非零大小");
        // 镜像必须真实存在（点了「写分区」才有文件可刷）
        assert!(std::path::Path::new(&boot.1).is_file());
    }

    /// 小米官方 flash_all.bat 的真实写法：`fastboot %* flash <分区> %~dp0images\镜像.img`。
    /// 旧解析只认行首 `fastboot flash `，真包一条都解析不出来（分区表空 → 用户只能看着
    /// 「目录里没有可解析的 flash_all*.bat」）。
    #[test]
    fn parses_xiaomi_official_bat_with_percent_star_and_dp0() {
        let script = "@echo off\r\n\
            fastboot %* getvar product 2>&1 | findstr /r /c:\"^product: *marble\" || echo Missmatching image and device\r\n\
            fastboot %* flash crclist %~dp0images\\crclist.txt || @echo \"Flash crclist error\" && exit /B 1\r\n\
            fastboot %* flash boot %~dp0images\\boot.img || @echo \"Flash boot error\" && exit /B 1\r\n\
            fastboot -s SER123 flash \"vendor_boot\" \"images/vendor_boot.img\"\r\n\
            fastboot %* erase userdata\r\n\
            for %%i in (a b) do fastboot %* flash slot%%i slot.img\r\n";
        let rows = parse_fastboot_flash_lines(script);
        let names: Vec<&str> = rows.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(names, vec!["crclist", "boot", "vendor_boot"], "{rows:?}");
        assert_eq!(rows[1].1, "%~dp0images\\boot.img");
        assert_eq!(rows[2].1, "images/vendor_boot.img");

        // 镜像地址解析：%~dp0 / Windows 反斜杠 / 引号都还原成包目录下的真实文件
        let dir = Path::new(r"D:\miui_marble");
        assert_eq!(resolve_fastboot_image_path(dir, &rows[1].1), dir.join("images").join("boot.img"));
        assert_eq!(
            resolve_fastboot_image_path(dir, "\"images\\vendor_boot.img\""),
            dir.join("images").join("vendor_boot.img")
        );
        assert_eq!(resolve_fastboot_image_path(dir, "boot.img"), dir.join("boot.img"));
    }

    /// 目录里没有 XML / bat 时：自动识别 .img 镜像 → 文件名去扩展名当分区名。
    #[test]
    fn scan_fastboot_images_maps_img_files_to_partitions() {
        let root = std::env::temp_dir().join(format!("kun-fb-scan-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let images = root.join("images");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(root.join("boot.img"), vec![0u8; 8]).unwrap();
        std::fs::write(root.join("vbmeta.IMG"), vec![0u8; 4]).unwrap(); // 大写后缀也认
        std::fs::write(images.join("init_boot.img"), vec![0u8; 6]).unwrap();
        std::fs::write(images.join("vendor_boot.img"), vec![0u8; 6]).unwrap();
        std::fs::write(images.join("boot.img"), vec![0u8; 2]).unwrap(); // 与根目录重名：根目录优先
        std::fs::write(images.join("empty.img"), Vec::<u8>::new()).unwrap(); // 0 字节：跳过
        std::fs::write(images.join(".hidden.img"), vec![0u8; 4]).unwrap(); // 隐藏文件：跳过
        std::fs::write(images.join("readme.txt"), b"x").unwrap(); // 非 img：跳过

        let rows = scan_fastboot_images(&root);
        let names: Vec<&str> = rows.iter().map(|(n, _, _)| n.as_str()).collect();
        assert_eq!(names, vec!["boot", "init_boot", "vbmeta", "vendor_boot"], "{rows:?}");
        let boot = rows.iter().find(|(n, _, _)| n == "boot").unwrap();
        assert_eq!(boot.2, 8, "同名分区应取根目录那份（8 字节，不是 images 里的 2 字节）");
        assert!(Path::new(&boot.1).parent().unwrap() == root, "boot 应指向包根：{}", boot.1);
        let init_boot = rows.iter().find(|(n, _, _)| n == "init_boot").unwrap();
        assert!(Path::new(&init_boot.1).parent().unwrap().ends_with("images"));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 官方 tgz 解压后多套一层外壳目录（根目录只有一个子目录）时自动下钻一层。
    #[test]
    fn scan_fastboot_images_descends_into_single_wrapper_dir() {
        let root = std::env::temp_dir().join(format!("kun-fb-wrap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let images = root.join("miui_marble").join("images");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("system.img"), vec![0u8; 16]).unwrap();
        let rows = scan_fastboot_images(&root);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].0, "system");
        assert_eq!(rows[0].2, 16);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 分包：`images/` 之外还有平级子目录（如 `全分区/`）、甚至再嵌套一层 —— 都要扫到。
    #[test]
    fn scan_fastboot_images_merges_split_subdirectories() {
        let root = std::env::temp_dir().join(format!("kun-fb-split-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let images = root.join("images");
        let split = root.join("全分区");
        let nested = split.join("extra");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(images.join("boot.img"), vec![0u8; 8]).unwrap();
        // 浅层优先：images/boot.img 已经占了 boot，这里的同名镜像不能覆盖它
        std::fs::write(split.join("boot.img"), vec![0u8; 4]).unwrap();
        std::fs::write(split.join("vbmeta.img"), vec![0u8; 6]).unwrap();
        std::fs::write(nested.join("system.img"), vec![0u8; 10]).unwrap();
        let rows = scan_fastboot_images(&root);
        let names: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert!(names.contains(&"boot"), "{names:?}");
        assert!(names.contains(&"vbmeta"), "{names:?}");
        assert!(names.contains(&"system"), "{names:?}");
        let boot = rows.iter().find(|r| r.0 == "boot").unwrap();
        assert_eq!(boot.2, 8, "同名分区应保留 images/ 这份（浅层优先）");
        assert!(boot.1.replace('\\', "/").ends_with("images/boot.img"), "{}", boot.1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 端到端：只有 .img 的 fastboot 包（没有 XML / bat）→ 自动识别并铺分区表。
    #[test]
    fn fb_package_without_xml_or_bat_falls_back_to_img_scan() {
        let _guard = TEST_STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("kun-fb-pkg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let images = root.join("images");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("boot.img"), vec![0u8; 12]).unwrap();
        std::fs::write(images.join("init_boot.img"), vec![0u8; 10]).unwrap();
        std::fs::write(images.join("dtbo.img"), vec![0u8; 9]).unwrap();
        if let Some(store) = PARTITIONS.get() {
            store.lock().unwrap().clear();
        } else {
            PARTITIONS.set(Mutex::new(Vec::new())).ok();
        }

        let (status, detail) = fb_parse_fastboot_package(&root.to_string_lossy(), &XiaomiFlashOptions::default(), &|_, _| {});
        assert_eq!(status, "小米线刷：已识别镜像", "{detail}");
        assert!(detail.contains("3 个 .img"), "{detail}");
        let rows = PARTITIONS.get().unwrap().lock().unwrap();
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["boot", "dtbo", "init_boot"], "{names:?}");
        for r in rows.iter() {
            assert!(Path::new(&r.image).is_file(), "镜像路径必须真实存在：{}", r.image);
            assert!(r.size_bytes > 0);
            assert!(!r.checked, "默认不勾选，由用户确认后再刷");
        }
        drop(rows);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 真实小米线刷包形态：flash_all.bat（`fastboot %* flash … %~dp0images\…`）+ images/。
    /// bat 行先铺（带脚本路径），img 扫描只补脚本没列到的分区，且不产生重复行。
    #[test]
    fn fb_package_with_bat_and_images_merges_without_duplicates() {
        let _guard = TEST_STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("kun-fb-bat-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let images = root.join("images");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("boot.img"), vec![0u8; 12]).unwrap();
        std::fs::write(images.join("system.img"), vec![0u8; 20]).unwrap();
        std::fs::write(images.join("vendor.img"), vec![0u8; 8]).unwrap();
        let bat = "@echo off\r\n\
            fastboot %* flash boot %~dp0images\\boot.img || @echo fail\r\n\
            fastboot %* flash system %~dp0images\\system.img || @echo fail\r\n";
        std::fs::write(root.join("flash_all.bat"), bat).unwrap();
        std::fs::write(root.join("flash_all_lock.bat"), "fastboot %* flash boot %~dp0images\\boot.img\r\n").unwrap();
        if let Some(store) = PARTITIONS.get() {
            store.lock().unwrap().clear();
        } else {
            PARTITIONS.set(Mutex::new(Vec::new())).ok();
        }

        let (status, detail) = fb_parse_fastboot_package(&root.to_string_lossy(), &XiaomiFlashOptions::default(), &|_, _| {});
        assert_eq!(status, "小米线刷：脚本解析完成", "{detail}");
        let rows = PARTITIONS.get().unwrap().lock().unwrap();
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        // lock 脚本重复的 boot 去重；vendor 不在 bat 里，由 .img 扫描补进来
        assert_eq!(names, vec!["boot", "system", "vendor"], "{names:?} / {detail}");
        assert!(Path::new(&rows[0].image).ends_with(Path::new("images").join("boot.img")), "{}", rows[0].image);
        assert_eq!(rows[0].size_bytes, 12);
        assert_eq!(rows[1].size_bytes, 20);
        assert_eq!(rows[2].size_bytes, 8);
        drop(rows);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// FastbootD（FBD 模式）：选镜像目录 → 直接按目录里的 .img 铺表（用户 2026-12-20 反馈
    /// 「fastbootd 也得目录里面 img 文件」）；分包平级目录也要扫到。
    #[test]
    fn fbd_package_scans_img_files_from_directory() {
        let _guard = TEST_STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("kun-fbd-pkg-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let images = root.join("images");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("system.img"), vec![0u8; 14]).unwrap();
        std::fs::write(images.join("vendor.img"), vec![0u8; 10]).unwrap();
        std::fs::write(images.join("boot.img"), vec![0u8; 8]).unwrap();
        // 分包平级目录也要扫到
        std::fs::write(root.join("vbmeta.img"), vec![0u8; 6]).unwrap();
        if let Some(store) = PARTITIONS.get() {
            store.lock().unwrap().clear();
        } else {
            PARTITIONS.set(Mutex::new(Vec::new())).ok();
        }

        let (status, detail) = fbd_parse_package(&root.to_string_lossy(), &|_, _| {});
        assert_eq!(status, "FastbootD：已识别镜像", "{detail}");
        assert!(detail.contains("4 个 .img"), "{detail}");
        let rows = PARTITIONS.get().unwrap().lock().unwrap();
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, vec!["boot", "system", "vbmeta", "vendor"], "{names:?}");
        for r in rows.iter() {
            assert!(Path::new(&r.image).is_file(), "镜像路径必须真实存在：{}", r.image);
            assert!(r.size_bytes > 0);
        }
        drop(rows);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// FastbootD：目录里只有 payload.bin（OTA 还没解包）时给出明确提示，而不是铺一张空表。
    #[test]
    fn fbd_package_with_only_payload_bin_explains() {
        let root = std::env::temp_dir().join(format!("kun-fbd-payload-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("payload.bin"), vec![0u8; 4]).unwrap();
        let (status, detail) = fbd_parse_package(&root.to_string_lossy(), &|_, _| {});
        assert_eq!(status, "FastbootD：没有可解析镜像", "{detail}");
        assert!(detail.contains("payload.bin"), "{detail}");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 脚本清洗：保留刷写 / 切槽 / 重启，去掉机型校验、防回滚、crclist 校验和 || 失败中止守卫。
    #[test]
    fn strip_xiaomi_script_checks_keeps_flash_slot_reboot() {
        let script = "@echo off\r\n\
            rem 小米线刷脚本\r\n\
            fastboot %* getvar product 2>&1 | findstr /r /c:\"^product: *marble\" || echo Missmatching image and device\r\n\
            fastboot %* getvar anti 2>&1 | findstr /r /c:\"anti: 1\" || echo Anti rollback error\r\n\
            fastboot %* flash crclist %~dp0images\\crclist.txt || @echo \"Flash crclist error\" && exit /B 1\r\n\
            fastboot %* flash sparsecrclist %~dp0images\\sparsecrclist.txt || @echo \"Flash sparsecrclist error\" && exit /B 1\r\n\
            fastboot %* flash boot %~dp0images\\boot.img || @echo \"Flash boot error\" && exit /B 1\r\n\
            fastboot %* flash super %~dp0images\\super.img || @echo \"Flash super error\" && exit /B 1\r\n\
            fastboot %* erase userdata\r\n\
            fastboot %* set_active a\r\n\
            fastboot %* reboot\r\n";
        let r = strip_xiaomi_script_checks(script);
        assert_eq!(r.removed_checks, 4, "应清掉 2 行 getvar + 2 行 crc 校验：{:?}", r.samples);
        assert_eq!(r.removed_guards, 2, "boot / super 两行的 || 失败中止应被截掉");
        let out = r.text;
        assert!(out.contains("fastboot %* flash boot %~dp0images\\boot.img\r\n"), "{out}");
        assert!(out.contains("fastboot %* flash super %~dp0images\\super.img\r\n"), "{out}");
        assert!(out.contains("fastboot %* erase userdata\r\n"), "{out}");
        assert!(out.contains("fastboot %* set_active a\r\n"), "{out}");
        assert!(out.contains("fastboot %* reboot\r\n"), "{out}");
        assert!(!out.contains("getvar"), "{out}");
        assert!(!out.contains("findstr"), "{out}");
        assert!(!out.contains("crclist"), "{out}");
        assert!(!out.contains("exit /B"), "{out}");
        assert!(!out.contains("||"), "{out}");
        let rows = parse_fastboot_flash_lines(&out);
        let names: Vec<&str> = rows.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(names, vec!["boot", "super"], "{rows:?}");
        assert_eq!(extract_xiaomi_set_active(&out).as_deref(), Some("a"));
    }

    /// 刷写后动作顺序：切槽 → 回锁 → 自动重启；只勾一项时只发对应命令。
    #[test]
    fn fastboot_post_commands_order_and_args() {
        let cmds = fastboot_post_commands(true, true, Some("b"));
        assert_eq!(cmds.len(), 3, "{cmds:?}");
        assert_eq!(cmds[0].1, vec!["--set-active", "b"]);
        assert_eq!(cmds[1].1, vec!["flashing", "lock"]);
        assert_eq!(cmds[2].1, vec!["reboot"]);
        let only_reboot = fastboot_post_commands(false, true, None);
        assert_eq!(only_reboot.len(), 1);
        assert_eq!(only_reboot[0].1, vec!["reboot"]);
        assert!(fastboot_post_commands(false, false, None).is_empty());
    }

    /// 勾选项如何选脚本：
    ///   默认全刷 → flash_all.bat；保数据 → flash_all_except_data_storage.bat；
    ///   回锁 → flash_all_lock.bat；清除检测代码 → 过滤 crclist / getvar / || exit 守卫。
    #[test]
    fn fb_package_honors_keep_data_relock_and_strip_checks() {
        let _guard = TEST_STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("kun-fb-opt-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let images = root.join("images");
        std::fs::create_dir_all(&images).unwrap();
        for (name, len) in [
            ("boot.img", 12usize),
            ("system.img", 20),
            ("userdata.img", 16),
            ("vendor.img", 8),
            ("crclist.txt", 4),
            ("sparsecrclist.txt", 4),
        ] {
            std::fs::write(images.join(name), vec![0u8; len]).unwrap();
        }
        let full = "@echo off\r\n\
            fastboot %* getvar product 2>&1 | findstr /r /c:\"^product: *marble\" || echo Missmatching image and device\r\n\
            fastboot %* flash crclist %~dp0images\\crclist.txt || @echo \"crclist error\" && exit /B 1\r\n\
            fastboot %* flash sparsecrclist %~dp0images\\sparsecrclist.txt || @echo \"sparsecrclist error\" && exit /B 1\r\n\
            fastboot %* flash boot %~dp0images\\boot.img || @echo \"boot error\" && exit /B 1\r\n\
            fastboot %* flash system %~dp0images\\system.img || @echo \"system error\" && exit /B 1\r\n\
            fastboot %* flash userdata %~dp0images\\userdata.img || @echo \"userdata error\" && exit /B 1\r\n\
            fastboot %* set_active b\r\n\
            fastboot %* reboot\r\n";
        std::fs::write(root.join("flash_all.bat"), full).unwrap();
        std::fs::write(
            root.join("flash_all_except_data_storage.bat"),
            "fastboot %* flash boot %~dp0images\\boot.img\r\nfastboot %* flash system %~dp0images\\system.img\r\n",
        )
        .unwrap();
        std::fs::write(
            root.join("flash_all_lock.bat"),
            "fastboot %* flash boot %~dp0images\\boot.img\r\nfastboot %* flash system %~dp0images\\system.img\r\nfastboot %* flash userdata %~dp0images\\userdata.img\r\n",
        )
        .unwrap();
        if let Some(store) = PARTITIONS.get() {
            store.lock().unwrap().clear();
        } else {
            PARTITIONS.set(Mutex::new(Vec::new())).ok();
        }
        let dir = root.to_string_lossy().into_owned();

        // ① 默认（全刷 + 清除检测代码）：不出现 crclist / sparsecrclist，切槽记到 b。
        let (status, detail) = fb_parse_fastboot_package(&dir, &XiaomiFlashOptions::default(), &|_, _| {});
        assert_eq!(status, "小米线刷：脚本解析完成", "{detail}");
        assert!(detail.contains("flash_all.bat") && detail.contains("已清除检测代码"), "{detail}");
        {
            let rows = PARTITIONS.get().unwrap().lock().unwrap();
            let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
            assert!(names.contains(&"boot") && names.contains(&"system") && names.contains(&"userdata"), "{names:?}");
            assert!(!names.iter().any(|n| n.contains("crc")), "清除检测代码后不应有 crclist 行：{names:?}");
        }
        assert_eq!(
            XIAOMI_SCRIPT_SLOT.get().unwrap().lock().unwrap().clone().as_deref(),
            Some("b"),
            "脚本里的 set_active b 必须被识别并在刷完后切槽"
        );

        // ② 关闭「清除检测代码」：原始脚本里的 crclist / sparsecrclist 会留在分区表。
        let opts_raw = XiaomiFlashOptions { relock: false, keep_data: false, strip_checks: false };
        let (status, detail) = fb_parse_fastboot_package(&dir, &opts_raw, &|_, _| {});
        assert_eq!(status, "小米线刷：脚本解析完成", "{detail}");
        assert!(detail.contains("未清除检测代码"), "{detail}");
        {
            let rows = PARTITIONS.get().unwrap().lock().unwrap();
            let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
            assert!(names.iter().any(|n| *n == "crclist"), "{names:?}");
            assert!(names.iter().any(|n| *n == "sparsecrclist"), "{names:?}");
        }

        // ③ 保数据：改选 flash_all_except_data_storage.bat，且 img 兜底也不会把 userdata 补回来。
        let opts_keep = XiaomiFlashOptions { relock: false, keep_data: true, strip_checks: true };
        let (status, detail) = fb_parse_fastboot_package(&dir, &opts_keep, &|_, _| {});
        assert_eq!(status, "小米线刷：脚本解析完成", "{detail}");
        assert!(detail.contains("flash_all_except_data_storage.bat"), "{detail}");
        assert!(detail.contains("保数据模式"), "{detail}");
        {
            let rows = PARTITIONS.get().unwrap().lock().unwrap();
            let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
            assert!(names.contains(&"boot") && names.contains(&"system"), "{names:?}");
            assert!(!names.iter().any(|n| *n == "userdata" || *n == "metadata"), "保数据不能出现 userdata：{names:?}");
        }

        // ④ 回锁：改选 flash_all_lock.bat，并在详情里写明刷写完成后回锁。
        let opts_relock = XiaomiFlashOptions { relock: true, keep_data: false, strip_checks: true };
        let (status, detail) = fb_parse_fastboot_package(&dir, &opts_relock, &|_, _| {});
        assert_eq!(status, "小米线刷：脚本解析完成", "{detail}");
        assert!(detail.contains("flash_all_lock.bat") && detail.contains("回锁"), "{detail}");
        assert!(XIAOMI_SCRIPT_SLOT.get().unwrap().lock().unwrap().is_none(), "lock 脚本没有 set_active 时应清空切槽");

        // ⑤ 保数据但包内没有保数据脚本：明确报错，不能偷偷回退全刷。
        let _ = std::fs::remove_file(root.join("flash_all_except_data_storage.bat"));
        let (status, detail) = fb_parse_fastboot_package(&dir, &opts_keep, &|_, _| {});
        assert_eq!(status, "小米线刷：缺少保数据脚本", "{detail}");
        assert!(detail.contains("flash_all_except_data_storage.bat"), "{detail}");

        drop(_guard);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod reboot_tests {
    use super::*;
    use kun_app::external_tools::ToolOutput;
    use std::sync::{Arc, Mutex};

    type Call = (String, Vec<String>);

    fn recorder() -> (Arc<Mutex<Vec<Call>>>, impl FnMut(&Path, &[&str]) -> Result<ToolOutput, String>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let c = Arc::clone(&calls);
        (
            calls,
            move |exe: &Path, args: &[&str]| {
                c.lock().unwrap().push((
                    exe.to_string_lossy().into_owned(),
                    args.iter().map(|s| s.to_string()).collect::<Vec<String>>(),
                ));
                Ok(ToolOutput { ok: true, ..Default::default() })
            },
        )
    }

    #[test]
    fn reboot_args_cover_all_five_targets() {
        assert_eq!(reboot_adb_args("SYSTEM"), vec!["reboot"]);
        assert_eq!(reboot_adb_args("FASTBOOT"), vec!["reboot", "bootloader"]);
        assert_eq!(reboot_adb_args("FASTBOOTD"), vec!["reboot", "fastboot"]);
        assert_eq!(reboot_adb_args("REC"), vec!["reboot", "recovery"]);
        assert_eq!(reboot_adb_args("EDL"), vec!["reboot", "edl"]);
        assert_eq!(reboot_fastboot_args("FASTBOOT"), vec!["reboot-bootloader"]);
        assert_eq!(reboot_fastboot_args("EDL"), vec!["oem", "edl"]);
    }

    /// 核心回归：即使没有探测到设备，也必须先调 adb，失败再调 fastboot。
    #[test]
    fn reboot_always_invokes_adb_then_fastboot_fallback() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let c = Arc::clone(&calls);
        let (status, output) = reboot_chain_with(
            "EDL",
            Path::new("adb.exe"),
            Path::new("fastboot.exe"),
            None, // 模拟"没有在线设备"
            |exe, args| {
                c.lock().unwrap().push((
                    exe.to_string_lossy().into_owned(),
                    args.iter().map(|s| s.to_string()).collect::<Vec<String>>(),
                ));
                if exe.to_string_lossy().contains("adb") {
                    Ok(ToolOutput {
                        ok: false,
                        status: Some(1),
                        stdout: "error: no devices/emulators found".into(),
                        ..Default::default()
                    })
                } else {
                    Ok(ToolOutput { ok: true, stdout: "OK".into(), ..Default::default() })
                }
            },
        );
        assert!(status.contains("ADB 没有成功"), "status={status}");
        assert!(status.contains("已发送重启指令"), "status={status}");
        assert!(!status.contains("fastboot"), "用户日志里不应出现 fastboot 字样：status={status}");
        assert!(output.contains("OK"));
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.len(), 2, "必须真的调用两个工具：{recorded:?}");
        assert_eq!(recorded[0].0, "adb.exe");
        assert_eq!(recorded[0].1, vec!["reboot", "edl"]);
        assert_eq!(recorded[1].0, "fastboot.exe");
        assert_eq!(recorded[1].1, vec!["oem", "edl"]);
    }

    #[test]
    fn reboot_adb_success_skips_fastboot_and_uses_serial() {
        let (calls, run) = recorder();
        let (status, _) = reboot_chain_with(
            "REC",
            Path::new("adb.exe"),
            Path::new("fastboot.exe"),
            Some("SER123"),
            run,
        );
        assert_eq!(status, "已发送重启指令");
        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.len(), 1, "adb 成功后不应再调 fastboot");
        assert_eq!(recorded[0].1, vec!["-s", "SER123", "reboot", "recovery"]);
    }
}

#[cfg(test)]
mod partition_table_tests {
    use super::*;

    #[test]
    fn protected_names_follow_cpp_policy() {
        assert!(is_protected_partition("persist"));
        assert!(is_protected_partition("MODEMST1_A"));
        assert!(is_protected_partition("oplusstanvbk_b"));
        assert!(!is_protected_partition("boot_a"));
        assert!(!is_protected_partition("userdata"));
    }

    #[test]
    fn gpt_event_fills_partition_rows() {
        let _guard = TEST_STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 同一个测试进程里其它用例可能已经初始化过 OnceLock：先清空再断言，
        // 否则 PARTITIONS.set() 返回 Err，旧行残留会让 len 变成 6。
        if let Some(store) = PARTITIONS.get() {
            store.lock().unwrap().clear();
        } else {
            PARTITIONS.set(Mutex::new(Vec::new())).ok();
        }
        if let Some(luns) = EXPANDED_LUNS.get() {
            luns.lock().unwrap().clear();
        } else {
            EXPANDED_LUNS.set(Mutex::new(Vec::new())).ok();
        }
        if let Some(xml) = SELECTED_XML.get() {
            xml.lock().unwrap().clear();
        } else {
            SELECTED_XML.set(Mutex::new(Vec::new())).ok();
        }
        let items = vec![
            json!({"name": "boot_a", "firstLba": 1024, "lastLba": 2047, "lun": 0}),
            json!({"name": "persist", "firstLba": 2048, "lastLba": 3071, "lun": 0}),
        ];
        let count = apply_gpt_partitions(0, 4096, &items, None);
        assert_eq!(count, 2);
        let rows = PARTITIONS.get().unwrap().lock().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "boot_a");
        assert_eq!(rows[0].size_bytes, 1024 * 4096);
        assert_eq!(rows[1].name, "persist");
        assert_eq!(rows[1].size_bytes, 1024 * 4096);
        assert!(rows[0].image.is_empty());
    }

    /// 2026-12-20：CLI 读完所有 LUN 后发的 gptAll 汇总事件 —— 一条事件把多个 LUN
    /// 一起合并进 PARTITIONS；重放同一份数据（兜底 fallback）必须幂等、不重复不丢行。
    #[test]
    fn gpt_all_report_merges_all_luns_idempotently() {
        let _guard = TEST_STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(store) = PARTITIONS.get() {
            store.lock().unwrap().clear();
        } else {
            PARTITIONS.set(Mutex::new(Vec::new())).ok();
        }
        if let Some(xml) = SELECTED_XML.get() {
            xml.lock().unwrap().clear();
        } else {
            SELECTED_XML.set(Mutex::new(Vec::new())).ok();
        }
        let report = json!({
            "sectorSize": 4096,
            "luns": [
                { "lun": 0, "partitions": [
                    {"name": "boot_a", "firstLba": 0, "lastLba": 9},
                    {"name": "system_a", "firstLba": 10, "lastLba": 19}
                ]},
                { "lun": 4, "partitions": [
                    {"name": "oplusreserve1", "firstLba": 0, "lastLba": 0}
                ]},
                { "lun": 6, "partitions": [] }
            ]
        });
        let luns = parse_gpt_report(&report);
        assert_eq!(luns.len(), 3);
        assert_eq!(apply_gpt_luns(&luns, None), 3);
        {
            let rows = PARTITIONS.get().unwrap().lock().unwrap();
            assert_eq!(rows.len(), 3);
            assert!(rows.iter().all(|r| r.has_gpt));
            assert_eq!(rows.iter().filter(|r| r.lun == 4).count(), 1);
            assert_eq!(rows.iter().find(|r| r.name == "system_a").unwrap().size_bytes, 10 * 4096);
        }
        // 兜底重放（同一份文件再来一次）不能翻倍
        assert_eq!(apply_gpt_luns(&luns, None), 3);
        assert_eq!(PARTITIONS.get().unwrap().lock().unwrap().len(), 3);
        // 逐 LUN 的 gpt 事件先到、gptAll 后到（真实顺序）也只保留一份
        let single = vec![json!({"name": "boot_a", "firstLba": 0, "lastLba": 9})];
        assert_eq!(apply_gpt_partitions(0, 4096, &single, None), 1);
        assert_eq!(PARTITIONS.get().unwrap().lock().unwrap().len(), 2);
        assert_eq!(apply_gpt_luns(&luns, None), 3);
        assert_eq!(PARTITIONS.get().unwrap().lock().unwrap().len(), 3);
    }

    /// 分区表顺序（用户反馈「排序有点怪」）：不管事件/JSON 里的 LUN 和条目先后怎么乱，
    /// 铺出来的行都要按 LUN0 → LUN7 排，同一 LUN 内按起始扇区排；重新读一遍也不能乱。
    #[test]
    fn gpt_rows_sorted_by_lun_then_first_lba() {
        let _guard = TEST_STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(store) = PARTITIONS.get() {
            store.lock().unwrap().clear();
        } else {
            PARTITIONS.set(Mutex::new(Vec::new())).ok();
        }
        if let Some(xml) = SELECTED_XML.get() {
            xml.lock().unwrap().clear();
        } else {
            SELECTED_XML.set(Mutex::new(Vec::new())).ok();
        }
        let luns = vec![
            (4, 4096u64, vec![
                json!({"name": "oplusreserve1", "firstLba": 100, "lastLba": 199}),
                json!({"name": "super", "firstLba": 2048, "lastLba": 4095}),
            ]),
            (0, 4096, vec![
                // GPT 条目顺序故意打乱：firstLba 大的排前面
                json!({"name": "system_a", "firstLba": 2000, "lastLba": 2999}),
                json!({"name": "boot_a", "firstLba": 1024, "lastLba": 1500}),
            ]),
            (1, 4096, vec![json!({"name": "modem_a", "firstLba": 8, "lastLba": 20})]),
        ];
        assert_eq!(apply_gpt_luns(&luns, None), 5);
        let names_of = || -> Vec<String> {
            PARTITIONS.get().unwrap().lock().unwrap().iter().map(|r| r.name.clone()).collect()
        };
        assert_eq!(
            names_of(),
            vec!["boot_a", "system_a", "modem_a", "oplusreserve1", "super"],
            "应先 LUN0（按起始扇区）→ LUN1 → LUN4"
        );
        // 再收到一个单 LUN 事件（重新读一次）→ 顺序仍然规整，不会把该 LUN 甩到末尾
        let single = vec![json!({"name": "modem_a", "firstLba": 8, "lastLba": 20})];
        assert_eq!(apply_gpt_partitions(1, 4096, &single, None), 1);
        assert_eq!(
            names_of(),
            vec!["boot_a", "system_a", "modem_a", "oplusreserve1", "super"],
            "重读单个 LUN 之后排序也不能乱"
        );
    }

    fn pt_entry(name: &str, guarded: bool) -> PartitionEntry {
        PartitionEntry {
            name: name.to_string(),
            image: String::new(),
            size_bytes: 0,
            checked: false,
            guarded,
            has_gpt: true,
            lun: 0,
        }
    }

    /// 「查找分区」= 表格查找文字：按名字包含匹配（不分大小写），空串不匹配；
    /// 输入阶段只匹配不勾选，回车才把命中的勾上；受保护分区在「保护分区」开启时跳过。
    #[test]
    fn partition_find_matches_by_name_and_checks_matches() {
        let mut rows = vec![
            pt_entry("boot_a", false),
            pt_entry("boot_b", false),
            pt_entry("persist", true),
            pt_entry("system_a", false),
        ];
        let out = partition_find(&mut rows, "BOOT", false, true);
        assert_eq!(out.matched, vec![0, 1]);
        assert_eq!(out.checked, 0);
        assert!(rows.iter().all(|e| !e.checked), "输入阶段不能改勾选");
        let out = partition_find(&mut rows, " boot ", true, true);
        assert_eq!(out.checked, 2);
        assert!(rows[0].checked && rows[1].checked);
        assert!(!rows[3].checked);
        let out = partition_find(&mut rows, "persist", true, true);
        assert_eq!((out.checked, out.protected_skipped), (0, 1));
        assert!(!rows[2].checked);
        let out = partition_find(&mut rows, "persist", true, false);
        assert_eq!((out.checked, out.protected_skipped), (1, 0));
        assert!(rows[2].checked);
        assert!(partition_find(&mut rows, "  ", false, true).matched.is_empty());
        assert!(partition_find(&mut rows, "vendor", false, true).matched.is_empty());
    }

    #[test]
    fn partition_find_status_texts() {
        assert_eq!(partition_find_status(4, 2, ""), "");
        assert_eq!(partition_find_status(0, 0, "boot"), "先读分区表");
        assert_eq!(partition_find_status(4, 0, "vendor"), "没找到");
        assert_eq!(partition_find_status(4, 2, "boot"), "找到 2 个");
    }
}

#[cfg(test)]
mod vip_auto_tests {
    use super::*;

    /// 真实 OPPO / 一加包布局：VIP 三件套在包根目录，rawprogram XML 在 IMAGES 子目录。
    /// 「选择资料 / 自动选择」拿到的是 IMAGES 目录 —— 必须往上一级找到 VIP 三件套，
    /// 否则刷写发送引导后 configure 被设备拒绝（Only nop and sig tag...）。
    #[test]
    fn detects_vip_from_images_subdir_like_cpp_discover_package() {
        let root = std::env::temp_dir().join(format!("kun-vip-dir-test-{}", std::process::id()));
        let images = root.join("IMAGES");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(root.join("DevprgProgrammer1.melf"), b"x").unwrap();
        std::fs::write(root.join("Digest_DDR.bin"), b"x").unwrap();
        std::fs::write(root.join("Sign_DDR.bin"), b"x").unwrap();
        std::fs::write(images.join("rawprogram0.xml"), b"<xml/>").unwrap();

        let pkg = detect_vip_for_firmware_dir(&images.to_string_lossy())
            .expect("IMAGES 子目录应回退到包根目录识别到 VIP 三件套");
        assert!(pkg.programmer.ends_with("DevprgProgrammer1.melf"), "{}", pkg.programmer);
        assert!(pkg.digest.ends_with("Digest_DDR.bin"), "{}", pkg.digest);
        assert!(pkg.sign.ends_with("Sign_DDR.bin"), "{}", pkg.sign);

        // 直接选包根目录（XML 与 VIP 同目录）同样能识别
        let at_root = detect_vip_for_firmware_dir(&root.to_string_lossy()).expect("包根目录应识别");
        assert!(at_root.digest.ends_with("Digest_DDR.bin"));

        // 普通高通引导目录（没有 Digest/Sign）不应误判成 VIP 包
        let plain = std::env::temp_dir().join(format!("kun-vip-plain-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&plain);
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::write(plain.join("prog_firehose_ddr.elf"), b"x").unwrap();
        assert!(detect_vip_for_firmware_dir(&plain.to_string_lossy()).is_none());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&plain);
    }

}

#[cfg(test)]
mod cloud_loader_gate_tests {
    use super::*;

    /// 闸门是进程级全局状态；cargo test 默认并行，用例之间必须串行。
    static GATE_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn lock_gate() -> std::sync::MutexGuard<'static, ()> {
        GATE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 云端引导下载中 → EDL 动作必须等它下完（先下载引导 → 再发引导），不能没下完就返回。
    #[test]
    fn waiting_edl_action_resumes_only_after_cloud_download_ok() {
        let _g = lock_gate();
        cloud_loader_begin("欧加 · 8Gen3");
        assert_eq!(cloud_loader_downloading().as_deref(), Some("欧加 · 8Gen3"));
        let handle = std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(120));
            let mut guard = CloudLoaderDownloadGuard { ok: false };
            guard.mark_ok();
            drop(guard);
        });
        let started = std::time::Instant::now();
        let ok = wait_cloud_loader_download(std::time::Duration::from_secs(5));
        assert!(ok, "下载成功后等待方必须拿到 ok=true");
        assert!(
            started.elapsed() >= std::time::Duration::from_millis(100),
            "不能没等下载完就返回：{:?}",
            started.elapsed()
        );
        handle.join().unwrap();
        assert!(cloud_loader_downloading().is_none());
    }

    /// 下载没成功（守卫没 mark_ok 就结束 / 中途 return / panic）→ 等待方必须拿到 false。
    #[test]
    fn failed_cloud_download_reports_false() {
        let _g = lock_gate();
        let guard = CloudLoaderDownloadGuard::start("测试 · 失败包");
        assert!(cloud_loader_downloading().is_some());
        drop(guard);
        assert!(cloud_loader_downloading().is_none());
        assert!(!wait_cloud_loader_download(std::time::Duration::from_millis(50)));
    }

    /// 下载失败：等待线程要把等待中的动作取消掉并清掉「等待中」标志，不能悄无声息挂着。
    #[test]
    fn waiter_cancels_pending_action_when_download_fails() {
        let _g = lock_gate();
        {
            let mut q = pending_cloud_edl().lock().unwrap_or_else(|e| e.into_inner());
            *q = Some(PendingCloudEdl {
                label: "连接并读分区".into(),
                sub: "read-gpt".into(),
                extra: vec![],
            });
        }
        CLOUD_WAITER_ACTIVE.store(true, std::sync::atomic::Ordering::SeqCst);
        cloud_loader_begin("欧加 · 8Gen3");
        cloud_loader_finish(false);
        cloud_edl_waiter_loop();
        assert!(
            !CLOUD_WAITER_ACTIVE.load(std::sync::atomic::Ordering::SeqCst),
            "等待线程退出时必须清掉「等待中」标志"
        );
        assert!(
            pending_cloud_edl()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none(),
            "下载失败后应取消等待中的动作，不能留着下次误发"
        );
    }
}

#[cfg(test)]
mod runtime_cleanup_tests {
    use super::*;

    /// 关闭工具时要清理整个运行环境与所有日志：随包展开的运行时工具、云端引导缓存（含已下载的
    /// 引导文件）、临时更新目录、logs 目录、workbench 诊断日志、旧版可执行残留都必须删掉；
    /// 设置等用户数据保留。
    #[test]
    fn cleanup_removes_cache_temp_logs_and_legacy_but_keeps_user_data() {
        let base = std::env::temp_dir().join(format!("kc-cleanup-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let cache = base.join("cache");
        let temp = base.join("temp-state");
        let logs = base.join("logs");
        let workbench = base.join("workbench");
        let settings = base.join("settings.json");
        std::fs::create_dir_all(cache.join("loaders").join("firehose")).unwrap();
        std::fs::write(cache.join("loaders").join("firehose").join("Firehose.melf"), b"elf").unwrap();
        std::fs::write(cache.join(".bundle-version"), b"x").unwrap();
        std::fs::create_dir_all(cache.join("platform-tools")).unwrap();
        std::fs::write(cache.join("platform-tools").join("adb.exe"), b"adb").unwrap();
        std::fs::create_dir_all(temp.join("updates")).unwrap();
        std::fs::write(temp.join("updates").join("pkg.exe.part"), b"part").unwrap();
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("session-20261226.log"), b"log").unwrap();
        std::fs::write(logs.join("scrcpy.log"), b"log").unwrap();
        std::fs::create_dir_all(logs.join("EdlLog")).unwrap();
        std::fs::write(logs.join("EdlLog").join("edl-1.txt"), b"log").unwrap();
        std::fs::create_dir_all(&workbench).unwrap();
        std::fs::write(workbench.join("diag-menu.log"), b"log").unwrap();
        std::fs::write(workbench.join("paths.json"), b"{}").unwrap();
        std::fs::write(&settings, b"{}").unwrap();
        std::fs::create_dir_all(base.join("update")).unwrap();
        std::fs::write(base.join("update").join("KunClient-Setup-old.exe"), b"mz").unwrap();
        std::fs::create_dir_all(base.join("root-runtime")).unwrap();
        std::fs::write(base.join("root-runtime").join("kun-root-cli.exe"), b"mz").unwrap();

        assert!(cleanup_runtime_paths(&cache, &temp));
        assert!(!cache.exists(), "cache（含已下载引导与展开的运行时工具）必须清掉");
        assert!(!temp.exists(), "临时更新目录必须清掉");
        assert!(clear_logs(&logs, &workbench), "日志必须清掉");
        assert!(!logs.exists(), "logs 目录（会话日志/投屏/EDL 日志）必须整目录清掉");
        assert!(!workbench.join("diag-menu.log").exists(), "workbench 诊断日志必须清掉");
        assert!(workbench.join("paths.json").exists(), "workbench 非日志文件不删");
        assert!(cleanup_legacy_runtime(&base), "旧版可执行残留必须清掉");
        assert!(!base.join("update").exists(), "旧安装包目录必须清掉");
        assert!(!base.join("root-runtime").exists(), "旧 root 运行库必须清掉");
        assert!(settings.exists(), "设置等用户数据不能删");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// `%TEMP%` 里本工具生成的临时日志（kun-log-copy-* / kunclient-session-*）也要清掉。
    #[test]
    fn clear_logs_removes_temp_log_copies() {
        let tmp = std::env::temp_dir();
        let copy = tmp.join(format!("kun-log-copy-test-{}.txt", std::process::id()));
        let other = tmp.join(format!("kun-unrelated-{}.txt", std::process::id()));
        std::fs::write(&copy, b"x").unwrap();
        std::fs::write(&other, b"x").unwrap();
        let base = tmp.join(format!("kc-log-test-{}", std::process::id()));
        let _ = clear_logs(&base.join("logs"), &base.join("workbench"));
        assert!(!copy.exists(), "kun-log-copy-* 临时日志必须清掉");
        assert!(other.exists(), "不属于本工具的临时文件不能删");
        let _ = std::fs::remove_file(&other);
    }

    #[test]
    fn cleanup_is_noop_when_already_clean() {
        let base = std::env::temp_dir().join(format!("kc-cleanup-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        assert!(!cleanup_runtime_paths(&base.join("cache"), &base.join("temp")));
    }
}

#[cfg(test)]
mod cloud_loader_rows_tests {
    use super::*;

    fn entry(brand: &str, model: &str, name: &str) -> cloud_loaders::CloudLoader {
        cloud_loaders::CloudLoader {
            brand: brand.into(),
            model: model.into(),
            name: name.into(),
            size: 1,
            files: Vec::new(),
        }
    }

    /// 云端引导下拉第一项必须是「自选引导」（值 __manual__），其余按品牌分组。
    #[test]
    fn manual_option_is_first_and_cloud_entries_follow() {
        let rows = build_cloud_loader_rows(&[
            entry("欧加", "8Gen3", "oplus/8g3/Prog.melf"),
            entry("小米", "8Gen2", "xiaomi/8g2/Prog.elf"),
        ]);
        assert_eq!(rows[0].label.to_string(), "自选引导（自由选择本地引导文件）");
        assert_eq!(rows[0].value.to_string(), MANUAL_LOADER_VALUE);
        assert!(!rows[0].header);
        // 第二行是分隔标题，其后才是可点的云端条目
        assert!(rows[1].header);
        assert!(rows.iter().any(|r| !r.header && r.value.to_string() == "oplus/8g3/Prog.melf"));
        assert!(rows.iter().any(|r| !r.header && r.value.to_string() == "xiaomi/8g2/Prog.elf"));
    }

    #[test]
    fn manual_option_stays_first_even_when_cloud_list_is_empty() {
        let rows = build_cloud_loader_rows(&[]);
        assert_eq!(rows[0].value.to_string(), MANUAL_LOADER_VALUE);
        assert!(!rows[0].header);
        assert_eq!(rows.len(), 2);
        assert!(rows[1].header);
    }
}

#[cfg(test)]
mod cloud_driver_tests {
    use super::*;

    #[test]
    fn parse_cloud_drivers_keeps_real_entry_and_resolves_url() {
        let doc = json!({
            "success": true,
            "count": 1,
            "data": [{
                "name": "刷机驱动（第一次刷机必须安装）.exe",
                "size": 13716164,
                "updatedAt": "2026-10-01T04:11:46.396Z",
                "url": "/assets/drivers/刷机驱动（第一次刷机必须安装）.exe"
            }]
        });
        let entries = parse_cloud_drivers(&doc, "https://kunawa.cn");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "刷机驱动（第一次刷机必须安装）.exe");
        assert_eq!(entries[0].size, 13716164);
        assert_eq!(entries[0].url, "/assets/drivers/刷机驱动（第一次刷机必须安装）.exe");
        assert_eq!(
            entries[0].abs_url,
            "https://kunawa.cn/assets/drivers/刷机驱动（第一次刷机必须安装）.exe"
        );
        assert_eq!(driver_format_size(entries[0].size), "13.1 MB");
    }

    #[test]
    fn parse_cloud_drivers_rejects_unsafe_names_and_missing_fields() {
        let doc = json!({
            "success": true,
            "data": [
                { "name": "../evil.exe", "size": 1, "url": "/x.exe" },
                { "name": "sub/dir.exe", "size": 1, "url": "/x.exe" },
                { "name": "C:\\Windows\\evil.exe", "size": 1, "url": "/x.exe" },
                { "name": "", "size": 1, "url": "/x.exe" },
                { "name": "ok.exe", "size": 1 },
                { "name": "ok.exe", "size": 1, "url": "/assets/drivers/ok.exe" }
            ]
        });
        let entries = parse_cloud_drivers(&doc, "https://kunawa.cn");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "ok.exe");
        assert_eq!(entries[0].abs_url, "https://kunawa.cn/assets/drivers/ok.exe");
    }

    #[test]
    fn safe_driver_name_allows_chinese_parens_but_blocks_traversal() {
        assert_eq!(
            safe_driver_name("刷机驱动（第一次刷机必须安装）.exe").as_deref(),
            Some("刷机驱动（第一次刷机必须安装）.exe")
        );
        assert_eq!(safe_driver_name(".."), None);
        assert_eq!(safe_driver_name("a/b.exe"), None);
        assert_eq!(safe_driver_name("a\\b.exe"), None);
        assert_eq!(safe_driver_name("C:evil.exe"), None);
        assert_eq!(safe_driver_name("  "), None);
    }

    #[test]
    fn downloaded_flag_requires_matching_size() {
        let dir = tempfile::tempdir().unwrap();
        let entry = CloudDriverEntry {
            name: "刷机驱动（第一次刷机必须安装）.exe".to_string(),
            size: 5,
            updated: String::new(),
            url: "/assets/drivers/x.exe".to_string(),
            abs_url: "https://kunawa.cn/assets/drivers/x.exe".to_string(),
        };
        assert!(!driver_is_downloaded(dir.path(), &entry));
        std::fs::write(dir.path().join(&entry.name), b"12345").unwrap();
        assert!(driver_is_downloaded(dir.path(), &entry));
        // 半包 / 旧版本文件大小对不上，不能显示为已下载。
        std::fs::write(dir.path().join(&entry.name), b"123").unwrap();
        assert!(!driver_is_downloaded(dir.path(), &entry));
    }
}

#[cfg(test)]
mod legal_dialog_tests {
    use super::*;

    /// 三份规定链接必须指向官网真实路径，未知 key 不打开任何页面。
    #[test]
    fn legal_urls_point_to_official_pages() {
        assert_eq!(legal_url_for("terms"), Some("https://kunawa.cn/terms"));
        assert_eq!(legal_url_for("privacy"), Some("https://kunawa.cn/privacy"));
        assert_eq!(legal_url_for("disclaimer"), Some("https://kunawa.cn/disclaimer"));
        assert_eq!(legal_url_for("other"), None);
    }

    /// 首次安装（legalAcceptedVersion = 0）与旧版本同意记录都必须重新弹出；
    /// 同意当前版本后不再弹出。
    #[test]
    fn legal_acceptance_gate_compares_against_current_version() {
        let defaults = kun_app::config::settings::AppSettings::default();
        assert_eq!(defaults.legal_accepted_version, 0);
        assert!(legal_needs_acceptance(defaults.legal_accepted_version));
        assert!(legal_needs_acceptance(LEGAL_VERSION - 1));
        assert!(!legal_needs_acceptance(LEGAL_VERSION));
        assert!(!legal_needs_acceptance(LEGAL_VERSION + 1));
    }
}

#[cfg(all(test, target_os = "windows"))]
mod window_center_tests {
    use super::*;

    /// 1920×1080 主屏（100% 缩放）：主窗 920×590 正好居中。
    #[test]
    fn centers_main_window_on_1080p() {
        assert_eq!(centered_origin((0, 0, 1920, 1080), (920, 590)), ((1920 - 920) / 2, (1080 - 590) / 2));
    }

    /// 150% 缩放的 1920×1080 屏：主窗物理 1380×885 仍按物理中心落位，
    /// 不会再出现旧算法那样「逻辑坐标再乘一次缩放」偏到右下方 / 跑出屏幕。
    #[test]
    fn centers_main_window_on_150pct_scaled_screen() {
        let outer = estimated_outer_size((920.0, 590.0), 144, WindowFrame::None);
        assert_eq!(outer, (1380, 885));
        let (x, y) = centered_origin((0, 0, 1920, 1080), outer);
        assert_eq!((x, y), ((1920 - 1380) / 2, (1080 - 885) / 2));
        assert!(x >= 0 && x + outer.0 <= 1920 && y >= 0 && y + outer.1 <= 1080);
    }

    /// 工作区（扣掉任务栏）：垂直方向在剩余区域里居中，不会被任务栏压住。
    #[test]
    fn centers_inside_work_area_above_taskbar() {
        // 1920×1080 底部 48px 任务栏 → 工作区 1920×1032
        let (x, y) = centered_origin((0, 0, 1920, 1032), (920, 590));
        assert_eq!((x, y), (500, 221));
        assert!(y + 590 <= 1032);
    }

    /// 副屏：工作区不在 (0,0) 时按该屏工作区的绝对坐标居中。
    #[test]
    fn centers_on_secondary_monitor_offset() {
        // 第二块屏在主屏右侧：x 从 1920 开始，2560×1440，底部任务栏 60 → 工作区 2560×1380
        let (x, y) = centered_origin((1920, 0, 1920 + 2560, 1380), (920, 590));
        assert_eq!(x, 1920 + (2560 - 920) / 2);
        assert_eq!(y, (1380 - 590) / 2);
    }

    /// 小屏 / 窗口比工作区大：超出的那一维贴工作区左上角，不产生负坐标；放得下的那一维照常居中。
    #[test]
    fn clamps_to_work_area_when_window_is_larger() {
        // 920×590 放进 800×600：宽超出 → x 贴 0；高放得下 → 垂直仍居中 (600-590)/2 = 5
        assert_eq!(centered_origin((0, 0, 800, 600), (920, 590)), (0, 5));
        assert_eq!(centered_origin((0, 40, 1280, 720), (1380, 885)), (0, 40));
    }

    /// 首次显示前的窗口外框估算：带标题栏的窗口一定比客户区大（标题栏 + 边框都算进去），
    /// 且随 DPI 缩放同比放大 —— 150% 缩放的屏幕上也按物理像素居中。
    #[test]
    fn estimates_decorated_window_outer_size_with_dpi() {
        let at_96 = estimated_outer_size((372.0, 372.0), 96, WindowFrame::Fixed);
        assert!(at_96.0 > 372 && at_96.1 > 372, "带标题栏的窗口外框必须大于客户区：{at_96:?}");
        let at_144 = estimated_outer_size((372.0, 372.0), 144, WindowFrame::Fixed);
        assert!(
            at_144.0 > 372 * 144 / 96 && at_144.1 > 372 * 144 / 96,
            "150% 缩放外框要跟着放大：{at_144:?}"
        );
        // 可缩放弹窗边框比固定尺寸窗更宽（WS_THICKFRAME）
        let resizable = estimated_outer_size((320.0, 224.0), 96, WindowFrame::Resizable);
        assert!(resizable.0 >= 320 && resizable.1 >= 224);
        // 主窗 no-frame：外框 == 客户区
        assert_eq!(estimated_outer_size((920.0, 590.0), 96, WindowFrame::None), (920, 590));
        assert_eq!(estimated_outer_size((920.0, 590.0), 144, WindowFrame::None), (1380, 885));
    }

    /// 居中入口必须统一走物理像素：不再用 GetSystemMetrics 当逻辑坐标，也不再写死旧尺寸。
    #[test]
    fn centering_uses_physical_positions_only() {
        let src = include_str!("main.rs");
        // 断言用的关键字在这里拼出来，避免测试源码本身命中 include_str! 的内容
        let old_metrics = format!("{}(0) - ", "GetSystemMetrics");
        let old_logical = format!("{}.new(x as f32", "LogicalPosition");
        assert!(!src.contains(&old_metrics), "不应再用 GetSystemMetrics 算居中坐标");
        assert!(!src.contains(&old_logical), "居中不能用逻辑坐标（会被 Slint 再乘一次缩放）");
        assert!(src.contains("PhysicalPosition::new(x, y)"), "居中必须用物理像素坐标");
        // 十个独立窗口（主窗 / 登录窗 / 投屏 / VIP 授权 / FDL 签名 / 一键 ROOT / ROM 工具箱 /
        // 镜像与 ROM 工具 / Payload 提取 / Super 合并）都必须走统一居中入口
        for (name, size) in [
            ("main", "(920.0, 590.0)"),
            ("login", "(372.0, 372.0)"),
            ("mirror", "(320.0, 224.0)"),
            ("auth", "(780.0, 560.0)"),
            ("fdl", "(620.0, 360.0)"),
            ("root", "(468.0, 700.0)"),
            ("rom_tools", "(620.0, 456.0)"),
            ("image_tools", "(560.0, 600.0)"),
            ("payload", "(640.0, 670.0)"),
            ("super_merge", "(620.0, 520.0)"),
        ] {
            assert!(src.contains(&format!("{size}, WindowFrame::")), "{name} 窗口的居中调用丢了尺寸 {size}");
        }
    }
}
