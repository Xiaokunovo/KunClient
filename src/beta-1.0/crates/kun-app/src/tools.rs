//! 常用工具集 —— `kc/tools/` 中可离线验证的核心部分（镜像探测、ZIP 读取、GPT 差异、
//! 文本表格、刷机队列/回放的纯逻辑）。与刷机主链路无关的外围工具见 PORTING.md 诚实清单。

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageType {
    AndroidSparse,
    Gzip,
    Zip,
    Elf,
    Pe,
    Ext4,
    Raw,
    Unknown,
}

/// 按文件头（magic）判断镜像类型；读不出来返回 Unknown。
pub fn probe_image_type(path: &Path) -> ImageType {
    let Ok(mut file) = std::fs::File::open(path) else {
        return ImageType::Unknown;
    };
    // ext4 魔数 0xEF53（小端字节 53 EF）在超级块偏移 1024+0x38 = 0x438，
    // 只读 64 字节永远看不到它（以前按 0x38/0x3a 读是错的，ext4 永远识别不出）。
    let mut head = [0u8; 0x440];
    let Ok(n) = file.read(&mut head) else {
        return ImageType::Unknown;
    };
    if n < 4 {
        return ImageType::Unknown;
    }
    if &head[0..4] == b"\xed\xab\xee\xdb" {
        return ImageType::AndroidSparse;
    }
    if head[0] == 0x1f && head[1] == 0x8b {
        return ImageType::Gzip;
    }
    if &head[0..2] == b"PK" {
        return ImageType::Zip;
    }
    if &head[0..4] == b"\x7fELF" {
        return ImageType::Elf;
    }
    if head[0] == b'M' && head[1] == b'Z' {
        return ImageType::Pe;
    }
    if n >= 0x43A && head[0x438] == 0x53 && head[0x439] == 0xEF {
        return ImageType::Ext4;
    }
    ImageType::Raw
}

/// 文件 SHA-256（复用 update 层实现）。
pub fn sha256_file(path: &Path) -> String {
    crate::update::file_sha256(path)
}

// ───────────────────── GPT 差异 ─────────────────────

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GptDiff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    /// 顺序变化也算 changed（按位置对齐后名字不同）。
    pub reordered: Vec<String>,
}

pub fn diff_partitions(left: &[String], right: &[String]) -> GptDiff {
    let mut diff = GptDiff::default();
    for name in right {
        if !left.contains(name) {
            diff.added.push(name.clone());
        }
    }
    for name in left {
        if !right.contains(name) {
            diff.removed.push(name.clone());
        }
    }
    for i in 0..left.len().min(right.len()) {
        if left[i] != right[i] {
            diff.reordered.push(format!("{} -> {}", left[i], right[i]));
        }
    }
    diff
}

// ───────────────────── 文本表格 ─────────────────────

/// 按列最大宽度左对齐渲染表格（C++ TextTable 的纯函数内核）。
pub fn render_text_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(cell.chars().count());
            }
        }
    }
    let render = |cells: &[String]| -> String {
        cells
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{:width$}", c, width = widths.get(i).copied().unwrap_or(0)))
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    let header_cells: Vec<String> = headers.iter().map(|s| s.to_string()).collect();
    let mut out = vec![render(&header_cells), widths.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>().join("  ")];
    for row in rows {
        out.push(render(row));
    }
    out.join("\n")
}

// ───────────────────── 刷机队列 / 回放 ─────────────────────

#[derive(Debug, Default)]
pub struct FlashQueue {
    items: VecDeque<String>,
}

impl FlashQueue {
    pub fn enqueue(&mut self, item: impl Into<String>) {
        self.items.push_back(item.into());
    }
    pub fn dequeue(&mut self) -> Option<String> {
        self.items.pop_front()
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayStep {
    pub op: String,
    pub arg: String,
}

/// 解析极简回放脚本：每行 `op|arg`，`#` 开头为注释，空行忽略。
pub fn parse_replay_script(text: &str) -> Vec<ReplayStep> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| {
            let mut parts = line.splitn(2, '|');
            let op = parts.next()?.trim().to_string();
            let arg = parts.next().unwrap_or("").trim().to_string();
            if op.is_empty() { None } else { Some(ReplayStep { op, arg }) }
        })
        .collect()
}

// ───────────────────── ZIP 读取 ─────────────────────

pub struct ZipTool;

/// 校验并归一化 ZIP 条目名（`\` → `/`，去掉空段与 `.` 段）。
///
/// 拒绝绝对路径、盘符、NUL，以及 Windows 会忽略尾随空格/点后变成 `..` 的段
///（如 `".. "` / `"..."` 在 Win32 下等价于 `..`，可逃出目标目录）。
pub(crate) fn sanitize_zip_entry_name(name: &str) -> Result<String, String> {
    if name.is_empty() || name.contains('\0') || name.contains(':') {
        return Err(format!("ZIP 条目路径不安全: {}", name.escape_debug()));
    }
    let normalized = name.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(format!("ZIP 条目路径不安全: {}", name.escape_debug()));
    }
    let mut parts = Vec::new();
    for component in normalized.split('/') {
        if component.is_empty() || component == "." {
            continue;
        }
        if component.contains(':') {
            return Err(format!("ZIP 条目路径不安全: {}", name.escape_debug()));
        }
        // 去掉尾随的点/空格后为空或为 "."/".." → 穿越/异常段，拒绝。
        let trimmed = component.trim_end_matches(['.', ' ']);
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            return Err(format!("ZIP 条目路径不安全: {}", name.escape_debug()));
        }
        parts.push(component);
    }
    if parts.is_empty() {
        return Err(format!("ZIP 条目路径不安全: {}", name.escape_debug()));
    }
    Ok(parts.join("/"))
}

impl ZipTool {
    pub fn list(path: &Path) -> Result<Vec<String>, String> {
        let file = std::fs::File::open(path).map_err(|e| format!("打开 ZIP 失败: {}", e))?;
        let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("解析 ZIP 失败: {}", e))?;
        Ok((0..archive.len())
            .filter_map(|i| archive.by_index(i).ok().map(|f| f.name().to_string()))
            .collect())
    }

    pub fn read_entry(path: &Path, name: &str) -> Result<Vec<u8>, String> {
        let file = std::fs::File::open(path).map_err(|e| format!("打开 ZIP 失败: {}", e))?;
        let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("解析 ZIP 失败: {}", e))?;
        let mut entry = archive.by_name(name).map_err(|e| format!("ZIP 中没有 {}: {}", name, e))?;
        let mut out = Vec::new();
        entry.read_to_end(&mut out).map_err(|e| format!("读取 ZIP 条目失败: {}", e))?;
        Ok(out)
    }

    /// 解压到目录；条目名含 `..` 或绝对路径时拒绝（路径穿越防护）。
    pub fn extract_all(path: &Path, target: &Path) -> Result<usize, String> {
        let file = std::fs::File::open(path).map_err(|e| format!("打开 ZIP 失败: {}", e))?;
        let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("解析 ZIP 失败: {}", e))?;
        std::fs::create_dir_all(target).map_err(|e| format!("创建目录失败: {}", e))?;
        let mut count = 0usize;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|e| format!("读取 ZIP 条目失败: {}", e))?;
            let name = sanitize_zip_entry_name(entry.name())?;
            if entry.is_dir() {
                std::fs::create_dir_all(target.join(&name)).ok();
                continue;
            }
            let out_path = target.join(&name);
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {}", e))?;
            }
            let mut data = Vec::new();
            entry.read_to_end(&mut data).map_err(|e| format!("读取 ZIP 条目失败: {}", e))?;
            std::fs::write(&out_path, data).map_err(|e| format!("写入文件失败: {}", e))?;
            count += 1;
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_magic_probe() {
        let dir = tempfile::tempdir().unwrap();
        let cases: &[(&str, &[u8], ImageType)] = &[
            ("sparse.img", b"\xed\xab\xee\xdb\x00\x00", ImageType::AndroidSparse),
            ("a.gz", b"\x1f\x8b\x08\x00", ImageType::Gzip),
            ("a.zip", b"PK\x03\x04", ImageType::Zip),
            ("a.bin", b"random raw data", ImageType::Raw),
        ];
        for (name, bytes, expected) in cases {
            let p = dir.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            assert_eq!(probe_image_type(&p), *expected, "{}", name);
        }
    }

    #[test]
    fn gpt_diff_and_table() {
        let a = vec!["boot".to_string(), "system".to_string()];
        let b = vec!["boot".to_string(), "vendor".to_string()];
        let d = diff_partitions(&a, &b);
        assert_eq!(d.added, vec!["vendor"]);
        assert_eq!(d.removed, vec!["system"]);
        assert_eq!(d.reordered.len(), 1);
        let table = render_text_table(&["A", "BB"], &[vec!["x".into(), "yy".into()]]);
        assert!(table.contains("A  BB"));
        assert!(table.contains("x  yy"));
    }

    #[test]
    fn queue_and_replay() {
        let mut q = FlashQueue::default();
        q.enqueue("a");
        q.enqueue("b");
        assert_eq!(q.dequeue().unwrap(), "a");
        assert_eq!(q.len(), 1);
        let steps = parse_replay_script("# comment\nread|boot\nwrite|system\n");
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[1].op, "write");
        assert_eq!(steps[1].arg, "system");
    }

    #[test]
    fn zip_list_read_and_extract() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.zip");
        {
            let file = std::fs::File::create(&path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("dir/a.txt", opts).unwrap();
            std::io::Write::write_all(&mut zip, b"hello").unwrap();
            zip.finish().unwrap();
        }
        assert_eq!(ZipTool::list(&path).unwrap(), vec!["dir/a.txt"]);
        assert_eq!(ZipTool::read_entry(&path, "dir/a.txt").unwrap(), b"hello");
        let target = dir.path().join("out");
        assert_eq!(ZipTool::extract_all(&path, &target).unwrap(), 1);
        assert_eq!(std::fs::read(target.join("dir/a.txt")).unwrap(), b"hello");
    }
}
