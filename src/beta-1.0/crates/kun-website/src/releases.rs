//! 发布资料（构建期嵌入）
//!
//! build.rs 会扫描 `docs/releases/`，把 `<ver>.update.txt` / `<ver>.md` 全文
//! 以 `include_str!` 嵌进编译产物，并生成 `releases_generated.rs`（路径见 OUT_DIR）。
//! 本模块只负责把它暴露成可用的类型 —— 排序（版本号倒序）与最新版本判定都在
//! build.rs 里完成，运行时零文件 IO。

include!(concat!(env!("OUT_DIR"), "/releases_generated.rs"));

pub(crate) struct ReleaseInfo {
    pub version: &'static str,
    pub date: &'static str,
    pub update: &'static str,
    pub notes_md: Option<&'static str>,
}

pub(crate) fn all() -> Vec<ReleaseInfo> {
    RELEASES
        .iter()
        .map(|e| ReleaseInfo {
            version: e.version,
            date: e.date,
            update: e.update.trim(),
            notes_md: e.notes_md,
        })
        .collect()
}

pub(crate) fn latest() -> ReleaseInfo {
    // RELEASES 按 build.rs 排好序（版本号倒序），第一条即最新
    all().into_iter().next().unwrap_or(ReleaseInfo {
        version: LATEST_VERSION,
        date: "",
        update: "",
        notes_md: None,
    })
}

pub(crate) fn count() -> usize {
    RELEASE_COUNT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releases_sorted_semver_desc() {
        let versions: Vec<[u32; 3]> = RELEASES
            .iter()
            .map(|e| {
                let mut p = e.version.split('.');
                let g = |p: &mut std::str::Split<'_, char>| p.next().unwrap().parse::<u32>().unwrap();
                [g(&mut p), g(&mut p), g(&mut p)]
            })
            .collect();
        for w in versions.windows(2) {
            assert!(w[0] >= w[1], "发布资料未按版本号倒序");
        }
    }

    #[test]
    fn latest_matches_releases_first() {
        assert_eq!(latest().version, LATEST_VERSION);
        assert_eq!(count(), RELEASES.len());
    }

    #[test]
    fn latest_update_text_nonempty() {
        // docs/releases 至少含 3.1.7 的 update.txt；build.rs 保证其在最前
        assert!(!latest().update.is_empty(), "最新版本缺少 .update.txt 内容");
    }
}
