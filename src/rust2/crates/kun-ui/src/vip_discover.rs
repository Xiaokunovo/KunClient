//! OPPO / 一加 VIP 包发现：按 C++ `OplusVipSession::discoverPackage` 的打分规则，
//! 在固件目录中识别 Programmer、Digest、Sign 三类文件。

use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone)]
pub struct VipPackage {
    pub directory: String,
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
        directory: dir.to_string_lossy().into_owned(),
        programmer: best_prog?.1.to_string_lossy().into_owned(),
        digest: best_digest?.1.to_string_lossy().into_owned(),
        sign: best_sign?.1.to_string_lossy().into_owned(),
    })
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
}
