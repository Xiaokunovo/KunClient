//! OplusSuper —— 欧加散包（OPPO / 一加 / realme 解包目录）super 合并。
//!
//! 语义对照 `opensource/GeekFlashCore` 的 Oplus 散包 Super 实现移植：
//!   · 从包内 `META/super_def*.json` 读取动态分区定义（出现多个必须显式选择，不猜 NV）；
//!   · 可选 `super_meta.path` 指向紧凑 LP metadata blob（geometry + header + tables）：
//!     逐项校验校验和，并与 super_def JSON 交叉核对（设备名/容量/对齐/块大小/slots/
//!     virtual_ab/分组/分区大小与属性），再按 blob 的 extent 生成写入计划；
//!   · 没有 `super_meta` blob 时按 JSON 现场生成 LP 元数据（默认 metadata 65536 字节、
//!     2 slots、4096 逻辑块、1 MiB 对齐、分区默认 readonly），再按对齐规则分配 extent；
//!   · 分区镜像支持 raw 与 Android sparse（sparse 的展开大小 / 块大小必须与定义一致）；
//!   · 写出逻辑复用 [`crate::dynamicsuper::write_super_image`]，产出 raw super.img。
//!
//! 与欧加散包相关的路径规则：
//!   · JSON 内的路径一律相对包根（`META` 的上一级目录），禁止绝对路径 / `..` / 盘符；
//!   · 指向大小 1..=4096 字节且内容以 `.img` / `.raw` 结尾的文本文件视为引用指针，
//!     递归跟随（最多 8 层，禁止成环）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use kun_core::bytes::{read_le_u16, read_le_u32, read_le_u64};
use kun_core::{Error, Result};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::dynamicsuper::{
    write_super_image, DynamicSuperExtent, DynamicSuperImage, DynamicSuperPlan,
};

const GEOMETRY_MAGIC: u32 = 0x616c4467;
const METADATA_MAGIC: u32 = 0x414c5030;
const LP_SECTOR_SIZE: u64 = 512;
const LP_RESERVED_BYTES: u64 = 4096;
const LP_GEOMETRY_BLOCK: u64 = 4096;
/// LP 元数据区起点：4 KiB 保留 + 主/备两份 geometry。
const LP_METADATA_START: u64 = LP_RESERVED_BYTES + LP_GEOMETRY_BLOCK * 2;
const LP_HEADER_V10_SIZE: u32 = 128;
const LP_HEADER_V12_SIZE: u32 = 256;
const LP_PARTITION_ENTRY_SIZE: u32 = 52;
const LP_EXTENT_ENTRY_SIZE: u32 = 24;
const LP_GROUP_ENTRY_SIZE: u32 = 48;
const LP_BLOCK_DEVICE_ENTRY_SIZE: u32 = 64;
const MAX_METADATA_BYTES: u32 = 4 * 1024 * 1024;
const DEFAULT_METADATA_SIZE: u32 = 65536;
const DEFAULT_METADATA_SLOTS: u32 = 2;
const DEFAULT_BLOCK_SIZE: u32 = 4096;
const DEFAULT_ALIGNMENT: u32 = 1048576;
const MAX_ALIGNMENT: u32 = 64 * 1024 * 1024;
const MAX_NAME_LEN: usize = 36;
const MAX_REFERENCE_DEPTH: usize = 8;
const MAX_DEFINITION_BYTES: u64 = 4 * 1024 * 1024;

/// 欧加散包 super 合并计划：在通用 [`DynamicSuperPlan`] 之外保留欧加散包的展示信息。
#[derive(Debug, Clone)]
pub struct OplusSuperPlan {
    pub dynamic: DynamicSuperPlan,
    pub virtual_ab: bool,
    pub logical_block_size: u32,
    pub metadata_max_size: u32,
    /// LP 分组名（含隐式 `default`，按 blob / 生成顺序）。
    pub groups: Vec<String>,
    /// 由块设备名推导的虚拟 super 镜像名，如 `IMAGES/super.img`。
    pub image_name: String,
    /// true = JSON 现场生成元数据；false = 来自 super_meta blob。
    pub metadata_created: bool,
}

impl OplusSuperPlan {
    pub fn write_super_image(
        &self,
        output: &Path,
        on_progress: impl FnMut(u64, u64, &str),
    ) -> Result<u64> {
        write_super_image(&self.dynamic, output, on_progress)
    }
}

// ── super_def 发现 / 选择 ────────────────────────────────────────────────────

fn is_super_def_json(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("super_def") && lower.ends_with(".json")
}

fn list_super_defs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .map(is_super_def_json)
                    .unwrap_or(false)
        })
        .collect();
    files.sort_by_key(|p| {
        p.file_name()
            .map(|n| n.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    });
    files
}

fn child_dir_ci(dir: &Path, name: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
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

fn child_file_ci(dir: &Path, name: &str) -> Option<PathBuf> {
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

/// 列出目录里的欧加散包 `super_def*.json`：
/// 优先 `<dir>/META/`，其次包根；都没有时再看一级子目录（如 `dir/image/META/`）。
pub fn discover_definition_files(dir: &Path) -> Vec<PathBuf> {
    if let Some(meta) = child_dir_ci(dir, "META") {
        let files = list_super_defs(&meta);
        if !files.is_empty() {
            return files;
        }
    }
    let root_files = list_super_defs(dir);
    if !root_files.is_empty() {
        return root_files;
    }
    let mut nested = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return nested;
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for sub in dirs {
        if let Some(meta) = child_dir_ci(&sub, "META") {
            let files = list_super_defs(&meta);
            if !files.is_empty() {
                nested.extend(files);
                continue;
            }
        }
        nested.extend(list_super_defs(&sub));
    }
    nested
}

/// 选择要使用的 super_def：显式 `--def` 优先；否则自动选择唯一一个，
/// 多个时返回错误（不猜 NV，让用户用 `--def` 明确指定）。
pub fn select_definition(dir: &Path, explicit: Option<&str>) -> Result<PathBuf> {
    if let Some(explicit) = explicit {
        let text = explicit.trim();
        if text.is_empty() {
            return Err(Error::invalid_input("--def 路径为空"));
        }
        for candidate in [dir.join(text), PathBuf::from(text)] {
            if candidate.is_file() {
                return Ok(fs::canonicalize(&candidate).unwrap_or(candidate));
            }
        }
        return Err(Error::not_found(format!(
            "找不到指定的 super_def：{text}"
        )));
    }
    let files = discover_definition_files(dir);
    match files.len() {
        0 => Err(Error::not_found(format!(
            "{} 里没有 META/super_def*.json 或 super_def*.json（欧加散包）",
            dir.display()
        ))),
        1 => Ok(fs::canonicalize(&files[0]).unwrap_or_else(|_| files[0].clone())),
        count => {
            let names: Vec<String> = files
                .iter()
                .filter_map(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .collect();
            Err(Error::invalid_input(format!(
                "发现 {count} 个 super_def（{}），请用 --def 显式选择（不猜 NV）",
                names.join("、")
            )))
        }
    }
}

// ── 路径规范化 / 引用跟随 ─────────────────────────────────────────────────────

fn invalid_definition(detail: impl AsRef<str>) -> Error {
    Error::protocol(format!("super_def 无效：{}", detail.as_ref()))
}

fn normalize_relative_path(text: &str) -> Result<String> {
    if text.is_empty()
        || text.len() > 4096
        || text.chars().any(|c| c.is_control() || c == ':')
    {
        return Err(invalid_definition(format!("路径非法：{text:?}")));
    }
    let normalized = text.replace('\\', "/");
    if normalized
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(invalid_definition(format!("路径非法：{text:?}")));
    }
    Ok(normalized)
}

/// 把 super_def 里的相对路径解析到包根下，并跟随文本指针（最多 8 层）。
/// 返回 `(实际文件路径, 最终相对路径)`。
fn resolve_reference(root: &Path, relative: &str) -> Result<(PathBuf, String)> {
    let mut current = normalize_relative_path(relative)?;
    let mut visited = HashSet::new();
    for depth in 0..=MAX_REFERENCE_DEPTH {
        if !visited.insert(current.clone()) {
            return Err(Error::protocol(format!(
                "super_def 引用出现循环：{relative}"
            )));
        }
        let path = root.join(current.replace('/', std::path::MAIN_SEPARATOR_STR));
        let meta = fs::metadata(&path)
            .map_err(|_| Error::not_found(format!("super_def 引用的文件不存在：{current}")))?;
        if !meta.is_file() {
            return Err(Error::not_found(format!(
                "super_def 引用的不是文件：{current}"
            )));
        }
        let len = meta.len();
        if len == 0 || len > 4096 {
            return Ok((path, current));
        }
        let bytes = fs::read(&path)
            .map_err(|e| Error::io(format!("读取 {current} 失败：{e}")))?;
        let Ok(text) = String::from_utf8(bytes) else {
            return Ok((path, current));
        };
        let trimmed = text.trim_matches(|c| c == ' ' || c == '\r' || c == '\n' || c == '\t');
        let lower = trimmed.to_ascii_lowercase();
        if !lower.ends_with(".img") && !lower.ends_with(".raw") {
            return Ok((path, current));
        }
        if depth == MAX_REFERENCE_DEPTH {
            return Err(Error::protocol(format!(
                "super_def 引用层级超过 {MAX_REFERENCE_DEPTH} 层：{relative}"
            )));
        }
        let next = normalize_relative_path(trimmed)?;
        current = match current.rfind('/') {
            Some(index) => format!("{}{}", &current[..=index], next),
            None => next,
        };
    }
    unreachable!()
}

/// super_def 所在的包根（`META` 的上一级；定义直接在包根时就是其所在目录）。
fn package_root_for(definition_path: &Path) -> Result<(PathBuf, PathBuf)> {
    let parent = definition_path
        .parent()
        .ok_or_else(|| invalid_definition("super_def 没有所在目录"))?;
    let is_meta = parent
        .file_name()
        .and_then(|n| n.to_str())
        .map(|n| n.eq_ignore_ascii_case("META"))
        .unwrap_or(false);
    if is_meta {
        let root = parent.parent().unwrap_or(parent).to_path_buf();
        Ok((root, parent.to_path_buf()))
    } else {
        let root = parent.to_path_buf();
        let meta_dir = child_dir_ci(&root, "META").unwrap_or_else(|| root.clone());
        Ok((root, meta_dir))
    }
}

// ── JSON 解析辅助 ────────────────────────────────────────────────────────────

fn json_u64(value: &Value, field: &str) -> Result<u64> {
    match value {
        Value::Number(number) => number
            .as_u64()
            .ok_or_else(|| invalid_definition(format!("{field} 不是非负整数"))),
        Value::String(text) => {
            if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid_definition(format!("{field} 不是非负整数：{text}")));
            }
            text.parse::<u64>()
                .map_err(|_| invalid_definition(format!("{field} 数值溢出：{text}")))
        }
        _ => Err(invalid_definition(format!("{field} 不是非负整数"))),
    }
}

fn required_u64(obj: &Map<String, Value>, key: &str, context: &str) -> Result<u64> {
    let object = obj
        .get(key)
        .ok_or_else(|| invalid_definition(format!("{context} 缺少 {key}")))?;
    json_u64(object, &format!("{context}.{key}"))
}

fn optional_u64(obj: &Map<String, Value>, key: &str, default: u64, context: &str) -> Result<u64> {
    match obj.get(key) {
        None => Ok(default),
        Some(value) => json_u64(value, &format!("{context}.{key}")),
    }
}

fn u32_field(value: u64, field: &str) -> Result<u32> {
    u32::try_from(value).map_err(|_| invalid_definition(format!("{field} 超出 32 位范围：{value}")))
}

fn optional_string(obj: &Map<String, Value>, key: &str, context: &str) -> Result<Option<String>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            if text.chars().any(|c| c.is_control()) {
                return Err(invalid_definition(format!(
                    "{context}.{key} 包含控制字符"
                )));
            }
            Ok(Some(text.clone()))
        }
        Some(_) => Err(invalid_definition(format!("{context}.{key} 不是字符串"))),
    }
}

fn required_string(obj: &Map<String, Value>, key: &str, context: &str) -> Result<String> {
    match optional_string(obj, key, context)? {
        Some(text) if !text.trim().is_empty() => Ok(text),
        _ => Err(invalid_definition(format!(
            "{context}.{key} 缺失或为空"
        ))),
    }
}

fn optional_bool(obj: &Map<String, Value>, key: &str, context: &str) -> Result<Option<bool>> {
    match obj.get(key) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(invalid_definition(format!("{context}.{key} 不是布尔值"))),
    }
}

fn required_array<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a Vec<Value>> {
    match obj.get(key) {
        Some(Value::Array(items)) => Ok(items),
        None => Err(invalid_definition(format!("缺少 {key} 数组"))),
        Some(_) => Err(invalid_definition(format!("{key} 不是数组"))),
    }
}

fn as_object<'a>(value: &'a Value, context: &str) -> Result<&'a Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| invalid_definition(format!("{context} 不是对象")))
}

#[derive(Debug, Clone)]
struct JsonDevice {
    name: String,
    size: u64,
    block_size: u32,
    alignment: u32,
    alignment_offset: u32,
}

#[derive(Debug, Clone)]
struct JsonGroup {
    name: String,
    maximum_size: u64,
}

#[derive(Debug, Clone)]
struct JsonPartition {
    name: String,
    size: u64,
    group_name: String,
    attributes: u32,
    path: String,
}

#[derive(Debug)]
struct JsonDefinition {
    definition_path: String,
    root: PathBuf,
    device: JsonDevice,
    groups: Vec<JsonGroup>,
    partitions: Vec<JsonPartition>,
    metadata_size: u32,
    metadata_slots: u32,
    metadata_slots_explicit: bool,
    metadata_path: Option<String>,
    virtual_ab: Option<bool>,
}

fn parse_definition_json(definition_path: &Path) -> Result<JsonDefinition> {
    let root = package_root_for(definition_path)?.0;
    let metadata = fs::metadata(definition_path)
        .map_err(|e| Error::io(format!("读取 {} 失败：{e}", definition_path.display())))?;
    if metadata.len() > MAX_DEFINITION_BYTES {
        return Err(invalid_definition(format!(
            "文件过大（{} 字节）",
            metadata.len()
        )));
    }
    let bytes = fs::read(definition_path)
        .map_err(|e| Error::io(format!("读取 {} 失败：{e}", definition_path.display())))?;
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|e| Error::protocol(format!("解析 super_def JSON 失败：{e}")))?;
    let root_obj = value
        .as_object()
        .ok_or_else(|| invalid_definition("根节点不是对象"))?;

    let devices = required_array(root_obj, "block_devices")?;
    if devices.len() != 1 {
        return Err(invalid_definition(format!(
            "block_devices 必须恰好 1 项（实际 {} 项）",
            devices.len()
        )));
    }
    let device_obj = as_object(&devices[0], "block_devices[0]")?;
    if optional_u64(device_obj, "flags", 0, "block_devices[0]")? != 0 {
        return Err(invalid_definition("block_devices[0].flags 必须为 0"));
    }
    let device = JsonDevice {
        name: required_string(device_obj, "name", "block_devices[0]")?,
        size: required_u64(device_obj, "size", "block_devices[0]")?,
        block_size: u32_field(
            optional_u64(
                device_obj,
                "block_size",
                DEFAULT_BLOCK_SIZE as u64,
                "block_devices[0]",
            )?,
            "block_devices[0].block_size",
        )?,
        alignment: u32_field(
            optional_u64(
                device_obj,
                "alignment",
                DEFAULT_ALIGNMENT as u64,
                "block_devices[0]",
            )?,
            "block_devices[0].alignment",
        )?,
        alignment_offset: u32_field(
            optional_u64(device_obj, "alignment_offset", 0, "block_devices[0]")?,
            "block_devices[0].alignment_offset",
        )?,
    };

    let group_values = required_array(root_obj, "groups")?;
    let mut groups = Vec::with_capacity(group_values.len());
    let mut group_names = HashSet::new();
    for (index, value) in group_values.iter().enumerate() {
        let context = format!("groups[{index}]");
        let object = as_object(value, &context)?;
        if optional_u64(object, "flags", 0, &context)? != 0 {
            return Err(invalid_definition(format!("{context}.flags 必须为 0")));
        }
        let name = required_string(object, "name", &context)?;
        if !group_names.insert(name.clone()) {
            return Err(invalid_definition(format!("分组重名：{name}")));
        }
        groups.push(JsonGroup {
            name,
            maximum_size: optional_u64(object, "maximum_size", 0, &context)?,
        });
    }

    let partition_values = required_array(root_obj, "partitions")?;
    if partition_values.is_empty() {
        return Err(invalid_definition("partitions 不能为空"));
    }
    let mut partitions = Vec::with_capacity(partition_values.len());
    let mut partition_names = HashSet::new();
    for (index, value) in partition_values.iter().enumerate() {
        let context = format!("partitions[{index}]");
        let object = as_object(value, &context)?;
        let name = required_string(object, "name", &context)?;
        if !partition_names.insert(name.clone()) {
            return Err(invalid_definition(format!("分区重名：{name}")));
        }
        if optional_bool(object, "is_dynamic", &context)? == Some(false) {
            return Err(invalid_definition(format!(
                "{context}（{name}）is_dynamic 必须为 true"
            )));
        }
        let size = optional_u64(object, "size", 0, &context)?;
        let group_name = optional_string(object, "group_name", &context)?
            .unwrap_or_else(|| "default".to_string());
        let attributes = u32_field(
            optional_u64(object, "attributes", 1, &context)?,
            &format!("{context}.attributes"),
        )?;
        let path = if size != 0 {
            match optional_string(object, "path", &context)? {
                Some(path) if !path.trim().is_empty() => path,
                _ => {
                    return Err(invalid_definition(format!(
                        "{context}（{name}）size 非 0 但缺少 path"
                    )));
                }
            }
        } else {
            String::new()
        };
        partitions.push(JsonPartition {
            name,
            size,
            group_name,
            attributes,
            path,
        });
    }

    // super_meta：非对象（含 null）按缺省处理（与参考实现一致）。
    let mut metadata_size = DEFAULT_METADATA_SIZE;
    let mut metadata_path = None;
    if let Some(Value::Object(meta_obj)) = root_obj.get("super_meta") {
        let size = optional_u64(meta_obj, "size", DEFAULT_METADATA_SIZE as u64, "super_meta")?;
        metadata_size = u32_field(size, "super_meta.size")?;
        metadata_path = optional_string(meta_obj, "path", "super_meta")?
            .filter(|text| !text.is_empty());
    }

    let metadata_slots_explicit = root_obj.contains_key("metadata_slots");
    let metadata_slots = u32_field(
        optional_u64(
            root_obj,
            "metadata_slots",
            DEFAULT_METADATA_SLOTS as u64,
            "super_def",
        )?,
        "metadata_slots",
    )?;
    let mut virtual_ab = optional_bool(root_obj, "virtual_ab", "super_def")?;

    // META/dynamic_partitions_info.txt 也能声明 virtual_ab；两处冲突则失败。
    let meta_dir = package_root_for(definition_path)?.1;
    if let Some(info_path) = child_file_ci(&meta_dir, "dynamic_partitions_info.txt") {
        let info_bytes = fs::read(&info_path)
            .map_err(|e| Error::io(format!("读取 {} 失败：{e}", info_path.display())))?;
        let info_text = String::from_utf8(info_bytes).map_err(|_| {
            invalid_definition("dynamic_partitions_info.txt 不是有效 UTF-8")
        })?;
        let mut inferred: Option<bool> = None;
        for line in info_text.split('\n') {
            let trimmed = line.trim();
            let mut fields = trimmed.splitn(2, '=');
            if fields.next().unwrap_or("") != "virtual_ab" {
                continue;
            }
            let Some(raw_value) = fields.next() else {
                return Err(invalid_definition(
                    "dynamic_partitions_info.txt 的 virtual_ab 行缺少 '='",
                ));
            };
            if inferred.is_some() || (raw_value != "true" && raw_value != "false") {
                return Err(invalid_definition(
                    "dynamic_partitions_info.txt 的 virtual_ab 行重复或取值非法",
                ));
            }
            inferred = Some(raw_value == "true");
        }
        if let (Some(from_json), Some(from_info)) = (virtual_ab, inferred) {
            if from_json != from_info {
                return Err(invalid_definition(format!(
                    "virtual_ab 与 dynamic_partitions_info.txt 不一致（JSON={from_json}，txt={from_info}）"
                )));
            }
        }
        if virtual_ab.is_none() {
            virtual_ab = inferred;
        }
    }

    Ok(JsonDefinition {
        definition_path: definition_path.to_string_lossy().into_owned(),
        root,
        device,
        groups,
        partitions,
        metadata_size,
        metadata_slots,
        metadata_slots_explicit,
        metadata_path,
        virtual_ab,
    })
}

// ── LP metadata blob 解析（紧凑格式：4096 geometry + header + tables） ────────

#[derive(Debug, Clone)]
struct BlobPartition {
    name: String,
    attributes: u32,
    first_extent_index: u32,
    extent_count: u32,
    group_index: u32,
    logical_size: u64,
}

#[derive(Debug, Clone)]
struct BlobExtent {
    sector_count: u64,
    target_type: u32,
    target_data: u64,
    target_source: u32,
}

#[derive(Debug, Clone)]
struct BlobGroup {
    name: String,
    flags: u32,
    maximum_size: u64,
}

#[derive(Debug, Clone)]
struct BlobBlockDevice {
    #[allow(dead_code)]
    first_logical_sector: u64,
    alignment: u32,
    alignment_offset: u32,
    size: u64,
    name: String,
    flags: u32,
}

#[derive(Debug)]
struct LpBlob {
    geometry_block: Vec<u8>,
    metadata_block: Vec<u8>,
    metadata_max_size: u32,
    slot_count: u32,
    logical_block_size: u32,
    major: u16,
    minor: u16,
    flags: u32,
    partitions: Vec<BlobPartition>,
    extents: Vec<BlobExtent>,
    groups: Vec<BlobGroup>,
    block_device: BlobBlockDevice,
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let digest = Sha256::digest(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn verify_checksum_field(bytes: &[u8], checksum_offset: usize, span_len: usize) -> bool {
    if span_len == 0
        || span_len > bytes.len()
        || checksum_offset + 32 > span_len
        || checksum_offset < 4
    {
        return false;
    }
    let stored = &bytes[checksum_offset..checksum_offset + 32];
    let mut zeroed = bytes[..span_len].to_vec();
    for byte in &mut zeroed[checksum_offset..checksum_offset + 32] {
        *byte = 0;
    }
    if sha256(&zeroed) == stored {
        return true;
    }
    // 兼容旧版 CRC32 (zlib)：前 4 字节是 CRC32，校验范围为除前 4 字节外的整段。
    let crc = kun_core::crc32::crc32(&zeroed[4..]);
    crc.to_le_bytes() == stored[..4]
}

#[derive(Debug, Clone, Copy)]
struct TableDesc {
    offset: u32,
    count: u32,
    entry_size: u32,
}

fn read_desc(header: &[u8], at: usize) -> TableDesc {
    TableDesc {
        offset: read_le_u32(header, at).unwrap_or(0),
        count: read_le_u32(header, at + 4).unwrap_or(0),
        entry_size: read_le_u32(header, at + 8).unwrap_or(0),
    }
}

fn validate_desc(desc: TableDesc, tables_size: u64, expected_entry: u32, label: &str) -> Result<()> {
    if desc.entry_size != expected_entry {
        return Err(Error::protocol(format!(
            "super_meta {label} 表项大小错误（{} != {expected_entry}）",
            desc.entry_size
        )));
    }
    let bytes = desc.count as u64 * desc.entry_size as u64;
    if desc.offset as u64 > tables_size || bytes > tables_size - desc.offset as u64 {
        return Err(Error::protocol(format!("super_meta {label} 表越界")));
    }
    Ok(())
}

fn table_range_non_overlap(descs: [TableDesc; 4]) -> bool {
    let ranges: Vec<(u64, u64)> = descs
        .iter()
        .map(|d| {
            let size = d.count as u64 * d.entry_size as u64;
            (d.offset as u64, d.offset as u64 + size)
        })
        .filter(|(start, end)| end > start)
        .collect();
    for (index, (start_a, end_a)) in ranges.iter().enumerate() {
        for (start_b, end_b) in ranges.iter().skip(index + 1) {
            if start_a < end_b && start_b < end_a {
                return false;
            }
        }
    }
    true
}

fn read_fixed_name(bytes: &[u8], offset: usize) -> String {
    crate::util::fixed_string(bytes, offset, MAX_NAME_LEN)
}

fn parse_metadata_blob(bytes: &[u8]) -> Result<LpBlob> {
    if bytes.len()
        < (LP_GEOMETRY_BLOCK + LP_HEADER_V10_SIZE as u64) as usize
    {
        return Err(Error::protocol("super_meta 文件过小"));
    }
    if bytes.len() > (LP_GEOMETRY_BLOCK + MAX_METADATA_BYTES as u64) as usize {
        return Err(Error::protocol("super_meta 文件过大"));
    }

    // geometry（4096 字节）
    let geometry_block = bytes[..LP_GEOMETRY_BLOCK as usize].to_vec();
    let geometry_magic = read_le_u32(&geometry_block, 0).unwrap_or(0);
    let struct_size = read_le_u32(&geometry_block, 4).unwrap_or(0);
    if geometry_magic != GEOMETRY_MAGIC
        || !(52..=4096).contains(&struct_size)
        || !verify_checksum_field(&geometry_block, 8, struct_size as usize)
    {
        return Err(Error::protocol("super_meta geometry 校验失败"));
    }
    let metadata_max_size = read_le_u32(&geometry_block, 40).unwrap_or(0);
    let slot_count = read_le_u32(&geometry_block, 44).unwrap_or(0);
    let logical_block_size = read_le_u32(&geometry_block, 48).unwrap_or(0);
    if metadata_max_size < 512
        || metadata_max_size % 512 != 0
        || metadata_max_size > MAX_METADATA_BYTES
    {
        return Err(Error::protocol(format!(
            "super_meta geometry 的 metadata 大小非法：{metadata_max_size}"
        )));
    }
    if slot_count == 0 || slot_count > 16 {
        return Err(Error::protocol(format!(
            "super_meta geometry 的 slot 数非法：{slot_count}"
        )));
    }
    if !(512..=1048576).contains(&logical_block_size) || !logical_block_size.is_power_of_two() {
        return Err(Error::protocol(format!(
            "super_meta geometry 的逻辑块大小非法：{logical_block_size}"
        )));
    }

    // metadata（header + tables）
    let metadata = &bytes[LP_GEOMETRY_BLOCK as usize..];
    if metadata.len() < LP_HEADER_V10_SIZE as usize {
        return Err(Error::protocol("super_meta metadata 过短"));
    }
    let magic = read_le_u32(metadata, 0).unwrap_or(0);
    let major = read_le_u16(metadata, 4).unwrap_or(0);
    let minor = read_le_u16(metadata, 6).unwrap_or(0);
    let header_size = read_le_u32(metadata, 8).unwrap_or(0);
    if magic != METADATA_MAGIC {
        return Err(Error::protocol("super_meta metadata header 魔数错误"));
    }
    if major != 10 || minor > 2 {
        return Err(Error::protocol(format!(
            "super_meta 元数据版本不支持：{major}.{minor}"
        )));
    }
    let expected_header_size = if minor < 2 {
        LP_HEADER_V10_SIZE
    } else {
        LP_HEADER_V12_SIZE
    };
    if header_size != expected_header_size {
        return Err(Error::protocol(format!(
            "super_meta metadata header 大小错误：{header_size}（版本 {major}.{minor} 应为 {expected_header_size}）"
        )));
    }
    if metadata.len() < expected_header_size as usize {
        return Err(Error::protocol("super_meta metadata header 越界"));
    }
    let header_bytes = &metadata[..expected_header_size as usize];
    let stored_header_hash = &header_bytes[12..44];
    let mut header_zeroed = header_bytes.to_vec();
    for byte in &mut header_zeroed[12..44] {
        *byte = 0;
    }
    if sha256(&header_zeroed) != stored_header_hash {
        return Err(Error::protocol("super_meta metadata header 校验失败"));
    }
    let tables_size = read_le_u32(metadata, 44).unwrap_or(0);
    let header_and_tables = expected_header_size as u64 + tables_size as u64;
    if header_and_tables != metadata.len() as u64 {
        return Err(Error::protocol(format!(
            "super_meta 元数据长度与 header/tables 不一致（文件 {} != 应为 {}）",
            metadata.len(),
            header_and_tables
        )));
    }
    if header_and_tables > metadata_max_size as u64 {
        return Err(Error::protocol(format!(
            "super_meta 元数据（{header_and_tables} 字节）超出 metadata 上限 {metadata_max_size}"
        )));
    }
    let tables = &metadata[expected_header_size as usize..];
    let stored_tables_hash = &metadata[48..80];
    if sha256(tables) != stored_tables_hash {
        return Err(Error::protocol("super_meta tables 校验失败"));
    }

    let partitions_desc = read_desc(header_bytes, 80);
    let extents_desc = read_desc(header_bytes, 92);
    let groups_desc = read_desc(header_bytes, 104);
    let block_devices_desc = read_desc(header_bytes, 116);
    validate_desc(partitions_desc, tables_size as u64, LP_PARTITION_ENTRY_SIZE, "partitions")?;
    validate_desc(extents_desc, tables_size as u64, LP_EXTENT_ENTRY_SIZE, "extents")?;
    validate_desc(groups_desc, tables_size as u64, LP_GROUP_ENTRY_SIZE, "groups")?;
    validate_desc(block_devices_desc, tables_size as u64, LP_BLOCK_DEVICE_ENTRY_SIZE, "block_devices")?;
    if !table_range_non_overlap([partitions_desc, extents_desc, groups_desc, block_devices_desc]) {
        return Err(Error::protocol("super_meta 元数据表相互重叠"));
    }
    let flags = if expected_header_size == LP_HEADER_V12_SIZE {
        read_le_u32(header_bytes, 128).unwrap_or(0)
    } else {
        0
    };
    if flags & !1 != 0 {
        return Err(Error::protocol(format!(
            "super_meta metadata header 含不支持的 flags：0x{flags:x}"
        )));
    }

    let mut groups = Vec::with_capacity(groups_desc.count as usize);
    for index in 0..groups_desc.count as usize {
        let at = groups_desc.offset as usize + index * groups_desc.entry_size as usize;
        groups.push(BlobGroup {
            name: read_fixed_name(tables, at),
            flags: read_le_u32(tables, at + 36).unwrap_or(0),
            maximum_size: read_le_u64(tables, at + 40).unwrap_or(0),
        });
    }
    if groups.iter().any(|g| g.flags != 0) {
        return Err(Error::protocol("super_meta 分组含不支持的 flags"));
    }
    if groups.iter().any(|g| g.name.is_empty()) {
        return Err(Error::protocol("super_meta 分组名为空"));
    }

    let mut extents = Vec::with_capacity(extents_desc.count as usize);
    for index in 0..extents_desc.count as usize {
        let at = extents_desc.offset as usize + index * extents_desc.entry_size as usize;
        extents.push(BlobExtent {
            sector_count: read_le_u64(tables, at).unwrap_or(0),
            target_type: read_le_u32(tables, at + 8).unwrap_or(0),
            target_data: read_le_u64(tables, at + 12).unwrap_or(0),
            target_source: read_le_u32(tables, at + 20).unwrap_or(0),
        });
    }

    let mut partitions = Vec::with_capacity(partitions_desc.count as usize);
    for index in 0..partitions_desc.count as usize {
        let at = partitions_desc.offset as usize + index * partitions_desc.entry_size as usize;
        let name = read_fixed_name(tables, at);
        if name.is_empty() {
            return Err(Error::protocol("super_meta 分区名为空"));
        }
        let attributes = read_le_u32(tables, at + 36).unwrap_or(0);
        if attributes & 2 != 0 {
            return Err(Error::protocol(format!(
                "super_meta 分区 {name} 使用了不支持的 slot_suffixed 属性"
            )));
        }
        let first_extent_index = read_le_u32(tables, at + 40).unwrap_or(0);
        let extent_count = read_le_u32(tables, at + 44).unwrap_or(0);
        let group_index = read_le_u32(tables, at + 48).unwrap_or(0);
        if group_index as usize >= groups.len() {
            return Err(Error::protocol(format!(
                "super_meta 分区 {name} 引用了不存在的分组 {group_index}"
            )));
        }
        let extent_end = first_extent_index
            .checked_add(extent_count)
            .map(|v| v as usize)
            .unwrap_or(usize::MAX);
        if extent_end > extents.len() {
            return Err(Error::protocol(format!(
                "super_meta 分区 {name} 的 extent 越界"
            )));
        }
        let mut logical_size: u64 = 0;
        for extent in &extents[first_extent_index as usize..extent_end] {
            let bytes = extent
                .sector_count
                .checked_mul(LP_SECTOR_SIZE)
                .ok_or_else(|| Error::protocol("super_meta extent 扇区数溢出"))?;
            logical_size = logical_size
                .checked_add(bytes)
                .ok_or_else(|| Error::protocol("super_meta 分区大小溢出"))?;
        }
        partitions.push(BlobPartition {
            name,
            attributes,
            first_extent_index,
            extent_count,
            group_index,
            logical_size,
        });
    }

    if block_devices_desc.count != 1 {
        return Err(Error::protocol(format!(
            "super_meta block_devices 必须恰好 1 项（实际 {} 项）",
            block_devices_desc.count
        )));
    }
    let bd_at = block_devices_desc.offset as usize;
    let block_device = BlobBlockDevice {
        first_logical_sector: read_le_u64(tables, bd_at).unwrap_or(0),
        alignment: read_le_u32(tables, bd_at + 8).unwrap_or(0),
        alignment_offset: read_le_u32(tables, bd_at + 12).unwrap_or(0),
        size: read_le_u64(tables, bd_at + 16).unwrap_or(0),
        name: read_fixed_name(tables, bd_at + 24),
        flags: read_le_u32(tables, bd_at + 60).unwrap_or(0),
    };
    if block_device.flags != 0 {
        return Err(Error::protocol("super_meta block_device 含不支持的 flags"));
    }
    if block_device.name.is_empty() {
        return Err(Error::protocol("super_meta block_device 名为空"));
    }

    Ok(LpBlob {
        geometry_block,
        metadata_block: metadata.to_vec(),
        metadata_max_size,
        slot_count,
        logical_block_size,
        major,
        minor,
        flags,
        partitions,
        extents,
        groups,
        block_device,
    })
}

fn metadata_region_len(metadata_max_size: u32, slot_count: u32) -> u64 {
    LP_METADATA_START + 2 * slot_count as u64 * metadata_max_size as u64
}

fn build_metadata_image(
    geometry_block: &[u8],
    metadata_block: &[u8],
    metadata_max_size: u32,
    slot_count: u32,
) -> Result<Vec<u8>> {
    let mut image = vec![0u8; LP_RESERVED_BYTES as usize];
    image.extend_from_slice(geometry_block);
    image.extend_from_slice(geometry_block);
    let mut slot = vec![0u8; metadata_max_size as usize];
    if metadata_block.len() > slot.len() {
        return Err(Error::protocol("LP 元数据超出 metadata 大小上限"));
    }
    slot[..metadata_block.len()].copy_from_slice(metadata_block);
    for _ in 0..slot_count.saturating_mul(2) {
        image.extend_from_slice(&slot);
    }
    Ok(image)
}

/// 校验 blob 内的 extent 排布：linear、按逻辑块对齐、位于元数据区之后、互不重叠、落在容量内。
fn validate_blob_extents(blob: &LpBlob, metadata_len: u64) -> Result<u64> {
    let capacity = blob.block_device.size;
    let block = blob.logical_block_size as u64;
    if capacity == 0 || capacity % block != 0 || capacity / block > u32::MAX as u64 {
        return Err(Error::protocol("super_meta block_device 容量参数非法"));
    }
    if metadata_len > capacity {
        return Err(Error::protocol(format!(
            "super_meta 元数据区（{metadata_len} 字节）超过块设备容量 {capacity} 字节"
        )));
    }
    let mut ranges: Vec<(u64, u64)> = Vec::with_capacity(blob.extents.len());
    for extent in &blob.extents {
        if extent.target_type != 0 || extent.target_source != 0 {
            return Err(Error::protocol("super_meta extent 含不支持的 target 类型"));
        }
        let start = extent
            .target_data
            .checked_mul(LP_SECTOR_SIZE)
            .ok_or_else(|| Error::protocol("super_meta extent 偏移溢出"))?;
        let size = extent
            .sector_count
            .checked_mul(LP_SECTOR_SIZE)
            .ok_or_else(|| Error::protocol("super_meta extent 大小溢出"))?;
        let end = start
            .checked_add(size)
            .ok_or_else(|| Error::protocol("super_meta extent 越界"))?;
        if start % block != 0 || size % block != 0 {
            return Err(Error::protocol("super_meta extent 未按逻辑块对齐"));
        }
        if end > capacity {
            return Err(Error::protocol("super_meta extent 超出 block_device 容量"));
        }
        ranges.push((start, end));
    }
    ranges.sort_by_key(|(start, _)| *start);
    let mut previous_end = metadata_len;
    for (start, end) in ranges {
        if start < previous_end {
            return Err(Error::protocol(
                "super_meta extent 与元数据区重叠或相互重叠",
            ));
        }
        previous_end = end;
    }

    // 分组容量校验：maximum_size == 0 表示不限。
    let mut used = vec![0u64; blob.groups.len()];
    for partition in &blob.partitions {
        let slot = &mut used[partition.group_index as usize];
        *slot = slot
            .checked_add(partition.logical_size)
            .ok_or_else(|| Error::protocol("super_meta 分组用量溢出"))?;
    }
    for (group, used_bytes) in blob.groups.iter().zip(used.iter()) {
        if group.maximum_size != 0 && *used_bytes > group.maximum_size {
            return Err(Error::protocol(format!(
                "super_meta 分组 {} 超出 maximum_size（{used_bytes} > {}）",
                group.name, group.maximum_size
            )));
        }
    }
    Ok(capacity)
}

fn validate_json_against_blob(def: &JsonDefinition, blob: &LpBlob) -> Result<()> {
    let mismatch = |detail: String| {
        Error::protocol(format!("super_def 与 super_meta 不一致：{detail}"))
    };
    if blob.block_device.size != def.device.size {
        return Err(mismatch("块设备容量不一致".to_string()));
    }
    if blob.block_device.name != def.device.name {
        return Err(mismatch(format!(
            "块设备名不一致（{} != {}）",
            blob.block_device.name, def.device.name
        )));
    }
    if blob.block_device.alignment != def.device.alignment {
        return Err(mismatch(format!(
            "alignment 不一致（{} != {}）",
            blob.block_device.alignment, def.device.alignment
        )));
    }
    if blob.block_device.alignment_offset != def.device.alignment_offset {
        return Err(mismatch(format!(
            "alignment_offset 不一致（{} != {}）",
            blob.block_device.alignment_offset, def.device.alignment_offset
        )));
    }
    if blob.logical_block_size != def.device.block_size {
        return Err(mismatch(format!(
            "块大小不一致（{} != {}）",
            blob.logical_block_size, def.device.block_size
        )));
    }
    if blob.metadata_max_size != def.metadata_size {
        return Err(mismatch(format!(
            "metadata 大小不一致（{} != {}）",
            blob.metadata_max_size, def.metadata_size
        )));
    }
    if def.metadata_slots_explicit && blob.slot_count != def.metadata_slots {
        return Err(mismatch(format!(
            "metadata_slots 不一致（{} != {}）",
            blob.slot_count, def.metadata_slots
        )));
    }
    if let Some(virtual_ab) = def.virtual_ab {
        if ((blob.flags & 1) != 0) != virtual_ab {
            return Err(mismatch(format!(
                "virtual_ab 不一致（blob={}，JSON={virtual_ab}）",
                (blob.flags & 1) != 0
            )));
        }
    }

    let expected_groups: HashMap<&str, u64> = def
        .groups
        .iter()
        .map(|group| (group.name.as_str(), group.maximum_size))
        .collect();
    if blob.groups.len() != expected_groups.len() {
        return Err(mismatch(format!(
            "分组数量不一致（{} != {}）",
            blob.groups.len(),
            expected_groups.len()
        )));
    }
    for group in &blob.groups {
        let Some(expected_max) = expected_groups.get(group.name.as_str()) else {
            return Err(mismatch(format!("分组 {} 未在 super_def 中声明", group.name)));
        };
        if *expected_max != group.maximum_size {
            return Err(mismatch(format!(
                "分组 {} 的 maximum_size 不一致（{} != {expected_max}）",
                group.name, group.maximum_size
            )));
        }
    }

    let expected_partitions: HashMap<&str, &JsonPartition> = def
        .partitions
        .iter()
        .map(|partition| (partition.name.as_str(), partition))
        .collect();
    if blob.partitions.len() != expected_partitions.len() {
        return Err(mismatch(format!(
            "分区数量不一致（{} != {}）",
            blob.partitions.len(),
            expected_partitions.len()
        )));
    }
    for partition in &blob.partitions {
        let Some(expected) = expected_partitions.get(partition.name.as_str()) else {
            return Err(mismatch(format!(
                "分区 {} 未在 super_def 中声明",
                partition.name
            )));
        };
        if partition.logical_size != expected.size {
            return Err(mismatch(format!(
                "分区 {} 大小不一致（{} != {}）",
                partition.name, partition.logical_size, expected.size
            )));
        }
        if partition.attributes != expected.attributes {
            return Err(mismatch(format!(
                "分区 {} 的 attributes 不一致（{} != {}）",
                partition.name, partition.attributes, expected.attributes
            )));
        }
        let group_name = &blob.groups[partition.group_index as usize].name;
        if group_name != &expected.group_name {
            return Err(mismatch(format!(
                "分区 {} 的分组不一致（{group_name} != {}）",
                partition.name, expected.group_name
            )));
        }
    }
    Ok(())
}

// ── 分区镜像校验 ─────────────────────────────────────────────────────────────

fn validate_partition_image(
    path: &Path,
    partition_name: &str,
    expected_size: u64,
    logical_block_size: u32,
) -> Result<bool> {
    let meta = fs::metadata(path).map_err(|e| {
        Error::io(format!(
            "分区 {partition_name} 的镜像不存在或无法访问（{}）：{e}",
            path.display()
        ))
    })?;
    if !meta.is_file() {
        return Err(Error::protocol(format!(
            "分区 {partition_name} 的镜像不是文件：{}",
            path.display()
        )));
    }
    let len = meta.len();
    if len == 0 {
        return Err(Error::protocol(format!(
            "分区 {partition_name} 的镜像为空：{}",
            path.display()
        )));
    }
    if crate::sparse::has_sparse_magic(path) {
        let info = crate::sparse::inspect(path)?;
        if info.block_size != logical_block_size {
            return Err(Error::protocol(format!(
                "分区 {partition_name} 的 sparse 块大小不一致（{} != {logical_block_size}）",
                info.block_size
            )));
        }
        let expanded = info.expanded_size();
        if expanded != expected_size {
            return Err(Error::protocol(format!(
                "分区 {partition_name} 的镜像展开大小不一致（{expanded} != super_def {expected_size}）"
            )));
        }
        Ok(true)
    } else {
        if len != expected_size {
            return Err(Error::protocol(format!(
                "分区 {partition_name} 的镜像大小不一致（文件 {len} != super_def {expected_size}）"
            )));
        }
        Ok(false)
    }
}

fn build_dynamic_image(
    partition_name: &str,
    source_path: &Path,
    expanded_size: u64,
    allocated_size: u64,
    sparse: bool,
    extents: Vec<DynamicSuperExtent>,
) -> DynamicSuperImage {
    DynamicSuperImage {
        partition_name: partition_name.to_string(),
        source_path: source_path.to_string_lossy().into_owned(),
        expanded_size,
        allocated_size,
        sparse,
        extents,
    }
}

// ── 由 super_meta blob 生成计划 ─────────────────────────────────────────────

fn plan_from_blob(def: &JsonDefinition, metadata_path: &str) -> Result<OplusSuperPlan> {
    let (blob_path, _) = resolve_reference(&def.root, metadata_path)?;
    let bytes = fs::read(&blob_path)
        .map_err(|e| Error::io(format!("读取 {} 失败：{e}", blob_path.display())))?;
    let blob = parse_metadata_blob(&bytes)?;
    let metadata_len = metadata_region_len(blob.metadata_max_size, blob.slot_count);
    let capacity = validate_blob_extents(&blob, metadata_len)?;
    validate_json_against_blob(def, &blob)?;

    let metadata_image = build_metadata_image(
        &blob.geometry_block,
        &blob.metadata_block,
        blob.metadata_max_size,
        blob.slot_count,
    )?;
    if metadata_image.len() as u64 != metadata_len {
        return Err(Error::protocol("构造的 LP 元数据区长度异常"));
    }

    let expected: HashMap<&str, &JsonPartition> = def
        .partitions
        .iter()
        .map(|partition| (partition.name.as_str(), partition))
        .collect();
    let mut images = Vec::new();
    for partition in &blob.partitions {
        if partition.logical_size == 0 {
            continue;
        }
        let Some(expected_partition) = expected.get(partition.name.as_str()) else {
            return Err(Error::protocol(format!(
                "super_def 缺少分区 {} 的定义",
                partition.name
            )));
        };
        let (image_path, _) = resolve_reference(&def.root, &expected_partition.path)?;
        let sparse = validate_partition_image(
            &image_path,
            &partition.name,
            partition.logical_size,
            blob.logical_block_size,
        )?;
        let first = partition.first_extent_index as usize;
        let end = first + partition.extent_count as usize;
        let mut logical_offset = 0u64;
        let mut extents = Vec::new();
        for extent in &blob.extents[first..end] {
            let byte_count = extent
                .sector_count
                .checked_mul(LP_SECTOR_SIZE)
                .ok_or_else(|| Error::protocol("super_meta extent 大小溢出"))?;
            if byte_count == 0 {
                continue;
            }
            extents.push(DynamicSuperExtent {
                logical_offset,
                physical_offset: extent
                    .target_data
                    .checked_mul(LP_SECTOR_SIZE)
                    .ok_or_else(|| Error::protocol("super_meta extent 偏移溢出"))?,
                byte_count,
            });
            logical_offset = logical_offset
                .checked_add(byte_count)
                .ok_or_else(|| Error::protocol("super_meta 分区大小溢出"))?;
        }
        if logical_offset != partition.logical_size {
            return Err(Error::protocol(format!(
                "super_meta 分区 {} 的 extent 总长与逻辑大小不一致",
                partition.name
            )));
        }
        images.push(build_dynamic_image(
            &partition.name,
            &image_path,
            partition.logical_size,
            partition.logical_size,
            sparse,
            extents,
        ));
    }

    let dynamic = DynamicSuperPlan {
        definition_path: def.definition_path.clone(),
        metadata_path: blob_path.to_string_lossy().into_owned(),
        metadata_filename: blob_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        metadata_image,
        block_device_size: capacity,
        metadata_slot_count: blob.slot_count,
        metadata_major_version: blob.major,
        metadata_minor_version: blob.minor,
        images,
    };
    Ok(OplusSuperPlan {
        dynamic,
        virtual_ab: (blob.flags & 1) != 0,
        logical_block_size: blob.logical_block_size,
        metadata_max_size: blob.metadata_max_size,
        groups: blob.groups.iter().map(|g| g.name.clone()).collect(),
        image_name: format!("IMAGES/{}.img", blob.block_device.name),
        metadata_created: false,
    })
}

// ── 由 JSON 现场生成 LP 元数据并分配 extent ──────────────────────────────────

fn valid_lp_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME_LEN
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn validate_geometry(
    metadata_max_size: u32,
    slot_count: u32,
    block_size: u32,
) -> Result<()> {
    if metadata_max_size < 512
        || metadata_max_size % 512 != 0
        || metadata_max_size > MAX_METADATA_BYTES
    {
        return Err(invalid_definition(format!(
            "metadata 大小非法：{metadata_max_size}"
        )));
    }
    if slot_count == 0 || slot_count > 16 {
        return Err(invalid_definition(format!("metadata_slots 非法：{slot_count}")));
    }
    if !(512..=1048576).contains(&block_size) || !block_size.is_power_of_two() {
        return Err(invalid_definition(format!("block_size 非法：{block_size}")));
    }
    Ok(())
}

fn validate_layout_config(def: &JsonDefinition) -> Result<()> {
    validate_geometry(
        def.metadata_size,
        def.metadata_slots,
        def.device.block_size,
    )?;
    let block = def.device.block_size as u64;
    if def.device.size == 0
        || def.device.size % block != 0
        || def.device.size / block > u32::MAX as u64
    {
        return Err(invalid_definition(format!(
            "block_device.size 非法：{}（需为 {block} 的正整数倍且不超过 {} 块）",
            def.device.size,
            u32::MAX
        )));
    }
    if def.device.alignment > MAX_ALIGNMENT {
        return Err(invalid_definition(format!(
            "alignment 超过上限 {MAX_ALIGNMENT}：{}",
            def.device.alignment
        )));
    }
    if def.device.alignment % def.device.block_size != 0 {
        return Err(invalid_definition(format!(
            "alignment（{}）必须是 block_size（{}）的整数倍",
            def.device.alignment, def.device.block_size
        )));
    }
    if def.device.alignment_offset % def.device.block_size != 0 {
        return Err(invalid_definition(format!(
            "alignment_offset（{}）必须是 block_size（{}）的整数倍",
            def.device.alignment_offset, def.device.block_size
        )));
    }
    if def.device.alignment == 0 {
        if def.device.alignment_offset != 0 {
            return Err(invalid_definition(
                "alignment 为 0 时 alignment_offset 必须为 0",
            ));
        }
    } else if def.device.alignment_offset >= def.device.alignment {
        return Err(invalid_definition(format!(
            "alignment_offset（{}）必须小于 alignment（{}）",
            def.device.alignment_offset, def.device.alignment
        )));
    }
    if !valid_lp_name(&def.device.name) {
        return Err(invalid_definition(format!(
            "block_device.name 不是合法 LP 名称（1..=36 位 ASCII 字母/数字/下划线）：{}",
            def.device.name
        )));
    }
    for group in &def.groups {
        if !valid_lp_name(&group.name) {
            return Err(invalid_definition(format!(
                "分组名不是合法 LP 名称：{}",
                group.name
            )));
        }
    }
    for partition in &def.partitions {
        if !valid_lp_name(&partition.name) {
            return Err(invalid_definition(format!(
                "分区名不是合法 LP 名称：{}",
                partition.name
            )));
        }
        if partition.size % block != 0 {
            return Err(invalid_definition(format!(
                "分区 {} 的 size（{}）不是 block_size（{block}）的整数倍",
                partition.name, partition.size
            )));
        }
        // minor=2 允许 readonly(1) / slot_suffixed(2) / updated(4) / disabled(8)，
        // 但动态分区布局不支持 slot_suffixed。
        if partition.attributes & !0xF != 0 {
            return Err(invalid_definition(format!(
                "分区 {} 的 attributes 含未知位：0x{:x}",
                partition.name, partition.attributes
            )));
        }
        if partition.attributes & 2 != 0 {
            return Err(invalid_definition(format!(
                "分区 {} 使用了不支持的 slot_suffixed 属性",
                partition.name
            )));
        }
    }
    Ok(())
}

/// 按 `alignment` / `alignment_offset` 找从 `cursor` 起第一个可用的块对齐起始扇区（扇区单位）。
fn align_start_sector(cursor: u64, end: u64, alignment: u32, alignment_offset: u32, block: u32) -> u64 {
    let block_sectors = (block / 512) as u64;
    let mut candidate = cursor.next_multiple_of(block_sectors);
    if alignment == 0 {
        return candidate;
    }
    let alignment_sectors = (alignment / 512) as u64;
    let offset_sectors = (alignment_offset / 512) as u64;
    let want = offset_sectors % alignment_sectors;
    let rem = candidate % alignment_sectors;
    let delta = (want + alignment_sectors - rem) % alignment_sectors;
    candidate = candidate.saturating_add(delta);
    if candidate >= end {
        return end;
    }
    candidate
}

fn push_le_u16(out: &mut [u8], at: usize, value: u16) {
    out[at..at + 2].copy_from_slice(&value.to_le_bytes());
}
fn push_le_u32(out: &mut [u8], at: usize, value: u32) {
    out[at..at + 4].copy_from_slice(&value.to_le_bytes());
}
fn push_le_u64(out: &mut [u8], at: usize, value: u64) {
    out[at..at + 8].copy_from_slice(&value.to_le_bytes());
}
fn write_lp_name(out: &mut [u8], at: usize, name: &str) {
    let bytes = name.as_bytes();
    out[at..at + bytes.len()].copy_from_slice(bytes);
}

#[allow(clippy::too_many_arguments)]
fn encode_geometry(
    metadata_max_size: u32,
    slot_count: u32,
    logical_block_size: u32,
) -> Vec<u8> {
    let mut block = vec![0u8; LP_GEOMETRY_BLOCK as usize];
    push_le_u32(&mut block, 0, GEOMETRY_MAGIC);
    push_le_u32(&mut block, 4, 52); // sizeof(LpMetadataGeometry)
    push_le_u32(&mut block, 40, metadata_max_size);
    push_le_u32(&mut block, 44, slot_count);
    push_le_u32(&mut block, 48, logical_block_size);
    let hash = sha256(&block[..52]);
    block[8..40].copy_from_slice(&hash);
    block
}

#[derive(Debug, Clone)]
struct EncPartition {
    name: String,
    attributes: u32,
    first_extent_index: u32,
    extent_count: u32,
    group_index: u32,
}

#[derive(Debug, Clone)]
struct EncExtent {
    sector_count: u64,
    target_data: u64,
}

#[allow(clippy::too_many_arguments)]
fn encode_metadata_block(
    metadata_max_size: u32,
    virtual_ab: bool,
    device: &JsonDevice,
    first_logical_sector: u64,
    groups: &[(String, u64)],
    partitions: &[EncPartition],
    extents: &[EncExtent],
) -> Result<Vec<u8>> {
    let header_size = LP_HEADER_V12_SIZE;
    let tables_size = partitions.len() as u64 * LP_PARTITION_ENTRY_SIZE as u64
        + extents.len() as u64 * LP_EXTENT_ENTRY_SIZE as u64
        + groups.len() as u64 * LP_GROUP_ENTRY_SIZE as u64
        + LP_BLOCK_DEVICE_ENTRY_SIZE as u64;
    if header_size as u64 + tables_size > metadata_max_size as u64 {
        return Err(invalid_definition(format!(
            "LP 元数据（header {header_size} + tables {tables_size} 字节）超出 metadata 大小 {metadata_max_size}"
        )));
    }

    let mut metadata = vec![0u8; metadata_max_size as usize];
    let tables_start = header_size as usize;
    let partitions_offset = 0u64;
    let extents_offset = partitions.len() as u64 * LP_PARTITION_ENTRY_SIZE as u64;
    let groups_offset = extents_offset + extents.len() as u64 * LP_EXTENT_ENTRY_SIZE as u64;
    let block_devices_offset = groups_offset + groups.len() as u64 * LP_GROUP_ENTRY_SIZE as u64;
    let tables = &mut metadata[tables_start..tables_start + tables_size as usize];

    for (index, partition) in partitions.iter().enumerate() {
        let at = partitions_offset as usize + index * LP_PARTITION_ENTRY_SIZE as usize;
        write_lp_name(tables, at, &partition.name);
        push_le_u32(tables, at + 36, partition.attributes);
        push_le_u32(tables, at + 40, partition.first_extent_index);
        push_le_u32(tables, at + 44, partition.extent_count);
        push_le_u32(tables, at + 48, partition.group_index);
    }
    for (index, extent) in extents.iter().enumerate() {
        let at = extents_offset as usize + index * LP_EXTENT_ENTRY_SIZE as usize;
        push_le_u64(tables, at, extent.sector_count);
        push_le_u32(tables, at + 8, 0); // LINEAR
        push_le_u64(tables, at + 12, extent.target_data);
        push_le_u32(tables, at + 20, 0);
    }
    for (index, (name, maximum_size)) in groups.iter().enumerate() {
        let at = groups_offset as usize + index * LP_GROUP_ENTRY_SIZE as usize;
        write_lp_name(tables, at, name);
        push_le_u32(tables, at + 36, 0);
        push_le_u64(tables, at + 40, *maximum_size);
    }
    {
        let at = block_devices_offset as usize;
        push_le_u64(tables, at, first_logical_sector);
        push_le_u32(tables, at + 8, device.alignment);
        push_le_u32(tables, at + 12, device.alignment_offset);
        push_le_u64(tables, at + 16, device.size);
        write_lp_name(tables, at + 24, &device.name);
        push_le_u32(tables, at + 60, 0);
    }
    let tables_hash = sha256(tables);

    let header = &mut metadata[..header_size as usize];
    push_le_u32(header, 0, METADATA_MAGIC);
    push_le_u16(header, 4, 10);
    push_le_u16(header, 6, 2);
    push_le_u32(header, 8, header_size);
    // [12..44] header checksum 先留零，最后计算。
    push_le_u32(header, 44, tables_size as u32);
    header[48..80].copy_from_slice(&tables_hash);
    push_le_u32(header, 80, partitions_offset as u32);
    push_le_u32(header, 84, partitions.len() as u32);
    push_le_u32(header, 88, LP_PARTITION_ENTRY_SIZE);
    push_le_u32(header, 92, extents_offset as u32);
    push_le_u32(header, 96, extents.len() as u32);
    push_le_u32(header, 100, LP_EXTENT_ENTRY_SIZE);
    push_le_u32(header, 104, groups_offset as u32);
    push_le_u32(header, 108, groups.len() as u32);
    push_le_u32(header, 112, LP_GROUP_ENTRY_SIZE);
    push_le_u32(header, 116, block_devices_offset as u32);
    push_le_u32(header, 120, 1);
    push_le_u32(header, 124, LP_BLOCK_DEVICE_ENTRY_SIZE);
    push_le_u32(header, 128, if virtual_ab { 1 } else { 0 });
    let header_hash = sha256(&metadata[..header_size as usize]);
    metadata[12..44].copy_from_slice(&header_hash);
    Ok(metadata)
}

fn plan_created(def: &JsonDefinition) -> Result<OplusSuperPlan> {
    validate_layout_config(def)?;
    let block = def.device.block_size as u64;
    let block_sectors = block / 512;
    let total_sectors = def.device.size / 512;

    // 分组：隐式 default 永远在第 0 位；JSON 声明的 default 只允许 max=0。
    let mut groups: Vec<(String, u64)> = vec![("default".to_string(), 0)];
    let mut group_index: HashMap<String, u32> = HashMap::new();
    group_index.insert("default".to_string(), 0);
    let mut declared_default = false;
    for group in &def.groups {
        if group.name == "default" {
            if declared_default || group.maximum_size != 0 {
                return Err(invalid_definition(
                    "default 分组重复声明或 maximum_size 非 0",
                ));
            }
            declared_default = true;
            continue;
        }
        if group_index.contains_key(&group.name) {
            return Err(invalid_definition(format!("分组重名：{}", group.name)));
        }
        let index = groups.len() as u32;
        group_index.insert(group.name.clone(), index);
        groups.push((group.name.clone(), group.maximum_size));
    }

    let metadata_len = metadata_region_len(def.metadata_size, def.metadata_slots);
    let align_unit = if def.device.alignment == 0 {
        block
    } else {
        def.device.alignment as u64
    };
    let first_byte = metadata_len.next_multiple_of(align_unit);
    if first_byte >= def.device.size {
        return Err(invalid_definition(format!(
            "super 容量（{} 字节）不足：元数据区加对齐需要 {first_byte} 字节",
            def.device.size
        )));
    }
    let first_sector = first_byte / 512;
    let first_logical_sector = first_sector;

    let mut extent_list: Vec<EncExtent> = Vec::new();
    let mut encoded_partitions: Vec<EncPartition> = Vec::new();
    let mut images: Vec<DynamicSuperImage> = Vec::new();
    let mut cursor = first_sector;
    let mut group_used = vec![0u64; groups.len()];

    for partition in &def.partitions {
        let Some(&gi) = group_index.get(&partition.group_name) else {
            return Err(invalid_definition(format!(
                "分区 {} 引用了未声明的分组 {}",
                partition.name, partition.group_name
            )));
        };
        if partition.size == 0 {
            encoded_partitions.push(EncPartition {
                name: partition.name.clone(),
                attributes: partition.attributes,
                first_extent_index: extent_list.len() as u32,
                extent_count: 0,
                group_index: gi,
            });
            continue;
        }
        let sectors_needed = partition.size / 512;
        let start = align_start_sector(
            cursor,
            total_sectors,
            def.device.alignment,
            def.device.alignment_offset,
            def.device.block_size,
        );
        if start >= total_sectors {
            return Err(invalid_definition(format!(
                "super 容量不足：分区 {} 需要 {} 字节",
                partition.name, partition.size
            )));
        }
        let available = total_sectors - start;
        let usable = available - available % block_sectors;
        if usable < sectors_needed {
            return Err(invalid_definition(format!(
                "super 容量不足：分区 {} 需要 {} 字节，仅剩 {} 字节",
                partition.name,
                partition.size,
                usable * 512
            )));
        }
        let extent_index = extent_list.len() as u32;
        extent_list.push(EncExtent {
            sector_count: sectors_needed,
            target_data: start,
        });
        cursor = start + sectors_needed;

        let (image_path, _) = resolve_reference(&def.root, &partition.path)?;
        let sparse = validate_partition_image(
            &image_path,
            &partition.name,
            partition.size,
            def.device.block_size,
        )?;
        images.push(build_dynamic_image(
            &partition.name,
            &image_path,
            partition.size,
            partition.size,
            sparse,
            vec![DynamicSuperExtent {
                logical_offset: 0,
                physical_offset: start * 512,
                byte_count: partition.size,
            }],
        ));
        encoded_partitions.push(EncPartition {
            name: partition.name.clone(),
            attributes: partition.attributes,
            first_extent_index: extent_index,
            extent_count: 1,
            group_index: gi,
        });
        group_used[gi as usize] = group_used[gi as usize]
            .checked_add(partition.size)
            .ok_or_else(|| invalid_definition("分组用量溢出"))?;
    }

    for (index, (name, maximum_size)) in groups.iter().enumerate() {
        if *maximum_size != 0 && group_used[index] > *maximum_size {
            return Err(invalid_definition(format!(
                "分组 {name} 超出 maximum_size（{} > {maximum_size}）",
                group_used[index]
            )));
        }
    }

    let virtual_ab = def.virtual_ab.unwrap_or(false);
    let geometry_block = encode_geometry(
        def.metadata_size,
        def.metadata_slots,
        def.device.block_size,
    );
    let metadata_block = encode_metadata_block(
        def.metadata_size,
        virtual_ab,
        &def.device,
        first_logical_sector,
        &groups,
        &encoded_partitions,
        &extent_list,
    )?;
    let metadata_image = build_metadata_image(
        &geometry_block,
        &metadata_block,
        def.metadata_size,
        def.metadata_slots,
    )?;

    let dynamic = DynamicSuperPlan {
        definition_path: def.definition_path.clone(),
        metadata_path: String::new(),
        metadata_filename: String::new(),
        metadata_image,
        block_device_size: def.device.size,
        metadata_slot_count: def.metadata_slots,
        metadata_major_version: 10,
        metadata_minor_version: 2,
        images,
    };
    Ok(OplusSuperPlan {
        dynamic,
        virtual_ab,
        logical_block_size: def.device.block_size,
        metadata_max_size: def.metadata_size,
        groups: groups.into_iter().map(|(name, _)| name).collect(),
        image_name: format!("IMAGES/{}.img", def.device.name),
        metadata_created: true,
    })
}

// ── 公开入口 ─────────────────────────────────────────────────────────────────

/// 解析一个欧加散包 `super_def*.json`，生成完整的 super 合并计划。
pub fn create(definition_path: &Path) -> Result<OplusSuperPlan> {
    let canonical = fs::canonicalize(definition_path).unwrap_or_else(|_| definition_path.to_path_buf());
    let mut def = parse_definition_json(&canonical)?;
    def.definition_path = canonical.to_string_lossy().into_owned();
    match def.metadata_path.clone() {
        Some(metadata_path) => plan_from_blob(&def, &metadata_path),
        None => plan_created(&def),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kun-storage-oplussuper-test-{}-{tag}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_raw(path: &Path, size: usize, seed: u8) {
        let bytes: Vec<u8> = (0..size).map(|i| (i as u8).wrapping_add(seed)).collect();
        fs::write(path, bytes).unwrap();
    }

    fn write_definition(root: &Path, name: &str, json: &Value) -> PathBuf {
        let meta = root.join("META");
        fs::create_dir_all(&meta).unwrap();
        let path = meta.join(name);
        fs::write(&path, serde_json::to_vec_pretty(json).unwrap()).unwrap();
        path
    }

    fn minimal_json() -> Value {
        serde_json::json!({
            "metadata_slots": 2,
            "virtual_ab": false,
            "block_devices": [{
                "name": "super",
                "size": 16 * 1024 * 1024u64,
                "block_size": 4096,
                "alignment": 1048576,
                "alignment_offset": 0,
                "flags": 0
            }],
            "groups": [
                { "name": "default", "maximum_size": 0 },
                { "name": "qti_dynamic_partitions", "maximum_size": 0 }
            ],
            "partitions": [
                { "name": "system", "size": 4096 * 3, "group_name": "qti_dynamic_partitions", "attributes": 1, "is_dynamic": true, "path": "IMAGES/system.img" },
                { "name": "vendor", "size": 4096 * 2, "group_name": "qti_dynamic_partitions", "attributes": 1, "is_dynamic": true, "path": "IMAGES/vendor.img" },
                { "name": "empty", "size": 0, "group_name": "default", "attributes": 1, "is_dynamic": true }
            ]
        })
    }

    #[test]
    fn create_from_json_without_metadata_blob_writes_valid_super() {
        let root = temp_dir("create-json");
        fs::create_dir_all(root.join("IMAGES")).unwrap();
        write_raw(&root.join("IMAGES/system.img"), 4096 * 3, 0x11);
        write_raw(&root.join("IMAGES/vendor.img"), 4096 * 2, 0x22);
        let def_path = write_definition(&root, "super_def.10010111.json", &minimal_json());

        let plan = create(&def_path).expect("应能从 JSON 生成计划");
        assert!(plan.metadata_created);
        assert_eq!(plan.dynamic.block_device_size, 16 * 1024 * 1024);
        assert_eq!(plan.dynamic.images.len(), 2);
        assert_eq!(plan.dynamic.images[0].partition_name, "system");
        assert_eq!(plan.dynamic.images[0].allocated_size, 4096 * 3);
        // 第一分区紧随 1 MiB 对齐后的元数据区，第二分区从下一 1 MiB 对齐处开始。
        assert_eq!(plan.dynamic.images[0].extents[0].physical_offset, 1048576);
        assert_eq!(plan.dynamic.images[1].extents[0].physical_offset, 2 * 1048576);
        assert_eq!(plan.groups, vec!["default", "qti_dynamic_partitions"]);
        assert_eq!(plan.image_name, "IMAGES/super.img");
        assert_eq!(plan.dynamic.metadata_image.len(), 12288 + 2 * 2 * 65536);
        assert_eq!(plan.dynamic.metadata_slot_count, 2);
        assert_eq!(plan.dynamic.metadata_minor_version, 2);

        // 写出的 super.img 能被现有 lpunpack 解析，且分区大小/偏移一致。
        let out = root.join("super.img");
        let total = plan
            .write_super_image(&out, |_, _, _| {})
            .expect("应能写出 super.img");
        assert_eq!(total, 16 * 1024 * 1024);
        let layout = crate::lpunpack::read_layout(&out).expect("lpunpack 应能解析");
        assert_eq!(layout.partitions.len(), 3);
        let system = layout.partitions.iter().find(|p| p.name == "system").unwrap();
        assert_eq!(system.num_extents, 1);
        let system_extent = &layout.extents[system.first_extent_index as usize];
        assert_eq!(system_extent.byte_count(), 4096 * 3);
        assert_eq!(system_extent.physical_offset(), 1048576);
        let vendor = layout.partitions.iter().find(|p| p.name == "vendor").unwrap();
        let vendor_extent = &layout.extents[vendor.first_extent_index as usize];
        assert_eq!(vendor_extent.physical_offset(), 2 * 1048576);

        let bytes = fs::read(&out).unwrap();
        let sys_bytes = fs::read(root.join("IMAGES/system.img")).unwrap();
        assert_eq!(&bytes[1048576..1048576 + sys_bytes.len()], &sys_bytes[..]);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn json_metadata_blob_roundtrip_and_validation() {
        let root = temp_dir("blob");
        fs::create_dir_all(root.join("IMAGES")).unwrap();
        write_raw(&root.join("IMAGES/system.img"), 4096 * 3, 0x33);
        write_raw(&root.join("IMAGES/vendor.img"), 4096 * 2, 0x44);
        let def_path = write_definition(&root, "super_def.10010111.json", &minimal_json());
        let json_plan = create(&def_path).unwrap();

        // 把 JSON 现场生成的元数据区里的紧凑 blob 抽出来作为 super_meta：
        // 4096 geometry + (header 256 + tables)。
        let meta_image = &json_plan.dynamic.metadata_image;
        let geometry = &meta_image[4096..8192];
        let slot = &meta_image[12288..12288 + 65536];
        let header_size = 256usize;
        let tables_size = read_le_u32(slot, 44).unwrap() as usize;
        let mut blob = Vec::new();
        blob.extend_from_slice(geometry);
        blob.extend_from_slice(&slot[..header_size + tables_size]);
        fs::write(root.join("META/super_meta.10010111.raw"), &blob).unwrap();

        let mut with_blob = minimal_json();
        with_blob["super_meta"] = serde_json::json!({
            "path": "META/super_meta.10010111.raw",
            "size": 65536
        });
        let def_with_blob = write_definition(&root, "super_def.10010111.json", &with_blob);
        let plan = create(&def_with_blob).expect("blob 路径应通过校验");
        assert!(!plan.metadata_created);
        assert_eq!(
            plan.dynamic.metadata_path,
            fs::canonicalize(root.join("META/super_meta.10010111.raw"))
                .unwrap()
                .to_string_lossy()
        );
        assert_eq!(plan.dynamic.images.len(), 2);
        assert_eq!(plan.dynamic.images[0].extents[0].physical_offset, 1048576);
        assert_eq!(plan.dynamic.images[1].extents[0].physical_offset, 2 * 1048576);

        // 篡改 JSON 容量 → 交叉校验失败。
        let mut bad = with_blob.clone();
        bad["block_devices"][0]["size"] = serde_json::json!(32 * 1024 * 1024u64);
        let bad_def = write_definition(&root, "super_def.10010111.json", &bad);
        let err = create(&bad_def).unwrap_err();
        assert!(err.message.contains("块设备容量不一致"), "{}", err.message);

        // 篡改 tables → 校验和失败。
        let mut corrupt = blob.clone();
        corrupt[4096 + 256] ^= 0xFF;
        fs::write(root.join("META/super_meta.10010111.raw"), &corrupt).unwrap();
        let err = create(&def_with_blob).unwrap_err();
        assert!(err.message.contains("tables 校验失败"), "{}", err.message);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn multiple_definitions_require_explicit_selection_and_reference_pointer_works() {
        let root = temp_dir("select");
        fs::create_dir_all(root.join("IMAGES")).unwrap();
        write_raw(&root.join("IMAGES/system.img"), 4096 * 3, 0x55);
        write_raw(&root.join("IMAGES/vendor.img"), 4096 * 2, 0x66);
        // 指针文件：小文本文件以 .img 结尾 → 跟随到真实文件。
        fs::write(root.join("IMAGES/system.ptr"), "system.img\n").unwrap();
        let mut json = minimal_json();
        json["partitions"][0]["path"] = serde_json::json!("IMAGES/system.ptr");
        let a = write_definition(&root, "super_def.10010111.json", &json);
        write_definition(&root, "super_def.10010112.json", &json);

        let err = select_definition(&root, None).unwrap_err();
        assert_eq!(err.kind, kun_core::ErrorKind::InvalidInput);
        assert!(err.message.contains("请用 --def"), "{}", err.message);

        let picked = select_definition(&root, Some("META/super_def.10010112.json")).unwrap();
        assert!(picked.ends_with(
            Path::new("META").join(
                Path::new(a.file_name().unwrap())
                    .to_string_lossy()
                    .replace("10010111", "10010112")
            )
        ));
        let plan = create(&picked).unwrap();
        assert!(plan.dynamic.images[0].source_path.ends_with("system.img"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_unsafe_paths_and_bad_virtual_ab_info() {
        let root = temp_dir("reject");
        fs::create_dir_all(root.join("IMAGES")).unwrap();
        write_raw(&root.join("IMAGES/system.img"), 4096 * 3, 0);
        write_raw(&root.join("IMAGES/vendor.img"), 4096 * 2, 0);
        let mut json = minimal_json();
        json["partitions"][0]["path"] = serde_json::json!("../evil.img");
        let def = write_definition(&root, "super_def.1.json", &json);
        let err = create(&def).unwrap_err();
        assert!(err.message.contains("路径非法"), "{}", err.message);

        let mut json = minimal_json();
        json["partitions"][1]["path"] = serde_json::json!("IMAGES/system.img");
        json["virtual_ab"] = serde_json::json!(false);
        let def = write_definition(&root, "super_def.1.json", &json);
        fs::write(
            root.join("META/dynamic_partitions_info.txt"),
            "virtual_ab=true\n",
        )
        .unwrap();
        let err = create(&def).unwrap_err();
        assert!(err.message.contains("virtual_ab 与 dynamic_partitions_info.txt 不一致"), "{}", err.message);

        // 分区镜像大小不一致也应失败。
        fs::remove_file(root.join("META/dynamic_partitions_info.txt")).unwrap();
        json["virtual_ab"] = serde_json::json!(false);
        let def = write_definition(&root, "super_def.1.json", &json);
        fs::write(root.join("IMAGES/system.img"), vec![0u8; 4096]).unwrap();
        let err = create(&def).unwrap_err();
        assert!(err.message.contains("镜像大小不一致"), "{}", err.message);

        let _ = fs::remove_dir_all(&root);
    }
}