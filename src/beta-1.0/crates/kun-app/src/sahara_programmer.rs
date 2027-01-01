//! Sahara 多镜像引导清单（`qsahara_device_programmer.xml`）解析。
//!
//! 高通新一代 9008 开发引导（例如用户下载的 `9008devprg` 目录）不再只给一个
//! firehose .elf，而是给一份 `sahara_config` XML + 8 个同级镜像。BootROM 在
//! Sahara 阶段按 image_id 逐个请求，主机必须按清单回发对应文件（见 C++
//! `SaharaClient::uploadFirmwareImages` / `RootGen5Wuji::parseSaharaProgrammer`）。
//!
//! 本模块只做**本地清单解析与文件核对**：
//!   · `parse` —— 从 XML 里抽出 (image_id, image_path)，拒绝路径穿越/重复 ID；
//!   · `load` —— 以 XML 所在目录为基准校验镜像文件存在且非空；
//!   · `is_programmer_xml` —— 文件选择框/目录自动发现用来认出这类清单。
//!
//! 不下载、不生成任何引导文件；镜像本体必须由用户提供。

use std::path::{Path, PathBuf};

use kun_core::{scan_start_elements, Error, Result};

/// 解析出的清单条目：`image_id` → 纯文件名。
pub type ImageRef = (u32, String);

/// 可直接交给 Sahara 多镜像上传的清单。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaharaProgrammer {
    /// `(image_id, 镜像绝对路径)`，顺序与 XML 一致。
    pub images: Vec<(u32, PathBuf)>,
    /// 引导镜像的 image_id（清单里通常是 13）；未在清单中出现时为 0。
    pub programmer_image_id: u32,
    /// 清单文件本身。
    pub xml_path: PathBuf,
}

impl SaharaProgrammer {
    /// 清单里的 image_id 列表（日志/排障用）。
    pub fn image_ids(&self) -> Vec<u32> {
        self.images.iter().map(|(id, _)| *id).collect()
    }
}

/// 这个文件是不是「Sahara 多镜像引导清单」。
///
/// 判定只看文件名：`.xml` 且名字里含 `programmer` 或 `sahara`，避免把刷机包里的
/// `rawprogram0.xml` / `patch0.xml` 误认成引导。
pub fn is_programmer_xml(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !name.ends_with(".xml") {
        return false;
    }
    name.contains("programmer") || name.contains("sahara")
}

/// 解析 `sahara_config` XML 里的 `<image image_id="…" image_path="…"/>`。
///
/// `image_path` 必须是纯文件名：不允许目录分隔符、盘符、`..`，避免引导清单把
/// 主机指向任意路径（这些文件会直接发到设备 BootROM）。
pub fn parse(xml: &str) -> Result<Vec<ImageRef>> {
    let elements = scan_start_elements(xml.as_bytes())?;
    let mut images: Vec<ImageRef> = Vec::new();
    for element in elements {
        if !element.name.eq_ignore_ascii_case("image") {
            continue;
        }
        let (Some(id_text), Some(path_text)) =
            (element.attr("image_id"), element.attr("image_path"))
        else {
            return Err(Error::invalid_input("引导清单的 image 条目缺少 image_id/image_path"));
        };
        let image_id: u32 = id_text.trim().parse().map_err(|_| {
            Error::invalid_input(format!("引导清单的 image_id 不是数字：{id_text}"))
        })?;
        let name = path_text.trim();
        if name.is_empty()
            || name.contains('/')
            || name.contains('\\')
            || name.contains(':')
            || name == "."
            || name == ".."
        {
            return Err(Error::invalid_input(format!("引导清单的 image_path 异常：{path_text}")));
        }
        if images.iter().any(|(id, _)| *id == image_id) {
            return Err(Error::invalid_input(format!("引导清单的 image_id 重复：{image_id}")));
        }
        images.push((image_id, name.to_string()));
    }
    if images.is_empty() {
        return Err(Error::invalid_input("引导清单里没有 image 条目"));
    }
    Ok(images)
}

/// 读取并校验一份引导清单：`xml_path` 所在目录 + 各 `image_path`。
///
/// 任一镜像缺失/为空/不是普通文件都直接失败 —— 发到一半才发现缺文件会让设备
/// 一直卡在 Sahara 等数据，必须先验完再开串口。
pub fn load(xml_path: &Path) -> Result<SaharaProgrammer> {
    let bytes = std::fs::read(xml_path)
        .map_err(|e| Error::io(format!("读取引导清单失败：{}（{e}）", xml_path.display())))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| Error::invalid_input("引导清单不是 UTF-8 文本"))?;
    let refs = parse(text)?;
    let base = xml_path.parent().filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let mut images = Vec::with_capacity(refs.len());
    for (image_id, name) in refs {
        let path = base.join(&name);
        let meta = std::fs::metadata(&path).map_err(|_| {
            Error::not_found(format!("引导清单里的镜像不存在：{}", path.display()))
        })?;
        if !meta.is_file() || meta.len() == 0 {
            return Err(Error::invalid_input(format!(
                "引导清单里的镜像不是有效文件：{}",
                path.display()
            )));
        }
        images.push((image_id, path));
    }
    let programmer_image_id = if images.iter().any(|(id, _)| *id == 13) { 13 } else { 0 };
    Ok(SaharaProgrammer {
        images,
        programmer_image_id,
        xml_path: xml_path.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<?xml version="1.0" ?>
<sahara_config>
	<chipset>kaanapali</chipset>
	<images>
		<image image_id="36" image_path="multi_image_qti.mbn"/>
		<image image_id="37" image_path="multi_image.mbn"/>
		<image image_id="21" image_path="xbl_sc.elf"/>
		<image image_id="60" image_path="signed_firmware_soc_view.elf"/>
		<image image_id="59" image_path="sequencer_ram.elf"/>
		<image image_id="61" image_path="tme_config.elf"/>
		<image image_id="13" image_path="prog_firehose_ddr.elf"/>
		<image image_id="38" image_path="xbl_config_devprg.elf"/>
	</images>
</sahara_config>
"#;

    #[test]
    fn parses_eight_image_devprg_manifest() {
        let images = parse(XML).expect("应解析成功");
        assert_eq!(images.len(), 8);
        assert_eq!(images[0], (36, "multi_image_qti.mbn".into()));
        assert_eq!(images[6], (13, "prog_firehose_ddr.elf".into()));
    }

    #[test]
    fn rejects_path_traversal_and_duplicate_ids() {
        let bad = XML.replace("xbl_sc.elf", "../xbl_sc.elf");
        assert!(parse(&bad).is_err(), "路径穿越必须拒绝");
        let bad = XML.replace("image_id=\"21\"", "image_id=\"36\"");
        assert!(parse(&bad).is_err(), "重复 ID 必须拒绝");
        assert!(parse("<sahara_config><images/></sahara_config>").is_err());
    }

    #[test]
    fn recognizes_only_sahara_manifest_xml() {
        assert!(is_programmer_xml(Path::new("9008devprg/qsahara_device_programmer.xml")));
        assert!(!is_programmer_xml(Path::new("firmware/rawprogram0.xml")));
        assert!(!is_programmer_xml(Path::new("prog_firehose_ddr.elf")));
    }

    #[test]
    fn load_resolves_siblings_and_requires_all_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let xml = dir.path().join("qsahara_device_programmer.xml");
        std::fs::write(&xml, XML).expect("write xml");
        assert!(load(&xml).is_err(), "镜像缺失时必须失败");

        for (_, name) in parse(XML).expect("parse") {
            std::fs::write(dir.path().join(name), b"fake").expect("write image");
        }
        let loaded = load(&xml).expect("load");
        assert_eq!(loaded.images.len(), 8);
        assert_eq!(loaded.programmer_image_id, 13);
        assert!(loaded.images.iter().all(|(_, p)| p.is_file()));
        assert_eq!(loaded.image_ids()[6], 13);
    }
}
