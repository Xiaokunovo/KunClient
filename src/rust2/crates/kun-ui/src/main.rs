//! `kun-ui` — KunClient 1.0.0 beta 的 Slint 桌面壳（测试版本）。
//!
//! 启动流程：先显示登录窗口，**强制**向线上服务器发起真实签名登录；
//! 只有服务器返回成功才进入刷机工作台，签名/账号/会员信息均取自服务器响应。
//! 工作台按钮经 ActionBridge 派发真实的 cli / adb / fastboot / 服务器 API 命令；
//! 仅「Super 合并」等缺少外部后端的入口会明确返回占位提示，不假装已执行。

// 双击 exe 时不弹出控制台/cmd 窗口（Slint 是 GUI 程序，不需要控制台）。
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

slint::include_modules!();

use std::io::BufRead;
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
mod edl_bridge;
mod edl_job;
mod embedded_bundle;
mod mtk_readings;
mod native_dialog;
mod operation_log;
mod partition_status;
mod plain_text;
mod vip_discover;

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
/// 分区表：从设备读回或从 XML 解析出来的行（勾选状态由 UI 改、容量由这里算）。
static PARTITIONS: OnceLock<Mutex<Vec<PartitionEntry>>> = OnceLock::new();
/// 用户在 UI 里展开的 LUN 分组（0 = LUN0）。分组折叠状态跨刷新保留。
static EXPANDED_LUNS: OnceLock<Mutex<Vec<i32>>> = OnceLock::new();
/// MTK 三个文件：(preloader, auth, da)。UI 只做展示，真实路径以这里为准。
static MTK_FILES: OnceLock<Mutex<(String, String, String)>> = OnceLock::new();
/// MTK 后台任务是否在跑（同一时刻只允许一个 MTK 设备任务，防重复点击）。
static MTK_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 小米内置签名开关：VIP 弹窗选「内置签名」时置位，session 层据此自动尝试。
static XIAOMI_BUILTIN_AUTH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 当前载入的 rawprogram XML（读回 GPT 后按 label 重新绑定镜像，对齐 C++ `m_selectedXmlPaths`）。
static SELECTED_XML: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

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
#[derive(Clone, Default)]
struct WorkbenchCtx {
    dir: String,
    mode: String,
    storage: String,
    port: String,
    lun: u32,
    protect: bool,
    keep_data: bool,
    auto_reboot: bool,
    /// MTK：强制 DA 走 XFlash XML V6 协议（CLI `--xml`）
    mtk_xml: bool,
    programmer: String,
}

fn ctx() -> WorkbenchCtx {
    WORKBENCH_CTX
        .get()
        .and_then(|m| m.lock().ok())
        .map(|g| g.clone())
        .unwrap_or_default()
}

/// 统一 HTTP 调用：握手 + 可选 Bearer，返回 (业务成功, 响应 JSON)。
fn api_request(method: &str, path: &str, body: Option<&Value>) -> (bool, Value) {
    let base = kun_app::config::client_config::server_url();
    let mut api = ApiClient::new(&base);
    if api.handshake().is_err() {
        return (false, json!({ "message": "无法连接服务器，请检查网络" }));
    }
    let auth = AUTH_TOKEN.get().and_then(|g| g.lock().ok()).and_then(|g| g.clone());
    if let Some(a) = auth { api.set_auth_token(&a); }
    let body_bytes = serde_json::to_vec(body.unwrap_or(&json!({}))).unwrap_or_default();
    let res = if method == "GET" { api.get(path) } else { api.post_json(path, &body_bytes) };
    let doc = res.body_json().unwrap_or(Value::Null);
    let success = res.ok && doc.get("success").and_then(Value::as_bool).unwrap_or(false);
    (success, doc)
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
        return !matches!(action, "stop" | "confirm-pending" | "open-settings" | "unmapped");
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
            .unwrap_or_else(|| "订阅已到期，续费后继续使用".to_string()),
    )
}

/// 被拦时把订阅窗口推到最前（同时写状态栏，避免「点了没反应」）。
fn show_subscription_dialog(ui: &AppWindow, reason: &str) {
    let b = ui.global::<BackendBridge>();
    b.set_sub_msg(reason.into());
    b.set_sub_msg_error(true);
    b.set_sub_open(true);
    ui.global::<ActionBridge>().set_status(reason.into());
}

// ── 订阅：爱发电链接 / 状态刷新 / 下单 / 认领 / 兑换 ────────────────────
// 爱发电产品页兜底（服务端 /plans 的 meta.afdianUrl 优先，可在后台改）。
const AFDIAN_PRODUCT_URL: &str = "https://afdian.com/p/9c65d9cc617011ed81c352540025c377";

static SUB_AFDIAN_URL: OnceLock<Mutex<String>> = OnceLock::new();

fn afdian_url() -> String {
    SUB_AFDIAN_URL
        .get()
        .and_then(|m| m.lock().ok())
        .map(|g| g.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| AFDIAN_PRODUCT_URL.to_string())
}

fn set_afdian_url(url: &str) {
    let url = url.trim();
    if url.is_empty() {
        return;
    }
    let slot = SUB_AFDIAN_URL.get_or_init(|| Mutex::new(AFDIAN_PRODUCT_URL.to_string()));
    if let Ok(mut g) = slot.lock() {
        *g = url.to_string();
    }
}

/// 用系统默认浏览器打开 URL（失败返回 false，由调用方提示）。
fn open_in_browser(url: &str) -> bool {
    let url = url.trim();
    if url.is_empty() {
        return false;
    }
    std::process::Command::new("cmd.exe")
        .args(["/D", "/C", "start", ""])
        .arg(url)
        .spawn()
        .is_ok()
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

/// 把服务端下发的 entitlement 写进界面 + 闸门 + 本地缓存。
fn apply_subscription_entitlement(a: &AppWindow, value: &Value) {
    use kun_app::billing::Entitlement;
    if !value.is_object() {
        return;
    }
    let e = Entitlement::from_json(value, kun_app::billing_service::unix_now_ms());
    kun_app::billing_service::sync_gate_from_entitlement(value, true);
    kun_app::billing_service::persist_entitlement_cache(value);

    let b = a.global::<BackendBridge>();
    b.set_sub_logged_in(true);
    b.set_sub_busy(false);
    // 状态栏只显示一个自洽的短标签（以前是「状态 + · + 到期」，两处分别由
    // 订阅接口和旧会员接口写入，会拼出「未订阅 · 免订阅」这种自相矛盾的文字）。
    let headline = if e.is_staff {
        "免订阅".to_string()
    } else if !e.licensed {
        "未开通订阅".to_string()
    } else if !e.enforced {
        "订阅校验已关闭".to_string()
    } else if e.is_trial() {
        format!("试用 · 剩 {} 天", e.days_left.max(0))
    } else if e.period_end_ms > 0 {
        format!("订阅至 {}", fmt_local_date(e.period_end_ms))
    } else {
        "订阅中".to_string()
    };
    b.set_sub_status(headline.into());
    b.set_sub_detail(e.detail_label().into());
    let days = if e.is_staff {
        "免订阅".to_string()
    } else if e.licensed && e.days_left > 0 {
        format!("剩 {} 天", e.days_left)
    } else {
        String::new()
    };
    b.set_sub_days(days.into());
    let expiry = if e.is_staff {
        "免订阅".to_string()
    } else if e.period_end_ms > 0 {
        fmt_local_date(e.period_end_ms)
    } else {
        "—".to_string()
    };
    b.set_sub_expiry(if e.licensed { format!("到期：{}", expiry) } else { "尚未开通订阅".to_string() }.into());
    // 状态栏已经自带「订阅至 X」，旧的到期字段留空，避免重复拼接。
    b.set_expiry_text("".into());
}

/// 套餐价格文案：服务端改了价格，界面跟着变。
fn apply_subscription_plans(a: &AppWindow, doc: &Value) {
    let b = a.global::<BackendBridge>();
    if let Some(url) = doc.pointer("/meta/afdianUrl").and_then(Value::as_str) {
        set_afdian_url(url);
        b.set_sub_afdian_url(url.into());
    }
    let Some(items) = doc.get("data").and_then(Value::as_array) else { return };
    for p in items {
        let code = p.get("code").and_then(Value::as_str).unwrap_or("");
        let cents = p.get("priceCents").and_then(Value::as_i64).unwrap_or(0);
        let days = p.get("durationDays").and_then(Value::as_i64).unwrap_or(0);
        let price = if cents % 100 == 0 {
            format!("￥{}", cents / 100)
        } else {
            format!("￥{:.2}", cents as f64 / 100.0)
        };
        let text = format!("{} · {} 天", price, days);
        match code {
            "monthly" => b.set_sub_monthly_text(text.into()),
            "yearly" => b.set_sub_yearly_text(text.into()),
            _ => {}
        }
    }
}

/// 后台刷新权益 + 套餐（网络在子线程，UI 只收结果）。
fn refresh_subscription_async(weak: slint::Weak<AppWindow>) {
    let weak_for_log = weak.clone();
    std::thread::spawn(move || {
        let (ok, doc) = api_request("GET", "/api/v2/subscription/me", None);
        let (p_ok, p_doc) = api_request("GET", "/api/v2/subscription/plans", None);
        let (l_ok, l_doc) = api_request("GET", "/api/v2/subscription/afdian/link", None);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(a) = weak.upgrade() else { return };
            a.global::<BackendBridge>().set_sub_busy(false);
            if p_ok {
                apply_subscription_plans(&a, &p_doc);
            }
            if l_ok {
                apply_subscription_afdian_link(&a, &l_doc);
            }
            if !ok {
                let why = api_summary(&doc);
                let b = a.global::<BackendBridge>();
                // 状态栏也要说实话：拿不到权益时不能一直停在默认的「检查订阅…」。
                b.set_sub_status("订阅状态获取失败".into());
                if !why.is_empty() && why != "null" {
                    b.set_sub_msg(format!("刷新失败：{why}").into());
                    b.set_sub_msg_error(true);
                }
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

/// 「去开通」：先把爱发电页面打开（网络慢也不耽误），再后台记一笔意向订单。
fn buy_subscription_async(weak: slint::Weak<AppWindow>, plan: String) {
    let url = afdian_url();
    let opened = open_in_browser(&url);
    std::thread::spawn(move || {
        let body = json!({ "planCode": plan, "provider": "afdian" });
        let (ok, doc) = api_request("POST", "/api/v2/subscription/orders", Some(&body));
        let order_no = doc.pointer("/data/orderNo").and_then(Value::as_str).unwrap_or("").to_string();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(a) = weak.upgrade() else { return };
            let b = a.global::<BackendBridge>();
            b.set_sub_busy(false);
            let mut msg = if opened {
                "已打开爱发电：付款留言里写你的用户名或绑定的爱发电昵称，到账后自动开通".to_string()
            } else {
                "没能自动打开浏览器，请点右下角「打开爱发电」".to_string()
            };
            if ok && !order_no.is_empty() {
                msg = format!("{msg}（订单号 {order_no}）");
            }
            if !ok {
                let why = api_summary(&doc);
                if !why.is_empty() && why != "null" {
                    msg = format!("{msg}；下单记录失败：{why}");
                }
            }
            b.set_sub_msg(msg.into());
            b.set_sub_msg_error(!opened);
        });
    });
}

/// 「认领」：凭爱发电订单号把已付的钱挂到当前账号。
fn claim_afdian_async(weak: slint::Weak<AppWindow>, order_no: String) {
    std::thread::spawn(move || {
        let body = json!({ "orderNo": order_no });
        let (ok, doc) = api_request("POST", "/api/v2/subscription/afdian/claim", Some(&body));
        let message = api_summary(&doc);
        let ent = doc.pointer("/data/entitlement").cloned().unwrap_or(Value::Null);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(a) = weak.upgrade() else { return };
            let b = a.global::<BackendBridge>();
            b.set_sub_busy(false);
            b.set_sub_msg(message.into());
            b.set_sub_msg_error(!ok);
            if ok {
                apply_subscription_entitlement(&a, &ent);
            }
        });
    });
}

/// 「兑换」：兑换码开通。
fn redeem_async(weak: slint::Weak<AppWindow>, code: String) {
    std::thread::spawn(move || {
        let body = json!({ "code": code });
        let (ok, doc) = api_request("POST", "/api/v2/subscription/redeem", Some(&body));
        let message = api_summary(&doc);
        let ent = doc.pointer("/data/entitlement").cloned().unwrap_or(Value::Null);
        let _ = slint::invoke_from_event_loop(move || {
            let Some(a) = weak.upgrade() else { return };
            let b = a.global::<BackendBridge>();
            b.set_sub_busy(false);
            b.set_sub_msg(message.into());
            b.set_sub_msg_error(!ok);
            if ok && ent.is_object() {
                apply_subscription_entitlement(&a, &ent);
            }
        });
    });
}

/// 把 GET /subscription/afdian/link 的昵称写进界面（空串 = 未绑定）。
fn apply_subscription_afdian_link(a: &AppWindow, doc: &Value) {
    let nick = doc
        .pointer("/data/nickname")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    a.global::<BackendBridge>().set_sub_afdian_nick(nick.into());
}

/// 「绑定爱发电昵称」：保存后在本地立刻回显；传空串 = 解除绑定。
fn bind_afdian_nick_async(weak: slint::Weak<AppWindow>, nickname: String) {
    std::thread::spawn(move || {
        let body = json!({ "nickname": nickname });
        let (ok, doc) = api_request("POST", "/api/v2/subscription/afdian/link", Some(&body));
        let message = api_summary(&doc);
        let (l_ok, l_doc) = api_request("GET", "/api/v2/subscription/afdian/link", None);
        let fallback_nick = doc
            .pointer("/data/nickname")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let _ = slint::invoke_from_event_loop(move || {
            let Some(a) = weak.upgrade() else { return };
            let b = a.global::<BackendBridge>();
            b.set_sub_busy(false);
            b.set_sub_msg(if message.is_empty() {
                if ok { "已保存".to_string() } else { "保存失败，请稍后再试".to_string() }
            } else {
                message
            }.into());
            b.set_sub_msg_error(!ok);
            if l_ok {
                apply_subscription_afdian_link(&a, &l_doc);
            } else if ok {
                b.set_sub_afdian_nick(fallback_nick.into());
            }
        });
    });
}

fn dispatch_action(command: &str) -> (String, String) {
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
        return cloud_update_apply();
    }
    if raw == "api firmware" {
        return firmware_catalog_text();
    }
    if raw == "logs upload" {
        return upload_session_logs();
    }
    if raw == "resource download" || raw.starts_with("resource download ") {
        let kind = raw.strip_prefix("resource download ").unwrap_or("").trim();
        return cloud_download_resource(kind);
    }
    if raw == "env check" {
        return environment_check();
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
                // 走原生对话框（不用 WinForms）：不预选上次文件、秒开。
                let Some(path) = choose_system_path(
                    "file",
                    "选择 Firehose Programmer",
                    "引导程序 (*.elf;*.melf;*.mbn;*.bin)|*.elf;*.melf;*.mbn;*.bin|9008 多镜像引导清单 (qsahara_device_programmer.xml)|qsahara_device_programmer.xml|所有文件 (*.*)|*.*",
                    false,
                )
                .and_then(|v| v.first().cloned()) else {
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
                return ("系统命令错误".into(), "用法：sys open-url <url> | open-dir <path> | hash <file> | untgz <file> <dir> | choose-loader | devmgmt".into());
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
        for (name, exe) in [("adb", &paths.adb), ("fastboot", &paths.fastboot)] {
            match tools::run(exe, &["version"]) {
                Ok(v) => out.push_str(&format!("{}：{}\n", name, v.stdout.lines().next().unwrap_or("已就位"))),
                Err(e) => out.push_str(&format!("{}：缺失（{}）\n", name, e)),
            }
        }
        out.push_str(&format!("scrcpy：{}\n", if paths.scrcpy.is_some() { "已就位" } else { "缺失" }));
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
    if raw == "scrcpy-stop" {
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
        return match tools::scrcpy_start(&paths, serial.as_deref(), &extra) {
            Ok(child) => ("投屏已启动".to_string(), format!("scrcpy pid {}\n参数：{}", child.id(), extra.join(" "))),
            Err(e) => ("投屏启动失败".to_string(), e),
        };
    }
    ("本地预览动作".to_string(), format!("{}（测试版未接真机）", raw))
}

fn fetch_json(url: &str) -> Option<serde_json::Value> {
    let resp = ureq::get(url).call().ok()?;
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
            // 预设 12 套 + 自定义 #RRGGBB（Windows 取色器）
            if !matches!(value, "blue" | "sky" | "cyan" | "green" | "lime" | "teal" | "indigo" | "purple" | "orange" | "amber" | "rose" | "graphite")
                && parse_hex_color(value).is_none()
            {
                return ("设置失败".into(), format!("未知配色：{value}"));
            }
            settings.ui_accent = value.to_string();
        }
        "baud" => {
            match value.parse::<i64>() {
                Ok(b) if (9600..=4_000_000).contains(&b) => settings.engine_mtk_baud = b,
                _ => return ("设置失败".into(), format!("波特率超出范围：{value}")),
            }
        }
        "compat" => settings.engine_compat_mode = value == "1" || value == "true",
        "verify" => settings.edl_post_flash_verify = value.to_string(),
        "env-check" => settings.env_check_enabled = value == "1" || value == "true",
        // 云端更新通道：1 = 也收 Beta 推送，0 = 只收正式版
        "beta-updates" => settings.receive_beta_updates = value == "1" || value == "true",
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
    for (idx, e) in entries.iter().enumerate() {
        let status = if !e.image.is_empty() {
            "镜像已选择"
        } else if e.guarded {
            "保护已开启"
        } else {
            "就绪"
        };
        // C++ 的状态列配色：保护=琥珀，就绪/已选=绿。
        let tone = if e.guarded { 1 } else { 0 };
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
                .map(|r| {
                    // 刷写态（等待中/刷写中/完成/失败）随模型一起带回：
                    // 实时更新走 partition_status::apply_state 的就地改行，这里兜底重建。
                    let (flash_state, flash_text) = crate::partition_status::get(&r.name);
                    PartitionRow {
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
                        flash_state,
                        flash_text: flash_text.into(),
                    }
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
    push_partitions();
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
    _window_hint: Option<&slint::Weak<AppWindow>>,
) -> usize {
    let protect = ctx().protect;
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        let name = str_of(item, "name");
        if name.is_empty() { continue; }
        let first = item.get("firstLba").and_then(Value::as_u64).unwrap_or(0);
        let last = item.get("lastLba").and_then(Value::as_u64).unwrap_or(first);
        let sectors = last.saturating_sub(first).saturating_add(1);
        rows.push(PartitionEntry {
            name: name.clone(),
            image: String::new(),
            size_bytes: sectors.saturating_mul(sector_size),
            checked: false,
            guarded: protect && is_protected_partition(&name),
            has_gpt: true,
            lun,
        });
    }
    // 空 LUN（GPT 事件的 partitions=[]）是正常现象：
    // 不要用空集合替换已有数据，否则设备最后一个空 LUN 会把整张分区表清空。
    if rows.is_empty() {
        return 0;
    }
    let count = rows.len();
    if let Some(store) = PARTITIONS.get() {
        if let Ok(mut guard) = store.lock() {
            // read-gpt 现在默认遍历全部 LUN，CLI 每个 LUN 发一个 gpt 事件。
            // 🔴 不能像旧实现那样 `*guard = rows`：每个事件都会覆盖上个 LUN，
            //    最终表格只剩最后一个 LUN，且如果最后一个为空就显示空表。
            //    改为只替换当前 LUN，其余 LUN 的行保留。
            let mut merged: Vec<PartitionEntry> = guard.drain(..).filter(|r| r.lun != lun).collect();
            merged.extend(rows);
            *guard = merged;
        }
    }
    // 设备读表覆盖了 XML 表体：按已载入的 rawprogram 重新绑一次镜像（C++ 同款）。
    if let Some(paths) = SELECTED_XML.get().and_then(|m| m.lock().ok()) {
        if !paths.is_empty() {
            if let Ok(plan) = kun_storage::rawprogram::parse(&paths) {
                bind_xml_to_rows(&plan);
                return count;
            }
        }
    }
    push_partitions();
    count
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
}

fn str_of(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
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
fn cloud_update_apply() -> (String, String) {
    use kun_app::update_service::{HttpUpdateSource, UpdateOutcome, UpdateService};

    let base = kun_app::config::client_config::server_url();
    // 版本接口需签名会话，拿到 checksum/票据/清单地址后再下载。
    // 通道由「设置 → 维护 → 接收 Beta 推送」决定：开 = beta，关 = stable。
    let settings = kun_app::config::settings::AppSettings::load();
    let channel = if settings.receive_beta_updates { "beta" } else { "stable" };
    let version_path = format!("/api/v2/app/version?channel={channel}");
    let (ok, doc) = api_request("GET", version_path.as_str(), None);
    if !ok {
        return ("更新失败".into(), format!("获取版本信息失败：{}", api_summary(&doc)));
    }
    let data = doc.get("data").unwrap_or(&Value::Null);
    let manifest_path = str_of(data, "updateManifestUrl");
    if manifest_path.is_empty() {
        return ("更新不可用".into(), "服务端未下发签名清单地址".into());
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
        );
    }
    let dir = std::env::temp_dir().join("KunClientState").join("updates");
    let service = UpdateService::new(source, verifier, dir);
    let exe = std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("KunClient.exe"));
    // 当前版本取自 Cargo 包版本（含 -beta-日期 标记），不再写死 "1.0.0"：
    // 写死稳定版会让 beta 版每次都把自己当成正式版，反复提示同一个 beta 更新。
    let current = env!("CARGO_PKG_VERSION");
    match service.run_and_apply(current, &exe) {
        UpdateOutcome::UpToDate { current } => ("已是最新版本".into(), format!("当前版本 {current}，无需更新")),
        UpdateOutcome::Downloaded { version, path, verify, .. } => (
            format!("已下载新版本 {version}，正在安装"),
            format!(
                "更新包：{}\nSHA-256 校验：{}\nECDSA P-256 签名校验：{}\n安装脚本已启动，程序即将退出，请等待自动重启。",
                path.display(),
                if verify.hash_ok { "通过" } else { "未通过" },
                if verify.sig_ok { "通过" } else { "未通过" }
            ),
        ),
        UpdateOutcome::Failed { reason } => ("更新失败".into(), reason),
    }
}

/// 服务器下发的角色值 → 中文展示名。
///
/// 服务端用 `developer` / `admin` / `user` 这类英文标识；
/// 界面要显示「开发者 / 管理员 / 普通用户」。未知值原样返回（不猜测）。
fn role_display_name(raw: &str) -> String {
    let key = raw.trim().to_ascii_lowercase();
    match key.as_str() {
        "developer" | "dev" | "owner" | "开发者" => "开发者".to_string(),
        "admin" | "administrator" | "superadmin" | "moderator" | "operator"
        | "管理员" | "超级管理员" => "管理员".to_string(),
        // 角色只有三档：开发者 / 管理员 / 普通用户。
        // 会员等级不是权限角色，服务端即使下发 vip/premium 也归到普通用户。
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

/// 上传当前会话操作日志（登录后可用；服务端限流每小时 5 份）。
fn upload_session_logs() -> (String, String) {
    let token = match AUTH_TOKEN.get().and_then(|g| g.lock().ok()).and_then(|g| g.clone()) {
        Some(t) => t,
        None => return ("上传失败".into(), "请先登录后再上传日志".into()),
    };
    let lines = LOG_STORE.get().and_then(|m| m.lock().ok()).map(|g| g.clone()).unwrap_or_default();
    let text = lines
        .iter()
        .map(|l| format!("{} [{}] {}", l.time.to_string(), l.level, l.text.to_string()))
        .collect::<Vec<_>>()
        .join("\n");
    let text = text.chars().take(900_000).collect::<String>();
    let path = std::env::temp_dir().join(format!("kunclient-session-{}.log", std::process::id()));
    if let Err(e) = std::fs::write(&path, text.as_bytes()) {
        return ("上传失败".into(), format!("写入临时日志失败：{e}"));
    }
    let base = kun_app::config::client_config::server_url();
    match kun_app::diag_extra::upload_log_files(
        &base,
        Some(&token),
        &[path.clone()],
        env!("CARGO_PKG_VERSION"),
        "UI 会话操作日志",
    ) {
        Ok(msg) => ("日志已上传".into(), format!("{msg}\n文件：{}", path.display())),
        Err(e) => ("上传失败".into(), e),
    }
}

/// 设置页「环境检测」：只做本机检测并把信号展示出来 —— **不联网、不上报**。
/// 与 C++ 版 `EnvReportService::collectSignals` 同一套判据（进程名 / 系统代理 / 根证书）。
fn environment_check() -> (String, String) {
    let signals = kun_app::env_report::collect_environment();
    let detail = kun_app::env_report::describe_signals(&signals);
    if signals.is_empty() {
        (
            "环境检测完成：未发现风险信号".into(),
            format!("{detail}\n\n仅本机检测：未联网、未上报。"),
        )
    } else {
        (
            format!("环境检测完成：发现 {} 条信号", signals.len()),
            format!(
                "{detail}\n\n仅本机检测：未联网、未上报。\n开启「检测运行环境并匿名上报」后，启动时会自动检测并匿名上报。"
            ),
        )
    }
}

/// 设置页「立即上报」：检测本机环境并匿名上报（`/env/challenge-anon` → `/env/anonymous`）。
///
/// 🔴 必须先有显式同意（设置项 `env_check_enabled` 或开发覆盖 `KUN_ENV_REPORT=1`）；
///    未同意时不采集、不联网、不发任何请求。环境干净或只有弱信号时也不发请求。
fn environment_report() -> (String, String) {
    if !kun_app::env_report::detection_enabled() {
        return (
            "环境上报未开启".into(),
            "请先在设置页打开「检测运行环境并匿名上报」开关（默认关闭）。\n未采集、未上报任何信息。".into(),
        );
    }
    let signals = kun_app::env_report::collect_environment();
    let count = signals.len();
    let detail = kun_app::env_report::describe_signals(&signals);
    let result = kun_app::env_report::report_anonymous(&signals);
    if result.reported {
        let mut output = format!("{detail}\n\n已匿名上报（不含账号、密码、文件内容）。");
        if !result.reason.is_empty() {
            output.push_str(&format!("\n服务端回执：{}", result.reason));
        }
        return (format!("环境上报完成：信号 {count} 条"), output);
    }
    if count == 0 {
        return (
            "环境正常，无需上报".into(),
            format!("{detail}\n\n按约定：环境干净时不发任何请求。"),
        );
    }
    if result.skip_reason.contains("弱信号") {
        return ("仅弱信号，未上报".into(), format!("{detail}\n\n{}", result.skip_reason));
    }
    let why = if result.reason.is_empty() { result.skip_reason.clone() } else { result.reason.clone() };
    (
        "环境上报未完成".into(),
        format!("{detail}\n\n原因：{why}\n失败静默：不重试、不弹窗，不影响刷机。"),
    )
}

/// 启动时显式同意后才拉起的环境检测驱动（与 C++ `EnvCheckDriver` 同节奏）：
/// 启动 3 秒后首检 → 此后每 10 分钟复检；每轮都是「采集 → 匿名上报 → 写操作日志」。
///
/// 后台线程只读进程名 / 代理注册表 / 证书 Subject·Issuer，**不碰 UI**，日志走
/// `push_log`（内部 `invoke_from_event_loop`）。每轮先复查开关：用户在设置里
/// 关掉后，这一轮结束后线程自行退出，不再采集、不再上报。
fn spawn_env_check_driver(app_weak: slint::Weak<AppWindow>, store: LogStore) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(3000));
        let mut first = true;
        loop {
            if !kun_app::env_report::detection_enabled() {
                push_log(&app_weak, &store, "环境检测：开关已关闭，停止后台检测", 2);
                break;
            }
            let why = if first { "启动" } else { "复检" };
            first = false;
            let signals = kun_app::env_report::collect_environment();
            let count = signals.len();
            let result = kun_app::env_report::report_anonymous(&signals);
            let summary = kun_app::env_report::summary_line(why, count, &result);
            let level = if result.reported || count == 0 { 1 } else { 2 };
            push_log(&app_weak, &store, &summary, level);
            std::thread::sleep(std::time::Duration::from_secs(600));
        }
    });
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

/// EDL 维护动作的公共入口：组参数 → 后台线程执行。
fn submit_edl(label: &str, sub: &str, mut extra: Vec<String>) -> (String, String) {
    let Some(state) = EDL_STATE.get() else {
        return ("EDL 未初始化".into(), "EDL 调度器不可用".into());
    };
    let Some(sink) = ui_sink() else {
        return ("界面未就绪".into(), "无法写入操作日志".into());
    };
    let context = menu_ctx();
    if sub != "ports" && sub != "reset" {
        let Some(programmer) = resolve_programmer(&context) else {
            let message = if context.dir.is_empty() {
                "请先在左侧「资料目录」双击选择固件包目录（里面要有 firehose 引导或多镜像引导清单）"
            } else {
                "资料目录里没找到引导（qsahara_device_programmer.xml / firehose .elf / .melf / .mbn），点「选引导」手动指定"
            };
            sink.log(&format!("[{label}] ✗ {message}"), 3);
            return (format!("{label}：缺少引导"), message.to_string());
        };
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
    }
    // 擦/写/清零类必须显式确认：菜单那边已经做过一次内联二次确认，
    // 这里的 --yes 是第二道闸（CLI 侧也会再校验一次）。
    if matches!(
        sub,
        "erase-part"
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
    match edl_job::spawn(state, sink.clone(), label, sub, extra) {
        Ok(()) => (format!("{label}：已提交"), format!("{label} 已在后台开始执行")),
        Err(e) => {
            sink.log(&format!("[{label}] ✗ {e}"), 3);
            (format!("{label}：{e}"), e)
        }
    }
}

/// 读取自动发现的 VIP 材料（BackendBridge 里存着）。
///
/// 来源：选择引导文件时 ip_discover 扫描目录自动填进去的。这里只是把它交给每个 EDL 动作。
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
        message: message.chars().take(500).collect(),
        duration_ms: 0,
    };
    let _ = kun_app::diag::FlashHistory::new().append(record.clone());
    edl_job::report_flash_record_public(record);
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

/// 同步执行一条 adb/fastboot 命令并把结果写进操作日志。
fn run_tool_logged(label: &str, exe: &std::path::Path, args: &[&str]) -> (String, String) {
    let result = tools::run(exe, args);
    let (status, output) = match result {
        Ok(out) => (
            if out.ok { format!("{label}：完成") } else { format!("{label}：退出码 {:?}", out.status) },
            out.combined(),
        ),
        Err(e) => (format!("{label}：失败"), e),
    };
    if let Some(sink) = ui_sink() {
        sink.log(&format!("[{label}] {status}"), if status.contains("失败") { 3 } else { 1 });
        for line in output.lines().filter(|l| !l.trim().is_empty()).take(24) {
            sink.log(&format!("  {line}"), 0);
        }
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

        let mut script = String::from("@echo off\r\n");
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
        if auto_run {
            script.push_str(&format!("\"{}\"\r\n", exe));
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let script_path = std::env::temp_dir().join(format!("kunclient-console-{}-{}.cmd", std::process::id(), stamp));
        if let Err(e) = std::fs::write(&script_path, script.as_bytes()) {
            return ("打开命令行失败".to_string(), format!("写入临时脚本失败：{e}"));
        }

        match std::process::Command::new("cmd.exe")
            .args(["/D", "/K"])
            .arg(&script_path)
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
        {
            Ok(_) => ("已打开命令行".to_string(), format!("{exe} @ {dir}")),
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
                format!("生成 OCDT 失败：{status}")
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

/// 主窗口首次显示时居中（Slint 默认位置可能沿用上次的窗口位置）。
fn center_main_window(window: &slint::Window) {
    #[cfg(target_os = "windows")]
    {
        unsafe extern "system" {
            fn GetSystemMetrics(index: i32) -> i32;
        }
        unsafe {
            // 用窗口的首选尺寸（1200×760）居中：以前写死 920×590，1200×760 的窗会偏右下。
            let x = (GetSystemMetrics(0) - 1200) / 2;
            let y = (GetSystemMetrics(1) - 760) / 2;
            window.set_position(slint::LogicalPosition::new(x.max(0) as f32, y.max(0) as f32));
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = window;
}

fn handle_menu_action(action: &str) -> (String, String) {
    let context = menu_ctx();
    match action {
        // ── 窗口 / 系统 ──────────────────────────────────────────────
        "devmgmt" => open_device_manager(),
        "confirm-pending" => ("等待再次点击确认".to_string(), String::new()),
        "stop" => {
            if MTK_BUSY.load(std::sync::atomic::Ordering::SeqCst) {
                if let Some(sink) = ui_sink() {
                    sink.log("[MTK] 串口任务进行中，CLI 正在读写设备，请等待本轮完成（暂不支持中途停止）", 2);
                }
                return ("MTK 任务进行中".into(), String::new());
            }
            let Some(state) = EDL_STATE.get() else {
                return ("没有可停止的任务".into(), String::new());
            };
            match ui_sink() {
                Some(sink) => {
                    if edl_job::request_cancel(state, &sink) {
                        ("已请求停止".to_string(), "正在等待当前数据块结束".to_string())
                    } else {
                        sink.log("没有正在跑的长任务", 2);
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
            match edl_bridge::available_ports() {
                Ok(ports) if ports.is_empty() => {
                    sink.log("[端口] 没有发现串口：设备是否已进 9008？驱动装好了吗？", 2);
                    ("未发现可用串口".to_string(), "（空）".to_string())
                }
                Ok(ports) => {
                    sink.log(&format!("[端口] 发现 {} 个串口：{}", ports.len(), ports.join(" / ")), 1);
                    let first = ports.first().cloned().unwrap_or_else(|| "串口".to_string());
                    let model: Vec<slint::SharedString> =
                        ports.iter().map(|p| p.as_str().into()).collect();
                    let window = sink.window.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(app) = window.upgrade() {
                            let bridge = app.global::<DeviceBridge>();
                            bridge.set_ports(ModelRc::new(VecModel::from(model)));
                            bridge.set_port_value(first.into());
                        }
                    });
                    (format!("发现 {} 个串口", ports.len()), ports.join("\n"))
                }
                Err(e) => {
                    sink.log(&format!("[端口] 枚举失败：{e}"), 3);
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
                        sink.log("[ADB] 没有在线设备（USB 调试开了吗？授权弹窗点了吗？）", 2);
                    }
                    ("未发现 ADB 设备".to_string(), String::new())
                }
                Ok(devices) => {
                    let list: Vec<String> = devices
                        .iter()
                        .map(|d| format!("{}  {}  {}", d.serial, d.model, d.device))
                        .collect();
                    if let Some(sink) = ui_sink() {
                        for line in &list {
                            sink.log(&format!("[ADB] {line}"), 1);
                        }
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
                        sink.log(&format!("[ADB] {e}"), 3);
                    }
                    ("adb 执行失败".to_string(), e)
                }
            }
        }
        "fastboot-devices" => {
            let paths = tools::ToolsPaths::detect();
            match tools::fastboot_devices(&paths) {
                Ok(devices) if devices.is_empty() => {
                    if let Some(sink) = ui_sink() {
                        sink.log("[Fastboot] 没有在线设备（设备在 Bootloader 吗？）", 2);
                    }
                    ("未发现 fastboot 设备".to_string(), String::new())
                }
                Ok(devices) => {
                    if let Some(sink) = ui_sink() {
                        for serial in &devices {
                            sink.log(&format!("[Fastboot] {serial}"), 1);
                        }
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
                    (format!("发现 {} 台 fastboot 设备", devices.len()), devices.join("\n"))
                }
                Err(e) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[Fastboot] {e}"), 3);
                    }
                    ("fastboot 执行失败".to_string(), e)
                }
            }
        }
        "device-info" => dispatch_single("adb info-all"),
        "tools-check" => dispatch_single("tools check"),
        // ── 投屏 ────────────────────────────────────────────────────
        "scrcpy-start" => {
            let paths = tools::ToolsPaths::detect();
            let serial = tools::adb_devices(&paths).ok().and_then(|d| d.first().map(|x| x.serial.clone()));
            match tools::scrcpy_start(&paths, serial.as_deref(), &[]) {
                Ok(child) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[投屏] 已启动 scrcpy（pid {}）", child.id()), 1);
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
        "reboot-edl" => reboot_chain("EDL"),
        "connect-read-gpt" => {
            // C++ 的「连接并读分区」：连接 → 读 GPT → 首次回填设备信息
            submit_edl("连接并读分区", "read-gpt", Vec::new())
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
                        sink.log(&format!("日志已导出 → {}", path.display()), 1);
                    }
                    ("日志已导出".to_string(), path.display().to_string())
                }
                Err(e) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("导出日志失败：{e}"), 3);
                    }
                    ("导出日志失败".to_string(), e.to_string())
                }
            }
        }
        "preflight" => {
            let context = menu_ctx();
            if context.dir.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("[预检计划] ✗ 请先「选择资料」指定含 rawprogram XML 的目录", 3);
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
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[预检计划] {status}"), 1);
                        for line in output.lines().take(20) {
                            sink.log(&format!("  {line}"), 0);
                        }
                    }
                    (status, output)
                }
                Err(e) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[预检计划] ✗ {e}"), 3);
                    }
                    ("预检失败".to_string(), e)
                }
            }
        }
        // ── EDL 维护动作（后台 + 逐行日志）───────────────────────────
        "read-gpt" => submit_edl("读分区表", "read-gpt", Vec::new()),
        "read-gpt-file" => {
            // 「读取 GPT 文件」：读 GPT 并把原始 bin 落到状态目录
            let out_dir = state_dir().join("gpt");
            let _ = std::fs::create_dir_all(&out_dir);
            let out = out_dir.join(format!("gpt_main{}.bin", context.lun));
            submit_edl(
                "读取 GPT 文件",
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
                    sink.log("[导出分区表] ✗ 还没有分区表，先读分区表", 3);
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
                        sink.log(&format!("分区表已导出 → {}", path.display()), 1);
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
        "read-version" => submit_edl("读版本信息", "read-version", Vec::new()),
        "storage-info" => submit_edl("读取存储信息", "storage-info", Vec::new()),
        "chip-info" => submit_edl("字库牌子", "chip-info", Vec::new()),
        "edl-info" => submit_edl("读取设备信息", "info", Vec::new()),
        "edl-reboot" => submit_edl("Firehose 重启", "reboot", Vec::new()),
        "edl-reboot-system" => submit_edl(
            "Firehose 重启到系统",
            "reboot-to",
            vec!["--target".into(), "system".into()],
        ),
        "edl-reboot-recovery" => submit_edl(
            "Firehose 重启到 Recovery",
            "reboot-to",
            vec!["--target".into(), "recovery".into()],
        ),
        "edl-reboot-fastbootd" => submit_edl(
            "Firehose 重启到 FastbootD",
            "reboot-to",
            vec!["--target".into(), "fastbootd".into()],
        ),
        "check-bcb" => submit_edl("检查 BCB 残留", "check-bcb", Vec::new()),
        "sample-verify" => submit_edl("采样校验", "sample", Vec::new()),
        "factory-reset" => submit_edl("恢复出厂", "factory-reset", Vec::new()),
        "oem-unlock" => submit_edl("强开 OEM 解锁", "oem-unlock", Vec::new()),
        "format-disk" => submit_edl("格式化磁盘", "format-disk", Vec::new()),
        "erase-lun" => submit_edl("整盘清零", "erase-lun", Vec::new()),
        "clear-bcb" => submit_edl("清除 BCB 残留", "clear-bcb", Vec::new()),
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
            let out = state_dir().join("backup").to_string_lossy().into_owned();
            submit_edl("读分区（备份）", "read", vec!["--out".into(), out.clone()])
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
                let message = format!(
                    "找不到 {} —— 先用「读取 GPT 文件」导出一份，再放到资料目录里",
                    candidate.display()
                );
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[写回 GPT] ✗ {message}"), 3);
                }
                return ("写回 GPT：缺少文件".to_string(), message);
            }
            submit_edl(
                "写回 GPT",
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
                "读取 GPT 文件",
                "read-gpt",
                vec!["--output".into(), out.to_string_lossy().into_owned()],
            )
        }
        "mtk-da" => {
            if context.dir.is_empty() {
                return ("请先选择 MTK 固件目录".into(), String::new());
            }
            let da = find_first_with_ext(&context.dir, &["bin", "da"]);
            match da {
                Some(path) => {
                    dispatch_single(&format!("cli mtk da --file \"{}\"", path.display()))
                }
                None => ("没找到 MTK DA 文件".into(), "目录里需要有 DA 二进制".into()),
            }
        }
        // ── MTK 模式按钮（BROM/DA + scatter）──────────────────────
        //
        // 🔴 这些必须走 MTK 自己的链路。之前 MTK 模式的「读分区表」走的是
        //    m:connect-read-gpt（高通 EDL），在 MTK 设备上必然超时 ——
        //    用户看到的就是「点了没反应」。
        //
        // 「读分区表」在 MTK 下：**优先从设备读真实 GPT**（BROM/DA → `mtk partitions`），
        // 设备不在线或没选 DA/端口时回退到本地 scatter（不需要设备）。
        "mtk-read-table" => {
            // 1) 设备分区表（真实 GPT + preloader 备份分区）
            if let Ok(extra) = mtk_device_args() {
                let mut args = vec!["mtk".to_string(), "partitions".to_string()];
                args.extend(extra);
                let (status, output) = run_mtk_parse("MTK 读分区表", &args);
                if let Some(data) = mtk_event_data(&output, "mtkPartitions") {
                    let count = apply_mtk_device_partitions(&data);
                    let summary = format!("从设备读取到 {count} 个分区，已铺入分区表");
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[MTK] {summary}"), 1);
                    }
                    return ("MTK 读分区表：完成".into(), summary);
                }
                if let Some(sink) = ui_sink() {
                    sink.log(
                        &format!("[MTK] 设备分区表读取失败（{status}），回退到本地 scatter 解析"),
                        2,
                    );
                }
            }
            // 2) 回退：本地 scatter
            let context = menu_ctx();
            if context.dir.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log(
                        "[MTK] ✗ 没读到设备分区表，也没有「资料目录」可解析 scatter（请连接设备并选好端口/DA，或选 MTK 固件目录）",
                        3,
                    );
                }
                return ("MTK 读分区表：缺少设备连接与固件目录".into(), String::new());
            }
            let Some(scatter) = find_mtk_scatter(&context.dir) else {
                if let Some(sink) = ui_sink() {
                    sink.log(
                        "[MTK] ✗ 目录里没找到 scatter（scatter*.txt / MTK_AllInOne_DA 配套的 scatter.xml）",
                        3,
                    );
                }
                return ("MTK 读分区表：找不到 scatter".into(), String::new());
            };
            if let Some(sink) = ui_sink() {
                sink.log(&format!("[MTK] 解析 scatter：{}", scatter.display()), 2);
            }
            let info = kun_mtk::scatter::parse_file(&scatter);
            if !info.valid {
                let message = if info.error_message.is_empty() {
                    "scatter 解析失败".to_string()
                } else {
                    info.error_message.clone()
                };
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[MTK] ✗ {message}"), 3);
                }
                return ("MTK 读分区表：scatter 无效".into(), message);
            }
            let count = apply_scatter_partitions(&info);
            publish_mtk_scatter_reading(&info, count);
            let total: u64 = info.partitions.iter().map(|p| p.size).sum();
            let summary = format!(
                "平台 {}，存储 {}，{} 个分区（合计 {}），已铺入分区表",
                if info.chip_name.is_empty() { "未知" } else { &info.chip_name },
                if info.storage_name.is_empty() { "?" } else { &info.storage_name },
                count,
                human_size(total)
            );
            if let Some(sink) = ui_sink() {
                sink.log(&format!("[MTK] {summary}"), 1);
                for warning in info.warnings.iter().take(5) {
                    sink.log(&format!("  ⚠ {warning}"), 2);
                }
            }
            ("MTK 读分区表：完成".into(), summary)
        }
        // MTK 读分区：按勾选分区从设备读回字节（真实 BROM/DA 链路，CLI `mtk read`）
        "mtk-read-partition" => {
            let label = "MTK 读分区";
            let names = checked_partition_names();
            if names.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("[MTK 读分区] ✗ 请先勾选要读出的分区", 3);
                }
                return ("MTK 读分区：没有勾选分区".into(), String::new());
            }
            let extra = match mtk_device_args() {
                Ok(v) => v,
                Err((title, detail)) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[{label}] ✗ {detail}"), 3);
                    }
                    return (format!("{label}：{title}"), detail);
                }
            };
            let out_dir = state_dir().join("mtk-dumps");
            if let Err(e) = std::fs::create_dir_all(&out_dir) {
                let message = format!("创建输出目录失败：{}：{e}", out_dir.display());
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[{label}] ✗ {message}"), 3);
                }
                return (format!("{label}：写文件失败"), message);
            }
            if let Some(sink) = ui_sink() {
                sink.log(
                    &format!("[{label}] 开始读取 {} 个分区 → {}", names.len(), out_dir.display()),
                    2,
                );
            }
            let mut ok_names = Vec::new();
            let mut failed = Vec::new();
            for name in &names {
                let out = out_dir.join(format!("{name}.img"));
                let mut args = vec!["mtk".to_string(), "read".to_string()];
                args.extend(extra.clone());
                args.push("--partition".into());
                args.push(name.clone());
                args.push("--out".into());
                args.push(out.to_string_lossy().into_owned());
                let (status, output) = run_mtk_cmd(label, &args);
                if mtk_event_data(&output, "mtkRead").is_some() {
                    ok_names.push(name.clone());
                } else {
                    failed.push(format!("{name}（{status}）"));
                }
            }
            // 读出的转储回填到表格「文件名」列，用户能看到文件落在哪
            if !ok_names.is_empty() {
                if let Some(store) = PARTITIONS.get() {
                    if let Ok(mut rows) = store.lock() {
                        for entry in rows.iter_mut() {
                            if ok_names.iter().any(|n| n == &entry.name) {
                                entry.image = out_dir
                                    .join(format!("{}.img", entry.name))
                                    .to_string_lossy()
                                    .into_owned();
                            }
                        }
                    }
                }
                push_partitions_with(None);
            }
            let summary = format!(
                "读出 {}/{} 个分区 → {}",
                ok_names.len(),
                names.len(),
                out_dir.display()
            );
            if let Some(sink) = ui_sink() {
                let level = if failed.is_empty() { 1 } else { 2 };
                sink.log(
                    &format!("[{label}] {} {summary}", if failed.is_empty() { "✓" } else { "⚠" }),
                    level,
                );
                if !failed.is_empty() {
                    sink.log(&format!("  失败：{}", failed.join("、")), 3);
                }
            }
            if failed.is_empty() {
                ("MTK 读分区：完成".into(), summary)
            } else {
                (
                    "MTK 读分区：部分失败".into(),
                    format!("{summary}；失败：{}", failed.join("、")),
                )
            }
        }
        // MTK 擦分区：按勾选分区走 BROM/DA 擦除（CLI `mtk erase --yes`）
        "mtk-erase-selected" => {
            let label = "MTK 擦分区";
            let names = checked_partition_names();
            if names.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("[MTK 擦分区] ✗ 请先勾选要擦除的分区", 3);
                }
                return ("MTK 擦分区：没有勾选分区".into(), String::new());
            }
            // 保护分区护栏：preloader / GPT 这类关键分区擦掉后设备无法再引导，直接拒绝。
            let protected: Vec<&str> = names
                .iter()
                .filter(|n| is_mtk_protected_partition(n))
                .map(|s| s.as_str())
                .collect();
            if !protected.is_empty() {
                let detail = format!(
                    "{} 是关键分区（preloader / GPT），禁止擦除；请取消勾选后再试。",
                    protected.join("、")
                );
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[{label}] ✗ {detail}"), 3);
                }
                return ("MTK 擦分区：包含关键分区".into(), detail);
            }
            let extra = match mtk_device_args() {
                Ok(v) => v,
                Err((title, detail)) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[{label}] ✗ {detail}"), 3);
                    }
                    return (format!("{label}：{title}"), detail);
                }
            };
            let mut args = vec!["mtk".to_string(), "erase".to_string()];
            args.extend(extra);
            args.push("--partition".into());
            args.push(names.join(","));
            args.push("--yes".into());
            if let Some(sink) = ui_sink() {
                sink.log(&format!("[{label}] 开始擦除 {} 个分区…", names.len()), 2);
            }
            let (status, output) = run_mtk_cmd(label, &args);
            if mtk_event_data(&output, "mtkErase").is_some() {
                if let Some(sink) = ui_sink() {
                    sink.log(
                        &format!("[{label}] ✓ 已擦除 {} 个分区：{}", names.len(), names.join("、")),
                        1,
                    );
                }
                (
                    "MTK 擦分区：完成".into(),
                    format!("已擦除 {} 个分区：{}", names.len(), names.join("、")),
                )
            } else {
                (
                    "MTK 擦分区：失败".into(),
                    format!("{status}：{}", output.lines().last().unwrap_or("")),
                )
            }
        }
        "mtk-flash" => {
            // 完整链路：scatter 解析 → 生成 jobs.json → 调 kunclient-cli mtk flash
            let context = menu_ctx();
            if context.dir.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("[MTK 刷写] ✗ 请先选择 MTK 固件目录（含 scatter 文件）", 3);
                }
                return ("MTK 刷写：缺少固件目录".into(), String::new());
            }
            let Some(scatter) = find_mtk_scatter(&context.dir) else {
                if let Some(sink) = ui_sink() {
                    sink.log(
                        "[MTK 刷写] ✗ 目录里没找到 scatter 文件（scatter*.txt / MTK_AllInOne_DA 配套的 scatter）",
                        3,
                    );
                }
                return ("MTK 刷写：找不到 scatter".into(), String::new());
            };
            if let Some(sink) = ui_sink() {
                sink.log(&format!("[MTK 刷写] 解析 scatter：{}", scatter.display()), 2);
            }
            let info = kun_mtk::scatter::parse_file(&scatter);
            if !info.valid {
                let message = if info.error_message.is_empty() {
                    "scatter 解析失败".to_string()
                } else {
                    info.error_message.clone()
                };
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[MTK 刷写] ✗ {message}"), 3);
                }
                return ("MTK 刷写：scatter 无效".into(), message);
            }
            if let Some(sink) = ui_sink() {
                sink.log(
                    &format!(
                        "[MTK 刷写] 平台 {}，存储 {}，共 {} 个分区",
                        if info.chip_name.is_empty() { "未知" } else { &info.chip_name },
                        if info.storage_name.is_empty() { "?" } else { &info.storage_name },
                        info.partitions.len()
                    ),
                    1,
                );
                for warning in info.warnings.iter().take(5) {
                    sink.log(&format!("  ⚠ {warning}"), 2);
                }
            }

            // 生成 jobs.json（只保留有镜像文件且文件真实存在的分区）
            let mut jobs = Vec::new();
            let mut skipped = Vec::new();
            for part in &info.partitions {
                if part.name.trim().is_empty() {
                    continue;
                }
                // 保数据：跳过 userdata / metadata（含 _a/_b 槽位后缀）
                if context.keep_data {
                    let bare = part
                        .name
                        .trim()
                        .trim_end_matches("_a")
                        .trim_end_matches("_b")
                        .to_ascii_lowercase();
                    if bare == "userdata" || bare == "metadata" {
                        skipped.push(format!("{}（保数据跳过）", part.name));
                        continue;
                    }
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
                    "partition": part.name,
                    "file_path": path.to_string_lossy(),
                    "addr": part.start_address,
                    "size": part.size,
                    "region": part.region,
                }));
            }
            if jobs.is_empty() {
                let message = format!(
                    "scatter 里没有可刷写的分区（跳过 {} 个）",
                    skipped.len()
                );
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[MTK 刷写] ✗ {message}"), 3);
                }
                return ("MTK 刷写：没有可刷分区".into(), message);
            }
            if let Some(sink) = ui_sink() {
                sink.log(
                    &format!(
                        "[MTK 刷写] 作业清单：{} 个分区可刷，跳过 {} 个",
                        jobs.len(),
                        skipped.len()
                    ),
                    1,
                );
                for item in skipped.iter().take(8) {
                    sink.log(&format!("  跳过 {item}"), 2);
                }
            }

            let jobs_path = state_dir().join("mtk-jobs.json");
            let _ = std::fs::create_dir_all(state_dir());
            let body = serde_json::Value::Array(jobs.clone());
            if let Err(e) = std::fs::write(
                &jobs_path,
                serde_json::to_string_pretty(&body).unwrap_or_default(),
            ) {
                let message = format!("写 jobs.json 失败：{e}");
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[MTK 刷写] ✗ {message}"), 3);
                }
                return ("MTK 刷写：写清单失败".into(), message);
            }
            if let Some(sink) = ui_sink() {
                sink.log(&format!("  清单已写入 {}", jobs_path.display()), 2);
            }

            // 端口 / DA / Preloader / Auth（含 --xml 选项）统一由 mtk_device_args 生成
            let extra = match mtk_device_args() {
                Ok(v) => v,
                Err((title, detail)) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[MTK 刷写] ✗ {detail}"), 3);
                    }
                    return (format!("MTK 刷写：{title}"), detail);
                }
            };
            let mut args = vec!["mtk".to_string(), "flash".to_string()];
            args.extend(extra);
            args.push("--jobs".into());
            args.push(jobs_path.to_string_lossy().into_owned());
            args.push("--yes".into());
            if let Some(sink) = ui_sink() {
                sink.log("[MTK 刷写] 开始刷写（真实 BROM/DA 链路，耗时较长）…", 2);
            }
            // 对齐参考实现的分区表刷写态：开始前清掉上一轮、把本次作业的分区全部
            // 标成「等待中」；随后 CLI 的 mtkRowStatus 事件逐行推进
            // 刷写中(旋转弧+百分比) → 完成(✓)/失败(✗)，并自动滚到正在刷写的那一行。
            let job_names: Vec<String> = jobs
                .iter()
                .filter_map(|j| j.get("name").and_then(Value::as_str).map(str::to_string))
                .collect();
            crate::partition_status::begin(&job_names);
            push_partitions_with(None);
            let (status, output) = run_mtk_cmd("MTK 刷写", &args);
            let Some(data) = mtk_event_data(&output, "mtkFlash") else {
                crate::partition_status::finish(ui_sink().as_ref());
                let last = output.lines().last().unwrap_or("").trim();
                if let Some(sink) = ui_sink() {
                    sink.log("[MTK 刷写] ✗ 刷写失败", 3);
                    if !last.is_empty() {
                        sink.log(&format!("  {last}"), 0);
                    }
                }
                return ("MTK 刷写：失败".into(), format!("{status}：{last}"));
            };
            crate::partition_status::finish(ui_sink().as_ref());
            let written = data
                .get("written")
                .and_then(|v| v.as_u64())
                .unwrap_or(jobs.len() as u64);
            let total_jobs = data
                .get("jobs")
                .and_then(|v| v.as_u64())
                .unwrap_or(jobs.len() as u64);
            let mut summary = format!("已写入 {written}/{total_jobs} 个分区");
            if context.auto_reboot {
                if let Some(sink) = ui_sink() {
                    sink.log("[MTK 刷写] 自动重启到系统…", 2);
                }
                let mut rb = vec!["mtk".to_string(), "reboot".to_string()];
                if let Ok(extra_rb) = mtk_device_args() {
                    rb.extend(extra_rb);
                }
                rb.push("--mode".into());
                rb.push("normal".into());
                let (reboot_status, reboot_out) = run_mtk_cmd("MTK 重启", &rb);
                if mtk_event_data(&reboot_out, "mtkReboot").is_some() {
                    summary.push_str("，已重启到系统");
                } else {
                    let detail = format!("自动重启失败（{reboot_status}）");
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[MTK 刷写] ⚠ {detail}"), 2);
                    }
                    summary.push_str(&format!("，{detail}"));
                }
            }
            if let Some(sink) = ui_sink() {
                sink.log(&format!("[MTK 刷写] ✓ {summary}"), 1);
            }
            ("MTK 刷写：完成".into(), summary)
        }
        "flash-package" => {
            if context.dir.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("[写入分区] ✗ 请先在「资料目录」选择固件包目录", 3);
                }
                return ("写入分区：缺少资料目录".into(), String::new());
            }
            let mut extra = vec!["--package".into(), context.dir.clone()];
            if context.keep_data {
                // 保数据：跳过 userdata / metadata（由 CLI 的 rawprogram 过滤实现）
                extra.push("--keep-data".into());
            }
            if context.auto_reboot {
                extra.push("--reboot".into());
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
                sink.log("[MI 助手恢复出厂] 设备需在 fastboot 模式；这条会清 userdata", 2);
            }
            fastboot_chain("MI 恢复出厂", &[&["-w"]])
        }
        // ── Fastboot 工具 ───────────────────────────────────────
        "fb-switch-slot" => {
            let (a, b) = fastboot_slot_state();
            let target = if b > a { "a" } else { "b" };
            if let Some(sink) = ui_sink() {
                sink.log(&format!("[FB 切换插槽] 当前 a={a} b={b}，切到 {target}"), 2);
            }
            fastboot_chain("FB 切换插槽", &[&["--set-active", target]])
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
        // ── 小米线刷（FB 模式「查找分区」）────────────────────────
        //
        // 小米线刷包的分区清单来自**本地脚本**，不需要设备在线：
        //   · rawprogram*.xml —— 与 EDL 同一份解析器；
        //   · flash_all.bat / flash_all_lock.bat —— 逐行扫
        //     `fastboot flash <分区> <镜像>`（`%%i` 变量行跳过）。
        // 两种都命中时合并（同名分区取脚本里的镜像路径，正是要刷的文件）。
        "fb-parse-script" => {
            let context = menu_ctx();
            if context.dir.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("[小米线刷] ✗ 请先在「资料目录」选小米线刷包目录", 3);
                }
                return ("小米线刷：缺少刷机包目录".into(), String::new());
            }
            let dir = std::path::PathBuf::from(&context.dir);
            if !dir.is_dir() {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[小米线刷] ✗ 目录不存在：{}", context.dir), 3);
                }
                return ("小米线刷：目录不存在".into(), String::new());
            }

            // ① 目录里的 rawprogram XML（可能没有 —— 小米包通常只有 bat）
            let xml_paths = kun_storage::rawprogram::discover(&context.dir)
                .map(|found| found.paths)
                .unwrap_or_default();

            // ② flash_all*.bat 解析：`fastboot flash <分区> <镜像>`（%~dp0 相对包根）
            let mut bat_rows: Vec<(String, String, u64)> = Vec::new();
            let mut bat_files = 0usize;
            let mut bat_lines_seen = 0usize;
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.filter_map(|e| e.ok()) {
                    let path = entry.path();
                    let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                    if !(name.starts_with("flash_all") && name.ends_with(".bat")) || !path.is_file() {
                        continue;
                    }
                    bat_files += 1;
                    let Ok(body) = std::fs::read_to_string(&path) else { continue };
                    bat_lines_seen += body.lines().count();
                    for (part, image) in parse_fastboot_flash_lines(&body) {
                        let image_path = dir.join(&image);
                        let size = std::fs::metadata(&image_path).map(|m| m.len()).unwrap_or(0);
                        bat_rows.push((part, image_path.to_string_lossy().into_owned(), size));
                    }
                }
            }

            // ③ 铺表：XML 命中则用 rawprogram 计划（带 LUN/扇区），bat 行合并进去。
            if !xml_paths.is_empty() {
                match load_rawprogram_xml_paths(&xml_paths) {
                    Ok(count) => {
                        let bat_count = bat_rows.len();
                        merge_fastboot_script_rows(bat_rows);
                        let message = format!(
                            "已解析刷机脚本：{} 个 XML（{count} 项）+ {bat_files} 个 flash_all 脚本（{bat_count} 条 flash 命令）",
                            xml_paths.len()
                        );
                        if let Some(sink) = ui_sink() {
                            sink.log(&format!("[小米线刷] {message}"), 1);
                        }
                        return ("小米线刷：脚本解析完成".into(), message);
                    }
                    Err(err) => {
                        if let Some(sink) = ui_sink() {
                            sink.log(&format!("[小米线刷] XML 解析失败：{err}；退回 bat 解析"), 3);
                        }
                    }
                }
            }
            if bat_rows.is_empty() {
                let message = format!(
                    "目录里没有 rawprogram XML，也没有可解析的 flash_all*.bat（扫过 {bat_lines_seen} 行）"
                );
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[小米线刷] ✗ {message}"), 3);
                }
                return ("小米线刷：没有可解析脚本".into(), message);
            }
            apply_fastboot_script_rows(&bat_rows);
            let message = format!(
                "已解析 {bat_files} 个 flash_all 脚本：{} 条 flash 命令（无 XML）",
                bat_rows.len()
            );
            if let Some(sink) = ui_sink() {
                sink.log(&format!("[小米线刷] {message}"), 1);
            }
            ("小米线刷：脚本解析完成".into(), message)
        }
        "shortcut-list" => {
            // 快捷指令清单：把所有 m: 动作列出来（给「快捷指令」菜单项用）
            let items: &[&str] = &[
                "m:reboot-system", "m:reboot-edl", "m:reboot-recovery", "m:reboot-fastbootd",
                "m:reboot-fastboot", "m:kick-edl-mi", "m:kick-edl-lenovo", "m:kick-edl-oem",
                "m:mi-factory-reset", "m:fb-switch-slot", "m:fb-getvar-all",
                "m:root-adb-enable", "m:root-diag-port", "m:adb-mtp", "m:install-apk",
                "m:scrcpy-start", "m:gen-ocdt",
            ];
            (
                format!("共 {} 条快捷指令", items.len()),
                items.iter().map(|s| s.trim_start_matches("m:")).collect::<Vec<_>>().join("\n"),
            )
        }
        // ── ROOT / ADB ──────────────────────────────────────────
        "root-adb-enable" => {
            // 先 adb root，再改 adb_enabled / development_settings_enabled
            let paths = tools::ToolsPaths::detect();
            let Some(serial) = first_adb_serial(&paths) else {
                if let Some(sink) = ui_sink() {
                    sink.log("[ROOT 开启 USB 调试] ✗ 没有 ADB 设备", 3);
                }
                return ("ROOT 开启 USB 调试：没有设备".to_string(), String::new());
            };
            if let Some(sink) = ui_sink() {
                sink.log("[ROOT 开启 USB 调试] 先 adb root 提权…", 2);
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
                for line in &out {
                    for l in line.lines() {
                        if !l.trim().is_empty() {
                            sink.log(&format!("  {l}"), 0);
                        }
                    }
                }
            }
            ("ROOT 开启 USB 调试：已下发".to_string(), out.join("\n"))
        }
        "root-diag-port" => {
            // 开高通诊断端口（基带端口），改 persist.sys.usb.config
            let paths = tools::ToolsPaths::detect();
            let Some(serial) = first_adb_serial(&paths) else {
                if let Some(sink) = ui_sink() {
                    sink.log("[ROOT 开启高通基带端口] ✗ 没有 ADB 设备", 3);
                }
                return ("ROOT 开启高通基带端口：没有设备".to_string(), String::new());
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
                sink.log("[ROOT 开启高通基带端口] 已下发 diag,adb；设备管理器应出现 Qualcomm HS-USB Diagnostics", 1);
                for line in &out {
                    for l in line.lines().filter(|l| !l.trim().is_empty()) {
                        sink.log(&format!("  {l}"), 0);
                    }
                }
            }
            ("已开启诊断端口".to_string(), out.join("\n"))
        }
        "adb-mtp" => {
            // 切到文件传输（MTP）
            let paths = tools::ToolsPaths::detect();
            let Some(serial) = first_adb_serial(&paths) else {
                if let Some(sink) = ui_sink() {
                    sink.log("[ADB 切换文件传输] ✗ 没有 ADB 设备", 3);
                }
                return ("ADB 切换文件传输：没有设备".to_string(), String::new());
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
                sink.log("[ADB 切换文件传输] 已切到 MTP", 1);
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
                    sink.log("[安装 APK] 已取消", 2);
                }
                return ("安装 APK：已取消".to_string(), String::new());
            };
            run_tool_logged("安装 APK", &tools::ToolsPaths::detect().adb, &["install", "-r", &path])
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
                sink.log("[分析 LUN] 该功能已下线（2026-12-13 用户要求移除）", 3);
            }
            ("分析 LUN：该功能已下线".to_string(), String::new())
        }
        "cloud-extract" => {
            if let Some(sink) = ui_sink() {
                sink.log(
                    "[云提取] 需要先从云目录下载固件；本版只支持本地解包，请用「解包OFP」",
                    2,
                );
            }
            ("云提取：需先下载固件".to_string(), String::new())
        }
        "unpack-ofp" => {
            let dir = menu_ctx().dir;
            if dir.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("[解包OFP] ✗ 请先在「资料目录」选择含 OFP/OPS 的目录", 3);
                }
                return ("解包OFP：缺少资料目录".to_string(), String::new());
            }
            match find_first_with_ext(&dir, &["ofp", "ops", "ozip"]) {
                Some(file) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(
                            &format!(
                                "[解包OFP] 解析 {}（{}）",
                                file.display(),
                                std::fs::metadata(&file)
                                    .map(|m| edl_job::human_bytes(m.len()))
                                    .unwrap_or_else(|_| "?".to_string())
                            ),
                            1,
                        );
                    }
                    // 真实解析（kun-storage::oppackage，有单测）
                    let info = match kun_storage::oppackage::inspect(&file) {
                        Ok(v) => v,
                        Err(e) => {
                            if let Some(sink) = ui_sink() {
                                sink.log(&format!("[解包OFP] ✗ {e}"), 3);
                            }
                            return ("解包OFP：解析失败".to_string(), e);
                        }
                    };
                    if let Some(sink) = ui_sink() {
                        sink.log(
                            &format!(
                                "[解包OFP] 格式：{}；共 {} 个条目，其中镜像 {} 个（合计 {}）",
                                info.kind.label(),
                                info.entries.len(),
                                info.images().count(),
                                edl_job::human_bytes(info.total_image_bytes())
                            ),
                            1,
                        );
                        if !info.device.is_empty() || !info.version.is_empty() {
                            sink.log(
                                &format!("  机型：{}  版本：{}", 
                                    if info.device.is_empty() { "未知" } else { &info.device },
                                    if info.version.is_empty() { "未知" } else { &info.version }),
                                2,
                            );
                        }
                    }
                    if info.kind == kun_storage::oppackage::PackageKind::Raw {
                        if let Some(sink) = ui_sink() {
                            sink.log(
                                "[解包OFP] ✗ 这不是 ZIP 容器（OFP/OPS 正常都是 ZIP）—— 可能是别的格式或文件损坏",
                                3,
                            );
                        }
                        return ("解包OFP：不是 ZIP 容器".to_string(), String::new());
                    }
                    let out_dir = std::path::Path::new(&dir).join("ofp-out");
                    let (ok, failed) = kun_storage::oppackage::extract_all_images(&file, &out_dir);
                    if let Some(sink) = ui_sink() {
                        for path in &ok {
                            sink.log(&format!("  ✓ {path}"), 0);
                        }
                        for e in &failed {
                            sink.log(&format!("  ✗ {e}"), 3);
                        }
                        sink.log(&format!("  输出目录：{}", out_dir.display()), 2);
                    }
                    if ok.is_empty() {
                        return ("解包OFP：没有解出镜像".to_string(), failed.join("\n"));
                    }
                    (
                        format!("解包OFP：已解出 {} 个镜像", ok.len()),
                        ok.join("\n"),
                    )
                }
                None => {
                    if let Some(sink) = ui_sink() {
                        sink.log("[解包OFP] ✗ 目录里没有 .ofp / .ops / .ozip", 3);
                    }
                    ("解包OFP：找不到文件".to_string(), String::new())
                }
            }
        }
        // 🔴 2026-12-13 用户要求删除「修改分区」「Cust制作」入口 —— 按钮已移除。
        //    保留分支只为兼容外部脚本调用，且明确告知已下线。
        "modify-partition" => {
            if let Some(sink) = ui_sink() {
                sink.log("[修改分区] 该功能已下线（2026-12-13 用户要求移除）", 3);
            }
            ("修改分区：该功能已下线".to_string(), String::new())
        }
        "rec-tools" => {
            if let Some(sink) = ui_sink() {
                sink.log("[Rec功能] 刷入 recovery：需要 recovery.img + fastboot 模式", 2);
            }
            let dir = menu_ctx().dir;
            let img = std::path::Path::new(&dir).join("recovery.img");
            if !img.is_file() {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[Rec功能] ✗ 找不到 {}", img.display()), 3);
                }
                return ("Rec功能：找不到 recovery.img".to_string(), String::new());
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
                sink.log("[Cust制作] 该功能已下线（2026-12-13 用户要求移除）", 3);
            }
            ("Cust制作：该功能已下线".to_string(), String::new())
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
            let label = "检测 MTK 端口";
            let mut coms: Vec<String> = Vec::new();
            let mut lines: Vec<String> = Vec::new();
            let mut first_stage = String::new();
            match edl_bridge::run_cli_command(&["mtk".to_string(), "scan".to_string()]) {
                Ok((_status, output)) => {
                    if let Some(data) = mtk_event_data(&output, "mtkDevices") {
                        if let Some(list) = data.get("devices").and_then(|v| v.as_array()) {
                            for d in list {
                                let com = d.get("com").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                                let stage = d.get("stage").and_then(|v| v.as_str()).unwrap_or("未知").to_string();
                                let vid = d.get("vid").and_then(|v| v.as_str()).unwrap_or("");
                                let pid = d.get("pid").and_then(|v| v.as_str()).unwrap_or("");
                                let desc = if com.is_empty() {
                                    format!("{stage}（{vid}:{pid}，未识别到 COM 口，请安装 MTK USB VCOM 驱动）")
                                } else {
                                    format!("{com} · {stage}（{vid}:{pid}）")
                                };
                                lines.push(desc);
                                if !com.is_empty() && !coms.contains(&com) {
                                    coms.push(com.clone());
                                }
                                if first_stage.is_empty() {
                                    first_stage = stage;
                                }
                            }
                        }
                    }
                    if let Some(sink) = ui_sink() {
                        if lines.is_empty() {
                            sink.log(
                                "[MTK 端口] 未发现 MTK 设备（确认已关机后插入 USB，或设备已进 BROM / Preloader）",
                                2,
                            );
                        } else {
                            for l in &lines {
                                sink.log(&format!("[MTK 端口] {l}"), 1);
                            }
                        }
                    }
                }
                Err(e) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[{label}] ✗ {e}"), 3);
                    }
                    return (format!("{label}：失败"), e);
                }
            }
            let first = coms.first().cloned();
            let stage_text = if coms.is_empty() {
                if lines.is_empty() {
                    "未检测到设备".to_string()
                } else {
                    "未识别到 COM 口".to_string()
                }
            } else if coms.len() == 1 {
                format!(
                    "{} · {}",
                    coms[0],
                    if first_stage.is_empty() { "已发现" } else { first_stage.as_str() }
                )
            } else {
                format!("已发现 {} 个端口", coms.len())
            };
            if let Some(f) = &first {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[MTK 端口] 已自动选中 {f}"), 1);
                }
                if let Some(guard) = WORKBENCH_CTX.get().and_then(|m| m.lock().ok()) {
                    let mut guard = guard;
                    guard.port = f.clone();
                }
            }
            let coms_ui = coms.clone();
            let first_ui = first.clone();
            let stage_ui = stage_text.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(app) = app_weak().and_then(|w| w.upgrade()) {
                    let model: Vec<slint::SharedString> = coms_ui.into_iter().map(Into::into).collect();
                    let b = app.global::<MtkBridge>();
                    b.set_ports(slint::ModelRc::new(slint::VecModel::from(model)));
                    b.set_device_stage(stage_ui.into());
                    if let Some(f) = first_ui {
                        app.set_wb_port(f.into());
                    }
                }
            });
            if let Some(f) = &first {
                (
                    "检测 MTK 端口：完成".into(),
                    format!("已发现 {} 个 MTK 端口，选中 {f}", coms.len()),
                )
            } else if lines.is_empty() {
                ("检测 MTK 端口：未发现设备".into(), String::new())
            } else {
                ("检测 MTK 端口：设备无 COM 口".into(), lines.join("\n"))
            }
        }
        "mtk-info" => {
            let label = "MTK 设备信息";
            let extra = match mtk_device_args() {
                Ok(v) => v,
                Err((title, detail)) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[{label}] ✗ {detail}"), 3);
                    }
                    return (format!("{label}：{title}"), detail);
                }
            };
            let mut args = vec!["mtk".to_string(), "info".to_string()];
            args.extend(extra);
            let (status, output) = run_mtk_parse(label, &args);
            if let Some(data) = mtk_event_data(&output, "mtkInfo") {
                let get = |k: &str| {
                    data.get(k)
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string()
                };
                let pick = |s: String| if s.is_empty() { "—".to_string() } else { s };
                let summary = format!(
                    "SoC {} · 硬件码 {} · 协议 {} · 存储 {}",
                    pick(get("socId")),
                    pick(get("hwCode")),
                    pick(get("protocol")),
                    pick(get("storage")),
                );
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[{label}] ✓ {summary}"), 1);
                }
                (format!("{label}：完成"), summary)
            } else {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[{label}] ✗ {status}"), 3);
                }
                (format!("{label}：失败"), status)
            }
        }
        "mtk-reboot-normal" | "mtk-reboot-fastboot" => {
            let mode = if action == "mtk-reboot-fastboot" { "fastboot" } else { "normal" };
            let label = if mode == "fastboot" {
                "MTK 重启到 Fastboot"
            } else {
                "MTK 重启到系统"
            };
            let extra = match mtk_device_args() {
                Ok(v) => v,
                Err((title, detail)) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[{label}] ✗ {detail}"), 3);
                    }
                    return (format!("{label}：{title}"), detail);
                }
            };
            let mut args = vec!["mtk".to_string(), "reboot".to_string()];
            args.extend(extra);
            args.push("--mode".into());
            args.push(mode.into());
            let (status, output) = run_mtk_cmd(label, &args);
            if mtk_event_data(&output, "mtkReboot").is_some() {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[{label}] ✓ 已下发重启（{mode}）"), 1);
                }
                (format!("{label}：完成"), format!("已下发重启（{mode}）"))
            } else {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[{label}] ✗ {status}"), 3);
                }
                (format!("{label}：失败"), status)
            }
        }
        "mtk-pick-dir" => {
            spawn_mtk_dir_pick();
            ("选择 MTK 固件目录".into(), String::new())
        }
        "mtk-auto-detect" => {
            let context = menu_ctx();
            if context.dir.trim().is_empty() || !std::path::Path::new(&context.dir).is_dir() {
                spawn_mtk_dir_pick();
                return ("选择 MTK 固件目录".into(), String::new());
            }
            let dir = context.dir.clone();
            if let Some(sink) = ui_sink() {
                let window = sink.window.clone();
                let store = sink.lines.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    apply_mtk_dir_ui(&window, &store, &dir);
                });
            }
            ("MTK 自动识别：完成".into(), context.dir)
        }
        "mtk-da-info" => {
            let label = "解析 DA 文件";
            let (_, _, da) = mtk_files_snapshot();
            let mut da = da.trim().to_string();
            if da.is_empty() {
                if let Some(found) = find_mtk_da(&menu_ctx().dir) {
                    da = found.to_string_lossy().into_owned();
                    set_mtk_file("da", &da);
                    if let Some(sink) = ui_sink() {
                        publish_mtk_files_async(sink.window.clone());
                    }
                }
            }
            if da.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("[解析 DA 文件] ✗ 请先选择 DA 文件（或先选含 DA 的固件目录）", 3);
                }
                return ("解析 DA 文件：缺少 DA".to_string(), String::new());
            }
            let args = vec![
                "mtk".to_string(),
                "da".to_string(),
                "--file".to_string(),
                da.clone(),
            ];
            let (status, output) = run_mtk_cmd(label, &args);
            if let Some(data) = mtk_event_data(&output, "mtkDa") {
                let count = data
                    .get("entries")
                    .and_then(|v| v.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                let summary = format!("{count} 个硬件条目：{da}");
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[{label}] ✓ {summary}"), 1);
                }
                (format!("{label}：完成"), summary)
            } else {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[{label}] ✗ {status}"), 3);
                }
                (format!("{label}：失败"), status)
            }
        }
        "repair-fbd" => {
            // FBD 修复：主要是重新刷 vbmeta / 关闭验证
            if let Some(sink) = ui_sink() {
                sink.log("[修复FBD] 下发 fastboot --disable-verity --disable-verification flash vbmeta", 2);
            }
            fastboot_chain(
                "修复FBD",
                &[&["--disable-verity", "--disable-verification", "flash", "vbmeta", "vbmeta.img"]],
            )
        }
        "repair-op" => {
            if let Some(sink) = ui_sink() {
                sink.log("[修复OP底层] 需要官方固件整包刷写；单分区修复风险极高，已阻止", 3);
            }
            (
                "修复OP底层：需整包刷写".to_string(),
                "OP 底层分散在多个分区，单点修复会让设备更糟；请用官方整包".to_string(),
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
                    "[移除 FRP] ✗ 该功能已按合规要求下线：本工具不提供清除 FRP / 账号锁的功能（详见免责声明）",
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
            let message = format!("菜单项「{item}」没有映射到任何命令 —— 这是程序缺陷，请反馈");
            if let Some(sink) = ui_sink() {
                sink.log(&format!("[菜单] ✗ {message}"), 3);
            }
            ("菜单项未映射".to_string(), message)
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
        return (if ok { "联想/安卓：已发送 fastboot oem reboot-edl" } else { "联想/安卓：fastboot oem reboot-edl 失败" }.into(), trace.join("\n"));
    }
    if let Some(serial) = first_adb_serial(&paths) {
        trace.push(format!("识别 ADB：{serial}"));
        let out = tools::run(&paths.adb, &["-s", &serial, "reboot", "edl"]);
        let ok = out.as_ref().map(|o| o.ok).unwrap_or(false);
        trace.push(format!("adb reboot edl：{ok}"));
        return (if ok { "联想/安卓：已发送 adb reboot edl" } else { "联想/安卓：adb reboot edl 失败" }.into(), trace.join("\n"));
    }
    ("联想/安卓：未检测到 fastboot 或 ADB 设备".into(), trace.join("\n"))
}

/// 小米已解锁走 `fastboot oem edl`；未解锁或无法确认时走 FDL 签名流程。
fn kick_edl_mi() -> (String, String) {
    let paths = tools::ToolsPaths::detect();
    let unlocked = tools::run(&paths.fastboot, &["getvar", "unlocked"])
        .ok()
        .map(|o| {
            let s = o.combined().to_ascii_lowercase();
            s.contains("unlocked: yes") || s.contains("unlocked yes")
        });
    if unlocked == Some(true) {
        if let Some(sink) = ui_sink() { sink.log("[MI 踢 EDL] 已解锁，发送 fastboot oem edl", 2); }
        let out = tools::run(&paths.fastboot, &["oem", "edl"]);
        if out.as_ref().map(|o| o.ok).unwrap_or(false) {
            return ("MI 踢 EDL：已发送 fastboot oem edl".into(), out.map(|o| o.combined()).unwrap_or_default());
        }
        if let Some(sink) = ui_sink() { sink.log("[MI 踢 EDL] fastboot oem edl 失败，转 FDL 流程", 2); }
    } else if let Some(sink) = ui_sink() {
        sink.log("[MI 踢 EDL] 未解锁或无法读取状态，使用 FDL 签名流程", 2);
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
    sink.log("[MI 踢 EDL] 启动 C++ 同款 FDL 流程：读取设备 blob…", 2);
    let token_log = sink.clone();
    std::thread::spawn(move || {
        let argv: Vec<String> = ["edl", "fdl-mi", "--phase", "token"]
            .iter().map(|s| s.to_string()).collect();
        let (status, output) = edl_bridge::run_cli_command(&argv)
            .unwrap_or_else(|e| (format!("FDL 失败：{e}"), e));
        token_log.log(&format!("[MI 踢 EDL] {status}"), if status.contains("失败") { 3 } else { 2 });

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
                submit_log.log("[MI 踢 EDL] 已收到 sig，上传并切换 9008…", 2);
                std::thread::spawn({
                    let log = submit_log.clone();
                    move || {
                        let argv: Vec<String> = vec![
                            "edl".into(), "fdl-mi".into(), "--phase".into(), "enter".into(),
                            "--sig".into(), sig, "--yes".into(),
                        ];
                        let (st, out) = edl_bridge::run_cli_command(&argv)
                            .unwrap_or_else(|e| (format!("FDL 失败：{e}"), e));
                        for line in out.lines() {
                            log.log(&format!("[FDL] {line}"), 2);
                        }
                        log.log(&format!("[MI 踢 EDL] {st}"), if st.contains("失败") { 3 } else { 1 });
                        let _ = slint::invoke_from_event_loop(move || {
                            FDL_DIALOG.with(|c| {
                                if let Some(d) = c.borrow().as_ref() { d.set_status(st.clone().into()); }
                            });
                        });
                    }
                });
            });

            FDL_DIALOG.with(|c| {
                *c.borrow_mut() = Some(dlg);
                if let Some(d) = c.borrow().as_ref() { let _ = d.show(); }
            });
        });
    });
    ("MI 踢 EDL：FDL 流程已启动".into(), "读取设备 blob 后弹出签名窗".into())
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
            let r = tools::run(&paths.adb, &argv);
            let line = format!("adb {} → {:?}", cmd.join(" "), r.as_ref().map(|o| o.ok).unwrap_or(false));
            trail.push(line.clone());
            if let Ok(out) = &r {
                if out.ok {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[{label}] ✓ adb {}", cmd.join(" ")), 1);
                        for l in out.combined().lines().filter(|l| !l.trim().is_empty()).take(6) {
                            sink.log(&format!("  {l}"), 0);
                        }
                    }
                    return (format!("{label}：已下发 adb {}", cmd.join(" ")), trail.join("\n"));
                }
            }
        }
    }

    for cmd in fb_cmds {
        let r = tools::run(&paths.fastboot, cmd);
        let ok = r.as_ref().map(|o| o.ok).unwrap_or(false);
        trail.push(format!("fastboot {} → {ok}", cmd.join(" ")));
        if ok {
            let out = r.map(|o| o.combined()).unwrap_or_default();
            if let Some(sink) = ui_sink() {
                sink.log(&format!("[{label}] ✓ fastboot {}", cmd.join(" ")), 1);
                for l in out.lines().filter(|l| !l.trim().is_empty()).take(6) {
                    sink.log(&format!("  {l}"), 0);
                }
            }
            return (format!("{label}：已下发 fastboot {}", cmd.join(" ")), trail.join("\n"));
        }
    }

    if let Some(sink) = ui_sink() {
        sink.log(
            &format!("[{label}] ✗ adb 与 fastboot 都没成功；设备可能不在对应模式，或驱动未装"),
            3,
        );
        for l in &trail {
            sink.log(&format!("  {l}"), 0);
        }
    }
    (format!("{label}：adb / fastboot 均失败"), trail.join("\n"))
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
                sink.log(&format!("[{label}] ✓ fastboot {}", cmd.join(" ")), 1);
                for l in text.lines().filter(|l| !l.trim().is_empty()).take(8) {
                    sink.log(&format!("  {l}"), 0);
                }
            }
            return (format!("{label}：完成"), trail.join("\n"));
        }
    }
    if let Some(sink) = ui_sink() {
        sink.log(&format!("[{label}] ✗ 所有 fastboot 命令都失败（设备在 Bootloader 吗？）"), 3);
        for l in &trail {
            for line in l.lines().filter(|l| !l.trim().is_empty()).take(3) {
                sink.log(&format!("  {line}"), 0);
            }
        }
    }
    (format!("{label}：失败"), trail.join("\n"))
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
    let (status, output) = run_mtk_cmd(label, args);
    apply_mtk_readings_async(&output);
    (status, output)
}

/// 流式执行一条 `mtk …` CLI 命令：运行过程中就把 `log` / `progress` / `error`
/// 事件翻成日志和进度条（长任务不再等进程结束才刷屏），结束后返回
/// `(状态文案, 完整 NDJSON 文本)`，上层继续用 [`mtk_event_data`] 取结构化结果。
fn run_mtk_cmd(label: &str, args: &[String]) -> (String, String) {
    let Some(rest) = args.strip_prefix(&["mtk".to_string()][..]) else {
        return run_cli_logged(label, args, label);
    };
    let sink = ui_sink();
    let sink_for_event = sink.clone();
    let mut last_error: Option<String> = None;
    let result = edl_bridge::run_mtk_cli_streaming(rest, |ev| {
        if let Some(s) = &sink_for_event {
            let _ = edl_job::handle_event(s, ev, false);
        }
        if ev.get("type").and_then(|t| t.as_str()) == Some("error") {
            last_error = ev
                .get("data")
                .and_then(|d| d.get("message"))
                .and_then(|m| m.as_str())
                .map(str::to_string);
        }
    });
    match result {
        Ok((true, output)) => (format!("{label}：完成"), output),
        Ok((false, output)) => {
            let status = match &last_error {
                Some(e) => format!("{label}：{e}"),
                None => format!("{label}：失败"),
            };
            (status, output)
        }
        Err(e) => {
            if let Some(s) = &sink {
                s.log(&format!("[{label}] ✗ {e}"), 3);
            }
            (format!("{label}：失败"), e)
        }
    }
}

/// MTK 三个文件路径快照：`(preloader, auth, da)`。
fn mtk_files_snapshot() -> (String, String, String) {
    MTK_FILES
        .get()
        .and_then(|m| m.lock().ok())
        .map(|g| g.clone())
        .unwrap_or_default()
}

/// 更新 MTK 三个文件之一（`kind` 与 Slint 侧一致：da / preloader / auth）。
fn set_mtk_file(kind: &str, path: &str) {
    if let Some(guard) = MTK_FILES.get().and_then(|m| m.lock().ok()) {
        let mut guard = guard;
        match kind {
            "preloader" => guard.0 = path.to_string(),
            "auth" => guard.1 = path.to_string(),
            _ => guard.2 = path.to_string(),
        }
    }
}

/// 把 MTK 三个文件路径写回 Slint `MtkBridge`（须在 UI 线程调用）。
fn publish_mtk_files(app: &AppWindow) {
    let (preloader, auth, da) = mtk_files_snapshot();
    let bridge = app.global::<MtkBridge>();
    bridge.set_preloader_path(preloader.into());
    bridge.set_auth_path(auth.into());
    bridge.set_da_path(da.into());
}

/// 后台线程里也能安全调用的版本：排到 UI 线程再写 MtkBridge。
fn publish_mtk_files_async(weak: slint::Weak<AppWindow>) {
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(app) = weak.upgrade() {
            publish_mtk_files(&app);
        }
    });
}

/// MTK 设备操作（分区表 / 读分区 / 擦分区 / 刷写）的公共 CLI 参数：
/// `--port <端口> --da <DA> [--preloader <pre>] [--auth <auth>] [--xml]`。
///
/// 端口与 DA 必选（DA 未手选时尝试从「资料目录」里找 `MTK_AllInOne_DA*.bin`）；
/// 返回 `Err((标题, 详情))` 时由调用方负责写日志并返回。
fn mtk_device_args() -> Result<Vec<String>, (String, String)> {
    let context = menu_ctx();
    let port = context.port.trim().to_string();
    if port.is_empty() || port == "串口" || port == "MTK 端口:" {
        return Err((
            "缺少端口".into(),
            "请先在「MTK 端口」里选 COM 口（或点「检测 MTK 端口」自动枚举）".into(),
        ));
    }
    let (preloader, auth, da) = mtk_files_snapshot();
    let mut da = da.trim().to_string();
    if da.is_empty() && !context.dir.is_empty() {
        if let Some(found) = find_mtk_da(&context.dir) {
            da = found.to_string_lossy().into_owned();
        }
    }
    if da.is_empty() {
        return Err((
            "缺少 DA".into(),
            "请先在「引导 DA」一行选择 MTK_AllInOne_DA.bin，或点「选刷机包」让程序自动识别".into(),
        ));
    }
    let mut args = vec!["--port".to_string(), port, "--da".into(), da];
    if !preloader.trim().is_empty() {
        args.push("--preloader".into());
        args.push(preloader.trim().to_string());
    }
    if !auth.trim().is_empty() {
        args.push("--auth".into());
        args.push(auth.trim().to_string());
    }
    if context.mtk_xml {
        args.push("--xml".into());
    }
    Ok(args)
}

/// 从 CLI 的 NDJSON 输出里找指定 `type` 事件的 `data`。
fn mtk_event_data(output: &str, want: &str) -> Option<serde_json::Value> {
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v.get("type").and_then(|t| t.as_str()) == Some(want) {
            return v.get("data").cloned();
        }
    }
    None
}

/// 把 CLI `mtk partitions` 的设备分区表铺进左侧分区表（不绑定镜像、不默认勾选）。
fn apply_mtk_device_partitions(data: &serde_json::Value) -> usize {
    let Some(store) = PARTITIONS.get() else { return 0 };
    let Some(list) = data.get("partitions").and_then(|v| v.as_array()) else {
        return 0;
    };
    let Ok(mut rows) = store.lock() else { return 0 };
    rows.clear();
    let protect = ctx().protect;
    for p in list {
        let name = p
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }
        let size = p.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
        let guarded = protect && is_protected_partition(&name);
        rows.push(PartitionEntry {
            name,
            image: String::new(),
            size_bytes: size,
            checked: false,
            guarded,
            has_gpt: true,
            lun: 0,
        });
    }
    let count = rows.len();
    drop(rows);
    push_partitions_with(None);
    count
}

/// MTK 关键分区保护名单（与 CLI `mtk erase` 同口径）：擦掉后设备无法再引导。
fn is_mtk_protected_partition(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "preloader" | "preloader_backup" | "pgpt" | "sgpt"
    )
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
    match edl_bridge::run_cli_command(args) {
        Ok((status, output)) => {
            if let Some(sink) = ui_sink() {
                sink.log(&format!("[{label}] {status}"), 1);
                for l in output.lines().filter(|l| !l.trim().is_empty()).take(16) {
                    sink.log(&format!("  {l}"), 0);
                }
            }
            (status, output)
        }
        Err(e) => {
            if let Some(sink) = ui_sink() {
                sink.log(&format!("[{label}] ✗ {e}"), 3);
            }
            (format!("{label}：失败"), e)
        }
    }
}

/// 敏感分区（persist / modem）的交互入口。
///
/// 设计：**默认只读**。点一次先做「读取 + 十六进制查看」，让用户看到真实内容；
/// 想写回时再选镜像文件。这样即使误点，也不会直接改写校准/基带数据。
fn sensitive_partition_action(partition: &str) -> (String, String) {
    let label = if partition == "persist" { "修改Persist" } else { "修改Modem" };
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
            &format!("[{label}] 先读取并备份 {partition}（只读，不改设备）…"),
            2,
        );
        sink.log(
            &format!(
                "  备份目录：{}",
                backup_dir.display()
            ),
            2,
        );
    }
    let (ok, output) = match EDL_STATE.get() {
        Some(state) => {
            let sink = ui_sink();
            match sink {
                Some(s) => edl_job::spawn(state, s, &format!("{label}·读取"), "sens-read", args)
                    .map(|_| (true, String::new()))
                    .unwrap_or_else(|e| (false, e)),
                None => (false, "界面未就绪".to_string()),
            }
        }
        None => (false, "EDL 未初始化".to_string()),
    };
    let _ = output;

    if !ok {
        return (
            format!("{label}：读取未启动"),
            format!("{label}：{output}"),
        );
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
                &format!("[{label}] 已取消写入 —— {partition} 未被改动，备份已保存在上述目录"),
                2,
            );
        }
        return (
            format!("{label}：已备份，未写入"),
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
            &format!("[{label}] 写回 {partition} ← {path}（会先备份原内容，写后回读校验）"),
            2,
        );
    }
    match EDL_STATE.get().and_then(|state| ui_sink().map(|s| (state, s))) {
        Some((state, sink)) => {
            match edl_job::spawn(state, sink, &format!("{label}·写入"), "sens-write", write_args) {
                Ok(()) => (format!("{label}：已提交"), format!("{partition} 写入已在后台开始")),
                Err(e) => (format!("{label}：{e}"), e),
            }
        }
        None => (format!("{label}：无法启动"), "EDL 未初始化".to_string()),
    }
}

/// 需要擦/写时用哪个分区：优先用户勾选，没勾就用镜像/分区输入框里的那个。
fn protected_or_default(context: &WorkbenchCtx) -> Vec<String> {
    if context.mode == "EDL" && !context.protect {
        return Vec::new();
    }
    Vec::new()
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
    let mut stdout = child.stdout.take().expect("stdout 已设为 piped");
    let mut stderr = child.stderr.take().expect("stderr 已设为 piped");
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = String::new();
                let mut err = String::new();
                let _ = stdout.read_to_string(&mut out);
                let _ = stderr.read_to_string(&mut err);
                return Ok(kun_app::external_tools::ToolOutput {
                    ok: status.success(),
                    status: status.code(),
                    stdout: out,
                    stderr: err,
                });
            }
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
    }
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
            return (format!("已发送 adb reboot {target}"), out.combined());
        }
        Ok(out) => format!("adb reboot {target} 退出码 {:?}", out.status),
        Err(e) => e,
    };
    let fb_args = reboot_fastboot_args(target);
    let (fb_status, output) = match run_tool(fastboot, &fb_args) {
        Ok(out) if out.ok => (format!("已发送 fastboot → {target}"), out.combined()),
        Ok(out) => (format!("fastboot → {target} 退出码 {:?}", out.status), out.combined()),
        Err(e) => (e.clone(), e),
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
    if serial.is_none() {
        if let Some(sink) = ui_sink() {
            sink.log(&format!("[重启 → {target}] 未探测到 ADB 设备，仍会调用 adb/fastboot 并回显原始结果"), 2);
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
    if status.contains("失败") || status.contains("退出码") || status.contains("超时") {
        // available_ports() 已把 9008/QDLoader 排在最前，逐个尝试即可（名字本身不含 9008）。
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
                        status = format!("{status}；EDL 复位（{port}）：{st}");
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
            &format!("[重启 → {target}] {status}"),
            if status.contains("失败") || status.contains("退出码") { 3 } else { 1 },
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

/// 把当前整份操作日志（最近 2000 行）拼成纯文本，随刷机记录一起上传服务器。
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
/// 返回 `(分区名, 镜像文件名, 该行行号)`。三条规则：
///   · 只认行首 `fastboot flash `（大小写不敏感）；
///   · 跳过 `%%i` 循环变量行（小米脚本用 `for %%i in (...)` 批量刷）；
///   · `fastboot flashing lock` / `erase` 等不是分区行，天然被排除。
fn parse_fastboot_flash_lines(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !lower.starts_with("fastboot flash ") || lower.contains("%%") {
            continue;
        }
        let mut tokens = trimmed.split_whitespace();
        let _fastboot = tokens.next();
        let _flash = tokens.next();
        let (Some(part), Some(image)) = (tokens.next(), tokens.next()) else {
            continue;
        };
        out.push((
            part.trim_matches('"').to_string(),
            image.trim_matches('"').to_string(),
        ));
    }
    out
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

/// MTK：从固件目录里找 scatter 文件（scatter*.txt / *.xml）。
fn find_mtk_scatter(dir: &str) -> Option<std::path::PathBuf> {
    let root = std::path::Path::new(dir);
    if !root.is_dir() {
        return None;
    }
    let mut fallback: Option<std::path::PathBuf> = None;
    for entry in std::fs::read_dir(root).ok()?.filter_map(|e| e.ok()) {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()) else { continue };
        if !(name.ends_with(".txt") || name.ends_with(".xml")) {
            continue;
        }
        if name.contains("scatter") {
            return Some(path);
        }
        fallback.get_or_insert(path);
    }
    fallback
}

/// MTK：从固件目录里找 DA 文件（MTK_AllInOne_DA*.bin / *_DA_*.bin / *.da）。
///
/// 之前只要 `.bin` 里带 "da" 或者**任意 .bin 兜底**，没有 DA 的固件目录
/// 会把 boot.img 当 DA 传给 CLI，报错莫名其妙；现在只认 DA 命名，不兜底。
fn find_mtk_da(dir: &str) -> Option<std::path::PathBuf> {
    let root = std::path::Path::new(dir);
    if !root.is_dir() {
        return None;
    }
    let mut best: Option<(u8, String, std::path::PathBuf)> = None;
    for entry in std::fs::read_dir(root).ok()?.filter_map(|e| e.ok()) {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()) else { continue };
        if !(name.ends_with(".bin") || name.ends_with(".da")) {
            continue;
        }
        let score = if name.contains("allinone") || (name.contains("mtk") && name.contains("_da")) {
            0u8
        } else if name.ends_with(".da")
            || name == "da.bin"
            || name.starts_with("da_")
            || name.starts_with("da.")
            || name.contains("_da.")
            || name.contains("_da_")
            || name.contains("download_agent")
            || name.contains("downloadagent")
        {
            1u8
        } else {
            continue;
        };
        let rank = (score, name.clone());
        if best.as_ref().map(|(s, n, _)| (score, name.as_str()) < (*s, n.as_str())).unwrap_or(true) {
            best = Some((rank.0, rank.1, path));
        }
    }
    best.map(|(_, _, p)| p)
}

/// MTK：从固件目录里找 Preloader（preloader*.bin，可选文件）。
fn find_mtk_preloader(dir: &str) -> Option<std::path::PathBuf> {
    let root = std::path::Path::new(dir);
    if !root.is_dir() {
        return None;
    }
    let mut best: Option<(u8, String, std::path::PathBuf)> = None;
    for entry in std::fs::read_dir(root).ok()?.filter_map(|e| e.ok()) {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()) else { continue };
        if !name.ends_with(".bin") || !name.starts_with("preloader") {
            continue;
        }
        let score = if name == "preloader.bin" { 0u8 } else { 1u8 };
        if best.as_ref().map(|(s, n, _)| (score, name.as_str()) < (*s, n.as_str())).unwrap_or(true) {
            best = Some((score, name, path));
        }
    }
    best.map(|(_, _, p)| p)
}

/// 把 scatter 解析读数写回 MtkBridge（可在任意线程调用）。
fn publish_mtk_scatter_reading(info: &kun_mtk::types::ScatterInfo, count: usize) {
    let storage = info.storage_name.trim().to_ascii_uppercase();
    let platform = if info.chip_name.trim().is_empty() {
        "未知平台".to_string()
    } else {
        info.chip_name.clone()
    };
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(app) = app_weak().and_then(|w| w.upgrade()) {
            let b = app.global::<MtkBridge>();
            if !storage.is_empty() {
                b.set_storage_kind(storage.into());
            }
            b.set_partition_status(format!("scatter 解析 · {count} 个分区（{platform}）").into());
        }
    });
}

/// 把 MTK 固件目录的自动识别结果（DA / Preloader / scatter）回填到
/// `MTK_FILES`、`MtkBridge` 和左侧分区表。**必须在 UI 线程调用**
/// （`m:mtk-pick-dir` / `m:mtk-auto-detect` 用 `invoke_from_event_loop` 排进来）。
fn apply_mtk_dir_ui(weak: &slint::Weak<AppWindow>, store: &LogStore, dir: &str) {
    let dir = dir.trim().to_string();
    if dir.is_empty() {
        return;
    }
    if let Some(app) = weak.upgrade() {
        app.set_dir(dir.clone().into());
    }
    if let Some(guard) = WORKBENCH_CTX.get().and_then(|m| m.lock().ok()) {
        let mut guard = guard;
        guard.dir = dir.clone();
    }
    push_log(weak, store, &format!("[MTK 固件] 目录：{dir}"), 2);

    // ① DA / Preloader：只认命名，找不到就提示手选，不再拿任意 .bin 充数
    if let Some(p) = find_mtk_da(&dir) {
        let s = p.to_string_lossy().into_owned();
        set_mtk_file("da", &s);
        push_log(weak, store, &format!("[MTK 固件] 自动识别 DA：{s}"), 1);
    } else if mtk_files_snapshot().2.trim().is_empty() {
        push_log(weak, store, "[MTK 固件] 未找到 DA（MTK_AllInOne_DA.bin），请点「引导 DA」行的「选择」手动指定", 2);
    }
    if let Some(p) = find_mtk_preloader(&dir) {
        let s = p.to_string_lossy().into_owned();
        set_mtk_file("preloader", &s);
        push_log(weak, store, &format!("[MTK 固件] 自动识别 Preloader：{s}"), 1);
    }
    if let Some(app) = weak.upgrade() {
        publish_mtk_files(&app);
    }

    // ② scatter → 分区表（选完目录立刻有表，不用再点一次）
    if let Some(scatter) = find_mtk_scatter(&dir) {
        let info = kun_mtk::scatter::parse_file(&scatter);
        if info.valid {
            let platform = if info.chip_name.trim().is_empty() {
                "未知平台".to_string()
            } else {
                info.chip_name.clone()
            };
            let count = apply_scatter_partitions(&info);
            publish_mtk_scatter_reading(&info, count);
            push_log(
                weak,
                store,
                &format!("[MTK 固件] 解析 scatter：{count} 个分区（{platform}）"),
                1,
            );
            for warning in info.warnings.iter().take(5) {
                push_log(weak, store, &format!("  ⚠ {warning}"), 2);
            }
        } else {
            let message = if info.error_message.is_empty() {
                "scatter 解析失败".to_string()
            } else {
                info.error_message.clone()
            };
            push_log(weak, store, &format!("[MTK 固件] scatter 解析失败：{message}"), 3);
        }
    } else {
        push_log(weak, store, "[MTK 固件] 未找到 scatter*.txt，可连接设备后点「读分区表」", 2);
    }
}

/// 弹系统文件夹框选 MTK 固件目录（后台线程弹框，选完在 UI 线程应用）。
fn spawn_mtk_dir_pick() {
    let Some(sink) = ui_sink() else { return };
    let window = sink.window.clone();
    let store = sink.lines.clone();
    std::thread::spawn(move || {
        let picked = native_dialog::pick_folder("选择 MTK 固件目录（含 scatter.txt / DA）", "")
            .map(|p| p.to_string_lossy().into_owned());
        let _ = slint::invoke_from_event_loop(move || match picked {
            Some(dir) => apply_mtk_dir_ui(&window, &store, &dir),
            None => push_log(&window, &store, "[MTK 固件] 选择目录：已取消", 2),
        });
    });
}

/// 当前勾选的分区名。
fn checked_partition_names() -> Vec<String> {
    let Some(store) = PARTITIONS.get() else { return Vec::new() };
    let Ok(rows) = store.lock() else { return Vec::new() };
    rows.iter().filter(|r| r.checked).map(|r| r.name.clone()).collect()
}

/// 把 scatter 解析结果铺进左侧分区表。
///
/// 与 `apply_gpt_partitions` 的区别：scatter 来自**本地固件包**，
/// 每条都带镜像文件名与真实大小 —— 所以镜像列直接有值，可以勾选就刷。
fn apply_scatter_partitions(info: &kun_mtk::types::ScatterInfo) -> usize {
    let Some(store) = PARTITIONS.get() else { return 0 };
    let Ok(mut rows) = store.lock() else { return 0 };
    rows.clear();
    // 新的一张分区表：清掉上一轮刷写的行状态（对齐 clear_all_status）。
    crate::partition_status::clear();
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
        sink.log(
            &format!("[{label}] {} 个分区，单次 fastboot 批量刷写…", items.len()),
            2,
        );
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
            if let Err(e) = &other {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[{label}] 批量刷写不可用（{e}），退回逐分区…"), 2);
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
    let result = if failed.is_empty() {
        (format!("{label}：{ok} 个分区全部完成"), log)
    } else {
        (
            format!("{label}：成功 {ok} 个，失败 {} 个（{}）", failed.len(), failed.join("、")),
            log,
        )
    };
    // 记进历史并上报：Fastboot 刷写不经过 EDL 那条路径，必须单独补上。
    record_non_edl_operation(label, failed.is_empty(), &result.0, &names.join(","));
    result
}

/// FB / OS 模式「擦分区」：擦掉勾选的分区。
fn erase_fastboot_selected() -> (String, String) {
    let Some(store) = PARTITIONS.get() else {
        return ("擦分区：分区表未就绪".to_string(), String::new());
    };
    let names: Vec<String> = {
        let Ok(rows) = store.lock() else {
            return ("擦分区：分区表被占用".to_string(), String::new());
        };
        rows.iter().filter(|r| r.checked).map(|r| r.name.clone()).collect()
    };
    if names.is_empty() {
        return (
            "擦分区：没有勾选任何分区".to_string(),
            "请先在分区表里勾选要擦除的分区".to_string(),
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
        (format!("擦分区：{ok} 个分区已擦除"), log)
    } else {
        (
            format!("擦分区：成功 {ok} 个，失败 {} 个（{}）", failed.len(), failed.join("、")),
            log,
        )
    };
    // 擦除同样是破坏性操作，必须可回溯。
    record_non_edl_operation("擦分区", failed.is_empty(), &result.0, &names.join(","));
    result
}


/// 分区表回填的诊断日志（真机上查「读到分区但表格仍空」用）。
fn diag_partition(msg: &str) {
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

    // ── 判断芯片与默认授权方式 ──
    //
    // 内置签名只对 888 及更早有效（GeekFlashCore 的兼容签名集合）。
    // 更早的芯片走内置，更新的芯片必须让用户提供签名 ——
    // 用芯片名自动选默认模式，比让用户自己猜「我该选哪个」好得多。
    let chip = current_chip_name().unwrap_or_default();
    let supported = !chip.is_empty() && kun_edl::xiaomi_sig::chip_may_use_builtin(&chip);
    dlg.set_chip(chip.clone().into());
    dlg.set_supported(supported);
    dlg.set_mode(if supported {
        "xiaomi-builtin".into()
    } else {
        "xiaomi-custom".into()
    });

    // 左栏内容：小米内置模式下把已知信息列出来（用户核对用）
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
            // 小米内置：不需要任何文件，直接清空 VIP 配置并标记「用内置签名」。
            //
            // 🔴 这里要把 digest/sign 清空：否则上一次 OPPO 的配置会残留，
            //    CLI 会误走 OPPO VIP 分支而不是小米路径。
            "xiaomi-builtin" => {
                if !d.get_supported() {
                    d.set_status("该芯片不支持内置签名，请切到「自定义签名」".into());
                    return;
                }
                if let Some(w) =
                    APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade())
                {
                    let b = w.global::<BackendBridge>();
                    b.set_vip_digest("".into());
                    b.set_vip_sign("".into());
                    b.set_vip_detected(false);
                }
                XIAOMI_BUILTIN_AUTH.store(true, std::sync::atomic::Ordering::SeqCst);
                if let Some(sink) = ui_sink() {
                    sink.log("小米授权：使用内置兼容签名（888 及更早适用）", 1);
                }
                let _ = d.hide();
            }
            // 小米自定义：用户粘贴的签名要落成临时文件给 CLI 用。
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
                        XIAOMI_BUILTIN_AUTH.store(false, std::sync::atomic::Ordering::SeqCst);
                        if let Some(sink) = ui_sink() {
                            sink.log(
                                &format!("小米授权：已保存自定义签名（{} 字节）", bytes.len()),
                                1,
                            );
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
                XIAOMI_BUILTIN_AUTH.store(false, std::sync::atomic::Ordering::SeqCst);
                if let Some(sink) = ui_sink() {
                    sink.log(
                        &format!(
                            "OPPO VIP 签名已设置：{} / {}",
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
    let applicable = kun_edl::xiaomi_sig::chip_may_use_builtin(chip);
    let mut text = format!("芯片：{display}\n\n");
    text.push_str(if applicable {
        "内置签名适用：是\n\n这代 Firehose 只校验「是否为已知的合法签名」，\n不绑定具体设备，因此通用签名可以过。"
    } else {
        "内置签名适用：否\n\n这代 Firehose 把签名绑定到设备的 challenge，\n同一组签名对多个设备无效，必须提供你自己的签名。"
    });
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

    if let Some(v) = &readings.soc {
        bridge.set_soc(v.as_str().into());
    }
    if let Some(v) = &readings.hw_code {
        bridge.set_hw_code(v.as_str().into());
    }
    if let Some(v) = &readings.da_version {
        bridge.set_da_version(v.as_str().into());
    }
    if let Some(v) = &readings.protocol {
        bridge.set_protocol(v.as_str().into());
    }
    if let Some(v) = &readings.device_stage {
        bridge.set_device_stage(v.as_str().into());
    }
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

/// [`apply_mtk_readings`] 的后台线程安全入口：MTK 命令在后台线程跑完，
/// 排到 UI 线程再写 Slint 全局属性（直接从工作线程改 global 不安全）。
fn apply_mtk_readings_async(output: &str) {
    let text = output.to_string();
    let _ = slint::invoke_from_event_loop(move || apply_mtk_readings(&text));
}

/// 由真实事件写入操作日志（不在 Slint 里写死任何一行）。
fn push_log(weak: &slint::Weak<AppWindow>, store: &LogStore, text: &str, level: i32) {
    // 2026-12-16 用户反馈「操作日志改的普通人都看的懂」：
    // 2026-12-16 用户反馈「OKAY/ERROR改回去」：
    // 正文仍翻成人话，但行首的结果标记保持原来的 OKAY / ERROR。
    let mark = match level { 1 => "OKAY", 3 => "ERROR", _ => "" };
    let display = plain_text::friendly_line(text);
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

/// 退出/重新登录时清空登录窗状态，避免旧卡密/密码残留。
fn reset_login_form(l: &LoginWindow) {
    l.set_username("".into());
    l.set_password("".into());
    l.set_key("".into());
    l.set_key_auth(false);
    l.set_remember_key(false);
    l.set_remember(true);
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
    // 订阅窗口也回到「未登录」口径，不能残留上一个账号的到期日。
    b.set_sub_open(false);
    b.set_sub_logged_in(false);
    b.set_sub_status("未登录".into());
    b.set_sub_detail("登录后可查看订阅状态".into());
    b.set_sub_days("".into());
    b.set_sub_expiry("".into());
    b.set_sub_msg("".into());
    b.set_sub_busy(false);
    b.set_sub_afdian_nick("".into());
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
    let app = AppWindow::new()?;

    // 版本号要显式写进每个窗口：Slint 的 global 是「每窗口一份实例」，
    // 只给主窗设置的话，登录窗拿到的仍是 state.slint 里的默认值（曾经因此显示旧版本）。
    login
        .global::<BackendBridge>()
        .set_version_text(env!("CARGO_PKG_VERSION").into());

    // 独立投屏弹窗：ADB / OTG 鼠标(UHID) / 纯 OTG(AOA) 三种模式。
    // 与工作台共用 ActionBridge 全局，所以按钮调用的仍是真实 scrcpy / adb 命令。
    let mirror_dialog = MirrorDialog::new()?;
    {
        let bridge = app.global::<ActionBridge>();
        let weak_dialog = mirror_dialog.as_weak();
        let weak_mirror_gate = app.as_weak();
        bridge.on_show_mirror(move || {
            // 投屏吃 ADB 设备，同样属于设备功能。
            if let Some(reason) = subscription_block("scrcpy") {
                if let Some(w) = weak_mirror_gate.upgrade() {
                    show_subscription_dialog(&w, &reason);
                }
                return;
            }
            if let Some(d) = weak_dialog.upgrade() {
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
            let paths = tools::ToolsPaths::detect();
            let (status, hint) = match tools::adb_devices(&paths) {
                Ok(devices) if devices.is_empty() => (
                    "未发现 ADB 设备".to_string(),
                    "请开启 USB 调试并在设备上点「允许」".to_string(),
                ),
                Ok(devices) => (
                    format!("发现 {} 台设备", devices.len()),
                    devices
                        .iter()
                        .map(|d| format!("{} · {}", d.serial, if d.model.is_empty() { d.product.clone() } else { d.model.clone() }))
                        .collect::<Vec<_>>()
                        .join("\n"),
                ),
                Err(e) => ("读取设备失败".to_string(), e),
            };
            if let Some(d) = weak_devices.upgrade() {
                d.set_device_hint(hint.clone().into());
                d.set_status_text(status.clone().into());
                let log = format!("{}\n[投屏] {}\n{}\n", d.get_log().to_string(), status, hint);
                d.set_log(log.into());
            }
        });
    }

    // 回填上次的登录凭据 / 密钥（均经 Windows DPAPI 加密落盘）。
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

    // 登录窗居中显示（Slint 默认位置受上次保存的窗口位置影响）
    #[cfg(target_os = "windows")]
    {
        unsafe extern "system" {
            fn GetSystemMetrics(index: i32) -> i32;
        }
        unsafe {
            let x = (GetSystemMetrics(0) - 320) / 2;
            let y = (GetSystemMetrics(1) - 400) / 2;
            login.window().set_position(slint::LogicalPosition::new(x as f32, y as f32));
        }
    }

    // 操作日志：全部由事件写入（启动事件在这里产生）
    let log_store: LogStore = Arc::new(Mutex::new(Vec::new()));
    LOG_STORE.set(log_store.clone()).ok();
    EDL_STATE.set(edl_job::EdlState::default()).ok();
    WORKBENCH_CTX.set(Mutex::new(WorkbenchCtx::default())).ok();
    PARTITIONS.set(Mutex::new(Vec::new())).ok();
    EXPANDED_LUNS.set(Mutex::new(Vec::new())).ok();
    SELECTED_XML.set(Mutex::new(Vec::new())).ok();
    MTK_FILES.set(Mutex::new((String::new(), String::new(), String::new()))).ok();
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
            _ => "blue",
        }.into());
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
        app.set_settings_beta_updates(s.receive_beta_updates);
        // ── 环境检测驱动（仅显式同意后启动）──────────────────────────────
        // 「检测运行环境并匿名上报」= s.env_check_enabled（默认 false）。
        // 开启时：启动 3 秒后首检 → 此后每 10 分钟复检（结果只写操作日志）；
        // 未开启：不采集、不联网，连线程都不起（与 C++ EnvCheckDriver 同口径）。
        if kun_app::env_report::consent(s.env_check_enabled) {
            spawn_env_check_driver(app.as_weak(), log_store.clone());
        }
    }
    // 「视窗」那格直接填宿主 Windows 版本：`host_os_version_text()` 走 ntdll 的
    // RtlGetVersion（纯内存调用，微秒级），不再依赖外部命令。
    // 之前这格一直停在「检测中…」，用户反馈「检查 windows 版本太慢了」。
    app.global::<DeviceBridge>().set_view_text(kun_app::host_os::host_os_version_text().into());
    // 当前会话 token（不依赖"记住登录"，刷新权益时用）
    let auth_token: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    AUTH_TOKEN.set(auth_token.clone()).ok();
    APP_WEAK.set(Mutex::new(app.as_weak())).ok();
    // 只恢复「引导」路径，**资料目录每次启动都从空开始**。
    // 用户反馈：选过一次固件后第二次打开软件，路径框里还自动带着上次的文件，
    // 容易误刷旧包。固件目录不再持久化回填；引导是设备能力文件，保留更方便。
    {
        let (_dir, programmer) = load_workbench_paths();
        let programmer_ok = !programmer.is_empty() && Path::new(&programmer).is_file();
        if let Some(m) = WORKBENCH_CTX.get() {
            if let Ok(mut c) = m.lock() {
                c.dir.clear();
                if programmer_ok { c.programmer = programmer.clone(); }
            }
        }
        if programmer_ok {
            app.global::<BackendBridge>().set_programmer_path(programmer.into());
        }
    }
    let app_weak_for_log = app.as_weak();
    push_log(
        &app_weak_for_log,
        &log_store,
        &format!("Kun Client {} · by 小坤ovo", env!("CARGO_PKG_VERSION")),
        0,
    );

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
                        show_subscription_dialog(&w, &reason);
                    }
                    return;
                }
            }
            let (status, output) = open_console(&program, &cwd);
            let level = if status.contains("失败") { 3 } else { 1 };
            push_log(&weak_console, &store_console, &format!("{}（{}）", status, output), level);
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
        // ── 订阅窗口（2026-12-18 订阅制）────────────────────────────────
        // 关闭：只关窗口，不清权益（下次打开直接显示上次快照）。
        let weak_sub_close = app.as_weak();
        bridge.on_sub_close(move || {
            if let Some(a) = weak_sub_close.upgrade() {
                a.global::<BackendBridge>().set_sub_open(false);
            }
        });
        // 刷新：拉 /subscription/me + /plans，顺带更新状态栏与闸门。
        let weak_sub_refresh = app.as_weak();
        bridge.on_sub_refresh(move || {
            if let Some(a) = weak_sub_refresh.upgrade() {
                a.global::<BackendBridge>().set_sub_busy(true);
            }
            refresh_subscription_async(weak_sub_refresh.clone());
        });
        let weak_sub_buy = app.as_weak();
        bridge.on_sub_buy(move |plan| {
            let plan = plan.to_string();
            if let Some(a) = weak_sub_buy.upgrade() {
                a.global::<BackendBridge>().set_sub_busy(true);
                a.global::<BackendBridge>().set_sub_msg_error(false);
            }
            buy_subscription_async(weak_sub_buy.clone(), plan);
        });
        let weak_sub_claim = app.as_weak();
        bridge.on_sub_claim(move |order_no| {
            let order_no = order_no.to_string();
            if let Some(a) = weak_sub_claim.upgrade() {
                a.global::<BackendBridge>().set_sub_busy(true);
                a.global::<BackendBridge>().set_sub_msg("正在认领…".into());
                a.global::<BackendBridge>().set_sub_msg_error(false);
            }
            claim_afdian_async(weak_sub_claim.clone(), order_no);
        });
        let weak_sub_redeem = app.as_weak();
        bridge.on_sub_redeem(move |code| {
            let code = code.to_string();
            if let Some(a) = weak_sub_redeem.upgrade() {
                a.global::<BackendBridge>().set_sub_busy(true);
                a.global::<BackendBridge>().set_sub_msg("正在兑换…".into());
                a.global::<BackendBridge>().set_sub_msg_error(false);
            }
            redeem_async(weak_sub_redeem.clone(), code);
        });
        bridge.on_sub_open_afdian(move || {
            let _ = open_in_browser(&afdian_url());
        });
        let weak_sub_bind = app.as_weak();
        bridge.on_sub_bind_afdian(move |nick| {
            let nick = nick.to_string();
            if let Some(a) = weak_sub_bind.upgrade() {
                a.global::<BackendBridge>().set_sub_busy(true);
                a.global::<BackendBridge>().set_sub_msg_error(false);
            }
            bind_afdian_nick_async(weak_sub_bind.clone(), nick);
        });

        let bridge_run = app.global::<ActionBridge>();
        bridge_run.on_run(move |command, source| {
            let cmd = command.trim().to_string();
            let task_id = TASK_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            // 订阅闸门：设备与刷机功能需要有效订阅（2026-12-18 恢复订阅制）。
            // 未登录 / 订阅到期都在这里统一拦下，并把订阅窗口推到最前。
            if let Some(reason) = subscription_block(&cmd) {
                let w_ui = weak.clone();
                let w_log = weak_log.clone();
                let w_store = store.clone();
                let src = source.to_string();
                push_log(&w_log, &w_store, &format!("[{src}] 已拦截：{reason}"), 3);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(a) = w_ui.upgrade() {
                        show_subscription_dialog(&a, &reason);
                    }
                });
                return;
            }
            // 设备扫描（检测 ADB / Fastboot 设备）：后台线程跑，结果回写工作台。
            if let Some(scan) = device_scan::DeviceScan::menu_command(&cmd) {
                let w_ui = weak.clone();
                let store_scan = store.clone();
                std::thread::spawn(move || {
                    let report = scan.run();
                    let level = report.level;
                    let status = report.status.clone();
                    let output = report.output.clone();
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
            // 环境检测 / 上报：进程快照 + 证书库枚举 + 握手（最长 30s 超时）不能占 UI 线程。
            // 「环境检测」只做本机检测（不联网）；「立即上报」检测 + 匿名上报（需显式同意）。
            if cmd == "env check" || cmd == "env report" {
                let w_ui = weak.clone();
                let w_log = weak_log.clone();
                let w_store = store.clone();
                let src = source.to_string();
                let is_check = cmd == "env check";
                push_log(
                    &weak_log,
                    &store,
                    &format!(
                        "[{src}] {}：{}",
                        if is_check { "env check" } else { "env report" },
                        if is_check { "仅本机检测，不联网、不上报" } else { "检测并匿名上报（需显式同意）" }
                    ),
                    2,
                );
                if let Some(w) = weak.upgrade() {
                    let g = w.global::<ActionBridge>();
                    g.set_status(if is_check { "环境检测中…".into() } else { "环境上报中…".into() });
                    g.set_output("".into());
                    g.set_progress(0.0);
                }
                std::thread::spawn(move || {
                    let (status, output) = if is_check { environment_check() } else { environment_report() };
                    let level = if status.contains("未开启") || status.contains("未完成") { 2 } else { 1 };
                    if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                        push_log(&w_log, &w_store, &format!("[{src}] {status}"), level);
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
            // 云端更新含下载（可能几十 MB），必须后台执行，避免 UI 线程卡死。
            if cmd == "update apply" {
                let w_ui = weak.clone();
                let w_log = weak_log.clone();
                let w_store = store.clone();
                let src = source.to_string();
                push_log(&weak_log, &store, &format!("[{src}] 云端更新：开始（签名清单 → 分段下载 → 双层验签 → 安装）"), 2);
                if let Some(w) = weak.upgrade() {
                    let g = w.global::<ActionBridge>();
                    g.set_status("云端更新中…".into());
                    g.set_output("".into());
                    g.set_progress(0.0);
                }
                std::thread::spawn(move || {
                    let (status, output) = cloud_update_apply();
                    let level = if status.contains("失败") || status.contains("禁用") || status.contains("不可用") { 3 } else { 1 };
                    if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                        push_log(&w_log, &w_store, &format!("[{src}] 云端更新：{status}"), level);
                    }
                    let _ = slint::invoke_from_event_loop(move || {
                        if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                            if let Some(a) = w_ui.upgrade() {
                                let g = a.global::<ActionBridge>();
                                g.set_status(status.into());
                                g.set_output(output.into());
                                if level == 1 { g.set_progress(1.0); }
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
                    let result = edl_bridge::run_ui_command_with(&cmd, move |event| {
                        let kind = event.get("type").and_then(|v| v.as_str()).unwrap_or("");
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
                            msg = Some(format!("EDL 写入进度 {}/{} 字节", done, total_bytes));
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
                        push_log(&w_log, &store_pick, &format!("[生成 OCDT] 已选择 OSIG 备份镜像：{path}"), 1);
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
                push_log(&weak_log, &store, "[生成 OCDT] 已清除 OSIG 备份镜像", 2);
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
                        push_log(&weak_log, &store, &format!("[生成 OCDT] ✗ {msg}"), 3);
                        if let Some(w) = weak.upgrade() {
                            let g = w.global::<ActionBridge>();
                            g.set_status(format!("生成 OCDT：{msg}").into());
                            g.set_output(msg.into());
                        }
                    }
                }
                return;
            }
            // ── MTK：BROM/DA 串口 / 弹文件框 都放后台线程 ────────────────
            // 读分区表、读/擦/写分区动辄几十秒到几分钟；之前同步跑在 UI 线程
            // 上，点一下整个窗口卡死（日志/进度也刷不出来）。这里统一后台执行，
            // 运行中把 `cancelable` 置真压暗按钮，防止重复点击抢占串口。
            let mtk_bg = matches!(
                cmd.as_str(),
                "m:mtk-scan"
                    | "m:mtk-info"
                    | "m:mtk-read-table"
                    | "m:mtk-read-partition"
                    | "m:mtk-erase-selected"
                    | "m:mtk-flash"
                    | "m:mtk-reboot-normal"
                    | "m:mtk-reboot-fastboot"
                    | "m:mtk-da-info"
                    | "m:mtk-gpt-parse"
                    | "m:mtk-bootctrl"
                    | "m:mtk-seccfg"
                    | "m:mtk-rpmb"
            );
            if mtk_bg {
                if MTK_BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    push_log(&weak_log, &store, "[MTK] 已有 MTK 任务在执行，请等待完成", 2);
                    return;
                }
                let w_ui = weak.clone();
                let w_log = weak_log.clone();
                let w_store = store.clone();
                let src = source.to_string();
                let cmd_owned = cmd.clone();
                if let Some(w) = weak.upgrade() {
                    let g = w.global::<ActionBridge>();
                    g.set_cancelable(true);
                    g.set_status(format!("{cmd}：MTK 执行中…").into());
                    g.set_progress(0.0);
                    g.set_progress_text("".into());
                }
                std::thread::spawn(move || {
                    let (status, output) = dispatch_action(&cmd_owned);
                    MTK_BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
                    let ok = !(status.contains("失败")
                        || status.contains("错误")
                        || status.contains("缺少")
                        || status.contains("包含关键分区")
                        || status.contains("未发现")
                        || status.contains("未识别")
                        || status.contains("取消"));
                    let level = if ok { 1 } else { 3 };
                    push_log(&w_log, &w_store, &format!("[{src}] {cmd_owned}：{status}"), level);
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(a) = w_ui.upgrade() {
                            let g = a.global::<ActionBridge>();
                            // cancelable 必须无条件复位：即使期间用户点了别的菜单
                            // 让 TASK_GEN 前进，也不能把工作台按钮永久锁死。
                            g.set_cancelable(false);
                            if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                                g.set_status(status.into());
                                g.set_output(output.into());
                                if ok {
                                    g.set_progress(1.0);
                                }
                            }
                        }
                    });
                });
                return;
            }
            // 重启类动作会等外部工具，不能在 UI 线程同步跑（adb 可能卡几十秒）。
            if cmd.starts_with("m:reboot-") {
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

    // 页面跳转也写进操作日志
    {
        let weak = app.as_weak();
        let store = log_store.clone();
        app.on_navigate(move |page| {
            push_log(&weak, &store, &format!("打开页面：{}", page), 2);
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
    fn engine_setting() -> (String, bool, bool, bool, bool) {
        let s = kun_app::config::settings::AppSettings::load();
        (
            if s.engine_mtk_baud > 0 { s.engine_mtk_baud.to_string() } else { "921600".to_string() },
            s.engine_compat_mode,
            s.edl_post_flash_verify != "off",
            s.env_check_enabled,
            s.receive_beta_updates,
        )
    }

    fn open_settings_overlay() {
        let (baud, compat, verify, envchk, beta) = engine_setting();
        if let Some(w) = app_weak().and_then(|w| w.upgrade()) {
            w.set_settings_status("".into());
            w.set_settings_baud(baud.into());
            w.set_settings_compat_mode(compat);
            w.set_settings_post_verify(verify);
            w.set_settings_env_check(envchk);
            w.set_settings_beta_updates(beta);
            w.set_settings_open(true);
        }
    }

    {
        app.on_open_settings(move || { open_settings_overlay(); });

        // 顶栏主题按钮：深浅色互换并落盘（与设置页共用 apply_ui_setting 通道，
        // 不另写一份持久化逻辑，避免两处口径不一致）。
        let weak_theme = app.as_weak();
        app.on_toggle_theme(move || {
            let Some(w) = weak_theme.upgrade() else { return };
            let theme = w.global::<Theme>();
            let next_dark = !theme.get_dark();
            theme.set_dark(next_dark);
            let (status, detail) = apply_ui_setting("theme", if next_dark { "dark" } else { "light" });
            let msg = if status == "设置已保存" {
                if next_dark { "主题 → 深色（已保存）".to_string() } else { "主题 → 浅色（已保存）".to_string() }
            } else {
                format!("{status}：{detail}")
            };
            w.global::<ActionBridge>().set_status(msg.into());
        });

        // 顶栏设备胶囊：重新扫 adb + fastboot（与工作台「检测设备」同一条链路）
        let weak_refresh = app.as_weak();
        app.on_refresh_device(move || {
            let Some(w) = weak_refresh.upgrade() else { return };
            let g = w.global::<ActionBridge>();
            g.set_status("正在检测设备…".into());
            g.invoke_run("m:adb-devices".into(), "顶栏".into());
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
                push_log(&weak, &store, "选择资料：已取消", 2);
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
                    push_log(&weak, &store, &format!("已载入 {} 个 rawprogram XML（{} 个刷写项），分区表已更新", paths.len(), count), 1);
                }
                Err(err) => push_log(&weak, &store, &format!("XML 资料解析失败：{err}"), 3),
            }
        });
    }

    // 「自动选择」：对齐 C++ MainWindow::autoSelectFirmwareXml —— 选包目录，自动找齐
    // rawprogram XML，同时把目录里的引导（含 9008devprg 多镜像清单）填进引导框。
    {
        let weak = app.as_weak();
        let store = log_store.clone();
        app.on_auto_select_xml(move || {
            let Some(dir) = choose_system_path(
                "dir",
                "选择刷机包目录（自动发现 rawprogram XML）",
                "",
                false,
            )
            .and_then(|v| v.first().cloned()) else {
                push_log(&weak, &store, "自动选择：已取消", 2);
                return;
            };
            let found = match kun_storage::rawprogram::discover(&dir) {
                Ok(v) => v,
                Err(err) => {
                    push_log(&weak, &store, &format!("自动选择失败：{}", err.message), 3);
                    return;
                }
            };
            if found.paths.is_empty() {
                push_log(&weak, &store, &format!("自动选择：{} 里没有 rawprogram*.xml", found.used_directory), 3);
                return;
            }
            if let Some(w) = weak.upgrade() { w.set_dir(found.used_directory.clone().into()); }
            if let Some(m) = WORKBENCH_CTX.get() {
                if let Ok(mut c) = m.lock() { c.dir = found.used_directory.clone(); }
            }
            match load_rawprogram_xml_paths(&found.paths) {
                Ok(count) => push_log(&weak, &store, &format!("自动选择：发现 {} 个 rawprogram XML（{} 个刷写项）", found.paths.len(), count), 1),
                Err(err) => push_log(&weak, &store, &format!("XML 资料解析失败：{err}"), 3),
            }
            // C++ 自动选包时顺手把同目录引导填进引导框（含 qsahara 多镜像清单）
            if let Some(prog) = edl_job::find_programmer(&found.used_directory) {
                if let Some(w) = weak.upgrade() {
                    w.global::<BackendBridge>().set_programmer_path(prog.clone().into());
                }
                if let Some(m) = WORKBENCH_CTX.get() {
                    if let Ok(mut c) = m.lock() { c.programmer = prog.clone(); }
                }
                push_log(&weak, &store, &format!("自动识别引导：{prog}"), 1);
            }
            save_workbench_paths();
        });
    }

    // 选择引导：只在「资料目录里找不到 firehose」时用；选中后写回 BackendBridge + 上下文
    {
        let weak = app.as_weak();
        let store = log_store.clone();
        app.on_choose_programmer(move || {
            let picked = choose_system_path(
                "file",
                "选择 Firehose 引导",
                "引导程序 (*.elf;*.melf;*.mbn;*.bin)|*.elf;*.melf;*.mbn;*.bin|9008 多镜像引导清单 (qsahara_device_programmer.xml)|qsahara_device_programmer.xml|所有文件 (*.*)|*.*",
                false,
            );
            let Some(picked_path) = picked.and_then(|v| v.first().cloned()) else {
                push_log(&weak, &store, "选择引导：已取消", 2);
                return;
            };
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
            push_log(&weak, &store, &format!("已选择引导：{}", path), 1);
            if path != picked_path {
                push_log(
                    &weak,
                    &store,
                    &format!("已自动识别 OPPO/一加 VIP 包：引导文件自动切换为 {}", path),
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
                            &format!(
                                "已识别 Sahara 多镜像引导清单：{} 个镜像（image_id：{}）",
                                manifest.images.len(),
                                manifest.image_ids().iter().map(|id| id.to_string())
                                    .collect::<Vec<_>>().join(", ")
                            ),
                            1,
                        );
                    }
                    Err(err) => {
                        push_log(&weak, &store, &format!("引导清单校验失败：{}", err.message), 3);
                    }
                }
            }
            if let Some(g) = WORKBENCH_CTX.get().and_then(|m| m.lock().ok()) {
                let mut guard = g;
                guard.programmer = path.clone();
            }
            if let Some(a) = weak.upgrade() {
                a.global::<BackendBridge>().set_programmer_path(path.clone().into());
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
            // 选择引导后立刻自动识别 OPPO / 一加 VIP 配套文件（无需再点「OPPO VIP 验证」）。
            if let Some(pkg) = &vip {
                push_log(
                    &weak,
                    &store,
                    "已自动识别 OPPO/一加 VIP 引导包（Digest / Sign 已自动加载，刷写时自动带上）",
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
        app.on_sync_ctx(move |dir, mode, storage, port, lun, protect, keep_data, auto_reboot, mtk_xml| {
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
                guard.mtk_xml = mtk_xml;
            }
        });
    }

    // MTK 文件选择：DA / Preloader / Auth
    {
        let weak = app.as_weak();
        let store = log_store.clone();
        app.on_choose_mtk_file(move |kind| {
            let kind = kind.to_string();
            let (title, filter) = match kind.as_str() {
                "preloader" => ("选择 Preloader 文件", "Preloader (*.bin)|*.bin|所有文件 (*.*)|*.*"),
                "auth" => ("选择 Auth 文件", "Auth (*.auth;*.bin)|*.auth;*.bin|所有文件 (*.*)|*.*"),
                _ => ("选择 MTK DA 文件", "DA (*.bin;*.da)|*.bin;*.da|所有文件 (*.*)|*.*"),
            };
            let Some(path) = choose_system_path("file", title, filter, false)
                .and_then(|v| v.first().cloned()) else {
                push_log(&weak, &store, &format!("MTK {kind}：已取消"), 2);
                return;
            };
            match kind.as_str() {
                "preloader" => set_mtk_file("preloader", &path),
                "auth" => set_mtk_file("auth", &path),
                _ => set_mtk_file("da", &path),
            }
            let label = match kind.as_str() {
                "preloader" => "Preloader",
                "auth" => "授权文件",
                _ => "DA",
            };
            push_log(&weak, &store, &format!("[MTK] 已选择{label}：{path}"), 1);
            // 写回 MtkBridge，路径框才会刷新（之前只存 MTK_FILES，界面永远空白）
            if let Some(a) = weak.upgrade() {
                publish_mtk_files(&a);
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
        bridge.on_pick_partition_image(move |index| {
            let index = index.max(0) as usize;
            let name = PARTITIONS
                .get()
                .and_then(|m| m.lock().ok())
                .and_then(|g| g.get(index).map(|e| e.name.clone()))
                .unwrap_or_default();
            let Some(path) = choose_image(&name) else {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("选择镜像：已取消（{name}）"), 2);
                }
                return;
            };
            if let Some(store) = PARTITIONS.get() {
                if let Ok(mut guard) = store.lock() {
                    if let Some(entry) = guard.get_mut(index) {
                        entry.image = path.clone();
                        entry.checked = true;
                        if let Ok(meta) = std::fs::metadata(&path) {
                            entry.size_bytes = meta.len();
                        }
                    }
                }
            }
            if let Some(sink) = ui_sink() {
                sink.log(&format!("[{name}] 已绑定镜像 {path}"), 1);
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
                        center_main_window(a.window());
                        a.show().ok();
                    }
                    if let Some(l) = wl.upgrade() {
                        l.set_message(format!("{}，正在进入…", message).into());
                        l.set_message_error(false);
                        l.set_busy(false);
                        l.hide().ok();
                    }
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
            // 订阅闸门：登出即清空权益与缓存，避免下一个用户继承上一个的订阅。
            kun_app::billing_service::clear_gate_for_logout();
            if let Some(l) = weak_login.upgrade() {
                reset_login_form(&l);
                l.set_message("请重新登录".into());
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

    // 正式版版本号：与 Cargo.toml 保持一致。
    // 2026-12-18：正式版切到 Slint 外壳（4.x 线），版本号只显示数字，
    // 作者后缀由「关于」与官网承载，顶栏胶囊不再塞长串。
    app.global::<BackendBridge>().set_version_text(env!("CARGO_PKG_VERSION").into());
    app.global::<BackendBridge>().set_username_text("未登录".into());
    app.global::<BackendBridge>().set_vip_text("".into());

    // 开发期布局预览（仅 debug 构建）：`KUN_UI_PREVIEW=1` 直接进工作台，
    // 跳过真实登录，用来核对布局与菜单。**release 构建里整段被编译掉**，
    // 发布版仍然必须先登录。
    #[cfg(debug_assertions)]
    if std::env::var("KUN_UI_PREVIEW").map(|v| v == "1").unwrap_or(false) {
        let b = app.global::<BackendBridge>();
        // 官网/文档配图用 `KUN_UI_SHOT=1`：把预览占位身份换成展示用名字，
        // 免得对外截图里露出「布局预览（未登录，仅 debug 构建）」。同样只在 debug 构建生效。
        let shot = std::env::var("KUN_UI_SHOT").map(|v| v == "1").unwrap_or(false);
        b.set_username_text(if shot { "小坤ovo" } else { "预览用户" }.into());
        b.set_signature_text(if shot { "小坤ovo" } else { "布局预览（未登录，仅 debug 构建）" }.into());
        b.set_vip_text("预览".into());
        b.set_subscription_text("会员 · 预览".into());
        b.set_expiry_text("2099-12-31".into());
        b.set_role_text("普通用户".into());
        app.global::<DeviceBridge>().set_ports(ModelRc::new(VecModel::from(
            vec![slint::SharedString::from("COM3"), slint::SharedString::from("COM12")],
        )));
        // 逐页截图用：KUN_UI_PAGE=EdlFlash 直接落到某个功能页，方便一次跑完 19 页。
        if let Ok(page) = std::env::var("KUN_UI_PAGE") {
            if !page.trim().is_empty() {
                app.set_current_page(page.as_str().into());
            }
        }
        // 截图用：KUN_UI_SETTINGS=1 直接展开设置覆盖层
        if std::env::var("KUN_UI_SETTINGS").map(|v| v == "1").unwrap_or(false) {
            app.set_settings_open(true);
        }
        // 截图用：KUN_UI_DARK=1 强制深色
        if std::env::var("KUN_UI_DARK").map(|v| v == "1").unwrap_or(false) {
            app.global::<Theme>().set_dark(true);
        }
        center_main_window(app.window());
        app.show()?;
        return app.run().map_err(|e| {
            eprintln!("界面退出：{e}");
            slint::PlatformError::from(e.to_string())
        });
    }

    // 首屏：只显示登录窗；未登录不能进入工作台。
    app.hide()?;
    login.run()?;
    Ok(())
}

#[cfg(test)]
mod env_check_tests {
    use super::*;

    /// 设置页「环境检测」= 纯本机检测：必须给出可读结果，且明示不联网、不上报。
    #[test]
    fn env_check_is_local_only_and_reports_no_upload() {
        let (status, output) = environment_check();
        assert!(status.starts_with("环境检测完成"), "status={status}");
        assert!(output.contains("未联网、未上报"), "output={output}");
        assert!(
            output.contains("未发现风险信号") || output.contains("· "),
            "output={output}"
        );
    }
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
        assert!(status.contains("adb"), "status={status}");
        assert!(status.contains("fastboot"), "status={status}");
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
        assert!(status.contains("已发送 adb reboot REC"));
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
}
