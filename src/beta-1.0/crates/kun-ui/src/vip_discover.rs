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

/// Programmer1 是官方包的规范入口；Programmer2/3/4 通常是另一条证书链 / 硬件版本的备用引导
/// （对齐 C++ `numberedProgrammerPriority`：`(devprg)?programmer(\d+)$` → max(1, 100 - n)）。
/// 之前没做这个加权，同名不同编号的 DevprgProgrammer1..4 打分一样，谁被 `read_dir` 先列出来
/// 就选谁 —— 可能挑到 4 号引导去配 1 号的 Digest/Sign，自动识别出来的 VIP 直接对不上。
fn numbered_programmer_priority(stem: &str) -> i32 {
    let digits_len = stem.chars().rev().take_while(|c| c.is_ascii_digit()).count();
    if digits_len == 0 {
        return 0;
    }
    let prefix = &stem[..stem.len() - digits_len];
    if !prefix.ends_with("programmer") {
        return 0;
    }
    match stem[stem.len() - digits_len..].parse::<i32>() {
        Ok(n) => (100 - n).max(1),
        Err(_) => 0,
    }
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
            score += numbered_programmer_priority(&s);
            if let Some(pref) = preferred_programmer {
                if path.to_string_lossy() == pref { score += 1000; }
            }
            if score > 0
                && !s.contains("digest") && !s.contains("design") && !s.contains("signature")
                && !s.starts_with("sig") && !s.contains("_sig")
            {
                if best_prog.as_ref().map_or(true, |(b, _)| score > *b) {
                    best_prog = Some((score, path.clone()));
                }
            }
        }
        // Digest 既可能是 .bin 也可能是 .elf（免授权整合包里 Digest.elf / digest.elf 很常见）；
        // Sign 仍只认 .bin（sig.bin / Sign.bin）。
        if name.ends_with(".bin") || name.ends_with(".elf") {
            let mut score = 0;
            if s.contains("digest") { score += 220; }
            if s == "digest" { score += 100; } else if s.starts_with("digest_") { score += 70; }
            if s.contains("design") { score += 150; }
            if s.contains("ufs") || s.contains("emmc") { score += 30; }
            if score > 0 && best_digest.as_ref().map_or(true, |(b, _)| score > *b) {
                best_digest = Some((score, path.clone()));
            }
        }
        if name.ends_with(".bin") {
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
    if n.ends_with(".elf") {
        // Digest.elf / digest.elf（免授权整合包里的 OPLUS digest 表）
        return s.contains("digest") || s.contains("design");
    }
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
        if name.ends_with(".bin") || name.ends_with(".elf") {
            if s.contains("digest") || s.contains("design") { digest = true; }
        }
        // Sign 只认 .bin（Sign.bin / sig.bin）：.elf 里带 sign 字样的可能是别的镜像
        if name.ends_with(".bin")
            && (s.contains("sign") || s.starts_with("sig") || s.ends_with("_sig"))
            && !s.contains("digest")
            && !s.contains("design")
        {
            sign = true;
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

/// 多选引导文件时，从用户选中的一组文件里挑出真正要发给设备的 Programmer。
///
/// 文件对话框支持一次选多个文件（例如同时选中 Programmer + Digest + Sign，或
/// 同一目录里多个编号的 DevprgProgrammer1..4）：
///   · 跳过 Digest / Sign 这类配套文件；
///   · 优先 9008 多镜像清单（.xml）、devprg / programmer / firehose 关键字，
///     编号引导沿用 `numbered_programmer_priority`（Programmer1 优先）；
///   · 都不明显时退回第一个文件，不丢掉用户的选择。
///
/// 真正的 VIP 三件套仍然交给 [`detect_for_programmer`] 按目录自动识别。
pub fn pick_programmer_from_selection(paths: &[String]) -> Option<String> {
    let mut best: Option<(i32, String)> = None;
    for p in paths {
        let path = Path::new(p);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if is_digest_or_sign_name(&name) {
            continue;
        }
        // 用户点选了 8e5 多镜像包里的单个 `prog_firehose_ddr.elf`：该目录的
        // `qsahara_device_programmer.xml` 才是真正入口（8 个镜像缺一不可）。
        // 旧逻辑只看被选中的文件，直接发单 ELF 会被 BootROM 拒绝（0x29）。
        let (candidate, sibling_xml) = if name.ends_with(".xml") {
            (p.clone(), false)
        } else if let Some(xml) = sibling_multi_image_manifest_for(path) {
            (xml, true)
        } else {
            (p.clone(), false)
        };
        let s = stem(path);
        let mut score = 0;
        if sibling_xml {
            score += 400;
        }
        if name.ends_with(".xml") {
            score += 300;
        }
        if name.contains("devprg") {
            score += 180;
        }
        if name.contains("programmer") {
            score += 160;
        }
        if name.contains("prog") {
            score += 120;
        }
        if name.contains("firehose") {
            score += 100;
        }
        if name.contains("ddr") {
            score += 30;
        }
        if name.contains("ufs") || name.contains("emmc") {
            score += 50;
        }
        if name.ends_with(".elf") {
            score += 20;
        }
        if name.ends_with(".melf") {
            score += 30;
        }
        score += numbered_programmer_priority(&s);
        if score == 0 {
            score = 1;
        }
        if best.as_ref().map_or(true, |(b, _)| score > *b) {
            best = Some((score, candidate));
        }
    }
    best.map(|(_, p)| p).or_else(|| paths.first().cloned())
}

/// 选中的单个引导文件是否属于同目录的 `qsahara_device_programmer.xml` 多镜像清单；
/// 是则返回清单路径（让调用方改用整份清单，而不是只发一个 ELF）。
fn sibling_multi_image_manifest_for(selected: &Path) -> Option<String> {
    if !selected.is_file() {
        return None;
    }
    let file_name = selected.file_name()?.to_string_lossy().to_ascii_lowercase();
    let parent = selected.parent()?;
    let entries = std::fs::read_dir(parent).ok()?;
    for entry in entries.filter_map(|e| e.ok()) {
        let candidate = entry.path();
        if !candidate.is_file() || !kun_app::sahara_programmer::is_programmer_xml(&candidate) {
            continue;
        }
        let Ok(manifest) = kun_app::sahara_programmer::load(&candidate) else {
            continue;
        };
        let references_selected = manifest.images.iter().any(|(_, image)| {
            image
                .file_name()
                .map(|n| n.to_string_lossy().eq_ignore_ascii_case(&file_name))
                .unwrap_or(false)
        });
        if references_selected {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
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

    /// 真实 OPPO 包里有 DevprgProgrammer1..4.melf 多个引导，规范入口是 1 号；
    /// 打分相同也不能按 read_dir 顺序随便挑（挑到 4 号会配错 Digest/Sign）。
    #[test]
    fn prefers_programmer1_among_numbered_devprg_files() {
        let dir = std::env::temp_dir().join(format!("kun-vip-numbered-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 故意先写 2/3/4 再写 1：验证不是按文件枚举顺序选
        for n in [2, 3, 4, 1] {
            std::fs::write(dir.join(format!("DevprgProgrammer{n}.melf")), b"x").unwrap();
        }
        std::fs::write(dir.join("Digest_DDR.bin"), b"x").unwrap();
        std::fs::write(dir.join("Sign_DDR.bin"), b"x").unwrap();
        let pkg = discover(&dir, None, false).expect("应识别 VIP 三件套");
        assert!(pkg.programmer.ends_with("DevprgProgrammer1.melf"), "选中的引导：{}", pkg.programmer);
        assert_eq!(numbered_programmer_priority("devprgprogrammer1"), 99);
        assert_eq!(numbered_programmer_priority("prog_firehose_ddr"), 0);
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

    /// 免授权引导整合包里的 OPPO 目录常见两种命名：
    ///   · Firehose.melf + Digest.elf + Sign.bin（Digest 是 .elf）
    ///   · devprg.elf + digest.elf + sig.bin（全小写，Sign 叫 sig.bin）
    /// 云端引导缓存目录名（欧加/…）里不含 oppo 字样，必须靠 Digest+Sign 组合识别。
    /// 多选引导文件：同时选中配套文件与多个编号引导时，要挑出真正的 Programmer1。
    #[test]
    fn multi_selection_picks_programmer_and_skips_sidecars() {
        let picks = |list: &[&str]| -> Vec<String> {
            list.iter().map(|s| s.to_string()).collect()
        };
        let files = picks(&[
            r"C:\fw\Digest_DDR.bin",
            r"C:\fw\DevprgProgrammer3.melf",
            r"C:\fw\Sign_DDR.bin",
            r"C:\fw\DevprgProgrammer1.melf",
        ]);
        assert_eq!(
            pick_programmer_from_selection(&files).as_deref(),
            Some(r"C:\fw\DevprgProgrammer1.melf")
        );
        // 多镜像清单（.xml）优先级最高
        let with_xml = picks(&[
            r"C:\fw\firehose.elf",
            r"C:\fw\qsahara_device_programmer.xml",
        ]);
        assert_eq!(
            pick_programmer_from_selection(&with_xml).as_deref(),
            Some(r"C:\fw\qsahara_device_programmer.xml")
        );
        // 普通命名选一个时保持原选择
        let single = picks(&[r"C:\fw\my_loader.bin"]);
        assert_eq!(
            pick_programmer_from_selection(&single).as_deref(),
            Some(r"C:\fw\my_loader.bin")
        );
        // 空选择返回 None
        assert!(pick_programmer_from_selection(&[]).is_none());
    }

    /// 真机回归（2026-12-26，Y700 8e5 多镜像包）：只点选了目录里的
    /// `prog_firehose_ddr.elf` 时，必须自动切换到同目录的
    /// `qsahara_device_programmer.xml`，否则会漏发其余 7 个镜像。
    #[test]
    fn selecting_single_elf_switches_to_sibling_multi_image_manifest() {
        let dir = std::env::temp_dir().join(format!("kun-y700-multi-pick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let xml = dir.join("qsahara_device_programmer.xml");
        std::fs::write(
            &xml,
            r#"<sahara_config><images>
                 <image image_id="59" image_path="sequencer_ram.elf"/>
                 <image image_id="13" image_path="prog_firehose_ddr.elf"/>
               </images></sahara_config>"#,
        )
        .unwrap();
        let prog = dir.join("prog_firehose_ddr.elf");
        std::fs::write(&prog, b"x").unwrap();
        std::fs::write(dir.join("sequencer_ram.elf"), b"x").unwrap();

        let picked = pick_programmer_from_selection(&[prog.to_string_lossy().into_owned()])
            .expect("应返回多镜像清单");
        assert_eq!(
            Path::new(&picked).file_name().unwrap().to_string_lossy().to_ascii_lowercase(),
            "qsahara_device_programmer.xml",
            "单 ELF 属于多镜像清单时应改用清单：{picked}"
        );
        // 目录里没有清单时仍保持原选择（普通单 ELF 引导不受影响）。
        let plain = dir.join("plain_loader.elf");
        std::fs::write(&plain, b"x").unwrap();
        assert_eq!(
            pick_programmer_from_selection(&[plain.to_string_lossy().into_owned()]).as_deref(),
            Some(plain.to_string_lossy().as_ref())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_vip_with_elf_digest_and_lowercase_sig_bin() {
        let base = std::env::temp_dir().join(format!("kun-vip-cloud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir_a = base.join("欧加").join("8Gen2");
        let _ = std::fs::create_dir_all(&dir_a);
        let prog_a = dir_a.join("Firehose.melf");
        let _ = std::fs::write(&prog_a, b"x");
        let _ = std::fs::write(dir_a.join("Digest.elf"), b"x");
        let _ = std::fs::write(dir_a.join("Sign.bin"), b"x");
        let pkg_a = detect_for_programmer(&prog_a.to_string_lossy()).expect("Digest.elf 应识别 VIP");
        assert!(pkg_a.digest.ends_with("Digest.elf"), "digest={}", pkg_a.digest);
        assert!(pkg_a.sign.ends_with("Sign.bin"));

        let dir_b = base.join("欧加").join("8E_NEW");
        let _ = std::fs::create_dir_all(&dir_b);
        let prog_b = dir_b.join("devprg.elf");
        let _ = std::fs::write(&prog_b, b"x");
        let _ = std::fs::write(dir_b.join("digest.elf"), b"x");
        let _ = std::fs::write(dir_b.join("sig.bin"), b"x");
        let pkg_b = detect_for_programmer(&prog_b.to_string_lossy()).expect("digest.elf + sig.bin 应识别 VIP");
        assert!(pkg_b.digest.ends_with("digest.elf"), "digest={}", pkg_b.digest);
        assert!(pkg_b.sign.ends_with("sig.bin"), "sign={}", pkg_b.sign);
        assert_eq!(pkg_b.programmer, prog_b.to_string_lossy());
        let _ = std::fs::remove_dir_all(&base);
    }
}
