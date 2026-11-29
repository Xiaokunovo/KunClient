//! BackupResume —— 移植自 `src/cpp/storage/BackupResume.cpp`（备份断点续传状态）。
//!
//! 备份大分区遇到断线/拔线/休眠时，靠 sidecar 文件（`<镜像路径>.resume`）记录
//! 已完成的扇区区间来续传。铁则：
//!   · sidecar 里带分区几何指纹（partition / lun / firstLba / sectorCount / sectorSize），
//!     几何一变就必须判定「不是同一个备份」，否则会拼出错误镜像；
//!   · 已完成区间相邻/重叠要合并，避免区间表膨胀；
//!   · 区间越界（end > sectorCount）直接丢弃，不静默计入进度；
//!   · 写 sidecar 用「临时文件 + rename」保证原子性（QSaveFile 的语义）。
//!
//! start 一律是**相对分区起点的偏移**，不是绝对 LBA。

use std::fs;
use std::path::{Path, PathBuf};

use kun_core::{Error, Result};

const FORMAT_VERSION: u64 = 1;

/// 已完成的扇区区间 [start, start+sectors)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SectorRange {
    pub start: u64,
    pub sectors: u64,
}

impl SectorRange {
    pub fn end(&self) -> u64 {
        self.start.saturating_add(self.sectors)
    }

    pub fn valid(&self) -> bool {
        self.sectors > 0 && self.end() > self.start
    }

    pub fn contains(&self, offset: u64) -> bool {
        self.valid() && offset >= self.start && offset < self.end()
    }
}

/// 分区几何指纹：任一项不同都说明目标已变，不可续传。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Geometry {
    pub partition: String,
    pub lun: u32,
    pub first_lba: u64,
    pub sector_count: u64,
    pub sector_size: u32,
}

impl Geometry {
    pub fn matches(&self, other: &Geometry) -> bool {
        self.partition == other.partition
            && self.lun == other.lun
            && self.first_lba == other.first_lba
            && self.sector_count == other.sector_count
            && self.sector_size == other.sector_size
    }

    pub fn valid(&self) -> bool {
        !self.partition.is_empty() && self.sector_count > 0 && self.sector_size > 0
    }
}

/// 一份备份任务的续传状态。
#[derive(Debug, Clone, Default)]
pub struct BackupResumeState {
    geometry: Geometry,
    ranges: Vec<SectorRange>,
}

impl BackupResumeState {
    pub fn new() -> Self {
        Self::default()
    }

    /// sidecar 路径：备份文件旁边加 .resume 后缀。
    pub fn sidecar_path(image_path: &str) -> String {
        format!("{image_path}.resume")
    }

    /// 从 sidecar 读取。文件不存在 / 损坏 / 几何不匹配一律返回 false 并清空。
    /// 返回 true 表示可以续传，此时 ranges() 是已验证的已完成区间。
    pub fn load(&mut self, sidecar_path: &Path, expected: &Geometry) -> bool {
        self.geometry = expected.clone();
        self.ranges.clear();
        if !expected.valid() {
            return false;
        }

        let Ok(raw) = fs::read(sidecar_path) else {
            return false;
        };
        if raw.is_empty() {
            return false;
        }
        let Ok(root) = serde_json::from_slice::<serde_json::Value>(&raw) else {
            return false;
        };
        let Some(root) = root.as_object() else {
            return false;
        };

        // 版本不符按「不能续传」处理，不要猜测旧格式的语义。
        if root.get("version").and_then(|v| v.as_u64()) != Some(FORMAT_VERSION) {
            return false;
        }
        let Some(geo) = root.get("geometry").and_then(|v| v.as_object()) else {
            return false;
        };
        let stored = Geometry {
            partition: geo
                .get("partition")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            lun: geo.get("lun").and_then(json_u32).unwrap_or(0),
            first_lba: geo.get("firstLba").and_then(json_u64).unwrap_or(0),
            sector_count: geo.get("sectorCount").and_then(json_u64).unwrap_or(0),
            sector_size: geo.get("sectorSize").and_then(json_u32).unwrap_or(0),
        };
        // 几何不一致 ⇒ 这不是同一个备份。
        if !stored.matches(expected) {
            return false;
        }

        if let Some(ranges) = root.get("ranges").and_then(|v| v.as_array()) {
            for item in ranges {
                let Some(object) = item.as_object() else {
                    continue;
                };
                let start = object.get("start").and_then(json_u64).unwrap_or(0);
                let sectors = object.get("sectors").and_then(json_u64).unwrap_or(0);
                let range = SectorRange { start, sectors };
                if !range.valid() {
                    continue;
                }
                // 相对偏移越界直接丢弃：sidecar 与目标分区不符或被人改过。
                if range.end() > expected.sector_count {
                    continue;
                }
                self.ranges.push(range);
            }
        }
        self.merge_ranges();
        true
    }

    /// 写入 sidecar（临时文件 + rename，掉电不会留下半个 sidecar）。
    pub fn save(&self, sidecar_path: &Path) -> Result<()> {
        let geo = serde_json::json!({
            "partition": self.geometry.partition,
            "lun": self.geometry.lun,
            "firstLba": self.geometry.first_lba,
            "sectorCount": self.geometry.sector_count,
            "sectorSize": self.geometry.sector_size,
        });
        let ranges: Vec<serde_json::Value> = self
            .ranges
            .iter()
            .map(|range| serde_json::json!({ "start": range.start, "sectors": range.sectors }))
            .collect();
        let body = serde_json::json!({
            "version": FORMAT_VERSION,
            "geometry": geo,
            "ranges": ranges,
        });
        let body = serde_json::to_vec(&body)
            .map_err(|e| Error::io(format!("写入续传记录失败：{e}")))?;

        let temp_path = temp_sidecar_path(sidecar_path);
        fs::write(&temp_path, &body).map_err(|e| {
            Error::io(format!(
                "无法写入续传记录：{}（{e}）",
                temp_path.display()
            ))
        })?;
        fs::rename(&temp_path, sidecar_path).map_err(|e| {
            // 清理临时文件，不留半拉子文件；失败原样上报。
            let _ = fs::remove_file(&temp_path);
            Error::io(format!(
                "提交续传记录失败：{}（{e}）",
                sidecar_path.display()
            ))
        })
    }

    /// 删除 sidecar（备份完成或用户放弃续传时）。
    pub fn remove(sidecar_path: &Path) -> bool {
        if !sidecar_path.exists() {
            return true;
        }
        fs::remove_file(sidecar_path).is_ok()
    }

    pub fn reset(&mut self, geometry: Geometry) {
        self.geometry = geometry;
        self.ranges.clear();
    }

    /// 标记 [offset, offset+sectors) 已完成。offset 是**相对分区起点**的扇区偏移。
    pub fn mark_completed(&mut self, offset: u64, sectors: u64) {
        let range = SectorRange { start: offset, sectors };
        if !range.valid() {
            return;
        }
        self.ranges.push(range);
        self.merge_ranges();
    }

    /// 已完成的扇区总数（区间合并后累加）。
    pub fn completed_sectors(&self) -> u64 {
        self.ranges.iter().map(|range| range.sectors).sum()
    }

    /// 下一个待读位置 —— **相对分区起点**的扇区偏移。
    /// 只有前缀连续完成时才有意义；中间有洞时返回第一个洞。
    pub fn next_pending_offset(&self) -> u64 {
        if !self.geometry.valid() {
            return 0;
        }
        let mut cursor = 0u64;
        for range in &self.ranges {
            if range.start > cursor {
                break; // 遇到第一个洞
            }
            if range.end() > cursor {
                cursor = range.end();
            }
        }
        cursor.min(self.geometry.sector_count)
    }

    /// 是否存在「中间有洞」的情况（此时不能简单地从 next_pending_offset 续到底）。
    pub fn has_gap(&self) -> bool {
        if !self.geometry.valid() || self.ranges.is_empty() {
            return false;
        }
        // 前缀之外还有已完成段 => 中间有洞
        self.completed_sectors() > self.next_pending_offset()
    }

    pub fn complete(&self) -> bool {
        if !self.geometry.valid() {
            return false;
        }
        self.completed_sectors() >= self.geometry.sector_count
    }

    pub fn geometry(&self) -> &Geometry {
        &self.geometry
    }

    pub fn ranges(&self) -> &[SectorRange] {
        &self.ranges
    }

    fn merge_ranges(&mut self) {
        if self.ranges.len() < 2 {
            return;
        }
        self.ranges.sort_by_key(|range| range.start);
        let mut merged: Vec<SectorRange> = Vec::with_capacity(self.ranges.len());
        for range in self.ranges.drain(..) {
            match merged.last_mut() {
                None => merged.push(range),
                Some(last) => {
                    // 相邻或重叠都合并：断点续传关心「覆盖到哪」，不关心分几次读。
                    if range.start <= last.end() {
                        let end = last.end().max(range.end());
                        last.sectors = end - last.start;
                    } else {
                        merged.push(range);
                    }
                }
            }
        }
        self.ranges = merged;
    }
}

fn json_u64(value: &serde_json::Value) -> Option<u64> {
    value.as_u64().or_else(|| {
        let raw = value.as_f64()?;
        if raw >= 0.0 && raw.fract() == 0.0 && raw <= u64::MAX as f64 {
            Some(raw as u64)
        } else {
            None
        }
    })
}

fn json_u32(value: &serde_json::Value) -> Option<u32> {
    json_u64(value).and_then(|v| u32::try_from(v).ok())
}

/// 临时 sidecar 路径：同目录 `.resume.tmp`（rename 保持同卷，原子替换）。
fn temp_sidecar_path(sidecar_path: &Path) -> PathBuf {
    let mut os = sidecar_path.as_os_str().to_owned();
    os.push(".tmp");
    PathBuf::from(os)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_geometry() -> Geometry {
        Geometry {
            partition: "userdata".to_string(),
            lun: 0,
            first_lba: 0,
            sector_count: 1000,
            sector_size: 4096,
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kun-storage-backup-resume-test-{}-{tag}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = temp_dir("roundtrip");
        let sidecar = dir.join("backup.img.resume");

        let mut state = BackupResumeState::new();
        state.reset(test_geometry());
        state.mark_completed(0, 100);
        state.mark_completed(100, 100); // 与前一段相邻 → 合并
        state.mark_completed(500, 100); // 中间有洞
        state.save(&sidecar).expect("写入应成功");

        let mut loaded = BackupResumeState::new();
        assert!(loaded.load(&sidecar, &test_geometry()));
        assert_eq!(loaded.completed_sectors(), 300);
        assert_eq!(loaded.ranges().len(), 2);
        assert_eq!(loaded.next_pending_offset(), 200);
        assert!(loaded.has_gap());
        assert!(!loaded.complete());

        // sidecar 内容是合法 JSON，version = 1。
        let body: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&sidecar).unwrap()).unwrap();
        assert_eq!(body["version"], 1);
        assert_eq!(body["geometry"]["partition"], "userdata");

        // 删除后不再续传。
        assert!(BackupResumeState::remove(&sidecar));
        assert!(!sidecar.exists());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn geometry_mismatch_rejects_resume() {
        let dir = temp_dir("mismatch");
        let sidecar = dir.join("backup.img.resume");

        let mut state = BackupResumeState::new();
        state.reset(test_geometry());
        state.mark_completed(0, 100);
        state.save(&sidecar).unwrap();

        let mut other = test_geometry();
        other.lun = 1; // 换了 LUN ⇒ 不是同一个备份
        let mut loaded = BackupResumeState::new();
        assert!(!loaded.load(&sidecar, &other));
        assert_eq!(loaded.completed_sectors(), 0); // 清空，不静默拼接

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn corrupt_sidecar_is_rejected() {
        let dir = temp_dir("corrupt");
        let sidecar = dir.join("backup.img.resume");
        std::fs::write(&sidecar, b"{not json").unwrap();

        let mut loaded = BackupResumeState::new();
        assert!(!loaded.load(&sidecar, &test_geometry()));

        // 版本不符也拒绝。
        std::fs::write(
            &sidecar,
            br#"{"version": 2, "geometry": {"partition": "userdata", "lun": 0, "firstLba": 0, "sectorCount": 1000, "sectorSize": 4096}, "ranges": []}"#,
        )
        .unwrap();
        assert!(!loaded.load(&sidecar, &test_geometry()));

        // 越界 range 被丢弃。
        std::fs::write(
            &sidecar,
            br#"{"version": 1, "geometry": {"partition": "userdata", "lun": 0, "firstLba": 0, "sectorCount": 1000, "sectorSize": 4096}, "ranges": [{"start": 900, "sectors": 200}, {"start": 0, "sectors": 100}]}"#,
        )
        .unwrap();
        let mut loaded = BackupResumeState::new();
        assert!(loaded.load(&sidecar, &test_geometry()));
        assert_eq!(loaded.ranges().len(), 1);
        assert_eq!(loaded.completed_sectors(), 100);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn completion_tracking_and_gap_detection() {
        let mut state = BackupResumeState::new();
        state.reset(test_geometry());
        assert_eq!(state.next_pending_offset(), 0);
        assert!(!state.has_gap());

        state.mark_completed(0, 1000); // 全部完成
        assert_eq!(state.completed_sectors(), 1000);
        assert_eq!(state.next_pending_offset(), 1000);
        assert!(!state.has_gap());
        assert!(state.complete());

        let mut gap = BackupResumeState::new();
        gap.reset(test_geometry());
        gap.mark_completed(0, 100);
        gap.mark_completed(200, 100); // 洞 [100, 200)
        assert_eq!(gap.next_pending_offset(), 100);
        assert!(gap.has_gap());
        assert!(!gap.complete());

        // 0 扇区标记被忽略。
        let mut ignored = BackupResumeState::new();
        ignored.reset(test_geometry());
        ignored.mark_completed(0, 0);
        assert_eq!(ignored.completed_sectors(), 0);
    }
}
