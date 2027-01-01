//! EDL UI→CLI 桥接：调用同目录的 `kunclient-cli.exe`（真实 Sahara/Firehose 协议栈），
//! 解析 NDJSON 输出并把结果转成工作台可读的状态/文本。UI 不直接依赖串口库。

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
// 🔴 `global()` 是 `slint::api::Component` trait 的方法，必须显式导入；
//    kun-ui 的 slint 依赖是 default-features=false，trait 不在顶层重导出。
use slint::ComponentHandle;

#[derive(Debug)]
pub struct EdlResult {
    pub ok: bool,
    pub status: String,
    pub output: String,
}

impl EdlResult {
    fn fail(status: impl Into<String>) -> Self {
        Self { ok: false, status: status.into(), output: String::new() }
    }
}

/// 支持双引号的极简分词器（资料目录含空格时不会被拆断）。
pub fn tokenize(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quote = false;
    let mut has_token = false;
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        // 引号内 \" 表示字面引号；其它反斜杠（Windows 路径）原样保留。
        if in_quote && ch == '\\' && i + 1 < chars.len() && chars[i + 1] == '"' {
            current.push('"');
            has_token = true;
            i += 2;
            continue;
        }
        match ch {
            '"' => { in_quote = !in_quote; has_token = true; i += 1; }
            c if c.is_whitespace() && !in_quote => {
                if has_token { out.push(std::mem::take(&mut current)); has_token = false; }
                i += 1;
            }
            c => { current.push(c); has_token = true; i += 1; }
        }
    }
    if has_token { out.push(current); }
    out
}

/// 只在引号外识别 `&&` 作为命令分隔符；单个 `&` 保留（URL 查询串 / JSON 值会用到）。
pub fn split_chain(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quote = false;
    let mut escaped = false;
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if escaped {
            current.push(ch);
            escaped = false;
            i += 1;
            continue;
        }
        match ch {
            '\\' if in_quote => { escaped = true; current.push(ch); i += 1; }
            '"' => { in_quote = !in_quote; current.push(ch); i += 1; }
            '&' if !in_quote && i + 1 < chars.len() && chars[i + 1] == '&' => {
                if !current.trim().is_empty() { out.push(current.trim().to_string()); }
                current.clear();
                i += 2;
            }
            c => { current.push(c); i += 1; }
        }
    }
    if !current.trim().is_empty() { out.push(current.trim().to_string()); }
    out
}

/// 找到「能跑 CLI 的那个可执行文件」。
///
/// **优先用当前进程自己**：发布版是单文件 busybox —— 同一个 exe 带参数启动
/// 就是 CLI（见 `main` 里的 busybox 分支）。这样用户不必保持两个文件同目录，
/// 拷贝单个 exe 就能用全部 EDL 功能。
///
/// 回退：同目录 `kunclient-cli.exe`（开发期把 CLI 单独构建出来的情形）。
fn cli_exe() -> Option<PathBuf> {
    // 仅测试构建：让 bridge 单测能指向真正的 busybox/CLI exe（测试进程自身不认 edl 参数）。
    #[cfg(test)]
    if let Ok(path) = std::env::var("KUN_CLI_TEST_EXE") {
        let p = PathBuf::from(path);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(current) = std::env::current_exe() {
        // 自己就支持 CLI 模式（kun-ui 编进了 kun_cli）。
        if current.is_file() {
            // 但开发机上 `cargo run` 的 exe 路径也是它，同样可用。
            return Some(current);
        }
    }
    for rel in ["target/release/kunclient-cli.exe", "target/debug/kunclient-cli.exe"] {
        let p = PathBuf::from(rel);
        if p.is_file() {
            return Some(p.canonicalize().unwrap_or(p));
        }
    }
    None
}

/// 逐行读取 CLI 的 NDJSON，实时回调每个事件（进度/日志），避免刷写时界面无反馈。
///
/// `cancel` 为真时立刻 taskkill 掉子进程并返回 `Err("已取消")`：
/// 协议层自己的取消标志只在**同一进程内**有效，而 CLI 是独立进程，
/// 所以「停止」必须落在这里，不能只翻一个本地 bool。
fn spawn_cli_raw(
    args: &[String],
    cancel: &std::sync::atomic::AtomicBool,
    mut on_event: impl FnMut(&serde_json::Value),
) -> Result<(bool, Vec<serde_json::Value>), String> {
    let exe = cli_exe().ok_or_else(|| "找不到 kunclient-cli.exe（请与 kun-ui.exe 放在同一目录）".to_string())?;
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("启动 EDL CLI 失败：{}", e))?;
    let pid = child.id();
    let stdout = child.stdout.take().ok_or_else(|| "CLI 未输出 stdout".to_string())?;
    let mut events = Vec::new();
    for line in BufReader::new(stdout).lines() {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            kill_child(pid);
            let _ = child.wait();
            return Err("已取消".to_string());
        }
        let line = line.map_err(|e| format!("读取 CLI 输出失败：{}", e))?;
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) {
            on_event(&v);
            events.push(v);
        }
    }
    let status = child.wait().map_err(|e| format!("等待 CLI 结束失败：{}", e))?;
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("已取消".to_string());
    }
    Ok((status.success(), events))
}

/// 结束一个 CLI 子进程（含其子进程）。
fn kill_child(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F", "/T"])
            .creation_flags(0x0800_0000)
            .output();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill").args(["-9", &pid.to_string()]).output();
    }
}

/// 不做取消的调用（探测类短命令）用一个进程内常驻的「永不取消」标志。
static NO_CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn spawn_cli_with(
    args: &[String],
    on_event: impl FnMut(&serde_json::Value),
) -> Result<(bool, Vec<serde_json::Value>), String> {
    let mut full = vec!["edl".to_string()];
    full.extend_from_slice(args);
    spawn_cli_raw(&full, &NO_CANCEL, on_event)
}

/// 流式执行 `kunclient-cli mtk <args…>`（`args` 不含开头的 "mtk"）。
///
/// 和 EDL 的 `spawn_cli_events` 一样逐条 NDJSON 回调：MTK 的读分区/刷写
/// 是长任务，日志和 `progress` 事件要在跑的过程中就进操作日志/进度条，
/// 不能等进程结束才一次性吐出来。返回 `(是否退出成功, 完整 NDJSON 文本)`，
/// 文本保留给上层继续解析 `mtkPartitions` / `mtkInfo` / `mtkFlash` 等事件。
pub fn run_mtk_cli_streaming(
    args: &[String],
    on_event: impl FnMut(&serde_json::Value),
) -> Result<(bool, String), String> {
    let mut full = vec!["mtk".to_string()];
    full.extend_from_slice(args);
    let (ok, events) = spawn_cli_raw(&full, &NO_CANCEL, on_event)?;
    let mut text = String::new();
    for ev in &events {
        if let Ok(line) = serde_json::to_string(ev) {
            text.push_str(&line);
            text.push('\n');
        }
    }
    Ok((ok, text))
}

fn spawn_cli(args: &[String]) -> Result<(bool, Vec<serde_json::Value>), String> {
    spawn_cli_with(args, |_| {})
}

/// 通用 CLI 调用（mtk/storage/tools/--version），返回 (状态, 输出)。
pub fn run_cli_command(args: &[String]) -> Result<(String, String), String> {
    let exe = cli_exe().ok_or_else(|| "找不到 kunclient-cli.exe".to_string())?;
    let mut cmd = Command::new(exe);
    cmd.args(args).stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| format!("启动 CLI 失败：{}", e))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    let status = if out.status.success() { "CLI 执行完成".to_string() } else { format!("CLI 退出码 {:?}", out.status.code()) };
    Ok((status, if stdout.is_empty() { stderr } else { stdout }))
}

fn event_string(v: &serde_json::Value, key: &str) -> Option<String> {
    v.get("data")?.get(key).and_then(serde_json::Value::as_str).map(str::to_string)
}

fn find_programmer(dir: &Path, depth: u32) -> Option<PathBuf> {
    let entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();

    // 9008devprg 这类多镜像包：先整目录扫一遍清单，不依赖 read_dir 的返回顺序
    // （同一目录里同时有 firehose .elf 时，也必须优先走多镜像引导）。
    for path in &entries {
        if path.is_file() && kun_app::sahara_programmer::is_programmer_xml(path) {
            return Some(path.clone());
        }
    }

    // MiUfsProbe 同口径（kun-edl::storage_brand）：本级目录或 `images*` 子目录里
    // 匹配 ProgrammerPattern 的引导，`prog_firehose_lite.elf` 优先于 `*devprg*`
    // 再优先于其它（按文件名不区分大小写）。放在递归兜底之前，选型结果与
    // 字库牌子一致。
    if let Some(found) = kun_edl::storage_brand::find_programmer_in_directory(dir) {
        return Some(found);
    }

    let mut fallback = None;
    for path in entries {
        if path.is_dir() {
            if depth > 0 {
                if let Some(found) = find_programmer(&path, depth - 1) { return Some(found); }
            }
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
        if !(name.ends_with(".elf") || name.ends_with(".melf") || name.ends_with(".mbn")) { continue; }
        if name.contains("firehose") || name.contains("programmer") || name.contains("prog_") {
            return Some(path);
        }
        if fallback.is_none() { fallback = Some(path); }
    }
    fallback
}

fn get_opt(args: &[String], name: &str) -> Option<String> {
    let flag = format!("--{name}");
    args.iter().position(|a| a == &flag).and_then(|i| args.get(i + 1)).cloned()
}

fn has_flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == &format!("--{name}"))
}

/// 串口排序：Qualcomm 9008 / QDLoader 排最前，其次按端口号自然序（COM1、COM2、COM10…）。
/// F6：系统里常同时存在 COM1（无设备的"通信端口"）与 COM3（真机 9008），
/// 直接取 `ports.first()` 会让 UI 默认选中 COM1，后续不带 --port 的动作全打到空口。
/// 判据与 MiUfsProbe 同口径（`kun_edl::storage_brand::is_qualcomm_edl_port`）：
/// 设备名含 9008 / QDLoader / "Qualcomm HS-USB"（不含 QUSB_BULK 等其它高通口）。
fn prefer_edl_ports(mut ports: Vec<(String, String)>) -> Vec<String> {
    ports.sort_by_key(|(name, kind)| {
        let text = format!("{name} {kind}");
        let qualcomm = kun_edl::storage_brand::is_qualcomm_edl_port(None, &text);
        let rank = if qualcomm { 0 } else { 1 };
        (rank, kun_edl::storage_brand::natural_port_key(name))
    });
    ports.into_iter().map(|(name, _)| name).collect()
}

/// 枚举当前可用串口（真实 `edl ports`），供 UI 扫描按钮与失败提示使用。
pub fn available_ports() -> Result<Vec<String>, String> {
    let (ok, events) = spawn_cli(&["ports".to_string()])?;
    if !ok {
        return Err("枚举串口失败".to_string());
    }
    for event in &events {
        if event.get("type").and_then(serde_json::Value::as_str) == Some("edlPorts") {
            let ports = event
                .get("data")
                .and_then(|d| d.get("ports"))
                .and_then(serde_json::Value::as_array)
                .cloned()
                .unwrap_or_default();
            let named = ports
                .iter()
                .filter_map(|p| {
                    let name = p.get("name")?.as_str()?;
                    let kind = p.get("type").and_then(serde_json::Value::as_str).unwrap_or("");
                    Some((name.to_string(), kind.to_string()))
                })
                .collect();
            return Ok(prefer_edl_ports(named));
        }
    }
    Ok(Vec::new())
}

/// 第一个可用串口（UI 默认选中项）。
pub fn first_port() -> Result<String, String> {
    available_ports()?
        .into_iter()
        .next()
        .ok_or_else(|| "未发现可用串口（请先让设备进入 9008/EDL 并确认驱动）".to_string())
}

/// 在目录（含三层子目录）里找 Firehose 引导文件。
pub fn find_programmer_in(dir: &str) -> Option<PathBuf> {
    find_programmer(Path::new(dir), 3)
}

/// 流式执行一条 CLI 命令（`args` 不含 `edl` 前缀时补上），逐条把 NDJSON 交给回调。
///
/// `cancel` 用于「停止」按钮：置位后下一次读到输出即 taskkill 子进程。
pub fn spawn_cli_events(
    args: &[String],
    cancel: &std::sync::atomic::AtomicBool,
    on_event: impl FnMut(&serde_json::Value),
) -> Result<bool, String> {
    let mut full = vec!["edl".to_string()];
    full.extend_from_slice(args);
    let (ok, _events) = spawn_cli_raw(&full, cancel, on_event)?;
    Ok(ok)
}

/// 执行 UI 传来的 EDL 命令：edl ports|ping|info|read-gpt|write|erase|reboot|reset
pub fn run_ui_command(command: &str) -> EdlResult {
    run_ui_command_impl(command, |_| {})
}

/// 带实时事件回调的版本（供 UI 在后台线程显示进度/日志）。
pub fn run_ui_command_with<F: FnMut(&serde_json::Value) + Send + 'static>(
    command: &str,
    on_event: F,
) -> EdlResult {
    run_ui_command_impl(command, on_event)
}

fn run_ui_command_impl<F: FnMut(&serde_json::Value)>(
    command: &str,
    on_event: F,
) -> EdlResult {
    let tokens = tokenize(command);
    if tokens.len() < 2 || tokens[0] != "edl" {
        return EdlResult::fail("不是有效的 EDL 命令");
    }
    let sub = tokens[1].clone();
    let mut rest = tokens[2..].to_vec();
    if sub == "ports" {
        return match first_port() {
            Ok(p) => EdlResult { ok: true, status: format!("发现串口 {}", p), output: p },
            Err(e) => EdlResult::fail(e),
        };
    }

    // 端口：UI 传 "串口" 或未提供时自动探测
    let port = get_opt(&rest, "port").filter(|p| !p.is_empty() && p != "串口");
    let port = match port {
        Some(p) => p,
        None => match first_port() {
            Ok(p) => p,
            Err(e) => return EdlResult::fail(e),
        },
    };

    let package = get_opt(&rest, "package").map(PathBuf::from);
    // 🔴 `read-gpt` **不需要**固件包：设备已在 Firehose 时直接读 GPT 即可，
    //    引导文件缺失也能靠 CLI 的「NOP 探测 + 接管」路径跑通。
    //    旧实现在这里强制 package，导致「只想读分区表」的用户被挡在
    //    「请先选择固件包」这一步 —— 表现就是分区表永远空白。
    let needs_package = matches!(sub.as_str(), "flash" | "write" | "erase");
    if needs_package && package.is_none() {
        return EdlResult::fail("请先在左侧「资料目录」双击选择固件包目录");
    }

    // programmer：未指定且非 --resume 时从固件目录自动发现。
    // 注意：ping 只验证端口，不能因为资料目录没选 programmer 就失败。
    //
    // 🔴 2026-12-12 用户反馈：其他工具（QFIL/QPST）已发过引导时，切回本工具
    //    直接读分区表就该成功 —— 不该因为「资料目录里没有 programmer」而失败。
    //    改为：找不到 programmer 时**不再失败**，让 CLI 先探测设备状态
    //    （CLI 的 LinkState::NotSahara 分支会跳过引导传输直接接管）；
    //    设备真的停在 Sahara 时 CLI 会给出明确的「需要引导」错误。
    if matches!(sub.as_str(), "info" | "read-gpt" | "flash" | "write" | "erase")
        && get_opt(&rest, "programmer").is_none()
        && !has_flag(&rest, "resume")
    {
        if let Some(dir) = &package {
            match find_programmer(dir, 3) {
                Some(p) => { rest.push("--programmer".into()); rest.push(p.to_string_lossy().into_owned()); }
                None => {
                    // 不再失败：CLI 探测后若需要引导会报「设备处于 Sahara 模式」，
                    // 那时用户再去选资料目录也来得及。
                    let _ = &package;
                }
            }
        }
    }

    // 子命令映射与安全闸：write/erase 由 UI 二次确认后加 --yes
    let cli_sub = match sub.as_str() {
        "write" => "flash",
        "erase" => "flash",
        other => other,
    };
    let mut args = vec![cli_sub.to_string()];
    args.push("--port".into());
    args.push(port.clone());
    args.extend(rest);
    if sub == "erase" { args.push("--erase".into()); }
    if sub == "write" || sub == "erase" { args.push("--yes".into()); }
    if sub == "read-gpt" {
        // 有固件目录就写那儿（用户找得到）；没有就落到状态目录（不污染 cwd）。
        let dir = match package.as_deref() {
            Some(d) => d.to_path_buf(),
            None => kun_app::config::paths::root(),
        };
        let _ = std::fs::create_dir_all(&dir);
        let out = dir.join(format!("gpt-{}.bin", port.replace(':', "_")));
        args.push("--output".into());
        args.push(out.to_string_lossy().into_owned());
    }

    let (ok, events) = match spawn_cli_with(&args, on_event) {
        Ok(v) => v,
        Err(e) => return EdlResult::fail(e),
    };
    let mut output = String::new();
    let mut status = format!("EDL {} 完成", sub);
    let mut failed = false;
    let mut final_status: Option<String> = None;
    for e in &events {
        let kind = e.get("type").and_then(serde_json::Value::as_str).unwrap_or("");
        match kind {
            "error" => {
                failed = true;
                status = format!("EDL 失败：{}", event_string(e, "message").unwrap_or_else(|| "未知错误".into()));
            }
            "log" | "plan" => {
                if let Some(msg) = event_string(e, "message") { output.push_str(&msg); output.push('\n'); }
                if kind == "plan" {
                    if let Some(f) = event_string(e, "filename") {
                        output.push_str(&format!("  · {} (LUN {})\n", f, e.get("data").and_then(|d| d.get("lun")).and_then(serde_json::Value::as_u64).unwrap_or(0)));
                    }
                }
            }
            // 总任务进度（大进度条）：CLI 逐分区报「已完成 + 当前分区 fraction」
            "totalProgress" => {
                let done = e.get("data").and_then(|d| d.get("done"))
                    .and_then(serde_json::Value::as_u64).unwrap_or(0);
                let total = e.get("data").and_then(|d| d.get("total"))
                    .and_then(serde_json::Value::as_u64).unwrap_or(0);
                let fraction = e.get("data").and_then(|d| d.get("fraction"))
                    .and_then(serde_json::Value::as_f64).unwrap_or(0.0).clamp(0.0, 1.0);
                let label = e.get("data").and_then(|d| d.get("label"))
                    .and_then(serde_json::Value::as_str).unwrap_or("").to_string();
                if total > 0 {
                    let ratio = ((done as f64 + fraction) / total as f64).clamp(0.0, 1.0) as f32;
                    let text = if done >= total {
                        format!("完成 · {total} 个分区")
                    } else if !label.is_empty() {
                        format!("{done} / {total} 分区 · {label}")
                    } else {
                        format!("{done} / {total} 分区")
                    };
                    // 复用 UiSink 的 set_info：它已经在 UI 线程上执行，
                    // 这里不能直接用 global()（edl_bridge 没导入 Component trait）。
                    if let Some(sink) = crate::ui_sink() {
                        sink.set_info(move |app| {
                            let g = app.global::<crate::ActionBridge>();
                            g.set_total_progress(ratio);
                            g.set_total_progress_text(text.into());
                        });
                    }
                }
            }
            "gpt" => {
                // 控制台里跑 read-gpt 也要回填分区表（与工作台「连接并读分区」同口径）。
                let parts = e.get("data").and_then(|d| d.get("partitions"))
                    .and_then(Value::as_array).cloned().unwrap_or_default();
                let lun = e.get("data").and_then(|d| d.get("lun"))
                    .and_then(Value::as_u64).unwrap_or(0) as u32;
                let sector = e.get("data").and_then(|d| d.get("sectorSize"))
                    .and_then(Value::as_u64).unwrap_or(4096);
                let count = crate::apply_gpt_partitions(lun, sector, &parts, None);
                output.push_str(&format!("已读到 {count} 个分区（LUN {lun}），分区表已更新\n"));
            }
            "result" | "edlReset" | "edlPing" => {
                let compact = e.get("data").map(|d| d.to_string()).unwrap_or_default();
                output.push_str(&format!("{}\n", compact));
                if let Some(msg) = event_string(e, "note") { final_status = Some(msg); }
                if e.get("data").and_then(|d| d.get("flashed")).and_then(serde_json::Value::as_bool) == Some(true) {
                    final_status = Some("刷写完成".into());
                }
            }
            _ => {}
        }
    }
    if failed || !ok {
        if status.starts_with("EDL 失败") { return EdlResult { ok: false, status, output }; }
        return EdlResult { ok: false, status: format!("EDL {} 失败（退出码非 0）", sub), output };
    }
    if let Some(s) = final_status { status = s; }
    EdlResult { ok: true, status, output }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizer_keeps_quoted_paths() {
        let v = tokenize("edl write --package \"G:\\固件 包\\rawprogram\" --port COM3");
        assert_eq!(v, vec![
            "edl", "write", "--package", "G:\\固件 包\\rawprogram", "--port", "COM3"
        ]);
    }

    fn test_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("kun-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn programmer_discovery_prefers_firehose() {
        let dir = test_dir("edl-test");
        std::fs::write(dir.join("random.elf"), b"x").unwrap();
        std::fs::write(dir.join("prog_firehose_ufs.elf"), b"x").unwrap();
        let found = find_programmer(&dir, 1).expect("应找到 programmer");
        assert!(found.file_name().unwrap().to_string_lossy().contains("firehose"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn programmer_discovery_prefers_sahara_manifest_xml() {
        let dir = test_dir("edl-xml-test");
        std::fs::write(dir.join("prog_firehose_ufs.elf"), b"x").unwrap();
        std::fs::write(dir.join("qsahara_device_programmer.xml"), b"x").unwrap();
        let found = find_programmer(&dir, 1).expect("应找到多镜像引导清单");
        assert_eq!(found.file_name().unwrap().to_string_lossy(), "qsahara_device_programmer.xml");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn programmer_discovery_matches_miufsprobe_images_and_lite_rank() {
        // MiUfsProbe 口径：先看名字带 images 的子目录，再按
        // prog_firehose_lite.elf > *devprg* > 其它 排序取第一个。
        let dir = test_dir("edl-miu-test");
        let images = dir.join("images");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("xbl_devprg.elf"), b"x").unwrap();
        std::fs::write(images.join("prog_firehose_ufs.elf"), b"x").unwrap();
        std::fs::write(images.join("prog_firehose_lite.elf"), b"x").unwrap();
        std::fs::write(images.join("note.txt"), b"x").unwrap();
        let found = find_programmer(&dir, 3).expect("应找到 images 下的引导");
        assert_eq!(found.file_name().unwrap().to_string_lossy(), "prog_firehose_lite.elf");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn cli_from_env() -> Option<String> {
        std::env::var("KUN_CLI_TEST_EXE").ok().filter(|p| Path::new(p).is_file())
    }

    #[test]
    fn edl_port_ranking_prefers_qualcomm_9008() {
        let ranked = prefer_edl_ports(vec![
            ("COM1".into(), "Unknown".into()),
            ("COM3".into(), "UsbPort(UsbPortInfo { vid: 0x05c6, pid: 0x9008, product: \"Qualcomm HS-USB QDLoader 9008 (COM3)\" })".into()),
        ]);
        assert_eq!(ranked, vec!["COM3", "COM1"]);
    }

    #[test]
    fn edl_port_ranking_uses_miufsprobe_text_and_natural_order() {
        // MiUfsProbe 口径：只认 9008 / QDLoader / "Qualcomm HS-USB"（QUSB_BULK 不算），
        // 非 EDL 端口按端口号自然序（COM2 在 COM10 前）。
        let ranked = prefer_edl_ports(vec![
            ("COM10".into(), "Unknown".into()),
            ("COM2".into(), "Unknown".into()),
            ("COM4".into(), "UsbPort(UsbPortInfo { vid: 0x2ca3, pid: 0x0025, product: \"Qualcomm QUSB_BULK\" })".into()),
            ("COM9".into(), "UsbPort(UsbPortInfo { vid: 0x05c6, pid: 0x9008, product: \"Qualcomm HS-USB QDLoader 9008\" })".into()),
        ]);
        assert_eq!(ranked, vec!["COM9", "COM2", "COM4", "COM10"]);
    }

    /// `edl ports` 不依赖真机，验证 bridge → 真实 CLI exe → NDJSON 解析这条链路。
    #[test]
    fn ui_bridge_edl_ports_through_real_cli() {
        if cli_from_env().is_none() {
            return; // 未配置 CLI 时本用例自动跳过（CI 友好）
        }
        let r = run_ui_command("edl ports");
        assert!(r.ok || r.status.contains("未发现"), "status={}", r.status);
    }

    #[test]
    fn ui_bridge_rejects_non_edl_commands() {
        let r = run_ui_command("not-an-edl-command");
        assert!(!r.ok);
        assert!(r.status.contains("不是有效的 EDL 命令"));
    }

    /// 真机矩阵：直接调用按钮所用的 `run_ui_command`，覆盖自动端口、自动发现引导、
    /// write/erase → flash 映射与 --yes 注入（两条均带 --dry-run，绝不写设备）。
    #[test]
    #[ignore = "需要真机 9008 + KUN_CLI_TEST_EXE / KUN_HW_EDL_PORT / KUN_HW_FIRMWARE_DIR"]
    fn ui_bridge_real_device_matrix() {
        let cli = std::env::var("KUN_CLI_TEST_EXE").expect("缺少 KUN_CLI_TEST_EXE");
        assert!(Path::new(&cli).is_file(), "KUN_CLI_TEST_EXE 不存在");
        let port = std::env::var("KUN_HW_EDL_PORT").unwrap_or_else(|_| "COM3".into());
        let pkg = std::env::var("KUN_HW_FIRMWARE_DIR").expect("缺少 KUN_HW_FIRMWARE_DIR");

        let cases: Vec<(&str, EdlResult)> = vec![
            ("ports", run_ui_command("edl ports")),
            ("ping", run_ui_command(&format!("edl ping --port {port}"))),
            // 不带 --programmer：验证 bridge 从资料目录自动发现引导
            ("info(auto programmer)", run_ui_command(&format!("edl info --port {port} --package \"{pkg}\""))),
            ("read-gpt", run_ui_command(&format!("edl read-gpt --port {port} --resume --lun 4 --package \"{pkg}\""))),
            ("write --dry-run", run_ui_command(&format!("edl write --dry-run --port {port} --resume --package \"{pkg}\""))),
            ("erase --dry-run", run_ui_command(&format!("edl erase --dry-run --port {port} --resume --package \"{pkg}\""))),
            ("chip-info", run_ui_command(&format!("edl chip-info --port {port} --resume"))),
        ];
        for (name, r) in &cases {
            println!("[UI-BRIDGE] {name}: ok={} status={}", r.ok, r.status);
            assert!(r.ok, "[UI-BRIDGE] {name} 失败：{}", r.status);
        }
        let write = &cases[4].1;
        assert!(write.status.contains("完成") || write.output.contains("dryRun"));

        let reset = run_ui_command(&format!("edl reset --port {port}"));
        println!("[UI-BRIDGE] reset: ok={} status={}", reset.ok, reset.status);
        assert!(reset.ok, "复位失败：{}", reset.status);
    }
}
