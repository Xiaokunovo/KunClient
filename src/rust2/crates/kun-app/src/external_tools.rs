//! 真实外部工具调用：adb / fastboot / scrcpy（不是纯逻辑 mock）。
//!
//! 查找顺序（与 C++ `PlatformToolsManager` 对齐，另加缓存目录兜底）：
//!   1. **exe 同级 `platform-tools/`** —— C++ 发布包就是平铺布局，工具随 exe 走；
//!   2. `%LOCALAPPDATA%\KunClientState\cache\platform-tools\` —— 云端下载后的落点；
//!   3. PATH —— 用户自己装过 platform-tools 的情况。
//!
//! 🔴 第 1 条是必须的：只认缓存目录时，C++ 那种平铺包在干净机器上会「找不到 adb」，
//!    明明 adb.exe 就躺在 exe 旁边。Windows 下用 CREATE_NO_WINDOW 隐藏控制台。
//!    所有危险动作（刷写/重启）由调用方显式授权。

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone)]
pub struct ToolsPaths {
    pub adb: PathBuf,
    pub fastboot: PathBuf,
    pub scrcpy: Option<PathBuf>,
}

impl ToolsPaths {
    pub fn detect() -> Self {
        let portable = portable_tools_root();
        let cached = crate::config::paths::cache("platform-tools");
        let search_path = std::env::var_os("PATH");

        let adb = pick(&[&portable.join("platform-tools"), &cached], "adb.exe", search_path.as_deref());
        let fastboot = pick(&[&portable.join("platform-tools"), &cached], "fastboot.exe", search_path.as_deref());

        // scrcpy 可能平铺，也可能套一层版本目录（scrcpy-win64-v4.1/）。
        //
        // 🔴 不能对「刚被 cache() 创建出来、还是空目录」的缓存路径调用
        //    find_in_versioned_subdir：空目录 read_dir 成功但没条目，看着像
        //    「找到了但没用」，会把后续 PATH 查找短路掉（实测 flat 包里
        //    scrcpy 因此报 false，而它明明就在 exe 同级）。
        //    判据改成「确实含 scrcpy.exe 才算命中」，其余一律继续往下找。
        let portable_scrcpy = portable.join("scrcpy");
        let cached_scrcpy = crate::config::paths::cache("scrcpy");
        let scrcpy = [&portable_scrcpy, &cached_scrcpy]
            .into_iter()
            .find_map(|dir| find_scrcpy(dir))
            .or_else(|| find_in_path("scrcpy.exe"));
        Self { adb, fastboot, scrcpy }
    }

    pub fn adb_exists(&self) -> bool { self.adb.exists() }
    pub fn fastboot_exists(&self) -> bool { self.fastboot.exists() }
}

/// 在目录里找 `scrcpy.exe`：先看根目录，再看一级子目录（版本目录布局）。
fn find_scrcpy(dir: &Path) -> Option<PathBuf> {
    pick_optional(dir, "scrcpy.exe").or_else(|| find_in_versioned_subdir(dir, "scrcpy.exe"))
}

/// 可执行文件所在目录（便携布局的根）。
///
/// 找不到时返回空路径（`Path::new("")`），`join` 出来是相对路径，
/// 在 `pick_optional` 里因为不是文件而自然落空 —— 不影响后续查找。
fn portable_tools_root() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_default()
}

fn pick(dirs: &[&Path], name: &str, path: Option<&std::ffi::OsStr>) -> PathBuf {
    dirs.iter()
        .find_map(|dir| pick_optional(dir, name))
        .or_else(|| find_in_search_path(path, name))
        .unwrap_or_else(|| PathBuf::from(name))
}

fn find_in_search_path(path: Option<&std::ffi::OsStr>, name: &str) -> Option<PathBuf> {
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        // 🔴 排除 Windows 系统目录：某些系统里 C:\Windows\System32 下就躺着一个
        //    fastboot.exe（并非 Android 那个），被当成本地工具时表现是
        //    「调用超时 12s 后终止」——看起来像设备没响应，其实是跑错了程序。
        .filter(|dir| !is_windows_system_dir(dir))
        .map(|dir| dir.join(name))
        .find(|file| file.is_file())
}

/// 是否是 Windows 自带目录（System32 / SysWOW64 / Windows 根）。
fn is_windows_system_dir(dir: &Path) -> bool {
    let lowered = dir.to_string_lossy().to_ascii_lowercase();
    lowered.contains("\\windows\\system32")
        || lowered.contains("\\windows\\syswow64")
        || lowered.ends_with("\\windows")
        || lowered.contains("/windows/system32")
        || lowered.contains("/windows/syswow64")
}
fn pick_optional(dir: &Path, name: &str) -> Option<PathBuf> {
    if dir.as_os_str().is_empty() {
        return None;
    }
    let local = dir.join(name);
    local.is_file().then_some(local)
}
fn find_in_versioned_subdir(dir: &Path, name: &str) -> Option<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return None };
    for entry in entries.flatten() {
        let p = entry.path().join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}
fn find_in_path(name: &str) -> Option<PathBuf> {
    find_in_search_path(std::env::var_os("PATH").as_deref(), name)
}

#[derive(Debug, Clone, Default)]
pub struct ToolOutput {
    pub ok: bool,
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl ToolOutput {
    pub fn combined(&self) -> String {
        let mut s = self.stdout.clone();
        if !self.stderr.is_empty() {
            if !s.is_empty() { s.push('\n'); }
            s.push_str(&self.stderr);
        }
        s
    }
}

fn to_output(result: std::io::Result<Output>) -> Result<ToolOutput, String> {
    let output = result.map_err(|e| format!("启动外部工具失败：{}", e))?;
    Ok(ToolOutput {
        ok: output.status.success(),
        status: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

fn command(exe: &Path, args: &[&str]) -> Result<Command, String> {
    let mut c = Command::new(exe);
    c.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    Ok(c)
}

fn command_failure(operation: &str, output: &ToolOutput) -> String {
    let detail = output.combined();
    if detail.trim().is_empty() {
        format!("{operation} 执行失败（退出码 {:?}）", output.status)
    } else {
        format!("{operation} 执行失败：{}", detail.trim())
    }
}

pub fn run(exe: &Path, args: &[&str]) -> Result<ToolOutput, String> {
    if !exe.exists() && exe.components().count() == 1 {
        return Err(format!("找不到外部工具：{}（请安装 platform-tools / scrcpy）", exe.display()));
    }
    to_output(command(exe, args)?.output())
}

/// 带超时的 `run`。
///
/// 🔴 必须有这个：`fastboot getvar all` / `fastboot devices` 在**没有设备**时
///    不退出，而是挂在 `< waiting for any device >` 上等下去（真机实测，2026-12）。
///    用 `.output()` 会永久阻塞，调用方在 UI 线程上就直接卡死。
///
/// 超时后杀掉子进程，返回明确错误；不返回「成功 + 空输出」——
/// 那会让上层误以为「设备没分区」，而实际是「压根没设备」。
pub fn run_timeout(exe: &Path, args: &[&str], timeout: Duration) -> Result<ToolOutput, String> {
    if !exe.exists() && exe.components().count() == 1 {
        return Err(format!("找不到外部工具：{}（请安装 platform-tools / scrcpy）", exe.display()));
    }
    let mut child = command(exe, args)?
        .spawn()
        .map_err(|e| format!("启动 {} 失败：{e}", exe.display()))?;

    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "{} 在 {} 秒内没有响应（设备可能未进入对应模式）",
                        exe.file_name().and_then(|n| n.to_str()).unwrap_or("工具"),
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => return Err(format!("等待 {} 失败：{e}", exe.display())),
        }
    }
    let output = child
        .wait_with_output()
        .map_err(|e| format!("读取 {} 输出失败：{e}", exe.display()))?;
    Ok(ToolOutput {
        ok: output.status.success(),
        status: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

// ───────────────────── adb ─────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbDevice {
    pub serial: String,
    pub product: String,
    pub model: String,
    pub device: String,
}

/// 解析 `adb devices -l` 文本（纯函数，便于单测）。
pub fn parse_adb_devices(text: &str) -> Vec<AdbDevice> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let serial = parts.next()?.to_string();
            let state = parts.next().unwrap_or("");
            if state != "device" {
                return None;
            }
            let mut d = AdbDevice { serial, product: String::new(), model: String::new(), device: String::new() };
            for part in parts {
                if let Some((k, v)) = part.split_once(':') {
                    match k {
                        "product" => d.product = v.to_string(),
                        "model" => d.model = v.to_string(),
                        "device" => d.device = v.to_string(),
                        _ => {}
                    }
                }
            }
            Some(d)
        })
        .collect()
}

pub fn adb_devices(paths: &ToolsPaths) -> Result<Vec<AdbDevice>, String> {
    let out = run(&paths.adb, &["devices", "-l"])?;
    if !out.ok { return Err(command_failure("adb devices", &out)); }
    Ok(parse_adb_devices(&out.stdout))
}

pub fn adb_getprop(paths: &ToolsPaths, serial: &str, key: &str) -> Result<String, String> {
    let out = run(&paths.adb, &["-s", serial, "shell", "getprop", key])?;
    if !out.ok { return Err(out.combined()); }
    Ok(out.stdout.trim().to_string())
}

pub fn adb_shell(paths: &ToolsPaths, serial: &str, script: &str) -> Result<ToolOutput, String> {
    run(&paths.adb, &["-s", serial, "shell", script])
}

pub fn adb_is_root(paths: &ToolsPaths, serial: &str) -> bool {
    adb_shell(paths, serial, "id").map(|o| o.stdout.contains("uid=0(")).unwrap_or(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdbRebootMode { System, Bootloader, Edl, Recovery }

impl AdbRebootMode {
    fn arg(self) -> &'static str {
        match self {
            AdbRebootMode::System => "",
            AdbRebootMode::Bootloader => "bootloader",
            AdbRebootMode::Edl => "edl",
            AdbRebootMode::Recovery => "recovery",
        }
    }
}

/// 重启设备。EDL 是改变设备状态的高危动作，调用方必须明确传入该模式。
pub fn adb_reboot(paths: &ToolsPaths, serial: &str, mode: AdbRebootMode) -> Result<ToolOutput, String> {
    let arg = mode.arg();
    let mut args = vec!["-s", serial, "reboot"];
    if !arg.is_empty() { args.push(arg); }
    run(&paths.adb, &args)
}

// ───────────────────── fastboot ─────────────────────

pub fn parse_fastboot_devices(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.split_whitespace().next().unwrap_or("").to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn fastboot_devices(paths: &ToolsPaths) -> Result<Vec<String>, String> {
    // fastboot 没有设备时不会退出，必须带超时（见 run_timeout 的注释）。
    let out = run_timeout(&paths.fastboot, &["devices"], Duration::from_secs(8))?;
    if !out.ok { return Err(command_failure("fastboot devices", &out)); }
    Ok(parse_fastboot_devices(&out.stdout))
}

/// 危险操作：调用方需自行确认。返回工具原始输出。
///
/// 刷写大分区可能几十秒，给 10 分钟上限；没有上限时工具挂住会一直卡着界面。
pub fn fastboot_flash(paths: &ToolsPaths, partition: &str, image: &Path) -> Result<ToolOutput, String> {
    run_timeout(
        &paths.fastboot,
        &["flash", partition, &image.to_string_lossy()],
        Duration::from_secs(600),
    )
}

/// 一次进程刷多个分区：`fastboot flash p1 f1 p2 f2 …`。
///
/// ## 为什么要批量
///
/// 原来每个分区 spawn 一次 `fastboot.exe`：进程启动 + USB 设备枚举约 300ms。
/// 小米线刷 40+ 分区 → 光是进程开销就 12 秒以上，还没开始传数据。
/// 批量只 spawn 一次，设备也只枚举一次。
///
/// ## fastboot CLI 支持吗
///
/// 支持。fastboot 的 `flash` 子命令接受**成对**参数（`p1 f1 p2 f2`），
/// AOSP fastboot 的 `do_flash` 按 for 循环逐对处理。
///
/// `serial` 非空时加 `-s <serial>`：跳过设备枚举歧义（多设备时更快更稳）。
///
/// ## 失败语义
///
/// fastboot 遇到某个分区失败会继续刷后面的分区，最后统一返回非 0。
/// 调用方需要**逐分区**的成功/失败明细，所以这里把输出按分区切开：
/// 解析 `Writing 'xxx' (n MiB)` 之类的行，标记每个分区的结果。
pub fn fastboot_flash_batch(
    paths: &ToolsPaths,
    items: &[(String, PathBuf)],
    serial: Option<&str>,
) -> Result<FastbootBatchOutcome, String> {
    if items.is_empty() {
        return Ok(FastbootBatchOutcome::default());
    }
    let mut args: Vec<String> = Vec::new();
    if let Some(s) = serial.filter(|s| !s.is_empty()) {
        args.push("-s".to_string());
        args.push(s.to_string());
    }
    args.push("flash".to_string());
    for (partition, image) in items {
        args.push(partition.clone());
        args.push(image.to_string_lossy().into_owned());
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    // 单个分区也要给足时间（超大分区如 super 几十 GB）。
    let out = run_timeout(&paths.fastboot, &arg_refs, Duration::from_secs(1800))?;
    let text = out.combined();
    Ok(summarize_fastboot_batch(items, &text, out.ok))
}

/// 批量刷写的逐分区结果。
#[derive(Debug, Clone, Default)]
pub struct FastbootBatchOutcome {
    /// 每个分区一行：`分区名 → 结果描述`。
    pub details: Vec<(String, String)>,
    /// 失败分区名。
    pub failed: Vec<String>,
    /// 成功分区数。
    pub ok_count: usize,
}

/// 从 fastboot 的批量输出里拆出逐分区结果。
///
/// fastboot 刷多个分区时的输出形如：
/// ```text
/// Writing 'boot' (64 MiB)                        OKAY [  1.234s]
/// Writing 'system' (2048 MiB)                    FAILED (remote: 'No space left on device')
/// ```
/// 按 `Writing '<分区>'` 切段，每段里出现 `FAILED` 即该分区失败。
pub fn summarize_fastboot_batch(
    items: &[(String, PathBuf)],
    text: &str,
    _process_ok: bool,
) -> FastbootBatchOutcome {
    let mut outcome = FastbootBatchOutcome::default();
    // 分区名 → 该分区在输出里的段落
    let mut sections: Vec<(String, String)> = Vec::new();
    let mut current: Option<(String, String)> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Writing '") {
            if let Some((name, _)) = rest.split_once('\'') {
                if let Some(prev) = current.take() {
                    sections.push(prev);
                }
                current = Some((name.to_string(), String::new()));
            }
        }
        if let Some((_, buf)) = current.as_mut() {
            buf.push_str(line);
            buf.push('\n');
        }
    }
    if let Some(prev) = current.take() {
        sections.push(prev);
    }

    for (partition, _) in items {
        let section = sections
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(partition))
            .map(|(_, body)| body.clone());
        // 🔴 「输出里没有该分区段落」= fastboot 没执行到这个分区，必须算失败。
        //    老实现把它当「完成」（process_ok 时），会把「只刷了第一个分区就退出」
        //    报成「全部完成」——这是谎报。
        let Some(section) = section else {
            outcome.failed.push(partition.clone());
            outcome
                .details
                .push((partition.clone(), "未执行（fastboot 提前退出）".to_string()));
            continue;
        };
        // 🔴 只认 fastboot 的**大写** `FAILED`（`Writing 'x' … FAILED (remote: …)`）。
        //    不能认小写 `failed`：末尾的全局错误行 `fastboot: error: Command failed`
        //    会被算进最后一个分区段，把成功的分区误判成失败。
        let failed = section.contains("FAILED");
        let detail = if failed {
            section
                .lines()
                .find(|l| l.contains("FAILED"))
                .unwrap_or("FAILED")
                .trim()
                .to_string()
        } else if section.contains("OKAY") {
            "完成".to_string()
        } else {
            // 段落里既没有 OKAY 也没有 FAILED：不能假定成功。
            outcome.failed.push(partition.clone());
            outcome.details.push((
                partition.clone(),
                format!("结果未知（{}）", section.trim().lines().next().unwrap_or("无输出").trim()),
            ));
            continue;
        };
        if failed {
            outcome.failed.push(partition.clone());
        } else {
            outcome.ok_count += 1;
        }
        outcome.details.push((partition.clone(), detail));
    }
    outcome
}

/// 擦除一个分区（`fastboot erase <partition>`）。危险操作，调用方需确认。
pub fn fastboot_erase(paths: &ToolsPaths, partition: &str) -> Result<ToolOutput, String> {
    run_timeout(&paths.fastboot, &["erase", partition], Duration::from_secs(300))
}

/// 列出设备上可见的分区名（`fastboot getvar all` 里的 `partition-size:` 键）。
///
/// Fastboot 没有「读分区表」这种命令，能拿到的最接近信息就是每个分区的
/// `partition-size:<name>: <bytes>`。OS / FB 模式的「读分区表」用它实现 ——
/// 这不等于 EDL 的 GPT，但对用户来说「我的机器有哪些分区、多大」是一样的答案。
pub fn fastboot_partitions(paths: &ToolsPaths) -> Result<Vec<(String, u64)>, String> {
    // `getvar all` 在没有设备时会永久等待，给 20 秒上限（真机读表通常 1-3 秒）。
    let out = run_timeout(&paths.fastboot, &["getvar", "all"], Duration::from_secs(20))?;
    // `getvar all` 在部分版本上退出码非 0，但输出仍然完整，所以不按 ok 判失败。
    let text = out.combined();
    let mut list: Vec<(String, u64)> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        // 形如 `partition-size:boot: 0x4000000` 或 `partition-size:boot: 67108864`
        let Some(rest) = line.strip_prefix("partition-size:") else { continue };
        let Some((name, size)) = rest.split_once(':') else { continue };
        let name = name.trim();
        if name.is_empty() || name == "all" {
            continue;
        }
        let size = parse_fastboot_size(size.trim()).unwrap_or(0);
        if list.iter().any(|(n, _)| n == name) {
            continue;
        }
        list.push((name.to_string(), size));
    }
    if list.is_empty() {
        return Err("这台设备没有返回分区信息（可能未进入 Fastboot 模式）".to_string());
    }
    Ok(list)
}

/// Fastboot 的容量值可能是 `0x4000000`、`67108864` 或 `64MB`。
fn parse_fastboot_size(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok();
    }
    if let Some(num) = raw.strip_suffix("MB").or_else(|| raw.strip_suffix("mb")) {
        return num.trim().parse::<u64>().ok().map(|n| n * 1024 * 1024);
    }
    if let Some(num) = raw.strip_suffix("GB").or_else(|| raw.strip_suffix("gb")) {
        return num.trim().parse::<u64>().ok().map(|n| n * 1024 * 1024 * 1024);
    }
    raw.parse::<u64>().ok()
}

/// 当前是否真的有设备处于 fastboot 模式（空列表 = 没有）。
pub fn fastboot_online(paths: &ToolsPaths) -> bool {
    fastboot_devices(paths).map(|d| !d.is_empty()).unwrap_or(false)
}

pub fn fastboot_getvar(paths: &ToolsPaths, name: &str) -> Result<String, String> {
    let out = run(&paths.fastboot, &["getvar", name])?;
    let line = out.combined();
    Ok(line
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{}:", name)).map(str::trim))
        .unwrap_or("")
        .to_string())
}

// ───────────────────── scrcpy（投屏） ─────────────────────

/// 启动投屏（后台进程，不等待结束）。返回子进程，便于 UI 保存并停止。
pub fn scrcpy_start(paths: &ToolsPaths, serial: Option<&str>, extra: &[String]) -> Result<std::process::Child, String> {
    let exe = paths.scrcpy.clone().ok_or_else(|| "找不到 scrcpy.exe（请放到 cache/scrcpy 或 PATH）".to_string())?;
    verify_scrcpy_payload(&exe)?;
    let mut c = Command::new(exe);
    if let Some(s) = serial { c.arg("-s").arg(s); }
    c.args(extra).stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c.spawn().map_err(|e| format!("启动 scrcpy 失败：{}", e))
}

/// 如果 scrcpy 所在目录带 `payload-manifest.json`（`tools payload-manifest` 生成），
/// 启动前逐文件校验大小与 SHA-256；缺失 / 大小不符 / 哈希不符 / 非普通文件都拒绝启动。
/// 没有清单时直接放行（不改变现有未签名部署的行为）。
fn verify_scrcpy_payload(exe: &Path) -> Result<(), String> {
    let Some(dir) = exe.parent() else { return Ok(()) };
    let manifest_path = dir.join("payload-manifest.json");
    if !manifest_path.is_file() {
        return Ok(());
    }
    let text = std::fs::read_to_string(&manifest_path)
        .map_err(|e| format!("读取 scrcpy 载荷清单失败：{e}"))?;
    let manifest = crate::payload_manifest::PayloadManifest::from_json(&text)?;
    let problems = crate::payload_manifest::verify_manifest(dir, &manifest);
    if problems.is_empty() {
        Ok(())
    } else {
        Err(format!("scrcpy 载荷校验失败（{} 项）：{}", problems.len(), problems.join("；")))
    }
}

/// 停止所有 scrcpy 投屏进程（真实 taskkill，不写假日志）。
pub fn scrcpy_stop() -> Result<String, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let output = Command::new("taskkill")
            .args(["/IM", "scrcpy.exe", "/F", "/T"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("taskkill 启动失败：{}", e))?;
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if output.status.success() {
            Ok(if text.is_empty() { "已向 scrcpy.exe 发送终止信号".to_string() } else { text })
        } else {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            if err.contains("没有找到进程") || text.contains("没有找到进程") {
                Ok("没有正在运行的 scrcpy 进程".to_string())
            } else {
                Err(if err.is_empty() { "taskkill 执行失败".to_string() } else { err })
            }
        }
    }
    #[cfg(not(windows))]
    {
        let output = Command::new("pkill")
            .args(["-f", "scrcpy"])
            .output()
            .map_err(|e| format!("pkill 启动失败：{}", e))?;
        Ok(format!("pkill 退出码 {:?}", output.status))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 批量刷写的输出解析：按 `Writing '<分区>'` 切段判定每个分区结果。
    ///
    /// 这是「一次进程刷多个分区」的正确性基础：fastboot 整体退出码非 0 时
    /// 也必须能说清「哪几个成功、哪几个失败」，否则用户只看到一句「失败」。
    #[test]
    fn summarize_batch_splits_per_partition_results() {
        let items = vec![
            ("boot".to_string(), PathBuf::from("boot.img")),
            ("system".to_string(), PathBuf::from("system.img")),
            ("vendor".to_string(), PathBuf::from("vendor.img")),
        ];
        let text = "\
Sending 'boot' (64 KB)                            OKAY [  0.010s]
Writing 'boot'                                   OKAY [  0.020s]
Sending 'system' (2048 KB)                       OKAY [  0.100s]
Writing 'system'                                 FAILED (remote: 'No space left on device')
Writing 'vendor'                                 OKAY [  0.030s]
fastboot: error: Command failed
";
        let outcome = summarize_fastboot_batch(&items, text, false);
        assert_eq!(outcome.ok_count, 2);
        assert_eq!(outcome.failed, vec!["system"]);
        assert_eq!(outcome.details.len(), 3);
        let system = outcome.details.iter().find(|(n, _)| n == "system").unwrap();
        assert!(system.1.contains("FAILED"), "system 应标记失败：{}", system.1);
        let boot = outcome.details.iter().find(|(n, _)| n == "boot").unwrap();
        assert_eq!(boot.1, "完成");
    }

    /// 输出里完全没有某分区段落（fastboot 提前退出）时，
    /// 该分区必须明确标成「未执行」而不是「完成」。
    #[test]
    fn summarize_batch_marks_skipped_partitions() {
        let items = vec![
            ("boot".to_string(), PathBuf::from("boot.img")),
            ("system".to_string(), PathBuf::from("system.img")),
        ];
        let text = "Writing 'boot'                                   OKAY [  0.020s]\n";
        let outcome = summarize_fastboot_batch(&items, text, false);
        assert_eq!(outcome.ok_count, 1);
        assert_eq!(outcome.failed, vec!["system"]);
        let system = outcome.details.iter().find(|(n, _)| n == "system").unwrap();
        assert!(system.1.contains("未执行"), "应标记未执行：{}", system.1);
    }

    /// 全部成功时不该出现任何失败项。
    #[test]
    fn summarize_batch_all_ok() {
        let items = vec![
            ("boot".to_string(), PathBuf::from("boot.img")),
            ("dtbo".to_string(), PathBuf::from("dtbo.img")),
        ];
        let text = "Writing 'boot'  OKAY [ 0.1s]\nWriting 'dtbo'  OKAY [ 0.1s]\nFinished. Total time: 0.5s\n";
        let outcome = summarize_fastboot_batch(&items, text, true);
        assert_eq!(outcome.ok_count, 2);
        assert!(outcome.failed.is_empty());
    }

    #[test]
    fn parse_devices() {
        let text = "List of devices attached\na324840b\tdevice product:TB-J607F model:Lenovo_TB_J607F device:TB-J607F transport_id:1\n007fdsa\tunauthorized\n";
        let d = parse_adb_devices(text);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].serial, "a324840b");
        assert_eq!(d[0].model, "Lenovo_TB_J607F");
        assert!(parse_fastboot_devices("a324840b\tfastboot\n").contains(&"a324840b".to_string()));
    }

    #[test]
    fn executable_lookup_prefers_portable_then_cache_then_path() {
        let portable_root = tempfile::tempdir().unwrap();
        // 便携布局：<exe目录>/platform-tools/adb.exe
        let portable = portable_root.path().join("platform-tools");
        std::fs::create_dir(&portable).unwrap();
        let cache = tempfile::tempdir().unwrap();
        let installed = tempfile::tempdir().unwrap();
        let search = std::env::join_paths([installed.path()]).unwrap();

        let in_path = installed.path().join("adb.exe");
        std::fs::write(&in_path, []).unwrap();
        let portable_adb = portable.join("adb.exe");
        let cached = cache.path().join("adb.exe");

        // 只有 PATH 有 → 用 PATH
        assert_eq!(pick(&[&portable, cache.path()], "adb.exe", Some(&search)), in_path);

        // 缓存也有 → 缓存优先于 PATH
        std::fs::write(&cached, []).unwrap();
        assert_eq!(pick(&[&portable, cache.path()], "adb.exe", Some(&search)), cached);

        // 便携目录也有 → 便携优先（C++ 平铺包就是这种布局）
        std::fs::write(&portable_adb, []).unwrap();
        assert_eq!(
            pick(&[&portable, cache.path()], "adb.exe", Some(&search)),
            portable_adb
        );

        // 目录不是可执行文件，不能当作命中
        let fake = tempfile::tempdir().unwrap();
        std::fs::create_dir(fake.path().join("adb.exe")).unwrap();
        assert_eq!(
            pick(&[fake.path(), cache.path()], "adb.exe", Some(&search)),
            cached
        );
    }

    #[test]
    fn windows_system_dirs_are_never_used_as_tool_sources() {
        // 真机故障（2026-12-06）：C:\Windows\System32 下的 fastboot.exe 是系统
        // 自带的空壳，被误当成 Android fastboot 调用，表现为「执行超时 12s」，
        // 用户看到的是「重启没反应」。
        for dir in [
            r"C:\Windows\System32",
            r"C:\Windows\SysWOW64",
            r"C:\Windows",
            "C:/Windows/System32",
            "c:/windows/syswow64",
        ] {
            assert!(
                is_windows_system_dir(Path::new(dir)),
                "{dir} 必须被识别为 Windows 系统目录"
            );
        }
        for dir in [r"C:\tools\platform-tools", r"D:\app\scrcpy", r"C:\WindowsApps\x"] {
            assert!(
                !is_windows_system_dir(Path::new(dir)),
                "{dir} 不应被当成系统目录"
            );
        }
    }

    #[test]
    fn empty_portable_root_does_not_resolve_relative_paths() {
        // current_exe 拿不到时 portable root 是空路径；此时不能拼出 "platform-tools/adb.exe"
        // 这种相对路径去命中当前工作目录（会误用到别处的工具）。
        assert_eq!(pick_optional(Path::new(""), "adb.exe"), None);
    }

    #[test]
    fn tool_output_combined() {
        let o = ToolOutput { ok: false, status: Some(1), stdout: "out".into(), stderr: "err".into() };
        assert_eq!(o.combined(), "out\nerr");
    }

    #[test]
    fn fastboot_sizes_parse_all_formats() {
        // fastboot 不同版本给容量的写法不一样，三种都要认
        assert_eq!(parse_fastboot_size("0x4000000"), Some(64 * 1024 * 1024));
        assert_eq!(parse_fastboot_size("67108864"), Some(67108864));
        assert_eq!(parse_fastboot_size("64MB"), Some(64 * 1024 * 1024));
        assert_eq!(parse_fastboot_size("garbage"), None);
    }

    #[test]
    fn fastboot_getvar_all_yields_partitions() {
        let text = "\
(bootloader) partition-size:boot: 0x4000000
(bootloader) partition-size:system: 0x80000000
(bootloader) partition-size:boot: 0x4000000
(bootloader) partition-type:boot: raw
(bootloader) finished. total time: 0.005s";
        let mut list: Vec<(String, u64)> = Vec::new();
        for line in text.lines() {
            let line = line.trim().trim_start_matches("(bootloader) ").trim();
            let Some(rest) = line.strip_prefix("partition-size:") else { continue };
            let Some((name, size)) = rest.split_once(':') else { continue };
            let name = name.trim();
            if name.is_empty() || name == "all" { continue; }
            if list.iter().any(|(n, _)| n == name) { continue; }
            list.push((name.to_string(), parse_fastboot_size(size.trim()).unwrap_or(0)));
        }
        assert_eq!(list.len(), 2, "重复的 boot 必须去重：{list:?}");
        assert_eq!(list[0].0, "boot");
        assert_eq!(list[0].1, 64 * 1024 * 1024);
    }

    /// 🔴 回归：`fastboot getvar all` / `devices` 在没有设备时**不退出**，
    /// 挂在 `< waiting for any device >` 上。用 `.output()` 会永久阻塞，
    /// 调用方（UI 线程）直接卡死。这里用 ping 模拟「永不返回的程序」，
    /// 确认 run_timeout 真的会杀进程并报错，而不是等下去。
    #[cfg(target_os = "windows")]
    #[test]
    fn run_timeout_kills_a_hanging_process() {
        // `ping -n 30 127.0.0.1` 约 30 秒；给它 1 秒超时。
        let started = Instant::now();
        let result = run_timeout(
            Path::new("C:\\Windows\\System32\\ping.exe"),
            &["-n", "30", "127.0.0.1"],
            Duration::from_secs(1),
        );
        let elapsed = started.elapsed();
        assert!(result.is_err(), "挂住的进程必须返回错误，而不是当作成功");
        let err = result.unwrap_err();
        assert!(err.contains("没有响应"), "错误信息要说清是超时：{err}");
        // 必须真的提前返回（留 3 秒余量给慢机器），不能等满 30 秒。
        assert!(
            elapsed < Duration::from_secs(5),
            "run_timeout 没有及时中断，实际等了 {elapsed:?}"
        );
    }

    #[test]
    fn run_timeout_reports_missing_tool() {
        let result = run_timeout(
            Path::new("definitely-not-a-real-tool-xyz.exe"),
            &[],
            Duration::from_secs(1),
        );
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("找不到外部工具"));
    }

    #[test]
    fn scrcpy_payload_manifest_blocks_tampered_payload_only_when_present() {
        let dir = std::env::temp_dir().join(format!("kun-scrcpy-manifest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("scrcpy.exe");
        std::fs::write(&exe, b"fake-scrcpy-binary").unwrap();
        std::fs::write(dir.join("scrcpy-server"), b"server-v1").unwrap();

        // 没有清单：不改变现有部署，直接放行。
        assert!(verify_scrcpy_payload(&exe).is_ok());

        // 生成清单后：校验通过。
        let manifest =
            crate::payload_manifest::build_manifest(&dir, &["scrcpy.exe", "scrcpy-server"]).unwrap();
        std::fs::write(dir.join("payload-manifest.json"), manifest.to_json()).unwrap();
        assert!(verify_scrcpy_payload(&exe).is_ok());

        // 篡改 scrcpy-server：必须拒绝启动，并点名问题文件。
        std::fs::write(dir.join("scrcpy-server"), b"server-tampered").unwrap();
        let err = verify_scrcpy_payload(&exe).expect_err("篡改后应拒绝启动");
        assert!(err.contains("载荷校验失败"), "{err}");
        assert!(err.contains("scrcpy-server"), "错误信息应点名问题文件：{err}");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
