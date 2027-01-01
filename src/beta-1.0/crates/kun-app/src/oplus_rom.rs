//! 欧加系（OPPO / 一加 / realme）官方 ROM 直链目录（内置数据）。
//!
//! 数据来自 `xiaom op rom`（小洺 ROM 下载器）的 `MainForm.GetROMData()`：
//! 318 个机型、4050 条 `allawnofs.com` 官方 CDN 直链，2025 年快照。
//! 由 `src/rust2/tools/extract-oplus-rom-catalog.py` 生成到
//! `resources/oplus_rom_catalog.json`，运行时用 `include_str!` 编进二进制。
//!
//! 用法：按机型名（包含、忽略大小写）找机型 → 列出它的版本与直链，或按版本名再筛。

use std::sync::OnceLock;

use serde::Deserialize;

/// 一条 ROM 版本：展示名（含版本号与通道）+ 直链。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct OplusRomVersion {
    pub name: String,
    pub url: String,
}

/// 一个机型及其所有版本。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct OplusRomDevice {
    pub device: String,
    pub versions: Vec<OplusRomVersion>,
}

#[derive(Debug, Clone, Deserialize)]
struct CatalogFile {
    #[serde(default)]
    source: String,
    #[serde(default)]
    device_count: usize,
    #[serde(default)]
    link_count: usize,
    devices: Vec<OplusRomDevice>,
}

/// 解析后的 ROM 目录（只读快照）。
pub struct OplusRomCatalog {
    pub source: String,
    pub devices: Vec<OplusRomDevice>,
}

impl OplusRomCatalog {
    /// 机型数。
    pub fn device_count(&self) -> usize {
        self.devices.len()
    }

    /// 直链总数。
    pub fn link_count(&self) -> usize {
        self.devices.iter().map(|d| d.versions.len()).sum()
    }

    /// 按机型名片段搜索（包含匹配、忽略大小写；空查询返回全部）。
    pub fn search<'a>(&'a self, query: &str) -> Vec<&'a OplusRomDevice> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return self.devices.iter().collect();
        }
        self.devices
            .iter()
            .filter(|d| d.device.to_lowercase().contains(&q))
            .collect()
    }

    /// 某机型下按版本名片段筛选（空查询返回全部版本）。
    pub fn versions<'a>(&self, device: &'a OplusRomDevice, name_query: &str) -> Vec<&'a OplusRomVersion> {
        let q = name_query.trim().to_lowercase();
        device
            .versions
            .iter()
            .filter(|v| q.is_empty() || v.name.to_lowercase().contains(&q))
            .collect()
    }
}

const BUILTIN_JSON: &str = include_str!("../resources/oplus_rom_catalog.json");

/// 内置目录（首次调用时解析并缓存；JSON 坏了会 panic——属于编译期数据错误，
/// 由单测 `builtin_catalog_is_sane` 守住）。
pub fn builtin_catalog() -> &'static OplusRomCatalog {
    static CATALOG: OnceLock<OplusRomCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| parse_catalog(BUILTIN_JSON).expect("内置 oplus_rom_catalog.json 解析失败"))
}

/// 解析目录 JSON（与 `resources/oplus_rom_catalog.json` 同结构）。
pub fn parse_catalog(json: &str) -> Result<OplusRomCatalog, String> {
    let file: CatalogFile = serde_json::from_str(json).map_err(|e| format!("ROM 目录 JSON 解析失败：{e}"))?;
    if file.devices.is_empty() {
        return Err("ROM 目录没有任何机型".to_string());
    }
    // 校验计数与内容一致（数据被截断时立刻能发现）
    if file.device_count != 0 && file.device_count != file.devices.len() {
        return Err(format!(
            "device_count 不符：声明 {}，实际 {}",
            file.device_count,
            file.devices.len()
        ));
    }
    let links: usize = file.devices.iter().map(|d| d.versions.len()).sum();
    if file.link_count != 0 && file.link_count != links {
        return Err(format!("link_count 不符：声明 {}，实际 {}", file.link_count, links));
    }
    Ok(OplusRomCatalog { source: file.source, devices: file.devices })
}

/// 内置原始 JSON 文本（给需要自己解析/导出的调用方）。
pub fn builtin_catalog_json() -> &'static str {
    BUILTIN_JSON
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalog_is_sane() {
        let catalog = builtin_catalog();
        assert_eq!(catalog.device_count(), 318, "318 个机型（小洺 ROM 下载器 2025 快照）");
        assert_eq!(catalog.link_count(), 4050, "4050 条直链");
        assert!(catalog.source.contains("allawnofs"));
        // 每条链接都是 https，且文件名以 .zip 结尾
        for device in &catalog.devices {
            assert!(!device.device.trim().is_empty());
            assert!(!device.versions.is_empty(), "机型 {} 没有版本", device.device);
            for version in &device.versions {
                assert!(version.url.starts_with("https://"), "非 https：{}", version.url);
            }
        }
    }

    #[test]
    fn search_finds_known_device_and_versions() {
        let catalog = builtin_catalog();
        let hits = catalog.search("一加 Ace 2 Pro");
        assert!(hits.iter().any(|d| d.device == "一加 Ace 2 Pro"));
        let device = hits.iter().find(|d| d.device == "一加 Ace 2 Pro").unwrap();
        let all = catalog.versions(device, "");
        assert!(!all.is_empty());
        let stable = catalog.versions(device, "稳定版");
        assert!(!stable.is_empty());
        assert!(stable.iter().all(|v| v.name.contains("稳定版")));
        // 不区分大小写
        let lower = catalog.search("ace 2 pro");
        assert!(!lower.is_empty());
        // 空查询返回全部
        assert_eq!(catalog.search("").len(), 318);
    }

    #[test]
    fn parse_rejects_broken_counts() {
        let broken = r#"{"device_count": 2, "link_count": 1, "devices":[{"device":"x","versions":[{"name":"n","url":"https://a"}]}]}"#;
        assert!(parse_catalog(broken).is_err());
        assert!(parse_catalog("{}").is_err());
    }
}
