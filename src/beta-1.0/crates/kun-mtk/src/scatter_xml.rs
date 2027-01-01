//! MTK scatter → 高通 rawprogram.xml 转换（死机救砖 / Easy JTAG 类工具用）。
//!
//! 逻辑来自 `scatter 转xml` 工具（`scatter_to_xml.py`，Yogesh Joshi）：
//! 按 scatter 顺序把每个带文件名的分区写成一条
//! `<program filename="…" label="…" num_partition_sectors="…" physical_partition_number="0" start_sector="…"/>`，
//! 扇区换算固定 512 字节/扇区，偏移取 `linear_start_addr`（与 scatter 的
//! `physical_start_addr` 同值；少数包只有其一，这里按 0 优先回退）。
//!
//! 只生成文本，不写设备。输出与 ElementTree 的写法逐字节对齐（单引号 XML 声明、
//! 属性按 filename → label → num_partition_sectors → physical_partition_number → start_sector 的顺序）。

use std::path::Path;

use crate::types::ScatterInfo;

/// 换算用扇区大小（与参考工具一致，固定 512）。
pub const XML_SECTOR_SIZE: u64 = 512;

fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// 单个分区在 XML 里的偏移（字节）。优先 `linear_start_addr`，为 0 时回退 `start_address`。
pub fn partition_offset_bytes(partition: &crate::types::ScatterPartition) -> u64 {
    if partition.linear_start_addr != 0 {
        partition.linear_start_addr
    } else {
        partition.start_address
    }
}

/// 把已经解析好的 scatter 转成 rawprogram.xml 文本。返回 (xml, 写入的分区条数)。
pub fn scatter_to_rawprogram_xml(info: &ScatterInfo) -> (String, usize) {
    let mut xml = String::from("<?xml version='1.0' encoding='utf-8'?>\n<data>\n");
    let mut count = 0usize;
    for partition in &info.partitions {
        if partition.file_name.trim().is_empty() {
            continue;
        }
        let start_sector = partition_offset_bytes(partition) / XML_SECTOR_SIZE;
        let num_sectors = partition.size / XML_SECTOR_SIZE;
        xml.push_str(&format!(
            "  <program filename=\"{}\" label=\"{}\" num_partition_sectors=\"{}\" physical_partition_number=\"0\" start_sector=\"{}\" />\n",
            xml_escape(partition.file_name.trim()),
            xml_escape(partition.name.trim()),
            num_sectors,
            start_sector,
        ));
        count += 1;
    }
    xml.push_str("</data>\n");
    (xml, count)
}

/// 读 scatter 文件（经典 .txt 或 v6 XML 自动识别）并写出 rawprogram.xml。
/// 返回写入的分区条数。
pub fn convert_scatter_file(scatter_path: &Path, out_path: &Path) -> Result<usize, String> {
    let info = crate::scatter::parse_file(scatter_path);
    if !info.valid {
        return Err(if info.error_message.is_empty() {
            "scatter 解析失败".to_string()
        } else {
            info.error_message.clone()
        });
    }
    let (xml, count) = scatter_to_rawprogram_xml(&info);
    std::fs::write(out_path, xml.as_bytes())
        .map_err(|e| format!("写入 {} 失败：{e}", out_path.display()))?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ScatterInfo, ScatterPartition, StorageType};

    fn sample() -> ScatterInfo {
        let mk = |name: &str, file: &str, addr: u64, linear: u64, size: u64| ScatterPartition {
            name: name.to_string(),
            file_name: file.to_string(),
            start_address: addr,
            linear_start_addr: linear,
            size,
            storage: StorageType::Emmc,
            ..Default::default()
        };
        ScatterInfo {
            valid: true,
            partitions: vec![
                mk("preloader", "", 0, 0, 0x40000), // 无文件名：不写入
                mk("boot", "boot.img", 0x8000, 0x8000, 0x2000_0000),
                mk("system", "system.img", 0x2080_0000, 0x2080_0000, 0x4000_0000),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn converts_offsets_and_sizes_to_512_sectors() {
        let (xml, count) = scatter_to_rawprogram_xml(&sample());
        assert_eq!(count, 2, "preloader 没有文件名，不写入");
        assert!(xml.starts_with("<?xml version='1.0' encoding='utf-8'?>\n<data>\n"));
        assert!(xml.contains(
            r#"<program filename="boot.img" label="boot" num_partition_sectors="1048576" physical_partition_number="0" start_sector="64" />"#
        ));
        // 0x20800000 / 512 = 0x104000 = 1064960；0x40000000 / 512 = 0x200000 = 2097152
        assert!(xml.contains(
            r#"label="system" num_partition_sectors="2097152" physical_partition_number="0" start_sector="1064960""#
        ));
        assert!(!xml.contains("preloader"), "空文件名分区必须跳过");
        assert!(xml.ends_with("</data>\n"));
    }

    #[test]
    fn falls_back_to_start_address_when_linear_is_zero() {
        let info = ScatterInfo {
            valid: true,
            partitions: vec![ScatterPartition {
                name: "vbmeta".into(),
                file_name: "vbmeta.img".into(),
                start_address: 0x4000,
                linear_start_addr: 0,
                size: 0x2000,
                ..Default::default()
            }],
            ..Default::default()
        };
        let (xml, _) = scatter_to_rawprogram_xml(&info);
        assert!(xml.contains(r#"start_sector="32""#));
        assert!(xml.contains(r#"num_partition_sectors="16""#));
    }

    #[test]
    fn escapes_xml_special_characters() {
        let info = ScatterInfo {
            valid: true,
            partitions: vec![ScatterPartition {
                name: "a&b".into(),
                file_name: "x\"y.img".into(),
                linear_start_addr: 1024,
                size: 512,
                ..Default::default()
            }],
            ..Default::default()
        };
        let (xml, _) = scatter_to_rawprogram_xml(&info);
        assert!(xml.contains("label=\"a&amp;b\""));
        assert!(xml.contains("filename=\"x&quot;y.img\""));
    }
}
