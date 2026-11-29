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

mod edl_bridge;
mod edl_job;
mod vip_discover;

// 供 dispatch 层访问会话 token / UI（避免把参数透传到每个命令）
static AUTH_TOKEN: OnceLock<Arc<Mutex<Option<String>>>> = OnceLock::new();
static APP_WEAK: OnceLock<Mutex<slint::Weak<AppWindow>>> = OnceLock::new();
static TASK_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// EDL 维护动作的共享状态（同一时刻只允许一个串口任务）。
static EDL_STATE: OnceLock<edl_job::EdlState> = OnceLock::new();
/// 界面上的「资料目录 / 模式 / LUN」等运营参数，由 UI 侧回写，供菜单动作使用。
static WORKBENCH_CTX: OnceLock<Mutex<WorkbenchCtx>> = OnceLock::new();
/// 分区表：从设备读回或从 XML 解析出来的行（勾选状态由 UI 改、容量由这里算）。
static PARTITIONS: OnceLock<Mutex<Vec<PartitionEntry>>> = OnceLock::new();
/// MTK 三个文件：(preloader, auth, da)。UI 只做展示，真实路径以这里为准。
static MTK_FILES: OnceLock<Mutex<(String, String, String)>> = OnceLock::new();

/// 当前载入的 rawprogram XML（读回 GPT 后按 label 重新绑定镜像，对齐 C++ `m_selectedXmlPaths`）。
static SELECTED_XML: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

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
            let status = if v.is_empty() { "未获取到版本信息".to_string() }
                else if v.contains("1.0.0") { format!("已是最新版本 {}", v) }
                else { format!("发现新版本 {}（当前 1.0.0 beta）", v) };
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
                const PS: &str = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.OpenFileDialog; $d.Title='选择 Firehose Programmer'; $d.Filter='引导程序 (*.elf;*.melf;*.mbn;*.bin)|*.elf;*.melf;*.mbn;*.bin|9008 多镜像引导清单 (qsahara_device_programmer.xml)|qsahara_device_programmer.xml|所有文件 (*.*)|*.*'; if($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK){ Write-Output $d.FileName }";
                let output = std::process::Command::new("powershell.exe")
                    .args(["-NoProfile", "-STA", "-WindowStyle", "Hidden", "-Command", PS])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output();
                let Ok(out) = output else { return ("选择引导失败".into(), "无法启动文件对话框".into()); };
                let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if path.is_empty() { return ("已取消".into(), "未选择引导文件".into()); }
                let mut vip_info = String::new();
                if let Some(parent) = std::path::Path::new(&path).parent() {
                    if let Some(pkg) = vip_discover::discover(parent, Some(&path), true) {
                        if let Some(w) = APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade()) {
                            let weak = w.as_weak();
                            let dig = pkg.digest.clone();
                            let sig = pkg.sign.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(a) = weak.upgrade() {
                                    let g = a.global::<BackendBridge>();
                                    g.set_vip_digest(dig.into());
                                    g.set_vip_sign(sig.into());
                                    g.set_vip_detected(true);
                                }
                            });
                        }
                        vip_info = format!("\n自动发现 OPPO VIP 包：Digest={} Sign={}", pkg.digest, pkg.sign);
                    }
                }
                if let Some(w) = APP_WEAK.get().and_then(|g| g.lock().ok()).and_then(|g| g.upgrade()) {
                    let weak = w.as_weak();
                    let p = path.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(a) = weak.upgrade() {
                            a.global::<BackendBridge>().set_programmer_path(p.into());
                        }
                    });
                }
                let xml_info = if kun_app::sahara_programmer::is_programmer_xml(std::path::Path::new(&path)) {
                    match kun_app::sahara_programmer::load(std::path::Path::new(&path)) {
                        Ok(m) => format!("\n多镜像引导清单：{} 个镜像", m.images.len()),
                        Err(err) => format!("\n引导清单校验失败：{}", err.message),
                    }
                } else {
                    String::new()
                };
                return ("已选择引导".into(), format!("Programmer：{}{}{}", path, vip_info, xml_info));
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

/// 用系统文件对话框选一个镜像文件（取消返回 None）。
fn choose_image(partition: &str) -> Option<String> {
    let script = format!(
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms; \
         $d=New-Object System.Windows.Forms.OpenFileDialog; \
         $d.Title='选择 {partition} 的镜像'; \
         $d.Filter='镜像文件 (*.img;*.bin)|*.img;*.bin|所有文件 (*.*)|*.*'; \
         if($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK){{ Write-Output $d.FileName }}"
    );
    choose_file(&script)
}

/// 把分区表状态推给 UI（行 + 统计行 + 表头全选态）。
///
/// 统计文案与 C++ `updateCheckedCount()` 同口径：
///   · 空表：「尚未载入分区 · 先选 rawprogram XML 或连接设备读取分区表」
///   · 未勾选：「共 N 个分区 · 已绑定镜像 M · 未勾选」
///   · 有勾选：「共 N 个分区 · 已绑定镜像 M · 已选 K 个 · 合计 X」
fn push_partitions() {
    let Some(store) = PARTITIONS.get() else { return };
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

    let rows: Vec<LockedPartitionRow> = entries
        .iter()
        .map(|e| {
            let status = if !e.image.is_empty() {
                "镜像已选择"
            } else if e.checked {
                "双击选择镜像"
            } else if e.guarded {
                "保护已开启"
            } else {
                "就绪"
            };
            let tone = if !e.image.is_empty() { 0 } else if e.checked || e.guarded { 1 } else { 0 };
            LockedPartitionRow {
                name: e.name.clone(),
                file: e.image.clone(),
                size: if e.size_bytes > 0 { edl_job::human_bytes(e.size_bytes) } else { "—".to_string() },
                status: status.to_string(),
                tone,
                checked: e.checked,
            }
        })
        .collect();

    if let Some(window) = APP_WEAK.get().and_then(|m| m.lock().ok()).and_then(|g| g.upgrade()) {
        let weak = window.as_weak();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(app) = weak.upgrade() {
                let model: Vec<PartitionRow> = rows
                    .iter()
                    .map(|r| PartitionRow {
                        name: r.name.clone().into(),
                        file: r.file.clone().into(),
                        size: r.size.clone().into(),
                        status: r.status.clone().into(),
                        status_tone: r.tone,
                        checked: r.checked,
                    })
                    .collect();
                app.global::<PartitionBridge>()
                    .set_rows(ModelRc::new(VecModel::from(model)));
                app.global::<PartitionBridge>().set_summary(summary.into());
                let workbench_all = all_checked;
                let _ = workbench_all;
            }
        });
    }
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
pub(crate) fn apply_gpt_partitions(lun: u32, sector_size: u64, items: &[Value]) -> usize {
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
        });
    }
    let count = rows.len();
    if let Some(store) = PARTITIONS.get() {
        if let Ok(mut guard) = store.lock() {
            *guard = rows;
        }
    }
    let _ = lun;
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
    let (ok, doc) = api_request("GET", "/api/v2/app/version", None);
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
    match service.run_and_apply("1.0.0", &exe) {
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
        "1.0.0-beta",
        "UI 会话操作日志",
    ) {
        Ok(msg) => ("日志已上传".into(), format!("{msg}\n文件：{}", path.display())),
        Err(e) => ("上传失败".into(), e),
    }
}

/// 最小环境上报：默认关闭，只有设置 KUN_ENV_REPORT=1 才发包；不采集路径/用户/IP/指纹。
fn environment_report() -> (String, String) {
    if !kun_app::env_report::enabled() {
        return ("环境上报未开启".into(), "KUN_ENV_REPORT≠1，按隐私口径不采集、不上报".into());
    }
    let token = AUTH_TOKEN.get().and_then(|g| g.lock().ok()).and_then(|g| g.clone());
    if kun_app::env_report::report_basic_with_token("1.0.0-beta", token.as_deref()) {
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
    extra.push("--lun".into());
    extra.push(context.lun.to_string());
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
        let (exe, tools_dir): (String, Option<String>) = match lower.as_str() {
            "adb" => (
                paths.adb.to_string_lossy().into_owned(),
                paths.adb.parent().map(|p| p.to_string_lossy().into_owned()),
            ),
            "fastboot" => (
                paths.fastboot.to_string_lossy().into_owned(),
                paths.fastboot.parent().map(|p| p.to_string_lossy().into_owned()),
            ),
            "cmd" | "cmd.exe" => ("cmd.exe".to_string(), None),
            other if std::path::Path::new(other).is_file() => (
                std::path::Path::new(other).canonicalize().unwrap_or_else(|_| other.into()).to_string_lossy().into_owned(),
                std::path::Path::new(other).parent().map(|p| p.to_string_lossy().into_owned()),
            ),
            other => (other.to_string(), None),
        };

        let mut script = String::from("@echo off\r\n");
        if let Some(td) = &tools_dir {
            script.push_str(&format!("set \"PATH={};%PATH%\"\r\n", td));
        }
        script.push_str(&format!("cd /d \"{}\"\r\n", dir));
        script.push_str(&format!("title KunClient - {}\r\n", program));
        script.push_str(&format!("echo KunClient: {} @ {}\r\necho.\r\n", program, dir));
        if !lower.starts_with("cmd") {
            script.push_str(&format!("\"{}\"\r\n", exe));
        }
        let script_path = std::env::temp_dir().join(format!("kunclient-console-{}.cmd", std::process::id()));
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

/// 打开设备管理器：直接拉起 mmc.exe devmgmt.msc，不再依赖 `cmd /c start`。
fn open_device_manager() -> (String, String) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
        let mmc = std::path::Path::new(&root).join("System32").join("mmc.exe");
        let result = if mmc.is_file() {
            std::process::Command::new(&mmc).arg("devmgmt.msc").creation_flags(CREATE_NEW_CONSOLE).spawn()
        } else {
            std::process::Command::new("mmc.exe").arg("devmgmt.msc").spawn()
        };
        match result {
            Ok(_) => ("已打开设备管理器".to_string(), "devmgmt.msc".to_string()),
            Err(e) => ("打开设备管理器失败".to_string(), e.to_string()),
        }
    }
    #[cfg(not(windows))]
    {
        ("仅 Windows 支持".to_string(), String::new())
    }
}

// ── Y700 一键免解 Root（无界面引擎）───────────────────────────────────────
// 引擎是随包 kun-root-cli.exe（C++ 完整 RootWorker），这里只负责启动、读 NDJSON、
// 把阶段/日志/进度写回工作台。不创建窗口、不新增页面。
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn y700_root_paths() -> (std::path::PathBuf, std::path::PathBuf) {
    let exe = std::env::current_exe().unwrap_or_default();
    let dir = exe.parent().unwrap_or_else(|| std::path::Path::new("."));

    let mut cli = std::env::var("KC_ROOT_CLI")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| dir.join("kun-root-cli.exe"));
    let mut res = std::env::var("KC_ROOT_RESOURCES")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| dir.join("y700root"));

    // 开发期从 target/debug 直接跑时用仓库里的构建产物。
    if !cli.is_file() {
        let dev = dir.join("../../../../src/cpp/build/kun-root-cli.exe");
        if dev.is_file() { cli = dev; }
    }
    if !res.is_dir() {
        let dev = dir.join("../../../../src/cpp/resources/y700root");
        if dev.is_dir() { res = dev; }
    }
    (cli, res)
}

fn run_y700_root(model: &str, port: &str) -> (bool, String, String) {
    let (cli, resources) = y700_root_paths();
    if !cli.is_file() {
        let msg = format!("未找到 Root 引擎：{}（请随包携带 kun-root-cli.exe）", cli.display());
        return (false, "Root 引擎缺失".into(), msg);
    }
    if !resources.is_dir() {
        let msg = format!("未找到 Root 资源：{}（请随包携带 y700root 目录）", resources.display());
        return (false, "Root 资源缺失".into(), msg);
    }

    let mut args: Vec<String> = vec![
        "--model".into(), model.into(),
        "--manager".into(), "ksu".into(),
        "--slot".into(), "a".into(),
        "--resources".into(), resources.to_string_lossy().into_owned(),
        "--yes".into(),
    ];
    let p = port.trim();
    if !p.is_empty() && p != "串口" && p != "-" {
        args.push("--port".into());
        args.push(p.to_string());
    }

    let mut command = std::process::Command::new(&cli);
    command.args(&args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW); // 无控制台、无窗口

    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => return (false, "启动 Root 引擎失败".into(), e.to_string()),
    };

    let mut ok = false;
    let mut final_status = String::new();
    let mut lines = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        for line in std::io::BufReader::new(stdout).lines().map_while(Result::ok) {
            lines.push(line.clone());
            let event: Value = match serde_json::from_str(&line) { Ok(v) => v, Err(_) => continue };
            let kind = event.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let message = event.get("message").and_then(|v| v.as_str()).unwrap_or("");
            let sink = ui_sink();
            match kind {
                "status" | "confirm" | "wait" => {
                    if !message.is_empty() {
                        final_status = message.to_string();
                        if let Some(s) = &sink { s.set_status(message); }
                    }
                }
                "log" | "error" => {
                    if !message.is_empty() {
                        let level = if kind == "error" { 3 } else { 2 };
                        if let Some(s) = &sink { s.log(message, level); }
                    }
                }
                "progress" => {
                    let value = event.get("value").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                    if let Some(s) = &sink {
                        s.set_info(move |app| {
                            app.global::<ActionBridge>().set_progress(value / 100.0);
                        });
                    }
                }
                "result" => {
                    let data = event.get("data").unwrap_or(&Value::Null);
                    ok = data.get("success").and_then(|v| v.as_bool()).unwrap_or(false);
                    final_status = data.get("message").and_then(|v| v.as_str())
                        .or_else(|| data.get("error").and_then(|v| v.as_str()))
                        .unwrap_or("")
                        .to_string();
                    if let Some(s) = &sink {
                        let detail = format!(
                            "机型 {} · 管理器 {} · 写入槽位 {} · 回读校验 {}",
                            data.get("model").and_then(|v| v.as_str()).unwrap_or("-"),
                            data.get("manager").and_then(|v| v.as_str()).unwrap_or("-"),
                            data.get("writtenSlots").and_then(|v| v.as_str()).unwrap_or("-"),
                            if data.get("imagesVerified").and_then(|v| v.as_bool()).unwrap_or(false) { "通过" } else { "未完成" },
                        );
                        s.log(&detail, if ok { 1 } else { 3 });
                        if let Some(dir) = data.get("stageDir").and_then(|v| v.as_str()) {
                            if !dir.is_empty() { s.log(&format!("工作目录：{dir}"), 2); }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let exit = child.wait().map(|s| s.success()).unwrap_or(false);
    let success = ok && exit;
    if final_status.is_empty() {
        final_status = if success { "Y700 一键免解 Root 完成".into() } else { "Y700 Root 失败".into() };
    }
    (success, final_status, lines.join("\n"))
}

/// 主窗口首次显示时居中（Slint 默认位置可能沿用上次的窗口位置）。
fn center_main_window(window: &slint::Window) {
    #[cfg(target_os = "windows")]
    {
        unsafe extern "system" {
            fn GetSystemMetrics(index: i32) -> i32;
        }
        unsafe {
            let x = (GetSystemMetrics(0) - 920) / 2;
            let y = (GetSystemMetrics(1) - 590) / 2;
            window.set_position(slint::LogicalPosition::new(x as f32, y as f32));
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
        // 高通功能：设备只在 9008 也能重启到指定模式（写 misc BCB + Firehose reset）
        "edl-reboot-system" => submit_edl(
            "EDL 重启到系统",
            "reboot-to",
            vec!["--target".into(), "system".into()],
        ),
        "edl-reboot-recovery" => submit_edl(
            "EDL 重启到 Recovery",
            "reboot-to",
            vec!["--target".into(), "recovery".into()],
        ),
        "edl-reboot-fastbootd" => submit_edl(
            "EDL 重启到 FastbootD",
            "reboot-to",
            vec!["--target".into(), "fastbootd".into()],
        ),
        "edl-vip" => {
            // Digest/Sign 由资料目录自动发现后写进 BackendBridge，这里真正下发到 CLI。
            let (digest, sign) = APP_WEAK
                .get()
                .and_then(|g| g.lock().ok())
                .and_then(|g| g.upgrade())
                .map(|w| {
                    let b = w.global::<BackendBridge>();
                    (b.get_vip_digest().to_string(), b.get_vip_sign().to_string())
                })
                .unwrap_or_default();
            if digest.is_empty() || sign.is_empty() {
                (
                    "OPPO VIP 验证：缺少 Digest/Sign".into(),
                    "请在资料目录放入 Digest*.bin 与 Sign*.bin，然后重新选择引导让它自动发现".into(),
                )
            } else {
                submit_edl(
                    "OPPO VIP 验证",
                    "vip",
                    vec!["--digest".into(), digest, "--sign".into(), sign],
                )
            }
        }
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
        "mtk-flash" => {
            // 完整链路：scatter 解析 → 生成 jobs.json → 调 kunclient-cli mtk flash
            let context = menu_ctx();
            if context.dir.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("[MTK 刷写] ✗ 请先选择 MTK 固件目录（含 scatter 文件）", 3);
                }
                return ("MTK 刷写：缺少固件目录".into(), String::new());
            }
            let Some(scatter) = find_first_with_ext(&context.dir, &["txt", "xml"])
                .filter(|p| {
                    let n = p.file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
                    n.contains("scatter") || n.ends_with(".txt")
                })
            else {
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

            // 端口 + DA
            let (preloader, auth, da) = MTK_FILES
                .get()
                .and_then(|m| m.lock().ok())
                .map(|g| g.clone())
                .unwrap_or_default();
            let _ = auth;
            let port = if context.port.is_empty() || context.port == "串口" {
                String::new()
            } else {
                context.port.clone()
            };
            if port.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("[MTK 刷写] ✗ 请先在「串口」里选 MTK 端口（MTK USB Port / COMx）", 3);
                }
                return ("MTK 刷写：缺少端口".into(), String::new());
            }
            if da.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("[MTK 刷写] ✗ 请先选 DA 文件（MTK_AllInOne_DA.bin）", 3);
                }
                return ("MTK 刷写：缺少 DA".into(), String::new());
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
            if let Some(sink) = ui_sink() {
                sink.log("[MTK 刷写] 开始刷写（真实 BROM/DA 链路，耗时较长）…", 2);
            }
            run_cli_logged("MTK 刷写", &args, "MTK 刷写")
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
        "kick-edl-mi" => fdl_mi_flow(),
        "kick-edl-lenovo" => adb_then_fastboot(
            "联想/安卓 踢 EDL",
            &[&["reboot", "edl"]],
            &[&["oem", "edl"], &["reboot", "edl"]],
        ),
        "kick-edl-oem" => adb_then_fastboot(
            "免 BL 进 EDL",
            &[&["reboot", "edl"]],
            &[&["oem", "edl"]],
        ),
        // ── 解锁与清锁 ──────────────────────────────────────────
        "remove-frp" => {
            // FRP 只能靠 fastboot 擦对应分区；机型差异大，这里只下发标准命令
            if let Some(sink) = ui_sink() {
                sink.log(
                    "[MI 移除 FRP] 下发 fastboot erase frp / persist（不同机型分区名不同，失败请换 frp 或 config）",
                    2,
                );
            }
            fastboot_chain("MI 移除 FRP", &[&["erase", "frp"], &["erase", "config"], &["erase", "persist"]])
        }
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
            let Some(path) = choose_file(
                "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms; \
                 $d=New-Object System.Windows.Forms.OpenFileDialog; $d.Title='选择 APK'; $d.Filter='APK (*.apk)|*.apk|所有文件 (*.*)|*.*'; \
                 if($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK){ Write-Output $d.FileName }",
            ) else {
                if let Some(sink) = ui_sink() {
                    sink.log("[安装 APK] 已取消", 2);
                }
                return ("安装 APK：已取消".to_string(), String::new());
            };
            run_tool_logged("安装 APK", &tools::ToolsPaths::detect().adb, &["install", "-r", &path])
        }
        // ── 制作与生成 ──────────────────────────────────────────
        "make-gki" => {
            // 真实拆解 boot.img：解析 header（v0-v4），把 kernel / ramdisk / second
            // 分别落盘，并读出内核版本串。逻辑在 kun-storage::bootimg（有单测）。
            let dir = menu_ctx().dir;
            if dir.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("[制作 GKI] ✗ 请先在「资料目录」选择含 boot.img 的目录", 3);
                }
                return ("制作 GKI：缺少资料目录".to_string(), String::new());
            }
            let boot = std::path::Path::new(&dir).join("boot.img");
            if !boot.is_file() {
                if let Some(sink) = ui_sink() {
                    sink.log(&format!("[制作 GKI] ✗ 目录里没有 boot.img（{}）", boot.display()), 3);
                }
                return ("制作 GKI：找不到 boot.img".to_string(), String::new());
            }
            let (image, data) = match kun_storage::bootimg::parse_file(&boot) {
                Ok(v) => v,
                Err(e) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[制作 GKI] ✗ {e}"), 3);
                        sink.log(
                            "  可能是：文件不是 boot 镜像 / 被截断 / page_size 异常",
                            2,
                        );
                    }
                    return ("制作 GKI：解析失败".to_string(), e);
                }
            };
            let out_dir = std::path::Path::new(&dir).join("gki-out");
            let _ = std::fs::create_dir_all(&out_dir);
            let mut written = Vec::new();
            let mut failed = Vec::new();

            let mut dump = |name: &str, bytes: &[u8]| {
                let path = out_dir.join(format!("{name}.img"));
                match std::fs::write(&path, bytes) {
                    Ok(_) => written.push((name.to_string(), path, bytes.len())),
                    Err(e) => failed.push(format!("{name}：{e}")),
                }
            };
            // 内核
            dump("kernel", image.kernel.slice(&data));
            // ramdisk（v3/v4 通常为空，那是 GKI 的正常形态）
            if image.ramdisk.size > 0 {
                dump("ramdisk", image.ramdisk.slice(&data));
            }
            // second（老镜像的 recovery dtbo 之类）
            if let Some(second) = &image.second {
                dump("second", second.slice(&data));
            }

            let mut summary = Vec::new();
            summary.push(format!("{}（page {}）", image.kind.label(), image.page_size));
            if let Some(ver) = kun_storage::bootimg::kernel_version_string(image.kernel.slice(&data)) {
                summary.push(format!("内核：{ver}"));
            }
            if image.is_gki {
                summary.push("形态：GKI（无内嵌 ramdisk，ramdisk 在 init_boot/vendor_boot 里）".to_string());
            }

            if let Some(sink) = ui_sink() {
                sink.log(&format!("[制作 GKI] {}", summary.join(" · ")), 1);
                for (name, path, len) in &written {
                    sink.log(
                        &format!("  {name} → {}（{}）", path.display(), edl_job::human_bytes(*len as u64)),
                        0,
                    );
                }
                for e in &failed {
                    sink.log(&format!("  ✗ {e}"), 3);
                }
                sink.log(
                    &format!("  输出目录：{}", out_dir.display()),
                    2,
                );
            }

            if written.is_empty() {
                return ("制作 GKI：没解出任何段".to_string(), failed.join("\n"));
            }
            let detail = format!(
                "{}\n{}",
                summary.join(" · "),
                written
                    .iter()
                    .map(|(n, p, l)| format!("{n}: {} ({l} bytes)", p.display()))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
            ("制作 GKI：已拆解".to_string(), detail)
        }
        "gen-ocdt" => {
            let model = "PLQ110";
            let out = state_dir().join(format!("ocdt-{model}.bin"));
            let _ = std::fs::create_dir_all(state_dir());
            let args = vec![
                "storage".to_string(),
                "ocdt-generate".to_string(),
                "--model".to_string(),
                model.to_string(),
                "--out".to_string(),
                out.to_string_lossy().into_owned(),
            ];
            match edl_bridge::run_cli_command(&args) {
                Ok((status, output)) => {
                    if let Some(sink) = ui_sink() {
                        sink.log(&format!("[生成 OCDT] {status} → {}", out.display()), 1);
                        for l in output.lines().take(8) {
                            sink.log(&format!("  {l}"), 0);
                        }
                    }
                    (status, output)
                }
                Err(e) => ("生成 OCDT 失败".to_string(), e),
            }
        }
        // ── 其他界面（图1）──────────────────────────────────────
        "extra-tools" => {
            run_cli_logged(
                "附加功能",
                &["storage".to_string(), "rawprogram".to_string(), "--dir".to_string(), menu_ctx().dir],
                "附加功能",
            )
        }
        "analyze-lun" => {
            run_cli_logged(
                "分析 LUN",
                &["edl".to_string(), "storage-info".to_string()],
                "分析 LUN",
            )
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
        "modify-partition" => {
            let dir = menu_ctx().dir;
            run_cli_logged(
                "修改分区",
                &["storage".to_string(), "rawprogram".to_string(), "--dir".to_string(), dir],
                "修改分区",
            )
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
                sink.log("[Cust制作] 需要 cust 分区镜像；本版未内置打包器", 2);
            }
            ("Cust制作：需 cust 镜像".to_string(), String::new())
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
        "mtk-scan" => {
            run_cli_logged("检测 MTK 端口", &["mtk".to_string(), "scan".to_string()], "检测 MTK 端口")
        }
        "mtk-da-info" => {
            let (_, _, da) = MTK_FILES
                .get()
                .and_then(|m| m.lock().ok())
                .map(|g| g.clone())
                .unwrap_or_default();
            let da = if da.is_empty() { menu_ctx().dir.clone() } else { da };
            if da.is_empty() {
                if let Some(sink) = ui_sink() {
                    sink.log("[读取 DA 信息] ✗ 请先选择 DA 文件", 3);
                }
                return ("读取 DA 信息：缺少 DA".to_string(), String::new());
            }
            run_cli_logged(
                "读取 DA 信息",
                &["mtk".to_string(), "da".to_string(), "--file".to_string(), da],
                "读取 DA 信息",
            )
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

        other => (format!("未知动作：{other}"), String::new()),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
//  快捷操作 / 其他界面 用的辅助函数
// ═══════════════════════════════════════════════════════════════════════════

/// 第一个在线 ADB 设备的序列号。
fn first_adb_serial(paths: &tools::ToolsPaths) -> Option<String> {
    tools::adb_devices(paths).ok().and_then(|d| d.first().map(|x| x.serial.clone()))
}

/// MI 踢 EDL：走 C++ 版 FDL 全流程（getvar token → 用户签名 → stage → oem edl → 等 9008）。
/// 与简单 `adb reboot edl` 不同：BL 锁住的机型必须先读设备 blob 并由用户提供 sig。
// Slint 组件句柄不是 Send/Sync，只能放在 UI 线程局部；回调都经 invoke_from_event_loop。
thread_local! {
    static FDL_DIALOG: std::cell::RefCell<Option<FdlDialog>> = const { std::cell::RefCell::new(None) };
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
    let Some(path) = choose_file(&format!(
        "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms; \
         $d=New-Object System.Windows.Forms.OpenFileDialog; \
         $d.Title='选择要写回 {partition} 的镜像（取消 = 只备份不写入）'; \
         $d.Filter='分区镜像 (*.bin;*.img)|*.bin;*.img|所有文件 (*.*)|*.*'; \
         if($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK){{ Write-Output $d.FileName }}"
    )) else {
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

/// 用 PowerShell 弹一个系统文件选择框（不弹控制台窗口），取消返回 None。
fn choose_file(script: &str) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-WindowStyle", "Hidden", "-Command", script])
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

/// 由真实事件写入操作日志（不在 Slint 里写死任何一行）。
fn push_log(weak: &slint::Weak<AppWindow>, store: &LogStore, text: &str, level: i32) {
    let entry = WorkLogLine { time: now_stamp().into(), text: text.into(), level };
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
    let plain = snapshot
        .iter()
        .map(|l| format!("{} {}", l.time.to_string(), l.text.to_string()))
        .collect::<Vec<_>>()
        .join("\n");
    let w = weak.clone();
    let _ = slint::invoke_from_event_loop(move || {
        if let Some(app) = w.upgrade() {
            let bus = app.global::<LogBus>();
            bus.set_lines(ModelRc::new(VecModel::from(snapshot)));
            bus.set_plain_text(plain.into());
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
    l.set_tab(1);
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
}

/// `/api/v2/profile` 返回的账号展示信息：签名、用户名、会员等级、到期时间。
fn profile_fields(res: &ApiResult) -> Option<(String, String, String, String)> {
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
    let vip = first_nonempty(str_of(d, "vipLevelLabel"), str_of(d, "vipLevel"));
    let raw_expiry = first_nonempty(str_of(d, "vipExpireAt"), str_of(d, "vip_expire_at"));
    let expiry = if raw_expiry.is_empty() {
        "未开通".to_string()
    } else if raw_expiry.starts_with("2099") {
        "永久".to_string()
    } else {
        raw_expiry.chars().take(10).collect()
    };
    Some((signature, username, vip, expiry))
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

    let login = LoginWindow::new()?;
    let app = AppWindow::new()?;

    // 独立投屏弹窗：ADB / OTG 鼠标(UHID) / 纯 OTG(AOA) 三种模式。
    // 与工作台共用 ActionBridge 全局，所以按钮调用的仍是真实 scrcpy / adb 命令。
    let mirror_dialog = MirrorDialog::new()?;
    {
        let bridge = app.global::<ActionBridge>();
        let weak_dialog = mirror_dialog.as_weak();
        bridge.on_show_mirror(move || {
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
    SELECTED_XML.set(Mutex::new(Vec::new())).ok();
    MTK_FILES.set(Mutex::new((String::new(), String::new(), String::new()))).ok();
    // 当前会话 token（不依赖"记住登录"，刷新权益时用）
    let auth_token: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    AUTH_TOKEN.set(auth_token.clone()).ok();
    APP_WEAK.set(Mutex::new(app.as_weak())).ok();
    // 恢复上次的资料目录 / 引导（存在且仍有效才回填，避免指向已删除的路径）
    {
        let (dir, programmer) = load_workbench_paths();
        let dir_ok = !dir.is_empty() && Path::new(&dir).is_dir();
        let programmer_ok = !programmer.is_empty() && Path::new(&programmer).is_file();
        if let Some(m) = WORKBENCH_CTX.get() {
            if let Ok(mut c) = m.lock() {
                if dir_ok { c.dir = dir.clone(); }
                if programmer_ok { c.programmer = programmer.clone(); }
            }
        }
        if dir_ok { app.set_dir(dir.into()); }
        if programmer_ok {
            app.global::<BackendBridge>().set_programmer_path(programmer.into());
        }
    }
    let app_weak_for_log = app.as_weak();
    push_log(&app_weak_for_log, &log_store, "Kun Client Beta 1.0.0", 0);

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
        let bridge_run = app.global::<ActionBridge>();
        bridge_run.on_run(move |command, source| {
            let cmd = command.trim().to_string();
            let task_id = TASK_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            // Y700 一键免解 Root：无界面引擎，可能跑几分钟，必须后台执行。
            // 引擎自己不创建窗口；日志/阶段/进度写回工作台操作日志与状态栏。
            if let Some(model) = cmd.strip_prefix("root:y700:") {
                let model = model.trim().to_string();
                let port = ctx().port;
                let w_ui = weak.clone();
                let w_log = weak_log.clone();
                let w_store = store.clone();
                let src = source.to_string();
                push_log(&weak_log, &store, &format!("[{src}] Y700 免解 Root 已启动（机型 {model}）"), 2);
                if let Some(w) = weak.upgrade() {
                    w.global::<ActionBridge>().set_status("Y700 Root 执行中…".into());
                    w.global::<ActionBridge>().set_output("".into());
                    w.global::<ActionBridge>().set_progress(0.0);
                }
                std::thread::spawn(move || {
                    let (success, status, output) = run_y700_root(&model, &port);
                    let level = if success { 1 } else { 3 };
                    if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                        push_log(&w_log, &w_store, &format!("[{src}] Y700 Root：{status}"), level);
                    }
                    let _ = slint::invoke_from_event_loop(move || {
                        if TASK_GEN.load(std::sync::atomic::Ordering::SeqCst) == task_id {
                            if let Some(a) = w_ui.upgrade() {
                                let g = a.global::<ActionBridge>();
                                g.set_status(status.into());
                                g.set_output(output.into());
                                if success { g.set_progress(1.0); }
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
                    w.global::<ActionBridge>().set_status("EDL 执行中…".into());
                    w.global::<ActionBridge>().set_output("".into());
                    w.global::<ActionBridge>().set_progress(0.0);
                }
                std::thread::spawn(move || {
                    let w_progress = w_ui.clone();
                    let result = edl_bridge::run_ui_command_with(&cmd, move |event| {
                        let kind = event.get("type").and_then(|v| v.as_str()).unwrap_or("");
                        let mut msg = None;
                        let mut progress = None;
                        if kind == "progress" {
                            let done = event.get("data").and_then(|d| d.get("done")).and_then(|v| v.as_u64()).unwrap_or(0);
                            let total = event.get("data").and_then(|d| d.get("total")).and_then(|v| v.as_u64()).unwrap_or(0);
                            if total > 0 { progress = Some(done as f32 / total as f32); }
                            msg = Some(format!("EDL 写入进度 {}/{} 字节", done, total));
                        } else if kind == "log" || kind == "plan" {
                            msg = event.get("data").and_then(|d| d.get("message")).and_then(|v| v.as_str()).map(str::to_string);
                        }
                        if let Some(text) = msg {
                            let w = w_progress.clone();
                            let p = progress.unwrap_or(-1.0);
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
                                if result.ok { g.set_progress(1.0); }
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
                    let level = if status.contains("失败") || status.contains("退出码") { 3 } else { 1 };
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
            let level = if status.contains("失败") || is_placeholder { 3 } else { 2 };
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
                "version": "1.0.0-beta",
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

    // 账号页：主动向服务器刷新权益（profile），并同步到工作台读数
    {
        let weak = app.as_weak();
        let store = log_store.clone();
        app.on_refresh_profile(move || {
            let weak_ui = weak.clone();
            let store_ui = store.clone();
            std::thread::spawn(move || {
                // 统一走带 handshake + token 的请求路径，避免签名缺失与 UI 阻塞。
                let (ok, doc) = api_request("GET", "/api/v2/profile", None);
                if !ok {
                    let msg = api_summary(&doc);
                    push_log(&weak_ui, &store_ui, &format!("刷新权益失败：{}", msg), 3);
                    return;
                }
                let d = doc.get("data").unwrap_or(&doc);
                let signature = str_of(d, "signature");
                let username = str_of(d, "username");
                let vip = first_nonempty(str_of(d, "vipLevelLabel"), str_of(d, "vipLevel"));
                let expiry_raw = str_of(d, "vipExpireAt");
                let expiry = if expiry_raw.is_empty() { "从服务器获取".to_string() } else { expiry_raw.chars().take(10).collect() };
                let weak_for_log = weak_ui.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(w) = weak_ui.upgrade() {
                        let g = w.global::<BackendBridge>();
                        if !signature.is_empty() { g.set_signature_text(signature.into()); }
                        if !username.is_empty() { g.set_username_text(username.into()); }
                        let vip_display = if vip.is_empty() { "普通用户".to_string() } else { vip };
                        g.set_vip_text(vip_display.clone().into());
                        g.set_expiry_text(expiry.into());
                        g.set_subscription_text(format!("会员 · {}", vip_display).into());
                    }
                });
                push_log(&weak_for_log, &store_ui, "权益已从服务器刷新", 1);
            });
        });
    }

    // 退出登录：清本地凭据并回到登录窗
    {
        let weak_login = login.as_weak();
        let weak_app = app.as_weak();
        let store = log_store.clone();
        let logout_cred_path = credentials_path.clone();
        let logout_key_path = key_path.clone();
        let logout_token = auth_token.clone();
        app.on_logout(move || {
            clear_remembered_credentials(&logout_cred_path);
            clear_remembered_key(&logout_key_path);
            if let Ok(mut g) = logout_token.lock() { *g = None; }
            AuthSession::new().logout();
            push_log(&weak_app, &store, "账户已退出登录", 2);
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

    // 「选择资料」：对齐 C++ MainWindow::chooseFirmwareDirectory —— 多选 rawprogram*.xml，
    // 解析后按 label 绑到 GPT 行（没读表就直接铺成表），目录取 XML 所在目录。
    {
        let weak = app.as_weak();
        let store = log_store.clone();
        app.on_choose_dir(move || {
            const PS: &str = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.OpenFileDialog; $d.Title='选择刷机 XML（标准 / 非标准可混选）'; $d.Filter='刷机 XML (rawprogram*.xml)|rawprogram*.xml|所有文件 (*.*)|*.*'; $d.Multiselect=$true; if($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK){ $d.FileNames | ForEach-Object { Write-Output $_ } }";
            let Some(picked) = choose_file(PS) else {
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
            const PS: &str = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description='选择刷机包目录（自动发现 rawprogram XML）'; if($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK){ Write-Output $d.SelectedPath }";
            let Some(dir) = choose_file(PS) else {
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
            const PS: &str = "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.OpenFileDialog; $d.Title='选择 Firehose 引导'; $d.Filter='引导程序 (*.elf;*.melf;*.mbn;*.bin)|*.elf;*.melf;*.mbn;*.bin|9008 多镜像引导清单 (qsahara_device_programmer.xml)|qsahara_device_programmer.xml|所有文件 (*.*)|*.*'; if($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK){ Write-Output $d.FileName }";
            let picked = choose_file(PS);
            let Some(path) = picked else {
                push_log(&weak, &store, "选择引导：已取消", 2);
                return;
            };
            push_log(&weak, &store, &format!("已选择引导：{}", path), 1);
            // 9008devprg 这类包选中的是 qsahara_device_programmer.xml（多镜像清单）：
            // 当场解析并核对同级镜像，缺文件在这里就说清楚，别等到设备卡在 Sahara。
            let xml_path = std::path::Path::new(&path);
            if kun_app::sahara_programmer::is_programmer_xml(xml_path) {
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
            // 选择引导后立刻探测一次 OPPO VIP 三件套（与 EDL 页原来的自动发现口径一致）
            if let Some(parent) = std::path::Path::new(&path).parent() {
                if let Some(pkg) = vip_discover::discover(parent, Some(&path), true) {
                    push_log(
                        &weak,
                        &store,
                        &format!("自动发现 OPPO VIP 包：Digest={} Sign={}", pkg.digest, pkg.sign),
                        1,
                    );
                    if let Some(a) = weak.upgrade() {
                        let b = a.global::<BackendBridge>();
                        b.set_vip_digest(pkg.digest.into());
                        b.set_vip_sign(pkg.sign.into());
                        b.set_vip_detected(true);
                    }
                }
            }
        });
    }

    // 工作台参数 → Rust 侧上下文（菜单动作要用）
    {
        let weak = app.as_weak();
        app.on_sync_ctx(move |dir, mode, storage, port, lun, protect, keep_data, auto_reboot| {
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
            let script = format!(
                "[Console]::OutputEncoding=[Text.Encoding]::UTF8; Add-Type -AssemblyName System.Windows.Forms; \
                 $d=New-Object System.Windows.Forms.OpenFileDialog; $d.Title='{title}'; $d.Filter='{filter}'; \
                 if($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK){{ Write-Output $d.FileName }}"
            );
            let Some(path) = choose_file(&script) else {
                push_log(&weak, &store, &format!("MTK {kind}：已取消"), 2);
                return;
            };
            push_log(&weak, &store, &format!("MTK {kind}：{path}"), 1);
            if let Some(a) = weak.upgrade() {
                // 通过 Workbench 的属性写回去（Slint 的 in-out 属性）
                let wb = a.global::<crate::ActionBridge>();
                let _ = wb;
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

                // 登录响应已带签名；再用 token 真实请求 /api/v2/profile 取完整展示信息。
                let mut signature = session.signature().to_string();
                let mut account = session.username().to_string();
                let mut vip = String::new();
                let mut expiry = "从服务器获取".to_string();
                let auth = session.authorization_header();
                if let Ok(mut g) = token_store.lock() { *g = Some(auth.clone()); }
                if let Some(g) = AUTH_TOKEN.get() { if let Ok(mut t) = g.lock() { *t = Some(auth.clone()); } }
                let mut api = transport.0;
                api.set_auth_token(&auth);
                if let Some((s, u, v, e)) = profile_fields(&api.get("/api/v2/profile")) {
                    if !s.is_empty() { signature = s; }
                    if !u.is_empty() { account = u; }
                    vip = v;
                    expiry = e;
                }
                let message = result.message.clone();
                push_log(&wa_log, &store_log, &format!("登录账户: 登录成功（{}）", account), 1);
                push_log(&wa_log, &store_log, "服务器签名与个人资料已获取", 2);
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(a) = wa.upgrade() {
                        let g = a.global::<BackendBridge>();
                        g.set_signature_text(if signature.is_empty() { "（该用户未设置签名）".into() } else { signature.into() });
                        g.set_username_text(account.into());
                        let vip_display = if vip.is_empty() { "普通用户".to_string() } else { vip.clone() };
                        g.set_vip_text(vip_display.clone().into());
                        g.set_expiry_text(expiry.into());
                        g.set_subscription_text(format!("会员 · {}", vip_display).into());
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

    app.global::<BackendBridge>().set_version_text("1.0.0 beta".into());
    app.global::<BackendBridge>().set_username_text("未登录".into());
    app.global::<BackendBridge>().set_vip_text("".into());

    // 开发期布局预览（仅 debug 构建）：`KUN_UI_PREVIEW=1` 直接进工作台，
    // 跳过真实登录，用来核对布局与菜单。**release 构建里整段被编译掉**，
    // 发布版仍然必须先登录。
    #[cfg(debug_assertions)]
    if std::env::var("KUN_UI_PREVIEW").map(|v| v == "1").unwrap_or(false) {
        let b = app.global::<BackendBridge>();
        b.set_username_text("预览用户".into());
        b.set_signature_text("布局预览（未登录，仅 debug 构建）".into());
        b.set_vip_text("预览".into());
        b.set_subscription_text("会员 · 预览".into());
        b.set_expiry_text("2099-12-31".into());
        app.global::<DeviceBridge>().set_ports(ModelRc::new(VecModel::from(
            vec![slint::SharedString::from("COM3"), slint::SharedString::from("COM12")],
        )));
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
        PARTITIONS.set(Mutex::new(Vec::new())).ok();
        SELECTED_XML.set(Mutex::new(Vec::new())).ok();
        let items = vec![
            json!({"name": "boot_a", "firstLba": 1024, "lastLba": 2047, "lun": 0}),
            json!({"name": "persist", "firstLba": 2048, "lastLba": 3071, "lun": 0}),
        ];
        let count = apply_gpt_partitions(0, 4096, &items);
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
