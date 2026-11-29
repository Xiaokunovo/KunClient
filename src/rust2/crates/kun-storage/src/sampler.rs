//! PartitionSampler —— 移植自 `src/cpp/storage/PartitionSampler.cpp`（采样校验计划）。
//!
//! 刷写后整盘回读校验代价太大；写入错误大多集中在分区首部 / 尾部 / 分片边界，
//! 采样几秒给出「像不像写对了」。注意：采样**不能证明整盘正确**。

/// 每个采样点读多少扇区（4 扇区足以盖住块边界错位）。
const PROBE_SECTORS: u64 = 4;
/// 分片边界最多取几个点：片数可能上万，全取等于整盘校验。
const MAX_BOUNDARY_PROBES: u64 = 4;

/// 单个采样点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// 相对分区起点的扇区偏移。
    pub offset: u64,
    /// 采样扇区数（连续）。
    pub sectors: u64,
    /// 为什么选这个点（写进日志，让用户知道校验覆盖了什么）。
    pub reason: String,
}

fn clamp_offset(offset: u64, sector_count: u64, sectors: u64) -> u64 {
    if sector_count == 0 {
        return 0;
    }
    if sectors >= sector_count {
        return 0;
    }
    offset.min(sector_count - sectors)
}

/// 构造采样计划（deterministic：固定 seed 可复现）。
/// @param sector_count  分区总扇区数
/// @param slice_sectors 刷写分片长度（用于在片边界取样；0 = 不取边界）
/// @param random_probes 额外随机采样点数量（0 = 只取首尾与边界）
/// @param seed          随机种子（测试用固定种子）
pub fn plan(sector_count: u64, slice_sectors: u64, random_probes: u32, seed: u32) -> Vec<Probe> {
    let mut probes = Vec::new();
    if sector_count == 0 {
        return probes;
    }

    let width = PROBE_SECTORS.min(sector_count);

    // 首部：GPT 头 / 超级块 / 稀疏镜像第一段都在这里。
    probes.push(Probe { offset: 0, sectors: width, reason: "分区首部".to_string() });
    // 尾部：镜像补齐区与越界写入的经典位置。
    probes.push(Probe {
        offset: clamp_offset(sector_count - width, sector_count, width),
        sectors: width,
        reason: "分区尾部".to_string(),
    });

    // 分片边界。
    if slice_sectors > 0 && slice_sectors < sector_count {
        let boundaries = sector_count / slice_sectors;
        if boundaries > 0 {
            // 均匀取最多 MAX_BOUNDARY_PROBES 个边界，而不是全取。
            let stride = (boundaries / MAX_BOUNDARY_PROBES).max(1);
            let mut taken = 0u64;
            let mut index = 1u64;
            while index <= boundaries && taken < MAX_BOUNDARY_PROBES {
                let offset = index * slice_sectors;
                if offset >= sector_count {
                    break;
                }
                probes.push(Probe {
                    offset: clamp_offset(offset, sector_count, width),
                    sectors: width,
                    reason: format!("分片边界 #{index}"),
                });
                taken += 1;
                index += stride;
            }
        }
    }

    // 随机点：xorshift32，不依赖标准库随机源，可复现。
    if random_probes > 0 && sector_count > width {
        let mut state = if seed != 0 { seed } else { 0x9E3779B9 };
        for i in 0..random_probes {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let offset = u64::from(state) % (sector_count - width + 1);
            probes.push(Probe {
                offset,
                sectors: width,
                reason: format!("随机采样 #{}", i + 1),
            });
        }
    }

    coalesce(&probes, sector_count)
}

/// 把采样计划压成实际要读的扇区区间（相邻/重叠合并，减少往返）。
/// 返回的每段都是相对分区起点的偏移。
pub fn coalesce(probes: &[Probe], sector_count: u64) -> Vec<Probe> {
    let mut sorted: Vec<&Probe> = probes
        .iter()
        .filter(|p| p.sectors > 0 && p.offset < sector_count)
        .collect();
    sorted.sort_by_key(|probe| probe.offset);

    let mut merged: Vec<Probe> = Vec::with_capacity(sorted.len());
    for probe in sorted {
        let end = (probe.offset + probe.sectors).min(sector_count);
        match merged.last_mut() {
            None => merged.push(Probe {
                offset: probe.offset,
                sectors: end - probe.offset,
                reason: probe.reason.clone(),
            }),
            Some(last) => {
                let last_end = last.offset + last.sectors;
                // 相邻或重叠就并成一段：减少往返，且读连续区更快。
                if probe.offset <= last_end {
                    if end > last_end {
                        last.sectors = end - last.offset;
                    }
                } else {
                    merged.push(Probe {
                        offset: probe.offset,
                        sectors: end - probe.offset,
                        reason: probe.reason.clone(),
                    });
                }
            }
        }
    }
    merged
}

/// 采样点覆盖的扇区总数（用于报告「本次校验覆盖了多少比例」）。
pub fn covered_sectors(probes: &[Probe]) -> u64 {
    probes.iter().map(|probe| probe.sectors).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_covers_head_and_tail() {
        let probes = plan(1000, 0, 0, 0);
        assert_eq!(probes[0].offset, 0);
        assert_eq!(probes[0].reason, "分区首部");
        let last = probes.last().unwrap();
        assert_eq!(last.offset + last.sectors, 1000);

        // 边界：分片长度 128，扇区数 1000 → 取 #1/#3/#5/#7 采样点（均匀分布）。
        let probes = plan(1000, 128, 0, 0);
        assert!(probes.iter().any(|p| p.reason.starts_with("分片边界")));
        assert!(probes.iter().any(|p| p.reason == "分区尾部"));

        // 随机点可复现：同种子两次结果一致。
        let a = plan(10_000, 0, 3, 42);
        let b = plan(10_000, 0, 3, 42);
        assert_eq!(a, b);
        assert!(a.iter().filter(|p| p.reason.starts_with("随机采样")).count() >= 2);

        // 全部探针都落在 [0, sector_count) 内。
        for probe in plan(128, 32, 3, 7) {
            assert!(probe.offset + probe.sectors <= 128);
        }
    }

    #[test]
    fn coalesce_merges_overlapping_and_drops_out_of_range() {
        let probes = vec![
            Probe { offset: 8, sectors: 4, reason: "b".to_string() },
            Probe { offset: 0, sectors: 4, reason: "a".to_string() },
            Probe { offset: 2, sectors: 3, reason: "c".to_string() }, // 与 a 重叠 → 合并 [0,5)
            Probe { offset: 4, sectors: 4, reason: "d".to_string() }, // 与合并段相邻 → 并入 [0,8)
            Probe { offset: 10, sectors: 2, reason: "e".to_string() },
            Probe { offset: 500, sectors: 2, reason: "out".to_string() }, // 超出 sector_count → 丢弃
            Probe { offset: 12, sectors: 0, reason: "zero".to_string() }, // 0 扇区 → 丢弃
        ];
        let merged = coalesce(&probes, 100);
        // a∪c∪d∪b∪e 全部连成一段 [0, 12)；out/zero 被丢弃。
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].offset, 0);
        assert_eq!(merged[0].sectors, 12);
    }

    #[test]
    fn covered_sectors_sums() {
        let probes = vec![
            Probe { offset: 0, sectors: 4, reason: "a".to_string() },
            Probe { offset: 100, sectors: 8, reason: "b".to_string() },
        ];
        assert_eq!(covered_sectors(&probes), 12);
    }

    #[test]
    fn empty_partition_yields_no_probes() {
        assert!(plan(0, 128, 3, 1).is_empty());
    }
}
