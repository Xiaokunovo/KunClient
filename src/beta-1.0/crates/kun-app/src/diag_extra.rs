//! 诊断包 / 刷前备份 / 成就 / 黄历 / 日志收集 / 日志上报 —— 移植自 `kc/diag/` 剩余模块。
//!
//! 全部为纯逻辑或可注入 IO：不碰 UI、不自动联网；刷前备份「失败即阻止」由调用方据结果决定。

use std::path::{Path, PathBuf};

use base64::Engine;
use serde_json::{json, Value};

use crate::diag::FlashStats;
use crate::net::ApiClient;

pub fn unix_now_ms() -> i64 {
    crate::time_util::unix_now_ms()
}

// ───────────────────── DiagnosticBundle ─────────────────────

#[derive(Debug, Clone, Default)]
pub struct BundleResult {
    pub ok: bool,
    pub path: String,
    pub error: String,
    pub log_file_count: i32,
    pub total_bytes: i64,
}

/// `KunClient-诊断-YYYYMMDD-HHmmss.zip`（纯函数，UTC）。
pub fn suggested_bundle_name(now_ms: i64) -> String {
    let secs = now_ms.max(0) / 1000;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = crate::diag::civil_from_days(days);
    format!(
        "KunClient-诊断-{:04}{:02}{:02}-{:02}{:02}{:02}.zip",
        y,
        m,
        d,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// system-info.txt 正文（键值对，纯函数；不采集任何敏感信息）。
pub fn build_system_info_text(app_version: &str, extra_meta: &Value, log_directory: &Path) -> String {
    let mut lines = vec![
        format!("appVersion={}", app_version),
        format!("os={}", std::env::consts::OS),
        format!("arch={}", std::env::consts::ARCH),
        format!("generatedAtMs={}", unix_now_ms()),
        format!("logDirectory={}", log_directory.display()),
    ];
    if let Some(obj) = extra_meta.as_object() {
        let mut keys: Vec<&String> = obj.keys().collect();
        keys.sort();
        for key in keys {
            let value = match obj.get(key).unwrap() {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            lines.push(format!("meta.{}={}", key, value.replace(['\r', '\n'], " ")));
        }
    }
    lines.join("\n")
}

/// 最近 5 个日志文件、累计 ≤ 2 MiB（与 LogCollector 同口径）。
pub fn collect_recent_logs(log_dir: &Path) -> Vec<PathBuf> {
    const MAX_FILES: usize = 5;
    const MAX_BYTES: u64 = 2 * 1024 * 1024;
    let Ok(entries) = std::fs::read_dir(log_dir) else { return Vec::new() };
    let mut files: Vec<(i64, PathBuf, u64)> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            let modified = meta.modified().ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            Some((modified, e.path(), meta.len()))
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out = Vec::new();
    let mut total = 0u64;
    for (_, path, len) in files {
        if out.len() >= MAX_FILES || total + len > MAX_BYTES {
            continue;
        }
        total += len;
        out.push(path);
    }
    out
}

pub fn write_diagnostic_bundle(
    target_zip: &Path,
    app_version: &str,
    extra_meta: &Value,
    log_dir: &Path,
) -> BundleResult {
    let mut result = BundleResult::default();
    if let Some(parent) = target_zip.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            result.error = "创建诊断包目录失败".to_string();
            return result;
        }
    }
    let logs = collect_recent_logs(log_dir);
    let tmp = target_zip.with_extension("zip.tmp");
    let build = (|| -> Result<(i32, i64), String> {
        let file = std::fs::File::create(&tmp).map_err(|e| format!("创建诊断包失败: {}", e))?;
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let mut total = 0i64;
        for path in &logs {
            let name = format!("logs/{}", path.file_name().and_then(|n| n.to_str()).unwrap_or("log"));
            let data = std::fs::read(path).map_err(|e| format!("读取日志失败: {}", e))?;
            total += data.len() as i64;
            zip.start_file(name, opts).map_err(|e| format!("写入诊断包失败: {}", e))?;
            std::io::Write::write_all(&mut zip, &data).map_err(|e| format!("写入诊断包失败: {}", e))?;
        }
        let info = build_system_info_text(app_version, extra_meta, log_dir);
        total += info.len() as i64;
        zip.start_file("system-info.txt", opts).map_err(|e| format!("写入诊断包失败: {}", e))?;
        std::io::Write::write_all(&mut zip, info.as_bytes()).map_err(|e| format!("写入诊断包失败: {}", e))?;
        zip.finish().map_err(|e| format!("关闭诊断包失败: {}", e))?;
        Ok((logs.len() as i32, total))
    })();
    match build {
        Ok((count, bytes)) => {
            if std::fs::rename(&tmp, target_zip).is_err() {
                result.error = "重命名诊断包失败".to_string();
                return result;
            }
            result.ok = true;
            result.path = target_zip.to_string_lossy().into_owned();
            result.log_file_count = count;
            result.total_bytes = bytes;
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            result.error = e;
        }
    }
    result
}

// ───────────────────── PreFlashBackup ─────────────────────

pub const GPT_TARGET_NAME: &str = "__gpt__";
/// 默认不按单分区大小筛选备份目标（0 = 不设上限）。
/// 流式回读的内存占用与分区大小无关，大分区只要磁盘放得下就能备份。
pub const DEFAULT_SIZE_CAP_BYTES: i64 = 0;

pub fn default_key_partitions() -> Vec<&'static str> {
    vec![
        "boot", "init_boot", "vendor_boot", "dtbo", "recovery", "vbmeta", "misc", "persist", "modem", "efs",
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupTarget {
    pub name: String,
    pub size_bytes: i64,
    pub is_gpt: bool,
}

#[derive(Debug, Clone, Default)]
pub struct BackupPlan {
    pub targets: Vec<BackupTarget>,
    pub skipped: Vec<String>,
    pub total_bytes: i64,
}

pub fn build_backup_plan(partitions: &[(String, i64)], size_cap: i64, include_gpt: bool) -> BackupPlan {
    // 0 / 负数 = 不限制大小；仅当调用方显式传入正数时才按该阈值筛选（兼容参数）。
    let cap = (size_cap > 0).then_some(size_cap);
    let mut plan = BackupPlan::default();
    if include_gpt {
        plan.targets.push(BackupTarget { name: GPT_TARGET_NAME.to_string(), size_bytes: 34 * 2 * 512, is_gpt: true });
    }
    let keys = default_key_partitions();
    for (name, size) in partitions {
        if keys.iter().any(|k| *k == name) {
            if let Some(cap) = cap {
                if *size > cap {
                    plan.skipped.push(format!("{}：超过 {} MiB 上限", name, cap / 1024 / 1024));
                    continue;
                }
            }
            plan.total_bytes += *size;
            plan.targets.push(BackupTarget { name: name.clone(), size_bytes: *size, is_gpt: false });
        }
    }
    plan.total_bytes += plan.targets.iter().filter(|t| t.is_gpt).map(|t| t.size_bytes).sum::<i64>();
    plan
}

pub fn sanitize_device_tag(tag: &str) -> String {
    tag.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect::<String>()
        .chars()
        .take(48)
        .collect()
}

pub fn create_backup_dir(root: &Path, device_tag: &str) -> Result<PathBuf, String> {
    let name = format!("{}_{}", unix_now_ms(), sanitize_device_tag(device_tag));
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建备份目录失败: {}", e))?;
    Ok(dir)
}

pub fn write_manifest(dir: &Path, files: &[Value], device_info: &str) -> Result<(), String> {
    let doc = json!({
        "createdAtMs": unix_now_ms(),
        "deviceInfo": device_info,
        "files": files,
    });
    let path = dir.join("manifest.json");
    std::fs::write(path, serde_json::to_vec_pretty(&doc).unwrap_or_default())
        .map_err(|e| format!("写 manifest 失败: {}", e))
}

pub fn prune_old_backups(root: &Path, keep_count: usize) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else { return 0 };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.path())
        .collect();
    dirs.sort_by(|a, b| b.file_name().cmp(&a.file_name())); // 目录名以时间戳开头
    let mut removed = 0;
    for dir in dirs.into_iter().skip(keep_count) {
        if std::fs::remove_dir_all(dir).is_ok() {
            removed += 1;
        }
    }
    removed
}

// ───────────────────── Achievements ─────────────────────

#[derive(Debug, Clone)]
pub struct Achievement {
    pub id: &'static str,
    pub title: &'static str,
    pub desc: &'static str,
    pub icon_key: &'static str,
    pub threshold: i64,
    pub progress: i64,
    pub unlocked: bool,
}

fn achievement_defs() -> Vec<(&'static str, &'static str, &'static str, &'static str, i64, fn(&FlashStats) -> i64)> {
    vec![
        ("first_flash", "初次上手", "完成 1 次刷机", "Home", 1, |s| s.total),
        ("ten_flashes", "熟能生巧", "累计 10 次刷机", "Flash", 10, |s| s.total),
        ("hundred_flashes", "刷机狂人", "累计 100 次刷机", "Flash", 100, |s| s.total),
        ("five_streak", "一气呵成", "连续 5 次成功", "Shield", 5, |s| s.best_streak),
        ("night_owl", "夜猫子", "夜间刷机 3 次", "Moon", 3, |s| s.night_ops),
        ("collector", "收藏家", "刷过 5 种不同机型", "Device", 5, |s| s.distinct_devices),
    ]
}

pub fn evaluate_achievements(stats: &FlashStats) -> Vec<Achievement> {
    achievement_defs()
        .into_iter()
        .map(|(id, title, desc, icon_key, threshold, progress)| {
            let p = progress(stats);
            Achievement { id, title, desc, icon_key, threshold, progress: p, unlocked: p >= threshold }
        })
        .collect()
}

pub fn unlocked_count(list: &[Achievement]) -> usize {
    list.iter().filter(|a| a.unlocked).count()
}

// ───────────────────── Fortune（确定性娱乐） ─────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailyFortune {
    pub date: String,
    pub index: i64,
    pub rating: String,
    pub verdict: String,
    pub do_list: Vec<String>,
    pub dont_list: Vec<String>,
    pub lucky_partition: String,
    pub lucky_number: i64,
}

/// 同一天必须同签（FNV-1a over YYYY-MM-DD，纯确定性）。
pub fn fortune_for_date(date: &str) -> DailyFortune {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in date.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    let index = (hash % 101) as i64;
    let (rating, verdict) = match index {
        85..=100 => ("大吉", "宜刷机，宜备份，宜一次过"),
        65..=84 => ("吉", "稳扎稳打，备份先行"),
        40..=64 => ("平", "按部就班，别赶时间"),
        20..=39 => ("小凶", "今日宜观望，少折腾"),
        _ => ("凶", "劝你改天，别和 brick 赌气"),
    };
    let partitions = ["boot", "recovery", "vbmeta", "persist", "modem", "system", "vendor", "dtbo"];
    let lucky_number = (hash % 99 + 1) as i64;
    DailyFortune {
        date: date.to_string(),
        index,
        rating: rating.to_string(),
        verdict: verdict.to_string(),
        do_list: vec!["备份 GPT".into(), "核对机型".into(), "充满电".into()],
        dont_list: vec!["强刷未知包".into(), "中途拔线".into(), "跳过校验".into()],
        lucky_partition: partitions[(hash as usize / 101) % partitions.len()].to_string(),
        lucky_number,
        }
}

// ───────────────────── LogUploadService ─────────────────────

pub const MAX_UPLOAD_BYTES: usize = 8 * 1024 * 1024;

pub trait LogUploader {
    fn upload(&mut self, bytes: &[u8]) -> Result<String, String>;
}

pub struct LogUploadService<U: LogUploader> {
    uploader: U,
}

impl<U: LogUploader> LogUploadService<U> {
    pub fn new(uploader: U) -> Self {
        Self { uploader }
    }
    /// 超过 8 MiB 直接拒绝（不上传、不截断），返回可展示原因。
    pub fn upload_log(&mut self, bytes: &[u8]) -> Result<String, String> {
        if bytes.len() > MAX_UPLOAD_BYTES {
            return Err(format!("日志超过 {} MiB 上限，请先压缩或拆分", MAX_UPLOAD_BYTES / 1024 / 1024));
        }
        self.uploader.upload(bytes)
    }
}

// ───────────────────── 真实日志上报（/api/v2/client/logs） ─────────────────────

pub const LOG_UPLOAD_MAX_FILES: usize = 5;
// 2026-12-22：整份会话日志不再截断（旧版单文件 1 MiB / 合计 2 MiB 会把大日志直接拒掉）。
pub const LOG_UPLOAD_MAX_SINGLE_BYTES: usize = 4 * 1024 * 1024;
pub const LOG_UPLOAD_MAX_TOTAL_BYTES: usize = 8 * 1024 * 1024;

/// 服务端口径：`^[\w.-]{1,64}$`（只允许单段文件名，不含路径分隔符）。
pub fn valid_log_file_name(name: &str) -> bool {
    let len = name.chars().count();
    len >= 1 && len <= 64 && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == '-')
}

/// 读取并校验本地日志文件：文件名只看 basename，单文件 ≤4 MiB，总量 ≤8 MiB，最多 5 个。
pub fn prepare_log_files(paths: &[PathBuf]) -> Result<Vec<(String, Vec<u8>)>, String> {
    if paths.len() > LOG_UPLOAD_MAX_FILES {
        return Err("一次最多上传 5 个日志文件".to_string());
    }
    let mut out = Vec::with_capacity(paths.len());
    let mut total = 0usize;
    for path in paths {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| "日志文件名非法".to_string())?;
        if !valid_log_file_name(name) {
            return Err("日志文件名非法".to_string());
        }
        let bytes = std::fs::read(path).map_err(|e| format!("读取日志失败：{}", e))?;
        if bytes.is_empty() {
            continue;
        }
        if bytes.len() > LOG_UPLOAD_MAX_SINGLE_BYTES {
            return Err("单个日志文件不能超过 4 MiB".to_string());
        }
        total += bytes.len();
        if total > LOG_UPLOAD_MAX_TOTAL_BYTES {
            return Err("日志总大小不能超过 8 MiB".to_string());
        }
        out.push((name.to_string(), bytes));
    }
    Ok(out)
}

/// 组装服务端要求的 body：`{build,note,files:[{name,content}]}`，content 为 base64。
pub fn build_log_upload_payload(
    files: &[(String, Vec<u8>)],
    build: &str,
    note: &str,
) -> Result<Value, String> {
    if files.is_empty() || files.len() > LOG_UPLOAD_MAX_FILES {
        return Err("一次最多上传 5 个日志文件".to_string());
    }
    let mut entries = Vec::with_capacity(files.len());
    let mut total = 0usize;
    for (name, bytes) in files {
        if !valid_log_file_name(name) {
            return Err("日志文件名非法".to_string());
        }
        if bytes.is_empty() {
            continue;
        }
        if bytes.len() > LOG_UPLOAD_MAX_SINGLE_BYTES {
            return Err("单个日志文件不能超过 4 MiB".to_string());
        }
        total += bytes.len();
        if total > LOG_UPLOAD_MAX_TOTAL_BYTES {
            return Err("日志总大小不能超过 8 MiB".to_string());
        }
        entries.push(json!({
            "name": name,
            "content": base64::engine::general_purpose::STANDARD.encode(bytes),
        }));
    }
    if entries.is_empty() {
        return Err("没有要上传的日志文件".to_string());
    }
    Ok(json!({
        "build": build.chars().take(40).collect::<String>(),
        "note": note.chars().take(500).collect::<String>(),
        "files": entries,
    }))
}

/// 从服务端 `{success:true,message,data:{id,size}}` 中提取可展示结果。
pub fn upload_response_message(body: &[u8]) -> Result<String, String> {
    let doc: Value = serde_json::from_slice(body).map_err(|_| "服务器返回格式异常".to_string())?;
    let message = doc.get("message").and_then(Value::as_str).unwrap_or("").trim().to_string();
    let id = doc
        .get("data")
        .and_then(|d| d.get("id"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if doc.get("success").and_then(Value::as_bool) == Some(false) {
        return Err(if message.is_empty() { "日志上传失败".to_string() } else { message });
    }
    match (message.is_empty(), id > 0) {
        (true, true) => Ok(format!("日志已上传（#{}）", id)),
        (false, true) => Ok(format!("{}（#{}）", message, id)),
        (true, false) => Ok("日志已上传".to_string()),
        (false, false) => Ok(message),
    }
}

/// 真实上传器：复用 ApiClient 的签名 / 登录态，POST `/api/v2/client/logs`。
pub struct ApiClientLogUploader {
    client: ApiClient,
}

impl ApiClientLogUploader {
    pub fn new(base_url: &str) -> Self {
        Self { client: ApiClient::new(base_url) }
    }

    pub fn with_client(client: ApiClient) -> Self {
        Self { client }
    }

    /// `token` 可以是裸 token，也可以是完整的 `Bearer ...` 值。
    pub fn set_auth_token(&mut self, token: &str) {
        let token = token.trim();
        if token.is_empty() {
            return;
        }
        if token.get(..7).map(|p| p.eq_ignore_ascii_case("Bearer ")).unwrap_or(false) {
            self.client.set_auth_token(token);
        } else {
            self.client.set_auth_token(&format!("Bearer {}", token));
        }
    }

    pub fn client(&self) -> &ApiClient {
        &self.client
    }

    pub fn client_mut(&mut self) -> &mut ApiClient {
        &mut self.client
    }
}

impl LogUploader for ApiClientLogUploader {
    fn upload(&mut self, bytes: &[u8]) -> Result<String, String> {
        // /api/v2/client/logs 需要 X-Sig 签名会话；调用方只给了 token，这里补握手。
        if !self.client.signed_in() {
            self.client.ensure_session().map_err(|e| format!("连接服务器失败：{e}"))?;
        }
        let result = self.client.post_json("/api/v2/client/logs", bytes);
        if !result.ok {
            let body_message = upload_response_message(&result.body).err().unwrap_or_default();
            return Err(if body_message.is_empty() {
                if result.error.is_empty() { format!("日志上传失败（HTTP {}）", result.status) } else { result.error }
            } else {
                body_message
            });
        }
        upload_response_message(&result.body)
    }
}

/// 便捷入口：读文件 → 校验 → base64 → 上传，返回服务端 message / id。
pub fn upload_log_files(
    base_url: &str,
    auth_token: Option<&str>,
    paths: &[PathBuf],
    build: &str,
    note: &str,
) -> Result<String, String> {
    let files = prepare_log_files(paths)?;
    let payload = build_log_upload_payload(&files, build, note)?;
    let bytes = serde_json::to_vec(&payload).map_err(|e| format!("日志组包失败：{}", e))?;
    let mut uploader = ApiClientLogUploader::new(base_url);
    if let Some(token) = auth_token {
        uploader.set_auth_token(token);
    }
    uploader.upload(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_name_and_system_info() {
        let name = suggested_bundle_name(1_760_000_000_000);
        assert!(name.starts_with("KunClient-诊断-"));
        assert!(name.ends_with(".zip"));
        let info = build_system_info_text("3.1.7", &json!({ "note": "x\ny" }), Path::new("/tmp/logs"));
        assert!(info.contains("appVersion=3.1.7"));
        assert!(info.contains("meta.note=x y"));
    }

    #[test]
    fn bundle_writes_logs_and_info() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(logs.join("a.log"), "hello").unwrap();
        std::fs::write(logs.join("b.log"), "world").unwrap();
        let target = dir.path().join("bundle.zip");
        let r = write_diagnostic_bundle(&target, "3.1.7", &json!({}), &logs);
        assert!(r.ok, "{:?}", r);
        assert_eq!(r.log_file_count, 2);
        let names = crate::tools::ZipTool::list(&target).unwrap();
        assert!(names.contains(&"system-info.txt".to_string()));
        assert!(names.iter().any(|n| n.starts_with("logs/")));
    }

    #[test]
    fn backup_plan_and_manifest() {
        let parts = vec![
            ("boot".to_string(), 64 * 1024 * 1024),
            ("modem".to_string(), 4 * 1024 * 1024 * 1024),
            ("persist".to_string(), 8 * 1024 * 1024),
        ];
        let plan = build_backup_plan(&parts, DEFAULT_SIZE_CAP_BYTES, true);
        // 默认不再按 256 MiB 丢大分区：GPT + boot + modem(4 GiB) + persist 全部入计划。
        assert_eq!(plan.targets.len(), 4);
        assert!(plan.skipped.is_empty());
        assert!(plan.targets.iter().any(|t| t.name == "modem"));
        // 显式阈值仍作为兼容参数生效（不是默认行为）。
        let capped = build_backup_plan(&parts, 256 * 1024 * 1024, true);
        assert_eq!(capped.targets.len(), 3);
        assert!(capped.skipped.iter().any(|s| s.contains("modem")));
        assert!(plan.targets.iter().any(|t| t.is_gpt));
        let dir = tempfile::tempdir().unwrap();
        let backup = create_backup_dir(dir.path(), "COM7/小米 123").unwrap();
        write_manifest(&backup, &[json!({ "name": "boot" })], "小米 123").unwrap();
        assert!(backup.join("manifest.json").exists());
        assert_eq!(prune_old_backups(dir.path(), 0), 1);
    }

    #[test]
    fn achievements_and_fortune_are_deterministic() {
        let stats = FlashStats { total: 12, best_streak: 6, night_ops: 3, distinct_devices: 5, ..Default::default() };
        let list = evaluate_achievements(&stats);
        assert!(unlocked_count(&list) >= 4);
        let a = fortune_for_date("2026-11-20");
        let b = fortune_for_date("2026-11-20");
        assert_eq!(a, b);
        assert!((0..=100).contains(&a.index));
        assert!(!a.rating.is_empty());
    }

    struct FakeUploader;
    impl LogUploader for FakeUploader {
        fn upload(&mut self, _bytes: &[u8]) -> Result<String, String> { Ok("id".into()) }
    }

    #[test]
    fn log_upload_size_cap() {
        let mut svc = LogUploadService::new(FakeUploader);
        assert!(svc.upload_log(b"small").is_ok());
        assert!(svc.upload_log(&vec![0u8; MAX_UPLOAD_BYTES + 1]).is_err());
    }

    #[test]
    fn log_payload_validates_names_and_sizes() {
        let good = vec![("app.log".to_string(), b"hello".to_vec())];
        let payload = build_log_upload_payload(&good, "3.1.7", "note").unwrap();
        assert_eq!(payload["build"], "3.1.7");
        assert_eq!(payload["note"], "note");
        assert_eq!(payload["files"][0]["name"], "app.log");
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(payload["files"][0]["content"].as_str().unwrap())
            .unwrap();
        assert_eq!(decoded, b"hello");

        let bad_name = vec![("../evil.log".to_string(), b"x".to_vec())];
        assert!(build_log_upload_payload(&bad_name, "b", "").is_err());
        let spaced = vec![("a b.log".to_string(), b"x".to_vec())];
        assert!(build_log_upload_payload(&spaced, "b", "").is_err());
        let too_big = vec![("big.log".to_string(), vec![0u8; LOG_UPLOAD_MAX_SINGLE_BYTES + 1])];
        assert!(build_log_upload_payload(&too_big, "b", "").is_err());
        assert!(build_log_upload_payload(&[], "b", "").is_err());
    }

    #[test]
    fn prepare_log_files_enforces_limits() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("app.log");
        std::fs::write(&good, b"ok").unwrap();
        assert_eq!(prepare_log_files(&[good.clone()]).unwrap().len(), 1);

        let bad = dir.path().join("bad name.log");
        std::fs::write(&bad, b"x").unwrap();
        assert!(prepare_log_files(&[bad]).is_err());

        let big = dir.path().join("big.log");
        std::fs::write(&big, vec![0u8; LOG_UPLOAD_MAX_SINGLE_BYTES + 1]).unwrap();
        assert!(prepare_log_files(&[big]).is_err());

        let many: Vec<PathBuf> = (0..LOG_UPLOAD_MAX_FILES + 1).map(|_| good.clone()).collect();
        assert!(prepare_log_files(&many).is_err());
    }

    #[test]
    fn upload_response_parses_message_and_id() {
        let ok = json!({
            "success": true,
            "message": "日志已上传，谢谢！",
            "data": { "id": 7, "size": 12 }
        });
        let bytes = serde_json::to_vec(&ok).unwrap();
        assert_eq!(upload_response_message(&bytes).unwrap(), "日志已上传，谢谢！（#7）");
        let err = json!({ "success": false, "message": "上传太频繁" });
        let bytes = serde_json::to_vec(&err).unwrap();
        assert!(upload_response_message(&bytes).is_err());
        assert!(upload_response_message(b"not json").is_err());
    }
}
