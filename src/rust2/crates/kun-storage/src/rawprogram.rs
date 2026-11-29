//! RawProgramParser —— 移植自 `src/cpp/storage/RawProgramParser.cpp`。
//!
//! 解析 rawprogram*.xml：`<program>` 元素的属性驱动（`filename` / `start_sector` /
//! `num_partition_sectors` / `SECTOR_SIZE_IN_BYTES` / `physical_partition_number` /
//! `file_sector_offset` / `sparse` / `label`）。`<patch>` 元素等其他标签被忽略
//! （patch 的执行链路不在本模块；本工具按 XML 执行 erase 的链路也没有，空 filename
//! 的条目只进 `erase_only_entries` 交给 UI 勾选）。
//!
//! `start_sector` 的数值解析顺序：纯无符号数 → （调用方若知道 LUN 容量，用
//! [`resolve_start_sector`]，它会退回 `lun_capacity::resolve_sector_expression` 求值
//! `NUM_DISK_SECTORS±N` 表达式）。离线 flasher 不知道 LUN 容量，表达式解析在
//! [`parse`] 阶段只判定「是否能离线解析」，不能解析则标记 `start_sector_resolved = false`
//! 并留警告，与 C++ 口径一致。
//!
//! 与 C++ 的差异：
//!   · XML 扫描用 `kun_core::xml::scan_start_elements`（全文件入内存，不做流式读；
//!     rawprogram 通常几 KB，无实际影响）。坏 XML 报 `ErrorKind::Protocol`，但没有行号列号。
//!   · 目录通配（`rawprogram*.xml` / `super_def*.json`）按大小写不敏感处理，
//!     Windows 文件系统本来就大小写不敏感；与 Linux 下 Qt 的大小写敏感语义略有不同。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use kun_core::xml::scan_start_elements;
use kun_core::{Error, Result};

use crate::dynamicsuper::DynamicSuperPlanner;
use crate::lun_capacity::resolve_sector_expression;
use crate::sparse;

#[derive(Debug, Clone, Default)]
pub struct RawProgramEntry {
    pub xml_path: String,
    pub filename: String,
    pub source_path: String,
    pub label: String,
    pub start_sector_expression: String,
    pub lun: u32,
    pub sector_size: u32,
    pub start_sector: u64,
    pub sector_count: u64,
    pub file_sector_offset: u64,
    /// Worker 预检快照；不允许执行时静默少写。
    pub source_size_at_preflight: i64,
    pub sparse: bool,
    pub start_sector_resolved: bool,
    pub dynamic_super: bool,
}

impl RawProgramEntry {
    fn new() -> Self {
        Self {
            source_size_at_preflight: -1,
            start_sector_resolved: true,
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RawProgramPlan {
    pub xml_paths: Vec<String>,
    pub entries: Vec<RawProgramEntry>,
    /// filename 为空、只声明了 LUN / start_sector / 扇区数的条目（语义 = 擦除该范围）。
    pub erase_only_entries: Vec<RawProgramEntry>,
    pub warnings: Vec<String>,
    pub total_source_bytes: u64,
    pub super_entry_count: u32,
    pub dynamic_super_count: u32,
}

impl RawProgramPlan {
    /// super 条目超过 1 个、或存在动态 super 计划 → 需要按 META 免合并处理。
    pub fn has_split_super(&self) -> bool {
        self.super_entry_count > 1 || self.dynamic_super_count > 0
    }
}

/// 无符号整数解析：trim，去尾点，支持 `0x` 前缀，十进制/十六进制。
pub fn parse_unsigned(value: &str) -> Option<u64> {
    let mut text = value.trim();
    while let Some(stripped) = text.strip_suffix('.') {
        text = stripped.trim_end();
    }
    if text.is_empty() {
        return None;
    }
    if text.len() >= 2 && text[..2].eq_ignore_ascii_case("0x") {
        u64::from_str_radix(&text[2..], 16).ok()
    } else {
        text.parse::<u64>().ok()
    }
}

fn parse_u32(value: &str) -> Option<u32> {
    let parsed = parse_unsigned(value)?;
    u32::try_from(parsed).ok()
}

fn parse_boolean(value: &str) -> bool {
    value.eq_ignore_ascii_case("true") || value == "1" || value.eq_ignore_ascii_case("yes")
}

/// start_sector 求值：先按无符号数，再退回 `NUM_DISK_SECTORS` 表达式（需要 LUN 容量）。
pub fn resolve_start_sector(expression: &str, disk_sectors: u64) -> Option<u64> {
    parse_unsigned(expression).or_else(|| resolve_sector_expression(expression, disk_sectors))
}

fn file_name_of(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

fn resolve_image(xml_path: &str, filename: &str) -> String {
    let normalized = filename.trim().replace('\\', "/");
    if normalized.is_empty() {
        return String::new();
    }
    let as_path = Path::new(&normalized);
    if as_path.is_absolute() && as_path.is_file() {
        return canonical_string(as_path);
    }
    // Strict rawprogram semantics：只接受 filename 原样写的路径，不做模糊匹配。
    let xml_dir = Path::new(xml_path).parent().map(Path::to_path_buf).unwrap_or_default();
    let direct = xml_dir.join(&normalized);
    if direct.is_file() {
        return canonical_string(&direct);
    }
    direct.to_string_lossy().into_owned()
}

fn canonical_string(path: &Path) -> String {
    fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string_lossy().into_owned())
}

fn saturating_add_max(total: u64, add: u64) -> u64 {
    total.checked_add(add).unwrap_or(u64::MAX)
}

/// 记录一条预检错误：同时进 errors（计数用）和 lines（展示用）。
fn fail(lines: &mut Vec<String>, errors: &mut Vec<String>, message: String) {
    errors.push(message.clone());
    lines.push(format!("【错误】{message}"));
}

/// 解析 rawprogram XML 列表，生成刷写计划（对应 C++ `RawProgramParser::parse`）。
pub fn parse(xml_paths: &[String]) -> Result<RawProgramPlan> {
    let mut plan = RawProgramPlan::default();
    if xml_paths.is_empty() {
        return Err(Error::invalid_input("尚未选择 rawprogram XML"));
    }

    let mut seen_xml: HashSet<String> = HashSet::new();
    // 空 filename 是「擦除该范围」的标记；没有按 XML erase 的链路，不能静默丢弃。
    let mut skipped_erase_labels: Vec<String> = Vec::new();

    for requested in xml_paths {
        let xml_path = canonical_string(Path::new(requested));
        if !Path::new(&xml_path).is_file() {
            return Err(Error::not_found(format!("XML 文件不存在：{requested}")));
        }
        if !seen_xml.insert(xml_path.to_lowercase()) {
            continue;
        }
        plan.xml_paths.push(xml_path.clone());
        let xml_file_name = file_name_of(&xml_path);

        let bytes = fs::read(Path::new(&xml_path))
            .map_err(|e| Error::io(format!("打开 XML 失败：{}（{e}）", requested)))?;
        let elements = scan_start_elements(&bytes).map_err(|e| {
            Error::protocol(format!("XML 解析失败：{}", e.message))
        })?;

        for element in &elements {
            if !element.name.eq_ignore_ascii_case("program") {
                continue;
            }
            let attr = |name: &str| -> String {
                element.attr(name).unwrap_or("").trim().to_string()
            };

            let entry_filename = attr("filename");
            let entry_label = attr("label");
            let entry_start_expr = attr("start_sector");
            let entry_sparse = parse_boolean(&attr("sparse"));

            if entry_filename.is_empty() {
                // 「只擦不写」条目：保留下来交给 UI 展示 / 勾选擦除，扇区字段仍然要解析。
                let has_geometry = parse_u32(&attr("SECTOR_SIZE_IN_BYTES"))
                    .filter(|&v| v > 0)
                    .zip(parse_u32(&attr("physical_partition_number")))
                    .zip(parse_unsigned(&attr("start_sector")))
                    .zip(parse_unsigned(&attr("num_partition_sectors")).filter(|&v| v > 0));
                match has_geometry {
                    Some((((sector_size, lun), erase_start), erase_sectors)) => {
                        let erase_entry = RawProgramEntry {
                            xml_path: xml_path.clone(),
                            label: entry_label,
                            start_sector_expression: entry_start_expr,
                            sector_size,
                            lun,
                            start_sector: erase_start,
                            sector_count: erase_sectors,
                            source_size_at_preflight: -1,
                            start_sector_resolved: true, // 绝对扇区才保留
                            ..RawProgramEntry::new()
                        };
                        plan.erase_only_entries.push(erase_entry);
                    }
                    None => {
                        // 连范围都拼不出来的条目没法做成擦除动作，记一条警告即可。
                        skipped_erase_labels.push(if entry_label.is_empty() {
                            "(无标签)".to_string()
                        } else {
                            entry_label
                        });
                    }
                }
                continue;
            }

            let mut entry = RawProgramEntry::new();
            entry.xml_path = xml_path.clone();
            entry.filename = entry_filename.clone();
            entry.label = entry_label.clone();
            entry.start_sector_expression = entry_start_expr.clone();
            entry.sparse = entry_sparse;

            entry.sector_size = match parse_u32(&attr("SECTOR_SIZE_IN_BYTES")) {
                Some(value) if value > 0 => value,
                _ => {
                    return Err(Error::protocol(format!(
                        "{xml_file_name}：program 的 SECTOR_SIZE_IN_BYTES 错误"
                    )));
                }
            };
            entry.lun = match parse_u32(&attr("physical_partition_number")) {
                Some(value) => value,
                None => {
                    return Err(Error::protocol(format!(
                        "{xml_file_name}：program 的 physical_partition_number 错误"
                    )));
                }
            };
            entry.sector_count = match parse_unsigned(&attr("num_partition_sectors")) {
                Some(value) => value,
                None => {
                    return Err(Error::protocol(format!(
                        "{xml_file_name}：program 的 num_partition_sectors 错误"
                    )));
                }
            };
            entry.source_path = resolve_image(&xml_path, &entry.filename);

            if entry.sector_count == 0 && Path::new(&entry.source_path).is_file() {
                let sparse_or_magic = entry.sparse
                    || sparse::has_sparse_magic(Path::new(&entry.source_path));
                if sparse_or_magic {
                    match sparse::inspect(Path::new(&entry.source_path)) {
                        Ok(info) => {
                            let expanded_bytes = info.expanded_size();
                            entry.sector_count = expanded_bytes.div_ceil(entry.sector_size as u64);
                            entry.sparse = true;
                            plan.warnings.push(format!(
                                "零扇区 sparse 条目已按镜像头解析：{}，展开 {} 字节 / {} 扇区",
                                if entry.label.is_empty() { &entry.filename } else { &entry.label },
                                expanded_bytes,
                                entry.sector_count
                            ));
                        }
                        Err(e) => {
                            return Err(Error::protocol(format!(
                                "{}：零扇区 sparse 镜像解析失败：{}",
                                entry.filename, e.message
                            )));
                        }
                    }
                }
            }
            if entry.sector_count == 0 {
                plan.warnings.push(format!(
                    "跳过零扇区条目：{}",
                    if entry.label.is_empty() { &entry.filename } else { &entry.label }
                ));
                continue;
            }
            let file_offset = attr("file_sector_offset");
            if !file_offset.is_empty() {
                match parse_unsigned(&file_offset) {
                    Some(value) => entry.file_sector_offset = value,
                    None => {
                        return Err(Error::protocol(format!(
                            "{xml_file_name}：program 的 file_sector_offset 错误"
                        )));
                    }
                }
            }
            if let Some(value) = parse_unsigned(&entry.start_sector_expression) {
                entry.start_sector = value;
            } else {
                entry.start_sector_resolved = false;
                plan.warnings.push(format!(
                    "动态起始扇区将在设备端解析：{} ({})",
                    if entry.label.is_empty() { &entry.filename } else { &entry.label },
                    entry.start_sector_expression
                ));
            }

            let source_info = fs::metadata(Path::new(&entry.source_path)).ok();
            let source_is_file = Path::new(&entry.source_path).is_file();
            let source_size = source_info.as_ref().map(|m| m.len()).unwrap_or(0);

            // super 条目识别：label 精确为 super，或文件名是 super.img / super_*.img。
            let super_basename = Path::new(&entry.filename)
                .file_name()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let super_entry = entry.label.eq_ignore_ascii_case("super")
                || super_basename == "super.img"
                || (super_basename.starts_with("super_") && super_basename.ends_with(".img"));

            // super 镜像缺失 / 0 字节占位：走 META 免合并计划。
            if super_entry && (!source_is_file || source_size == 0) {
                if let Ok(definition_path) =
                    DynamicSuperPlanner::discover(Path::new(&xml_path))
                {
                    if let Ok(dynamic_plan) = DynamicSuperPlanner::create(
                        Path::new(&xml_path),
                        Path::new(&definition_path),
                    ) {
                        entry.dynamic_super = true;
                        entry.source_path = definition_path.to_string_lossy().into_owned();
                        let dynamic_bytes = dynamic_plan.total_write_bytes();
                        plan.total_source_bytes =
                            saturating_add_max(plan.total_source_bytes, dynamic_bytes);
                        plan.super_entry_count += 1;
                        plan.dynamic_super_count += 1;
                        plan.warnings.push(format!(
                            "super.img {}：已启用 META 免合并计划（{} 个动态分区）",
                            if source_is_file { "为空" } else { "缺失" },
                            dynamic_plan.images.len()
                        ));
                        plan.entries.push(entry);
                        continue;
                    }
                }
            }

            if !source_is_file {
                plan.warnings.push(format!(
                    "跳过缺失镜像：{} → {}",
                    if entry.label.is_empty() { &entry.filename } else { &entry.label },
                    entry.filename
                ));
                continue;
            }
            if source_size == 0 {
                return Err(Error::invalid_input(format!(
                    "镜像为 0 字节空文件：{}（动态分区包请确认包内带 META/super_def*.json）",
                    entry.filename
                )));
            }

            if entry.label.eq_ignore_ascii_case("ocdt") {
                let mut magic = [0u8; 4];
                let valid = fs::File::open(Path::new(&entry.source_path))
                    .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic))
                    .is_ok()
                    && source_size >= 68
                    && &magic == b"TDCO";
                if !valid {
                    plan.warnings.push(format!(
                        "跳过无效 OCDT 镜像：{}（要求 TDCO 文件头且长度至少 68 字节）",
                        file_name_of(&entry.source_path)
                    ));
                    continue;
                }
            }

            if entry.file_sector_offset > u64::MAX / entry.sector_size as u64 {
                return Err(Error::invalid_input(format!(
                    "镜像偏移数值溢出：{}",
                    entry.filename
                )));
            }
            let offset_bytes = entry.file_sector_offset * entry.sector_size as u64;
            let file_bytes = source_size;
            if offset_bytes >= file_bytes {
                return Err(Error::invalid_input(format!(
                    "镜像偏移超出文件：{}",
                    entry.filename
                )));
            }
            let capacity = match entry.sector_count.checked_mul(entry.sector_size as u64) {
                Some(value) => value,
                None => u64::MAX,
            };
            let source_bytes = std::cmp::min(file_bytes - offset_bytes, capacity);
            plan.total_source_bytes = saturating_add_max(plan.total_source_bytes, source_bytes);

            let super_probe = format!("{} {}", entry.label, entry.filename);
            if super_probe.to_lowercase().contains("super") {
                plan.super_entry_count += 1;
            }
            plan.entries.push(entry);
        }
    }

    if !skipped_erase_labels.is_empty() {
        plan.warnings.push(format!(
            "跳过 {} 个擦除条目（rawprogram 里 filename 为空）：{} —— 本工具不会按 XML 执行 erase，这些分区没有被擦除。如需清空，请在分区表中勾选后点「擦除分区」。",
            skipped_erase_labels.len(),
            skipped_erase_labels.join("、")
        ));
    }

    if plan.entries.is_empty() {
        return Err(Error::invalid_input("所选 XML 中没有可刷写的 program 条目"));
    }
    Ok(plan)
}

/// `discover` 的结果：找到的 rawprogram 列表 + 实际使用的目录。
#[derive(Debug, Clone)]
pub struct DiscoverOutcome {
    pub used_directory: String,
    pub paths: Vec<String>,
}

fn collect_rawprogram(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            name.starts_with("rawprogram") && name.ends_with(".xml")
                && entry.path().is_file()
        })
        .map(|entry| entry.path().to_string_lossy().into_owned())
        .collect();
    paths.sort_by_key(|path| {
        Path::new(path)
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });
    paths
}

/// 从刷机包目录自动发现 rawprogram XML（「自动选择」按钮用）。
/// 查找顺序：目录本身 → 一级子目录（IMAGES / images 优先，其余按名字序）。
pub fn discover(directory: &str) -> Result<DiscoverOutcome> {
    let root = PathBuf::from(directory);
    if !root.is_dir() {
        return Err(Error::not_found(format!("目录不存在：{directory}")));
    }
    let root_display = root.to_string_lossy().into_owned();

    let found = collect_rawprogram(&root);
    if !found.is_empty() {
        return Ok(DiscoverOutcome {
            used_directory: canonical_string(&root),
            paths: found,
        });
    }

    // 一级子目录：IMAGES/images 提到最前，其余按名字序。
    let mut subdirs: Vec<PathBuf> = fs::read_dir(&root)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default();
    subdirs.sort_by(|left, right| {
        let l = left.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let r = right.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let l_images = l == "images";
        let r_images = r == "images";
        match (l_images, r_images) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => l.cmp(&r),
        }
    });
    for subdir in &subdirs {
        let found = collect_rawprogram(subdir);
        if found.is_empty() {
            continue;
        }
        return Ok(DiscoverOutcome {
            used_directory: canonical_string(subdir),
            paths: found,
        });
    }

    Err(Error::not_found(format!(
        "目录里没有找到 rawprogram*.xml：{root_display}\n已检查该目录及其 {} 个一级子目录。",
        subdirs.len()
    )))
}

/// 预检结果：details 是给人看的逐行报告，errors 非空即「预检失败」。
#[derive(Debug, Clone, Default)]
pub struct InspectReport {
    pub details: Vec<String>,
    pub errors: Vec<String>,
}

impl InspectReport {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }

    /// errors 以换行连接；无错误时返回 None（与 C++ 的 QString* error 口径一致）。
    pub fn error_text(&self) -> Option<String> {
        if self.errors.is_empty() {
            None
        } else {
            Some(self.errors.join("\n"))
        }
    }
}

/// 仅检查源包；动态起点与真实 LUN 容量必须连接设备后另行确认。
pub fn inspect(plan: &RawProgramPlan, expected_sector_size: u32) -> InspectReport {
    let mut lines: Vec<String> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    lines.push(
        "仅源包预检：未向设备发送指令，没有刷写或擦除，也不会自动重启。\n动态起点和 LUN 容量尚需连接设备确认；数字区间仅检查算术，不代表真实 LUN 验证通过。".to_string(),
    );
    lines.push(format!(
        "预期扇区大小：{expected_sector_size} 字节；XML：{} 个；条目：{} 个",
        plan.xml_paths.len(),
        plan.entries.len()
    ));
    for xml_path in &plan.xml_paths {
        lines.push(format!("XML：{xml_path}"));
    }
    lines.push(format!("=== 重要：原计划警告 / 跳过项（{}） ===", plan.warnings.len()));
    for warning in &plan.warnings {
        lines.push(format!("【重要警告】{warning}"));
    }

    if expected_sector_size == 0 {
        errors.push("预期扇区大小不能为 0".to_string());
        lines.push("【错误】预期扇区大小不能为 0".to_string());
    }
    if plan.entries.is_empty() {
        errors.push("计划中没有可预检的 program 条目".to_string());
        lines.push("【错误】计划中没有可预检的 program 条目".to_string());
    }

    const MAX_VALUE: u64 = u64::MAX;
    let mut numeric_entries: Vec<&RawProgramEntry> = Vec::new();
    for (index, entry) in plan.entries.iter().enumerate() {
        let context = format!(
            "条目 {} | LUN {} | label={}",
            index + 1,
            entry.lun,
            if entry.label.is_empty() { "(无标签)" } else { entry.label.as_str() }
        );
        let previous_errors = errors.len();

        lines.push(format!("\n=== {context} ==="));
        lines.push(format!(
            "filename={}\nsource={}\n扇区大小={}；count={}；file_sector_offset={}",
            entry.filename, entry.source_path, entry.sector_size, entry.sector_count,
            entry.file_sector_offset
        ));

        if entry.sector_size == 0 || entry.sector_size != expected_sector_size {
            fail(&mut lines, &mut errors, format!(
                "{context}：扇区大小错误（entry={}，expected={expected_sector_size}）",
                entry.sector_size
            ));
        }
        if entry.sector_count == 0 {
            fail(&mut lines, &mut errors, format!("{context}：扇区 count 不能为 0"));
        }
        let target_valid = entry.sector_size != 0
            && entry.sector_count != 0
            && entry.sector_count <= MAX_VALUE / entry.sector_size as u64;
        let mut target_bytes = 0u64;
        if target_valid {
            target_bytes = entry.sector_count * entry.sector_size as u64;
            lines.push(format!(
                "XML 目标 range 长度={} 扇区 / {target_bytes} 字节",
                entry.sector_count
            ));
        } else if entry.sector_size != 0 && entry.sector_count > MAX_VALUE / entry.sector_size as u64 {
            fail(&mut lines, &mut errors, format!("{context}：count * sector 溢出，目标 range 不可计算"));
        }

        if !entry.start_sector_resolved {
            lines.push(format!(
                "【待设备确认】start 表达式={0}；数值未解析；range=[{0}, {0} + {1})，不能离线验证 LUN 容量",
                entry.start_sector_expression, entry.sector_count
            ));
        } else {
            lines.push(format!(
                "start 表达式={}；数值={}",
                entry.start_sector_expression, entry.start_sector
            ));
            if entry.sector_count > MAX_VALUE - entry.start_sector {
                fail(&mut lines, &mut errors, format!("{context}：start + count 溢出，数字 range 不可计算"));
            } else {
                let end = entry.start_sector + entry.sector_count;
                lines.push(format!(
                    "数字 range=[{}, {end})（扇区，右端不含；不是实际 LUN 容量验证）",
                    entry.start_sector
                ));
                for previous in &numeric_entries {
                    if previous.lun == entry.lun
                        && entry.sector_count != 0
                        && entry.start_sector < previous.start_sector + previous.sector_count
                        && previous.start_sector < end
                    {
                        lines.push(format!(
                            "【警告】同 LUN 数字区间重叠：{} / {}；sparse 分段可能合法，仅提示、不拒绝，尚未验证真实 LUN",
                            previous.label, entry.label
                        ));
                    }
                }
                if entry.sector_count != 0 {
                    numeric_entries.push(entry);
                }
            }
        }

        let offset_valid = entry.sector_size != 0
            && entry.file_sector_offset <= MAX_VALUE / entry.sector_size as u64;
        let mut offset_bytes = 0u64;
        if offset_valid {
            offset_bytes = entry.file_sector_offset * entry.sector_size as u64;
            lines.push(format!("源文件 offset={offset_bytes} 字节"));
        } else if entry.sector_size != 0 {
            fail(&mut lines, &mut errors, format!("{context}：offset * sector 溢出"));
        }

        let source_path = Path::new(&entry.source_path);
        let file_bytes = match fs::metadata(source_path) {
            Ok(meta) if source_path.is_file() => Some(meta.len()),
            _ => None,
        };
        let Some(file_bytes) = file_bytes else {
            lines.push("文件 size=不可读取；expanded/transfer=不可计算".to_string());
            fail(&mut lines, &mut errors, format!("{context}：打开 source 失败：{}", entry.source_path));
            continue;
        };
        lines.push(format!(
            "文件 size={file_bytes} 字节{}",
            if entry.dynamic_super { "（META 定义文件）" } else { "" }
        ));
        let offset_in_file = offset_valid && offset_bytes < file_bytes;
        if offset_valid && !offset_in_file {
            fail(&mut lines, &mut errors, format!(
                "{context}：镜像偏移超出文件实际长度（offset={offset_bytes}，size={file_bytes}）"
            ));
        }

        if entry.dynamic_super {
            match DynamicSuperPlanner::create(Path::new(&entry.xml_path), source_path) {
                Ok(dynamic_plan) => {
                    lines.push(format!(
                        "dynamicSuper expanded={} 字节（blockDeviceSize）；transfer={} 字节（含 META 和分区分配范围）",
                        dynamic_plan.block_device_size,
                        dynamic_plan.total_write_bytes()
                    ));
                    if target_valid && dynamic_plan.block_device_size > target_bytes {
                        fail(&mut lines, &mut errors, format!(
                            "{context}：dynamicSuper blockDeviceSize 超出 XML 目标（{} > {target_bytes}）",
                            dynamic_plan.block_device_size
                        ));
                    }
                    for image in &dynamic_plan.images {
                        let image_len = fs::metadata(&image.source_path).map(|m| m.len()).unwrap_or(0);
                        lines.push(format!(
                            "  动态分区 {}：source={}；文件 size={}；expanded={}；分配/transfer={} 字节",
                            image.partition_name, image.source_path, image_len,
                            image.expanded_size, image.allocated_size
                        ));
                    }
                }
                Err(e) => {
                    lines.push("dynamicSuper expanded/transfer=不可计算".to_string());
                    fail(&mut lines, &mut errors, format!("{context}：dynamicSuper create 失败：{}", e.message));
                }
            }
        } else if entry.sparse || sparse::has_sparse_magic(source_path) {
            if entry.file_sector_offset != 0 {
                fail(&mut lines, &mut errors, format!("{context}：sparse 要求 file_sector_offset 为 0"));
            }
            match sparse::inspect(source_path) {
                Ok(sparse_info) => {
                    let transfer_bytes: u64 = sparse_info
                        .extents
                        .iter()
                        .filter(|e| e.kind != sparse::SparseExtentType::Skip)
                        .map(|e| e.block_count * sparse_info.block_size as u64)
                        .sum();
                    let expanded_bytes = sparse_info.expanded_size();
                    lines.push(format!(
                        "sparse block={}；expanded={expanded_bytes} 字节；transfer={transfer_bytes} 字节（非 Skip）",
                        sparse_info.block_size
                    ));
                    lines.push(format!(
                        "Skip/DONT_CARE={} 字节：跳过、不传输、不是擦除，不保证目标原有数据清零。",
                        expanded_bytes - transfer_bytes
                    ));
                    if entry.sector_size != 0
                        && sparse_info.block_size % entry.sector_size != 0
                    {
                        fail(&mut lines, &mut errors, format!("{context}：sparse block 未按 entry 扇区大小对齐"));
                    }
                    if target_valid && expanded_bytes > target_bytes {
                        fail(&mut lines, &mut errors, format!(
                            "{context}：sparse 展开超出 XML 目标（{expanded_bytes} > {target_bytes}）"
                        ));
                    }
                }
                Err(e) => {
                    lines.push("sparse expanded/transfer=不可计算".to_string());
                    fail(&mut lines, &mut errors, format!("{context}：sparse inspect 失败：{}", e.message));
                }
            }
        } else if offset_in_file && target_valid {
            let available = file_bytes - offset_bytes;
            let transfer_bytes = std::cmp::min(available, target_bytes);
            lines.push(format!(
                "raw 剩余源数据={available} 字节；expanded={transfer_bytes} 字节；transfer={transfer_bytes} 字节"
            ));
            if available != target_bytes {
                lines.push(
                    "【提示】raw 按 min(剩余文件长度, XML 目标长度) 取数据；未覆盖的目标尾部不代表擦除。"
                        .to_string(),
                );
            }
        } else {
            lines.push("raw expanded/transfer=不可计算".to_string());
        }
        lines.push(if errors.len() == previous_errors {
            "源包条目校验通过（设备范围尚未确认）".to_string()
        } else {
            "源包条目校验失败；继续展示其余条目".to_string()
        });
    }

    lines.push(if errors.is_empty() {
        "\n源包预检通过；请核对所有警告。未验证设备，未刷写。".to_string()
    } else {
        format!("\n源包预检失败：{} 项错误。未刷写。", errors.len())
    });

    InspectReport { details: lines, errors }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kun_core::ErrorKind;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kun-storage-rawprogram-test-{}-{tag}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parse_program_and_patch_elements() {
        let dir = temp_dir("basic");
        let image = dir.join("boot.img");
        std::fs::write(&image, vec![0xABu8; 8192]).unwrap();

        let xml = r#"<?xml version="1.0"?>
<data>
    <program filename="boot.img" label="boot" start_sector="512" SECTOR_SIZE_IN_BYTES="4096"
             physical_partition_number="0" num_partition_sectors="2" sparse="false"/>
    <patch SECTOR_SIZE_IN_BYTES="4096" byte_offset="0" filename="DISK" value="0xFF" physical_partition_number="0"/>
</data>"#;
        let xml_path = dir.join("rawprogram0.xml");
        std::fs::write(&xml_path, xml).unwrap();

        let plan = parse(&[xml_path.to_string_lossy().into_owned()]).expect("应解析成功");
        assert_eq!(plan.entries.len(), 1);
        let entry = &plan.entries[0];
        assert_eq!(entry.label, "boot");
        assert_eq!(entry.start_sector, 512);
        assert_eq!(entry.start_sector_expression, "512");
        assert!(entry.start_sector_resolved);
        assert_eq!(entry.sector_count, 2);
        assert_eq!(entry.sector_size, 4096);
        assert_eq!(entry.lun, 0);
        assert_eq!(plan.total_source_bytes, 8192);
        assert!(!plan.has_split_super());

        // patch 元素被忽略：把 XML 改成只有 patch → 报「没有可刷写的 program 条目」。
        let patch_only = dir.join("rawprogram_patch_only.xml");
        std::fs::write(&patch_only, r#"<data><patch filename="DISK" byte_offset="0"/></data>"#).unwrap();
        let err = parse(&[patch_only.to_string_lossy().into_owned()]).unwrap_err();
        assert_eq!(err.kind, ErrorKind::InvalidInput);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn sector_expression_absolute_and_num_disk_sectors() {
        // 绝对扇区：disk_sectors 未知也能解析。
        assert_eq!(resolve_start_sector("512", 0), Some(512));
        assert_eq!(resolve_start_sector("512.", 0), Some(512));
        assert_eq!(resolve_start_sector("0x200", 0), Some(0x200));
        // NUM_DISK_SECTORS 表达式：需要 LUN 容量。
        assert_eq!(resolve_start_sector("NUM_DISK_SECTORS-5.", 1000), Some(995));
        assert_eq!(resolve_start_sector("NUM_DISK_SECTORS", 1000), Some(1000));
        assert_eq!(resolve_start_sector("NUM_DISK_SECTORS-5000", 1000), None);
        assert_eq!(resolve_start_sector("garbage", 1000), None);

        // 离线解析 rawprogram：NUM_DISK_SECTORS 形态 → 标记为未解析 + 警告。
        let dir = temp_dir("expr");
        let image = dir.join("gpt.img");
        std::fs::write(&image, vec![0u8; 4096]).unwrap();
        let xml = r#"<data>
    <program filename="gpt.img" label="primary_gpt" start_sector="NUM_DISK_SECTORS-5."
             SECTOR_SIZE_IN_BYTES="512" physical_partition_number="0" num_partition_sectors="5"/>
</data>"#;
        let xml_path = dir.join("rawprogram1.xml");
        std::fs::write(&xml_path, xml).unwrap();
        let plan = parse(&[xml_path.to_string_lossy().into_owned()]).expect("应解析成功");
        assert_eq!(plan.entries.len(), 1);
        assert!(!plan.entries[0].start_sector_resolved);
        assert!(plan.warnings.iter().any(|w| w.contains("动态起始扇区")));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn erase_only_entry_is_kept_separate() {
        let dir = temp_dir("erase");
        let xml = r#"<data>
    <program filename="" label="persist" start_sector="1024" SECTOR_SIZE_IN_BYTES="512"
             physical_partition_number="0" num_partition_sectors="64"/>
    <program filename="boot.img" label="boot" start_sector="2048" SECTOR_SIZE_IN_BYTES="512"
             physical_partition_number="0" num_partition_sectors="64"/>
</data>"#;
        // 第二个条目的镜像文件必须存在，否则 entries 为空会直接报错。
        let image = dir.join("boot.img");
        std::fs::write(&image, vec![0u8; 4096]).unwrap();
        let xml_path = dir.join("rawprogram2.xml");
        std::fs::write(&xml_path, xml).unwrap();

        let plan = parse(&[xml_path.to_string_lossy().into_owned()]).expect("应解析成功");
        assert_eq!(plan.entries.len(), 1);
        assert_eq!(plan.erase_only_entries.len(), 1);
        assert_eq!(plan.erase_only_entries[0].label, "persist");
        assert_eq!(plan.erase_only_entries[0].sector_count, 64);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn inspect_detects_overlap_and_reports() {
        let dir = temp_dir("inspect");
        let image = dir.join("gpt.img");
        std::fs::write(&image, vec![0u8; 4096]).unwrap();
        let xml = r#"<data>
    <program filename="gpt.img" label="a" start_sector="100" SECTOR_SIZE_IN_BYTES="512"
             physical_partition_number="0" num_partition_sectors="16"/>
    <program filename="gpt.img" label="b" start_sector="108" SECTOR_SIZE_IN_BYTES="512"
             physical_partition_number="0" num_partition_sectors="16"/>
</data>"#;
        let xml_path = dir.join("rawprogram3.xml");
        std::fs::write(&xml_path, xml).unwrap();

        let plan = parse(&[xml_path.to_string_lossy().into_owned()]).unwrap();
        let report = inspect(&plan, 512);
        assert!(report.is_ok(), "无错误时预检通过: {:?}", report.errors);
        assert!(report.details.iter().any(|l| l.contains("同 LUN 数字区间重叠")));

        // 扇区大小对不上 → 预检失败。
        let report = inspect(&plan, 4096);
        assert!(!report.is_ok());
        assert!(report.error_text().is_some());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn discover_fails_for_missing_directory() {
        let err = discover(r"E:\definitely\not\exist\path").unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound);
    }

    #[test]
    fn parse_unsigned_variants() {
        assert_eq!(parse_unsigned("0x200"), Some(512));
        assert_eq!(parse_unsigned("512."), Some(512));
        assert_eq!(parse_unsigned(" 1024 "), Some(1024));
        assert_eq!(parse_unsigned(""), None);
        assert_eq!(parse_unsigned("0xZZ"), None);
    }
}
