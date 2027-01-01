//! 旧版用户数据迁移 —— 把 C++/Qt 版状态目录里的用户数据迁到 Rust 客户端使用的状态根。
//!
//! 兼容口径：
//!   · settings.json（camelCase 键，Rust `config::settings` 直接读）
//!   · credentials.dat（`KC2.` + DPAPI(JSON{username,password})，Rust `auth` 直接读）
//!   · fdl-account.dat / fdl-kami.dat（裸 DPAPI blob，原样复制）
//!   · subscription.dat（`KC1.` + XOR+Base64，密钥与 `billing_service` 相同）
//!   · flash-history.jsonl（JSONL，Rust `diag` 直接读）
//!   · cache/ logs/ preflash-backup/ update/ edl/ wallpapers/（整目录复制）
//!
//! 绝不覆盖比目标更新的文件；迁移后用 Rust 解析器逐个验证，坏文件只报告不冒充成功。

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct MigrationReport {
    pub copied: Vec<String>,
    pub skipped_newer: Vec<String>,
    pub already_present: Vec<String>,
    pub missing: Vec<String>,
    pub opaque: Vec<String>,
    pub verify_ok: Vec<String>,
    pub verify_failed: Vec<String>,
    pub errors: Vec<String>,
}

const FILE_NAMES: &[&str] = &[
    "settings.json",
    "settings.jso",
    "credentials.dat",
    "fdl-account.dat",
    "fdl-kami.dat",
    "subscription.dat",
    "flash-history.jsonl",
    "instance.id",
    "env-last.json",
    "limits.json",
    "kunclient-settings.json",
];

const DIR_NAMES: &[&str] = &["cache", "logs", "preflash-backup", "update", "edl", "wallpapers"];

/// 默认旧目录（C++/Qt 版）：%LOCALAPPDATA%\KunClient 与 %TEMP%\KunClient。
pub fn legacy_roots() -> Vec<PathBuf> {
    let lad = crate::config::paths::local_app_data();
    vec![lad.join("KunClient"), std::env::temp_dir().join("KunClient")]
}

/// 新状态根：KUN_STATE_ROOT 可覆盖，否则 %LOCALAPPDATA%\KunClientState。
pub fn target_root() -> PathBuf {
    crate::config::paths::root()
}

fn modified(path: &Path) -> std::time::SystemTime {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or(std::time::UNIX_EPOCH)
}

fn copy_file(src: &Path, dst: &Path, report: &mut MigrationReport) {
    if !src.exists() {
        report.missing.push(src.to_string_lossy().into_owned());
        return;
    }
    if dst.exists() {
        if modified(src) <= modified(dst) {
            // 目标不比源旧：保留目标（「以较新者为准」）。
            report.already_present.push(dst.to_string_lossy().into_owned());
            return;
        }
        // 源比目标新 → 覆盖目标（此前这里误落到 skipped_newer 并拒绝复制，与注释语义相反）。
        match std::fs::copy(src, dst) {
            Ok(_) => report.copied.push(dst.to_string_lossy().into_owned()),
            Err(e) => report.errors.push(format!("{}: {}", dst.display(), e)),
        }
        return;
    }
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::copy(src, dst) {
        Ok(_) => report.copied.push(dst.to_string_lossy().into_owned()),
        Err(e) => report.errors.push(format!("{}: {}", dst.display(), e)),
    }
}

fn copy_dir(src: &Path, dst: &Path, report: &mut MigrationReport) {
    if !src.is_dir() {
        return;
    }
    for entry in std::fs::read_dir(src).into_iter().flatten().flatten() {
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to, report);
        } else {
            copy_file(&from, &to, report);
        }
    }
}

/// 迁移： legacy roots → target root，先旧后新，新目录优先（同名以较新者为准）。
pub fn migrate_legacy_state(roots: &[PathBuf], target: &Path, dry_run: bool) -> MigrationReport {
    let mut report = MigrationReport::default();
    if dry_run {
        for root in roots {
            for name in FILE_NAMES {
                let p = root.join(name);
                if p.exists() {
                    report.copied.push(p.to_string_lossy().into_owned());
                }
            }
            for name in DIR_NAMES {
                let p = root.join(name);
                if p.is_dir() {
                    report.copied.push(p.to_string_lossy().into_owned());
                }
            }
        }
        return report;
    }
    let _ = std::fs::create_dir_all(target);
    for root in roots {
        for name in FILE_NAMES {
            copy_file(&root.join(name), &target.join(name), &mut report);
        }
        for name in DIR_NAMES {
            copy_dir(&root.join(name), &target.join(name), &mut report);
        }
    }
    verify_state(target, &mut report);
    report
}

/// 用 Rust 解析器验证目标目录里的旧格式文件是否可读。
pub fn verify_state(target: &Path, report: &mut MigrationReport) {
    let check = |name: &str, ok: bool, report: &mut MigrationReport| {
        if ok {
            report.verify_ok.push(name.to_string());
        } else {
            report.verify_failed.push(name.to_string());
        }
    };

    let settings = target.join("settings.json");
    check("settings.json", std::fs::read_to_string(&settings)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .map(|v| v.is_object())
        .unwrap_or(false), report);

    let history = target.join("flash-history.jsonl");
    check("flash-history.jsonl", std::fs::read_to_string(&history)
        .map(|t| {
            let lines: Vec<&str> = t.lines().filter(|l| !l.trim().is_empty()).collect();
            !lines.is_empty() && lines.iter().all(|l| crate::diag::parse_record_line(l).is_some())
        })
        .unwrap_or(false), report);

    let subscription = target.join("subscription.dat");
    check("subscription.dat", std::fs::read_to_string(&subscription)
        .ok()
        .and_then(|t| crate::billing_service::deobfuscate_cache(t.trim()))
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .map(|v| v.is_object())
        .unwrap_or(false), report);

    let credentials = target.join("credentials.dat");
    // 只验证能否解密出用户名；不打印用户名/密码。
    check("credentials.dat", crate::auth::load_remembered_credentials(&credentials).is_some(), report);

    for name in ["fdl-account.dat", "fdl-kami.dat"] {
        let p = target.join(name);
        // 这是更早的 C# 版 DPAPI blob（可能带旧版 entropy），源码已不在仓库；
        // 原样复制即完成迁移，但没有依据做解密校验——诚实标记为 opaque，不冒充成功。
        if std::fs::metadata(&p).map(|m| m.len() > 0).unwrap_or(false) {
            report.opaque.push(format!("{}（原样复制，旧版 entropy 未知，未解密校验）", name));
        }
    }
}

pub fn print_report(report: &MigrationReport) {
    println!("copied      : {}", report.copied.len());
    println!("present     : {}", report.already_present.len());
    println!("skipped newer: {}", report.skipped_newer.len());
    println!("missing     : {}", report.missing.len());
    for p in &report.copied {
        println!("  + {}", p);
    }
    for p in &report.opaque {
        println!("  ? {}", p);
    }
    println!("verify ok   : {}", report.verify_ok.join(", "));
    println!("verify FAIL : {}", report.verify_failed.join(", "));
    for e in &report.errors {
        println!("error       : {}", e);
    }
}
