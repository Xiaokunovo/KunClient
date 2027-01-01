//! 按需云端资源包：platform-tools（adb/fastboot）、scrcpy（投屏）与 rootkit（一键 ROOT 修补工具）。
//!
//! 1.0.25 起三块都不再内嵌进 exe（原先占随包资源约 22 MB），
//! 改为从 `https://kunawa.cn/assets/root/*.kcb2.xz` 下载：
//!   8 段并发下载 → 固定 SHA-256 校验 → KCB2(XZ) 解到暂存目录 → 校验关键文件 →
//!   整体换入 `cache/platform-tools`、`cache/scrcpy` 或 `cache/rootkit`。
//! 下载/校验/解压失败不会破坏已有目录；下载包校验不通过立即删除。
//! 已安装（关键文件齐全）则直接复用缓存，不重复下载；离线环境只要之前装过也能用。

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};

use kun_app::chunked_download::{ChunkedDownloader, DownloadOptions, UreqRangeFetcher};
use kun_app::config::client_config;
use kun_app::config::paths;

use crate::embedded_bundle;

/// ADB / Fastboot 平台工具包（来源：tools.zip 平铺后按 KCB2 XZ 重新压缩，约 3.25 MB）。
const PLATFORM_TOOLS_PATH: &str = "/assets/root/platform-tools.kcb2.xz";
const PLATFORM_TOOLS_SIZE: u64 = 3_407_388;
const PLATFORM_TOOLS_SHA256: &str = "54d95736f35a84cd254a7673d495ceae9c767c0ce84240f23bee904f3cb4ad25";
const PLATFORM_TOOLS_REQUIRED: &[&str] = &[
    "adb.exe",
    "fastboot.exe",
    "AdbWinApi.dll",
    "AdbWinUsbApi.dll",
];

/// 投屏引擎包（来源：scrcpy.zip 摊平后按 KCB2 XZ 重新压缩，约 5.0 MB）。
const SCRCPY_PATH: &str = "/assets/root/scrcpy.kcb2.xz";
const SCRCPY_SIZE: u64 = 5_188_444;
const SCRCPY_SHA256: &str = "129114ac49f39e67675526944b8c437d3f40f5d12856a47d15ebb5b35df467ac";
const SCRCPY_REQUIRED: &[&str] = &["scrcpy.exe", "scrcpy-server"];

/// 一键 ROOT 修补工具包（magiskboot / ksud / kptools / kpimg / 各面具 magiskinit、ksuinit、ko，约 10.9 MB）。
const ROOTKIT_PATH: &str = "/assets/root/rootkit.kcb2.xz";
const ROOTKIT_SIZE: u64 = 11_461_416;
const ROOTKIT_SHA256: &str = "c48642ce4783f11ca06a621e23650b6ad2f01bdb16a4bfaf18f22786852f66ab";
const ROOTKIT_REQUIRED: &[&str] = &[
    "magiskboot.exe",
    "ksud.exe",
    "kptools.exe",
    "kpimg",
    "folkpatch/kpimg",
    "magisk/arm64-v8a/magiskinit",
    "magisk-alpha/arm64-v8a/magiskinit",
    "kernelsu-next/arm64-v8a/ksuinit",
    "sukisu/arm64-v8a/ksuinit",
    "sukisu/arm64-v8a/android17-6.18-kg5_kernelsu.ko",
    "sukisu/arm64-v8a/android17-6.18-kg6_kernelsu.ko",
];

struct AssetSpec {
    slug: &'static str,
    label: &'static str,
    url_path: &'static str,
    size: u64,
    sha256: &'static str,
    required: &'static [&'static str],
}

fn platform_tools_spec() -> AssetSpec {
    AssetSpec {
        slug: "platform-tools",
        label: "ADB / Fastboot 工具",
        url_path: PLATFORM_TOOLS_PATH,
        size: PLATFORM_TOOLS_SIZE,
        sha256: PLATFORM_TOOLS_SHA256,
        required: PLATFORM_TOOLS_REQUIRED,
    }
}

fn rootkit_spec() -> AssetSpec {
    AssetSpec {
        slug: "rootkit",
        label: "一键 ROOT 修补工具",
        url_path: ROOTKIT_PATH,
        size: ROOTKIT_SIZE,
        sha256: ROOTKIT_SHA256,
        required: ROOTKIT_REQUIRED,
    }
}

fn scrcpy_spec() -> AssetSpec {
    AssetSpec {
        slug: "scrcpy",
        label: "投屏组件（scrcpy）",
        url_path: SCRCPY_PATH,
        size: SCRCPY_SIZE,
        sha256: SCRCPY_SHA256,
        required: SCRCPY_REQUIRED,
    }
}

fn has_required(dir: &Path, required: &[&str]) -> bool {
    required.iter().all(|rel| dir.join(rel).is_file())
}

/// 确保 adb / fastboot 平台工具就绪；已安装直接返回缓存目录，否则自动下载安装。
pub fn ensure_platform_tools(log: &mut dyn FnMut(&str)) -> Result<PathBuf, String> {
    ensure_asset(&platform_tools_spec(), log)
}

/// 确保一键 ROOT 修补工具就绪；已安装直接返回缓存目录，否则自动下载安装。
pub fn ensure_rootkit(log: &mut dyn FnMut(&str)) -> Result<PathBuf, String> {
    ensure_asset(&rootkit_spec(), log)
}

/// 确保 scrcpy 投屏组件就绪；已安装直接返回缓存目录，否则自动下载安装。
pub fn ensure_scrcpy(log: &mut dyn FnMut(&str)) -> Result<PathBuf, String> {
    ensure_asset(&scrcpy_spec(), log)
}

fn ensure_asset(spec: &AssetSpec, log: &mut dyn FnMut(&str)) -> Result<PathBuf, String> {
    let final_dir = paths::cache(spec.slug);
    if has_required(&final_dir, spec.required) {
        return Ok(final_dir);
    }
    let base = client_config::server_url();
    let base = base.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(format!("{}：服务器地址为空，无法下载", spec.label));
    }
    let url = format!("{base}{}", spec.url_path);
    let downloads = paths::cache("downloads");
    std::fs::create_dir_all(&downloads)
        .map_err(|e| format!("创建下载目录失败：{e}"))?;
    let archive = downloads.join(format!("{}.kcb2.xz", spec.slug));
    let _ = std::fs::remove_file(&archive);

    log(&format!(
        "首次使用：正在下载{}（约 {:.1} MB，8 段并发）…",
        spec.label,
        spec.size as f64 / 1_048_576.0
    ));
    let user_agent = concat!("KunClient/", env!("CARGO_PKG_VERSION")).to_string();
    let fetcher = UreqRangeFetcher { user_agent: user_agent.clone(), ..Default::default() };
    let options = DownloadOptions {
        parallel: 8,
        min_chunk_bytes: 1024 * 1024,
        user_agent,
    };
    let result = {
        let last_pct = Cell::new(-1i32);
        let log_cell = RefCell::new(&mut *log);
        let mut progress = |done: i64, total: i64| {
            if total <= 0 {
                return;
            }
            let pct = ((done.clamp(0, total) * 100 / total) as i32 / 25) * 25;
            if pct != last_pct.get() {
                last_pct.set(pct);
                let mut out = log_cell.borrow_mut();
                (*out)(&format!("下载{}：{pct}%", spec.label));
            }
        };
        ChunkedDownloader::download_with_total(
            &url,
            &archive,
            &options,
            &fetcher,
            spec.size as i64,
            Some(&progress),
            None,
        )
    };
    if !result.ok {
        let _ = std::fs::remove_file(&archive);
        return Err(format!("下载{}失败：{}", spec.label, result.error));
    }
    let actual = kun_app::update::file_sha256(&archive);
    if !actual.eq_ignore_ascii_case(spec.sha256) {
        let _ = std::fs::remove_file(&archive);
        return Err(format!(
            "{} SHA-256 校验失败（期望 {}，实得 {}），已删除下载包",
            spec.label, spec.sha256, actual
        ));
    }
    log(&format!("{} 校验通过，正在解压安装…", spec.label));

    let bytes = std::fs::read(&archive)
        .map_err(|e| format!("读取下载包失败：{e}"))?;
    let cache_root = paths::cache_root();
    std::fs::create_dir_all(&cache_root).map_err(|e| format!("创建缓存目录失败：{e}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let staging = cache_root.join(format!(".{}-cloud-{}", spec.slug, stamp));
    let _ = std::fs::remove_dir_all(&staging);
    if let Err(e) = embedded_bundle::extract_bytes(&bytes, &staging) {
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_file(&archive);
        return Err(format!("解压{}失败：{e}", spec.label));
    }
    if !has_required(&staging, spec.required) {
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_file(&archive);
        return Err(format!("{}压缩包不完整（缺少关键文件）", spec.label));
    }

    let backup = cache_root.join(format!(".{}-old-{}", spec.slug, stamp));
    let had_old = final_dir.exists();
    if had_old {
        std::fs::rename(&final_dir, &backup).map_err(|e| {
            let _ = std::fs::remove_dir_all(&staging);
            let _ = std::fs::remove_file(&archive);
            format!("备份旧{}失败（请先关闭正在使用该组件的程序）：{e}", spec.label)
        })?;
    }
    if let Err(e) = std::fs::rename(&staging, &final_dir) {
        if had_old {
            let _ = std::fs::rename(&backup, &final_dir);
        }
        let _ = std::fs::remove_dir_all(&staging);
        let _ = std::fs::remove_file(&archive);
        return Err(format!("安装{}失败：{e}", spec.label));
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&backup);
    }
    let _ = std::fs::remove_file(&archive);
    log(&format!("{}已安装：{}", spec.label, final_dir.display()));
    Ok(final_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_file_check_rejects_incomplete_dirs() {
        let dir = std::env::temp_dir().join(format!("kun-cloud-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!has_required(&dir, SCRCPY_REQUIRED));
        std::fs::write(dir.join("scrcpy.exe"), b"x").unwrap();
        std::fs::write(dir.join("scrcpy-server"), b"x").unwrap();
        assert!(has_required(&dir, SCRCPY_REQUIRED));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 真实联网验证云端包下载 + SHA-256 + 解压（默认忽略；手动执行：
    /// `KUN_STATE_ROOT=E:\\flashtool\\tmp\\cloud-test cargo test -p kun-ui cloud_downloads_real_bundles -- --ignored --nocapture`）。
    #[test]
    #[ignore = "network"]
    fn cloud_downloads_real_bundles() {
        let mut lines = Vec::new();
        let mut log = |line: &str| {
            println!("{line}");
            lines.push(line.to_string());
        };
        // 1.0.25：platform-tools 也云端化；真实联网测试三个包都能下载、校验并解出关键文件。
        let pt = ensure_platform_tools(&mut log).expect("platform-tools 云端包下载安装应成功");
        assert!(pt.join("adb.exe").is_file(), "{}", pt.display());
        assert!(pt.join("fastboot.exe").is_file(), "{}", pt.display());
        let sc = ensure_scrcpy(&mut log).expect("scrcpy 云端包下载安装应成功");
        assert!(sc.join("scrcpy.exe").is_file(), "{}", sc.display());
        let rk = ensure_rootkit(&mut log).expect("rootkit 云端包下载安装应成功");
        assert!(rk.join("ksud.exe").is_file(), "{}", rk.display());
        assert!(lines.iter().any(|l| l.contains("SHA-256 校验") || l.contains("校验通过")));
    }
}
