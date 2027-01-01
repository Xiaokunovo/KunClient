//! OPPO / 一加 VIP 包发现：按 C++ `OplusVipSession::discoverPackage` 的打分规则，
//! 在固件目录中识别 Programmer、Digest、Sign 三类文件。
//!
//! 2026-12-17：独立「OPPO VIP 验证」菜单已移除，改成选择引导文件时自动识别。
//! 只有 OPPO / 一加（realme）引导包才启用 VIP；其他品牌即使目录里有同名小文件
//! 也不启用，并且选择普通引导时要清空上一次残留的 Digest/Sign。

use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone)]
pub struct VipPackage {
    /// 发现到的 Programmer 路径。UI 目前只用 digest/sign（引导由「资料目录」那一栏决定），
    /// 但发现规则本身必须返回它：单测靠它验证打分选中了哪个文件。
    #[allow(dead_code)]
    pub programmer: String,
    pub digest: String,
    pub sign: String,
}

fn ext_ok(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".elf", ".melf", ".mbn", ".bin"].iter().any(|e| lower.ends_with(e))
}

fn stem(path: &Path) -> String {
    path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// 在单个目录（可选递归一层子目录）中发现 VIP 三件套。
pub fn discover(dir: &Path, preferred_programmer: Option<&str>, recursive: bool) -> Option<VipPackage> {
    let mut files: Vec<PathBuf> = Vec::new();
    collect(dir, recursive, &mut files);

    let mut best_prog: Option<(i32, PathBuf)> = None;
    let mut best_digest: Option<(i32, PathBuf)> = None;
    let mut best_sign: Option<(i32, PathBuf)> = None;

    for path in files {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
        let s = stem(&path);
        if ext_ok(&name) {
            let mut score = 0;
            if name.contains("devprg") { score += 180; }
            if name.contains("programmer") { score += 160; }
            if name.contains("prog") { score += 120; }
            if name.contains("firehose") { score += 100; }
            if name.contains("ddr") { score += 30; }
            if name.contains("ufs") || name.contains("emmc") { score += 50; }
            if name.ends_with(".elf") { score += 20; }
            if name.ends_with(".melf") { score += 30; }
            if let Some(pref) = preferred_programmer {
                if path.to_string_lossy() == pref { score += 1000; }
            }
            if !s.contains("digest") && !s.contains("design") && !s.contains("signature")
                && !s.starts_with("sig") && !s.contains("_sig")
            {
                if best_prog.as_ref().map_or(true, |(b, _)| score > *b) {
                    best_prog = Some((score, path.clone()));
                }
            }
        }
        if name.ends_with(".bin") {
            let mut score = 0;
            if s.contains("digest") { score += 220; }
            if s == "digest" { score += 100; } else if s.starts_with("digest_") { score += 70; }
            if s.contains("design") { score += 150; }
            if s.contains("ufs") || s.contains("emmc") { score += 30; }
            if score > 0 && best_digest.as_ref().map_or(true, |(b, _)| score > *b) {
                best_digest = Some((score, path.clone()));
            }
            let mut ss = 0;
            if s.contains("signature") { ss += 240; }
            if s.contains("sign") { ss += 180; }
            if s.starts_with("sig") || s.ends_with("_sig") { ss += 120; }
            if s == "sign" { ss += 100; } else if s.starts_with("sign_") { ss += 70; }
            if ss > 0 && !s.contains("digest") && !s.contains("design")
                && best_sign.as_ref().map_or(true, |(b, _)| ss > *b)
            {
                best_sign = Some((ss, path));
            }
        }
    }

    Some(VipPackage {
        programmer: best_prog?.1.to_string_lossy().into_owned(),
        digest: best_digest?.1.to_string_lossy().into_owned(),
        sign: best_sign?.1.to_string_lossy().into_owned(),
    })
}

/// 判断文件名是否属于 OPPO VIP 的 Digest / Sign 配套文件。
fn is_digest_or_sign_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let s = Path::new(&n).file_stem().and_then(|v| v.to_str()).unwrap_or("");
    if n.ends_with(".bin") {
        s.contains("digest")
            || s.contains("design")
            || s.contains("sign")
            || s.contains("signature")
            || s.starts_with("sig")
            || s.ends_with("_sig")
    } else {
        false
    }
}

fn has_explicit_vip_pair(dir: &Path) -> bool {
    let mut files: Vec<PathBuf> = Vec::new();
    collect(dir, true, &mut files);
    let mut digest = false;
    let mut sign = false;
    for p in files {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
        let s = stem(&p);
        if name.ends_with(".bin") {
            if s.contains("digest") || s.contains("design") { digest = true; }
            if (s.contains("sign") || s.starts_with("sig") || s.ends_with("_sig")) && !s.contains("digest") && !s.contains("design") {
                sign = true;
            }
        }
    }
    digest && sign
}

/// 2026-12-17：选择引导文件时的统一自动识别入口。
///
/// - 选中的就是 Programmer：所在目录/路径带 OPPO/一加/oplus/realme/devprg 标记，
///   或者目录里明确同时有 Digest + Sign 配套文件 → 自动识别三件套；
/// - 选中的是 Digest / Sign 文件（兼容用户直接点这几个文件）：自动在同一目录
///   找回 Programmer，并把引导路径纠正为真正的引导文件；
/// - 非 OPPO/一加且没有 VIP 配套文件 → 返回 None（调用方应清空旧 VIP 状态）。
pub fn detect_for_programmer(selected: &str) -> Option<VipPackage> {
    let path = Path::new(selected);
    let dir = path.parent()?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let lower = selected.replace('\\', "/").to_ascii_lowercase();
    let selected_is_vip_part = is_digest_or_sign_name(name);
    let oplus_marked = ["oppo", "oplus", "oneplus", "realme", "devprg"]
        .iter()
        .any(|k| lower.contains(k));
    let vip_pair = has_explicit_vip_pair(dir);
    if !oplus_marked && !vip_pair && !selected_is_vip_part {
        return None;
    }

    let preferred = if selected_is_vip_part { None } else { Some(selected) };
    let mut pkg = discover(dir, preferred, true)?;
    if !selected_is_vip_part && path.is_file() {
        // 用户选的本来就是引导文件：尊重所选文件，不换别的。
        pkg.programmer = selected.to_string();
    }
    Some(pkg)
}

fn collect(dir: &Path, recursive: bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return; };
    let mut subdirs = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let p = entry.path();
        if p.is_dir() {
            if recursive { subdirs.push(p); }
        } else if p.is_file() {
            out.push(p);
        }
    }
    for d in subdirs {
        collect(&d, false, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_vip_triplet() {
        let dir = std::env::temp_dir().join(format!("kun-vip-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("DevprgProgrammer1.melf"), b"x");
        let _ = std::fs::write(dir.join("Digest_DDR.bin"), b"x");
        let _ = std::fs::write(dir.join("Sign_DDR.bin"), b"x");
        let pkg = discover(&dir, None, false).expect("应识别 VIP 三件套");
        assert!(pkg.programmer.contains("Programmer"));
        assert!(pkg.digest.contains("Digest"));
        assert!(pkg.sign.contains("Sign"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_for_programmer_accepts_oneplus_package_and_digest_selection() {
        let dir = std::env::temp_dir().join(format!("kun-vip-oneplus-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let prog = dir.join("prog_firehose_ddr.elf");
        let digest = dir.join("Digest_DDR.bin");
        let _ = std::fs::write(&prog, b"x");
        let _ = std::fs::write(&digest, b"x");
        let _ = std::fs::write(dir.join("Sign_DDR.bin"), b"x");

        let pkg = detect_for_programmer(&prog.to_string_lossy()).expect("OPPO/一加目录应自动识别 VIP");
        assert!(pkg.digest.ends_with("Digest_DDR.bin"));
        assert!(pkg.sign.ends_with("Sign_DDR.bin"));
        assert_eq!(pkg.programmer, prog.to_string_lossy());

        // 用户直接把 Digest 文件当引导选进来：自动纠正回真正的 programmer。
        let by_digest = detect_for_programmer(&digest.to_string_lossy()).expect("选 Digest 也能找齐三件套");
        assert_eq!(by_digest.programmer, prog.to_string_lossy());
        assert!(by_digest.sign.ends_with("Sign_DDR.bin"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_for_programmer_skips_ordinary_qualcomm_programmer() {
        let dir = std::env::temp_dir().join(format!("kun-vip-qualcomm-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let prog = dir.join("prog_firehose_ddr.elf");
        let _ = std::fs::write(&prog, b"x");
        assert!(
            detect_for_programmer(&prog.to_string_lossy()).is_none(),
            "普通高通引导不应启用 OPPO/一加 VIP"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
