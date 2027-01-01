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

use crate::{edl_bridge, AppWindow, LogStore};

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
    pub(crate) lines: LogStore,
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
            // 协议层原始输出：先过噪声，再翻成人话（术语表见 crate::plain_text）。
            if !message.is_empty() && !is_noisy_cli_log(message) {
                sink.log(&crate::plain_text::humanize(message), 0);
            }
            false
        }
        "progress" => {
            let done = data.get("done").and_then(Value::as_u64).unwrap_or(0);
            let total = data.get("total").and_then(Value::as_u64).unwrap_or(0);
            let label = data.get("label").and_then(Value::as_str).unwrap_or("").to_string();
            if total > 0 {
                let ratio = (done as f32 / total as f32).clamp(0.0, 1.0);
                let pct = (ratio * 100.0).round() as i32;
                let text = if label.is_empty() {
                    format!("{pct}%")
                } else {
                    format!("{label} {pct}%")
                };
                sink.set_info(move |app| {
                    let g = app.global::<crate::ActionBridge>();
                    g.set_progress(ratio);
                    g.set_progress_text(text.into());
                });
                // 行内进度：MTK 刷写时把百分比写到「刷写中」的那一行（按整数百分比节流）
                crate::partition_status::on_progress(sink, pct);
            }
            false
        }
        // MTK 刷写：行级状态（分区表「状态」列 + 自动滚动到正在刷写的那一行）。
        // 事件：{"type":"mtkRowStatus","data":{"row":0,"name":"boot_a","status":"running"}}
        // 状态推进：等待中(开始前铺) → 刷写中(旋转弧+百分比) → 完成(✓) / 失败(✗)
        "mtkRowStatus" => {
            let name = str_field(data, "name");
            let state = match data.get("status").and_then(Value::as_str).unwrap_or("") {
                "running" => crate::partition_status::RUNNING,
                "ok" => crate::partition_status::OK,
                "fail" => crate::partition_status::FAIL,
                _ => crate::partition_status::NONE,
            };
            if !name.is_empty() && state != crate::partition_status::NONE {
                sink.set_info(move |app| {
                    crate::partition_status::apply_state(app, &name, state);
                });
            }
            false
        }
        // 总任务进度（大进度条）：done 个分区完成 + 当前分区 fraction
        "totalProgress" => {
            let done = data.get("done").and_then(Value::as_u64).unwrap_or(0);
            let total = data.get("total").and_then(Value::as_u64).unwrap_or(0);
            let fraction = data.get("fraction").and_then(Value::as_f64).unwrap_or(0.0).clamp(0.0, 1.0);
            let label = data.get("label").and_then(Value::as_str).unwrap_or("").to_string();
            if total > 0 {
                let ratio = ((done as f64 + fraction) / total as f64).clamp(0.0, 1.0) as f32;
                let text = if done >= total {
                    format!("完成 · {total} 个分区")
                } else if !label.is_empty() && fraction > 0.0 {
                    format!("{done} / {total} 分区 · 正在 {label}")
                } else if !label.is_empty() {
                    format!("{done} / {total} 分区 · 准备 {label}")
                } else {
                    format!("{done} / {total} 分区")
                };
                // 进入新分区（fraction=0）时小进度条归零，避免还停在上一个分区的 100%
                let reset_small = fraction <= 0.0 && !label.is_empty();
                let small_text = format!("{label} 0%");
                sink.set_info(move |app| {
                    let g = app.global::<crate::ActionBridge>();
                    g.set_total_progress(ratio);
                    g.set_total_progress_text(text.into());
                    if reset_small {
                        g.set_progress(0.0);
                        g.set_progress_text(small_text.into());
                    }
                });
            }
            false
        }
        "error" => {
            let text = if message.is_empty() { "未知错误".to_string() } else { message.to_string() };
            // 错误同样走术语翻译 + 原因归纳：用户最需要看懂的就是「为什么失败」。
            // 底层会给出「打开 COM1 失败：参数错误。」这种带串口名的原文，
            // 归纳后变成「串口打不开，请换一个端口或检查驱动」这类可操作的提示。
            let reason = crate::plain_text::failure_reason(&text);
            sink.log(&format!("  ✗ {reason}"), 3);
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
            let count = crate::apply_gpt_partitions(lun, sector, &parts, Some(&sink.window));
            // 🔴 逐 LUN 不再各写一行：CLI 读完所有 LUN 后会给一句汇总
            //    「分区 LUN0-6：共 70 个分区」/「分区无数据」。这里再报一遍
            //    会让日志出现 7+1 行重复，用户反而看不清到底读到了什么。
            //    只在**一个分区都没读到**时留一句提示，其余交给汇总行。
            if count == 0 {
                sink.log(&format!("分区 LUN{lun}：无数据"), 2);
            }
            false
        }
        "result" if device_sink => {
            let (lun0, storage_model, chip) = result_device_readings(data);
            if lun0.is_some() || !storage_model.is_empty() || !chip.is_empty() {
                sink.set_info(move |app| {
                    let g = app.global::<crate::DeviceBridge>();
                    if let Some(bytes) = lun0 {
                        // C++ 这个格子叫「用户区大小」
                        g.set_user_area(human_bytes(bytes).into());
                    }
                    if !storage_model.is_empty() {
                        g.set_storage_model(storage_model.into());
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

/// 从 `result` 事件里提取设备读数，返回 `(lun0 字节数, 存储型号显示串, 芯片序列号)`。
///
/// 同时兼容两种字段命名：
/// - `storage-info`：`storageVendor` / `storageProduct`（存储型号 = 厂商 + 型号）；
/// - `chip-info`（字库牌子）：`vendor` / `product` / `brandTitle`（型号列优先显示
///   MiUfsProbe 同口径的「字库牌子」标题，如「三星 Samsung」）。
fn result_device_readings(data: &Value) -> (Option<u64>, String, String) {
    let lun0 = data.get("lun0Bytes").and_then(Value::as_u64);
    let storage_vendor = str_field(data, "storageVendor");
    let vendor = if storage_vendor.is_empty() { str_field(data, "vendor") } else { storage_vendor };
    let storage_product = str_field(data, "storageProduct");
    let product = if storage_product.is_empty() { str_field(data, "product") } else { storage_product };
    let brand_title = str_field(data, "brandTitle");
    let model = if !brand_title.is_empty() {
        brand_title
    } else {
        format!("{vendor} {product}").trim().to_string()
    };
    let chip = str_field(data, "chipSerial");
    (lun0, model, chip)
}

/// CLI 里纯协议噪声（握手/配置细节），写进日志只会把关键结果淹掉。
///
/// 判据尽量「按内容」而不是「按精确字符串」：协议层的措辞会随固件版本漂移，
/// 写死原文的过滤很快就会失效，噪声重新涌回日志（2026-12 用户反馈「日志太乱」）。
fn is_noisy_cli_log(msg: &str) -> bool {
    let m = msg.trim_start().to_ascii_lowercase();
    if m.is_empty() {
        return true;
    }
    // ① Firehose 的 INFO / NAK 流水账：真正的结果会以「已读/已写/失败」形式另行上报。
    if m.starts_with("firehose: info:")
        || m.starts_with("firehose: warn: nak")
        || m.starts_with("firehose: debug:")
    {
        return true;
    }
    // ② 协商细节：payload / 支持的函数列表 / ZLP 之类，用户不关心。
    if m.contains("supported functions")
        || m.contains("maxpayloadsize")
        || m.contains("zlpaware")
        || m.contains("sector size:")
        || m.contains("raw sector")
    {
        return true;
    }
    // ③ Sahara 握手与唤醒的逐步过程（最终成败会另行上报）。
    if m.starts_with("sahara 唤醒")
        || m.contains("等待 sahara hello")
        || m.contains("skipping 0 leading bytes")
        || m.contains("hello 重同步")
        || m.contains("发送 hello response")
        || m.contains("进入命令模式读取设备信息")
    {
        return true;
    }
    // ④ 串口重试流水账：失败会以「打开 COMx 失败」终态上报一次；
    //    中间那几行「第 n/m 次…ms 后重试」纯属噪声。
    if m.contains("次）") && m.contains("后重试") {
        return true;
    }
    // ⑤ 每次 EDL 动作都会打印的固定脚手架。
    if m.starts_with("开始执行（后台线程）")
        || m.starts_with("等待 firehose 就绪")
        || m.contains("打开端口 com")
    {
        return true;
    }
    false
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
    if needs_programmer(sub) {
        if !programmer_used.is_empty() {
            out.push("--programmer".into());
            out.push(programmer_used.clone());
        }
        // --resume 不依赖 programmer：设备已在 Firehose 时，CLI 可以不带引导直接接管。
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
    //    找不到也继续：设备可能已被其他工具引导到 Firehose，CLI 会先探测并直接接管。
    let mut programmer = peek_flag(&args, "--programmer")
        .or_else(|| cached.as_ref().map(|s| s.programmer.clone()))
        .unwrap_or_default();
    if needs_programmer(sub) && programmer.is_empty() {
        if let Some(dir) = peek_flag(&args, "--package") {
            programmer = find_programmer(&dir).unwrap_or_default();
            if programmer.is_empty() {
                sink.log(
                    &format!("{label}：{dir} 里没找到引导，先检测设备是否已在 Firehose"),
                    2,
                );
            } else {
                sink.log(&format!("  从资料目录自动发现引导：{programmer}"), 2);
            }
        }
    }
    if needs_programmer(sub) && programmer.is_empty() {
        sink.log(
            &format!("{label}：未指定引导，先检测设备是否已在 Firehose（Sahara 模式下会提示选择引导）"),
            2,
        );
    }

    // `--resume` 只在「这条 Firehose 会话确实已经建立过」时才加。
    let resume = cached.is_some();
    let raw_args = args.clone();
    let assembled = assemble_args(sub, &port, &programmer, resume, args);
    let full = assembled.args;

    sink.set_status(&format!("{label}：执行中…"));
    let mut failed = false;
    let mut sahara_failed = false;
    let attempt = |cli_args: &[String], failed: &mut bool, sahara_failed: &mut bool| {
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
    // 只说「正在做什么」，不把 `read-gpt --all-luns --lun 0` 这种命令行抖给用户：
    // 参数（--all-luns / --lun）对他没有意义，只会让日志更像给开发看的。
    // 完整命令行仍在「导出日志 → 诊断包」里可查。
    sink.log(&format!("正在{label}"), 0);
    sink.set_info(|app| {
        let bridge = app.global::<crate::ActionBridge>();
        bridge.set_progress(0.0);
        bridge.set_progress_text("".into());
        // 新任务开始：大进度条归零（上一个任务的「N / N 分区」不能残留）。
        bridge.set_total_progress(0.0);
        bridge.set_total_progress_text("".into());
        bridge.set_cancelable(true);
    });

    let handle = std::thread::spawn(move || {
        let started = std::time::Instant::now();
        let (ok, status) = run_edl_args(&sink_thread, &label, &sub, args, &cancel_thread);
        let elapsed = started.elapsed();
        let level = if ok { 1 } else { 3 };
        // 成功：只写动作名（OKAY 标记已说明结果），不再附带「（12.3s）」——
        //       耗时是给开发看的，用户只关心成没成。
        // 失败：写动作名 + 一句原因，不把带内部标签的整串 status 抖出去。
        let text = if ok {
            label.clone()
        } else {
            // 去掉与行首动作名重复的部分：status 常常自带「读取分区表：失败」，
            // 拼上 label 就变成「读取分区表：读取分区表：失败」。
            let reason = crate::plain_text::failure_reason(&status);
            let extra = crate::plain_text::dedupe_label(&label, &reason);
            if extra.is_empty() { label.clone() } else { format!("{label}：{extra}") }
        };
        sink_thread.log(&text, level);
        sink_thread.set_info(move |app| {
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
                bridge.set_progress_text(if prev.is_empty() { "已中止".to_string() } else { format!("已中止 · {prev}") }.into());
                if had_total {
                    let prev_total = bridge.get_total_progress_text().to_string();
                    bridge.set_total_progress_text(format!("已中止 · {prev_total}").into());
                }
            }
        });
        // 刷机历史落盘（`diag::FlashHistory`，JSONL，最新在前，上限 500 条）。
        // 只记真正动设备的动作；只读/查询类不污染历史。
        record_history(&label, &sub, ok, &status, elapsed);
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

/// 哪些 EDL 子命令要记进刷机历史（真正动设备的动作）。
fn records_history(sub: &str) -> bool {
    matches!(
        sub,
        "flash"
            | "erase-part"
            | "format-disk"
            | "erase-lun"
            | "write-gpt"
            | "clear-bcb"
            | "factory-reset"
            | "oem-unlock"
            | "reboot-to"
            | "baseband-backup"
            | "sens-write"
            | "wo"
            | "e"
    )
}

/// 把一次 EDL 动作写进 `flash-history.jsonl`（失败也不影响主流程）。
fn record_history(label: &str, sub: &str, ok: bool, status: &str, elapsed: std::time::Duration) {
    if !records_history(sub) {
        return;
    }
    let ctx = crate::ctx();
    let device = if ctx.port.is_empty() || ctx.port == "串口" {
        String::new()
    } else {
        ctx.port.clone()
    };
    let record = kun_app::diag::FlashRecord {
        time_ms: kun_app::billing_service::unix_now_ms(),
        operation: label.to_string(),
        device: device.clone(),
        package: ctx.dir.clone(),
        partitions: ctx.lun.to_string(),
        success: ok,
        message: status.to_string(),
        duration_ms: elapsed.as_millis() as i64,
    };
    let _ = kun_app::diag::FlashHistory::new().append(record.clone());
    // 同步上报服务器，供用户自己在后台回溯「这台机器什么时候刷过什么」。
    // 放在后台线程里发，不阻塞刷机流程；失败也不提示（网络问题不该打断用户）。
    report_flash_record(record);
}

/// 把一条非 EDL 操作的上报入口暴露给 main.rs（Fastboot / MTK 用）。
pub(crate) fn report_flash_record_public(record: kun_app::diag::FlashRecord) {
    report_flash_record(record);
}

/// 把一条刷机记录上报到服务器（后台线程，静默失败）。
///
/// 设计取舍：
///   · **不弹任何错误**：上报失败不影响用户刷机，只在日志里留一行debug；
///   · 未登录时也发（匿名记录，服务器记 IP），这样「没登录就刷了」也能回溯；
///   · 用 `spawn` 异步，因为上报要发 HTTP，不能卡住 UI。
fn report_flash_record(record: kun_app::diag::FlashRecord) {
    std::thread::spawn(move || {
        let base = kun_app::config::client_config::server_url();
        let body = serde_json::json!({
            "operation": record.operation,
            "device": record.device,
            "package": record.package,
            "partitions": record.partitions,
            "success": record.success,
            "message": record.message,
            "durationMs": record.duration_ms,
            "timeMs": record.time_ms,
            "appVersion": env!("CARGO_PKG_VERSION"),
            // 2026-12-16 用户要求「刷机记录要上传整个日志」：
            // 带上当前会话的整份操作日志，管理员在刷机记录里能直接回溯每一步。
            "log": crate::session_log_text(),
            // 🔴 刷机记录只支持 Rust 客户端上报（服务端是硬闸门，缺这个字段会 400 拒收）。
            //    写死在这里而不是用编译期 cfg：服务端只认这一个字符串，
            //    客户端改错了会被服务端拒掉，而不是静默混进 Rust 的记录里。
            "clientKind": "rust",
        });
        let mut client = kun_app::net::ApiClient::new(&base);
        // 有 token 就带上，服务器据此把记录归到这个账号名下。
        // 未登录时也发（匿名记录），这样「没登录就刷了」同样可回溯。
        let session = kun_app::auth::AuthSession::new();
        if session.is_logged_in() {
            client.set_auth_token(session.current_token());
        }
        // 失败静默：刷机记录上报不该成为用户的负担。
        let _ = client.post_json("/api/v2/client/flash-records", body.to_string().as_bytes());
    });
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
    fn firehose_reuse_does_not_require_programmer() {
        // 设备已被其他工具引导到 Firehose：没有引导文件也应能直接读分区表。
        let first = assemble_args("read-gpt", "COM3", "", false, vec![]);
        assert!(!first.args.iter().any(|a| a == "--programmer"));
        assert!(!first.args.iter().any(|a| a == "--resume"));

        // 进程内会话已建立但引导路径为空时，--resume 仍必须保留。
        let resumed = assemble_args("read-gpt", "COM3", "", true, vec![]);
        assert!(resumed.args.iter().any(|a| a == "--resume"));
        assert!(!resumed.args.iter().any(|a| a == "--programmer"));
    }

    #[test]
    fn noisy_cli_logs_are_filtered() {
        assert!(is_noisy_cli_log("Firehose: INFO: erase"));
        assert!(is_noisy_cli_log("Firehose: WARN: NAK: 0x1"));
        assert!(is_noisy_cli_log("supported functions: 15"));
        assert!(is_noisy_cli_log("MaxPayloadSizeToTargetInBytes sent by host 8388608"));
        assert!(!is_noisy_cli_log("LUN0 容量 123371257856 字节"));
        assert!(!is_noisy_cli_log("RAW 读取完: 139264 字节, 10.2 MiB/s"));
    }

    #[test]
    fn result_readings_accept_storage_info_and_chip_info_shapes() {
        // storage-info 的字段命名
        let storage = serde_json::json!({
            "storageType": "ufs",
            "storageVendor": "MICRON",
            "storageProduct": "MT256AV",
            "chipSerial": "1234",
            "lun0Bytes": 274877906944u64,
        });
        let (lun0, model, chip) = result_device_readings(&storage);
        assert_eq!(lun0, Some(274877906944));
        assert_eq!(model, "MICRON MT256AV");
        assert_eq!(chip, "1234");

        // chip-info（字库牌子）的字段命名：型号列显示 brandTitle
        let chip_info = serde_json::json!({
            "vendor": "SAMSUNG",
            "type": "ufs",
            "product": "KLUDG4UHDB-B2D1",
            "chipSerial": "5678",
            "rawLine": "Firehose: INFO: ufs: SAMSUNG ...",
            "brandTitle": "三星 Samsung",
            "lun0Bytes": 137438953472u64,
            "note": "",
        });
        let (lun0, model, chip) = result_device_readings(&chip_info);
        assert_eq!(lun0, Some(137438953472));
        assert_eq!(model, "三星 Samsung");
        assert_eq!(chip, "5678");

        // 两套字段都没有时不应编造型号
        let empty = serde_json::json!({ "note": "无" });
        let (lun0, model, chip) = result_device_readings(&empty);
        assert_eq!(lun0, None);
        assert!(model.is_empty());
        assert!(chip.is_empty());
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
