//! `scatter` — MTK scatter 文件解析（双格式）。
//!
//! 对应 C++ 的 `ScatterParser.h/.cpp`。在 1:1 移植之上**补齐**任务规格要求的
//! 字段：`partition_index`（原样保存）、`linear_start_addr`、`addr_type`。
//!
//! scatter 是 MTK 线刷包的「分区表 + 镜像清单」，两种形态都要吃：
//!   ① 经典 .txt：
//!        - partition_index: 0x0
//!          partition_name: PRELOADER
//!          file_name: preloader_mt6768.bin
//!          is_download: true
//!          physical_start_addr: 0x0
//!          partition_size: 0x80000
//!          region: EMMC_BOOT_1
//!          storage: HW_STORAGE_EMMC
//!          operation_type: BOOTLOADERS
//!      兼容「字段全带 - 前缀」与「字段缩进无前缀」两种变体（不同打包工具产出不同）。
//!   ② v6 XML（上游 SP Flash Tool 6.2228 的内部格式）：
//!      GENERAL/PLATFORM、STORAGE_TYPE name=… 下挂
//!      PARTITION_INDEX（is_download / partition_name / physical_start_addr /
//!      linear_start_addr / file_name / op_type / partition_size / region / addr_type）。
//!
//! 解析是纯函数、无 IO 副作用（除 file_exists 探测），可单测。

use std::path::{Component, Path, PathBuf};

use kun_core::{Error, ErrorKind, Result};

use crate::types::{ScatterInfo, ScatterPartition, StorageType};

/// 经典 scatter 的分区字段名（大小写不敏感）。
/// 用于「带 - 前缀的字段也归当前分区」的兼容判定。
const PARTITION_FIELD_NAMES: &[&str] = &[
    "partition_name",
    "file_name",
    "is_download",
    "physical_start_addr",
    "partition_size",
    "linear_start_addr",
    "addr_type",
    "region",
    "storage",
    "operation_type",
    "is_reserved",
    "type",
    "reserve",
];

fn is_partition_field_name(key_lower: &str) -> bool {
    PARTITION_FIELD_NAMES.contains(&key_lower)
}

fn is_true_text(value: &str) -> bool {
    matches!(value.trim().to_lowercase().as_str(), "true" | "yes" | "1")
}

/// 去掉 UTF-8 BOM（上游导出的 scatter 常带）。
fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{FEFF}').unwrap_or(text)
}

/// "0x1F"/"0X1f"/"31"/" 0x20 " → 数值。失败返回 None。
/// 经典 scatter 的地址/尺寸偶尔写十进制。
pub fn parse_number(text: &str) -> Option<u64> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<i64>().ok().filter(|v| *v >= 0).map(|v| v as u64)
    }
}

/// Qt 的 QString::toULongLong(..., 0) 口径（XML v6 应答里的数值字段用）：
/// 0x→16 进制，前导 0→8 进制，否则 10 进制。
pub fn parse_int_base0(text: &str) -> Option<u64> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else if t.len() > 1 && t.starts_with('0') && t.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        u64::from_str_radix(&t[1..], 8).ok()
    } else {
        t.parse::<u64>().ok()
    }
}

/// 解析 scatter 文件（按扩展名判别：.xml 走 XML 解析，其余按经典 .txt）。
/// 失败时 `valid = false` + `error_message`。
pub fn parse_file(file_path: &Path) -> ScatterInfo {
    let text = match std::fs::read_to_string(file_path) {
        Ok(t) => t,
        Err(e) => {
            let mut info = ScatterInfo::default();
            info.error_message = format!("无法打开 scatter 文件：{}（{e}）", file_path.display());
            return info;
        }
    };
    let base_dir = file_path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    if file_path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"))
    {
        parse_xml_text(&text, &base_dir)
    } else {
        parse_classic_text(&text, &base_dir)
    }
}

/// 经典 .txt 文本解析。base_dir 用于把 file_name 解析成绝对路径并测存在性。
pub fn parse_classic_text(text: &str, base_dir: &Path) -> ScatterInfo {
    let mut info = ScatterInfo::default();
    let body = strip_bom(text);

    let mut current: Option<usize> = None; // 当前分区下标；None = 不在分区块里

    for raw_line in body.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        // 去掉字段前的 "- " 前缀（有的打包工具给每个字段都加）
        let mut body_text = trimmed;
        if let Some(rest) = body_text.strip_prefix("- ") {
            body_text = rest.trim_start();
        }

        let Some(colon) = body_text.find(':') else { continue };
        let key = body_text[..colon].trim().to_lowercase();
        let value = body_text[colon + 1..].trim();

        if key == "partition_index" {
            let mut part = ScatterPartition::default();
            part.partition_index = value.to_string();
            part.is_download = true; // 默认下载；显式 false 才排除
            part.enabled = true;
            part.storage = StorageType::None;
            info.partitions.push(part);
            current = Some(info.partitions.len() - 1);
            continue;
        }

        // 分区块内：已知分区字段一律归当前分区（不管有没有 - 前缀，见头注释）
        if let Some(index) = current {
            if is_partition_field_name(&key) {
                let part = &mut info.partitions[index];
                match key.as_str() {
                    "partition_name" => part.name = value.to_string(),
                    "file_name" => part.file_name = value.to_string(),
                    "is_download" => {
                        part.is_download = is_true_text(value);
                        part.enabled = part.is_download;
                    }
                    "physical_start_addr" => {
                        if let Some(v) = parse_number(value) {
                            part.start_address = v;
                        }
                    }
                    "partition_size" => {
                        if let Some(v) = parse_number(value) {
                            part.size = v;
                        }
                    }
                    "linear_start_addr" => {
                        if let Some(v) = parse_number(value) {
                            part.linear_start_addr = v;
                        }
                    }
                    "addr_type" => part.addr_type = value.to_string(),
                    "region" => part.region = value.to_string(),
                    "storage" => part.storage = StorageType::from_name(value),
                    "operation_type" => {
                        part.operation_type = value.to_uppercase();
                        if part.operation_type.contains("BINREGION")
                            || part.operation_type.contains("PROTECTED")
                        {
                            info.protected_parts.push(part.name.clone());
                        }
                    }
                    "is_reserved" => part.is_reserved = is_true_text(value),
                    _ => {}
                }
                continue;
            }
        }

        // 顶层通用字段（platform / storage / boot_channel …）。见到顶层字段 = 分区块结束。
        current = None;
        match key.as_str() {
            "platform" | "chip_name" => info.chip_name = value.to_string(),
            "storage" => {
                info.storage_name = value.to_string();
                info.storage = StorageType::from_name(value);
            }
            _ => {}
        }
    }

    if info.partitions.is_empty() {
        info.error_message = "scatter 中未找到任何分区（partition_index）".to_string();
        return info;
    }
    // 无名分区块 = 非致命。真实 scatter 常以 `- partition_index: SYS0` 收尾，
    // 有的版本不给 partition_name —— 直接丢掉该块并留一条警告，不要把整包判死
    // （判死 = 用户明明有完整线刷包却没法刷，代价远大于多一个警告）。
    let mut kept = Vec::with_capacity(info.partitions.len());
    for part in std::mem::take(&mut info.partitions) {
        if part.name.is_empty() {
            info.warnings.push("已跳过 1 个没有 partition_name 的分区块".to_string());
            continue;
        }
        kept.push(part);
    }
    info.partitions = kept;
    if info.partitions.is_empty() {
        info.error_message = "scatter 中没有可用的分区（全部缺少 partition_name）".to_string();
        return info;
    }

    finalize_files(&mut info, base_dir);
    info.valid = true;
    info
}

// ── 极小的 XML 事件解析器（只服务 v6 scatter）─────────────────────────────
#[derive(Debug, Clone, PartialEq, Eq)]
enum XmlTok {
    Start { name: String, attrs: Vec<(String, String)>, self_closing: bool },
    End { name: String },
    Text(String),
}

struct XmlScanner<'a> {
    text: &'a [u8],
    pos: usize,
}

impl<'a> XmlScanner<'a> {
    fn new(text: &'a str) -> Self {
        Self { text: text.as_bytes(), pos: 0 }
    }

    fn error(&self, message: impl Into<String>) -> Error {
        Error::new(ErrorKind::Protocol, format!("XML 解析失败：{}", message.into()))
    }

    fn next_token(&mut self) -> Result<Option<XmlTok>> {
        let n = self.text.len();
        while self.pos < n {
            let Some(rel) = self.text[self.pos..].iter().position(|&b| b == b'<') else {
                let text = String::from_utf8_lossy(&self.text[self.pos..]).into_owned();
                self.pos = n;
                return if text.trim().is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(XmlTok::Text(text)))
                };
            };
            if rel > 0 {
                let text = String::from_utf8_lossy(&self.text[self.pos..self.pos + rel]).into_owned();
                self.pos += rel;
                return Ok(Some(XmlTok::Text(text)));
            }
            // 此时 self.text[self.pos] == b'<'
            let rest = &self.text[self.pos..];
            if rest.starts_with(b"<?") {
                self.pos = find_seq(self.text, self.pos, b"?>")
                    .map(|p| p + 2)
                    .ok_or_else(|| self.error("处理指令未闭合（缺 `?>`）"))?;
                continue;
            }
            if rest.starts_with(b"<!--") {
                self.pos = find_seq(self.text, self.pos, b"-->")
                    .map(|p| p + 3)
                    .ok_or_else(|| self.error("注释未闭合（缺 `-->`）"))?;
                continue;
            }
            if rest.starts_with(b"<![CDATA[") {
                let content_start = self.pos + 9;
                let end = find_seq(self.text, content_start, b"]]>")
                    .ok_or_else(|| self.error("CDATA 未闭合（缺 `]]>`）"))?;
                let text = String::from_utf8_lossy(&self.text[content_start..end]).into_owned();
                self.pos = end + 3;
                return Ok(Some(XmlTok::Text(text)));
            }
            if rest.starts_with(b"<!") {
                self.pos = find_seq(self.text, self.pos, b">")
                    .map(|p| p + 1)
                    .ok_or_else(|| self.error("XML 声明未闭合（缺 `>`）"))?;
                continue;
            }
            if rest.starts_with(b"</") {
                let name_start = self.pos + 2;
                let end = find_seq(self.text, name_start, b">")
                    .ok_or_else(|| self.error("结束标签未闭合（缺 `>`）"))?;
                let name = String::from_utf8_lossy(&self.text[name_start..end]).trim().to_lowercase();
                self.pos = end + 1;
                return Ok(Some(XmlTok::End { name }));
            }
            return self.parse_start_tag();
        }
        Ok(None)
    }

    fn parse_start_tag(&mut self) -> Result<Option<XmlTok>> {
        let n = self.text.len();
        let mut j = self.pos + 1; // skip '<'
        let name_start = j;
        while j < n && !is_name_terminator(self.text[j]) {
            j += 1;
        }
        let name = String::from_utf8_lossy(&self.text[name_start..j]).trim().to_lowercase();
        if name.is_empty() {
            return Err(self.error("存在空标签名"));
        }

        let mut attrs = Vec::new();
        loop {
            j = skip_ws(self.text, j);
            if j >= n {
                return Err(self.error(format!("标签 <{name}> 未闭合")));
            }
            match self.text[j] {
                b'>' => {
                    self.pos = j + 1;
                    return Ok(Some(XmlTok::Start { name, attrs, self_closing: false }));
                }
                b'/' => {
                    if self.text.get(j + 1) == Some(&b'>') {
                        self.pos = j + 2;
                        return Ok(Some(XmlTok::Start { name, attrs, self_closing: true }));
                    }
                    return Err(self.error(format!("标签 <{name}> 中出现意外的 '/'")));
                }
                _ => {}
            }
            let attr_start = j;
            while j < n && !matches!(self.text[j], b'=' | b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/') {
                j += 1;
            }
            let attr_name = String::from_utf8_lossy(&self.text[attr_start..j]).trim().to_string();
            j = skip_ws(self.text, j);
            if self.text.get(j) != Some(&b'=') {
                return Err(self.error(format!("属性 {attr_name} 缺少 '='（标签 <{name}>）")));
            }
            j += 1;
            j = skip_ws(self.text, j);
            let quote = match self.text.get(j) {
                Some(&q @ (b'"' | b'\'')) => q,
                _ => return Err(self.error(format!("属性 {attr_name} 的值没有引号"))),
            };
            j += 1;
            let value_start = j;
            while j < n && self.text[j] != quote {
                j += 1;
            }
            if j >= n {
                return Err(self.error(format!("属性 {attr_name} 的值未闭合")));
            }
            let raw_value = String::from_utf8_lossy(&self.text[value_start..j]).into_owned();
            j += 1;
            if !attr_name.is_empty() {
                attrs.push((attr_name, unescape_entities(&raw_value)));
            }
        }
    }
}

fn find_seq(haystack: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < from + needle.len() {
        return None;
    }
    haystack[from..].windows(needle.len()).position(|w| w == needle).map(|p| from + p)
}

fn skip_ws(text: &[u8], mut i: usize) -> usize {
    while i < text.len() && matches!(text[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

fn is_name_terminator(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')
}

fn unescape_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_string();
    }
    raw.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// v6 XML 文本解析。base_dir 语义同上。
pub fn parse_xml_text(text: &str, base_dir: &Path) -> ScatterInfo {
    let mut info = ScatterInfo::default();
    let tokens = match scan_xml(strip_bom(text)) {
        Ok(tokens) => tokens,
        Err(e) => {
            info.error_message = e.message;
            return info;
        }
    };

    let mut current = ScatterPartition::default();
    current.storage = StorageType::None;
    let mut in_partition = false;

    let mut iter = tokens.into_iter();
    while let Some(tok) = iter.next() {
        match tok {
            XmlTok::Start { name, attrs, self_closing } => {
                // 🔴 节点名归一成小写：上游 v6 的真实节点名全是小写
                //    （XMLConst.h：general/platform/storage_type/partition_index/…），
                //    归一后两种大小写都能吃。
                let tag = name.as_str();
                match tag {
                    "platform" | "chip_name" => {
                        info.chip_name = read_text(&mut iter, self_closing).trim().to_string()
                    }
                    "skip_pt_operate" => {
                        info.skip_pt_operation =
                            read_text(&mut iter, self_closing).trim().to_uppercase() == "TRUE"
                    }
                    "storage_type" => {
                        let name = attrs
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("name"))
                            .map(|(_, v)| v.trim().to_string())
                            .unwrap_or_default();
                        info.storage_name = name.clone();
                        info.storage = StorageType::from_name(&name);
                        skip_self(&mut iter, self_closing);
                    }
                    "partition_index" => {
                        // 兼容 name= 属性（有的 v6 变体把序号放属性里）。
                        // 🔴 绝不读文本：partition_index 是**容器**，子标签是分区字段，
                        //    读文本会把整块分区吞掉。没有 name 属性就留空串。
                        let index = attrs
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("name"))
                            .map(|(_, v)| v.clone())
                            .unwrap_or_default();
                        if in_partition {
                            info.partitions.push(std::mem::take(&mut current));
                        }
                        current = ScatterPartition::default();
                        current.storage = StorageType::None;
                        current.partition_index = index;
                        current.is_download = true;
                        current.enabled = true;
                        in_partition = true;
                    }
                    "is_download" if in_partition => {
                        let v = read_text(&mut iter, self_closing);
                        current.is_download = is_true_text(&v);
                        current.enabled = current.is_download;
                    }
                    "partition_name" if in_partition => {
                        current.name = read_text(&mut iter, self_closing).trim().to_string()
                    }
                    "file_name" if in_partition => {
                        current.file_name = read_text(&mut iter, self_closing).trim().to_string()
                    }
                    "physical_start_addr" if in_partition => {
                        if let Some(v) = parse_number(&read_text(&mut iter, self_closing)) {
                            current.start_address = v;
                        }
                    }
                    "linear_start_addr" if in_partition => {
                        if let Some(v) = parse_number(&read_text(&mut iter, self_closing)) {
                            current.linear_start_addr = v;
                        }
                    }
                    "addr_type" if in_partition => {
                        current.addr_type = read_text(&mut iter, self_closing).trim().to_string()
                    }
                    "partition_size" if in_partition => {
                        if let Some(v) = parse_number(&read_text(&mut iter, self_closing)) {
                            current.size = v;
                        }
                    }
                    "region" if in_partition => {
                        current.region = read_text(&mut iter, self_closing).trim().to_string()
                    }
                    "storage" if in_partition => {
                        current.storage = StorageType::from_name(&read_text(&mut iter, self_closing))
                    }
                    "operation_type" if in_partition => {
                        current.operation_type =
                            read_text(&mut iter, self_closing).trim().to_uppercase();
                        if current.operation_type.contains("BINREGION")
                            || current.operation_type.contains("PROTECTED")
                        {
                            info.protected_parts.push(current.name.clone());
                        }
                    }
                    "is_reserved" if in_partition => {
                        current.is_reserved = is_true_text(&read_text(&mut iter, self_closing))
                    }
                    _ => {} // 未知标签：跳过标签本身即可，**不吞子树**（<general> 是容器）
                }
            }
            XmlTok::End { .. } | XmlTok::Text(_) => {}
        }
    }
    if in_partition {
        info.partitions.push(current);
    }

    if info.partitions.is_empty() {
        info.error_message = "XML scatter 中未找到任何 PARTITION_INDEX".to_string();
        return info;
    }

    // 同经典格式：无名分区块（partition_index 收尾项）跳过并警告，不判死整包。
    let mut kept_xml = Vec::with_capacity(info.partitions.len());
    for part in std::mem::take(&mut info.partitions) {
        if part.name.is_empty() {
            info.warnings.push("已跳过 1 个没有 partition_name 的分区块".to_string());
            continue;
        }
        kept_xml.push(part);
    }
    info.partitions = kept_xml;
    if info.partitions.is_empty() {
        info.error_message = "XML scatter 中没有可用的分区（全部缺少 partition_name）".to_string();
        return info;
    }

    finalize_files(&mut info, base_dir);
    info.valid = true;
    info
}

fn scan_xml(text: &str) -> Result<Vec<XmlTok>> {
    let mut scanner = XmlScanner::new(text);
    let mut out = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    loop {
        match scanner.next_token()? {
            Some(XmlTok::Start { name, attrs, self_closing }) => {
                if !self_closing {
                    stack.push(name.clone());
                }
                out.push(XmlTok::Start { name, attrs, self_closing });
            }
            Some(XmlTok::End { name }) => {
                match stack.pop() {
                    Some(open) if open == name => {}
                    Some(open) => {
                        return Err(scanner.error(format!("结束标签 </{name}> 与 <{open}> 不匹配")))
                    }
                    None => return Err(scanner.error(format!("多余的结束标签 </{name}>"))),
                }
                out.push(XmlTok::End { name });
            }
            Some(tok) => out.push(tok),
            None => break,
        }
    }
    // 坏 XML（文件提前结束，标签未闭合）= 解析失败，不静默吞掉
    if let Some(open) = stack.pop() {
        return Err(scanner.error(format!("标签 <{open}> 未闭合（文件提前结束）")));
    }
    Ok(out)
}

/// 读一个叶子标签的文本：Start … Text? … End 配对；自闭合/无文本返回空串。
/// 对不匹配的嵌套（本格式不会出现）宽松跳过。
fn read_text(iter: &mut std::vec::IntoIter<XmlTok>, self_closing: bool) -> String {
    if self_closing {
        return String::new();
    }
    let mut text = String::new();
    for tok in iter.by_ref() {
        match tok {
            XmlTok::Text(t) => text.push_str(&t),
            // 叶子标签里意外出现嵌套标签：跳过它及其载荷，继续等本标签的 End
            XmlTok::Start { .. } => {
                let mut depth = 1usize;
                for inner in iter.by_ref() {
                    match inner {
                        XmlTok::Start { self_closing: false, .. } => depth += 1,
                        XmlTok::End { .. } => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                break;
            }
            XmlTok::End { .. } => break,
        }
    }
    text
}

fn skip_self(iter: &mut std::vec::IntoIter<XmlTok>, self_closing: bool) {
    if self_closing {
        return;
    }
    // 跳过该标签的载荷（文本 + 可能的嵌套元素），直到深度归零的 End
    let mut depth = 1usize;
    for tok in iter.by_ref() {
        match tok {
            XmlTok::Start { self_closing: true, .. } => {}
            XmlTok::Start { .. } => depth += 1,
            XmlTok::End { .. } => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            XmlTok::Text(_) => {}
        }
    }
}

/// 把 file_name 解析成绝对路径并探测存在性。base_dir 为空 → 原样路径。
fn finalize_files(info: &mut ScatterInfo, base_dir: &Path) {
    for part in &mut info.partitions {
        if part.file_name.is_empty() {
            continue;
        }
        let candidate = Path::new(&part.file_name);
        let absolute = if candidate.is_absolute() || base_dir.as_os_str().is_empty() {
            normalize_path(candidate)
        } else {
            normalize_path(&base_dir.join(candidate))
        };
        part.file_exists = absolute.exists();
        part.absolute_file_path = absolute.to_string_lossy().into_owned();
    }
}

/// 词法级路径归一化：折叠 "." / ".."，不触碰文件系统。
fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => {
                out.push(component.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                // 只在还有 Normal 组件可弹时弹；遇到 Prefix/RootDir 时保留之，
                // 多余的 ".." 丢弃（Windows 语义下越界路径本来就无意义）
                let can_pop = out
                    .components()
                    .last()
                    .is_some_and(|c| matches!(c, Component::Normal(_)));
                if can_pop {
                    out.pop();
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLASSIC_SAMPLE: &str = r#"- platform: MT6768
- storage: HW_STORAGE_EMMC
- general: MT6768_S01

- partition_index: SYS0
  - partition_name: PRELOADER
  - file_name: preloader_mt6768.bin
  - is_download: true
  - linear_start_addr: 0x0
  - physical_start_addr: 0x0
  - partition_size: 0x80000
  - region: EMMC_BOOT_1
  - storage: HW_STORAGE_EMMC
  - operation_type: BOOTLOADERS
  - addr_type: physical

- partition_index: SYS1
  - partition_name: lk
  - file_name: lk.bin
  - is_download: false
  - physical_start_addr: 0x80000
  - partition_size: 0x80000
  - region: EMMC_USER
  - operation_type: UPDATE

- partition_index: SYS2
  - partition_name: md1img
  - file_name: md1.bin
  - is_download: true
  - physical_start_addr: 0x100000
  - partition_size: 0x500000
  - region: EMMC_USER
  - operation_type: BINREGION

- partition_index: SYS3
"#;

    #[test]
    fn parse_number_hex_and_dec() {
        assert_eq!(parse_number("0x10"), Some(16));
        assert_eq!(parse_number("0X1f"), Some(31));
        assert_eq!(parse_number("31"), Some(31));
        assert_eq!(parse_number(" 0x20 "), Some(32));
        assert_eq!(parse_number(""), None);
        assert_eq!(parse_number("zz"), None);
        assert_eq!(parse_number("-1"), None);
    }

    #[test]
    fn parse_int_base0_octal_and_hex() {
        assert_eq!(parse_int_base0("0x10"), Some(16));
        assert_eq!(parse_int_base0("010"), Some(8));
        assert_eq!(parse_int_base0("10"), Some(10));
        assert_eq!(parse_int_base0("0"), Some(0));
    }

    #[test]
    fn classic_scatter_full_fields() {
        let info = parse_classic_text(CLASSIC_SAMPLE, Path::new(""));
        assert!(info.valid, "error: {}", info.error_message);
        assert_eq!(info.chip_name, "MT6768");
        assert_eq!(info.storage, StorageType::Emmc);
        assert_eq!(info.storage_name, "HW_STORAGE_EMMC");
        // SYS3 无 partition_name → 被跳过并留警告
        assert_eq!(info.partitions.len(), 3);
        assert_eq!(info.warnings.len(), 1);

        let preloader = &info.partitions[0];
        assert_eq!(preloader.partition_index, "SYS0");
        assert_eq!(preloader.name, "PRELOADER");
        assert_eq!(preloader.file_name, "preloader_mt6768.bin");
        assert_eq!(preloader.start_address, 0x0);
        assert_eq!(preloader.linear_start_addr, 0x0);
        assert_eq!(preloader.size, 0x80000);
        assert_eq!(preloader.region, "EMMC_BOOT_1");
        assert_eq!(preloader.storage, StorageType::Emmc);
        assert_eq!(preloader.operation_type, "BOOTLOADERS");
        assert_eq!(preloader.addr_type, "physical");
        assert!(preloader.is_download);
        assert!(preloader.enabled);

        let lk = &info.partitions[1];
        assert!(!lk.is_download);
        assert!(!lk.enabled); // enabled 跟随 is_download

        let md1 = &info.partitions[2];
        assert_eq!(md1.operation_type, "BINREGION");
        assert!(info.protected_parts.contains(&"md1img".to_string()));
    }

    #[test]
    fn classic_scatter_invisible_prefix_and_bom() {
        let text = "\u{FEFF}partition_index: 0x0\n  partition_name: boot\n  file_name: b.bin\n  is_download: true\n  physical_start_addr: 0x1000\n  partition_size: 512\n";
        let info = parse_classic_text(text, Path::new(""));
        assert!(info.valid);
        assert_eq!(info.partitions[0].name, "boot");
        assert_eq!(info.partitions[0].start_address, 0x1000);
    }

    #[test]
    fn classic_scatter_missing_partitions_is_error() {
        let info = parse_classic_text("- platform: MT6768\n", Path::new(""));
        assert!(!info.valid);
        assert!(info.error_message.contains("未找到任何分区"));
    }

    #[test]
    fn xml_scatter_v6() {
        let xml = r#"<?xml version="1.0" encoding="utf-8"?>
<general>
  <platform>MT6785</platform>
  <skip_pt_operate>FALSE</skip_pt_operate>
  <storage_type name="HW_STORAGE_UFS"/>
  <partition_index name="0">
    <partition_name>preloader</partition_name>
    <file_name>preloader_mt6785.bin</file_name>
    <is_download>true</is_download>
    <linear_start_addr>0x0</linear_start_addr>
    <physical_start_addr>0x0</physical_start_addr>
    <partition_size>0x80000</partition_size>
    <region>UFS_LU1</region>
    <operation_type>BOOTLOADERS</operation_type>
    <addr_type>physical</addr_type>
  </partition_index>
  <partition_index>
    <partition_name>vbmeta</partition_name>
    <file_name>vbmeta.img</file_name>
    <is_download>false</is_download>
    <physical_start_addr>0x200000</physical_start_addr>
    <partition_size>0x100000</partition_size>
    <region>UFS_LU0</region>
    <operation_type>UPDATE</operation_type>
  </partition_index>
</general>"#;
        let info = parse_xml_text(xml, Path::new(""));
        assert!(info.valid, "error: {}", info.error_message);
        assert_eq!(info.chip_name, "MT6785");
        assert_eq!(info.storage, StorageType::Ufs);
        assert_eq!(info.storage_name, "HW_STORAGE_UFS");
        assert_eq!(info.partitions.len(), 2);

        let p0 = &info.partitions[0];
        assert_eq!(p0.partition_index, "0");
        assert_eq!(p0.name, "preloader");
        assert_eq!(p0.file_name, "preloader_mt6785.bin");
        assert_eq!(p0.start_address, 0x0);
        assert_eq!(p0.linear_start_addr, 0x0);
        assert_eq!(p0.size, 0x80000);
        assert_eq!(p0.region, "UFS_LU1");
        assert_eq!(p0.addr_type, "physical");
        assert_eq!(p0.operation_type, "BOOTLOADERS");

        let p1 = &info.partitions[1];
        assert!(!p1.is_download);
        assert!(!p1.enabled);
        assert_eq!(p1.region, "UFS_LU0");
    }

    #[test]
    fn xml_scatter_bad_xml_is_error_not_panic() {
        let info = parse_xml_text("<general><platform>MT", Path::new(""));
        assert!(!info.valid);
        assert!(info.error_message.contains("XML 解析失败"));
    }

    #[test]
    fn scatter_is_download_false_with_protected_op() {
        let text = "partition_index: 0x0\n  partition_name: sec_otp\n  is_download: true\n  operation_type: PROTECTED\n  physical_start_addr: 0x1000\n  partition_size: 0x200\n  region: EMMC_USER\n";
        let info = parse_classic_text(text, Path::new(""));
        assert!(info.valid);
        assert!(info.protected_parts.contains(&"sec_otp".to_string()));
    }

    #[test]
    fn normalize_path_folds_dots() {
        let p = normalize_path(Path::new("C:/firmware/./images/../images/x.bin"));
        let s = p.to_string_lossy().replace('\\', "/");
        assert_eq!(s.to_lowercase(), "c:/firmware/images/x.bin");
    }

    #[test]
    fn file_exists_detection_against_base_dir() {
        let dir = std::env::temp_dir().join(format!("kun_mtk_scatter_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("boot.img");
        std::fs::write(&image, b"x").unwrap();
        let text = format!(
            "partition_index: 0x0\n  partition_name: boot\n  file_name: boot.img\n  is_download: true\n  physical_start_addr: 0x0\n  partition_size: 0x200\n"
        );
        let info = parse_classic_text(&text, &dir);
        assert!(info.valid);
        assert!(info.partitions[0].file_exists);
        assert!(info.partitions[0].absolute_file_path.ends_with("boot.img"));
        std::fs::remove_file(&image).ok();
        std::fs::remove_dir(&dir).ok();
    }
}
