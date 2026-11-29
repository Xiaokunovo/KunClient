//! 真实外部工具调用：adb / fastboot / scrcpy（不是纯逻辑 mock）。
//!
//! 从 `%LOCALAPPDATA%\KunClientState\cache\platform-tools\` 或 PATH 解析可执行文件；
//! Windows 下用 CREATE_NO_WINDOW 隐藏控制台。所有危险动作（刷写/重启）由调用方显式授权。

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone)]
pub struct ToolsPaths {
    pub adb: PathBuf,
    pub fastboot: PathBuf,
    pub scrcpy: Option<PathBuf>,
}

impl ToolsPaths {
    /// 与 C++ PlatformToolsManager 的查找口径一致：缓存目录优先，其次 PATH。
    pub fn detect() -> Self {
        let cached = crate::config::paths::cache("platform-tools");
        let adb = pick(&cached, "adb.exe");
        let fastboot = pick(&cached, "fastboot.exe");
        let scrcpy_dir = crate::config::paths::cache("scrcpy");
        let scrcpy = pick_optional(&scrcpy_dir, "scrcpy.exe")
            .or_else(|| find_in_versioned_subdir(&scrcpy_dir, "scrcpy.exe"))
            .or_else(|| find_in_path("scrcpy.exe"));
        Self { adb, fastboot, scrcpy }
    }

    pub fn adb_exists(&self) -> bool { self.adb.exists() }
    pub fn fastboot_exists(&self) -> bool { self.fastboot.exists() }
}

fn pick(dir: &Path, name: &str) -> PathBuf {
    let local = dir.join(name);
    if local.exists() { local } else { PathBuf::from(name) }
}
fn pick_optional(dir: &Path, name: &str) -> Option<PathBuf> {
    let local = dir.join(name);
    if local.exists() { Some(local) } else { None }
}
fn find_in_versioned_subdir(dir: &Path, name: &str) -> Option<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return None };
    for entry in entries.flatten() {
        let p = entry.path().join(name);
        if p.exists() {
            return Some(p);
        }
    }
    None
}
fn find_in_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join(name))
            .find(|p| p.exists())
    })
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

pub fn run(exe: &Path, args: &[&str]) -> Result<ToolOutput, String> {
    if !exe.exists() && exe.components().count() == 1 {
        return Err(format!("找不到外部工具：{}（请安装 platform-tools / scrcpy）", exe.display()));
    }
    to_output(command(exe, args)?.output())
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
    let out = run(&paths.fastboot, &["devices"])?;
    Ok(parse_fastboot_devices(&out.stdout))
}

/// 危险操作：调用方需自行确认。返回工具原始输出。
pub fn fastboot_flash(paths: &ToolsPaths, partition: &str, image: &Path) -> Result<ToolOutput, String> {
    run(&paths.fastboot, &["flash", partition, &image.to_string_lossy()])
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
    fn tool_output_combined() {
        let o = ToolOutput { ok: false, status: Some(1), stdout: "out".into(), stderr: "err".into() };
        assert_eq!(o.combined(), "out\nerr");
    }
}
