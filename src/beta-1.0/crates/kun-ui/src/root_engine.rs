//! 一键 ROOT 的脱机修补引擎。
//!
//! 能力：
//! - 读设备信息（ADB / Fastboot）：机型、ABI、内核版本（KMI）、槽位、Bootloader 锁状态、是否有 init_boot；
//! - 选镜像：`.img`、含 `boot.img` / `init_boot.img` 的 zip、含 `payload.bin` 的 OTA zip / 直接 `payload.bin`；
//! - 脱机修补（全部调用官方工具，真实检查退出码与产物）：
//!   · Magisk / Magisk Alpha → `magiskboot.exe` + 各自官方 APK 提取的 magiskinit / magisk / init-ld；
//!   · KernelSU → 官方 `ksud.exe boot-patch`（内置 LKM，按设备内核 KMI 注入 ksuinit + kernelsu.ko）；
//!   · KernelSU Next / SukiSU → 同一 `ksud.exe --module <官方 KMI 模块> --init <官方 ksuinit> --arch aarch64`，
//!     模块与 ksuinit 来自各自官方发布（rootkit/kernelsu-next、rootkit/sukisu，仅 arm64-v8a）；
//!   · APatch  → 官方 KernelPatch `kptools.exe` + APatch `kpimg`（需要 boot.img 内核，检查 CONFIG_KALLSYMS）；
//!   · FolkPatch → 同一条 KernelPatch 流程（`kptools.exe`）+ FolkPatch 自带的 `folkpatch/kpimg`（0.14.0，需 CONFIG_KALLSYMS）；
//!     APatch 与 FolkPatch 都要超级密钥：用户在小窗「密钥」里自己设（8~63 位字母+数字），留空则自动生成；
//! - 刷入：ADB 重启进 Bootloader Fastboot（必要时自动切 FastbootD 重试）→ `fastboot flash <boot|init_boot>`；
//! - 开机：等待系统启动完成 → 下载并校验官方面具 APK（站点 assets/root/，失败走 GitHub 镜像）→ `adb install` → 打开面具。
//!
//! 红线：不伪造成功；任何一步失败都保留已生成的修补镜像路径并说明原因。

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use kun_app::chunked_download::{ChunkedDownloader, DownloadOptions, UreqRangeFetcher};
use kun_app::external_tools as tools;
use sha2::{Digest, Sha256};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const ADB_TIMEOUT: Duration = Duration::from_secs(20);
const APK_INSTALL_TIMEOUT: Duration = Duration::from_secs(240);

// ───────────────────────────── 面具 ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootManager {
    Magisk,
    MagiskAlpha,
    KernelSu,
    KernelSuNext,
    SukiSu,
    APatch,
    FolkPatch,
}

impl RootManager {
    /// 全部支持的面具（UI 与测试按此顺序展示）。
    pub const ALL: [RootManager; 7] = [
        Self::Magisk,
        Self::MagiskAlpha,
        Self::APatch,
        Self::FolkPatch,
        Self::KernelSu,
        Self::KernelSuNext,
        Self::SukiSu,
    ];

    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "magisk_alpha" | "magisk-alpha" | "magiskalpha" | "alpha" => Self::MagiskAlpha,
            "kernelsu" | "kernel_su" | "ksu" => Self::KernelSu,
            "kernelsu_next" | "kernelsu-next" | "ksunext" | "ksu_next" | "next" => {
                Self::KernelSuNext
            }
            "sukisu" | "sukisu_ultra" | "sukisu_nova" | "sukisu-ultra" | "sukisu-nova" | "suki" => {
                Self::SukiSu
            }
            "apatch" => Self::APatch,
            "folkpatch" | "folk_patch" | "folk-patch" | "folk" | "fp" => Self::FolkPatch,
            _ => Self::Magisk,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Magisk => "magisk",
            Self::MagiskAlpha => "magisk_alpha",
            Self::KernelSu => "kernelsu",
            Self::KernelSuNext => "kernelsu_next",
            Self::SukiSu => "sukisu",
            Self::APatch => "apatch",
            Self::FolkPatch => "folkpatch",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Magisk => "Magisk",
            Self::MagiskAlpha => "Magisk Alpha",
            Self::KernelSu => "KernelSU",
            Self::KernelSuNext => "KernelSU Next",
            Self::SukiSu => "SukiSU",
            Self::APatch => "APatch",
            Self::FolkPatch => "FolkPatch",
        }
    }

    pub fn version(self) -> &'static str {
        match self {
            Self::Magisk => "v31.1",
            Self::MagiskAlpha => "31100 (Alpha)",
            Self::KernelSu => "v3.3.2 LKM",
            Self::KernelSuNext => "v3.4.2 LKM",
            Self::SukiSu => "Nova v3.0.1",
            Self::APatch => "11307",
            Self::FolkPatch => "115478",
        }
    }

    /// 面具安装包（官方原版），首次使用时下载到本地缓存并按 SHA-256 校验。
    pub fn apk_file(self) -> &'static str {
        match self {
            Self::Magisk => "Magisk-v31.1.apk",
            Self::MagiskAlpha => "Magisk-Alpha-31100.apk",
            Self::KernelSu => "KernelSU_v3.3.2_32767-release.apk",
            Self::KernelSuNext => "KernelSU_Next_v3.4.2_33355-release.apk",
            Self::SukiSu => "SukiSU_Nova_v3.0.1_35203-release.apk",
            Self::APatch => "APatch_11307_6ccd02f_HEAD-release-signed.apk",
            Self::FolkPatch => "FolkPatch_115478_93ffffc9_on_main-release.apk",
        }
    }

    pub fn apk_primary_url(self) -> &'static str {
        match self {
            Self::Magisk => "https://kunawa.cn/assets/root/Magisk-v31.1.apk",
            Self::MagiskAlpha => "https://kunawa.cn/assets/root/Magisk-Alpha-31100.apk",
            Self::KernelSu => "https://kunawa.cn/assets/root/KernelSU_v3.3.2_32767-release.apk",
            Self::KernelSuNext => {
                "https://kunawa.cn/assets/root/KernelSU_Next_v3.4.2_33355-release.apk"
            }
            Self::SukiSu => {
                "https://kunawa.cn/assets/root/SukiSU_Nova_v3.0.1_35203-release.apk"
            }
            Self::APatch => "https://kunawa.cn/assets/root/APatch_11307_6ccd02f_HEAD-release-signed.apk",
            Self::FolkPatch => {
                "https://kunawa.cn/assets/root/FolkPatch_115478_93ffffc9_on_main-release.apk"
            }
        }
    }

    pub fn apk_fallback_url(self) -> &'static str {
        match self {
            Self::Magisk => {
                "https://gh-proxy.com/https://github.com/topjohnwu/Magisk/releases/download/v31.1/Magisk-v31.1.apk"
            }
            Self::MagiskAlpha => {
                "https://gh-proxy.com/https://github.com/vvb2060/Magisk/releases/download/31100/app-release.apk"
            }
            Self::KernelSu => {
                "https://gh-proxy.com/https://github.com/tiann/KernelSU/releases/download/v3.3.2/KernelSU_v3.3.2_32767-release.apk"
            }
            Self::KernelSuNext => {
                "https://gh-proxy.com/https://github.com/KernelSU-Next/KernelSU-Next/releases/download/v3.4.2/KernelSU_Next_v3.4.2_33355-release.apk"
            }
            Self::SukiSu => {
                "https://git.nya.shirkneko.top:20003/shirkneko/SukiSU/releases/download/v3.0.1/SukiSU_Nova_v3.0.1_35203-release.apk"
            }
            Self::APatch => {
                "https://gh-proxy.com/https://github.com/bmax121/APatch/releases/download/11307/APatch_11307_6ccd02f_HEAD-release-signed.apk"
            }
            Self::FolkPatch => {
                "https://gh-proxy.com/https://github.com/LyraVoid/FolkPatch/releases/download/115478/FolkPatch_115478_93ffffc9_on_main-release.apk"
            }
        }
    }

    pub fn apk_sha256(self) -> &'static str {
        match self {
            Self::Magisk => "89cefac0a318afa39fb3880c45c87b036c05bc1ebf02a7a715b7f8d7c26ac6e7",
            Self::MagiskAlpha => "fb613e30f4889d03a88c7352a23a520f94753ed75c3e2b36498e074424691a24",
            Self::KernelSu => "6ec8cf9be90b88328e9298702b43be42c1d12f8843c34dddf8de6bee38115790",
            Self::KernelSuNext => "774a5511f7034a4930e881114e202319cbdc34c5aaaa5c7c6b6d2902364e4c58",
            Self::SukiSu => "e2ef30dff7be55b8e08dcf6c4be02dd6d1596450522d2b2fca357101d0ac1a7f",
            Self::APatch => "ebe74d0c404d438bae4a3195708463ec70e9e4e54450b51a991cc9e735e57be5",
            Self::FolkPatch => "133b5abf92bf894f1cb51e3158e7472a5041080ba8397fa13b3547fc3c4d995d",
        }
    }

    pub fn package(self) -> &'static str {
        match self {
            Self::Magisk => "com.topjohnwu.magisk",
            Self::MagiskAlpha => "io.github.vvb2060.magisk",
            Self::KernelSu => "me.weishu.kernelsu",
            Self::KernelSuNext => "com.rifsxd.ksunext",
            Self::SukiSu => "com.sukisu.nova",
            Self::APatch => "me.bmax.apatch",
            Self::FolkPatch => "me.yuki.folk",
        }
    }

    /// APatch / FolkPatch 改内核永远刷 boot；其余面具都是修补 ramdisk（有 init_boot 刷 init_boot，否则 boot）。
    pub fn patches_kernel(self) -> bool {
        matches!(self, Self::APatch | Self::FolkPatch)
    }

    /// 是否需要用户设置超级密钥（APatch / FolkPatch 都要）。
    pub fn needs_superkey(self) -> bool {
        self.patches_kernel()
    }

    /// 内核修补类面具使用的 kpimg（相对 rootkit 目录）：APatch 用根目录 `kpimg`，FolkPatch 用自带 0.14.0 `folkpatch/kpimg`。
    pub fn kpimg_rel(self) -> &'static str {
        match self {
            Self::FolkPatch => "folkpatch/kpimg",
            _ => "kpimg",
        }
    }

    /// 是否属于 KernelSU 系（需要内核 KMI、用 ksud 注入 ksuinit + kernelsu.ko）。
    pub fn is_ksu_family(self) -> bool {
        matches!(self, Self::KernelSu | Self::KernelSuNext | Self::SukiSu)
    }

    /// 是否需要读取设备内核版本推 KMI。
    pub fn needs_kmi(self) -> bool {
        self.is_ksu_family()
    }

    /// 是否属于 Magisk 系（magiskboot + magiskinit/magisk/init-ld）。
    pub fn is_magisk_family(self) -> bool {
        matches!(self, Self::Magisk | Self::MagiskAlpha)
    }

    /// Magisk 系在 rootkit 下的运行库目录（`magisk` / `magisk-alpha`）。
    pub fn magisk_libs_dir(self) -> Option<&'static str> {
        match self {
            Self::Magisk => Some("magisk"),
            Self::MagiskAlpha => Some("magisk-alpha"),
            _ => None,
        }
    }

    /// KernelSU 系在 rootkit 下的 LKM / ksuinit 目录（经典 KernelSU 用 ksud 内置，不需要）。
    pub fn ksu_assets_dir(self) -> Option<&'static str> {
        match self {
            Self::KernelSuNext => Some("kernelsu-next"),
            Self::SukiSu => Some("sukisu"),
            _ => None,
        }
    }

    /// 是否只提供 arm64-v8a 版本（KernelSU Next / SukiSU 官方仅发布 arm64 LKM 与 APK）。
    pub fn arm64_only(self) -> bool {
        matches!(self, Self::KernelSuNext | Self::SukiSu)
    }
}

// ───────────────────────────── 随包工具 ─────────────────────────────

#[derive(Clone, Debug)]
pub struct RootTools {
    pub dir: PathBuf,
}

impl RootTools {
    /// 找随包修补工具目录：环境变量覆盖 → 单文件展开目录 `cache/rootkit` → 仓库 `rootkit/`（开发运行）。
    pub fn locate() -> Result<Self, String> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(env) = std::env::var("KUN_ROOTKIT_DIR") {
            if !env.trim().is_empty() {
                candidates.push(PathBuf::from(env));
            }
        }
        candidates.push(kun_app::config::paths::cache("rootkit"));
        candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../rootkit"));
        for dir in candidates {
            if dir.join("magiskboot.exe").is_file()
                && dir.join("ksud.exe").is_file()
                && dir.join("kptools.exe").is_file()
                && dir.join("kpimg").is_file()
                && dir.join("folkpatch").join("kpimg").is_file()
                && dir.join("magisk").join("arm64-v8a").join("magiskinit").is_file()
                && dir.join("magisk-alpha").join("arm64-v8a").join("magiskinit").is_file()
                && dir.join("kernelsu-next").join("arm64-v8a").join("ksuinit").is_file()
                && dir.join("sukisu").join("arm64-v8a").join("ksuinit").is_file()
            {
                return Ok(Self { dir });
            }
        }
        Err("找不到随包修补工具（rootkit），请使用完整安装包，或检查资源目录是否被安全软件清理".to_string())
    }

    pub fn file(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }
}

// ───────────────────────────── 进程工具 ─────────────────────────────

fn run_hidden(
    exe: &Path,
    args: &[&str],
    cwd: Option<&Path>,
    timeout: Duration,
) -> Result<tools::ToolOutput, String> {
    let name = exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("工具")
        .to_string();
    if !exe.is_file() {
        return Err(format!("找不到工具：{}（{}）", name, exe.display()));
    }
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 {name} 失败：{e}"))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_reader = stdout_pipe.map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let err_reader = stderr_pipe.map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "{name} 在 {} 秒内没有响应，已终止",
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(e) => return Err(format!("等待 {name} 结束失败：{e}")),
        }
    };
    let stdout = out_reader
        .map(|h| h.join().unwrap_or_default())
        .unwrap_or_default();
    let stderr = err_reader
        .map(|h| h.join().unwrap_or_default())
        .unwrap_or_default();
    Ok(tools::ToolOutput {
        ok: status.success(),
        status: status.code(),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    })
}

fn run_args(
    exe: &Path,
    args: &[String],
    cwd: Option<&Path>,
    timeout: Duration,
) -> Result<tools::ToolOutput, String> {
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run_hidden(exe, &refs, cwd, timeout)
}

fn tail_text(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let start = lines.len().saturating_sub(max_lines);
    let joined = lines[start..].join(" / ");
    let mut out: String = joined.chars().take(260).collect();
    if joined.chars().count() > 260 {
        out.push('…');
    }
    out
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("镜像")
        .to_string()
}

/// 选择镜像后的简短摘要（文件名 · 大小 · 类型），显示在「一键 ROOT」小窗里。
/// 不解大包：zip / payload.bin 只报大小与类型，真正的按分区解包在执行流程里做。
pub fn describe_image_choice(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("所选文件")
        .to_string();
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if let Ok(meta) = inspect_image(path) {
        if meta.kind == ImageKind::VendorBoot {
            return format!("{name} · {} · vendor_boot（不支持，请选 boot / init_boot）", format_size(size));
        }
        return format!(
            "{name} · {} · boot v{} · {} 镜像",
            format_size(size),
            meta.version,
            meta.kind.label()
        );
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "zip" => format!(
            "{name} · {} · OTA/固件压缩包（执行时按设备目标分区解出）",
            format_size(size)
        ),
        "bin" => format!(
            "{name} · {} · payload.bin（执行时按设备目标分区解出）",
            format_size(size)
        ),
        _ => format!(
            "{name} · {} · 未识别为 boot 镜像（执行时会校验并报错）",
            format_size(size)
        ),
    }
}

pub fn format_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

// ───────────────────────────── 镜像解析 ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageKind {
    Boot,
    InitBoot,
    VendorBoot,
}

impl ImageKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Boot => "boot",
            Self::InitBoot => "init_boot",
            Self::VendorBoot => "vendor_boot",
        }
    }
}

#[derive(Clone, Debug)]
pub struct BootImageMeta {
    pub version: u32,
    pub page_size: u32,
    pub kernel_size: u32,
    pub ramdisk_size: u32,
    pub kind: ImageKind,
}

/// 判断 Android boot 镜像头：v3/v4 且 kernel_size = 0 视为 init_boot（ramdisk 单独分区）。
pub fn inspect_image(path: &Path) -> Result<BootImageMeta, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("打开镜像失败：{e}"))?;
    let mut head = [0u8; 64];
    let n = file
        .read(&mut head)
        .map_err(|e| format!("读取镜像头失败：{e}"))?;
    if n >= 8 && &head[..8] == b"VNDRBOOT" {
        return Ok(BootImageMeta {
            version: 0,
            page_size: 4096,
            kernel_size: 0,
            ramdisk_size: 0,
            kind: ImageKind::VendorBoot,
        });
    }
    if n < 44 || &head[..8] != b"ANDROID!" {
        return Err(format!(
            "不是有效的 Android boot / init_boot 镜像（文件头不是 ANDROID!）：{}",
            file_name_of(path)
        ));
    }
    let u32_at = |off: usize| -> u32 {
        u32::from_le_bytes([head[off], head[off + 1], head[off + 2], head[off + 3]])
    };
    let kernel_size = u32_at(8);
    // v0–v2 的头和 v3/v4 不同：v3+ 没有 kernel_addr/ramdisk_addr，ramdisk_size 在偏移 12，
    // os_version 在 16、header_size 在 20、page_size 固定 4096。
    let version = u32_at(40);
    if version > 4 {
        return Err(format!(
            "不支持的 boot 镜像头版本 v{version}（当前仅支持 v0–v4）"
        ));
    }
    let (ramdisk_size, page) = if version >= 3 {
        (u32_at(12), 4096u32)
    } else {
        (u32_at(16), u32_at(36))
    };
    let kind = if version >= 3 && kernel_size == 0 {
        ImageKind::InitBoot
    } else {
        ImageKind::Boot
    };
    Ok(BootImageMeta {
        version,
        page_size: if page == 0 { 4096 } else { page },
        kernel_size,
        ramdisk_size,
        kind,
    })
}

/// 从 payload.bin 里提取一个分区（仅支持完整 OTA；增量包会如实报错）。
fn extract_from_payload(payload: &Path, target: TargetPartition, workdir: &Path) -> Result<PathBuf, String> {
    let out_dir = workdir.join("payload-out");
    let _ = fs::remove_dir_all(&out_dir);
    fs::create_dir_all(&out_dir).map_err(|e| format!("创建临时目录失败：{e}"))?;
    let wanted = vec![target.name().to_string()];
    kun_storage::payload::extract(payload, &out_dir, &wanted, None, None).map_err(|e| {
        format!(
            "从 payload.bin 提取 {} 失败（可能是增量 OTA 包、加密包，或不含该分区）：{}",
            target.name(),
            e.message
        )
    })?;
    let extracted = out_dir.join(format!("{}.img", target.name()));
    if !extracted.is_file() {
        return Err(format!(
            "payload.bin 提取完成后没有找到 {}",
            extracted.file_name().and_then(|n| n.to_str()).unwrap_or("镜像")
        ));
    }
    Ok(extracted)
}

fn copy_zip_entry_to(
    archive: &mut zip::ZipArchive<fs::File>,
    index: usize,
    dest: &Path,
) -> Result<(), String> {
    let mut entry = archive
        .by_index(index)
        .map_err(|e| format!("读取压缩包条目失败：{e}"))?;
    let mut out = fs::File::create(dest).map_err(|e| format!("写入临时文件失败：{e}"))?;
    std::io::copy(&mut entry, &mut out).map_err(|e| format!("解出压缩包条目失败：{e}"))?;
    out.flush().ok();
    Ok(())
}

pub struct StockImage {
    pub path: PathBuf,
    pub meta: BootImageMeta,
    pub source_name: String,
}

/// 把用户选择的镜像（.img / 含镜像的 .zip / 含 payload.bin 的 OTA 包 / payload.bin 本身）
/// 准备到工作目录的 `stock.img`，并校验是目标分区对应的镜像类型。
pub fn prepare_stock_image(
    input: &Path,
    target: TargetPartition,
    workdir: &Path,
    log: &mut dyn FnMut(&str, i32),
) -> Result<StockImage, String> {
    if !input.is_file() {
        return Err(format!("所选镜像不存在：{}", input.display()));
    }
    fs::create_dir_all(workdir).map_err(|e| format!("创建工作目录失败：{e}"))?;
    let stock = workdir.join("stock.img");
    let source_name = file_name_of(input);

    let mut magic = [0u8; 4];
    {
        let mut f = fs::File::open(input).map_err(|e| format!("打开所选文件失败：{e}"))?;
        let n = f.read(&mut magic).map_err(|e| format!("读取所选文件失败：{e}"))?;
        if n < 4 {
            magic = [0; 4];
        }
    }

    let mut payload_tmp: Option<PathBuf> = None;
    if &magic == b"PK\x03\x04" {
        let file = fs::File::open(input).map_err(|e| format!("打开压缩包失败：{e}"))?;
        let mut archive =
            zip::ZipArchive::new(file).map_err(|e| format!("不是有效的 zip 文件：{e}"))?;
        let want_img = format!("{}.img", target.name()).to_ascii_lowercase();
        let mut img_index: Option<usize> = None;
        let mut payload_index: Option<usize> = None;
        for i in 0..archive.len() {
            let Ok(entry) = archive.by_index(i) else { continue };
            if entry.is_dir() {
                continue;
            }
            let base = Path::new(entry.name())
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if base == want_img && img_index.is_none() {
                img_index = Some(i);
            } else if base == "payload.bin" && payload_index.is_none() {
                payload_index = Some(i);
            }
        }
        if let Some(i) = img_index {
            log(&format!("从 zip 解出 {want_img}…"), 2);
            copy_zip_entry_to(&mut archive, i, &stock)?;
        } else if let Some(i) = payload_index {
            let p = workdir.join("payload.bin");
            log("zip 内没有直接镜像，解出 payload.bin…", 2);
            copy_zip_entry_to(&mut archive, i, &p)?;
            payload_tmp = Some(p);
        } else {
            return Err(format!(
                "压缩包里没有找到 {}（只有含 {} 或 payload.bin 的固件包才能脱机修补）",
                want_img,
                want_img
            ));
        }
    } else if &magic == b"CrAU" || input.extension().map(|e| e.eq_ignore_ascii_case("bin")).unwrap_or(false) {
        let p = workdir.join("payload.bin");
        fs::copy(input, &p).map_err(|e| format!("复制 payload.bin 到临时目录失败：{e}"))?;
        payload_tmp = Some(p);
    } else {
        fs::copy(input, &stock).map_err(|e| format!("复制镜像到工作目录失败：{e}"))?;
    }

    if let Some(payload) = payload_tmp {
        log("正在从 payload.bin 提取镜像（只解目标分区，稍等）…", 2);
        let extracted = extract_from_payload(&payload, target, workdir)?;
        if extracted != stock {
            fs::copy(&extracted, &stock).map_err(|e| format!("保存提取出的镜像失败：{e}"))?;
        }
    }

    let meta = inspect_image(&stock)?;
    if meta.kind == ImageKind::VendorBoot {
        return Err("不支持 vendor_boot 镜像：请选择固件里的 boot.img 或 init_boot.img".to_string());
    }
    if meta.kind != target.image_kind() {
        return Err(format!(
            "当前设备应刷 {} 分区，但所选镜像是 {} 镜像；请选择固件里对应的 {}.img",
            target.name(),
            meta.kind.label(),
            target.name()
        ));
    }
    Ok(StockImage {
        path: stock,
        meta,
        source_name,
    })
}

// ───────────────────────────── 设备信息 ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceMode {
    Adb,
    Fastboot,
}

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub mode: DeviceMode,
    pub serial: String,
    pub model: String,
    pub product: String,
    pub android_release: String,
    pub sdk: String,
    pub abi: String,
    pub kernel_release: String,
    pub slot: String,
    pub unlocked: bool,
    pub has_init_boot: bool,
    pub fastboot_userspace: bool,
}

impl DeviceInfo {
    pub fn summary(&self) -> String {
        let mode = match (self.mode, self.fastboot_userspace) {
            (DeviceMode::Adb, _) => "ADB",
            (DeviceMode::Fastboot, true) => "FastbootD",
            (DeviceMode::Fastboot, false) => "Fastboot",
        };
        if self.mode == DeviceMode::Adb {
            format!(
                "{}（{}）· Android {}（SDK {}）· {} · 内核 {} · 槽位 {} · Bootloader 已解锁 · {}",
                self.model,
                self.product,
                self.android_release,
                self.sdk,
                self.abi,
                first_nonempty(&self.kernel_release, "未知"),
                first_nonempty(&self.slot, "无"),
                if self.has_init_boot { "有 init_boot 分区" } else { "无 init_boot 分区" }
            )
        } else {
            format!(
                "{} · 模式 {} · 槽位 {} · Bootloader 已解锁 · {}",
                self.model,
                mode,
                first_nonempty(&self.slot, "无"),
                if self.has_init_boot { "有 init_boot 分区" } else { "无 init_boot 分区" }
            )
        }
    }
}

fn first_nonempty<'a>(s: &'a str, fallback: &'a str) -> &'a str {
    if s.trim().is_empty() { fallback } else { s }
}

fn fastboot_getvar_timeout(paths: &tools::ToolsPaths, name: &str, timeout: Duration) -> String {
    let Ok(out) = run_hidden(&paths.fastboot, &["getvar", name], None, timeout) else {
        return String::new();
    };
    let text = out.combined();
    let prefix = format!("{name}:");
    text.lines()
        .find_map(|l| l.strip_prefix(&prefix).map(str::trim))
        .unwrap_or("")
        .to_string()
}

fn parse_fastboot_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "yes" | "true" | "1" | "unlocked" => Some(true),
        "no" | "false" | "0" | "locked" => Some(false),
        _ => None,
    }
}

fn adb_bootloader_unlocked(paths: &tools::ToolsPaths, serial: &str) -> Result<bool, String> {
    let locked = tools::adb_getprop(paths, serial, "ro.boot.flash.locked").unwrap_or_default();
    let verified =
        tools::adb_getprop(paths, serial, "ro.boot.verifiedbootstate").unwrap_or_default();
    let locked = locked.trim();
    let verified = verified.trim();
    if verified.eq_ignore_ascii_case("orange") || locked == "0" {
        return Ok(true);
    }
    if locked == "1"
        || verified.eq_ignore_ascii_case("green")
        || verified.eq_ignore_ascii_case("yellow")
    {
        return Ok(false);
    }
    Err(format!(
        "无法确认 Bootloader 解锁状态（ro.boot.flash.locked={:?}，verifiedbootstate={:?}）",
        locked, verified
    ))
}

fn adb_has_init_boot(paths: &tools::ToolsPaths, serial: &str) -> bool {
    let script = "if [ -e /dev/block/by-name/init_boot ] || [ -e /dev/block/by-name/init_boot_a ] || [ -e /dev/block/by-name/init_boot_b ]; then echo KU_INITBOOT_YES; else echo KU_INITBOOT_NO; fi";
    tools::adb_shell(paths, serial, script)
        .map(|o| o.stdout.contains("KU_INITBOOT_YES"))
        .unwrap_or(false)
}

/// 发现设备：优先 ADB（系统内），其次 Fastboot；把不可用状态（未授权 / 离线 / 无设备）说清楚。
pub fn discover_device(paths: &tools::ToolsPaths) -> Result<DeviceInfo, String> {
    if !paths.adb_exists() {
        return Err("缺少 adb.exe（随包工具未就绪），请重开客户端或使用完整安装包".to_string());
    }
    let states = tools::adb_device_states(paths);
    let mut adb_serial: Option<String> = None;
    let mut bad_state: Option<(String, String)> = None;
    for (serial, state) in &states {
        if state == "device" {
            adb_serial = Some(serial.clone());
            break;
        }
        bad_state.get_or_insert_with(|| (serial.clone(), state.clone()));
    }

    if let Some(serial) = adb_serial {
        let model = tools::adb_getprop(paths, &serial, "ro.product.model")
            .unwrap_or_default()
            .trim()
            .to_string();
        let product = tools::adb_getprop(paths, &serial, "ro.product.device")
            .unwrap_or_default()
            .trim()
            .to_string();
        let android_release = tools::adb_getprop(paths, &serial, "ro.build.version.release")
            .unwrap_or_default()
            .trim()
            .to_string();
        let sdk = tools::adb_getprop(paths, &serial, "ro.build.version.sdk")
            .unwrap_or_default()
            .trim()
            .to_string();
        let abi = tools::adb_getprop(paths, &serial, "ro.product.cpu.abi")
            .unwrap_or_default()
            .trim()
            .to_string();
        let slot = tools::adb_getprop(paths, &serial, "ro.boot.slot_suffix")
            .unwrap_or_default()
            .trim()
            .to_string();
        let kernel_release = tools::adb_shell(paths, &serial, "uname -r")
            .map(|o| o.stdout.trim().to_string())
            .unwrap_or_default();
        let unlocked = adb_bootloader_unlocked(paths, &serial)?;
        let has_init_boot = adb_has_init_boot(paths, &serial);
        return Ok(DeviceInfo {
            mode: DeviceMode::Adb,
            serial,
            model: first_nonempty(&model, "未知机型").to_string(),
            product,
            android_release: first_nonempty(&android_release, "未知").to_string(),
            sdk,
            abi: first_nonempty(&abi, "arm64-v8a").to_string(),
            kernel_release,
            slot,
            unlocked,
            has_init_boot,
            fastboot_userspace: false,
        });
    }

    if let Some((_serial, state)) = bad_state {
        let reason = match state.as_str() {
            "unauthorized" => "设备未授权 USB 调试：请解锁手机，在「允许 USB 调试」弹窗点「允许」后重试",
            "offline" => "ADB 设备离线：请重新插拔数据线，确认手机已解锁亮屏后再试",
            "recovery" => "设备当前在 Recovery 模式：请先重启进系统并打开 USB 调试",
            "sideload" => "设备当前在 Sideload 模式：请先重启进系统并打开 USB 调试",
            "authorizing" => "USB 调试正在授权中：请在手机上点「允许」后稍等几秒重试",
            _ => "ADB 设备当前不可用：请在手机上确认 USB 调试授权后重试",
        };
        return Err(format!("{reason}（状态：{state}）"));
    }

    // 没有 ADB 设备，试试 Fastboot
    if paths.fastboot_exists() {
        if let Ok(devices) = tools::fastboot_devices(paths) {
            if let Some(serial) = devices.first() {
                let userspace = fastboot_getvar_timeout(paths, "is-userspace", Duration::from_secs(8))
                    .eq_ignore_ascii_case("yes");
                let unlocked_raw = fastboot_getvar_timeout(paths, "unlocked", Duration::from_secs(8));
                let unlocked = parse_fastboot_bool(&unlocked_raw).ok_or_else(|| {
                    format!(
                        "无法确认 Bootloader 解锁状态（fastboot getvar unlocked 返回 {:?}）",
                        unlocked_raw
                    )
                })?;
                let product = fastboot_getvar_timeout(paths, "product", Duration::from_secs(8));
                let slot_raw = fastboot_getvar_timeout(paths, "current-slot", Duration::from_secs(8));
                let slot = match slot_raw.trim() {
                    "a" => "_a".to_string(),
                    "b" => "_b".to_string(),
                    other => other.to_string(),
                };
                let init_boot_size =
                    fastboot_getvar_timeout(paths, "partition-size:init_boot", Duration::from_secs(8));
                let init_boot_slot =
                    fastboot_getvar_timeout(paths, "has-slot:init_boot", Duration::from_secs(8));
                let has_init_boot = !init_boot_size.trim().is_empty()
                    && !init_boot_size.eq_ignore_ascii_case("not found")
                    || init_boot_slot.eq_ignore_ascii_case("yes");
                return Ok(DeviceInfo {
                    mode: DeviceMode::Fastboot,
                    serial: serial.clone(),
                    model: first_nonempty(&product, "未知机型").to_string(),
                    product: product.trim().to_string(),
                    android_release: String::new(),
                    sdk: String::new(),
                    abi: "arm64-v8a".to_string(),
                    kernel_release: String::new(),
                    slot,
                    unlocked,
                    has_init_boot,
                    fastboot_userspace: userspace,
                });
            }
        }
    }

    Err("没有发现设备：请用数据线连接手机，打开 USB 调试并在手机上允许本机调试（或让手机处于 Fastboot 模式）".to_string())
}

// ───────────────────────────── 目标分区 / KMI ─────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetPartition {
    Boot,
    InitBoot,
}

impl TargetPartition {
    pub fn name(self) -> &'static str {
        match self {
            Self::Boot => "boot",
            Self::InitBoot => "init_boot",
        }
    }

    pub fn image_kind(self) -> ImageKind {
        match self {
            Self::Boot => ImageKind::Boot,
            Self::InitBoot => ImageKind::InitBoot,
        }
    }
}

/// 规则：APatch 改的是内核（在 boot 分区）→ 永远刷 boot；
/// Magisk / Magisk Alpha / KernelSU / KernelSU Next / SukiSU 改 ramdisk：设备有 init_boot（Android 13+ GKI）就刷 init_boot，否则刷 boot。
pub fn choose_target(manager: RootManager, dev: &DeviceInfo) -> TargetPartition {
    if manager.patches_kernel() {
        TargetPartition::Boot
    } else if dev.has_init_boot {
        TargetPartition::InitBoot
    } else {
        TargetPartition::Boot
    }
}

/// 同一 Android 大版本内 ABI 又发生断裂的 KMI（SukiSU Nova 按代际拆分 LKM，命名 `<kmi>-kg<代际>`）。
///
/// 规则与 SukiSU 官方 ksud 的 `KMI_GENERATIONS` / `format_kmi` 保持一致：
/// `android17-6.18` 有 kg5 / kg6 两代；内核串带 `android17-5` 取 kg5，带 `android17-6` 或更高取 kg6，
/// 不带代际时取最新 kg6。
const KMI_GENERATIONS: &[(&str, &[u32])] = &[("android17-6.18", &[5, 6])];

fn format_kmi_with_generation(kmi: &str, generation: Option<u32>) -> String {
    let Some((_, generations)) = KMI_GENERATIONS.iter().find(|(name, _)| *name == kmi) else {
        return kmi.to_string();
    };
    let chosen = match generation {
        None => generations.last().copied(),
        Some(g) => generations
            .iter()
            .rev()
            .find(|x| **x <= g)
            .or_else(|| generations.first())
            .copied(),
    };
    match chosen {
        Some(g) => format!("{kmi}-kg{g}"),
        None => kmi.to_string(),
    }
}

/// 从内核版本 + Android 大版本推 KMI（形如 `android14-6.1`；android17-6.18 带代际如 `android17-6.18-kg5`）。
///
/// 优先用 GKI 内核串里的 `-androidNN[-代际]` 标签（最准），没有标签时退回 Android 大版本 + 内核主/次版本。
pub fn kmi_from_kernel(kernel_release: &str, android_release: &str) -> Option<String> {
    let rel = kernel_release.trim();
    let mut parts = rel.split(['.', '-']);
    let major: u32 = parts.next()?.parse().ok()?;
    let minor: u32 = parts.next()?.parse().ok()?;
    let mut android_num: Option<u32> = None;
    let mut generation: Option<u32> = None;
    if let Some(idx) = rel.find("-android") {
        let rest = &rel[idx + "-android".len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(n) = digits.parse::<u32>() {
            if n >= 10 && n <= 30 {
                android_num = Some(n);
                // `6.18.32-android17-5-gxxxx`：紧跟 androidNN 的 `-数字` 是该 KMI 的代际
                let after = &rest[digits.len()..];
                if let Some(after_dash) = after.strip_prefix('-') {
                    let gen_digits: String =
                        after_dash.chars().take_while(|c| c.is_ascii_digit()).collect();
                    if !gen_digits.is_empty() {
                        generation = gen_digits.parse::<u32>().ok();
                    }
                }
            }
        }
    }
    let android_num = android_num.or_else(|| {
        let head = android_release.trim().split('.').next()?;
        head.parse::<u32>().ok().filter(|n| (5..=30).contains(n))
    })?;
    let base = format!("android{android_num}-{major}.{minor}");
    Some(format_kmi_with_generation(&base, generation))
}

fn magisk_abi_dir(abi: &str) -> &'static str {
    let a = abi.trim().to_ascii_lowercase();
    if a.starts_with("armeabi") || a.starts_with("armv7") {
        "armeabi-v7a"
    } else if a.starts_with("x86_64") {
        "x86_64"
    } else {
        "arm64-v8a"
    }
}

// ───────────────────────────── 脱机修补：Magisk ─────────────────────────────

/// Magisk 系脱机修补（Magisk 与 Magisk Alpha 流程一致，仅所用官方运行库不同）。
pub fn patch_magisk(
    tools_root: &RootTools,
    manager: RootManager,
    stock: &Path,
    out: &Path,
    abi: &str,
    workdir: &Path,
    log: &mut dyn FnMut(&str, i32),
) -> Result<(), String> {
    let libs_dir_name = manager
        .magisk_libs_dir()
        .ok_or_else(|| format!("{} 不是 Magisk 系面具", manager.label()))?;
    let mb = tools_root.file("magiskboot.exe");
    let abi_dir = tools_root.dir.join(libs_dir_name).join(magisk_abi_dir(abi));
    for name in ["magiskinit", "magisk", "init-ld"] {
        if !abi_dir.join(name).is_file() {
            return Err(format!(
                "随包缺少 {} 的 {} 运行文件（{name}）",
                manager.label(),
                magisk_abi_dir(abi)
            ));
        }
    }
    fs::create_dir_all(workdir).map_err(|e| format!("创建修补工作目录失败：{e}"))?;
    fs::copy(stock, workdir.join("boot.img")).map_err(|e| format!("复制镜像失败：{e}"))?;

    log("magiskboot：解包镜像…", 2);
    let unpacked = run_hidden(&mb, &["unpack", "boot.img"], Some(workdir), Duration::from_secs(60))?;
    if !unpacked.ok {
        return Err(format!(
            "magiskboot 解包失败（退出码 {:?}）：{}",
            unpacked.status,
            tail_text(&unpacked.combined(), 2)
        ));
    }

    let meta = inspect_image(&workdir.join("boot.img"))?;
    let mut ramdisk: Option<&str> = None;
    for candidate in ["ramdisk.cpio", "vendor_ramdisk/init_boot.cpio", "vendor_ramdisk/ramdisk.cpio"] {
        if workdir.join(candidate).is_file() {
            ramdisk = Some(candidate);
            break;
        }
    }
    let (ramdisk_rel, skip_backup, fresh_ramdisk) = match ramdisk {
        Some(p) => (p.to_string(), false, false),
        None => {
            if meta.version >= 3 {
                return Err(
                    "所选 boot.img 里没有 ramdisk（Android 13+ GKI 应选 init_boot.img；vendor_boot 修补暂不支持）"
                        .to_string(),
                );
            }
            ("ramdisk.cpio".to_string(), true, true)
        }
    };

    if !fresh_ramdisk {
        let tested = run_args(
            &mb,
            &["cpio".into(), ramdisk_rel.clone(), "test".into()],
            Some(workdir),
            Duration::from_secs(30),
        )?;
        match tested.status {
            Some(0) => {
                fs::copy(workdir.join(&ramdisk_rel), workdir.join("ramdisk.cpio.orig"))
                    .map_err(|e| format!("备份原 ramdisk 失败：{e}"))?;
            }
            Some(1) => {
                return Err("所选镜像已经是 Magisk 修补过的镜像；请换用原厂未修补的 stock 镜像".to_string());
            }
            Some(2) => {
                return Err("所选镜像被其他程序修改过，magiskboot 无法处理；请换用原厂未修补的 stock 镜像".to_string());
            }
            other => {
                return Err(format!(
                    "magiskboot 检查 ramdisk 状态失败（退出码 {other:?}）：{}",
                    tail_text(&tested.combined(), 2)
                ));
            }
        }
    }

    for name in ["magiskinit", "magisk", "init-ld"] {
        fs::copy(abi_dir.join(name), workdir.join(name))
            .map_err(|e| format!("复制 {} 运行文件 {name} 失败：{e}", manager.label()))?;
    }
    log(&format!("magiskboot：写入 {} {} 运行文件…", manager.label(), manager.version()), 2);
    for (src, dst) in [("magisk", "magisk.xz"), ("init-ld", "init-ld.xz")] {
        let compressed = run_hidden(
            &mb,
            &["compress=xz", src, dst],
            Some(workdir),
            Duration::from_secs(60),
        )?;
        if !compressed.ok {
            return Err(format!("magiskboot 压缩 {src} 失败：{}", tail_text(&compressed.combined(), 2)));
        }
    }

    let sha_out = run_hidden(&mb, &["sha1", "boot.img"], Some(workdir), Duration::from_secs(30))?;
    let sha1 = if sha_out.ok {
        sha_out
            .stdout
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };
    let mut config = String::from(
        "KEEPVERITY=false\nKEEPFORCEENCRYPT=false\nRECOVERYMODE=false\nVENDORBOOT=false\n",
    );
    if sha1.len() == 40 && sha1.chars().all(|c| c.is_ascii_hexdigit()) {
        config.push_str(&format!("SHA1={sha1}\n"));
    }
    fs::write(workdir.join("config"), config).map_err(|e| format!("写入 Magisk 配置失败：{e}"))?;

    let mut args: Vec<String> = vec![
        "cpio".into(),
        ramdisk_rel.clone(),
        "add 0750 init magiskinit".into(),
        "mkdir 0750 overlay.d".into(),
        "mkdir 0750 overlay.d/sbin".into(),
        "add 0644 overlay.d/sbin/magisk.xz magisk.xz".into(),
        "add 0644 overlay.d/sbin/init-ld.xz init-ld.xz".into(),
        "patch".into(),
    ];
    if !skip_backup {
        args.push("backup ramdisk.cpio.orig".into());
    }
    args.push("mkdir 000 .backup".into());
    args.push("add 000 .backup/.magisk config".into());
    let patched = run_args(&mb, &args, Some(workdir), Duration::from_secs(60))?;
    if !patched.ok {
        return Err(format!(
            "magiskboot 修补 ramdisk 失败（退出码 {:?}）：{}",
            patched.status,
            tail_text(&patched.combined(), 2)
        ));
    }

    // dtb（内核设备树）里如有 fstab / verity 也要一起修补
    for dt in ["dtb", "kernel_dtb", "extra"] {
        if workdir.join(dt).is_file() {
            let test = run_hidden(&mb, &["dtb", dt, "test"], Some(workdir), Duration::from_secs(30))?;
            if !test.ok {
                return Err(format!(
                    "镜像的 {dt} 被旧版 Magisk 修改过，magiskboot 无法处理；请换用原厂镜像"
                ));
            }
            let patch = run_hidden(&mb, &["dtb", dt, "patch"], Some(workdir), Duration::from_secs(30))?;
            if patch.ok {
                log(&format!("magiskboot：已修补 {dt} 里的 fstab"), 2);
            }
        }
    }

    // 内核二进制修补（三星 RKP / defex / PROCA）；都不命中就保留原始 kernel，避免奇怪的机型不开机
    if workdir.join("kernel").is_file() {
        let mut kernel_patched = false;
        let patterns: [(&str, &str); 3] = [
            (
                "49010054011440B93FA00F71E9000054010840B93FA00F7189000054001840B91FA00F7188010054",
                "A1020054011440B93FA00F7140020054010840B93FA00F71E0010054001840B91FA00F7181010054",
            ),
            ("821B8012", "E2FF8F12"),
            ("70726F63615F636F6E66696700", "70726F63615F6D616769736B00"),
        ];
        for (from, to) in patterns {
            let r = run_hidden(&mb, &["hexpatch", "kernel", from, to], Some(workdir), Duration::from_secs(30))?;
            if r.ok {
                kernel_patched = true;
            }
        }
        if kernel_patched {
            log("magiskboot：已修补内核（三星 RKP / defex / PROCA 防护）", 2);
        } else {
            let _ = fs::remove_file(workdir.join("kernel"));
        }
    }

    log("magiskboot：重新打包镜像…", 2);
    let repacked = run_hidden(&mb, &["repack", "boot.img"], Some(workdir), Duration::from_secs(120))?;
    let new_boot = workdir.join("new-boot.img");
    if !repacked.ok || !new_boot.is_file() {
        return Err(format!(
            "magiskboot 重打包失败（退出码 {:?}）：{}",
            repacked.status,
            tail_text(&repacked.combined(), 2)
        ));
    }
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败：{e}"))?;
    }
    fs::copy(&new_boot, out).map_err(|e| format!("保存修补镜像失败：{e}"))?;
    Ok(())
}

// ───────────────────────────── 脱机修补：KernelSU ─────────────────────────────

/// KernelSU 系脱机修补（KernelSU / KernelSU Next / SukiSU）。
///
/// 三者共用官方 `ksud boot-patch` 的 ramdisk 注入逻辑（`init`←ksuinit、`init.real`←原 init、`kernelsu.ko`←LKM）；
/// 区别只在 LKM 与 ksuinit 的来源：
/// - KernelSU：ksud 内置；
/// - KernelSU Next / SukiSU：显式传 `--module`（`{kmi}_kernelsu.ko`，android17-6.18 按代际为 kg5 / kg6）与 `--init`（各自官方 ksuinit），`--arch aarch64`。
pub fn patch_kernelsu(
    tools_root: &RootTools,
    manager: RootManager,
    stock: &Path,
    out: &Path,
    kmi: &str,
    abi: &str,
    workdir: &Path,
    log: &mut dyn FnMut(&str, i32),
) -> Result<(), String> {
    if !manager.is_ksu_family() {
        return Err(format!("{} 不是 KernelSU 系面具", manager.label()));
    }
    let mut module_file: Option<PathBuf> = None;
    let mut init_file: Option<PathBuf> = None;
    if let Some(assets_dir) = manager.ksu_assets_dir() {
        if !abi.trim().to_ascii_lowercase().starts_with("arm64") {
            return Err(format!(
                "{} 目前仅提供 arm64-v8a 版本（当前设备 ABI：{}）；请改用 Magisk / Magisk Alpha / KernelSU / APatch",
                manager.label(),
                if abi.trim().is_empty() { "未知" } else { abi }
            ));
        }
        let dir = tools_root.dir.join(assets_dir).join("arm64-v8a");
        let init = dir.join("ksuinit");
        let module = dir.join(format!("{kmi}_kernelsu.ko"));
        if !init.is_file() || !module.is_file() {
            return Err(format!(
                "{} 没有适配当前内核 KMI（{kmi}）的 LKM（仅支持 android12-5.10 / android13-5.10 / android13-5.15 / android14-5.15 / android14-6.1 / android15-6.6 / android16-6.12 / android17-6.18 kg5·kg6 的 arm64 设备）；请改用 Magisk / KernelSU / APatch",
                manager.label()
            ));
        }
        module_file = Some(module);
        init_file = Some(init);
    }
    let ksud = tools_root.file("ksud.exe");
    fs::create_dir_all(workdir).map_err(|e| format!("创建修补工作目录失败：{e}"))?;
    let stock_in = workdir.join("stock.img");
    fs::copy(stock, &stock_in).map_err(|e| format!("复制镜像失败：{e}"))?;
    let wd_str = workdir.to_string_lossy().to_string();
    let stock_str = stock_in.to_string_lossy().to_string();

    log(
        &format!(
            "ksud boot-patch：按 KMI {kmi} 注入 {} LKM…",
            manager.label()
        ),
        2,
    );
    let mut args: Vec<String> = vec![
        "boot-patch".into(),
        "-b".into(),
        stock_str,
        "-o".into(),
        wd_str,
        "--kmi".into(),
        kmi.to_string(),
        "--out-name".into(),
        "patched.img".into(),
    ];
    if let Some(module) = &module_file {
        args.push("--module".into());
        args.push(module.to_string_lossy().to_string());
    }
    if let Some(init) = &init_file {
        args.push("--init".into());
        args.push(init.to_string_lossy().to_string());
    }
    if module_file.is_some() {
        args.push("--arch".into());
        args.push("aarch64".into());
    }
    let result = run_args(&ksud, &args, Some(workdir), Duration::from_secs(120))?;
    let combined = result.combined();
    for line in combined.lines() {
        let t = line.trim();
        if t.starts_with("- ") {
            log(&format!("ksud：{}", t.trim_start_matches("- ")), 2);
        }
    }
    if !result.ok {
        let c = combined.to_ascii_lowercase();
        if c.contains("asset not found") || c.contains("failed to load") {
            return Err(format!(
                "{} 没有适配当前内核 KMI（{kmi}）的 LKM；请改用 Magisk 或其他面具",
                manager.label()
            ));
        }
        if c.contains("no kernel found") {
            return Err(format!(
                "所选镜像里没有内核，{} 无法识别 KMI；请确认选择了正确的镜像",
                manager.label()
            ));
        }
        return Err(format!(
            "{} 脱机修补失败（退出码 {:?}）：{}",
            manager.label(),
            result.status,
            tail_text(&combined, 3)
        ));
    }
    let patched = workdir.join("patched.img");
    if !patched.is_file() || fs::metadata(&patched).map(|m| m.len()).unwrap_or(0) == 0 {
        return Err("ksud 返回成功但没有生成 patched.img".to_string());
    }
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败：{e}"))?;
    }
    fs::copy(&patched, out).map_err(|e| format!("保存修补镜像失败：{e}"))?;
    Ok(())
}

// ───────────────────────────── 脱机修补：APatch（KernelPatch） ─────────────────────────────

pub fn generate_superkey() -> String {
    const CHARS: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x5eed);
    let pid = std::process::id() as u64;
    let mut state = (nanos ^ (pid << 32) ^ 0x9E37_79B9_7F4A_7C15) | 1;
    // 生成的密钥必须同时含字母和数字（满足 validate_superkey / APatch 的强密码要求），否则重抽。
    loop {
        let mut out = String::with_capacity(10);
        let mut s = state;
        for _ in 0..10 {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            out.push(CHARS[(s as usize) % CHARS.len()] as char);
        }
        state = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407) | 1;
        if out.bytes().any(|b| b.is_ascii_alphabetic()) && out.bytes().any(|b| b.is_ascii_digit()) {
            return out;
        }
    }
}

/// 校验用户设置的超级密钥（APatch / FolkPatch 共用）：8~63 位，只能包含英文字母和数字，且必须同时有字母和数字。
pub fn validate_superkey(key: &str) -> Result<(), String> {
    let k = key.trim();
    let n = k.chars().count();
    if !(8..=63).contains(&n) {
        return Err(format!("超级密钥长度需为 8~63 位（当前 {n} 位）"));
    }
    if !k.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err("超级密钥只能包含英文字母和数字（不能有空格或特殊符号）".to_string());
    }
    if !k.chars().any(|c| c.is_ascii_alphabetic()) || !k.chars().any(|c| c.is_ascii_digit()) {
        return Err("超级密钥需同时包含字母和数字".to_string());
    }
    const WEAK: &[&str] = &[
        "12345678",
        "123456789",
        "1234567890",
        "87654321",
        "password",
        "password1",
        "qwerty123",
        "abc12345",
        "a1234567",
        "admin123",
        "apatch123",
        "test1234",
    ];
    if WEAK.contains(&k.to_ascii_lowercase().as_str()) {
        return Err("超级密钥太弱（如 12345678 / password 这类很容易被猜到），请换一个".to_string());
    }
    Ok(())
}

pub fn patch_apatch(
    tools_root: &RootTools,
    stock: &Path,
    out: &Path,
    superkey: &str,
    workdir: &Path,
    log: &mut dyn FnMut(&str, i32),
) -> Result<(), String> {
    patch_kernelpatch(
        "APatch",
        RootManager::APatch.kpimg_rel(),
        tools_root,
        stock,
        out,
        superkey,
        workdir,
        log,
    )
}

/// FolkPatch（基于 KernelPatch 的 APatch 分支）脱机修补：流程与 APatch 相同，使用 FolkPatch 自带的 kpimg。
pub fn patch_folkpatch(
    tools_root: &RootTools,
    stock: &Path,
    out: &Path,
    superkey: &str,
    workdir: &Path,
    log: &mut dyn FnMut(&str, i32),
) -> Result<(), String> {
    patch_kernelpatch(
        "FolkPatch",
        RootManager::FolkPatch.kpimg_rel(),
        tools_root,
        stock,
        out,
        superkey,
        workdir,
        log,
    )
}

#[allow(clippy::too_many_arguments)]
fn patch_kernelpatch(
    label: &str,
    kpimg_rel: &str,
    tools_root: &RootTools,
    stock: &Path,
    out: &Path,
    superkey: &str,
    workdir: &Path,
    log: &mut dyn FnMut(&str, i32),
) -> Result<(), String> {
    let kp = tools_root.file("kptools.exe");
    let kpimg = tools_root.file(kpimg_rel);
    if !kpimg.is_file() {
        return Err(format!("随包缺少 {label} 的 kpimg"));
    }
    fs::create_dir_all(workdir).map_err(|e| format!("创建修补工作目录失败：{e}"))?;
    let boot = workdir.join("boot.img");
    fs::copy(stock, &boot).map_err(|e| format!("复制镜像失败：{e}"))?;
    fs::copy(&kpimg, workdir.join("kpimg")).map_err(|e| format!("复制 kpimg 失败：{e}"))?;
    let boot_str = boot.to_string_lossy().to_string();

    log("kptools：解包 boot.img 内核…", 2);
    let unpacked = run_args(
        &kp,
        &["unpack".into(), boot_str.clone()],
        Some(workdir),
        Duration::from_secs(60),
    )?;
    let kernel = workdir.join("kernel");
    if !unpacked.ok || !kernel.is_file() {
        return Err(format!(
            "kptools 解包内核失败（退出码 {:?}）：{}",
            unpacked.status,
            tail_text(&unpacked.combined(), 2)
        ));
    }

    let kernel_str = kernel.to_string_lossy().to_string();
    let cfg = run_args(
        &kp,
        &["-i".into(), kernel_str.clone(), "-f".into()],
        Some(workdir),
        Duration::from_secs(30),
    )?;
    let cfg_out = cfg.combined();
    if !cfg_out.contains("CONFIG_KALLSYMS=y") {
        if cfg_out.contains("Cannot find kernel config blob") {
            return Err(format!(
                "内核没有提供配置信息（CONFIG_IKCONFIG 未开启），无法确认 CONFIG_KALLSYMS=y，{label} 无法安全修补；请改用 Magisk 或 KernelSU"
            ));
        }
        return Err(format!(
            "该内核未启用 CONFIG_KALLSYMS=y，{label} 无法修补；请改用 Magisk 或 KernelSU"
        ));
    }
    let kallsyms_all = cfg_out.contains("CONFIG_KALLSYMS_ALL=y");

    let kernel_ori = workdir.join("kernel.ori");
    fs::rename(&kernel, &kernel_ori).map_err(|e| format!("重命名内核文件失败：{e}"))?;
    let kernel_ori_str = kernel_ori.to_string_lossy().to_string();
    log("kptools：把 kpimg 注入内核并写入超级密钥…", 2);
    let patched = run_args(
        &kp,
        &[
            "-p".into(),
            "-i".into(),
            kernel_ori_str,
            "-S".into(),
            superkey.to_string(),
            "-k".into(),
            "kpimg".into(),
            "-o".into(),
            kernel_str.clone(),
        ],
        Some(workdir),
        Duration::from_secs(120),
    )?;
    if !patched.ok || !kernel.is_file() {
        return Err(format!(
            "kptools 修补内核失败（退出码 {:?}）：{}",
            patched.status,
            tail_text(&patched.combined(), 3)
        ));
    }
    if !kallsyms_all {
        log(&format!("提示：内核未开启 CONFIG_KALLSYMS_ALL，部分机型可能无法开机（{label} 官方同样提示）"), 2);
    }

    log("kptools：重新打包 boot.img…", 2);
    let repacked = run_args(
        &kp,
        &["repack".into(), boot_str],
        Some(workdir),
        Duration::from_secs(60),
    )?;
    let new_boot = workdir.join("new-boot.img");
    if !repacked.ok || !new_boot.is_file() {
        return Err(format!(
            "kptools 重打包失败（退出码 {:?}）：{}",
            repacked.status,
            tail_text(&repacked.combined(), 2)
        ));
    }
    if let Some(parent) = out.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建输出目录失败：{e}"))?;
    }
    fs::copy(&new_boot, out).map_err(|e| format!("保存修补镜像失败：{e}"))?;
    Ok(())
}

/// 修补产物基本校验：存在、非空、文件头仍是 ANDROID!；Magisk / KernelSU 再用 magiskboot 解包确认标记。
pub fn verify_patched(
    tools_root: &RootTools,
    manager: RootManager,
    patched: &Path,
    verify_dir: &Path,
    log: &mut dyn FnMut(&str, i32),
) -> Result<(), String> {
    let meta = inspect_image(patched).map_err(|e| format!("修补产物不是合法 boot 镜像：{e}"))?;
    if meta.kind == ImageKind::VendorBoot {
        return Err("修补产物异常：变成了 vendor_boot".to_string());
    }
    if manager.is_magisk_family() || manager.is_ksu_family() {
        let mb = tools_root.file("magiskboot.exe");
        fs::create_dir_all(verify_dir).map_err(|e| format!("创建校验目录失败：{e}"))?;
        let img = verify_dir.join("check.img");
        fs::copy(patched, &img).map_err(|e| format!("复制修补产物校验失败：{e}"))?;
        let unpacked = run_hidden(&mb, &["unpack", "check.img"], Some(verify_dir), Duration::from_secs(60))?;
        if !unpacked.ok {
            return Err(format!(
                "修补产物无法再次解包：{}",
                tail_text(&unpacked.combined(), 2)
            ));
        }
        let archive = verify_dir.join("ramdisk.cpio");
        if !archive.is_file() {
            return Err("修补产物里没有 ramdisk".to_string());
        }
        if manager.is_magisk_family() {
            let tested = run_hidden(&mb, &["cpio", "ramdisk.cpio", "test"], Some(verify_dir), Duration::from_secs(30))?;
            if tested.status != Some(1) {
                return Err(format!(
                    "修补产物校验失败：未检测到 {} 修补标记（状态 {:?}）",
                    manager.label(),
                    tested.status
                ));
            }
            log(
                &format!("校验通过：修补后的 ramdisk 带 {} 修补标记", manager.label()),
                2,
            );
        } else {
            let listed = run_hidden(&mb, &["cpio", "ramdisk.cpio", "ls"], Some(verify_dir), Duration::from_secs(30))?;
            let text = listed.combined();
            if !text.contains("kernelsu.ko") || !text.contains("init.real") {
                return Err(format!(
                    "修补产物校验失败：ramdisk 里没有 kernelsu.ko / init.real（{}）",
                    manager.label()
                ));
            }
            if let Some(assets_dir) = manager.ksu_assets_dir() {
                let expected = tools_root.dir.join(assets_dir).join("arm64-v8a").join("ksuinit");
                let want = fs::read(&expected).map_err(|e| format!("读取 {} ksuinit 失败：{e}", manager.label()))?;
                let out_name = "init.out";
                let _ = fs::remove_file(verify_dir.join(out_name));
                let extracted = run_hidden(
                    &mb,
                    &["cpio", "ramdisk.cpio", &format!("extract init {out_name}")],
                    Some(verify_dir),
                    Duration::from_secs(30),
                )?;
                let got = fs::read(verify_dir.join(out_name)).unwrap_or_default();
                if !extracted.ok || got.is_empty() {
                    return Err(format!(
                        "修补产物校验失败：无法从 ramdisk 取出 init（{}）",
                        manager.label()
                    ));
                }
                if got != want {
                    return Err(format!(
                        "修补产物校验失败：ramdisk 里的 init 与官方 {} ksuinit 不一致（{} 字节 vs {} 字节）",
                        manager.label(),
                        got.len(),
                        want.len()
                    ));
                }
                log(
                    &format!(
                        "校验通过：ramdisk 内含 kernelsu.ko、init.real，且 init 为官方 {} ksuinit（{} 字节）",
                        manager.label(),
                        want.len()
                    ),
                    2,
                );
            } else {
                log("校验通过：修补后的 ramdisk 含 kernelsu.ko 与 init.real", 2);
            }
        }
    }
    Ok(())
}

// ───────────────────────────── 刷入 / 开机 / 装面具 ─────────────────────────────

/// 一键 ROOT 的刷入方式：用户在小窗里选 fb 或 fbd，不再强行走「Bootloader 失败自动切 FastbootD」。
///   · fb  = Bootloader Fastboot（fastboot 模式）
///   · fbd = FastbootD（fastbootd 用户态，部分机型 / init_boot 等分区要求）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlashMode {
    Fastboot,
    FastbootD,
}

impl FlashMode {
    /// 解析小窗传来的 id："fb" / "fbd"；空串或未知值一律按 fb。
    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "fbd" | "fastbootd" | "fastboot_d" | "fastboot-d" => Self::FastbootD,
            _ => Self::Fastboot,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Fastboot => "fb",
            Self::FastbootD => "fbd",
        }
    }

    /// 结论行用的完整标签（带 fb / fbd 短名，用户一眼对上小窗里的选项）
    pub fn label(self) -> &'static str {
        match self {
            Self::Fastboot => "Fastboot（fb）",
            Self::FastbootD => "FastbootD（fbd）",
        }
    }

    /// 与旧文案一致的短名（"Fastboot" / "FastbootD"）
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Fastboot => "Fastboot",
            Self::FastbootD => "FastbootD",
        }
    }

    /// 是否要在 fastbootd 用户态里刷（getvar is-userspace = yes）
    pub fn userspace(self) -> bool {
        self == Self::FastbootD
    }
}

/// 等设备在 `fastboot devices` 里出现，并确认它在期望的 fastboot 形态：
///   · want_userspace = false → Bootloader Fastboot（is-userspace=no）
///   · want_userspace = true  → FastbootD（is-userspace=yes）
/// 期间如果设备落在「另一种」fastboot 形态（比如重启后进了 Bootloader 而不是 FastbootD），
/// 只自动切一次：发 `fastboot reboot fastboot` / `fastboot reboot bootloader` 再继续等。
fn wait_for_fastboot_mode(
    paths: &tools::ToolsPaths,
    want_userspace: bool,
    timeout: Duration,
    log: &mut dyn FnMut(&str, i32),
) -> Result<String, String> {
    let start = Instant::now();
    let mut last_note = Instant::now();
    let mut switched = false;
    let target_name = if want_userspace { "FastbootD" } else { "Fastboot" };
    loop {
        if let Ok(devices) = tools::fastboot_devices(paths) {
            if let Some(serial) = devices.first() {
                let userspace = fastboot_getvar_timeout(paths, "is-userspace", Duration::from_secs(6))
                    .eq_ignore_ascii_case("yes");
                if userspace == want_userspace {
                    return Ok(serial.clone());
                }
                if !switched {
                    switched = true;
                    let sub = if want_userspace { "fastboot" } else { "bootloader" };
                    log(
                        &format!(
                            "设备当前在 {}，自动切换：fastboot reboot {}…",
                            if userspace { "FastbootD" } else { "Bootloader" },
                            sub
                        ),
                        2,
                    );
                    if let Ok(out) =
                        run_hidden(&paths.fastboot, &["reboot", sub], None, Duration::from_secs(20))
                    {
                        if !out.ok {
                            log(&format!("切换命令返回：{}", tail_text(&out.combined(), 2)), 3);
                        }
                    }
                    continue;
                }
            }
        }
        if last_note.elapsed() >= Duration::from_secs(15) {
            log(
                &format!(
                    "等待设备进入 {}…（已等 {} 秒）",
                    target_name,
                    start.elapsed().as_secs()
                ),
                2,
            );
            last_note = Instant::now();
        }
        if start.elapsed() >= timeout {
            return Err(format!(
                "等待 {} 秒仍未进入 {} 模式：请检查数据线 / 驱动，或手动重启到 {} 后再试",
                timeout.as_secs(),
                target_name,
                target_name
            ));
        }
        std::thread::sleep(Duration::from_millis(800));
    }
}

fn try_flash(
    paths: &tools::ToolsPaths,
    target: TargetPartition,
    image: &Path,
    log: &mut dyn FnMut(&str, i32),
) -> Result<bool, String> {
    let out = tools::fastboot_flash(paths, target.name(), image)
        .map_err(|e| format!("执行 fastboot flash 失败：{e}"))?;
    let text = out.combined();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let lower = line.to_ascii_lowercase();
        if line.contains("Sending")
            || line.contains("Writing")
            || line.contains("Finished")
            || line.contains("OKAY")
            || line.contains("FAILED")
            || lower.contains("error")
            || lower.contains("fastboot:")
        {
            log(&format!("fastboot：{line}"), if line.contains("FAILED") || lower.contains("error") { 3 } else { 2 });
        }
    }
    let ok = out.ok && !text.contains("FAILED");
    if ok {
        return Ok(true);
    }
    log(&format!("fastboot 刷入失败：{}", tail_text(&text, 2)), 3);
    Ok(false)
}

/// 按用户在小窗里选的刷入方式（fb / fbd）把修补后的镜像刷进目标分区：
///   · fb  → 重启进 Bootloader Fastboot（adb reboot bootloader / fastboot reboot bootloader）；
///   · fbd → 重启进 FastbootD 用户态（adb reboot fastboot / fastboot reboot fastboot）。
/// 严格按所选方式刷，失败不会偷偷改走另一种方式 —— 用户选了 fbd 就只在 fastbootd 里刷，
/// 选 fb 刷失败就在错误里提示改选 fbd 再试。返回实际刷入所用的模式短名（"Fastboot" / "FastbootD"）。
pub fn flash_patched(
    paths: &tools::ToolsPaths,
    dev: &DeviceInfo,
    target: TargetPartition,
    image: &Path,
    flash_mode: FlashMode,
    log: &mut dyn FnMut(&str, i32),
) -> Result<String, String> {
    if !paths.fastboot_exists() {
        return Err("缺少 fastboot.exe（随包工具未就绪）".to_string());
    }
    let want_userspace = flash_mode.userspace();
    let mode_name = flash_mode.short_label();
    match dev.mode {
        DeviceMode::Adb => {
            if want_userspace {
                log("通过 ADB 重启到 FastbootD（adb reboot fastboot）…", 2);
                let out = tools::adb_reboot(paths, &dev.serial, tools::AdbRebootMode::Fastboot)
                    .map_err(|e| format!("adb reboot fastboot 失败：{e}"))?;
                if !out.ok {
                    log(
                        &format!("adb reboot fastboot 失败：{}", tail_text(&out.combined(), 2)),
                        3,
                    );
                    // 部分老机型 / ROM 不支持 adb reboot fastboot：先进 Bootloader，再 fastboot reboot fastboot
                    log(
                        "改走 Bootloader → FastbootD：adb reboot bootloader 后 fastboot reboot fastboot…",
                        2,
                    );
                    let out2 = tools::adb_reboot(paths, &dev.serial, tools::AdbRebootMode::Bootloader)
                        .map_err(|e| format!("adb reboot bootloader 失败：{e}"))?;
                    if !out2.ok {
                        return Err(format!(
                            "adb reboot bootloader 失败：{}",
                            tail_text(&out2.combined(), 2)
                        ));
                    }
                }
            } else {
                log("通过 ADB 重启到 Bootloader（Fastboot）…", 2);
                let out = tools::adb_reboot(paths, &dev.serial, tools::AdbRebootMode::Bootloader)
                    .map_err(|e| format!("adb reboot bootloader 失败：{e}"))?;
                if !out.ok {
                    return Err(format!(
                        "adb reboot bootloader 失败：{}",
                        tail_text(&out.combined(), 2)
                    ));
                }
            }
            log(&format!("等待设备进入 {}（最长 45 秒）…", mode_name), 2);
            let serial = wait_for_fastboot_mode(paths, want_userspace, Duration::from_secs(45), log)?;
            log(&format!("已进入 {}（{serial}）", mode_name), 2);
        }
        DeviceMode::Fastboot => {
            if dev.fastboot_userspace == want_userspace {
                log(&format!("设备已在 {} 模式（{}）", mode_name, dev.serial), 2);
            } else {
                let sub = if want_userspace { "fastboot" } else { "bootloader" };
                log(
                    &format!(
                        "设备当前在 {}，正在切换到 {}（fastboot reboot {}）…",
                        if dev.fastboot_userspace { "FastbootD" } else { "Bootloader" },
                        mode_name,
                        sub
                    ),
                    2,
                );
                if let Ok(out) =
                    run_hidden(&paths.fastboot, &["reboot", sub], None, Duration::from_secs(20))
                {
                    if !out.ok {
                        log(&format!("切换命令返回：{}", tail_text(&out.combined(), 2)), 3);
                    }
                }
                let serial = wait_for_fastboot_mode(paths, want_userspace, Duration::from_secs(45), log)?;
                log(&format!("已进入 {}（{serial}）", mode_name), 2);
            }
        }
    }

    log(
        &format!(
            "fastboot flash {} {}（{}）…",
            target.name(),
            file_name_of(image),
            flash_mode.label()
        ),
        2,
    );
    if try_flash(paths, target, image, log)? {
        return Ok(mode_name.to_string());
    }
    let other = if want_userspace { "Fastboot（fb）" } else { "FastbootD（fbd）" };
    Err(format!(
        "{} 刷入 {} 失败（请确认镜像与机型匹配、Bootloader 已解锁；也可以在小窗改选 {} 再试）",
        flash_mode.label(),
        target.name(),
        other
    ))
}

fn wait_for_adb_device(
    paths: &tools::ToolsPaths,
    prefer_serial: &str,
    timeout: Duration,
    log: &mut dyn FnMut(&str, i32),
) -> Result<String, String> {
    let start = Instant::now();
    let mut last_note = Instant::now();
    loop {
        let states = tools::adb_device_states(paths);
        if let Some((serial, _)) = states.iter().find(|(s, st)| st == "device" && s == prefer_serial) {
            return Ok(serial.clone());
        }
        if let Some((serial, _state)) = states.iter().find(|(_, st)| st == "device") {
            return Ok(serial.clone());
        }
        if states.iter().any(|(_, st)| st == "unauthorized") {
            return Err("手机已开机但 USB 调试未授权：请在手机上点「允许 USB 调试」后重试".to_string());
        }
        if last_note.elapsed() >= Duration::from_secs(15) {
            log(&format!("等待手机开机并连上 ADB…（已等 {} 秒）", start.elapsed().as_secs()), 2);
            last_note = Instant::now();
        }
        if start.elapsed() >= timeout {
            return Err(format!(
                "等待 {} 秒手机仍未开机并连上 ADB：请解锁屏幕查看是否卡在开机画面，确认 USB 调试已开启",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(1000));
    }
}

fn wait_boot_completed(
    paths: &tools::ToolsPaths,
    serial: &str,
    timeout: Duration,
    log: &mut dyn FnMut(&str, i32),
) -> Result<(), String> {
    let start = Instant::now();
    let mut last_note = Instant::now();
    loop {
        let out = run_hidden(
            &paths.adb,
            &["-s", serial, "shell", "getprop", "sys.boot_completed"],
            None,
            Duration::from_secs(8),
        );
        if let Ok(o) = out {
            if o.ok && o.stdout.trim() == "1" {
                return Ok(());
            }
        }
        if last_note.elapsed() >= Duration::from_secs(15) {
            log(&format!("等待系统启动完成…（已等 {} 秒）", start.elapsed().as_secs()), 2);
            last_note = Instant::now();
        }
        if start.elapsed() >= timeout {
            return Err(format!(
                "等待 {} 秒系统仍未启动完成（sys.boot_completed 不为 1）：请查看手机屏幕是否卡开机 / 报错，必要时长按电源键重启",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(1200));
    }
}

/// 刷入完成后的 `fastboot reboot`（回到系统）。
pub fn fastboot_reboot(paths: &tools::ToolsPaths) -> Result<(), String> {
    let out = run_hidden(&paths.fastboot, &["reboot"], None, Duration::from_secs(20))?;
    if out.ok {
        Ok(())
    } else {
        Err(tail_text(&out.combined(), 2))
    }
}

/// 刷入失败后尽量把手机重启回系统，不把用户留在 Fastboot（忽略失败）。
pub fn reboot_to_system_best_effort(paths: &tools::ToolsPaths) {
    if tools::fastboot_devices(paths)
        .map(|d| !d.is_empty())
        .unwrap_or(false)
    {
        let _ = run_hidden(&paths.fastboot, &["reboot"], None, Duration::from_secs(15));
    }
}

/// 刷入后等待手机重新开机：先等 ADB 上线，再等 `sys.boot_completed = 1`。
pub fn wait_system_boot(
    paths: &tools::ToolsPaths,
    prefer_serial: &str,
    log: &mut dyn FnMut(&str, i32),
) -> Result<String, String> {
    let serial = wait_for_adb_device(paths, prefer_serial, Duration::from_secs(180), log)?;
    wait_boot_completed(paths, &serial, Duration::from_secs(180), log)?;
    Ok(serial)
}

fn file_sha256(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("读取文件失败：{e}"))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(format!("{:x}", hasher.finalize()))
}

/// 确保面具 APK 在本地缓存且 SHA-256 与官方一致；没有/不匹配就下载（站点优先，GitHub 镜像兜底）。
pub fn ensure_manager_apk(
    manager: RootManager,
    log: &mut dyn FnMut(&str, i32),
) -> Result<PathBuf, String> {
    let dir = kun_app::config::paths::cache("root-apk");
    let target = dir.join(manager.apk_file());
    let expected = manager.apk_sha256();
    if target.is_file() {
        if file_sha256(&target).ok().as_deref() == Some(expected) {
            log(&format!("已命中本地缓存：{}", manager.apk_file()), 2);
            return Ok(target);
        }
        let _ = fs::remove_file(&target);
    }
    let tmp = dir.join(format!("{}.part", manager.apk_file()));
    let mut last_err = String::new();
    for (idx, url) in [manager.apk_primary_url(), manager.apk_fallback_url()]
        .into_iter()
        .enumerate()
    {
        let _ = fs::remove_file(&tmp);
        log(
            &format!(
                "下载 {} 安装包（{}）…",
                manager.label(),
                if idx == 0 { "站点直链" } else { "GitHub 镜像兜底" }
            ),
            2,
        );
        let fetcher = UreqRangeFetcher {
            user_agent: concat!("KunClient/", env!("CARGO_PKG_VERSION")).to_string(),
            ..Default::default()
        };
        let options = DownloadOptions {
            parallel: 4,
            min_chunk_bytes: 1024 * 1024,
            user_agent: concat!("KunClient/", env!("CARGO_PKG_VERSION")).to_string(),
        };
        let result = ChunkedDownloader::download(&url, &tmp, &options, &fetcher, None, None);
        if !result.ok {
            last_err = result.error;
            continue;
        }
        let got = file_sha256(&tmp).unwrap_or_default();
        if got != expected {
            last_err = format!("安装包 SHA-256 校验不一致（得到 {got}）");
            let _ = fs::remove_file(&tmp);
            continue;
        }
        let _ = fs::remove_file(&target);
        fs::rename(&tmp, &target).map_err(|e| format!("保存安装包失败：{e}"))?;
        log(&format!("已下载并校验 {}（SHA-256 一致）", manager.apk_file()), 2);
        return Ok(target);
    }
    let _ = fs::remove_file(&tmp);
    Err(if last_err.is_empty() {
        "下载面具安装包失败（网络不可用）".to_string()
    } else {
        format!("下载面具安装包失败：{last_err}")
    })
}

/// 开机后安装并打开面具；返回安装后的包名校验结果。
pub fn install_and_open_manager(
    paths: &tools::ToolsPaths,
    serial: &str,
    manager: RootManager,
    apk: &Path,
    log: &mut dyn FnMut(&str, i32),
) -> Result<(), String> {
    let apk_str = apk.to_string_lossy().to_string();
    log(&format!("adb install -r {}…", manager.apk_file()), 2);
    let out = run_hidden(
        &paths.adb,
        &["-s", serial, "install", "-r", &apk_str],
        None,
        APK_INSTALL_TIMEOUT,
    )?;
    let text = out.combined();
    if !out.ok || !text.contains("Success") {
        return Err(format!(
            "adb install 失败（退出码 {:?}）：{}",
            out.status,
            tail_text(&text, 3)
        ));
    }
    let check = run_hidden(
        &paths.adb,
        &["-s", serial, "shell", "pm", "path", manager.package()],
        None,
        Duration::from_secs(20),
    )?;
    if !check.combined().contains("package:") {
        return Err(format!(
            "adb install 返回成功，但没有查到包 {}（可能被系统拦截）",
            manager.package()
        ));
    }
    // 打开面具（部分 ROM 限制后台启动，失败不算致命）
    let launch = run_hidden(
        &paths.adb,
        &[
            "-s",
            serial,
            "shell",
            "monkey",
            "-p",
            manager.package(),
            "-c",
            "android.intent.category.LAUNCHER",
            "1",
        ],
        None,
        Duration::from_secs(15),
    );
    match launch {
        Ok(o) if o.ok && !o.combined().contains("No activities found") => {
            log(&format!("已打开 {}，请在手机上完成首次授权", manager.label()), 2);
        }
        _ => {
            log(&format!("已安装 {}，但自动打开失败；请在手机桌面手动打开面具完成初始化", manager.label()), 2);
        }
    }
    Ok(())
}

/// ADB 设备等待辅助（供测试/外部使用）。
#[allow(dead_code)]
pub fn adb_wait_serial(paths: &tools::ToolsPaths, serial: &str) -> Result<String, String> {
    wait_for_adb_device(paths, serial, ADB_TIMEOUT, &mut |_, _| {})
}

// ───────────────────────────── 测试 ─────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn cpio_newc(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut ino = 1u32;
        let push = |out: &mut Vec<u8>, name: &str, data: &[u8], mode: u32, ino: u32| {
            let mut nameb = name.as_bytes().to_vec();
            nameb.push(0);
            let fields = [
                ino, mode, 0, 0, 1, 0, data.len() as u32, 0, 0, 0, 0, nameb.len() as u32, 0,
            ];
            out.extend_from_slice(b"070701");
            for f in fields {
                out.extend_from_slice(format!("{f:08X}").as_bytes());
            }
            out.extend_from_slice(&nameb);
            while out.len() % 4 != 0 {
                out.push(0);
            }
            out.extend_from_slice(data);
            while out.len() % 4 != 0 {
                out.push(0);
            }
        };
        for (name, data, mode) in entries {
            push(&mut out, name, data, *mode, ino);
            ino += 1;
        }
        push(&mut out, "TRAILER!!!", b"", 0, 0);
        out
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        // 手写最小合法 gzip（不压缩的存储块，带 CRC32 与 ISIZE），避免测试依赖额外压缩库。
        let mut out = vec![0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x00, 0xff];
        let mut pos = 0usize;
        while pos < bytes.len() {
            let chunk = &bytes[pos..(pos + 65535).min(bytes.len())];
            let final_block = pos + chunk.len() >= bytes.len();
            out.push(if final_block { 0x01 } else { 0x00 });
            let len = chunk.len() as u16;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(chunk);
            pos += chunk.len();
        }
        let crc = crc32(bytes);
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }

    fn synth_init_boot() -> Vec<u8> {
        let init = {
            let mut v = vec![0x7f, b'E', b'L', b'F', 2, 1, 1];
            v.extend_from_slice(&[0u8; 57]);
            v
        };
        let cpio = cpio_newc(&[("init", &init, 0o100750), ("sbin", b"", 0o40755)]);
        let rd = gzip(&cpio);
        // boot v4 init_boot 头（AOSP boot_img_hdr_v3/v4）：kernel_size=8、ramdisk_size=12、
        // os_version=16、header_size=20、reserved[4]=24..40、header_version=40、cmdline=44..。
        let mut img = vec![0u8; 4096];
        img[..8].copy_from_slice(b"ANDROID!");
        img[8..12].copy_from_slice(&0u32.to_le_bytes());
        img[12..16].copy_from_slice(&(rd.len() as u32).to_le_bytes());
        img[16..20].copy_from_slice(&0x1400_0000u32.to_le_bytes());
        img[20..24].copy_from_slice(&1584u32.to_le_bytes());
        img[40..44].copy_from_slice(&4u32.to_le_bytes());
        img.extend_from_slice(&rd);
        let pad = (4096 - img.len() % 4096) % 4096;
        img.extend(std::iter::repeat(0u8).take(pad));
        img
    }

    #[test]
    fn flash_mode_parse_and_labels() {
        // fb / fbd 两种刷入方式：小窗传的 id 必须能正确解析，空串 / 未知值回退 fb。
        assert_eq!(FlashMode::from_id("fb"), FlashMode::Fastboot);
        assert_eq!(FlashMode::from_id("fbd"), FlashMode::FastbootD);
        assert_eq!(FlashMode::from_id(" FBD "), FlashMode::FastbootD);
        assert_eq!(FlashMode::from_id("fastbootd"), FlashMode::FastbootD);
        assert_eq!(FlashMode::from_id(""), FlashMode::Fastboot);
        assert_eq!(FlashMode::from_id("unknown"), FlashMode::Fastboot);
        assert_eq!(FlashMode::Fastboot.id(), "fb");
        assert_eq!(FlashMode::FastbootD.id(), "fbd");
        assert_eq!(FlashMode::Fastboot.label(), "Fastboot（fb）");
        assert_eq!(FlashMode::FastbootD.label(), "FastbootD（fbd）");
        assert!(!FlashMode::Fastboot.userspace());
        assert!(FlashMode::FastbootD.userspace());
    }

    #[test]
    fn inspect_synthetic_init_boot() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("init_boot.img");
        fs::write(&p, synth_init_boot()).unwrap();
        let meta = inspect_image(&p).unwrap();
        assert_eq!(meta.version, 4);
        assert_eq!(meta.kind, ImageKind::InitBoot);
        assert_eq!(meta.kernel_size, 0);
        assert!(meta.ramdisk_size > 0);
    }

    #[test]
    fn inspect_rejects_non_image() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.img");
        fs::write(&p, b"hello world").unwrap();
        assert!(inspect_image(&p).is_err());
    }

    #[test]
    fn kmi_prefers_kernel_android_tag() {
        assert_eq!(
            kmi_from_kernel("5.15.148-android13-8-g1234567-abcd", "14").as_deref(),
            Some("android13-5.15")
        );
        assert_eq!(
            kmi_from_kernel("6.1.75-android14-11-gdeadbeef", "15").as_deref(),
            Some("android14-6.1")
        );
        assert_eq!(
            kmi_from_kernel("6.12.30-android16-5", "16").as_deref(),
            Some("android16-6.12")
        );
        // android17-6.18 按 KMI 代际拆分（与 SukiSU 官方 ksud 的 format_kmi 一致）
        assert_eq!(
            kmi_from_kernel("6.18.32-android17-5-g47cc22554442-dirty", "17").as_deref(),
            Some("android17-6.18-kg5")
        );
        assert_eq!(
            kmi_from_kernel("6.18.65-android17-6-gc22205f6c5bc-dirty", "17").as_deref(),
            Some("android17-6.18-kg6")
        );
        assert_eq!(
            kmi_from_kernel("6.18.32-android17-4-gabc", "17").as_deref(),
            Some("android17-6.18-kg5")
        );
        assert_eq!(
            kmi_from_kernel("6.18.65-android17-7-gabc", "17").as_deref(),
            Some("android17-6.18-kg6")
        );
        assert_eq!(
            kmi_from_kernel("6.18.32-android17", "17").as_deref(),
            Some("android17-6.18-kg6")
        );
        // 没有 -android 标签时退回 Android 大版本 + 内核主次版本
        assert_eq!(
            kmi_from_kernel("6.18.32-perf", "17").as_deref(),
            Some("android17-6.18-kg6")
        );
        assert_eq!(
            kmi_from_kernel("5.15.104-perf", "14").as_deref(),
            Some("android14-5.15")
        );
        assert_eq!(kmi_from_kernel("", "16"), None);
    }

    #[test]
    fn target_partition_rules() {
        let mut dev = DeviceInfo {
            mode: DeviceMode::Adb,
            serial: "x".into(),
            model: "m".into(),
            product: "p".into(),
            android_release: "15".into(),
            sdk: "35".into(),
            abi: "arm64-v8a".into(),
            kernel_release: "6.6.1-android15-8".into(),
            slot: "_a".into(),
            unlocked: true,
            has_init_boot: true,
            fastboot_userspace: false,
        };
        for m in [
            RootManager::Magisk,
            RootManager::MagiskAlpha,
            RootManager::KernelSu,
            RootManager::KernelSuNext,
            RootManager::SukiSu,
        ] {
            assert_eq!(choose_target(m, &dev), TargetPartition::InitBoot, "{m:?}");
        }
        assert_eq!(choose_target(RootManager::APatch, &dev), TargetPartition::Boot);
        assert_eq!(choose_target(RootManager::FolkPatch, &dev), TargetPartition::Boot);
        dev.has_init_boot = false;
        for m in [
            RootManager::Magisk,
            RootManager::MagiskAlpha,
            RootManager::KernelSu,
            RootManager::KernelSuNext,
            RootManager::SukiSu,
        ] {
            assert_eq!(choose_target(m, &dev), TargetPartition::Boot, "{m:?}");
        }
        assert_eq!(choose_target(RootManager::APatch, &dev), TargetPartition::Boot);
        assert_eq!(choose_target(RootManager::FolkPatch, &dev), TargetPartition::Boot);
    }

    #[test]
    fn all_root_managers_metadata_complete() {
        assert_eq!(RootManager::ALL.len(), 7);
        for m in RootManager::ALL {
            assert_eq!(RootManager::from_id(m.id()), m, "{m:?}");
            assert!(!m.label().is_empty());
            assert!(!m.version().is_empty());
            assert!(m.apk_primary_url().ends_with(m.apk_file()), "{m:?}");
            assert!(m.apk_fallback_url().starts_with("https://"), "{m:?}");
            assert_eq!(m.apk_sha256().len(), 64, "{m:?}");
            assert!(m.package().contains('.'), "{m:?}");
        }
        assert_eq!(RootManager::from_id("magisk-alpha"), RootManager::MagiskAlpha);
        assert_eq!(RootManager::from_id("Alpha"), RootManager::MagiskAlpha);
        assert_eq!(RootManager::from_id("kernelsu_next"), RootManager::KernelSuNext);
        assert_eq!(RootManager::from_id("ksunext"), RootManager::KernelSuNext);
        assert_eq!(RootManager::from_id("sukisu_ultra"), RootManager::SukiSu);
        assert_eq!(RootManager::from_id("sukisu-nova"), RootManager::SukiSu);
        // FolkPatch：基于 KernelPatch 的 APatch 分支，同样改内核并需要超级密钥。
        assert_eq!(RootManager::from_id("folkpatch"), RootManager::FolkPatch);
        assert_eq!(RootManager::from_id("folk_patch"), RootManager::FolkPatch);
        assert_eq!(RootManager::FolkPatch.label(), "FolkPatch");
        assert_eq!(RootManager::FolkPatch.package(), "me.yuki.folk");
        assert_eq!(RootManager::FolkPatch.kpimg_rel(), "folkpatch/kpimg");
        assert_eq!(RootManager::APatch.kpimg_rel(), "kpimg");
        assert_eq!(RootManager::FolkPatch.version(), "115478");
        assert!(RootManager::FolkPatch.apk_file().starts_with("FolkPatch_115478_"));
        assert!(RootManager::FolkPatch.patches_kernel() && RootManager::FolkPatch.needs_superkey());
        assert!(RootManager::FolkPatch.needs_superkey() && !RootManager::FolkPatch.needs_kmi());
        assert!(!RootManager::FolkPatch.is_magisk_family() && !RootManager::FolkPatch.is_ksu_family());
        assert!(RootManager::APatch.needs_superkey());
        for m in RootManager::ALL {
            assert_eq!(m.needs_superkey(), m.patches_kernel(), "{m:?}");
        }
        // 家族归类
        assert!(RootManager::Magisk.is_magisk_family() && RootManager::MagiskAlpha.is_magisk_family());
        assert!(!RootManager::Magisk.is_ksu_family() && !RootManager::MagiskAlpha.is_ksu_family());
        for m in [RootManager::KernelSu, RootManager::KernelSuNext, RootManager::SukiSu] {
            assert!(m.is_ksu_family() && m.needs_kmi() && !m.is_magisk_family(), "{m:?}");
        }
        assert!(!RootManager::APatch.needs_kmi() && RootManager::APatch.patches_kernel());
        assert_eq!(RootManager::Magisk.magisk_libs_dir(), Some("magisk"));
        assert_eq!(RootManager::MagiskAlpha.magisk_libs_dir(), Some("magisk-alpha"));
        assert_eq!(RootManager::KernelSuNext.ksu_assets_dir(), Some("kernelsu-next"));
        assert_eq!(RootManager::SukiSu.ksu_assets_dir(), Some("sukisu"));
        assert_eq!(RootManager::KernelSu.ksu_assets_dir(), None);
        assert!(RootManager::KernelSuNext.arm64_only() && RootManager::SukiSu.arm64_only());
        assert!(!RootManager::MagiskAlpha.arm64_only());
        // 每个枚举值的 id 唯一
        let mut ids: Vec<&str> = RootManager::ALL.iter().map(|m| m.id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 7);
        let mut pkgs: Vec<&str> = RootManager::ALL.iter().map(|m| m.package()).collect();
        pkgs.sort_unstable();
        pkgs.dedup();
        assert_eq!(pkgs.len(), 7);
    }

    #[test]
    fn superkey_format() {
        let k = generate_superkey();
        assert_eq!(k.len(), 10);
        assert!(k.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()));
        assert!(validate_superkey(&k).is_ok(), "自动生成的密钥必须通过校验：{k}");
        assert_ne!(k, generate_superkey());
    }

    #[test]
    fn superkey_validation_rules() {
        // APatch / FolkPatch 共用：8~63 位字母数字，且同时有字母和数字，拒绝弱口令。
        assert!(validate_superkey("Kun2027root").is_ok());
        assert!(validate_superkey("Root2027ok").is_ok());
        assert!(validate_superkey("1234567").is_err(), "太短");
        assert!(validate_superkey(&"a1".repeat(32)).is_err(), "超过 63 位");
        assert!(validate_superkey(&format!("a1{}", "x".repeat(61))).is_ok(), "正好 63 位");
        assert!(validate_superkey("abcdefgh").is_err(), "没有数字");
        assert!(validate_superkey("12345678").is_err(), "没有字母");
        assert!(validate_superkey("Kun2027 root").is_err(), "不能有空格");
        assert!(validate_superkey("Kun2027@root").is_err(), "不能有特殊符号");
        assert!(validate_superkey("password1").is_err(), "弱口令");
        assert!(validate_superkey("Password1").is_err(), "弱口令不区分大小写");
        assert!(validate_superkey("").is_err(), "空密钥需由调用方决定自动生成");
    }

    #[test]
    fn prepare_zip_picks_target_image_and_rejects_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("ota.zip");
        {
            let file = fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("images/init_boot.img", opts).unwrap();
            zw.write_all(&synth_init_boot()).unwrap();
            zw.finish().unwrap();
        }
        let work = dir.path().join("work");
        let mut lines = Vec::new();
        let mut log = |t: &str, _l: i32| lines.push(t.to_string());
        let stock = prepare_stock_image(&zip_path, TargetPartition::InitBoot, &work, &mut log).unwrap();
        assert_eq!(stock.meta.kind, ImageKind::InitBoot);
        assert!(stock.path.is_file());
        // 目标为 boot，但压缩包里只有 init_boot.img → 如实报错
        let work2 = dir.path().join("work2");
        let err = prepare_stock_image(&zip_path, TargetPartition::Boot, &work2, &mut log).err().unwrap();
        assert!(err.contains("boot.img"), "err={err}");
    }

    #[test]
    fn magisk_patch_synthetic_init_boot_works() {
        let Ok(tools_root) = RootTools::locate() else { return };
        let dir = tempfile::tempdir().unwrap();
        let stock = dir.path().join("init_boot.img");
        fs::write(&stock, synth_init_boot()).unwrap();
        let out = dir.path().join("patched.img");
        let work = dir.path().join("work");
        let mut lines = Vec::new();
        let mut log = |t: &str, _l: i32| lines.push(t.to_string());
        patch_magisk(&tools_root, RootManager::Magisk, &stock, &out, "arm64-v8a", &work, &mut log).unwrap();
        assert!(out.is_file() && fs::metadata(&out).unwrap().len() > 4096);
        verify_patched(&tools_root, RootManager::Magisk, &out, &dir.path().join("verify"), &mut log).unwrap();
    }

    #[test]
    fn magisk_alpha_patch_synthetic_init_boot_works() {
        let Ok(tools_root) = RootTools::locate() else { return };
        let dir = tempfile::tempdir().unwrap();
        let stock = dir.path().join("init_boot.img");
        fs::write(&stock, synth_init_boot()).unwrap();
        let out = dir.path().join("patched_alpha.img");
        let work = dir.path().join("work");
        let mut lines = Vec::new();
        let mut log = |t: &str, _l: i32| lines.push(t.to_string());
        patch_magisk(&tools_root, RootManager::MagiskAlpha, &stock, &out, "arm64-v8a", &work, &mut log).unwrap();
        assert!(out.is_file() && fs::metadata(&out).unwrap().len() > 4096);
        verify_patched(&tools_root, RootManager::MagiskAlpha, &out, &dir.path().join("verify"), &mut log).unwrap();
    }

    #[test]
    fn kernelsu_patch_synthetic_init_boot_works() {
        let Ok(tools_root) = RootTools::locate() else { return };
        let dir = tempfile::tempdir().unwrap();
        let stock = dir.path().join("init_boot.img");
        fs::write(&stock, synth_init_boot()).unwrap();
        let out = dir.path().join("patched_ksu.img");
        let work = dir.path().join("work");
        let mut lines = Vec::new();
        let mut log = |t: &str, _l: i32| lines.push(t.to_string());
        patch_kernelsu(&tools_root, RootManager::KernelSu, &stock, &out, "android16-6.12", "arm64-v8a", &work, &mut log).unwrap();
        assert!(out.is_file() && fs::metadata(&out).unwrap().len() > 4096);
        verify_patched(&tools_root, RootManager::KernelSu, &out, &dir.path().join("verify"), &mut log).unwrap();
    }

    #[test]
    fn kernelsu_next_patch_synthetic_init_boot_works() {
        let Ok(tools_root) = RootTools::locate() else { return };
        let dir = tempfile::tempdir().unwrap();
        let stock = dir.path().join("init_boot.img");
        fs::write(&stock, synth_init_boot()).unwrap();
        let out = dir.path().join("patched_next.img");
        let work = dir.path().join("work");
        let mut lines = Vec::new();
        let mut log = |t: &str, _l: i32| lines.push(t.to_string());
        patch_kernelsu(&tools_root, RootManager::KernelSuNext, &stock, &out, "android16-6.12", "arm64-v8a", &work, &mut log).unwrap();
        assert!(out.is_file() && fs::metadata(&out).unwrap().len() > 4096);
        verify_patched(&tools_root, RootManager::KernelSuNext, &out, &dir.path().join("verify"), &mut log).unwrap();
        // 非 arm64 设备如实拒绝
        let work2 = dir.path().join("work2");
        let out2 = dir.path().join("patched_next_bad.img");
        let err = patch_kernelsu(&tools_root, RootManager::KernelSuNext, &stock, &out2, "android16-6.12", "armeabi-v7a", &work2, &mut log)
            .err()
            .unwrap();
        assert!(err.contains("arm64"), "err={err}");
        // 没有对应 KMI 的模块如实拒绝
        let work3 = dir.path().join("work3");
        let out3 = dir.path().join("patched_next_kmi.img");
        let err = patch_kernelsu(&tools_root, RootManager::KernelSuNext, &stock, &out3, "android99-9.9", "arm64-v8a", &work3, &mut log)
            .err()
            .unwrap();
        assert!(err.contains("KMI"), "err={err}");
    }

    #[test]
    fn sukisu_patch_synthetic_init_boot_works() {
        let Ok(tools_root) = RootTools::locate() else { return };
        let dir = tempfile::tempdir().unwrap();
        let stock = dir.path().join("init_boot.img");
        fs::write(&stock, synth_init_boot()).unwrap();
        let out = dir.path().join("patched_suki.img");
        let work = dir.path().join("work");
        let mut lines = Vec::new();
        let mut log = |t: &str, _l: i32| lines.push(t.to_string());
        patch_kernelsu(&tools_root, RootManager::SukiSu, &stock, &out, "android16-6.12", "arm64-v8a", &work, &mut log).unwrap();
        assert!(out.is_file() && fs::metadata(&out).unwrap().len() > 4096);
        verify_patched(&tools_root, RootManager::SukiSu, &out, &dir.path().join("verify"), &mut log).unwrap();
        // android17-6.18 两代 KMI（kg5 / kg6）都能找到对应官方模块并校验通过
        for kmi in ["android17-6.18-kg5", "android17-6.18-kg6"] {
            let out = dir.path().join(format!("patched_suki_{kmi}.img"));
            let work = dir.path().join(format!("work_{kmi}"));
            patch_kernelsu(&tools_root, RootManager::SukiSu, &stock, &out, kmi, "arm64-v8a", &work, &mut log).unwrap();
            assert!(out.is_file() && fs::metadata(&out).unwrap().len() > 4096, "{kmi}");
            verify_patched(&tools_root, RootManager::SukiSu, &out, &dir.path().join(format!("verify_{kmi}")), &mut log).unwrap();
        }
        // 不带代际的旧式 android17-6.18 不会再误用不存在的模块名
        let bad = dir.path().join("patched_suki_bad.img");
        let err = patch_kernelsu(&tools_root, RootManager::SukiSu, &stock, &bad, "android17-6.18", "arm64-v8a", &dir.path().join("work_bad"), &mut log)
            .err()
            .unwrap();
        assert!(err.contains("KMI"), "err={err}");
    }

    #[test]
    fn kernelsu_rejects_unknown_kmi() {
        let Ok(tools_root) = RootTools::locate() else { return };
        let dir = tempfile::tempdir().unwrap();
        let stock = dir.path().join("init_boot.img");
        fs::write(&stock, synth_init_boot()).unwrap();
        let out = dir.path().join("patched_bad.img");
        let work = dir.path().join("work");
        let mut log = |_t: &str, _l: i32| {};
        let err = patch_kernelsu(&tools_root, RootManager::KernelSu, &stock, &out, "android99-9.9", "arm64-v8a", &work, &mut log)
            .err()
            .unwrap();
        assert!(err.contains("KMI") || err.contains("KernelSU"), "err={err}");
    }

    #[test]
    fn apatch_rejects_kernel_without_kallsyms() {
        let Ok(tools_root) = RootTools::locate() else { return };
        let dir = tempfile::tempdir().unwrap();
        // 构造一个 v2 boot：带假 kernel 和 gzip ramdisk
        let kernel = {
            let mut v = vec![0u8; 64];
            v.extend_from_slice(b"Linux version 5.10.1-test (builder@host)\n");
            v.resize(4201, 0);
            v
        };
        let init = vec![0u8; 64];
        let rd = gzip(&cpio_newc(&[("init", &init, 0o100750)]));
        let mut img = vec![0u8; 2048];
        img[..8].copy_from_slice(b"ANDROID!");
        img[8..12].copy_from_slice(&(kernel.len() as u32).to_le_bytes());
        img[12..16].copy_from_slice(&0x1000_8000u32.to_le_bytes());
        img[16..20].copy_from_slice(&(rd.len() as u32).to_le_bytes());
        img[20..24].copy_from_slice(&0x1100_0000u32.to_le_bytes());
        img[36..40].copy_from_slice(&2048u32.to_le_bytes());
        img[40..44].copy_from_slice(&2u32.to_le_bytes());
        img.extend_from_slice(&kernel);
        let pad = (2048 - img.len() % 2048) % 2048;
        img.extend(std::iter::repeat(0u8).take(pad));
        img.extend_from_slice(&rd);
        let pad = (2048 - img.len() % 2048) % 2048;
        img.extend(std::iter::repeat(0u8).take(pad));
        let stock = dir.path().join("boot.img");
        fs::write(&stock, img).unwrap();
        let meta = inspect_image(&stock).unwrap();
        assert_eq!(meta.kind, ImageKind::Boot);
        let out = dir.path().join("patched_ap.img");
        let work = dir.path().join("work");
        let mut log = |_t: &str, _l: i32| {};
        let err = patch_apatch(&tools_root, &stock, &out, "testkey123", &work, &mut log)
            .err()
            .unwrap();
        assert!(err.contains("CONFIG_KALLSYMS"), "err={err}");
        // FolkPatch 走同一条 KernelPatch 流程（换成 folkpatch/kpimg），错误提示要带 FolkPatch 的名字。
        let out_fp = dir.path().join("patched_fp.img");
        let work_fp = dir.path().join("work_fp");
        let err = patch_folkpatch(&tools_root, &stock, &out_fp, "testkey123", &work_fp, &mut log)
            .err()
            .unwrap();
        assert!(err.contains("CONFIG_KALLSYMS"), "err={err}");
        assert!(err.contains("FolkPatch"), "FolkPatch 的报错应带面具名：{err}");
        assert!(!out_fp.exists(), "修补失败时不应留下修补产物");
    }
}