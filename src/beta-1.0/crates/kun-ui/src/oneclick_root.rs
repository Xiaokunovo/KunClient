//! 一键 ROOT 流程编排。
//!
//! 用户要求的完整链路：
//! 选择面具（Magisk / KernelSU / APatch / FolkPatch）+ 选择原厂 boot.img / init_boot.img（或含 payload.bin 的 OTA 包）
//! + 选择刷入方式（fb = Fastboot，fbd = FastbootD）
//! → 脱机修补镜像 → 按所选方式重启并刷入 → 开机后下载并安装对应面具 → 打开面具。
//!
//! 红线：每一步真实执行并核对结果；只有「修补校验通过 + 刷入成功 + 开机完成 + 面具安装成功」才报完成；
//! 失败写明哪一步、什么原因，并保留已生成的修补镜像路径，方便手动处理。

use std::fs;
use std::path::{Path, PathBuf};

use kun_app::external_tools as tools;

use crate::root_engine::{self, DeviceMode, RootManager, RootTools, TargetPartition};

#[derive(Clone, Debug, Default)]
pub struct RootRequest {
    /// 面具 id："magisk" | "magisk_alpha" | "kernelsu" | "kernelsu_next" | "sukisu" | "apatch" | "folkpatch"
    pub manager: String,
    /// 用户选择的原厂镜像 / OTA 包路径
    pub image_path: String,
    /// 刷入方式："fb" = Fastboot（Bootloader），"fbd" = FastbootD（用户态）；空串按 fb
    pub flash_mode: String,
    /// 修补后的 boot / init_boot 镜像存放目录（空串 = 默认 KunClientState/root-patch）
    pub output_dir: String,
    /// APatch / FolkPatch 的超级密钥（用户自己设置，8~63 位字母+数字；空串 = 自动生成）
    pub superkey: String,
}

pub struct RootReport {
    pub status: String,
    pub output: String,
    pub ok: bool,
    pub level: i32,
}

/// 工作目录守卫：流程结束（成功或失败）都清理临时解包产物，修补好的镜像单独存在 root-patch/ 下。
struct WorkGuard(PathBuf);
impl Drop for WorkGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn push_line(output: &mut String, log: &mut dyn FnMut(&str, i32), line: &str, lvl: i32) {
    output.push_str(line);
    output.push('\n');
    log(line, lvl);
}

pub fn run(
    req: &RootRequest,
    log: &mut dyn FnMut(&str, i32),
    status: &mut dyn FnMut(&str),
) -> RootReport {
    let mut output = String::new();
    match run_inner(req, log, status, &mut output) {
        Ok(status_line) => RootReport {
            status: status_line,
            output: output.trim_end().to_string(),
            ok: true,
            level: 1,
        },
        Err(status_line) => RootReport {
            status: status_line,
            output: output.trim_end().to_string(),
            ok: false,
            level: 3,
        },
    }
}

fn run_inner(
    req: &RootRequest,
    log: &mut dyn FnMut(&str, i32),
    status: &mut dyn FnMut(&str),
    output: &mut String,
) -> Result<String, String> {
    macro_rules! emit {
        ($lvl:expr, $($arg:tt)*) => {{
            let line = format!($($arg)*);
            push_line(output, log, &line, $lvl);
            line
        }};
    }

    let manager = RootManager::from_id(&req.manager);
    let flash_mode = root_engine::FlashMode::from_id(&req.flash_mode);
    let image_path = req.image_path.trim().to_string();
    if image_path.is_empty() {
        emit!(3, "✗ 还没有选择镜像");
        return Err(
            "一键 ROOT 失败：请先点击「选择镜像」，选好原厂 boot.img / init_boot.img（或含 payload.bin 的 OTA 包）"
                .to_string(),
        );
    }
    if !Path::new(&image_path).is_file() {
        emit!(3, "✗ 所选镜像不存在：{image_path}");
        return Err("一键 ROOT 失败：所选镜像文件不存在，请重新选择".to_string());
    }

    // APatch / FolkPatch 都要超级密钥：用户在小窗「密钥」里自己设（8~63 位字母+数字）；留空则自动生成一个随机密钥。
    let chosen_superkey = if manager.needs_superkey() {
        let raw = req.superkey.trim();
        if raw.is_empty() {
            None
        } else {
            match root_engine::validate_superkey(raw) {
                Ok(()) => Some(raw.to_string()),
                Err(e) => {
                    emit!(3, "✗ 超级密钥不合要求：{e}");
                    return Err(format!("一键 ROOT 失败：超级密钥不合要求：{e}"));
                }
            }
        }
    } else {
        None
    };

    let tools_paths = tools::ToolsPaths::detect();
    let rootkit = match RootTools::locate() {
        Ok(r) => r,
        Err(_) => {
            // 1.0.24 起 rootkit 不再内嵌进 exe（省约 11 MB）：首次使用时自动从云端下载安装，
            // 下载/校验/解压进度逐条写进结果区与操作日志。
            status("首次使用：正在准备一键 ROOT 修补工具…");
            emit!(2, "首次使用一键 ROOT：正在自动下载修补工具（约 11 MB，仅首次需要）…");
            let downloaded = {
                let mut asset_log = |line: &str| push_line(output, log, line, 2);
                crate::cloud_assets::ensure_rootkit(&mut asset_log)
            };
            if let Err(e) = downloaded {
                emit!(3, "✗ 下载一键 ROOT 修补工具失败：{e}");
                return Err(format!("一键 ROOT 失败：下载一键 ROOT 修补工具失败：{e}"));
            }
            match RootTools::locate() {
                Ok(r) => r,
                Err(e) => {
                    emit!(3, "✗ {e}");
                    return Err(format!("一键 ROOT 失败：{e}"));
                }
            }
        }
    };

    // ── ① 检测设备 ─────────────────────────────────────────────
    status("正在检测设备…");
    emit!(2, "① 检测设备");
    let mut dev = match root_engine::discover_device(&tools_paths) {
        Ok(d) => d,
        Err(e) => {
            emit!(3, "✗ {e}");
            return Err(format!("一键 ROOT 失败：{e}"));
        }
    };
    emit!(2, "设备：{}", dev.summary());
    if !dev.unlocked {
        let msg = "Bootloader 尚未解锁（已锁定），无法刷入 boot / init_boot。请先备份数据，用厂商官方方式解锁 Bootloader 后再试";
        emit!(3, "✗ {msg}");
        return Err(format!("一键 ROOT 失败：{msg}"));
    }
    if manager.needs_kmi() && dev.mode == DeviceMode::Fastboot {
        let msg = format!(
            "{} 需要读取系统内核版本识别 KMI，请先让手机正常开机并连接 ADB 后再执行（或改用 Magisk / Magisk Alpha / APatch）",
            manager.label()
        );
        emit!(3, "✗ {msg}");
        return Err(format!("一键 ROOT 失败：{msg}"));
    }
    if manager.arm64_only() && !dev.abi.trim().to_ascii_lowercase().starts_with("arm64") {
        let msg = format!(
            "{} 目前仅提供 arm64-v8a 版本，当前设备 ABI 为 {}；请改用 Magisk / Magisk Alpha / KernelSU / APatch",
            manager.label(),
            if dev.abi.trim().is_empty() {
                "未知"
            } else {
                dev.abi.as_str()
            }
        );
        emit!(3, "✗ {msg}");
        return Err(format!("一键 ROOT 失败：{msg}"));
    }

    let kmi = if manager.needs_kmi() {
        match root_engine::kmi_from_kernel(&dev.kernel_release, &dev.android_release) {
            Some(k) => {
                emit!(2, "内核 KMI：{k}");
                Some(k)
            }
            None => {
                let msg = format!(
                    "无法从内核版本（{}）识别 KMI；请确认手机已正常开机并开启 USB 调试，或改用 Magisk / Magisk Alpha / APatch",
                    if dev.kernel_release.trim().is_empty() {
                        "未知"
                    } else {
                        dev.kernel_release.as_str()
                    }
                );
                emit!(3, "✗ {msg}");
                return Err(format!("一键 ROOT 失败：{msg}"));
            }
        }
    } else {
        None
    };

    // ── ② 目标分区 ─────────────────────────────────────────────
    let target = root_engine::choose_target(manager, &dev);
    let target_reason = match (manager, target) {
        (m, _) if m.patches_kernel() => format!("{} 修补内核，内核在 boot 分区", manager.label()),
        (_, TargetPartition::InitBoot) => {
            "设备有 init_boot 分区（Android 13+ GKI），修补 ramdisk 刷 init_boot".to_string()
        }
        _ => "设备没有 init_boot 分区，修补 ramdisk 刷 boot".to_string(),
    };
    emit!(2, "目标分区：{}（{}）", target.name(), target_reason);

    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let state_root = kun_app::config::paths::root();
    let work_root = state_root
        .join("root-work")
        .join(format!("{stamp}-{}", std::process::id()));
    if let Err(e) = fs::create_dir_all(&work_root) {
        emit!(3, "✗ 创建临时工作目录失败：{e}");
        return Err(format!("一键 ROOT 失败：创建临时工作目录失败：{e}"));
    }
    let _guard = WorkGuard(work_root.clone());
    // 修补后的 boot / init_boot 存放位置：用户在小窗「选择位置…」选的目录；没选就用默认 root-patch。
    let patch_dir = {
        let chosen = req.output_dir.trim();
        if chosen.is_empty() {
            state_root.join("root-patch")
        } else {
            PathBuf::from(chosen)
        }
    };
    if let Err(e) = fs::create_dir_all(&patch_dir) {
        emit!(3, "✗ 创建修补镜像保存目录失败（{}）：{e}", patch_dir.display());
        return Err(format!(
            "一键 ROOT 失败：创建修补镜像保存目录失败（{}）：{e}",
            patch_dir.display()
        ));
    }
    emit!(2, "修补后镜像保存位置：{}", patch_dir.display());

    // ── ③ 准备并校验原厂镜像 ───────────────────────────────────
    status("正在解析所选镜像…");
    let prepare_dir = work_root.join("prepare");
    let stock = match root_engine::prepare_stock_image(
        Path::new(&image_path),
        target,
        &prepare_dir,
        &mut |t, l| push_line(output, log, t, l),
    ) {
        Ok(s) => s,
        Err(e) => {
            emit!(3, "✗ {e}");
            return Err(format!("一键 ROOT 失败：{e}"));
        }
    };
    let size_text = root_engine::format_size(fs::metadata(&stock.path).map(|m| m.len()).unwrap_or(0));
    emit!(
        2,
        "镜像：{} → {}（boot v{}，{}，内核 {}，ramdisk {}）",
        stock.source_name,
        target.name(),
        stock.meta.version,
        size_text,
        if stock.meta.kernel_size > 0 {
            root_engine::format_size(stock.meta.kernel_size as u64)
        } else {
            "无".to_string()
        },
        if stock.meta.ramdisk_size > 0 {
            root_engine::format_size(stock.meta.ramdisk_size as u64)
        } else {
            "无".to_string()
        }
    );

    // ── ④ 脱机修补 ─────────────────────────────────────────────
    status(&format!("正在脱机修补（{} {}）…", manager.label(), manager.version()));
    emit!(2, "② 脱机修补（{} {}）", manager.label(), manager.version());
    let out_path = patch_dir.join(format!(
        "KunClient-{}-{}-{}.img",
        manager.id(),
        target.name(),
        stamp
    ));
    let patch_work = work_root.join("patch");
    let mut superkey: Option<String> = None;
    let patch_result: Result<(), String> = match manager {
        RootManager::Magisk | RootManager::MagiskAlpha => root_engine::patch_magisk(
            &rootkit,
            manager,
            &stock.path,
            &out_path,
            &dev.abi,
            &patch_work,
            &mut |t, l| push_line(output, log, t, l),
        ),
        RootManager::KernelSu | RootManager::KernelSuNext | RootManager::SukiSu => {
            root_engine::patch_kernelsu(
                &rootkit,
                manager,
                &stock.path,
                &out_path,
                kmi.as_deref().unwrap_or(""),
                &dev.abi,
                &patch_work,
                &mut |t, l| push_line(output, log, t, l),
            )
        }
        RootManager::APatch | RootManager::FolkPatch => {
            let key = chosen_superkey
                .clone()
                .unwrap_or_else(root_engine::generate_superkey);
            let r = if manager == RootManager::FolkPatch {
                root_engine::patch_folkpatch(
                    &rootkit,
                    &stock.path,
                    &out_path,
                    &key,
                    &patch_work,
                    &mut |t, l| push_line(output, log, t, l),
                )
            } else {
                root_engine::patch_apatch(
                    &rootkit,
                    &stock.path,
                    &out_path,
                    &key,
                    &patch_work,
                    &mut |t, l| push_line(output, log, t, l),
                )
            };
            if r.is_ok() {
                superkey = Some(key);
            }
            r
        }
    };
    if let Err(e) = patch_result {
        emit!(3, "✗ 脱机修补失败：{e}");
        return Err(format!("一键 ROOT 失败：脱机修补失败：{e}"));
    }

    status("正在校验修补产物…");
    if let Err(e) = root_engine::verify_patched(
        &rootkit,
        manager,
        &out_path,
        &work_root.join("verify"),
        &mut |t, l| push_line(output, log, t, l),
    ) {
        emit!(3, "✗ {e}");
        return Err(format!("一键 ROOT 失败：{e}"));
    }
    let patched_size = fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
    emit!(
        2,
        "修补完成：{}（{}）",
        out_path.display(),
        root_engine::format_size(patched_size)
    );
    let mut superkey_file: Option<PathBuf> = None;
    if let Some(key) = &superkey {
        let key_file = out_path.with_extension("img.superkey.txt");
        if fs::write(&key_file, format!("{key}\n")).is_ok() {
            emit!(
                2,
                "{} 超级密钥：{key}（打开 {} 时输入；已另存为 {}）",
                manager.label(),
                manager.label(),
                key_file.display()
            );
            superkey_file = Some(key_file);
        } else {
            emit!(
                2,
                "{} 超级密钥：{key}（打开 {} 时输入，请记下来）",
                manager.label(),
                manager.label()
            );
        }
    }

    // ── ⑤ 按所选刷入方式（fb / fbd）重启并刷入 ────────────────
    status(&format!(
        "正在重启进 {} 并刷入 {}…",
        flash_mode.short_label(),
        target.name()
    ));
    emit!(
        2,
        "③ 重启进 {} 并刷入 {}（刷入方式：{}）",
        flash_mode.short_label(),
        target.name(),
        flash_mode.label()
    );
    let actual_mode = match root_engine::flash_patched(
        &tools_paths,
        &dev,
        target,
        &out_path,
        flash_mode,
        &mut |t, l| push_line(output, log, t, l),
    ) {
        Ok(mode) => mode,
        Err(e) => {
            emit!(3, "✗ {e}");
            root_engine::reboot_to_system_best_effort(&tools_paths);
            emit!(2, "已尝试重启回系统；修补好的镜像已保留：{}", out_path.display());
            return Err(format!(
                "一键 ROOT 失败：{e}（修补镜像已保留：{}）",
                out_path.display()
            ));
        }
    };
    emit!(
        2,
        "刷入成功（{}）：{} → {}",
        actual_mode,
        out_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("修补镜像"),
        target.name()
    );

    // ── ⑥ 重启进系统并等开机完成 ─────────────────────────────
    status("刷入成功，正在重启进系统…");
    emit!(2, "④ 重启进系统并等待开机完成");
    if let Err(e) = root_engine::fastboot_reboot(&tools_paths) {
        emit!(3, "✗ fastboot reboot 失败：{e}");
        return Err(format!(
            "一键 ROOT 未完成：已刷入 {}，但 fastboot reboot 失败：{e}；请手动重启手机（修补镜像：{}）",
            target.name(),
            out_path.display()
        ));
    }
    let serial = match root_engine::wait_system_boot(&tools_paths, &dev.serial, &mut |t, l| {
        push_line(output, log, t, l)
    }) {
        Ok(s) => s,
        Err(e) => {
            emit!(3, "✗ {e}");
            return Err(format!(
                "一键 ROOT 未完成：已刷入 {}，但{e}（修补镜像：{}）",
                target.name(),
                out_path.display()
            ));
        }
    };
    dev.serial = serial.clone();
    emit!(2, "手机已开机并连上 ADB（{serial}）");

    // ── ⑦ 下载并安装面具 ───────────────────────────────────────
    status(&format!("正在下载并安装 {}…", manager.label()));
    emit!(2, "⑤ 安装面具（{} {}）", manager.label(), manager.version());
    let apk = match root_engine::ensure_manager_apk(manager, &mut |t, l| push_line(output, log, t, l)) {
        Ok(p) => p,
        Err(e) => {
            emit!(3, "✗ {e}");
            return Err(format!(
                "一键 ROOT 未完成：已刷入并开机，但{e}；请联网后重新执行，或在手机上下载 {} 手动安装（修补镜像：{}）",
                manager.apk_primary_url(),
                out_path.display()
            ));
        }
    };
    if let Err(e) = root_engine::install_and_open_manager(
        &tools_paths,
        &serial,
        manager,
        &apk,
        &mut |t, l| push_line(output, log, t, l),
    ) {
        emit!(3, "✗ 安装面具失败：{e}");
        return Err(format!(
            "一键 ROOT 未完成：已刷入并开机，但安装面具失败：{e}（修补镜像：{}；安装包：{}）",
            out_path.display(),
            apk.display()
        ));
    }
    emit!(2, "已安装并打开 {}（{}）", manager.label(), manager.package());

    // ── 结论 ───────────────────────────────────────────────────
    let mut status_line = format!(
        "一键 ROOT 完成：已用 {} 脱机修补并按 {} 刷入 {}，开机后已安装 {}",
        manager.label(),
        flash_mode.label(),
        target.name(),
        manager.label()
    );
    if let Some(key) = &superkey {
        status_line.push_str(&format!("（超级密钥：{key}）"));
    }
    output.push_str("结论：一键 ROOT 完成\n");
    output.push_str(&format!("· 面具：{} {}\n", manager.label(), manager.version()));
    output.push_str(&format!(
        "· 镜像修补：{} → {}\n",
        stock.source_name,
        out_path.display()
    ));
    output.push_str(&format!("· 刷入方式：{}\n", flash_mode.label()));
    output.push_str(&format!("· 刷入分区：{}（{}）\n", target.name(), actual_mode));
    output.push_str("· 面具安装：已安装并自动打开\n");
    match manager {
        RootManager::Magisk => {
            output.push_str("提示：首次启动后请在手机上打开 Magisk 完成初始化（如提示重启请重启一次）。\n");
        }
        RootManager::MagiskAlpha => {
            output.push_str("提示：首次启动后请在手机上打开 Magisk Alpha 完成初始化（如提示重启请重启一次）。\n");
        }
        RootManager::KernelSu => {
            output.push_str("提示：在手机上打开 KernelSU 管理器确认内核与模块状态；首次授权请在面具里允许。\n");
        }
        RootManager::KernelSuNext => {
            output.push_str("提示：在手机上打开 KernelSU Next 管理器确认内核与模块状态；如提示修复环境请按提示操作。\n");
        }
        RootManager::SukiSu => {
            output.push_str("提示：在手机上打开 SukiSU 管理器确认内核与模块状态；如提示修复环境请按提示操作。\n");
        }
        RootManager::APatch | RootManager::FolkPatch => {
            if let Some(key) = &superkey {
                output.push_str(&format!(
                    "提示：在手机上打开 {}，输入超级密钥 {key} 解锁{}。\n",
                    manager.label(),
                    superkey_file
                        .as_ref()
                        .map(|p| format!("（密钥文件：{}）", p.display()))
                        .unwrap_or_default()
                ));
            }
        }
    }
    output.push_str("提示：请保留原厂镜像用于回退；系统 OTA 升级后需要重新修补。\n");
    log(&status_line, 1);
    Ok(status_line)
}

/// 「安装面具」独立动作：不刷机、不改 boot / init_boot，只按当前选中的面具自动下载并安装对应 APK。
/// 流程：检测 ADB 设备（需已开机并授权 USB 调试）→ 下载 / SHA-256 校验对应面具安装包 → adb install -r → 打开面具。
pub fn install_manager(
    req: &RootRequest,
    log: &mut dyn FnMut(&str, i32),
    status: &mut dyn FnMut(&str),
) -> RootReport {
    let mut output = String::new();
    match install_manager_inner(req, log, status, &mut output) {
        Ok(status_line) => RootReport {
            status: status_line,
            output: output.trim_end().to_string(),
            ok: true,
            level: 1,
        },
        Err(status_line) => RootReport {
            status: status_line,
            output: output.trim_end().to_string(),
            ok: false,
            level: 3,
        },
    }
}

fn install_manager_inner(
    req: &RootRequest,
    log: &mut dyn FnMut(&str, i32),
    status: &mut dyn FnMut(&str),
    output: &mut String,
) -> Result<String, String> {
    macro_rules! emit {
        ($lvl:expr, $($arg:tt)*) => {{
            let line = format!($($arg)*);
            push_line(output, log, &line, $lvl);
            line
        }};
    }

    let manager = RootManager::from_id(&req.manager);
    let tools_paths = tools::ToolsPaths::detect();

    // ── ① 检测设备（安装 APK 必须已开机并连上 ADB）────────────────
    status("正在检测设备…");
    emit!(2, "① 检测设备（需已开机并开启 USB 调试）");
    let dev = match root_engine::discover_device(&tools_paths) {
        Ok(d) => d,
        Err(e) => {
            emit!(3, "✗ {e}");
            return Err(format!("安装面具失败：{e}"));
        }
    };
    if dev.mode != DeviceMode::Adb {
        let msg = "手机当前不在系统内（ADB 不可用）：安装面具需要先正常开机、开启 USB 调试并在手机上允许本机调试；如果还没刷面具请用「一键 ROOT」";
        emit!(3, "✗ {msg}");
        return Err(format!("安装面具失败：{msg}"));
    }
    emit!(2, "设备：{}", dev.summary());

    // ── ② 获取对应面具的 APK（官方托管地址，SHA-256 校验）──────────
    status(&format!("正在获取 {} 安装包…", manager.label()));
    emit!(2, "② 获取面具安装包（{} {}）", manager.label(), manager.version());
    let apk = match root_engine::ensure_manager_apk(manager, &mut |t, l| push_line(output, log, t, l)) {
        Ok(p) => p,
        Err(e) => {
            emit!(3, "✗ {e}");
            return Err(format!("安装面具失败：{e}"));
        }
    };
    emit!(2, "安装包就绪：{}", apk.display());

    // ── ③ 安装并打开面具 ──────────────────────────────────────
    status(&format!("正在安装 {}…", manager.label()));
    emit!(2, "③ 安装并打开 {}", manager.label());
    if let Err(e) = root_engine::install_and_open_manager(
        &tools_paths,
        &dev.serial,
        manager,
        &apk,
        &mut |t, l| push_line(output, log, t, l),
    ) {
        emit!(3, "✗ 安装面具失败：{e}");
        return Err(format!("安装面具失败：{e}"));
    }
    emit!(2, "已安装并打开 {}（{}）", manager.label(), manager.package());

    // ── 结论 ──────────────────────────────────────────────────
    let status_line = format!(
        "面具安装完成：已安装并打开 {}（{}）",
        manager.label(),
        manager.version()
    );
    output.push_str("结论：安装面具完成\n");
    output.push_str(&format!("· 面具：{} {}\n", manager.label(), manager.version()));
    output.push_str(&format!("· 设备：{}\n", dev.serial));
    output.push_str(&format!("· 安装包：{}\n", apk.display()));
    output.push_str("· 面具安装：已安装并自动打开\n");
    output.push_str("提示：这里只安装 / 更新面具管理 App，不会修改 boot / init_boot；要把面具刷进系统请用「一键 ROOT」。\n");
    log(&status_line, 1);
    Ok(status_line)
}