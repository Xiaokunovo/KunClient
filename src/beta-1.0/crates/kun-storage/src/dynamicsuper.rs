//! DynamicSuper —— 移植自 `src/cpp/storage/DynamicSuper.cpp`（super.img 动态分区布局）。
//!
//! 分两件事：
//!   ① `discover`：在刷机包里找 `META/super_def*.json`（指针文件 `super_meta.raw` +
//!      `super_meta.<nvId>.raw` 反推 nvId；没有指针则按「最大的 super_meta.*.raw」兜底）；
//!   ② `create`：解析 super_def 定义 + super_meta 原始元数据（LP metadata，geometry /
//!      header / tables，全部做 SHA-256 校验），生成「META + 保留区」的
//!      `metadata_image` 和每个动态分区的 extent 映射。
//!
//! 校验铁则（与 C++ 一致）：
//!   · geometry / header / tables 任一 SHA-256 对不上 → 整个计划失败；
//!   · extent 必须 4096 对齐且落在 super 数据端（不能压到 LP 元数据区）；
//!   · 动态分区镜像 expandedSize 超出 extent 分配 → 失败。
//!
//! 与 C++ 的差异：Qt 的 QDir 通配语义用文件系统 API 手工实现（`super_def*.json` /
//! `super_meta.*.raw` 一律大小写不敏感）。目录规范化依赖 `fs::canonicalize`。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use kun_core::bytes::{read_le_u16, read_le_u32, read_le_u64};
use kun_core::{Error, Result};
use sha2::{Digest, Sha256};

use crate::sparse;

const GEOMETRY_MAGIC: u32 = 0x616c4467;
const METADATA_MAGIC: u32 = 0x414c5030;
const LP_SECTOR_SIZE: u64 = 512;
/// LP metadata 的逻辑块大小（extent 的 sectors 按 512 计，geometry/slot 区按 4096 排布）。
const LP_BLOCK_SIZE: u64 = 4096;
/// LP_PARTITION_RESERVED_BYTES：super 起始保留区大小。
const LP_RESERVED_BYTES: usize = 4096;
/// 向上找包根的最大层数。
const PACKAGE_ROOT_SEARCH_LEVELS: usize = 2;

fn sha256(data: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn fixed_string(bytes: &[u8], offset: usize, length: usize) -> String {
    crate::util::fixed_string(bytes, offset, length)
}

/// 校验 SHA-256 字段：checksum 字段预先清零后，对整段数据取哈希与原字段比对。
fn verify_sha256_field(bytes: &[u8], data_offset: usize, data_size: usize, checksum_offset: usize) -> bool {
    if data_size == 0
        || data_offset.checked_add(data_size).map(|end| end > bytes.len()).unwrap_or(true)
    {
        return false;
    }
    if checksum_offset < data_offset || checksum_offset + 32 > data_offset + data_size {
        return false;
    }
    let mut checked = bytes[data_offset..data_offset + data_size].to_vec();
    let at = checksum_offset - data_offset;
    let expected: [u8; 32] = checked[at..at + 32].try_into().expect("32 字节");
    for byte in &mut checked[at..at + 32] {
        *byte = 0;
    }
    sha256(&checked) == expected
}

#[derive(Debug, Clone, Copy)]
struct LpExtent {
    sectors: u64,
    extent_type: u32,
    target_data: u64,
    target_source: u32,
}

#[derive(Debug, Clone)]
struct LpPartition {
    #[allow(dead_code)]
    name: String,
    first_extent: u32,
    extent_count: u32,
}

#[derive(Debug)]
struct VendorMetadata {
    metadata_max_size: u32,
    metadata_slot_count: u32,
    #[allow(dead_code)]
    logical_block_size: u32,
    major_version: u16,
    minor_version: u16,
    block_device_size: u64,
    geometry: Vec<u8>,
    metadata_blob: Vec<u8>,
    extents: Vec<LpExtent>,
    partitions: HashMap<String, LpPartition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DynamicSuperExtent {
    /// 相对动态分区数据区的逻辑偏移（字节）。
    pub logical_offset: u64,
    /// 相对 super 起始的物理偏移（字节）。
    pub physical_offset: u64,
    pub byte_count: u64,
}

#[derive(Debug, Clone, Default)]
pub struct DynamicSuperImage {
    pub partition_name: String,
    pub source_path: String,
    pub expanded_size: u64,
    pub allocated_size: u64,
    pub sparse: bool,
    pub extents: Vec<DynamicSuperExtent>,
}

#[derive(Debug, Clone, Default)]
pub struct DynamicSuperPlan {
    pub definition_path: String,
    pub metadata_path: String,
    pub metadata_filename: String,
    pub metadata_image: Vec<u8>,
    pub block_device_size: u64,
    pub metadata_slot_count: u32,
    pub metadata_major_version: u16,
    pub metadata_minor_version: u16,
    pub images: Vec<DynamicSuperImage>,
}

impl DynamicSuperPlan {
    /// metadata 镜像 + 各分区分配字节数之和（溢出饱和到 u64::MAX）。
    pub fn total_write_bytes(&self) -> u64 {
        let mut total = self.metadata_image.len() as u64;
        for image in &self.images {
            total = match total.checked_add(image.allocated_size) {
                Some(sum) => sum,
                None => return u64::MAX,
            };
        }
        total
    }
}

// ── 包根定位 / super_def 发现 ────────────────────────────────────────────────

fn is_super_def_json(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.starts_with("super_def") && lower.ends_with(".json")
}

fn is_super_meta_raw(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.starts_with("super_meta.") && lower.ends_with(".raw")
}

fn super_def_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_super_def_json(&p.to_string_lossy()))
        .collect();
    files.sort_by_key(|p| {
        p.file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });
    files
}

fn super_meta_raw_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_super_meta_raw(&p.to_string_lossy()))
        .collect();
    files.sort_by_key(|p| {
        p.file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });
    files
}

fn has_super_definition(dir: &Path) -> bool {
    if !super_def_files(dir).is_empty() {
        return true;
    }
    for candidate in ["META", "meta"] {
        let meta = dir.join(candidate);
        if meta.is_dir() && !super_def_files(&meta).is_empty() {
            return true;
        }
    }
    false
}

/// META 目录的实际名字（大小写随包而异）；没有带 super_def 的 META 时返回 None。
fn meta_directory_name_for(dir: &Path) -> Option<String> {
    for candidate in ["META", "meta"] {
        let meta = dir.join(candidate);
        if meta.is_dir() && !super_def_files(&meta).is_empty() {
            return Some(candidate.to_string());
        }
    }
    None
}

fn is_meta_dir(path: &Path) -> bool {
    path.file_name()
        .map(|n| n.to_string_lossy().eq_ignore_ascii_case("meta"))
        .unwrap_or(false)
}

/// 包根定位（见 C++ `packageRootFor` 注释）：覆盖 `<root>/rawprogram0.xml + META/`、
/// `<root>/IMAGES/`、以及最常见的 `<root>/image/rawprogram0.xml + META/` 布局。
fn package_root_for(program_xml_path: &Path, definition_path: Option<&Path>) -> PathBuf {
    if let Some(definition) = definition_path {
        if let Some(parent) = definition.parent() {
            if is_meta_dir(parent) {
                return parent.parent().unwrap_or(parent).to_path_buf();
            }
        }
    }
    let mut base = program_xml_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    if let Some(name) = base.file_name() {
        let lower = name.to_string_lossy().to_lowercase();
        if lower == "images" || lower == "meta" {
            if let Some(parent) = base.parent() {
                base = parent.to_path_buf();
            }
        }
    }
    let mut directory = base.clone();
    for level in 0..=PACKAGE_ROOT_SEARCH_LEVELS {
        if has_super_definition(&directory) {
            return directory;
        }
        if level == PACKAGE_ROOT_SEARCH_LEVELS {
            break;
        }
        match directory.parent() {
            Some(parent) => directory = parent.to_path_buf(),
            None => break,
        }
    }
    base
}

fn canonical_string(path: &Path) -> String {
    crate::util::canonical_string(path)
}

/// super_def 里的 path 基本是相对包根的；路径限定候选全部落空后再用裸文件名兜底。
fn resolve_package_file(
    root: &Path,
    definition_path: &Path,
    program_xml_path: &Path,
    relative_path: &str,
) -> Option<PathBuf> {
    let normalized = relative_path.trim().replace('\\', "/");
    if normalized.is_empty() {
        return None;
    }
    let file_name = Path::new(&normalized)
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(&normalized));
    let definition_dir = definition_path.parent().map(Path::to_path_buf);
    let xml_dir = program_xml_path.parent().map(Path::to_path_buf);
    let candidates: Vec<PathBuf> = vec![
        PathBuf::from(&normalized),
        root.join(&normalized),
        definition_dir.as_ref().map(|d| d.join(&normalized)).unwrap_or_default(),
        xml_dir.as_ref().map(|d| d.join(&normalized)).unwrap_or_default(),
        root.join("image").join(&normalized),
        root.join("IMAGES").join(&normalized),
        root.join("image").join(&file_name),
        root.join("IMAGES").join(&file_name),
        definition_dir.as_ref().map(|d| d.join(&file_name)).unwrap_or_default(),
    ];
    for candidate in candidates {
        if candidate.is_file() {
            return fs::canonicalize(&candidate).ok().or(Some(candidate));
        }
    }
    None
}

/// 在刷机包里发现 super_def 定义文件（对应 C++ `DynamicSuperPlanner::discover`）。
pub fn discover(program_xml_path: &Path) -> Result<PathBuf> {
    let root = package_root_for(program_xml_path, None);
    let root_str = root.to_string_lossy().into_owned();

    // 高通包里 super_meta.raw 是指针文件，内容才是真正的 super_meta.<nvId>.raw。
    let mut nv_id = String::new();
    for pointer_relative in [
        "IMAGES/super_meta.raw",
        "image/super_meta.raw",
        "META/super_meta.raw",
        "super_meta.raw",
    ] {
        let Ok(content) = fs::read_to_string(root.join(pointer_relative)) else {
            continue;
        };
        let name = content.trim();
        const PREFIX: &str = "super_meta.";
        const SUFFIX: &str = ".raw";
        let lower = name.to_lowercase();
        if lower.starts_with(PREFIX) && lower.ends_with(SUFFIX)
            && name.len() > PREFIX.len() + SUFFIX.len()
        {
            nv_id = name[PREFIX.len()..name.len() - SUFFIX.len()].to_string();
            break;
        }
    }

    // nvId 为空（包没带指针文件）时，直接挑最大的 super_meta.*.raw 用文件名反推。
    if nv_id.is_empty() {
        for directory_relative in ["IMAGES", "image", "META", "meta", ""] {
            let directory = if directory_relative.is_empty() {
                root.clone()
            } else {
                root.join(directory_relative)
            };
            if !directory.is_dir() {
                continue;
            }
            // 指针文件自己很小（只有文件名）；真正的 metadata 一定 > 4096。
            let mut largest: Option<(u64, PathBuf)> = None;
            for meta in super_meta_raw_files(&directory) {
                let size = fs::metadata(&meta).map(|m| m.len()).unwrap_or(0);
                if size <= 4096 {
                    continue;
                }
                if largest.as_ref().map(|(s, _)| size > *s).unwrap_or(true) {
                    largest = Some((size, meta));
                }
            }
            if let Some((_, meta)) = largest {
                let name = meta
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                const PREFIX: &str = "super_meta.";
                const SUFFIX: &str = ".raw";
                if name.len() > PREFIX.len() + SUFFIX.len() {
                    nv_id = name[PREFIX.len()..name.len() - SUFFIX.len()].to_string();
                    break;
                }
            }
        }
    }

    if let Some(meta_name) = meta_directory_name_for(&root) {
        let meta_directory = root.join(&meta_name);
        if !nv_id.is_empty() {
            let exact = meta_directory.join(format!("super_def.{nv_id}.json"));
            if exact.is_file() {
                return Ok(PathBuf::from(canonical_string(&exact)));
            }
        }
        // nv 全零的是空 slot 的占位定义，有真 nv 的优先。
        let definitions = super_def_files(&meta_directory);
        let mut fallback: Option<PathBuf> = None;
        for definition in &definitions {
            let name = definition
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if name.contains("00000000") {
                if fallback.is_none() {
                    fallback = Some(definition.clone());
                }
                continue;
            }
            return Ok(PathBuf::from(canonical_string(definition)));
        }
        if let Some(definition) = fallback {
            return Ok(PathBuf::from(canonical_string(&definition)));
        }
    }
    // 少数包把 super_def*.json 直接放在包根，没有 META 目录。
    let root_definitions = super_def_files(&root);
    if let Some(definition) = root_definitions.first() {
        return Ok(PathBuf::from(canonical_string(definition)));
    }
    Err(Error::not_found(format!(
        "未找到 META/super_def*.json（包根 {root_str}）"
    )))
}

/// super_def 定义 + super_meta 元数据 → 完整的动态分区写计划
/// （对应 C++ `DynamicSuperPlanner::create`）。
pub fn create(program_xml_path: &Path, definition_path: &Path) -> Result<DynamicSuperPlan> {
    let definition_bytes = fs::read(definition_path).map_err(|e| {
        Error::io(format!("打开 super_def 失败：{}（{e}）", definition_path.display()))
    })?;
    let root_value: serde_json::Value = serde_json::from_slice(&definition_bytes).map_err(|e| {
        Error::protocol(format!("解析 super_def 失败：{e}"))
    })?;
    let root_object = root_value
        .as_object()
        .ok_or_else(|| Error::protocol("解析 super_def 失败：不是 JSON 对象"))?;

    let package_root = package_root_for(program_xml_path, Some(definition_path));
    let super_meta_value = root_object
        .get("super_meta")
        .and_then(|v| v.as_object());
    let super_meta_path_text = super_meta_value
        .and_then(|m| m.get("path"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let metadata_path = resolve_package_file(
        &package_root,
        definition_path,
        program_xml_path,
        super_meta_path_text,
    )
    .ok_or_else(|| Error::not_found("super_def 引用的 super_meta 文件不存在"))?;

    let vendor = parse_vendor_metadata(&metadata_path)?;

    let block_devices = root_object
        .get("block_devices")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let defined_block_size = block_devices
        .first()
        .and_then(|value| value.as_object())
        .and_then(|object| json_unsigned(object.get("size")))
        .unwrap_or(0);
    if block_devices.len() != 1
        || defined_block_size == 0
        || vendor.block_device_size != defined_block_size
    {
        return Err(Error::invalid_input(
            "super_def 与 super_meta 的块设备容量不一致",
        ));
    }

    let mut plan = DynamicSuperPlan {
        definition_path: canonical_string(definition_path),
        metadata_path: metadata_path.to_string_lossy().into_owned(),
        metadata_filename: metadata_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        metadata_image: build_metadata_image(&vendor),
        block_device_size: defined_block_size,
        metadata_slot_count: vendor.metadata_slot_count,
        metadata_major_version: vendor.major_version,
        metadata_minor_version: vendor.minor_version,
        images: Vec::new(),
    };

    let partitions = root_object
        .get("partitions")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    for value in &partitions {
        let Some(object) = value.as_object() else {
            continue;
        };
        let is_dynamic = object.get("is_dynamic").and_then(|v| v.as_bool()).unwrap_or(false);
        let path_text = object
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if !is_dynamic || path_text.is_empty() {
            continue;
        }
        let partition_name = object
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let source_path = resolve_package_file(
            &package_root,
            definition_path,
            program_xml_path,
            &path_text,
        );
        let Some(source_path) = source_path else {
            return Err(Error::not_found(format!(
                "动态分区镜像不存在：{partition_name}"
            )));
        };

        let mut image = DynamicSuperImage {
            partition_name: partition_name.clone(),
            source_path: source_path.to_string_lossy().into_owned(),
            ..DynamicSuperImage::default()
        };
        image.sparse = sparse::has_sparse_magic(&source_path);
        if image.sparse {
            let sparse_info = sparse::inspect(&source_path)?;
            image.expanded_size = sparse_info.expanded_size();
        } else {
            image.expanded_size = fs::metadata(&source_path)
                .map_err(|e| Error::io(format!("打开动态分区镜像失败：{e}")))?
                .len();
        }

        let Some(partition) = vendor.partitions.get(&partition_name.to_lowercase()) else {
            return Err(Error::not_found(format!(
                "super_meta 中缺少动态分区：{partition_name}"
            )));
        };
        let mut logical_offset = 0u64;
        for index in 0..partition.extent_count {
            let Some(extent) = vendor.extents.get(
                (partition.first_extent + index) as usize,
            ) else {
                return Err(Error::protocol(format!(
                    "super_meta 分区 extent 索引越界：{partition_name}"
                )));
            };
            if extent.extent_type != 0
                || extent.target_source != 0
                || extent.sectors > u64::MAX / LP_SECTOR_SIZE
                || extent.target_data > u64::MAX / LP_SECTOR_SIZE
            {
                return Err(Error::protocol(format!(
                    "动态分区 extent 类型错误：{partition_name}"
                )));
            }
            let physical_offset = extent.target_data * LP_SECTOR_SIZE;
            let byte_count = extent.sectors * LP_SECTOR_SIZE;
            if byte_count > plan.block_device_size
                || physical_offset > plan.block_device_size - byte_count
            {
                return Err(Error::protocol(format!(
                    "动态分区 extent 超出 super：{partition_name}"
                )));
            }
            if physical_offset % LP_BLOCK_SIZE != 0 || byte_count % LP_BLOCK_SIZE != 0 {
                return Err(Error::protocol(format!(
                    "动态分区 extent 未按 4096 块对齐：{partition_name}（偏移 {physical_offset}，长度 {byte_count}）"
                )));
            }
            // 🔴 extent 不能压到 LP 元数据区（保留区 + 主/备 geometry + 两侧 slot）。
            let metadata_region_bytes = plan.metadata_image.len() as u64;
            if physical_offset < metadata_region_bytes {
                return Err(Error::protocol(format!(
                    "动态分区 extent 落在 LP 元数据区：{partition_name}（偏移 {physical_offset} < 元数据区 {metadata_region_bytes}）"
                )));
            }
            image.extents.push(DynamicSuperExtent {
                logical_offset,
                physical_offset,
                byte_count,
            });
            logical_offset += byte_count;
        }
        image.allocated_size = logical_offset;
        if image.expanded_size > image.allocated_size || image.allocated_size == 0 {
            return Err(Error::protocol(format!(
                "动态分区镜像超出 extent：{partition_name}（{} > {}）",
                image.expanded_size, image.allocated_size
            )));
        }
        plan.images.push(image);
    }
    if plan.images.is_empty() {
        return Err(Error::not_found(
            "super_def 中没有带镜像的动态分区",
        ));
    }
    Ok(plan)
}

/// 对应 C++ `DynamicSuperPlanner`（自由函数风格）。
pub struct DynamicSuperPlanner;

impl DynamicSuperPlanner {
    pub fn discover(program_xml_path: &Path) -> Result<PathBuf> {
        discover(program_xml_path)
    }

    pub fn create(program_xml_path: &Path, definition_path: &Path) -> Result<DynamicSuperPlan> {
        create(program_xml_path, definition_path)
    }
}

fn json_unsigned(value: Option<&serde_json::Value>) -> Option<u64> {
    match value? {
        serde_json::Value::String(text) => {
            let text = text.trim();
            if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
                u64::from_str_radix(hex, 16).ok()
            } else {
                text.parse::<u64>().ok()
            }
        }
        serde_json::Value::Number(number) => {
            if let Some(parsed) = number.as_u64() {
                return Some(parsed);
            }
            let raw = number.as_f64()?;
            if raw < 0.0 {
                return None;
            }
            let parsed = raw as u64;
            if parsed as f64 == raw {
                Some(parsed)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn parse_vendor_metadata(path: &Path) -> Result<VendorMetadata> {
    let bytes = fs::read(path)
        .map_err(|e| Error::io(format!("打开 super_meta 失败：{}（{e}）", path.display())))?;
    if bytes.len() < 4096 + 128 {
        return Err(Error::protocol("super_meta 文件过小"));
    }

    let geometry_magic = read_le_u32(&bytes, 0).unwrap_or(0);
    let geometry_size = read_le_u32(&bytes, 4).unwrap_or(0);
    if geometry_magic != GEOMETRY_MAGIC
        || geometry_size < 52
        || geometry_size > 4096
        || !verify_sha256_field(&bytes, 0, geometry_size as usize, 8)
    {
        return Err(Error::protocol("super_meta geometry 校验失败"));
    }
    let metadata_max_size = read_le_u32(&bytes, 40).unwrap_or(0);
    let metadata_slot_count = read_le_u32(&bytes, 44).unwrap_or(0);
    let logical_block_size = read_le_u32(&bytes, 48).unwrap_or(0);
    if metadata_max_size < 128
        || metadata_max_size % 512 != 0
        || metadata_slot_count == 0
        || metadata_slot_count > 16
        || logical_block_size == 0
    {
        return Err(Error::protocol("super_meta geometry 参数错误"));
    }

    const HEADER_OFFSET: usize = 4096;
    let magic = read_le_u32(&bytes, HEADER_OFFSET).unwrap_or(0);
    let major_version = read_le_u16(&bytes, HEADER_OFFSET + 4).unwrap_or(0);
    let minor_version = read_le_u16(&bytes, HEADER_OFFSET + 6).unwrap_or(0);
    let header_size = read_le_u32(&bytes, HEADER_OFFSET + 8).unwrap_or(0);
    let tables_size = read_le_u32(&bytes, HEADER_OFFSET + 44).unwrap_or(0);
    if magic != METADATA_MAGIC
        || major_version != 10
        || (header_size != 128 && header_size != 256)
        || HEADER_OFFSET + header_size as usize + tables_size as usize > bytes.len()
        || !verify_sha256_field(&bytes, HEADER_OFFSET, header_size as usize, HEADER_OFFSET + 12)
    {
        return Err(Error::protocol("super_meta metadata header 校验失败"));
    }
    let expected_tables_hash: [u8; 32] = bytes[HEADER_OFFSET + 48..HEADER_OFFSET + 80]
        .try_into()
        .expect("tables hash 32 字节");
    let tables_start = HEADER_OFFSET + header_size as usize;
    let tables_end = tables_start + tables_size as usize;
    if sha256(&bytes[tables_start..tables_end]) != expected_tables_hash {
        return Err(Error::protocol("super_meta tables 校验失败"));
    }

    let partitions_offset = read_le_u32(&bytes, HEADER_OFFSET + 80).unwrap_or(0) as u64;
    let partitions_count = read_le_u32(&bytes, HEADER_OFFSET + 84).unwrap_or(0) as u64;
    let partition_entry_size = read_le_u32(&bytes, HEADER_OFFSET + 88).unwrap_or(0) as u64;
    let extents_offset = read_le_u32(&bytes, HEADER_OFFSET + 92).unwrap_or(0) as u64;
    let extents_count = read_le_u32(&bytes, HEADER_OFFSET + 96).unwrap_or(0) as u64;
    let extent_entry_size = read_le_u32(&bytes, HEADER_OFFSET + 100).unwrap_or(0) as u64;
    let block_devices_offset = read_le_u32(&bytes, HEADER_OFFSET + 116).unwrap_or(0) as u64;
    let block_devices_count = read_le_u32(&bytes, HEADER_OFFSET + 120).unwrap_or(0);
    let block_device_entry_size = read_le_u32(&bytes, HEADER_OFFSET + 124).unwrap_or(0) as u64;

    let tables_size64 = tables_size as u64;
    if partition_entry_size < 52
        || extent_entry_size < 24
        || block_device_entry_size < 64
        || block_devices_count != 1
        || partitions_offset + partitions_count * partition_entry_size > tables_size64
        || extents_offset + extents_count * extent_entry_size > tables_size64
        || block_devices_offset + block_device_entry_size > tables_size64
    {
        return Err(Error::protocol("super_meta 表描述符越界"));
    }

    let tables_base = HEADER_OFFSET + header_size as usize;
    let mut partitions = HashMap::new();
    for index in 0..partitions_count {
        let offset = tables_base + partitions_offset as usize + index as usize * partition_entry_size as usize;
        let name = fixed_string(&bytes, offset, 36);
        let first_extent = read_le_u32(&bytes, offset + 40).unwrap_or(0);
        let extent_count = read_le_u32(&bytes, offset + 44).unwrap_or(0);
        if name.is_empty()
            || first_extent as u64 + extent_count as u64 > extents_count
        {
            return Err(Error::protocol("super_meta 分区条目错误"));
        }
        partitions.insert(
            name.to_lowercase(),
            LpPartition { name, first_extent, extent_count },
        );
    }

    let mut extents = Vec::with_capacity(extents_count as usize);
    for index in 0..extents_count {
        let offset = tables_base + extents_offset as usize + index as usize * extent_entry_size as usize;
        let sectors = read_le_u64(&bytes, offset).unwrap_or(0);
        let extent_type = read_le_u32(&bytes, offset + 8).unwrap_or(0);
        let target_data = read_le_u64(&bytes, offset + 12).unwrap_or(0);
        let target_source = read_le_u32(&bytes, offset + 20).unwrap_or(0);
        extents.push(LpExtent { sectors, extent_type, target_data, target_source });
    }

    let block_offset = tables_base + block_devices_offset as usize;
    let block_device_size = read_le_u64(&bytes, block_offset + 16).unwrap_or(0);

    Ok(VendorMetadata {
        metadata_max_size,
        metadata_slot_count,
        logical_block_size,
        major_version,
        minor_version,
        block_device_size,
        geometry: bytes[..4096].to_vec(),
        metadata_blob: bytes[HEADER_OFFSET..HEADER_OFFSET + header_size as usize + tables_size as usize].to_vec(),
        extents,
        partitions,
    })
}

/// super 起始的 LP 元数据区布局：
///   [0, 4096) LP_PARTITION_RESERVED_BYTES（零）
///   [4096, 8192) 主 geometry；[8192, 12288) 备份 geometry
///   [12288, …) 元数据 slot（主 ×slotCount + 备 ×slotCount）
fn build_metadata_image(metadata: &VendorMetadata) -> Vec<u8> {
    let mut result = vec![0u8; LP_RESERVED_BYTES];
    result.extend_from_slice(&metadata.geometry);
    result.extend_from_slice(&metadata.geometry);
    let mut padded = vec![0u8; metadata.metadata_max_size as usize];
    let copy_len = padded.len().min(metadata.metadata_blob.len());
    padded[..copy_len].copy_from_slice(&metadata.metadata_blob[..copy_len]);
    for _ in 0..metadata.metadata_slot_count * 2 {
        result.extend_from_slice(&padded);
    }
    result
}

/// 把 `create` 算出来的计划落成真正的 `super.img`（等价于 C++ 调外部 `lpmake`，
/// 但这里纯 Rust 自己写，不需要随包带 lpmake/simg2img）。
///
/// 布局与 `lpmake --output` 一致：
///   · 整盘长度 = `plan.block_device_size`（super 分区容量，未用部分保持全零）
///   · `[0, metadata_image.len())` 写 LP 元数据区（保留 + 主/备 geometry + 各 slot）
///   · 每个动态分区按 extent 的 `physical_offset` 写入其 `logical_offset` 起的数据
///   · extent 尾部不足部分补零（lpmake 也是这么做的，`allocated_size` 会大于实际镜像）
///
/// 返回写出的总字节数（= `block_device_size`）。进度回调 `(已写, 总量, 当前分区名)`。
pub fn write_super_image(
    plan: &DynamicSuperPlan,
    output: &Path,
    mut on_progress: impl FnMut(u64, u64, &str),
) -> Result<u64> {
    use std::io::{Read, Seek, SeekFrom, Write};

    let total = plan.block_device_size;
    if total == 0 {
        return Err(Error::invalid_input("super 容量为 0，无法写出镜像"));
    }
    if plan.metadata_image.len() as u64 > total {
        return Err(Error::invalid_input(format!(
            "LP 元数据区 {} 字节超过 super 容量 {} 字节",
            plan.metadata_image.len(),
            total
        )));
    }

    let mut out = fs::File::create(output)
        .map_err(|e| Error::io(format!("创建 {} 失败：{e}", output.display())))?;
    out.set_len(total)
        .map_err(|e| Error::io(format!("预分配 {} 失败：{e}", output.display())))?;
    out.seek(SeekFrom::Start(0))
        .map_err(|e| Error::io(format!("定位 super 元数据区失败：{e}")))?;
    out.write_all(&plan.metadata_image)
        .map_err(|e| Error::io(format!("写 LP 元数据区失败：{e}")))?;
    let mut written = plan.metadata_image.len() as u64;
    on_progress(written, total, "LP 元数据");

    // 1 MiB 搬运块：与 sparse 展开的缓冲一致，避免大分区一次性读进内存。
    let mut buffer = vec![0u8; 1 << 20];
    for image in &plan.images {
        // sparse 源先展开成临时 raw 文件（extent 需要按字节偏移随机读）。
        let mut temp: Option<PathBuf> = None;
        let source: PathBuf = if image.sparse {
            let tmp = output.with_extension(format!(
                "sparse-{}.raw.tmp",
                image.partition_name.replace(['/', '\\', ':'], "_")
            ));
            crate::sparse::expand_to_file(&image.source_path, &tmp)?;
            temp = Some(tmp.clone());
            tmp
        } else {
            PathBuf::from(&image.source_path)
        };
        let mut src = fs::File::open(&source)
            .map_err(|e| Error::io(format!("打开动态分区镜像失败（{}）：{e}", source.display())))?;

        for extent in &image.extents {
            // extent 只承载到 expanded_size 为止；尾部是分配余量，保持零。
            let available = image.expanded_size.saturating_sub(extent.logical_offset);
            let mut remaining = extent.byte_count.min(available);
            src.seek(SeekFrom::Start(extent.logical_offset))
                .map_err(|e| Error::io(format!("定位源镜像失败（{}）：{e}", image.partition_name)))?;
            out.seek(SeekFrom::Start(extent.physical_offset))
                .map_err(|e| Error::io(format!("定位 super 目标偏移失败：{e}")))?;
            while remaining > 0 {
                let step = remaining.min(buffer.len() as u64) as usize;
                src.read_exact(&mut buffer[..step])
                    .map_err(|e| Error::io(format!("读源镜像失败（{}）：{e}", image.partition_name)))?;
                out.write_all(&buffer[..step])
                    .map_err(|e| Error::io(format!("写 super 镜像失败：{e}")))?;
                remaining -= step as u64;
                written += step as u64;
                on_progress(written, total, &image.partition_name);
            }
        }
        if let Some(tmp) = temp {
            let _ = fs::remove_file(tmp);
        }
    }

    out.flush()
        .map_err(|e| Error::io(format!("刷新 super 镜像失败：{e}")))?;
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kun_core::ErrorKind;

    /// 构造一个最小可通过校验的 super_meta 原始镜像（geometry 4096 + header 128 + tables 140）。
    fn build_test_super_meta() -> Vec<u8> {
        const BLOCK_DEVICE_SIZE: u64 = 1_048_576;

        // geometry（4096 字节，magic / 参数 / 校验和）
        let mut geometry = vec![0u8; 4096];
        geometry[0..4].copy_from_slice(&GEOMETRY_MAGIC.to_le_bytes());
        geometry[4..8].copy_from_slice(&4096u32.to_le_bytes()); // geometry_size
        geometry[40..44].copy_from_slice(&512u32.to_le_bytes()); // metadata_max_size
        geometry[44..48].copy_from_slice(&2u32.to_le_bytes()); // metadata_slot_count
        geometry[48..52].copy_from_slice(&4096u32.to_le_bytes()); // logical_block_size
        let hash = {
            let mut tmp = geometry.clone();
            for byte in &mut tmp[8..40] {
                *byte = 0;
            }
            sha256(&tmp)
        };
        geometry[8..40].copy_from_slice(&hash);

        // tables
        let mut tables = vec![0u8; 140];
        // partition entry @0：name "system"，first_extent=0，extent_count=1，entry size 52
        let name = b"system";
        tables[..name.len()].copy_from_slice(name);
        tables[40..44].copy_from_slice(&0u32.to_le_bytes());
        tables[44..48].copy_from_slice(&1u32.to_le_bytes());
        // extent entry @52：sectors=8（=4096 字节），type=0(LINEAR)，target_data=32（=16384 字节）
        tables[52..60].copy_from_slice(&8u64.to_le_bytes());
        tables[60..64].copy_from_slice(&0u32.to_le_bytes());
        tables[64..72].copy_from_slice(&32u64.to_le_bytes());
        tables[72..76].copy_from_slice(&0u32.to_le_bytes());
        // block devices entry @76：block_device_size @+16
        tables[76 + 16..76 + 24].copy_from_slice(&BLOCK_DEVICE_SIZE.to_le_bytes());

        // header（128 字节）
        let mut header = vec![0u8; 128];
        header[0..4].copy_from_slice(&METADATA_MAGIC.to_le_bytes());
        header[4..6].copy_from_slice(&10u16.to_le_bytes()); // major
        header[6..8].copy_from_slice(&0u16.to_le_bytes()); // minor
        header[8..12].copy_from_slice(&128u32.to_le_bytes()); // header_size
        header[44..48].copy_from_slice(&(tables.len() as u32).to_le_bytes()); // tables_size
        header[48..80].copy_from_slice(&sha256(&tables)); // tables hash
        header[80..84].copy_from_slice(&0u32.to_le_bytes()); // partitions_offset
        header[84..88].copy_from_slice(&1u32.to_le_bytes()); // partitions_count
        header[88..92].copy_from_slice(&52u32.to_le_bytes()); // partition_entry_size
        header[92..96].copy_from_slice(&52u32.to_le_bytes()); // extents_offset
        header[96..100].copy_from_slice(&1u32.to_le_bytes()); // extents_count
        header[100..104].copy_from_slice(&24u32.to_le_bytes()); // extent_entry_size
        header[116..120].copy_from_slice(&76u32.to_le_bytes()); // block_devices_offset
        header[120..124].copy_from_slice(&1u32.to_le_bytes()); // block_devices_count
        header[124..128].copy_from_slice(&64u32.to_le_bytes()); // block_device_entry_size
        let header_hash = {
            let mut tmp = header.clone();
            for byte in &mut tmp[12..44] {
                *byte = 0;
            }
            sha256(&tmp)
        };
        header[12..44].copy_from_slice(&header_hash);

        let mut image = geometry;
        image.extend_from_slice(&header);
        image.extend_from_slice(&tables);
        image
    }

    #[test]
    fn vendor_metadata_geometry_and_tables_parse() {
        let dir = std::env::temp_dir().join(format!(
            "kun-storage-dynamicsuper-test-{}-meta",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let meta_path = dir.join("super_meta.raw");
        std::fs::write(&meta_path, build_test_super_meta()).unwrap();

        let vendor = parse_vendor_metadata(&meta_path).expect("应通过校验");
        assert_eq!(vendor.metadata_slot_count, 2);
        assert_eq!(vendor.metadata_max_size, 512);
        assert_eq!(vendor.major_version, 10);
        assert_eq!(vendor.minor_version, 0);
        assert_eq!(vendor.block_device_size, 1_048_576);
        assert!(vendor.partitions.contains_key("system"));
        assert_eq!(vendor.extents.len(), 1);
        assert_eq!(vendor.extents[0].sectors, 8);
        assert_eq!(vendor.extents[0].target_data, 32);
        assert_eq!(vendor.metadata_blob.len(), 128 + 140);

        // 篡改 tables 一个字节 → tables 校验失败。
        let mut corrupt = build_test_super_meta();
        let tables_at = 4096 + 128 + 10;
        corrupt[tables_at] ^= 0xFF;
        std::fs::write(&meta_path, &corrupt).unwrap();
        let err = parse_vendor_metadata(&meta_path).unwrap_err();
        assert_eq!(err.message, "super_meta tables 校验失败");

        // 篡改 geometry 校验和 → geometry 校验失败。
        let mut corrupt = build_test_super_meta();
        corrupt[100] ^= 0xFF;
        std::fs::write(&meta_path, &corrupt).unwrap();
        let err = parse_vendor_metadata(&meta_path).unwrap_err();
        assert_eq!(err.message, "super_meta geometry 校验失败");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn metadata_image_layout_is_reserved_plus_geom_plus_slots() {
        let dir = std::env::temp_dir().join(format!(
            "kun-storage-dynamicsuper-test-{}-layout",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let meta_path = dir.join("super_meta.raw");
        std::fs::write(&meta_path, build_test_super_meta()).unwrap();
        let vendor = parse_vendor_metadata(&meta_path).unwrap();

        let image = build_metadata_image(&vendor);
        // 4096 保留 + 4096 主 + 4096 备份 + 2×2 个 512 字节 slot。
        assert_eq!(image.len(), 4096 * 3 + 4 * 512);
        assert_eq!(&image[..4096], &[0u8; 4096]);
        // 主备 geometry 内容一致且 magic 正确。
        assert_eq!(&image[4096..4096 + 4], &GEOMETRY_MAGIC.to_le_bytes());
        assert_eq!(&image[8192..8192 + 4], &GEOMETRY_MAGIC.to_le_bytes());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn create_full_super_package_plan() {
        let root = std::env::temp_dir().join(format!(
            "kun-storage-dynamicsuper-test-{}-pkg",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("META")).unwrap();
        std::fs::write(root.join("rawprogram0.xml"), "<data/>").unwrap();
        std::fs::write(root.join("META").join("super_meta.raw"), build_test_super_meta()).unwrap();
        std::fs::write(root.join("system.img"), vec![0x5Au8; 4096]).unwrap();
        let definition = root.join("META").join("super_def.00000000.json");
        let definition_json = serde_json::json!({
            "super_meta": { "path": "META/super_meta.raw" },
            "block_devices": [ { "size": 1_048_576 } ],
            "partitions": [
                { "name": "system", "is_dynamic": true, "path": "system.img" },
                { "name": "vendor", "is_dynamic": false, "path": "vendor.img" }
            ]
        });
        std::fs::write(&definition, serde_json::to_vec(&definition_json).unwrap()).unwrap();

        let plan = create(&root.join("rawprogram0.xml"), &definition).expect("计划应生成");
        assert_eq!(plan.block_device_size, 1_048_576);
        assert_eq!(plan.images.len(), 1);
        assert_eq!(plan.images[0].partition_name, "system");
        assert_eq!(plan.images[0].expanded_size, 4096);
        assert_eq!(plan.images[0].allocated_size, 4096);
        assert_eq!(plan.images[0].extents[0].physical_offset, 32 * 512);
        // 元数据区（14336）+ 分区（4096）。
        assert_eq!(plan.total_write_bytes(), plan.metadata_image.len() as u64 + 4096);
        // metadata 区不能被 extent 压住：物理偏移 ≥ metadata_image 长度。
        assert!(plan.images[0].extents[0].physical_offset >= plan.metadata_image.len() as u64);

        // block_devices 容量与 super_meta 不一致 → 失败。
        let bad_json = serde_json::json!({
            "super_meta": { "path": "META/super_meta.raw" },
            "block_devices": [ { "size": 2_097_152 } ],
            "partitions": [ { "name": "system", "is_dynamic": true, "path": "system.img" } ]
        });
        std::fs::write(&definition, serde_json::to_vec(&bad_json).unwrap()).unwrap();
        let err = create(&root.join("rawprogram0.xml"), &definition).unwrap_err();
        assert_eq!(err.message, "super_def 与 super_meta 的块设备容量不一致");

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn discover_reports_missing_definition() {
        let root = std::env::temp_dir().join(format!(
            "kun-storage-dynamicsuper-test-{}-empty",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let err = discover(&root.join("rawprogram0.xml")).unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound);
        std::fs::remove_dir_all(&root).ok();
    }

    /// `write_super_image` 必须产出与 plan 完全一致的字节布局：
    /// 元数据区在前、每个 extent 落在 `physical_offset`、容量等于 block_device_size。
    #[test]
    fn write_super_image_lays_out_extents_at_physical_offsets() {
        let root = std::env::temp_dir().join(format!(
            "kun-storage-dynamicsuper-test-{}-write",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join("META")).unwrap();
        std::fs::write(root.join("rawprogram0.xml"), "<data/>").unwrap();
        std::fs::write(root.join("META").join("super_meta.raw"), build_test_super_meta()).unwrap();
        let payload: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(root.join("system.img"), &payload).unwrap();
        let definition = root.join("META").join("super_def.00000000.json");
        let definition_json = serde_json::json!({
            "super_meta": { "path": "META/super_meta.raw" },
            "block_devices": [ { "size": 1_048_576 } ],
            "partitions": [ { "name": "system", "is_dynamic": true, "path": "system.img" } ]
        });
        std::fs::write(&definition, serde_json::to_vec(&definition_json).unwrap()).unwrap();

        let plan = create(&root.join("rawprogram0.xml"), &definition).expect("计划应生成");
        let output = root.join("super.img");
        let mut seen = Vec::new();
        let total = write_super_image(&plan, &output, |done, all, name| {
            seen.push((done, all, name.to_string()));
        })
        .expect("应写出 super.img");

        assert_eq!(total, plan.block_device_size);
        assert_eq!(std::fs::metadata(&output).unwrap().len(), plan.block_device_size);
        assert!(seen.iter().any(|(_, _, n)| n == "LP 元数据"));
        assert!(seen.iter().any(|(_, _, n)| n == "system"));

        let bytes = std::fs::read(&output).unwrap();
        let meta_len = plan.metadata_image.len();
        assert_eq!(&bytes[..meta_len], &plan.metadata_image[..]);
        let extent = &plan.images[0].extents[0];
        let start = extent.physical_offset as usize;
        let end = start + payload.len();
        assert_eq!(&bytes[start..end], &payload[..]);
        // extent 之后的分配余量必须是零。
        assert!(bytes[end..(start + extent.byte_count as usize)].iter().all(|&b| b == 0));

        std::fs::remove_dir_all(&root).ok();
    }
}
