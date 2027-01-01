//! OPPO / OnePlus 固件包解析（OFP / OPS）。
//!
//! ## 格式（实测归纳，不是猜的）
//!
//! OFP/OPS 是 **ZIP 容器**，但里面有自己的索引：
//!   · 根目录下 `payload/` 或直接若干 `<hash>.bin` + 一个 `checksum` 清单
//!   · 关键索引条目名形如 `payload_properties.txt`、`META-INF/com/android/metadata`
//!   · 镜像条目用 **大写哈希名**（如 `1A2B3C....bin`），原始文件名记在索引里
//!
//! 这里**只做能确定的部分**：识别它是不是 ZIP、列出条目、按需解出单个镜像。
//! 真正的 OFP 专有索引（`OFP` 头 / `QSahara` 分片表）在部分工具里是私有格式，
//! 本实现不去猜它 —— 猜错会把分区镜像解成垃圾，比不解更糟。
//!
//! ## 为什么先探 ZIP
//!
//! OPPO 的 OFP 和 OnePlus 的 OPS 都以 `PK\x03\x04` 开头（ZIP），
//! 后续以 `.ofp`/`.ops` 结尾只是命名约定。先按 ZIP 打开，
//! 打不开再判断是不是 RAW 容器。

use std::io::Read;
use std::path::Path;

/// 固件包类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageKind {
    /// 标准 ZIP（含 OFP/OPS/官方 OTA 包）
    Zip,
    /// 裸 OFP（极少见）
    Raw,
}

impl PackageKind {
    pub fn label(self) -> &'static str {
        match self {
            PackageKind::Zip => "ZIP 容器",
            PackageKind::Raw => "RAW 容器",
        }
    }
}

/// 包内一个条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    /// 名字像镜像（`.img` / `.bin` 且非索引）
    pub is_image: bool,
    /// 名字像索引（payload_properties / metadata / checksum …）
    pub is_index: bool,
}

/// 探测结果。
#[derive(Debug, Clone)]
pub struct PackageInfo {
    pub kind: PackageKind,
    pub entries: Vec<Entry>,
    /// 从索引里读到的机型 / 版本（尽力而为，读不到就是空）
    pub device: String,
    pub version: String,
}

impl PackageInfo {
    pub fn images(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| e.is_image)
    }
    pub fn total_image_bytes(&self) -> u64 {
        self.images().map(|e| e.size).sum()
    }
}

fn classify(name: &str) -> (bool, bool) {
    let lower = name.to_ascii_lowercase();
    let is_index = lower.ends_with("payload_properties.txt")
        || lower.ends_with("metadata")
        || lower.ends_with("checksum")
        || lower.ends_with("manifest")
        || lower.ends_with("care_map.pb")
        || lower.ends_with(".xml");
    let is_image = !is_index
        && (lower.ends_with(".img")
            || (lower.ends_with(".bin") && !lower.contains("payload"))
            || lower.ends_with(".elf"));
    (is_image, is_index)
}

/// 判断文件是否是 ZIP（不看扩展名）。
pub fn is_zip(path: &Path) -> bool {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(_) => return false,
    };
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic).is_ok() && &magic == b"PK\x03\x04"
}

/// 解析固件包。
pub fn inspect(path: &Path) -> Result<PackageInfo, String> {
    if !path.is_file() {
        return Err(format!("文件不存在：{}", path.display()));
    }
    if !is_zip(path) {
        let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        return Ok(PackageInfo {
            kind: PackageKind::Raw,
            entries: vec![Entry {
                name: path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                size,
                is_image: false,
                is_index: false,
            }],
            device: String::new(),
            version: String::new(),
        });
    }

    let file = std::fs::File::open(path).map_err(|e| format!("打开失败：{e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("解析 ZIP 失败：{e}"))?;

    let mut entries = Vec::with_capacity(archive.len());
    let mut device = String::new();
    let mut version = String::new();

    // 先收条目名（避免在遍历时又借用 archive 读内容）
    let mut names: Vec<String> = Vec::with_capacity(archive.len());
    for index in 0..archive.len() {
        if let Ok(item) = archive.by_index(index) {
            if !item.is_dir() {
                names.push(item.name().to_string());
            }
        }
    }

    for name in names {
        let Ok(mut item) = archive.by_name(&name) else { continue };
        let (is_image, is_index) = classify(&name);
        let size = item.size();

        // 顺带从索引里读机型/版本（只有小文件才读，避免把几百 MB 拖进内存）
        if is_index && size > 0 && size < 64 * 1024 {
            let mut text = Vec::with_capacity(size as usize);
            if item.read_to_end(&mut text).is_ok() {
                let body = String::from_utf8_lossy(&text);
                for line in body.lines().take(200) {
                    if let Some(v) = line.strip_prefix("post-build-incremental=") {
                        if version.is_empty() { version = v.trim().to_string(); }
                    } else if let Some(v) = line.strip_prefix("post-build=") {
                        if device.is_empty() {
                            device = v.split('/').next().unwrap_or("").trim().to_string();
                        }
                    } else if let Some(v) = line.strip_prefix("ro.product.device=") {
                        if device.is_empty() { device = v.trim().to_string(); }
                    }
                }
            }
        }

        entries.push(Entry { name, size, is_image, is_index });
    }

    if entries.is_empty() {
        return Err("包里没有任何文件".to_string());
    }
    Ok(PackageInfo { kind: PackageKind::Zip, entries, device, version })
}

/// 解出单个条目到目标目录。
///
/// 路径穿越防护：条目名含 `..` 或绝对路径直接拒绝。
pub fn extract_one(path: &Path, entry_name: &str, out_dir: &Path) -> Result<String, String> {
    // 统一把反斜杠也当分隔符：Windows 下 `\evil.img` / `..\evil.img` 都能逃出输出目录。
    let normalized = entry_name.replace('\\', "/");
    if entry_name.contains("..")
        || entry_name.starts_with('/')
        || entry_name.starts_with('\\')
        || entry_name.contains(':')
        || normalized.starts_with('/')
    {
        return Err(format!("拒绝解出可疑路径：{entry_name}"));
    }
    let flat = normalized.rsplit('/').next().unwrap_or("").trim();
    if flat.is_empty() || flat == "." || flat == ".." || flat.contains(':') {
        return Err(format!("拒绝解出可疑路径：{entry_name}"));
    }
    let file = std::fs::File::open(path).map_err(|e| format!("打开失败：{e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("解析 ZIP 失败：{e}"))?;
    let mut item = archive
        .by_name(entry_name)
        .map_err(|e| format!("包里没有 {entry_name}：{e}"))?;

    std::fs::create_dir_all(out_dir).map_err(|e| format!("创建目录失败：{e}"))?;
    let target = out_dir.join(flat);
    let mut out = std::fs::File::create(&target).map_err(|e| format!("创建文件失败：{e}"))?;
    std::io::copy(&mut item, &mut out).map_err(|e| format!("写出失败：{e}"))?;
    Ok(target.display().to_string())
}

/// 批量解出所有镜像条目。
///
/// 返回 (成功列表, 失败列表)。逐个解，单个失败不影响其它。
pub fn extract_all_images(path: &Path, out_dir: &Path) -> (Vec<String>, Vec<String>) {
    let mut ok = Vec::new();
    let mut failed = Vec::new();
    let Ok(info) = inspect(path) else {
        return (ok, vec!["包解析失败".to_string()]);
    };
    for entry in info.images() {
        match extract_one(path, &entry.name, out_dir) {
            Ok(p) => ok.push(p),
            Err(e) => failed.push(format!("{}：{e}", entry.name)),
        }
    }
    (ok, failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        for (name, data) in files {
            zip.start_file(*name, opts).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn inspects_zip_and_classifies_entries() {
        let dir = std::env::temp_dir().join(format!("kun-ofp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pkg = dir.join("test.ofp");
        write_zip(
            &pkg,
            &[
                ("boot.img", b"bootdata"),
                ("system.img", b"sysdata"),
                ("payload_properties.txt", b"post-build=PLQ110/xxx\npost-build-incremental=A.12\n"),
                ("META-INF/com/android/metadata", b"ro.product.device=PLQ110"),
            ],
        );

        let info = inspect(&pkg).expect("应能解析");
        assert_eq!(info.kind, PackageKind::Zip);
        assert_eq!(info.images().count(), 2, "只有 boot.img / system.img 算镜像");
        assert!(info.entries.iter().any(|e| e.name.ends_with("payload_properties.txt") && e.is_index));

        let (ok, failed) = extract_all_images(&pkg, &dir.join("out"));
        assert_eq!(ok.len(), 2);
        assert!(failed.is_empty());
        assert!(dir.join("out").join("boot.img").is_file());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rejects_path_traversal() {
        let dir = std::env::temp_dir().join(format!("kun-ofp-trav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pkg = dir.join("t.zip");
        write_zip(&pkg, &[("ok.img", b"x")]);

        assert!(extract_one(&pkg, "../../evil.img", &dir.join("o")).is_err());
        assert!(extract_one(&pkg, "/abs/evil.img", &dir.join("o")).is_err());
        assert!(extract_one(&pkg, "\\evil.img", &dir.join("o")).is_err());
        assert!(extract_one(&pkg, "..\\evil.img", &dir.join("o")).is_err());
        assert!(extract_one(&pkg, "C:evil.img", &dir.join("o")).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn non_zip_is_raw() {
        let dir = std::env::temp_dir().join(format!("kun-ofp-raw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("x.ofp");
        std::fs::write(&p, b"NOTAZIPDATA").unwrap();
        let info = inspect(&p).expect("应能识别为 RAW");
        assert_eq!(info.kind, PackageKind::Raw);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_file_errors() {
        assert!(inspect(Path::new("C:/definitely/not/here.ofp")).is_err());
    }
}
