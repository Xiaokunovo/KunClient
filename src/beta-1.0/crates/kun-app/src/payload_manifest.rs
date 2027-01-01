//! 随包运行时载荷的 SHA-256 清单校验 —— 思路借鉴「香菜投屏」（scrcpy 启动器）的
//! `payload_manifest.py` / `verify_payload_manifest.py`：把随包二进制（adb / fastboot /
//! scrcpy 等）的「相对路径 + 大小 + SHA-256」固化成一份清单，启动前逐项核对。
//!
//! 与 C++ 版相同的动机：`cache/scrcpy`、`cache/platform-tools` 这类缓存目录是
//! **可写**的，任何本机进程（或误操作）都能把里面的 adb.exe 换掉；原先只校验
//! 「文件在不在」，被替换了也照用。清单校验后：缺失 / 大小不符 / 哈希不符 都会报出来。
//!
//! 本模块只做离线逻辑（生成 / 序列化 / 验证），不发起任何下载。

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 清单里的单项。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManifestEntry {
    /// 相对根目录的路径（统一用 `/` 分隔）。
    pub path: String,
    pub size: u64,
    /// 小写十六进制 SHA-256。
    pub sha256: String,
}

/// 一份载荷清单。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PayloadManifest {
    /// 清单格式版本（当前 1）。
    pub version: u32,
    pub entries: Vec<ManifestEntry>,
}

impl PayloadManifest {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let manifest: PayloadManifest =
            serde_json::from_str(text).map_err(|e| format!("载荷清单 JSON 解析失败：{e}"))?;
        if manifest.version != 1 {
            return Err(format!("不支持的载荷清单版本：{}", manifest.version));
        }
        for entry in &manifest.entries {
            validate_relative_path(&entry.path)?;
            if entry.sha256.len() != 64 || !entry.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!("清单条目 {} 的 sha256 非法", entry.path));
            }
        }
        Ok(manifest)
    }
}

/// 校验一条相对路径：不能是绝对路径、不能含 `..` / 盘符 / 空段。
fn validate_relative_path(path: &str) -> Result<(), String> {
    if path.trim().is_empty() {
        return Err("清单路径为空".to_string());
    }
    let normalized = path.replace('\\', "/");
    let candidate = Path::new(&normalized);
    if candidate.is_absolute() {
        return Err(format!("清单路径不能是绝对路径：{path}"));
    }
    for component in candidate.components() {
        match component {
            Component::Normal(_) => {}
            _ => return Err(format!("清单路径含非法片段：{path}")),
        }
    }
    Ok(())
}

fn sha256_file(path: &Path) -> Result<(u64, String), String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("打开 {} 失败：{e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 128 * 1024];
    let mut total = 0u64;
    loop {
        use std::io::Read as _;
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buf[..n]);
                total += n as u64;
            }
            Err(e) => return Err(format!("读取 {} 失败：{e}", path.display())),
        }
    }
    Ok((total, hex::encode(hasher.finalize())))
}

/// 为 `root` 下给定的相对文件列表生成清单。任一文件不存在 / 不是普通文件都报错。
pub fn build_manifest(root: &Path, relative_files: &[&str]) -> Result<PayloadManifest, String> {
    let mut entries = Vec::with_capacity(relative_files.len());
    for relative in relative_files {
        let normalized = relative.replace('\\', "/");
        validate_relative_path(&normalized)?;
        let path = root.join(&normalized);
        let metadata = std::fs::metadata(&path).map_err(|e| format!("读取 {normalized} 元数据失败：{e}"))?;
        if !metadata.is_file() {
            return Err(format!("{normalized} 不是普通文件"));
        }
        let (size, sha256) = sha256_file(&path)?;
        entries.push(ManifestEntry { path: normalized, size, sha256 });
    }
    Ok(PayloadManifest { version: 1, entries })
}

/// 校验 `root` 下的文件是否与清单逐项一致。返回所有问题（空表 = 通过）。
pub fn verify_manifest(root: &Path, manifest: &PayloadManifest) -> Vec<String> {
    let mut problems = Vec::new();
    for entry in &manifest.entries {
        if let Err(err) = validate_relative_path(&entry.path) {
            problems.push(err);
            continue;
        }
        let path: PathBuf = root.join(entry.path.replace('/', std::path::MAIN_SEPARATOR_STR));
        let metadata = match std::fs::metadata(&path) {
            Ok(m) if m.is_file() => m,
            Ok(_) => {
                problems.push(format!("{}：不是普通文件", entry.path));
                continue;
            }
            Err(_) => {
                problems.push(format!("{}：文件缺失", entry.path));
                continue;
            }
        };
        if metadata.len() != entry.size {
            problems.push(format!(
                "{}：大小不符（期望 {}，实际 {}）",
                entry.path,
                entry.size,
                metadata.len()
            ));
        }
        match sha256_file(&path) {
            Ok((_, actual)) if actual.eq_ignore_ascii_case(&entry.sha256) => {}
            Ok((_, actual)) => problems.push(format!(
                "{}：SHA-256 不符（期望 {}，实际 {}）",
                entry.path, entry.sha256, actual
            )),
            Err(err) => problems.push(format!("{}：{err}", entry.path)),
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kun_payload_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn manifest_roundtrip_and_verify() {
        let root = temp_dir("ok");
        std::fs::create_dir_all(root.join("scrcpy")).unwrap();
        std::fs::write(root.join("adb.exe"), b"adb-bytes").unwrap();
        std::fs::write(root.join("scrcpy/scrcpy.exe"), b"scrcpy-bytes").unwrap();

        let manifest = build_manifest(&root, &["adb.exe", "scrcpy/scrcpy.exe"]).unwrap();
        assert_eq!(manifest.version, 1);
        assert_eq!(manifest.entries.len(), 2);
        assert_eq!(manifest.entries[0].size, 9);
        assert_eq!(manifest.entries[0].sha256.len(), 64);

        // 序列化 → 反序列化 → 校验通过
        let json = manifest.to_json();
        let parsed = PayloadManifest::from_json(&json).unwrap();
        assert_eq!(parsed, manifest);
        assert!(verify_manifest(&root, &parsed).is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn detects_tampering_missing_and_size_change() {
        let root = temp_dir("bad");
        std::fs::write(root.join("adb.exe"), b"adb-bytes").unwrap();
        let manifest = build_manifest(&root, &["adb.exe"]).unwrap();

        // 同长度篡改 → SHA 不符
        std::fs::write(root.join("adb.exe"), b"adb-BYTES").unwrap();
        let issues = verify_manifest(&root, &manifest);
        assert_eq!(issues.len(), 1);
        assert!(issues[0].contains("SHA-256 不符"), "{issues:?}");

        // 改长度 → 大小不符（哈希也会不符）
        std::fs::write(root.join("adb.exe"), b"adb-bytes-more").unwrap();
        let issues = verify_manifest(&root, &manifest);
        assert!(issues.iter().any(|i| i.contains("大小不符")));

        // 删除 → 文件缺失
        std::fs::remove_file(root.join("adb.exe")).unwrap();
        let issues = verify_manifest(&root, &manifest);
        assert!(issues.iter().any(|i| i.contains("文件缺失")));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_path_traversal_and_bad_json() {
        assert!(validate_relative_path("../evil.exe").is_err());
        assert!(validate_relative_path("C:/Windows/system32/adb.exe").is_err());
        assert!(validate_relative_path("a/../../b").is_err());
        assert!(validate_relative_path("scrcpy/scrcpy.exe").is_ok());

        let bad = r#"{"version":1,"entries":[{"path":"../x.exe","size":1,"sha256":"0000000000000000000000000000000000000000000000000000000000000000"}]}"#;
        assert!(PayloadManifest::from_json(bad).is_err());
        assert!(PayloadManifest::from_json(r#"{"version":9,"entries":[]}"#).is_err());
        assert!(PayloadManifest::from_json("not json").is_err());

        let root = temp_dir("trav");
        assert!(build_manifest(&root, &["../escape.txt"]).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
}
