//! EDL 维护动作的工作线程：调 `kunclient-cli edl …`，把 NDJSON 事件实时回传给 UI。
//!
//! 与 [`crate::edl_bridge`] 的分工：
//!   · `edl_bridge` 负责「命令字符串 → CLI 参数」的翻译与一次性的结果汇总；
//!   · 这里负责「在后台线程里跑 + 边跑边把事件写进操作日志 + 把读数回填顶部信息」。
//!
//! 关键约束（都是从真机事故换来的）：
//!   · **串口只能有一个打开者**：同一时刻只允许一个 EDL 任务，
//!     否则第二个会以「拒绝访问」失败，而用户看到的只是「操作失败」。
//!   · **跨次动作要复用同一条 Firehose 会话**：设备一旦引导到 Firehose，
//!     再做一次 Sahara 握手会超时。所以第一次动作引导并缓存端口，
//!     后续动作一律带 `--resume` 直接重发 configure。

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use slint::{ComponentHandle, Weak};

use crate::{edl_bridge, AppWindow, WorkLogLine};

/// 校验过的缓存会话：后续动作带 `--resume` 复用同一台设备的 Firehose。
#[derive(Debug, Clone)]
pub struct EdlSession {
    pub port: String,
    pub programmer: String,
}

/// 运行中的 EDL 任务（同一时刻最多一个）。
pub struct EdlRun {
    handle: Option<std::thread::JoinHandle<()>>,
}

/// 供 UI 扫描线程使用的共享状态。
pub struct EdlState {
    /// 运行中任务的句柄：`None` = 空闲。
    pub running: Mutex<Option<EdlRun>>,
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
}

impl Default for EdlState {
    fn default() -> Self {
        Self {
            running: Mutex::new(None),
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

impl EdlState {
    pub fn is_running(&self) -> bool {
        self.running
            .lock()
            .map(|guard| {
                guard
                    .as_ref()
                    .map(|run| run.handle.as_ref().map(|h| !h.is_finished()).unwrap_or(false))
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }
}

/// 把一行文本写进操作日志（日志面板与顶部信息区共用同一份容器）。
#[derive(Clone)]
pub struct UiSink {
    pub window: Weak<AppWindow>,
    pub lines: Arc<Mutex<Vec<WorkLogLine>>>,
}

impl UiSink {
    pub fn log(&self, text: &str, level: i32) {
        crate::push_log(&self.window, &self.lines, text, level);
    }

    /// 在 UI 线程上更新顶部信息区（设备读数）。
    pub fn set_info(&self, apply: impl FnOnce(&AppWindow) + Send + 'static) {
        let weak = self.window.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(app) = weak.upgrade() {
                apply(&app);
            }
        });
    }

    pub fn set_status(&self, text: &str) {
        let text = text.to_string();
        self.set_info(move |app| app.global::<crate::ActionBridge>().set_status(text.into()));
    }
}

/// 把 CLI 的一条 NDJSON 事件翻译成「日志行 + 可选读数更新」。
///
/// 返回 true 表示事件带错误（调用方据此把兜底状态标成失败）。
pub fn handle_event(sink: &UiSink, event: &Value, device_sink: bool) -> bool {
    let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
    let data = event.get("data").unwrap_or(&Value::Null);
    let message = data.get("message").and_then(Value::as_str).unwrap_or("");
    match kind {
        "log" => {
            if !message.is_empty() {
                sink.log(&format!("  {message}"), 2);
            }
            false
        }
        "progress" => {
            let done = data.get("done").and_then(Value::as_u64).unwrap_or(0);
            let total = data.get("total").and_then(Value::as_u64).unwrap_or(0);
            if total > 0 {
                let ratio = done as f32 / total as f32;
                sink.set_info(move |app| app.global::<crate::ActionBridge>().set_progress(ratio));
            }
            false
        }
        "error" => {
            let text = if message.is_empty() { "未知错误".to_string() } else { message.to_string() };
            sink.log(&format!("  ✗ {text}"), 3);
            true
        }
        "device" if device_sink => {
            let serial = str_field(data, "serial");
            let model = str_field(data, "model");
            let brand = str_field(data, "brand");
            let storage = str_field(data, "storage");
            let msm = str_field(data, "msmId");
            sink.set_info(move |app| {
                let g = app.global::<crate::DeviceBridge>();
                // 字段落点对齐 C++ 信息格：品牌 / 芯片 / 当前模式 / 存储型号
                if !brand.is_empty() || !model.is_empty() {
                    g.set_brand(format!("{brand} {model}").trim().to_string().into());
                }
                if !msm.is_empty() {
                    g.set_chip(msm.into());
                }
                if !serial.is_empty() {
                    // C++ 没有独立「序列号」格，序列号归到「设备名称」下方语义位
                    g.set_product_name(format!("{model} · {serial}").trim().to_string().into());
                }
                if !storage.is_empty() {
                    g.set_storage_model(storage.to_uppercase().into());
                }
                g.set_mode("EDL".into());
                g.set_connected(true);
                g.set_footer_status("●  已连接".into());
                g.set_banner("已连接 EDL · 可以读取分区表或选择资料刷写".into());
            });
            false
        }
        "gpt" => {
            // 读分区表成功 → 立刻把分区铺进左边表格（C++ showPartitions 口径）。
            // 之前只写日志不填表，用户看到「完成」但表格仍是空的。
            let parts = data.get("partitions").and_then(Value::as_array).cloned().unwrap_or_default();
            let lun = data.get("lun").and_then(Value::as_u64).unwrap_or(0) as u32;
            let sector = data.get("sectorSize").and_then(Value::as_u64).unwrap_or(4096);
            let count = crate::apply_gpt_partitions(lun, sector, &parts);
            sink.log(&format!("  已读到 {count} 个分区（LUN {lun}），分区表已更新"), 1);
            false
        }
        "result" if device_sink => {
            let lun0 = data.get("lun0Bytes").and_then(Value::as_u64);
            let vendor = str_field(data, "storageVendor");
            let product = str_field(data, "storageProduct");
            let chip = str_field(data, "chipSerial");
            if lun0.is_some() || !vendor.is_empty() || !chip.is_empty() {
                sink.set_info(move |app| {
                    let g = app.global::<crate::DeviceBridge>();
                    if let Some(bytes) = lun0 {
                        // C++ 这个格子叫「用户区大小」
                        g.set_user_area(human_bytes(bytes).into());
                    }
                    if !vendor.is_empty() || !product.is_empty() {
                        g.set_storage_model(format!("{vendor} {product}").trim().to_string().into());
                    }
                    if !chip.is_empty() {
                        g.set_cpu_id(chip.into());
                    }
                });
            }
            let note = data.get("note").and_then(Value::as_str).unwrap_or("");
            if !note.is_empty() {
                sink.log(&format!("  {note}"), 1);
            } else {
                sink.log("  ✓ 完成", 1);
            }
            false
        }
        _ => false,
    }
}

/// CLI 的 Sahara 握手失败事件：设备仍停在上一次会话的 Firehose 模式，
/// 需要用 `--resume` 跳过 Sahara 直接发 Firehose 命令。
fn is_sahara_error(event: &Value) -> bool {
    if event.get("type").and_then(Value::as_str) != Some("error") {
        return false;
    }
    let data = event.get("data").unwrap_or(&Value::Null);
    if data.get("kind").and_then(Value::as_str) == Some("sahara") {
        return true;
    }
    data.get("message")
        .and_then(Value::as_str)
        .map(|m| m.contains("Sahara"))
        .unwrap_or(false)
}

fn str_field(data: &Value, key: &str) -> String {
    data.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// 缓存会话是否还能用：串口仍在列表里、引导文件还在。
pub fn session_usable(session: &EdlSession) -> bool {
    if session.port.is_empty() || session.programmer.is_empty() {
        return false;
    }
    if !std::path::Path::new(&session.programmer).is_file() {
        return false;
    }
    match edl_bridge::available_ports() {
        Ok(ports) => ports.iter().any(|p| p == &session.port),
        // 枚举失败时不阻断：交给 CLI 用真实错误去说明问题。
        Err(_) => true,
    }
}

/// 从资料目录里找引导：优先多镜像清单 qsahara_device_programmer.xml，
/// 其次 Firehose 单文件（.elf / .melf / .mbn），找不到返回 None。
pub fn find_programmer(dir: &str) -> Option<String> {
    edl_bridge::find_programmer_in(dir).map(|p| p.to_string_lossy().into_owned())
}

/// 组装 CLI 最终参数（纯函数，便于单测钉住「别再吃掉 --package」「别乱加 --resume」）。
///
/// 输入是 UI 给的原始参数；输出是 `edl` 之后的部分。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledArgs {
    pub args: Vec<String>,
    /// 实际用到的引导文件（用于成功后缓存会话）。
    pub programmer: String,
    /// 实际用到的端口。
    pub port: String,
}

/// 需要引导文件的子命令（ping / ports / reset 只碰串口本身）。
fn needs_programmer(sub: &str) -> bool {
    !matches!(sub, "ping" | "ports" | "reset")
}

/// 组装最终 CLI 参数。
///
/// 规则（每条都对应一个真实踩坑）：
///   · 调用方给的 `--port` / `--programmer` 优先，且**只保留一份**；
///   · `--package` 原样保留 —— flash 子命令自己要用它（早期版本吃掉它导致
///     「选了包却提示没选包」）；
///   · `--resume` 只在「这条会话确实已建立过」时加 —— 否则 CLI 会跳过 Sahara
///     直接重发 configure，然后超时。
pub fn assemble_args(
    sub: &str,
    port: &str,
    programmer: &str,
    resume: bool,
    mut args: Vec<String>,
) -> AssembledArgs {
    let explicit_port = take_flag(&mut args, "--port").filter(|p| !p.is_empty());
    let explicit_programmer = take_flag(&mut args, "--programmer").filter(|p| !p.is_empty());

    let port_used = explicit_port.unwrap_or_else(|| port.to_string());
    let programmer_used = explicit_programmer.unwrap_or_else(|| programmer.to_string());

    let mut out = vec![sub.to_string(), "--port".into(), port_used.clone()];
    if needs_programmer(sub) && !programmer_used.is_empty() {
        out.push("--programmer".into());
        out.push(programmer_used.clone());
        if resume {
            out.push("--resume".into());
        }
    }
    out.extend(args);

    AssembledArgs { args: out, programmer: programmer_used, port: port_used }
}

/// 执行一个已翻译好的 EDL 子命令（`args` 是 CLI 的 `edl <sub> …` 之后的部分）。
///
/// 返回 (是否成功, 状态文本)。整段执行期间每行日志都实时进操作日志。
pub fn run_edl_args(
    sink: &UiSink,
    label: &str,
    sub: &str,
    args: Vec<String>,
    cancel: &std::sync::atomic::AtomicBool,
) -> (bool, String) {
    let cached = cached_session();

    // 1) 端口：显式指定 → 缓存会话 → 现场探测。
    let port = if let Some(explicit) = peek_flag(&args, "--port").filter(|p| p != "串口") {
        explicit
    } else if let Some(session) = cached.as_ref() {
        session.port.clone()
    } else {
        match edl_bridge::first_port() {
            Ok(port) => port,
            Err(e) => {
                sink.log(&format!("{label}：{e}"), 3);
                return (false, e);
            }
        }
    };

    // 2) 引导：显式 → 会话缓存 → 资料目录里找。
    let mut programmer = peek_flag(&args, "--programmer")
        .or_else(|| cached.as_ref().map(|s| s.programmer.clone()))
        .unwrap_or_default();
    if needs_programmer(sub) && programmer.is_empty() {
        if let Some(dir) = peek_flag(&args, "--package") {
            programmer = find_programmer(&dir).unwrap_or_default();
            if programmer.is_empty() {
                let msg = format!("在 {dir} 里没找到引导（qsahara_device_programmer.xml / firehose .elf / .melf / .mbn）");
                sink.log(&format!("{label}：{msg}"), 3);
                return (false, msg);
            }
            sink.log(&format!("  从资料目录自动发现引导：{programmer}"), 2);
        }
    }
    if needs_programmer(sub) && programmer.is_empty() {
        let msg = "未找到 firehose 引导文件：请先在左侧「资料目录」选一个含引导的固件目录".to_string();
        sink.log(&format!("{label}：{msg}"), 3);
        return (false, msg);
    }

    // `--resume` 只在「这条 Firehose 会话确实已经建立过」时才加。
    let resume = cached.is_some();
    let raw_args = args.clone();
    let assembled = assemble_args(sub, &port, &programmer, resume, args);
    let full = assembled.args;

    sink.set_status(&format!("{label}：执行中…"));
    let mut failed = false;
    let mut sahara_failed = false;
    let mut attempt = |cli_args: &[String], failed: &mut bool, sahara_failed: &mut bool| {
        *failed = false;
        *sahara_failed = false;
        edl_bridge::spawn_cli_events(cli_args, cancel, |event| {
            if is_sahara_error(event) {
                *sahara_failed = true;
            }
            if handle_event(sink, event, true) {
                *failed = true;
            }
        })
    };
    let mut outcome = attempt(&full, &mut failed, &mut sahara_failed);

    // App 重启后进程内会话缓存是空的，但设备可能还停在上次会话的 Firehose 里：
    // 这时 Sahara 握手必然失败（CLI 的报错会提示改用 --resume）。用户点「连接并读分区」
    // 只是想读表，不该被这个状态卡住 —— 自动按提示重试一次。
    if !resume && matches!(&outcome, Ok(false)) && sahara_failed {
        sink.log(&format!("{label}：设备仍在 Firehose，自动改用 --resume 重试"), 2);
        let retry = assemble_args(sub, &port, &programmer, true, raw_args);
        outcome = attempt(&retry.args, &mut failed, &mut sahara_failed);
    }

    match outcome {
        Ok(ok) => {
            if ok && !failed {
                if !assembled.programmer.is_empty() {
                    remember_session(&assembled.port, &assembled.programmer);
                }
                sink.set_status(&format!("{label}：完成"));
                (true, format!("{label}：完成"))
            } else {
                forget_session();
                let status = format!("{label}：失败");
                sink.set_status(&status);
                (false, status)
            }
        }
        Err(e) => {
            if e.contains("已取消") {
                sink.log(&format!("{label}：已取消"), 2);
            } else {
                sink.log(&format!("{label}：{e}"), 3);
            }
            forget_session();
            sink.set_status(&format!("{label}：{e}"));
            (false, e)
        }
    }
}

fn take_flag(args: &mut Vec<String>, flag: &str) -> Option<String> {
    if let Some(index) = args.iter().position(|a| a == flag) {
        let value = args.get(index + 1).cloned();
        args.drain(index..(index + 2).min(args.len()));
        value
    } else {
        None
    }
}

/// 只读一个 flag 的值，不从参数里删掉（`--package` 要被 flash 子命令本身用到）。
fn peek_flag(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|index| args.get(index + 1))
        .filter(|v| !v.is_empty())
        .cloned()
}

/// 当前进程内缓存的会话（UI 进程生命周期内有效）。
pub static CACHED: Mutex<Option<EdlSession>> = Mutex::new(None);

pub fn cached_session() -> Option<EdlSession> {
    CACHED
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
        .filter(|session| session_usable(session))
}

pub fn remember_session(port: &str, programmer: &str) {
    if let Ok(mut guard) = CACHED.lock() {
        *guard = Some(EdlSession {
            port: port.to_string(),
            programmer: programmer.to_string(),
        });
    }
}

pub fn forget_session() {
    if let Ok(mut guard) = CACHED.lock() {
        *guard = None;
    }
}

/// 在后台线程里跑一个 EDL 动作（同一时刻只允许一个）。
///
/// `show_progress` 为 true 时把顶部进度条从 0 拉到 1；结束后写收尾日志。
pub fn spawn(
    state: &EdlState,
    sink: UiSink,
    label: &str,
    sub: &str,
    args: Vec<String>,
) -> Result<(), String> {
    if state.is_running() {
        return Err("已有 EDL 任务在跑（串口同一时刻只能有一个使用者），请等它结束".to_string());
    }
    let cancel = state.cancel.clone();
    cancel.store(false, Ordering::SeqCst);
    let cancel_thread = cancel.clone();

    let sink_thread = sink.clone();
    let label = label.to_string();
    let sub = sub.to_string();
    sink.log(&format!("[{label}] 开始 · {}{}", sub, if args.is_empty() { String::new() } else { format!(" {}", args.join(" ")) }), 2);
    sink.set_info(|app| {
        let bridge = app.global::<crate::ActionBridge>();
        bridge.set_progress(0.0);
        bridge.set_cancelable(true);
    });

    let handle = std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let (ok, status) = run_edl_args(&sink_thread, &label, &sub, args, &cancel_thread);
        let elapsed = started.elapsed();
        let level = if ok { 1 } else { 3 };
        sink_thread.log(&format!("[{label}] {status}（{:.1}s）", elapsed.as_secs_f32()), level);
        sink_thread.set_info(move |app| {
            let bridge = app.global::<crate::ActionBridge>();
            bridge.set_cancelable(false);
            if ok {
                bridge.set_progress(1.0);
            }
        });
    });

    if let Ok(mut guard) = state.running.lock() {
        // 先把上一个已结束的句柄回收，避免句柄无限堆积。
        if let Some(previous) = guard.take() {
            if let Some(handle) = previous.handle {
                if handle.is_finished() {
                    let _ = handle.join();
                }
            }
        }
        *guard = Some(EdlRun { handle: Some(handle) });
    }
    Ok(())
}

/// 取消当前 EDL 任务：置位标志后，读输出那一侧会 taskkill 掉 CLI 子进程。
pub fn request_cancel(state: &EdlState, sink: &UiSink) -> bool {
    if !state.is_running() {
        return false;
    }
    state.cancel.store(true, Ordering::SeqCst);
    sink.log("已请求停止：正在终止 EDL 进程（设备可能停在半写状态，请确认后再继续）", 2);
    true
}

pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_flag_is_preserved_for_flash() {
        // 回归：早期版本把 --package 取走了，导致 flash 收到「缺少 --package」。
        let assembled = assemble_args(
            "flash",
            "COM3",
            "prog_firehose.elf",
            false,
            vec!["--package".into(), "G:\\rom".into(), "--yes".into()],
        );
        assert!(assembled.args.iter().any(|a| a == "--package"));
        assert!(assembled.args.iter().any(|a| a == "G:\\rom"));
        assert!(assembled.args.iter().any(|a| a == "--yes"));
        assert_eq!(assembled.args[0], "flash");
    }

    #[test]
    fn resume_only_when_session_established() {
        let first = assemble_args("read-gpt", "COM3", "prog.elf", false, vec![]);
        assert!(!first.args.iter().any(|a| a == "--resume"), "首轮不能带 --resume");

        let again = assemble_args("read-gpt", "COM3", "prog.elf", true, vec![]);
        assert!(again.args.iter().any(|a| a == "--resume"), "会话已建立后才带 --resume");
    }

    #[test]
    fn sahara_handshake_error_is_detected() {
        // 设备停在上次会话的 Firehose 时，CLI 报的是 Sahara 握手错误；
        // 只有这种错误才值得自动加 --resume 重试。
        let sahara = serde_json::json!({
            "type": "error",
            "data": { "kind": "sahara", "message": "Sahara 状态机唤醒后仍未收到 Hello" }
        });
        assert!(is_sahara_error(&sahara));

        let message_only = serde_json::json!({
            "type": "error",
            "data": { "message": "Sahara 握手失败" }
        });
        assert!(is_sahara_error(&message_only));

        let io = serde_json::json!({
            "type": "error",
            "data": { "kind": "io", "message": "写盘失败" }
        });
        assert!(!is_sahara_error(&io));

        let log = serde_json::json!({
            "type": "log",
            "data": { "message": "Sahara 握手失败" }
        });
        assert!(!is_sahara_error(&log));
    }

    #[test]
    fn port_and_programmer_are_not_duplicated() {
        let assembled = assemble_args(
            "read-gpt",
            "COM3",
            "prog.elf",
            false,
            vec!["--port".into(), "COM7".into(), "--programmer".into(), "x.elf".into()],
        );
        let ports = assembled.args.iter().filter(|a| *a == "--port").count();
        let programmers = assembled.args.iter().filter(|a| *a == "--programmer").count();
        assert_eq!(ports, 1, "只应有一份 --port");
        assert_eq!(programmers, 1, "只应有一份 --programmer");
        // 显式端口优先
        let index = assembled.args.iter().position(|a| a == "--port").unwrap();
        assert_eq!(assembled.args[index + 1], "COM7");
        assert_eq!(assembled.port, "COM7");
    }

    #[test]
    fn ping_does_not_need_programmer() {
        assert!(!needs_programmer("ping"));
        assert!(!needs_programmer("ports"));
        assert!(!needs_programmer("reset"));
        assert!(needs_programmer("read-gpt"));
        assert!(needs_programmer("flash"));
        assert!(needs_programmer("storage-info"));

        let assembled = assemble_args("ping", "COM3", "", false, vec![]);
        assert!(!assembled.args.iter().any(|a| a == "--programmer"));
    }

    #[test]
    fn dangerous_subcommands_keep_their_yes_flag() {
        let assembled = assemble_args("erase-lun", "COM3", "prog.elf", false, vec!["--yes".into()]);
        assert!(assembled.args.iter().any(|a| a == "--yes"));
    }

    #[test]
    fn peek_does_not_consume_and_take_does() {
        let args = vec!["--package".to_string(), "dir".to_string()];
        assert_eq!(peek_flag(&args, "--package"), Some("dir".to_string()));
        assert_eq!(args.len(), 2, "peek 不能改参数");

        let mut args2 = args.clone();
        assert_eq!(take_flag(&mut args2, "--package"), Some("dir".to_string()));
        assert!(args2.is_empty(), "take 要摘掉");
    }

    #[test]
    fn human_bytes_is_readable() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(4096), "4.00 KB");
        assert_eq!(human_bytes(1024 * 1024), "1.00 MB");
    }
}
