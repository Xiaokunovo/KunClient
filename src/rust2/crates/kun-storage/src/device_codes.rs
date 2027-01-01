//! 欧加系（OPPO / 一加 / realme）机型代号 → 市场名 对照表。
//!
//! 来源：Shawu_Tool 的 `OcdtService.DEVICE_CODE_TO_MODEL`（60 条，
//! `StringComparer.OrdinalIgnoreCase` 口径）。OCDT 生成 / OCDT 文件校验时
//! 界面要显示「这是哪台机器」；OCDT 里只存机型代号（如 `PLZ110`）。
//!
//! 注：Shawu 的 `OjsbService.XiaomiDeviceEntry`（小米设备表）是运行时从
//! `api.shawu.asia/api/xiaomi/index` 拉取的，**没有内嵌数据**，因此只移植了
//! 这份有静态表的欧加机型字典。

/// （机型代号, 市场名）。查找时大小写不敏感。
pub const OPLUS_DEVICE_CODES: [(&str, &str); 60] = [
    ("PLZ110", "一加15T"),
    ("PLQ110", "一加 ACE 6"),
    ("PLR110", "一加 ACE 6T"),
    ("PLK110", "一加15"),
    ("PLU110", "一加Turbo 6"),
    ("PLY110", "一加Turbo 6V"),
    ("PLC110", "一加ACE5至尊版"),
    ("OPD2413", "一加Pad2 Pro"),
    ("PKX110", "一加13T"),
    ("OPD2407", "一加平板"),
    ("PKR110", "一加ACE5 Pro"),
    ("PKG110", "一加ACE5"),
    ("PJZ110", "一加13"),
    ("OPD2404", "一加Pad Pro"),
    ("PJX110", "一加ACE3 Pro"),
    ("PJF110", "一加ACE3V"),
    ("PJE110", "一加ACE3"),
    ("PJD110", "一加12"),
    ("PJA110", "一加ACE2 Pro"),
    ("PHP110", "一加ACE2v"),
    ("PHK110", "一加ACE2"),
    ("PHB110", "一加11"),
    ("PGP110", "一加ACE Pro"),
    ("PGZ110", "一加ACE竞速版"),
    ("PKGM10", "一加ACE"),
    ("NE2210", "一加10Pro"),
    ("martini", "一加 9RT"),
    ("lemonades", "一加 9R"),
    ("lemonadep", "一加 9 Pro"),
    ("lemonade", "一加 9"),
    ("kebab", "一加 8T"),
    ("instantnoodlep", "一加 8 Pro"),
    ("instantnoodle", "一加 8"),
    ("hotdogg", "一加 7T Pro"),
    ("RMX3370", "真我GT Neo2"),
    ("RMX3357", "真我GT neo2T"),
    ("RMX3562", "真我GT neo3 150w"),
    ("RMX3560", "真我GT neo3 80w"),
    ("RMX3706", "真我GT neo5 150w"),
    ("RMX3708", "真我GT neo5 240w"),
    ("RMX3700", "真我GT neo5 SE"),
    ("RMX3850", "真我GT neo6 SE"),
    ("RMX3852", "真我GT neo6"),
    ("RMX3366", "真我GT大师探索版"),
    ("RMX3300", "真我GT2 Pro"),
    ("RMX3551", "真我GT2大师探索版"),
    ("RMX3310", "真我GT2"),
    ("RMX3820", "真我GT5 150w"),
    ("RMX3823", "真我GT5 240w"),
    ("RMX3888", "真我GT5 Pro"),
    ("RMX3800", "真我GT6"),
    ("RMX5090", "真我GT7 Pro竞速版"),
    ("RMX5010", "真我GT7 Pro"),
    ("RMX6688", "真我GT7"),
    ("RMX5200", "真我GT8 Pro"),
    ("RMX6699", "真我GT8"),
    ("RMX5080", "真我GT neo7 SE"),
    ("RMX5062", "真我GT neo7 Turbo"),
    ("RMX5060", "真我GT neo7"),
    ("RMX5071", "真我GT neo7X"),

];

/// 机型代号 → 市场名（大小写不敏感）。未收录返回 None。
pub fn oplus_model_name(code: &str) -> Option<&'static str> {
    let wanted = code.trim();
    if wanted.is_empty() {
        return None;
    }
    OPLUS_DEVICE_CODES
        .iter()
        .find(|(c, _)| c.eq_ignore_ascii_case(wanted))
        .map(|(_, model)| *model)
}

/// 市场名 → 机型代号（做模糊「包含」匹配，忽略大小写；返回第一个命中）。
pub fn oplus_device_code(model: &str) -> Option<&'static str> {
    let wanted = model.trim().to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    OPLUS_DEVICE_CODES
        .iter()
        .find(|(_, name)| name.to_lowercase().contains(&wanted))
        .map(|(code, _)| *code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_is_case_insensitive() {
        assert_eq!(oplus_model_name("PLZ110"), Some("一加15T"));
        assert_eq!(oplus_model_name("plz110"), Some("一加15T"));
        assert_eq!(oplus_model_name("PLK110"), Some("一加15"));
        assert_eq!(oplus_model_name("RMX3370"), Some("真我GT Neo2"));
        assert_eq!(oplus_model_name("  no-such-code  "), None);
        assert_eq!(oplus_model_name(""), None);
    }

    #[test]
    fn table_is_complete_and_unique() {
        assert_eq!(OPLUS_DEVICE_CODES.len(), 60);
        let mut codes: Vec<String> = OPLUS_DEVICE_CODES.iter().map(|(c, _)| c.to_uppercase()).collect();
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), 60, "代号不能重复");
        assert!(OPLUS_DEVICE_CODES.iter().all(|(_, m)| !m.is_empty()));
        // 代号反查：模糊匹配（「一加12」在表里是唯一命中）
        assert_eq!(oplus_device_code("一加12"), Some("PJD110"));
    }
}
