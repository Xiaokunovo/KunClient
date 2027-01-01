//! 外围工具（可离线验证部分）—— 移植自 `kc/tools/{FirmwarePrecheck,AdbGptReader,ShortcutModel,FastbootSizeFallback}.h/cpp`。
//! 全部为纯逻辑或可注入执行体：不自行启动外部进程、不碰设备。

use std::path::{Path, PathBuf};

use serde_json::Value;

// ───────────────────── FirmwarePrecheck ─────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PrecheckLevel {
    Info = 0,
    Warning = 1,
    Error = 2,
}

pub fn precheck_level_text(level: PrecheckLevel) -> &'static str {
    match level {
        PrecheckLevel::Info => "通过",
        PrecheckLevel::Warning => "提醒",
        PrecheckLevel::Error => "失败",
    }
}

#[derive(Debug, Clone)]
pub struct PrecheckDetail {
    pub level: PrecheckLevel,
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct PrecheckResult {
    pub ok: bool,
    pub level: PrecheckLevel,
    pub summary: String,
    pub details: Vec<PrecheckDetail>,
    pub blocks_flashing: bool,
    pub checksum_mismatch: bool,
    pub error_count: i32,
    pub warning_count: i32,
    pub image_count: i32,
    pub checksum_file: String,
}

impl Default for PrecheckResult {
    fn default() -> Self {
        Self {
            ok: false,
            level: PrecheckLevel::Info,
            summary: String::new(),
            details: Vec::new(),
            blocks_flashing: false,
            checksum_mismatch: false,
            error_count: 0,
            warning_count: 0,
            image_count: 0,
            checksum_file: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PrecheckOptions {
    pub verify_checksums: bool,
    pub key_images: Vec<String>,
}

impl Default for PrecheckOptions {
    fn default() -> Self {
        Self {
            verify_checksums: true,
            key_images: ["boot", "init_boot", "vendor_boot", "dtbo", "recovery", "system", "super", "vbmeta"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }
}

fn is_archive(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase().as_str(),
        "zip" | "7z" | "tgz" | "gz" | "rar"
    )
}

fn add(result: &mut PrecheckResult, level: PrecheckLevel, path: &str, message: impl Into<String>) {
    result.details.push(PrecheckDetail { level, path: path.to_string(), message: message.into() });
}

/// 三层离线检查：存在性/0 字节/关键镜像、旁挂摘要比对、压缩包降级提醒。
pub fn precheck_firmware(path: &Path, options: &PrecheckOptions) -> PrecheckResult {
    let mut result = PrecheckResult::default();
    if !path.exists() {
        add(&mut result, PrecheckLevel::Error, &path.to_string_lossy(), "路径不存在");
        finalize_precheck(&mut result);
        return result;
    }
    if is_archive(path) {
        add(&mut result, PrecheckLevel::Warning, &path.to_string_lossy(), "压缩包只校验整包旁挂摘要，无法逐个检查包内文件");
        if options.verify_checksums {
            check_sidecar_for(path, &mut result);
        } else {
            add(&mut result, PrecheckLevel::Info, "", "已关闭摘要校验");
        }
        finalize_precheck(&mut result);
        return result;
    }
    if path.is_file() {
        if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) == 0 {
            add(&mut result, PrecheckLevel::Error, &path.to_string_lossy(), "文件为 0 字节（可能下载中断）");
        }
        if options.verify_checksums {
            check_sidecar_for(path, &mut result);
        }
        finalize_precheck(&mut result);
        return result;
    }

    // 目录：数镜像、查 0 字节、查关键镜像（固件常见 images/ 子目录，递归一层以上）。
    let mut files = Vec::new();
    collect_files(path, &mut files);
    let mut found: Vec<String> = Vec::new();
    for p in files {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
        let is_image = matches!(p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase().as_str(), "img" | "bin");
        if is_image {
            result.image_count += 1;
            found.push(name.to_lowercase());
        }
        if std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0) == 0 {
            add(&mut result, PrecheckLevel::Error, &p.to_string_lossy(), "镜像为 0 字节");
        }
    }
    for key in &options.key_images {
        let key_lower = key.to_lowercase();
        if !found.iter().any(|n| n.starts_with(&key_lower)) {
            add(&mut result, PrecheckLevel::Warning, "", format!("关键镜像 {} 缺失", key));
        }
    }
    if options.verify_checksums {
        check_sidecar_for(path, &mut result);
    }
    finalize_precheck(&mut result);
    result
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.filter_map(|e| e.ok()) {
        let p = entry.path();
        if p.is_dir() {
            collect_files(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn parse_checksum_line(line: &str) -> Option<(String, String)> {
    let mut parts = line.split_whitespace();
    let hash = parts.next()?.to_lowercase();
    let name = parts.next()?.trim_start_matches('*').to_string();
    if hash.len() != 32 && hash.len() != 64 {
        return None;
    }
    if !hash.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some((hash, name))
}

fn check_sidecar_for(path: &Path, result: &mut PrecheckResult) {
    let dir = if path.is_dir() { path.to_path_buf() } else { path.parent().unwrap_or(Path::new(".")).to_path_buf() };
    let candidates = ["SHA256SUMS", "MD5SUMS", "sha256sums.txt", "md5sums.txt"];
    let Some((file_name, sidecar_path)) = candidates.iter().find_map(|name| {
        let p = dir.join(name);
        if p.exists() { Some((*name, p)) } else { None }
    }) else {
        add(result, PrecheckLevel::Warning, "", "未找到旁挂校验文件，无法验证包完整性");
        return;
    };
    result.checksum_file = sidecar_path.to_string_lossy().into_owned();
    let Ok(text) = std::fs::read_to_string(&sidecar_path) else {
        let path = result.checksum_file.clone();
        add(result, PrecheckLevel::Warning, &path, "校验文件读取失败");
        return;
    };
    let mut checked = 0usize;
    for line in text.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')) {
        let Some((expected, name)) = parse_checksum_line(line) else { continue };
        let target = dir.join(&name);
        if !target.exists() {
            continue;
        }
        let actual = if expected.len() == 64 {
            crate::update::file_sha256(&target)
        } else {
            // MD5 用 kun-storage 的流式实现真实比对（此前恒为空串，等于从不校验）。
            match kun_storage::ofp::md5_file(&target) {
                Ok(digest) => digest.iter().map(|b| format!("{b:02x}")).collect(),
                Err(_) => String::new(),
            }
        };
        if actual.is_empty() {
            add(
                result,
                PrecheckLevel::Warning,
                &target.to_string_lossy(),
                format!("{name} 无法计算摘要（读取失败）"),
            );
            continue;
        }
        checked += 1;
        if actual != expected {
            add(result, PrecheckLevel::Error, &target.to_string_lossy(), format!("{} 摘要不匹配", name));
            result.checksum_mismatch = true;
        }
    }
    if checked == 0 {
        add(result, PrecheckLevel::Warning, &file_name, "校验文件里没有可核对的条目");
    }
}

fn finalize_precheck(result: &mut PrecheckResult) {
    result.level = result.details.iter().map(|d| d.level).max().unwrap_or(PrecheckLevel::Info);
    result.error_count = result.details.iter().filter(|d| d.level == PrecheckLevel::Error).count() as i32;
    result.warning_count = result.details.iter().filter(|d| d.level == PrecheckLevel::Warning).count() as i32;
    result.ok = result.error_count == 0;
    result.blocks_flashing = result.error_count > 0;
    result.summary = format!("{}（{} 项错误 / {} 项提醒）", precheck_level_text(result.level), result.error_count, result.warning_count);
}

// ───────────────────── AdbGptReader 纯逻辑 ─────────────────────

pub const ADB_GPT_HEAD_BYTES: usize = 24_576;

pub fn sniff_sector_size(data: &[u8]) -> u32 {
    if data.len() >= 4096 + 8 && &data[4096..4104] == b"EFI PART" {
        4096
    } else if data.len() >= 512 + 8 && &data[512..520] == b"EFI PART" {
        512
    } else {
        0
    }
}

/// 从 `/proc/partitions` 文本里取块数最大的整盘节点。
pub fn detect_disk_from_proc_partitions(text: &str) -> Option<String> {
    let mut best: Option<(u64, String)> = None;
    for line in text.lines().skip(2) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        let name = parts[3];
        // 整盘：sda / mmcblk0 / nvme0n1（不带分区号）。
        let whole = (name.starts_with("sd") && name.chars().all(|c| c.is_ascii_alphabetic()))
            || (name.starts_with("mmcblk") && name.chars().skip(6).all(|c| c.is_ascii_digit()))
            || (name.starts_with("nvme") && name.ends_with("n1"));
        if !whole {
            continue;
        }
        let blocks = parts[2].parse::<u64>().unwrap_or(0);
        if best.as_ref().map(|(n, _)| blocks > *n).unwrap_or(true) {
            best = Some((blocks, format!("/dev/block/{}", name)));
        }
    }
    best.map(|(_, name)| name)
}

/// 由 `ls -l /dev/block/by-name/` 的符号链接目标投票选整盘。
pub fn detect_disk_from_by_name(listing: &str) -> Option<String> {
    use std::collections::HashMap;
    let mut votes: HashMap<String, usize> = HashMap::new();
    for line in listing.lines() {
        let target = line.split("->").nth(1).unwrap_or("");
        let disk = target.trim().trim_start_matches("/dev/block/");
        // by-name 链接指向分区（sda1 / mmcblk0p1 / nvme0n1p1），取整盘名。
        let trimmed_digits = disk.trim_end_matches(|c: char| c.is_ascii_digit());
        let trimmed = if trimmed_digits.ends_with('p')
            && trimmed_digits[..trimmed_digits.len() - 1].chars().last().map(|c| c.is_ascii_digit()).unwrap_or(false)
        {
            &trimmed_digits[..trimmed_digits.len() - 1]
        } else {
            trimmed_digits
        };
        if trimmed.is_empty() || trimmed == disk {
            continue;
        }
        *votes.entry(format!("/dev/block/{}", trimmed)).or_insert(0) += 1;
    }
    votes.into_iter().max_by_key(|(_, n)| *n).map(|(disk, _)| disk)
}

// ───────────────────── ShortcutModel ─────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutAction {
    Connect,
    ReadGpt,
    BackupAll,
    FlashXml,
    VerifyChecksum,
    Reboot,
    Wait,
}

pub fn shortcut_action_name(action: ShortcutAction) -> &'static str {
    match action {
        ShortcutAction::Connect => "连接设备",
        ShortcutAction::ReadGpt => "读取 GPT",
        ShortcutAction::BackupAll => "回读全部分区",
        ShortcutAction::FlashXml => "XML 刷机",
        ShortcutAction::VerifyChecksum => "校验摘要",
        ShortcutAction::Reboot => "重启设备",
        ShortcutAction::Wait => "等待",
    }
}

pub fn shortcut_action_from_name(name: &str) -> Option<ShortcutAction> {
    use ShortcutAction::*;
    Some(match name {
        "连接设备" => Connect,
        "读取 GPT" => ReadGpt,
        "回读全部分区" => BackupAll,
        "XML 刷机" => FlashXml,
        "校验摘要" => VerifyChecksum,
        "重启设备" => Reboot,
        "等待" => Wait,
        _ => return None,
    })
}

pub fn all_shortcut_actions() -> Vec<ShortcutAction> {
    use ShortcutAction::*;
    vec![Connect, ReadGpt, BackupAll, FlashXml, VerifyChecksum, Reboot, Wait]
}

pub fn shortcut_action_parameter_hint(action: ShortcutAction) -> &'static str {
    match action {
        ShortcutAction::BackupAll => "输出目录",
        ShortcutAction::FlashXml => "XML 路径",
        ShortcutAction::VerifyChecksum => "文件路径",
        ShortcutAction::Reboot => "system / edl",
        ShortcutAction::Wait => "秒数",
        _ => "",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutStep {
    pub action: ShortcutAction,
    pub parameter: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub name: String,
    pub tags: Vec<String>,
    pub steps: Vec<ShortcutStep>,
}

fn escape(text: &str, comma: bool) -> String {
    let mut s = text.replace('%', "%25").replace('|', "%7C").replace(';', "%3B").replace(':', "%3A");
    if comma {
        s = s.replace(',', "%2C");
    }
    s.replace(['\r', '\n'], " ")
}

fn unescape(text: &str) -> String {
    text.replace("%2C", ",")
        .replace("%3A", ":")
        .replace("%3B", ";")
        .replace("%7C", "|")
        .replace("%25", "%")
}

pub fn format_shortcut(s: &Shortcut) -> String {
    let tags = s.tags.iter().map(|t| escape(t, true)).collect::<Vec<_>>().join(",");
    let steps = s
        .steps
        .iter()
        .map(|st| format!("{}:{}", shortcut_action_name(st.action), escape(&st.parameter, false)))
        .collect::<Vec<_>>()
        .join("; ");
    format!("{} | {} | {}", escape(&s.name, true), tags, steps)
}

pub fn parse_shortcut(line: &str) -> Option<Shortcut> {
    let parts: Vec<&str> = line.split('|').map(str::trim).collect();
    if parts.len() < 2 {
        return None;
    }
    let name = unescape(parts[0]);
    if name.is_empty() {
        return None;
    }
    let (tags, step_text) = if parts.len() >= 3 {
        (
            parts[1].split(',').filter(|t| !t.trim().is_empty()).map(|t| unescape(t.trim())).collect::<Vec<_>>(),
            parts[2..].join("|"),
        )
    } else {
        (Vec::new(), parts[1].to_string())
    };
    let mut steps = Vec::new();
    for item in step_text.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        let mut kv = item.splitn(2, ':');
        let action = shortcut_action_from_name(kv.next()?.trim())?;
        let parameter = unescape(kv.next().unwrap_or("").trim());
        steps.push(ShortcutStep { action, parameter });
    }
    if steps.is_empty() {
        return None;
    }
    Some(Shortcut { name, tags, steps })
}

pub fn format_shortcut_list(list: &[Shortcut]) -> String {
    list.iter().map(format_shortcut).collect::<Vec<_>>().join("\n")
}

pub fn parse_shortcut_list(text: &str) -> Vec<Shortcut> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .filter_map(parse_shortcut)
        .collect()
}

pub fn validate_shortcut(s: &Shortcut) -> Result<(), String> {
    if s.name.trim().is_empty() {
        return Err("指令名称不能为空".to_string());
    }
    if s.steps.is_empty() {
        return Err("指令至少需要一步".to_string());
    }
    Ok(())
}

pub fn describe_plan(s: &Shortcut) -> Vec<String> {
    s.steps
        .iter()
        .enumerate()
        .map(|(i, st)| {
            let base = shortcut_action_name(st.action);
            if st.parameter.is_empty() {
                format!("{}. {}", i + 1, base)
            } else {
                format!("{}. {} → {}", i + 1, base, st.parameter)
            }
        })
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct ShortcutRunResult {
    pub ok: bool,
    pub completed_steps: usize,
    pub failed_step: String,
    pub error: String,
}

/// 失败即中止：第一个返回 Err 的步骤会停下，completed_steps 是已安全完成的步数。
pub fn run_shortcut(
    s: &Shortcut,
    mut step: impl FnMut(&ShortcutStep) -> Result<(), String>,
    mut progress: impl FnMut(usize, usize, &str),
) -> ShortcutRunResult {
    let mut result = ShortcutRunResult::default();
    for (i, st) in s.steps.iter().enumerate() {
        let desc = describe_plan(s)[i].clone();
        progress(i, s.steps.len(), &desc);
        match step(st) {
            Ok(()) => result.completed_steps += 1,
            Err(e) => {
                result.failed_step = desc;
                result.error = e;
                return result;
            }
        }
    }
    result.ok = true;
    result
}

// ───────────────────── FastbootSizeFallback 纯逻辑 ─────────────────────

pub fn is_partition_size_unavailable(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("cannot get") && lower.contains("partition size")
        || lower.contains("partition-size") && lower.contains("failed")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptCommand {
    pub binary: String,
    pub arguments: String,
    pub used_force: bool,
}

/// 每个候选先带 --force 再不带；只对「未上报分区大小」错误启用。
pub fn plan_fastboot_attempts(candidates: &[String], arguments: &str, serial: &str) -> Vec<AttemptCommand> {
    let mut out = Vec::new();
    for binary in candidates {
        let prefix = if serial.is_empty() { String::new() } else { format!("-s {} ", serial) };
        out.push(AttemptCommand {
            binary: binary.clone(),
            arguments: format!("{}--force {}", prefix, arguments),
            used_force: true,
        });
        out.push(AttemptCommand {
            binary: binary.clone(),
            arguments: format!("{}{}", prefix, arguments),
            used_force: false,
        });
    }
    out
}

/// 候选优先级：随包 → 随包旧版 → 程序目录 → 系统 fastboot（调用方给绝对路径）。
pub fn fastboot_candidates(app_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |p: std::path::PathBuf| {
        let s = p.to_string_lossy().into_owned();
        if !out.contains(&s) {
            out.push(s);
        }
    };
    push(app_dir.join("tools/fastboot.exe"));
    push(app_dir.join("tools/fastboot33.exe"));
    push(app_dir.join("tools/LegacyFb/fastboot33.exe"));
    push(app_dir.join("fastboot.exe"));
    push(app_dir.join("LegacyFb/fastboot.exe"));
    push("fastboot.exe".into());
    out
}

/// 旁挂校验结果 → 预检明细（供 UI 直接展示，避免各页自己拼文案）。
pub fn precheck_summary_json(result: &PrecheckResult) -> Value {
    serde_json::json!({
        "ok": result.ok,
        "level": precheck_level_text(result.level),
        "summary": result.summary,
        "blocksFlashing": result.blocks_flashing,
        "checksumMismatch": result.checksum_mismatch,
        "imageCount": result.image_count,
        "details": result.details.iter().map(|d| serde_json::json!({
            "level": precheck_level_text(d.level), "path": d.path, "message": d.message
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precheck_detects_empty_image_and_sidecar() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("images")).unwrap();
        std::fs::write(root.join("images/boot.img"), b"boot").unwrap();
        std::fs::write(root.join("images/system.img"), b"").unwrap();
        let opts = PrecheckOptions { verify_checksums: false, ..Default::default() };
        let r = precheck_firmware(root, &opts);
        assert!(!r.ok);
        assert!(r.blocks_flashing);
        assert_eq!(r.error_count, 1);
        assert_eq!(r.image_count, 2);
        assert_eq!(precheck_level_text(r.level), "失败");
        assert!(r.details.iter().any(|d| d.message.contains("0 字节")));
    }

    #[test]
    fn gpt_helpers() {
        let mut head = vec![0u8; ADB_GPT_HEAD_BYTES];
        head[4096..4104].copy_from_slice(b"EFI PART");
        assert_eq!(sniff_sector_size(&head), 4096);
        head.fill(0);
        head[512..520].copy_from_slice(b"EFI PART");
        assert_eq!(sniff_sector_size(&head), 512);
        assert_eq!(sniff_sector_size(&[0u8; 64]), 0);
        let proc = "major minor  #blocks  name\n 8 0 100000 sda\n 8 1 100 sda1\n 179 0 200000 mmcblk0\n 179 1 100 mmcblk0p1\n";
        assert_eq!(detect_disk_from_proc_partitions(proc).as_deref(), Some("/dev/block/mmcblk0"));
        let links = "boot -> /dev/block/sda1\nsystem -> /dev/block/sda2\nmodem -> /dev/block/sdb1\n";
        assert_eq!(detect_disk_from_by_name(links).as_deref(), Some("/dev/block/sda"));
    }

    #[test]
    fn shortcut_roundtrip_and_fail_fast() {
        let s = Shortcut {
            name: "标准|备份".into(),
            tags: vec!["常用".into(), "备份,组".into()],
            steps: vec![
                ShortcutStep { action: ShortcutAction::Connect, parameter: String::new() },
                ShortcutStep { action: ShortcutAction::Wait, parameter: "5".into() },
            ],
        };
        let line = format_shortcut(&s);
        let parsed = parse_shortcut(&line).unwrap();
        assert_eq!(parsed, s);
        assert_eq!(describe_plan(&s), vec!["1. 连接设备", "2. 等待 → 5"]);
        let list = parse_shortcut_list(&format!("# 注释\n{}\n坏行", line));
        assert_eq!(list.len(), 1);
        let result = run_shortcut(&s, |st| if st.action == ShortcutAction::Wait { Err("失败".into()) } else { Ok(()) }, |_, _, _| {});
        assert!(!result.ok);
        assert_eq!(result.completed_steps, 1);
        assert!(result.failed_step.contains("等待"));
    }

    #[test]
    fn fastboot_fallback_plan() {
        assert!(is_partition_size_unavailable("fastboot: error: cannot get boot partition size"));
        assert!(!is_partition_size_unavailable("FAILED (remote: device locked)"));
        let plans = plan_fastboot_attempts(&["fb1".into(), "fb2".into()], "flash boot a.img", "123X");
        assert_eq!(plans.len(), 4);
        assert_eq!(plans[0].binary, "fb1");
        assert!(plans[0].used_force && plans[0].arguments.contains("-s 123X"));
        assert!(!plans[1].used_force);
    }
}
