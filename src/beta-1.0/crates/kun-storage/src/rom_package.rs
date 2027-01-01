//! 官方 ROM 解包目录的 Meta Super 扫描/选择。
//!
//! 欧加（OPPO / 一加 / realme）官方线刷包解压后，动态分区配置通常这样摆放：
//!
//! ```text
//! ROM_ROOT/
//!   MY_MANIFEST/build.<NV>.prop        ro.build.oplus_nv_id / 机型 / 版本
//!   META/super_def.<NV>.json           LP 分区定义
//!   IMAGES/system.img, vendor.img ...  分区镜像
//! ```
//!
//! 扫描器只负责**发现和选择**：按 MY_MANIFEST 里的 NV 找到对应 `super_def`，
//! 多个候选必须让用户显式 `--def`，不猜。格式校验与 super.img 生成仍交给
//! [`crate::oplus_super`]，那里已有 LP 元数据校验、镜像大小校验与写盘实现。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use kun_core::{Error, Result};

#[derive(Debug, Clone)]
pub struct MetaSuperEntry {
    /// 规范化后的解包根目录。
    pub root: PathBuf,
    /// 匹配到的 MY_MANIFEST/build.*.prop（相对或绝对路径文本；没有则为空）。
    pub manifest_path: String,
    pub nv_id: String,
    pub model_name: String,
    pub display_id: String,
    pub pipeline_key: String,
    /// 选中的 `META/super_def.*.json`（规范化路径）。
    pub config_path: PathBuf,
}

impl MetaSuperEntry {
    pub fn config_rel(&self) -> String {
        self.config_path
            .strip_prefix(&self.root)
            .unwrap_or(&self.config_path)
            .to_string_lossy()
            .replace('\\', "/")
    }

    pub fn manifest_rel(&self) -> String {
        let path = Path::new(&self.manifest_path);
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/")
    }
}

fn ci_dir(root: &Path, name: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case(name))
                .unwrap_or(false)
        {
            return Some(path);
        }
    }
    None
}

fn ci_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case(name))
                .unwrap_or(false)
        {
            return Some(path);
        }
    }
    None
}

/// 用户可能选到 `IMAGES` / `META` / `MY_MANIFEST` 子目录；统一回到其上一级包根。
pub fn resolve_official_root(input: &Path) -> Result<PathBuf> {
    let path = fs::canonicalize(input).map_err(|e| {
        Error::io(format!("ROM 目录无效：{}（{e}）", input.display()))
    })?;
    if !path.is_dir() {
        return Err(Error::invalid_input(format!(
            "ROM 路径不是目录：{}",
            input.display()
        )));
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(name.as_str(), "images" | "image" | "meta" | "my_manifest") {
        if let Some(parent) = path.parent() {
            return Ok(parent.to_path_buf());
        }
    }
    Ok(path)
}

fn parse_prop(text: &str) -> HashMap<String, String> {
    let mut props = HashMap::new();
    for raw in text.lines() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        props.insert(
            key.to_string(),
            value.trim().trim_matches('"').trim_matches('\'').to_string(),
        );
    }
    props
}

fn nv_id_from_filename(file_name: &str) -> Option<String> {
    let lower = file_name.to_ascii_lowercase();
    let rest = lower.strip_prefix("build.")?.strip_suffix(".prop")?;
    let nv = rest.trim();
    if !nv.is_empty() && nv.chars().all(|c| c.is_ascii_alphanumeric()) {
        Some(nv.to_string())
    } else {
        None
    }
}

#[derive(Debug, Clone)]
struct ManifestInfo {
    path: PathBuf,
    nv_id: String,
    model_name: String,
    display_id: String,
    pipeline_key: String,
}

fn find_manifest_infos(root: &Path) -> Vec<ManifestInfo> {
    let Some(dir) = ci_dir(root, "MY_MANIFEST") else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            p.is_file() && nv_id_from_filename(&name).is_some()
        })
        .collect();
    files.sort_by(|a, b| a.to_string_lossy().to_lowercase().cmp(&b.to_string_lossy().to_lowercase()));

    let mut out = Vec::new();
    for path in files {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let props = parse_prop(&text);
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        let nv_id = props
            .get("ro.build.oplus_nv_id")
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .or_else(|| nv_id_from_filename(file_name))
            .unwrap_or_default();
        if nv_id.is_empty() {
            continue;
        }
        let model_name = props
            .get("ro.vendor.oplus.market.name")
            .or_else(|| props.get("ro.product.model"))
            .cloned()
            .unwrap_or_default();
        let display_id = props
            .get("ro.build.display.id")
            .or_else(|| props.get("ro.build.display.id.show"))
            .cloned()
            .unwrap_or_default();
        let pipeline_key = props.get("ro.oplus.pipeline_key").cloned().unwrap_or_default();
        out.push(ManifestInfo {
            path,
            nv_id,
            model_name,
            display_id,
            pipeline_key,
        });
    }
    out
}

fn entry_for_definition(root: &Path, config_path: &Path, infos: &[ManifestInfo]) -> MetaSuperEntry {
    let config_path = fs::canonicalize(config_path).unwrap_or_else(|_| config_path.to_path_buf());
    let stem = config_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let nv_from_config = stem
        .strip_prefix("super_def.")
        .map(str::to_string)
        .unwrap_or_default();
    let info = infos
        .iter()
        .find(|i| !nv_from_config.is_empty() && i.nv_id.eq_ignore_ascii_case(&nv_from_config))
        .or_else(|| {
            infos.iter().find(|i| {
                ci_file(config_path.parent().unwrap_or(root), &format!("super_def.{}.json", i.nv_id))
                    .map(|p| same_path(&p, &config_path))
                    .unwrap_or(false)
            })
        });
    let (manifest_path, nv_id, model_name, display_id, pipeline_key) = match info {
        Some(i) => (
            i.path.to_string_lossy().into_owned(),
            i.nv_id.clone(),
            i.model_name.clone(),
            i.display_id.clone(),
            i.pipeline_key.clone(),
        ),
        None => (String::new(), nv_from_config, String::new(), String::new(), String::new()),
    };
    MetaSuperEntry {
        root: root.to_path_buf(),
        manifest_path,
        nv_id,
        model_name,
        display_id,
        pipeline_key,
        config_path,
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    let ca = fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let cb = fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    ca == cb
}

/// 在官方 ROM 解压根目录选择 Meta Super 配置。
///
/// 规则：
/// 1. 显式 `explicit_def` 优先（相对包根的路径或绝对路径）；
/// 2. 否则按 `MY_MANIFEST/build.*.prop` 的 NV 匹配 `META/super_def.<NV>.json`；
/// 3. 没有可用 manifest 时回退到“唯一一个 super_def”，多个时必须显式指定。
pub fn scan_meta_super(root_input: &Path, explicit_def: Option<&str>) -> Result<MetaSuperEntry> {
    let root = resolve_official_root(root_input)?;
    let infos = find_manifest_infos(&root);

    if let Some(explicit) = explicit_def.map(str::trim).filter(|s| !s.is_empty()) {
        let selected = crate::oplus_super::select_definition(&root, Some(explicit))?;
        let selected = fs::canonicalize(&selected).unwrap_or(selected);
        return Ok(entry_for_definition(&root, &selected, &infos));
    }

    let mut matched = Vec::new();
    for info in &infos {
        if info.nv_id.is_empty() {
            continue;
        }
        if let Some(dir) = ci_dir(&root, "META") {
            if let Some(file) = ci_file(&dir, &format!("super_def.{}.json", info.nv_id)) {
                if !matched.iter().any(|p: &PathBuf| same_path(p, &file)) {
                    matched.push(file);
                }
            }
        }
    }
    if matched.len() == 1 {
        return Ok(entry_for_definition(&root, &matched[0], &infos));
    }
    if matched.len() > 1 {
        let names: Vec<String> = matched
            .iter()
            .filter_map(|p| p.strip_prefix(&root).ok())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect();
        return Err(Error::invalid_input(format!(
            "发现 {} 个匹配 MY_MANIFEST 的 super_def（{}），请用 --def 显式选择",
            matched.len(),
            names.join("、")
        )));
    }

    let definitions = crate::oplus_super::discover_definition_files(&root);
    match definitions.len() {
        0 => Err(Error::not_found(format!(
            "{} 里没有可匹配的 super_def（需要 META/super_def.<NV>.json 与 MY_MANIFEST/build.*.prop）",
            root.display()
        ))),
        1 => {
            let path = fs::canonicalize(&definitions[0]).unwrap_or_else(|_| definitions[0].clone());
            Ok(entry_for_definition(&root, &path, &infos))
        }
        count => {
            let names: Vec<String> = definitions
                .iter()
                .filter_map(|p| p.strip_prefix(&root).ok())
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .collect();
            Err(Error::invalid_input(format!(
                "发现 {count} 个 super_def（{}），请用 --def 显式选择",
                names.join("、")
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kun-storage-rompackage-test-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("IMAGES")).unwrap();
        fs::create_dir_all(dir.join("META")).unwrap();
        fs::create_dir_all(dir.join("MY_MANIFEST")).unwrap();
        fs::write(dir.join("IMAGES/system.img"), vec![0x5Au8; 4096 * 3]).unwrap();
        dir
    }

    fn definition() -> serde_json::Value {
        serde_json::json!({
            "metadata_slots": 2,
            "block_devices": [{
                "name": "super",
                "size": 16 * 1024 * 1024u64,
                "block_size": 4096,
                "alignment": 1048576,
                "alignment_offset": 0,
                "flags": 0
            }],
            "groups": [{ "name": "default", "maximum_size": 0 }],
            "partitions": [{
                "name": "system",
                "size": 4096 * 3,
                "group_name": "default",
                "attributes": 1,
                "is_dynamic": true,
                "path": "IMAGES/system.img"
            }]
        })
    }

    fn add_nv(root: &Path, nv: &str, model: &str) {
        fs::write(
            root.join(format!("META/super_def.{nv}.json")),
            serde_json::to_vec(&definition()).unwrap(),
        )
        .unwrap();
        fs::write(
            root.join(format!("MY_MANIFEST/build.{nv}.prop")),
            format!(
                "ro.build.oplus_nv_id={nv}\nro.vendor.oplus.market.name={model}\nro.build.display.id=OS_{nv}\nro.oplus.pipeline_key=PIPE-{nv}\n"
            ),
        )
        .unwrap();
    }

    #[test]
    fn picks_manifest_matching_super_def_and_reads_labels() {
        let root = temp_root("match");
        add_nv(&root, "10010111", "OnePlus Pad");
        let entry = scan_meta_super(&root, None).expect("应匹配到 super_def");
        assert_eq!(entry.nv_id, "10010111");
        assert_eq!(entry.model_name, "OnePlus Pad");
        assert_eq!(entry.display_id, "OS_10010111");
        assert_eq!(entry.pipeline_key, "PIPE-10010111");
        assert_eq!(entry.config_rel(), "META/super_def.10010111.json");
        assert_eq!(entry.manifest_rel(), "MY_MANIFEST/build.10010111.prop");

        // 选到 IMAGES 子目录时自动回到包根。
        let from_images = scan_meta_super(&root.join("IMAGES"), None).unwrap();
        assert_eq!(from_images.root, fs::canonicalize(&root).unwrap());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn multiple_matches_require_explicit_definition() {
        let root = temp_root("multi");
        add_nv(&root, "10010111", "Model A");
        add_nv(&root, "10010112", "Model B");
        let err = scan_meta_super(&root, None).unwrap_err();
        assert_eq!(err.kind, kun_core::ErrorKind::InvalidInput);
        assert!(err.message.contains("--def"), "{}", err.message);

        let picked = scan_meta_super(&root, Some("META/super_def.10010112.json")).unwrap();
        assert_eq!(picked.nv_id, "10010112");
        assert_eq!(picked.model_name, "Model B");
        assert_eq!(picked.config_rel(), "META/super_def.10010112.json");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_missing_or_non_directory_root() {
        let root = temp_root("bad");
        let err = scan_meta_super(&root.join("does-not-exist"), None).unwrap_err();
        assert_eq!(err.kind, kun_core::ErrorKind::Io);
        let file = root.join("note.txt");
        fs::write(&file, b"x").unwrap();
        let err = scan_meta_super(&file, None).unwrap_err();
        assert_eq!(err.kind, kun_core::ErrorKind::InvalidInput);
        let _ = fs::remove_dir_all(&root);
    }
}
