//! Payload 提取 / Super 合并 两个独立小窗（PayloadDialog / SuperMergeDialog）背后的
//! 结果整理与勾选状态。
//!
//! 背景（2027-01-01）：用户要求「payload 提取也改成（一键 ROOT 那种独立）窗口」，且
//! 「现在这个功能无法使用，合并 super 也无法使用」。两个窗口要真正可用，就不能再把
//! CLI 的原始 NDJSON 糊到界面上让用户自己猜：
//!   · `cli storage payload --file …` 的 `payload` 事件带 `list` 分区明细 → `parse_payload_manifest`
//!     解析成清单，供 `PayloadDialog` 逐项勾选；
//!   · `cli storage payload-extract …` 的 `payloadExtract` 事件 → `payload_extract_text` 写出清单；
//!   · `cli storage super-merge …` 的 `superMerge` / `superMergeDone` 事件 → `super_merge_report`
//!     整理成「模式 / 元数据 / 大小 / 分区表」报告；
//!   · 失败时 `error` 事件里的 `message` 才是用户要看的原因（`cli_error_message`），不再刷一屏 JSON。
//!
//! 勾选状态（`PayloadSelection`）放在 Rust 侧：要按原始字节数算「合计大小」，
//! 还要用原始分区名拼 `--partitions "boot,vendor_boot"`；Slint 侧的模型只是它的投影
//! （见 main.rs 的 `sync_payload_dialog_model`）。

use serde_json::Value;

/// 人类可读大小（1024 进制，两位小数；与 edl_job::human_bytes 同口径）。
pub fn human_bytes(bytes: u64) -> String {
    crate::edl_job::human_bytes(bytes)
}

/// 把 NDJSON 输出切成事件列表（空行 / 非 JSON 行跳过 —— CLI 异常退出时可能夹 stderr）。
fn events(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            serde_json::from_str::<Value>(line).ok()
        })
        .filter(|v| v.get("type").and_then(Value::as_str).is_some())
        .collect()
}

/// 找指定 `type` 的事件，返回它的 `data`。
fn find_event<'a>(events: &'a [Value], kind: &str) -> Option<&'a Value> {
    events
        .iter()
        .find(|v| v.get("type").and_then(Value::as_str) == Some(kind))
        .and_then(|v| v.get("data"))
}

fn str_of(data: &Value, key: &str) -> String {
    data.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn u64_of(data: &Value, key: &str) -> u64 {
    data.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// 去掉 Windows 扩展长度路径前缀（`\\?\E:\…` → `E:\…`），给人看的路径不保留这层内部写法。
fn display_path(path: &str) -> String {
    let trimmed = path.trim_start_matches(r"\\?\");
    trimmed.to_string()
}

/// 取路径最后一段（同时认 `/` 与 `\`，与宿主平台无关）。
fn base_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

/// CLI `error` 事件里的原因。失败时小窗输出框只显示这句，不刷一屏 JSON。
pub fn cli_error_message(stdout: &str) -> Option<String> {
    let evs = events(stdout);
    let data = find_event(&evs, "error")?;
    let message = str_of(data, "message");
    if !message.is_empty() {
        return Some(message);
    }
    let kind = str_of(data, "kind");
    if kind.is_empty() {
        None
    } else {
        Some(format!("CLI 返回错误（{kind}）"))
    }
}

// ── storage payload（解析清单）──────────────────────────────────────────────

/// payload 里的一个分区（`payload` 事件 `list[]` 的一项）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadPartInfo {
    pub name: String,
    /// 分区大小（字节；manifest 里声明值优先，否则按 extents 推算）。
    pub size: u64,
    /// 数据区里这条分区占用的压缩数据字节数。
    pub data_bytes: u64,
    /// 操作段数（REPLACE / ZERO / DISCARD …）。
    pub operations: u64,
}

/// `storage payload` 解析出的清单。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadManifest {
    pub file: String,
    pub file_size: u64,
    pub manifest_size: u64,
    pub data_offset: u64,
    pub parts: Vec<PayloadPartInfo>,
}

/// 从 `cli storage payload --file …` 的 NDJSON 输出里取分区清单；
/// 没有 `list` 明细（旧版 CLI 或解析失败）返回 `None`，由调用方给出诚实提示。
pub fn parse_payload_manifest(stdout: &str) -> Option<PayloadManifest> {
    let evs = events(stdout);
    let data = find_event(&evs, "payload")?;
    let mut parts = Vec::new();
    if let Some(list) = data.get("list").and_then(Value::as_array) {
        for item in list {
            let name = str_of(item, "name");
            if name.is_empty() {
                continue;
            }
            parts.push(PayloadPartInfo {
                name,
                size: u64_of(item, "size"),
                data_bytes: u64_of(item, "dataBytes"),
                operations: u64_of(item, "operations"),
            });
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(PayloadManifest {
        file: str_of(data, "file"),
        file_size: u64_of(data, "fileSize"),
        manifest_size: u64_of(data, "manifestSize"),
        data_offset: u64_of(data, "dataOffset"),
        parts,
    })
}

/// 解析成功后的说明文字（分区清单本身在上方可勾选的列表里，这里不重复列一遍）。
pub fn payload_manifest_text(m: &PayloadManifest) -> String {
    format!(
        "文件：{}\n文件大小：{}（{} 字节）\nManifest：{} · 数据区起点：{}（{} 字节）\n分区：{} 个\n在上面勾选要提取的分区，选好输出目录后点「提取选中分区」。\n",
        display_path(&m.file),
        human_bytes(m.file_size),
        m.file_size,
        human_bytes(m.manifest_size),
        human_bytes(m.data_offset),
        m.data_offset,
        m.parts.len()
    )
}

/// `storage payload-extract` 的结果：输出目录 + 写出的文件名。
pub fn payload_extract_result(stdout: &str) -> Option<(String, Vec<String>)> {
    let evs = events(stdout);
    let data = find_event(&evs, "payloadExtract")?;
    let out = str_of(data, "out");
    let files = data
        .get("files")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|f| f.as_str().map(str::to_string))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Some((out, files))
}

/// 拼 `storage payload-extract` 命令：`names` 空 = 全部（CLI 口径：`--partitions ""` = 全部，
/// 干脆不带 `--partitions`）；非空 = 只提取勾选的分区（保持 manifest 里的原始顺序）。
///
/// 无论哪种都带 `--yes`：调用方是用户在当前窗口点「提取选中分区 / 全部提取」按钮，
/// 等于已确认写盘；没有 `--yes` CLI 会按确认闸门拒绝落盘（kind = confirm）。
pub fn payload_extract_command(file: &str, out: &str, names: &[String]) -> String {
    let mut cmd = format!("cli storage payload-extract --file \"{file}\" --out \"{out}\"");
    if !names.is_empty() {
        cmd.push_str(&format!(" --partitions \"{}\"", names.join(",")));
    }
    cmd.push_str(" --yes");
    cmd
}

/// 提取成功后的说明文字。
pub fn payload_extract_text(out_dir: &str, files: &[String]) -> String {
    let mut out = String::new();
    out.push_str(&format!("输出目录：{}\n", display_path(out_dir)));
    out.push_str(&format!("已写出 {} 个镜像：\n", files.len()));
    for f in files {
        out.push_str(&format!("  {f}\n"));
    }
    out
}

// ── Payload 分区勾选状态 ───────────────────────────────────────────────────

/// Payload 分区勾选状态（Rust 侧持有真实数据，Slint 模型只是投影）。
#[derive(Debug, Clone, Default)]
pub struct PayloadSelection {
    pub entries: Vec<PayloadPartInfo>,
    pub selected: Vec<bool>,
}

impl PayloadSelection {
    /// 换了一份新 payload：整表替换并默认全选（用户要提取的通常是全部分区或其中大多数）。
    pub fn install(&mut self, parts: &[PayloadPartInfo]) {
        self.entries = parts.to_vec();
        self.selected = vec![true; parts.len()];
    }

    /// 清空（换文件 / 解析失败时调用，避免拿上一个包的勾选去提取）。
    pub fn clear(&mut self) {
        self.entries.clear();
        self.selected.clear();
    }

    pub fn toggle(&mut self, index: usize) {
        if let Some(flag) = self.selected.get_mut(index) {
            *flag = !*flag;
        }
    }

    pub fn set_all(&mut self, on: bool) {
        for flag in &mut self.selected {
            *flag = on;
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn selected_count(&self) -> usize {
        self.selected.iter().filter(|flag| **flag).count()
    }

    /// 勾选的分区名（保持 manifest 里的原始顺序，拼 `--partitions` 用）。
    pub fn selected_names(&self) -> Vec<String> {
        self.entries
            .iter()
            .zip(&self.selected)
            .filter(|(_, flag)| **flag)
            .map(|(entry, _)| entry.name.clone())
            .collect()
    }

    /// 勾选分区的声明大小合计（字节）。
    pub fn selected_bytes(&self) -> u64 {
        self.entries
            .iter()
            .zip(&self.selected)
            .filter(|(_, flag)| **flag)
            .map(|(entry, _)| entry.size)
            .sum()
    }

    /// 列表下方那行统计：「已选 4 / 6 个分区 · 合计 2.10 GB」；一个没勾时如实说。
    pub fn summary(&self) -> String {
        if self.entries.is_empty() {
            return String::new();
        }
        let picked = self.selected_count();
        if picked == 0 {
            format!("共 {} 个分区 · 尚未勾选", self.entries.len())
        } else {
            format!(
                "已选 {} / {} 个分区 · 合计 {}",
                picked,
                self.entries.len(),
                human_bytes(self.selected_bytes())
            )
        }
    }
}

/// 分区清单每行的「附注」列（操作段数；0 段如实写「—」）。
pub fn payload_detail_text(part: &PayloadPartInfo) -> String {
    if part.operations == 0 {
        "—".to_string()
    } else {
        format!("{} 段操作", part.operations)
    }
}

// ── storage super-merge（Super 合并）────────────────────────────────────────

/// `cli storage super-merge …` 的 NDJSON 输出 → 给人看的报告。
///
/// 同时覆盖预演（`--dry-run`：只有 `superMerge`）与真正写盘（`superMerge` + `superMergeDone`）；
/// 解析失败（没有这两种事件）返回 `None`，由调用方回退到错误信息 / 原文。
pub fn super_merge_report(stdout: &str) -> Option<String> {
    let evs = events(stdout);
    let plan = find_event(&evs, "superMerge");
    let done = find_event(&evs, "superMergeDone");
    if plan.is_none() && done.is_none() {
        return None;
    }
    let mut out = String::new();
    let mut dry_run = false;
    if let Some(p) = plan {
        let mode = str_of(p, "mode");
        let mode_label = match mode.as_str() {
            "oplus-loose" => "欧加散包（super_def + 分区镜像）",
            "pack" => "MTK 刷机包（rawprogram + super_def）",
            _ => "super 合并",
        };
        out.push_str(&format!("模式：{mode_label}\n"));
        let definition = display_path(&str_of(p, "definition"));
        if !definition.is_empty() {
            out.push_str(&format!("super_def：{definition}\n"));
        }
        let out_path = display_path(&str_of(p, "out"));
        if !out_path.is_empty() {
            out.push_str(&format!("输出文件：{out_path}\n"));
        }
        let block = u64_of(p, "blockDeviceBytes");
        out.push_str(&format!(
            "块设备大小：{}（{} 字节）\n",
            human_bytes(block),
            block
        ));
        let write = u64_of(p, "totalWriteBytes");
        if write > 0 {
            out.push_str(&format!(
                "写入总量：{}（{} 字节）\n",
                human_bytes(write),
                write
            ));
        }
        let slots = u64_of(p, "slotCount");
        if slots > 0 {
            out.push_str(&format!("元数据槽位：{slots}\n"));
        }
        let version = str_of(p, "version");
        if !version.is_empty() {
            out.push_str(&format!("元数据版本：{version}\n"));
        }
        if let Some(created) = p.get("metadataCreated").and_then(Value::as_bool) {
            let metadata = str_of(p, "metadata");
            let meta_bytes = u64_of(p, "metadataBytes");
            if created {
                out.push_str(&format!(
                    "元数据：按 super_def 现场生成（{}）\n",
                    human_bytes(meta_bytes)
                ));
            } else if !metadata.is_empty() {
                out.push_str(&format!(
                    "元数据：使用包内自带的 super_meta（{}）\n",
                    human_bytes(meta_bytes)
                ));
            }
        }
        if let Some(parts) = p.get("partitions").and_then(Value::as_array) {
            out.push_str(&format!("分区（{} 个）：\n", parts.len()));
            for part in parts {
                let name = str_of(part, "name");
                let source = str_of(part, "source");
                let source_name = base_name(&source);
                let allocated = u64_of(part, "allocatedBytes");
                let expanded = u64_of(part, "expandedBytes");
                let sparse = part.get("sparse").and_then(Value::as_bool).unwrap_or(false);
                let mut line = format!("  {:<14} 分配 {}", name, human_bytes(allocated));
                if expanded > 0 && expanded != allocated {
                    line.push_str(&format!(" · 展开 {}", human_bytes(expanded)));
                }
                if sparse {
                    line.push_str(" · sparse");
                }
                if !source_name.is_empty() {
                    line.push_str(&format!(" ← {source_name}"));
                }
                out.push_str(line.trim_end());
                out.push('\n');
            }
        }
        dry_run = p.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
    }
    if let Some(d) = done {
        let bytes = u64_of(d, "bytes");
        let out_path = display_path(&str_of(d, "out"));
        out.push_str(&format!(
            "\n已写出 super.img：{}（{} 字节）· {} 个分区\n  输出文件：{out_path}\n",
            human_bytes(bytes),
            bytes,
            u64_of(d, "partitions")
        ));
    } else if dry_run {
        out.push_str("\n预演完成（未写盘）：确认无误后点「生成 super.img」才会真正写出。\n");
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAYLOAD_STDOUT: &str = r#"{"data":{"dataOffset":167,"file":"E:\\fw\\payload.bin","fileSize":16551,"list":[{"dataBytes":8192,"name":"boot","operations":1,"size":8192},{"dataBytes":4096,"name":"vendor_boot","operations":1,"size":4096},{"dataBytes":4096,"name":"dtbo","operations":2,"size":8192}],"manifestSize":143,"partitions":3},"ts":1798770231,"type":"payload"}"#;

    #[test]
    fn parses_payload_manifest_list() {
        let m = parse_payload_manifest(PAYLOAD_STDOUT).expect("应解析出清单");
        assert_eq!(m.file_size, 16551);
        assert_eq!(m.manifest_size, 143);
        assert_eq!(m.data_offset, 167);
        let names: Vec<&str> = m.parts.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["boot", "vendor_boot", "dtbo"]);
        assert_eq!(m.parts[2].operations, 2);
        assert_eq!(m.parts[0].data_bytes, 8192);
        assert!(payload_manifest_text(&m).contains("分区：3 个"));
        assert_eq!(payload_detail_text(&m.parts[2]), "2 段操作");
    }

    #[test]
    fn payload_manifest_without_list_is_none() {
        // 旧版 CLI 只给数量，不给 list → 必须返回 None（界面据此提示重新构建），不能造空清单。
        let old = r#"{"type":"payload","data":{"file":"a.bin","fileSize":1,"dataOffset":24,"partitions":2}}"#;
        assert!(parse_payload_manifest(old).is_none());
        assert!(parse_payload_manifest("not json").is_none());
    }

    #[test]
    fn parses_payload_extract_result_and_error() {
        let ok = r#"{"type":"progress","data":{"done":50,"total":100,"name":"boot"}}
{"type":"payloadExtract","data":{"files":["boot.img","dtbo.img"],"out":"E:\\out"}}"#;
        let (out, files) = payload_extract_result(ok).expect("应有 payloadExtract");
        assert_eq!(out, r"E:\out");
        assert_eq!(files, vec!["boot.img".to_string(), "dtbo.img".to_string()]);
        let text = payload_extract_text(&out, &files);
        assert!(text.contains("已写出 2 个镜像"));
        assert!(text.contains("  boot.img"));

        let err = r#"{"type":"error","ts":1,"data":{"kind":"confirm","message":"提取会写磁盘：请显式加 --yes"}}"#;
        assert_eq!(
            cli_error_message(err).as_deref(),
            Some("提取会写磁盘：请显式加 --yes")
        );
        assert!(cli_error_message(ok).is_none());
    }

    #[test]
    fn builds_payload_extract_command() {
        let selected = vec!["boot".to_string(), "dtbo".to_string()];
        let cmd = payload_extract_command(r"E:\fw\payload.bin", r"E:\out", &selected);
        assert_eq!(
            cmd,
            r#"cli storage payload-extract --file "E:\fw\payload.bin" --out "E:\out" --partitions "boot,dtbo" --yes"#
        );
        // 全部提取：不带 --partitions（CLI 口径：空 = 全部）
        let all = payload_extract_command(r"E:\fw\payload.bin", r"E:\out", &[]);
        assert_eq!(all, r#"cli storage payload-extract --file "E:\fw\payload.bin" --out "E:\out" --yes"#);
        assert!(!all.contains("--partitions"));
        // 两种都必须带确认闸门的 --yes
        assert!(cmd.ends_with(" --yes") && all.ends_with(" --yes"));
    }

    #[test]
    fn selection_toggles_and_summarizes() {
        let m = parse_payload_manifest(PAYLOAD_STDOUT).unwrap();
        let mut sel = PayloadSelection::default();
        sel.install(&m.parts);
        assert_eq!(sel.selected_count(), 3);
        assert_eq!(sel.selected_names(), vec!["boot", "vendor_boot", "dtbo"]);
        assert!(sel.summary().contains("已选 3 / 3"));
        sel.toggle(1);
        assert_eq!(sel.selected_names(), vec!["boot", "dtbo"]);
        assert_eq!(sel.selected_bytes(), 8192 + 8192);
        sel.set_all(false);
        assert_eq!(sel.selected_count(), 0);
        assert!(sel.summary().contains("尚未勾选"));
        assert!(sel.selected_names().is_empty());
        sel.set_all(true);
        assert_eq!(sel.selected_count(), 3);
        sel.toggle(99); // 越界忽略
        sel.clear();
        assert_eq!(sel.len(), 0);
        assert_eq!(sel.summary(), "");
    }

    #[test]
    fn formats_super_merge_dry_run_report() {
        let stdout = concat!(
            r#"{"type":"log","data":{"message":"super_def：x"}}"#,
            "\n",
            r#"{"type":"superMerge","data":{"blockDeviceBytes":4194304,"definition":"\\\\?\\E:\\pkg\\META\\super_def.1.json","directory":"E:\\pkg","dryRun":true,"groups":["default"],"imageName":"IMAGES/super.img","logicalBlockSize":4096,"metadata":null,"metadataBytes":28672,"metadataCreated":true,"metadataMaxSize":4096,"mode":"oplus-loose","out":"E:\\pkg/super.img","partitions":[{"allocatedBytes":12288,"expandedBytes":12288,"extents":1,"name":"system","source":"\\\\?\\E:\\pkg\\IMAGES\\system.img","sparse":false},{"allocatedBytes":8192,"expandedBytes":8192,"extents":1,"name":"vendor","source":"\\\\?\\E:\\pkg\\IMAGES\\vendor.img","sparse":false}],"slotCount":2,"totalWriteBytes":49152,"version":"10.2","virtualAb":true}}"#
        );
        let report = super_merge_report(stdout).expect("应生成报告");
        assert!(report.contains("模式：欧加散包"));
        assert!(report.contains("super_def：E:\\pkg\\META\\super_def.1.json"), "{report}");
        assert!(report.contains("块设备大小：4.00 MB"));
        assert!(report.contains("元数据槽位：2"));
        assert!(report.contains("元数据：按 super_def 现场生成"));
        assert!(report.contains("分区（2 个）"));
        assert!(report.contains("system"));
        assert!(report.contains("← system.img"));
        assert!(report.contains("预演完成（未写盘）"));
        assert!(!report.contains("已写出 super.img"));
    }

    #[test]
    fn formats_super_merge_done_report() {
        let stdout = concat!(
            r#"{"type":"superMerge","data":{"mode":"pack","definition":"E:\\pkg\\super_def.json","dryRun":false,"metadataBytes":4096,"blockDeviceBytes":8388608,"totalWriteBytes":65536,"slotCount":1,"version":"10.0","out":"E:\\pkg\\out.img","partitions":[{"name":"system","source":"system.img","allocatedBytes":4096,"expandedBytes":8192,"sparse":true}]}}"#,
            "\n",
            r#"{"type":"superMergeDone","data":{"bytes":8388608,"out":"E:\\pkg\\out.img","partitions":1}}"#
        );
        let report = super_merge_report(stdout).unwrap();
        assert!(report.contains("模式：MTK 刷机包"));
        assert!(report.contains("展开 8.00 KB"));
        assert!(report.contains("· sparse"));
        assert!(report.contains("已写出 super.img：8.00 MB"));
        assert!(!report.contains("预演完成"));
        assert!(super_merge_report(r#"{"type":"error","data":{"message":"x"}}"#).is_none());
    }
}
