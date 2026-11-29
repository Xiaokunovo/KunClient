//! OcdtGenerator —— 移植自 `src/cpp/storage/OcdtGenerator.cpp`（OCDT 分区镜像生成 / 分析）。
//!
//! 镜像布局（两个平台完全一致的 TDCO 头）：
//!   0x0000  4 字节  "TDCO"      魔数
//!   0x0004  2 字节  0x0001      版本
//!   0x0006  2 字节  0x0000      保留
//!   0x0008  4 字节  0x10        配置偏移
//!   0x000C  4 字节  0x34        配置长度（52 字节）
//!   0x0010  52 字节 加密配置块
//!   0x1000  512 字节 OSIG 签名块（两块平台都有）
//!   0x2000  512 字节 OSIG 副本（**只有 128KB 平台写**）
//!
//! 镜像长度：联发科 8MB（8 * 1024 * 1024）、高通 128KB（128 * 1024）。
//! 配置块加密（key = ASCII "geyixue"，7 字节）：
//!   加密 c[i] = ROL4(p[i] ^ key[i % 7])；解密 p[i] = ROR4(c[i]) ^ key[i % 7]
//! 明文里 [0..1] / [4..5] / [8..9] 各放一遍 projId（小端 16 位）。
//!
//! 🔴 8MB 平台的 OSIG 只有「旧款联发科」（MtkWithOsig 表）才写：表外机型整块留零。
//!    传了备份镜像但长度 < 0x1200 时**同样不写**（与参考实现一致，不是笔误）。

use std::fs;
use std::path::Path;

use kun_core::{Error, Result};

pub const CONFIG_OFFSET: usize = 0x10;
pub const CONFIG_SIZE: usize = 0x34;
pub const OSIG_OFFSET: usize = 0x1000;
pub const OSIG_BACKUP_OFFSET: usize = 0x2000;
pub const OSIG_BLOCK_SIZE: usize = 0x200;
pub const OSIG_BACKUP_MIN_LENGTH: usize = 0x1200;
pub const CONFIG_TAIL_OFFSET: usize = 22;
pub const FILE_SIZE_8MB: u64 = 8 * 1024 * 1024;
pub const FILE_SIZE_128KB: u64 = 128 * 1024;

const GEYIXUE_KEY: &[u8; 7] = b"geyixue";
const GEYIXUE_KEY_LENGTH: usize = 7;
/// 空 OSIG 块里的默认 Device ID（16 字节）。
const DEFAULT_DEVICE_ID: [u8; 16] = [0x30, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

/// 机型代号 → 项目号（顺序与原表一致；分析时按顺序取首个匹配项）。
const MODEL_TABLE: &[OcdtModelEntry] = &[
    // OnePlus
    OcdtModelEntry { model: "LE2100", project_id: 20828 }, OcdtModelEntry { model: "LE2110", project_id: 19825 },
    OcdtModelEntry { model: "PGKM10", project_id: 21861 }, OcdtModelEntry { model: "PHP110", project_id: 22823 },
    OcdtModelEntry { model: "PJE110", project_id: 23801 }, OcdtModelEntry { model: "PGZ110", project_id: 22801 },
    // OPPO
    OcdtModelEntry { model: "PDEM10", project_id: 19065 }, OcdtModelEntry { model: "PDEM30", project_id: 19066 },
    OcdtModelEntry { model: "PDHM00", project_id: 19161 }, OcdtModelEntry { model: "PDPM00", project_id: 19015 },
    OcdtModelEntry { model: "PDRM00", project_id: 20135 }, OcdtModelEntry { model: "PDSM00", project_id: 20131 },
    OcdtModelEntry { model: "PDYM20", project_id: 20001 }, OcdtModelEntry { model: "PECM20", project_id: 20041 },
    OcdtModelEntry { model: "PEDM00", project_id: 20061 }, OcdtModelEntry { model: "PEFM00", project_id: 20091 },
    OcdtModelEntry { model: "PEHM00", project_id: 20121 }, OcdtModelEntry { model: "PELM00", project_id: 20151 },
    OcdtModelEntry { model: "PENM00", project_id: 20161 }, OcdtModelEntry { model: "PEQM00", project_id: 20181 },
    OcdtModelEntry { model: "PESM10", project_id: 21091 }, OcdtModelEntry { model: "PEYM00", project_id: 21061 },
    OcdtModelEntry { model: "PFCM00", project_id: 21081 }, OcdtModelEntry { model: "PFGM00", project_id: 21041 },
    OcdtModelEntry { model: "PFJM10", project_id: 21031 }, OcdtModelEntry { model: "PFTM20", project_id: 21102 },
    OcdtModelEntry { model: "PFVM10", project_id: 21037 }, OcdtModelEntry { model: "PGAM10", project_id: 21125 },
    OcdtModelEntry { model: "PGBM10", project_id: 21127 }, OcdtModelEntry { model: "PGCM10", project_id: 4256 },
    OcdtModelEntry { model: "PGFM10", project_id: 21135 }, OcdtModelEntry { model: "PGJM10", project_id: 21143 },
    OcdtModelEntry { model: "PHJ110", project_id: 22083 }, OcdtModelEntry { model: "PHM110", project_id: 22055 },
    OcdtModelEntry { model: "PJB110", project_id: 22087 }, OcdtModelEntry { model: "PJU110", project_id: 23054 },
    OcdtModelEntry { model: "PJV110", project_id: 23081 },
    // Realme
    OcdtModelEntry { model: "RMX2117", project_id: 20613 }, OcdtModelEntry { model: "RMX3031", project_id: 20615 },
    OcdtModelEntry { model: "RMX3370", project_id: 21619 }, OcdtModelEntry { model: "RMX3372", project_id: 21623 },
    OcdtModelEntry { model: "RMX3461", project_id: 21644 }, OcdtModelEntry { model: "RMX3560", project_id: 21641 },
    OcdtModelEntry { model: "RMX3610", project_id: 22604 }, OcdtModelEntry { model: "RMX3823", project_id: 23603 },
];

/// 8MB 平台里需要 OSIG 块的旧款联发科机型（OSIG Version = 0）。
const MTK_WITH_OSIG: &[(&str, i32)] = &[
    ("PDYM20", 20001), ("PECM20", 20041), ("PDSM00", 20131),
    ("PELM00", 20151), ("RMX2117", 20613),
];

/// 无法用公式生成的固定配置块（已是加密后的 52 字节）。
const SPECIAL_CONFIG_DB: &[(&str, &str)] = &[
    (
        "PGZ110",
        "67c3979696c256762fb2968757567656979687575676569796875756765697968757567656979687575676569796875756765697",
    ),
    (
        "RMX3461",
        "be1397963f125676eed2968757567656979687575676569796875756765697968757567656979687575676569796875756765697",
    ),
];

/// 机型代号 → 推荐变体。
const VARIANT_MAP: &[(&str, OcdtVariant)] = &[
    ("PGCM10", OcdtVariant::Fill02),
    ("PJU110", OcdtVariant::GeyixueFill),
    ("PJV110", OcdtVariant::GeyixueFill),
    ("PGZ110", OcdtVariant::MixedProjectId),
    ("RMX3461", OcdtVariant::MixedProjectId),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcdtPlatform {
    /// 联发科，8MB 镜像
    Mtk8Mb,
    /// 高通，128KB 镜像
    Qualcomm128Kb,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcdtVariant {
    /// 标准：只有三处 projId
    Standard,
    /// 0x02 / 0x06 / 0x0A 三个标记字节写 0x02
    Fill02,
    /// 配置块 [0x16..0x33] 用 geyixue 密钥填充
    GeyixueFill,
    /// 三处 projId 不一致，配置块取自固定配置库（PGZ110 / RMX3461）
    MixedProjectId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OcdtModelEntry {
    pub model: &'static str,
    pub project_id: i32,
}

/// 内置机型表（UI 自动补全用）。
pub fn model_table() -> &'static [OcdtModelEntry] {
    MODEL_TABLE
}

/// 机型代号 → 项目号（大小写敏感，与参考实现一致；命中返回 Some）。
pub fn try_get_project_id(model_code: &str) -> Option<i32> {
    let key = model_code.trim();
    if key.is_empty() {
        return None;
    }
    MODEL_TABLE
        .iter()
        .find(|entry| entry.model == key)
        .map(|entry| entry.project_id)
}

/// 机型代号 → 推荐变体。
pub fn recommended_variant(model_code: &str) -> OcdtVariant {
    let key = model_code.trim();
    if !key.is_empty() {
        for (model, variant) in VARIANT_MAP {
            if *model == key {
                return *variant;
            }
        }
    }
    OcdtVariant::Standard
}

/// 该项目号是否属于「旧款联发科、需要有效 OSIG」。
pub fn needs_osig_backup(project_id: i32) -> bool {
    MTK_WITH_OSIG.iter().any(|(_, id)| *id == project_id)
}

/// 平台 / 变体的字符串口径（与 UI 下拉、文件名共用）。
pub fn platform_key(platform: OcdtPlatform) -> &'static str {
    match platform {
        OcdtPlatform::Mtk8Mb => "8mb",
        OcdtPlatform::Qualcomm128Kb => "128kb",
    }
}

pub fn variant_key(variant: OcdtVariant) -> &'static str {
    match variant {
        OcdtVariant::Standard => "standard",
        OcdtVariant::Fill02 => "fill02",
        OcdtVariant::GeyixueFill => "geyixue_fill",
        OcdtVariant::MixedProjectId => "mixed_projid",
    }
}

pub fn parse_platform(text: &str) -> Option<OcdtPlatform> {
    let key = text.trim().to_lowercase();
    match key.as_str() {
        "8mb" | "mtk" => Some(OcdtPlatform::Mtk8Mb),
        "128kb" | "qc" | "qualcomm" => Some(OcdtPlatform::Qualcomm128Kb),
        _ => None,
    }
}

pub fn parse_variant(text: &str) -> Option<OcdtVariant> {
    let key = text.trim().to_lowercase();
    match key.as_str() {
        "" | "standard" => Some(OcdtVariant::Standard),
        "fill02" => Some(OcdtVariant::Fill02),
        "geyixue_fill" => Some(OcdtVariant::GeyixueFill),
        "mixed_projid" => Some(OcdtVariant::MixedProjectId),
        _ => None,
    }
}

/// 输出默认名：ocdt_{projId}_{8mb|128kb}.img
pub fn default_file_name(project_id: i32, platform: OcdtPlatform) -> String {
    format!("ocdt_{project_id}_{}.img", platform_key(platform))
}

/// geyixue 加密：c[i] = ROL4(p[i] ^ key[i % 7])。
pub fn geyixue_encrypt(plain: &[u8]) -> Vec<u8> {
    plain
        .iter()
        .enumerate()
        .map(|(i, &byte)| {
            let xored = byte ^ GEYIXUE_KEY[i % GEYIXUE_KEY_LENGTH];
            xored.rotate_left(4)
        })
        .collect()
}

/// geyixue 解密：p[i] = ROR4(c[i]) ^ key[i % 7]。
pub fn geyixue_decrypt(encrypted: &[u8]) -> Vec<u8> {
    encrypted
        .iter()
        .enumerate()
        .map(|(i, &byte)| {
            let rotated = byte.rotate_right(4);
            rotated ^ GEYIXUE_KEY[i % GEYIXUE_KEY_LENGTH]
        })
        .collect()
}

/// 该机型代号或项目号是否属于「旧款联发科、需要 OSIG」。
fn needs_osig_block(project_id: i32, model_code: &str) -> bool {
    if !model_code.is_empty() {
        if MTK_WITH_OSIG.iter().any(|(model, _)| *model == model_code) {
            return true;
        }
    }
    MTK_WITH_OSIG.iter().any(|(_, id)| *id == project_id)
}

/// 空 OSIG 块（两个平台的空块内容不同：128KB 多一份内嵌 TDCO 头副本）。
fn empty_osig_block(platform: OcdtPlatform) -> Vec<u8> {
    let mut block = vec![0u8; OSIG_BLOCK_SIZE];
    block[..4].copy_from_slice(b"OSIG");
    // Device ID 在 OSIG 块内的 0x10 处（不是块首）。
    block[0x10..0x10 + 16].copy_from_slice(&DEFAULT_DEVICE_ID);
    if platform == OcdtPlatform::Qualcomm128Kb {
        const EMBEDDED: usize = 0x50;
        block[EMBEDDED..EMBEDDED + 4].copy_from_slice(b"TDCO");
        block[EMBEDDED + 4..EMBEDDED + 8].copy_from_slice(&0x0001u32.to_le_bytes());
        block[EMBEDDED + 8..EMBEDDED + 12].copy_from_slice(&0x0010u32.to_le_bytes());
        block[EMBEDDED + 12..EMBEDDED + 16].copy_from_slice(&0x0034u32.to_le_bytes());
    }
    block
}

/// 十六进制串解码（仅用于内置的固定配置库，输入必然合法；非法字符按 0 处理）。
fn hex_to_bytes(hex: &str) -> Vec<u8> {
    let bytes = hex.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let nibble = |b: u8| -> u8 {
        match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => 0,
        }
    };
    for pair in bytes.chunks_exact(2) {
        out.push((nibble(pair[0]) << 4) | nibble(pair[1]));
    }
    out
}

fn generate_config_block(project_id: i32, variant: OcdtVariant) -> Vec<u8> {
    if variant == OcdtVariant::MixedProjectId {
        // 按 MODEL_TABLE 的原始顺序取第一个命中且存在于特殊配置库的机型。
        for entry in MODEL_TABLE {
            if entry.project_id != project_id {
                continue;
            }
            for (special_model, special_hex) in SPECIAL_CONFIG_DB {
                if *special_model == entry.model {
                    return hex_to_bytes(special_hex);
                }
            }
        }
    }

    let mut plain = vec![0u8; CONFIG_SIZE];
    let lo = (project_id & 0xFF) as u8;
    let hi = ((project_id >> 8) & 0xFF) as u8;
    plain[0] = lo;
    plain[1] = hi;
    plain[4] = lo;
    plain[5] = hi;
    plain[8] = lo;
    plain[9] = hi;

    match variant {
        OcdtVariant::Fill02 => {
            plain[2] = 0x02;
            plain[6] = 0x02;
            plain[10] = 0x02;
        }
        OcdtVariant::GeyixueFill => {
            for i in CONFIG_TAIL_OFFSET..CONFIG_SIZE {
                plain[i] = GEYIXUE_KEY[i % GEYIXUE_KEY_LENGTH];
            }
        }
        _ => {}
    }
    geyixue_encrypt(&plain)
}

/// 纯函数：按参数构造整幅镜像（不碰磁盘，便于单测）。
/// osig_backup 语义：只取 [0x1000, 0x1200) 这 512 字节；长度不足视为没有备份。
pub fn build_image(
    platform: OcdtPlatform,
    project_id: i32,
    variant: OcdtVariant,
    model_code: Option<&str>,
    osig_backup: Option<&[u8]>,
) -> Vec<u8> {
    let mtk = platform == OcdtPlatform::Mtk8Mb;
    let size = if mtk { FILE_SIZE_8MB } else { FILE_SIZE_128KB } as usize;
    let mut data = vec![0u8; size];

    // TDCO 头（两个平台完全相同）
    data[0..4].copy_from_slice(b"TDCO");
    data[4..6].copy_from_slice(&0x0001u16.to_le_bytes());
    data[6..8].copy_from_slice(&0x0000u16.to_le_bytes());
    data[8..12].copy_from_slice(&0x0010u32.to_le_bytes());
    data[12..16].copy_from_slice(&0x0034u32.to_le_bytes());

    let config = generate_config_block(project_id, variant);
    data[CONFIG_OFFSET..CONFIG_OFFSET + CONFIG_SIZE].copy_from_slice(&config);

    let model = model_code.unwrap_or("");
    if mtk {
        if needs_osig_block(project_id, model) {
            match osig_backup {
                Some(backup) if backup.len() >= OSIG_BACKUP_MIN_LENGTH => {
                    // 只搬运备份镜像 [0x1000, 0x1200) 这一段；长度不足时不写任何 OSIG。
                    data[OSIG_OFFSET..OSIG_OFFSET + OSIG_BLOCK_SIZE]
                        .copy_from_slice(&backup[OSIG_OFFSET..OSIG_OFFSET + OSIG_BLOCK_SIZE]);
                }
                Some(_) => {
                    // 长度不足：同样不写任何 OSIG（与参考实现一致，不是笔误）。
                }
                None => {
                    // 空 OSIG：Version = 0，无签名。
                    data[OSIG_OFFSET..OSIG_OFFSET + OSIG_BLOCK_SIZE]
                        .copy_from_slice(&empty_osig_block(platform));
                }
            }
        }
        return data;
    }

    // 128KB 高通：OSIG 块同时写进 0x1000 与 0x2000 两份。
    let osig_block = match osig_backup {
        Some(backup) if backup.len() >= OSIG_BACKUP_MIN_LENGTH => {
            backup[OSIG_OFFSET..OSIG_OFFSET + OSIG_BLOCK_SIZE].to_vec()
        }
        _ => empty_osig_block(platform),
    };
    data[OSIG_OFFSET..OSIG_OFFSET + OSIG_BLOCK_SIZE].copy_from_slice(&osig_block);
    data[OSIG_BACKUP_OFFSET..OSIG_BACKUP_OFFSET + OSIG_BLOCK_SIZE].copy_from_slice(&osig_block);
    data
}

/// 写文件：父目录不存在时自动创建。
pub fn generate(
    platform: OcdtPlatform,
    project_id: i32,
    variant: OcdtVariant,
    output_path: &Path,
    model_code: Option<&str>,
    osig_backup: Option<&[u8]>,
) -> Result<()> {
    if output_path.as_os_str().is_empty() {
        return Err(Error::invalid_input("输出路径不能为空。"));
    }
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() && !parent.is_dir() {
            fs::create_dir_all(parent).map_err(|e| {
                Error::io(format!("无法创建输出目录: {}（{e}）", parent.display()))
            })?;
        }
    }
    let data = build_image(platform, project_id, variant, model_code, osig_backup);
    fs::write(output_path, &data).map_err(|e| {
        Error::io(format!("无法写入文件: {}（{e}）", output_path.display()))
    })
}

fn is_blank(bytes: &[u8]) -> bool {
    let mut all_zero = true;
    let mut all_ff = true;
    for &byte in bytes {
        if byte != 0x00 {
            all_zero = false;
        }
        if byte != 0xFF {
            all_ff = false;
        }
        if !all_zero && !all_ff {
            return false;
        }
    }
    true
}

fn printable_ascii(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|&byte| {
            if (32..=126).contains(&byte) {
                byte as char
            } else {
                '.'
            }
        })
        .collect()
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn read_u16_le(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn read_u32_le(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

/// 分析已有 OCDT 镜像，返回人话报告（认不出时整份以 "[错误]" 开头）。
pub fn analyze(image_path: &Path) -> String {
    if image_path.as_os_str().is_empty() {
        return "[错误] 未指定 OCDT 镜像路径。".to_string();
    }
    if !image_path.is_file() {
        return format!("[错误] 文件不存在: {}", image_path.display());
    }
    let data = match fs::read(image_path) {
        Ok(data) => data,
        Err(e) => return format!("[错误] 读取镜像失败: {e}"),
    };

    const MAX_ANALYZE_SIZE: usize = 64 * 1024 * 1024;
    if data.len() < CONFIG_OFFSET + CONFIG_SIZE {
        return format!(
            "[错误] OCDT 镜像长度不足 0x44 字节（实际 {} 字节），无法读取 TDCO 配置。",
            data.len()
        );
    }
    if data.len() > MAX_ANALYZE_SIZE {
        return format!(
            "[错误] 所选文件超过 64MB（实际 {} 字节），不符合 OCDT 镜像特征。",
            data.len()
        );
    }

    if &data[..4] != b"TDCO" {
        return format!(
            "[错误] 无 TDCO 文件头（实际为 \"{}\"），不是有效的 OCDT 镜像。",
            printable_ascii(&data[..4])
        );
    }

    let version = read_u16_le(&data, 4);
    let data_offset = read_u32_le(&data, 8) as u64;
    let data_length = read_u32_le(&data, 12) as u64;
    let config_end = data_offset + data_length;
    if data_offset > data.len() as u64 || config_end > data.len() as u64 {
        return format!(
            "[错误] TDCO 配置偏移 0x{data_offset:x} 或长度 {data_length} 超出文件范围（共 {} 字节）。",
            data.len()
        );
    }

    let encrypted_config = &data[CONFIG_OFFSET..CONFIG_OFFSET + CONFIG_SIZE];
    let decrypted_config = geyixue_decrypt(encrypted_config);

    let project_id1 = i32::from(decrypted_config[0]) | (i32::from(decrypted_config[1]) << 8);
    let project_id2 = i32::from(decrypted_config[4]) | (i32::from(decrypted_config[5]) << 8);
    let project_id3 = i32::from(decrypted_config[8]) | (i32::from(decrypted_config[9]) << 8);

    let config_area_blank = is_blank(encrypted_config);
    let project_id_empty = config_area_blank
        || (project_id1 == 0 && project_id2 == 0 && project_id3 == 0);
    let project_ids_match = project_id1 == project_id2 && project_id1 == project_id3;

    let mut variant = OcdtVariant::Standard;
    if decrypted_config[2] == 0x02 {
        variant = OcdtVariant::Fill02;
    } else {
        let tail = &decrypted_config[CONFIG_TAIL_OFFSET..];
        let tail_non_zero = tail.iter().any(|&b| b != 0);
        if tail_non_zero && tail.len() >= GEYIXUE_KEY_LENGTH && &tail[..GEYIXUE_KEY_LENGTH] == GEYIXUE_KEY {
            variant = OcdtVariant::GeyixueFill;
        }
    }
    if !project_ids_match {
        variant = OcdtVariant::MixedProjectId;
    }

    let is_8mb = data.len() > 1024 * 1024;
    let has_osig = data.len() >= OSIG_OFFSET + OSIG_BLOCK_SIZE && &data[OSIG_OFFSET..OSIG_OFFSET + 4] == b"OSIG";
    let osig_version = if has_osig { read_u32_le(&data, OSIG_OFFSET + 4) } else { 0 };

    let file_type = if is_8mb {
        if has_osig {
            "8MB 联发科 + OSIG（旧款 2020-2021）"
        } else {
            "8MB 联发科（新款，无 OSIG）"
        }
    } else {
        "128KB 高通"
    };

    let mut report: Vec<String> = Vec::new();
    if project_id_empty {
        report.push("[错误] 项目号为空，OCDT 无效。".to_string());
    }

    report.push("================= OCDT 镜像分析报告 =================".to_string());
    report.push(format!("文件: {}", image_path.display()));
    report.push(format!(
        "大小: {} 字节 ({:.1} KB)",
        data.len(),
        data.len() as f64 / 1024.0
    ));

    report.push("[TDCO 头部]".to_string());
    report.push("  魔数: TDCO".to_string());
    report.push(format!("  版本: {version}"));
    report.push(format!("  配置偏移: 0x{data_offset:x}"));
    report.push(format!("  配置长度: {data_length}"));
    report.push(format!("  配置结束: 0x{config_end:x}"));

    report.push("[配置数据]".to_string());
    report.push(format!("  加密: {}", to_hex(encrypted_config)));
    report.push(format!("  明文: {}", to_hex(&decrypted_config)));
    report.push(format!("  项目号: [{project_id1}, {project_id2}, {project_id3}]"));
    report.push(format!(
        "  一致性: {}",
        if project_ids_match { "一致" } else { "不一致" }
    ));
    report.push(format!(
        "  空判定: {}",
        if project_id_empty { "空（全 0x00 / 全 0xFF 或项目号为 0）" } else { "非空" }
    ));
    report.push(format!("  变体: {}", variant_key(variant)));

    let mut describe: Vec<String> = Vec::new();
    describe.push(if project_ids_match {
        format!("项目号在 0x00/0x04/0x08 三处重复 ({project_id1})")
    } else {
        format!("项目号不一致 ({project_id1}, {project_id2}, {project_id3})")
    });
    let fill02_mark = decrypted_config[2] == 0x02 || decrypted_config[6] == 0x02 || decrypted_config[10] == 0x02;
    describe.push(format!("0x02 标记: {}", if fill02_mark { "有" } else { "无" }));
    let mut tail_all_zero = true;
    let mut tail_is_key = true;
    for i in CONFIG_TAIL_OFFSET..decrypted_config.len() {
        if decrypted_config[i] != 0 {
            tail_all_zero = false;
        }
        if decrypted_config[i] != GEYIXUE_KEY[i % GEYIXUE_KEY_LENGTH] {
            tail_is_key = false;
        }
    }
    describe.push(format!(
        "尾部 [0x16..0x33]: {}",
        if tail_all_zero {
            "全零".to_string()
        } else if tail_is_key {
            "geyixue 密钥填充".to_string()
        } else {
            "其它数据".to_string()
        }
    ));
    report.push(format!("  摘要: {}", describe.join("; ")));

    report.push("[文件类型]".to_string());
    report.push(format!("  {file_type}"));

    let matched_model = MODEL_TABLE
        .iter()
        .find(|entry| entry.project_id == project_id1)
        .map(|entry| entry.model);
    report.push("[匹配设备]".to_string());
    match matched_model {
        Some(model) => {
            report.push(format!("  {model} (projId={project_id1})"));
            if MTK_WITH_OSIG.iter().any(|(m, _)| *m == model) {
                report.push("  警告: 该机型属于旧款联发科设备，需要有效 OSIG 签名。".to_string());
            }
        }
        None => report.push(format!("  未收录 (projId={project_id1})")),
    }

    report.push("[OSIG 签名块]".to_string());
    if has_osig {
        let device_id = &data[OSIG_OFFSET + 0x10..OSIG_OFFSET + 0x20];
        let md5_bytes = &data[OSIG_OFFSET + 0x20..OSIG_OFFSET + 0x40];
        let mut md5_trimmed = md5_bytes;
        while md5_trimmed.last() == Some(&0) {
            md5_trimmed = &md5_trimmed[..md5_trimmed.len() - 1];
        }
        let md5_is_text = !md5_trimmed.is_empty()
            && md5_trimmed.iter().all(|&b| (32..=126).contains(&b));

        let tdco_copy = &data[OSIG_OFFSET + 0x40..OSIG_OFFSET + 0x40 + CONFIG_SIZE];
        let has_tdco_copy = tdco_copy.iter().any(|&b| b != 0);

        let signature = &data[OSIG_OFFSET + 0x100..OSIG_OFFSET + 0x200];
        let has_rsa_signature = signature.iter().any(|&b| b != 0);

        let has_backup_osig = data.len() >= OSIG_BACKUP_OFFSET + OSIG_BLOCK_SIZE
            && &data[OSIG_BACKUP_OFFSET..OSIG_BACKUP_OFFSET + 4] == b"OSIG";

        report.push(format!("  位置: 0x{OSIG_OFFSET:x}"));
        report.push(format!("  OSIG版本: {osig_version}"));
        report.push(format!("  Device ID: {}", to_hex(device_id)));
        report.push(format!(
            "  OSIG MD5: {}",
            if md5_is_text {
                String::from_utf8_lossy(md5_trimmed).into_owned()
            } else {
                to_hex(md5_bytes)
            }
        ));
        report.push(format!(
            "  TDCO副本: {}",
            if has_tdco_copy {
                format!("存在 ({})", to_hex(tdco_copy))
            } else {
                "全零".to_string()
            }
        ));
        report.push(format!(
            "  RSA签名: {}",
            if has_rsa_signature {
                format!("存在（256 字节，前 16 字节 {}）", to_hex(&signature[..16]))
            } else {
                "不存在（全零）".to_string()
            }
        ));
        report.push(format!(
            "  备份OSIG: {}",
            if has_backup_osig {
                format!("存在 (0x{OSIG_BACKUP_OFFSET:x})")
            } else {
                "不存在".to_string()
            }
        ));
    } else {
        report.push("  OSIG版本: 无".to_string());
        report.push(format!(
            "  说明: 0x{OSIG_OFFSET:x} 处没有 \"OSIG\" 魔数，该镜像不含 OSIG 块。"
        ));
    }

    report.push("[检测结果]".to_string());
    report.push(if project_id_empty {
        "  项目号为空，OCDT 无效。".to_string()
    } else {
        "  项目号非空，OCDT 有效。".to_string()
    });

    report.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geyixue_roundtrip() {
        let plain: Vec<u8> = (0u8..52).collect();
        let encrypted = geyixue_encrypt(&plain);
        assert_ne!(encrypted, plain);
        assert_eq!(geyixue_decrypt(&encrypted), plain);
    }

    #[test]
    fn build_128kb_image_layout_and_sign() {
        let data = build_image(OcdtPlatform::Qualcomm128Kb, 21644, OcdtVariant::Standard, None, None);
        assert_eq!(data.len(), 128 * 1024);
        assert_eq!(&data[..4], b"TDCO");
        assert_eq!(read_u16_le(&data, 4), 0x0001);
        assert_eq!(read_u32_le(&data, 8), 0x10);
        assert_eq!(read_u32_le(&data, 12), 0x34);
        // 两份 OSIG 副本都存在。
        assert_eq!(&data[OSIG_OFFSET..OSIG_OFFSET + 4], b"OSIG");
        assert_eq!(&data[OSIG_BACKUP_OFFSET..OSIG_BACKUP_OFFSET + 4], b"OSIG");

        // 配置块解出来三处 projId = 21644 = 0x548C。
        let decrypted = geyixue_decrypt(&data[CONFIG_OFFSET..CONFIG_OFFSET + CONFIG_SIZE]);
        assert_eq!(read_u16_le(&decrypted, 0), 21644);
        assert_eq!(read_u16_le(&decrypted, 4), 21644);
        assert_eq!(read_u16_le(&decrypted, 8), 21644);
    }

    #[test]
    fn build_8mb_mtk_image_respects_osig_table() {
        // 旧款表外机型（比如 20828 LE2100）：0x1000 整块留零。
        let data = build_image(OcdtPlatform::Mtk8Mb, 20828, OcdtVariant::Standard, None, None);
        assert_eq!(data.len(), 8 * 1024 * 1024);
        assert_eq!(&data[OSIG_OFFSET..OSIG_OFFSET + 4], &[0u8; 4]);

        // 旧款表内机型 PDYM20（20001）且未传备份：写空 OSIG 块。
        let data = build_image(OcdtPlatform::Mtk8Mb, 20001, OcdtVariant::Standard, Some("PDYM20"), None);
        assert_eq!(&data[OSIG_OFFSET..OSIG_OFFSET + 4], b"OSIG");

        // 传了备份但长度 < 0x1200：同样不写 OSIG（不是笔误）。
        let short_backup = vec![0xFFu8; 0x1000];
        let data = build_image(OcdtPlatform::Mtk8Mb, 20001, OcdtVariant::Standard, Some("PDYM20"), Some(&short_backup));
        assert_eq!(&data[OSIG_OFFSET..OSIG_OFFSET + 4], &[0u8; 4]);

        // 足够长的备份：搬运 [0x1000, 0x1200)。
        let mut backup = vec![0u8; 0x1200];
        backup[OSIG_OFFSET..OSIG_OFFSET + 4].copy_from_slice(b"OSIG");
        backup[OSIG_OFFSET + 4..OSIG_OFFSET + 8].copy_from_slice(&0xDEADu32.to_le_bytes());
        let data = build_image(OcdtPlatform::Mtk8Mb, 20001, OcdtVariant::Standard, Some("PDYM20"), Some(&backup));
        assert_eq!(&data[OSIG_OFFSET..OSIG_OFFSET + 4], b"OSIG");
        assert_eq!(read_u32_le(&data, OSIG_OFFSET + 4), 0xDEAD);
    }

    #[test]
    fn variants_and_models() {
        assert_eq!(try_get_project_id("PGCM10"), Some(4256));
        assert_eq!(try_get_project_id("unknown"), None);
        assert_eq!(recommended_variant("PGCM10"), OcdtVariant::Fill02);
        assert_eq!(recommended_variant("PJU110"), OcdtVariant::GeyixueFill);
        assert_eq!(recommended_variant("RMX3461"), OcdtVariant::MixedProjectId);
        assert_eq!(recommended_variant("LE2100"), OcdtVariant::Standard);
        assert!(needs_osig_backup(20001));
        assert!(!needs_osig_backup(20828));
        assert_eq!(variant_key(OcdtVariant::GeyixueFill), "geyixue_fill");
        assert_eq!(parse_variant("mixed_projid"), Some(OcdtVariant::MixedProjectId));
        assert_eq!(parse_platform("qc"), Some(OcdtPlatform::Qualcomm128Kb));
        assert_eq!(parse_platform("8mb"), Some(OcdtPlatform::Mtk8Mb));
        assert_eq!(parse_platform("nope"), None);
        assert_eq!(default_file_name(21644, OcdtPlatform::Qualcomm128Kb), "ocdt_21644_128kb.img");
        // 特殊配置库：PGZ110 → MixedProjectId 变体走固定块。
        let data = build_image(OcdtPlatform::Qualcomm128Kb, 22801, OcdtVariant::MixedProjectId, Some("PGZ110"), None);
        assert_eq!(&data[..4], b"TDCO");
    }

    #[test]
    fn analyze_generated_image_and_bad_file() {
        let dir = std::env::temp_dir().join(format!(
            "kun-storage-ocdt-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        let out = dir.join("ocdt_21644_128kb.img");
        generate(OcdtPlatform::Qualcomm128Kb, 21644, OcdtVariant::Standard, &out, None, None)
            .expect("生成应成功");
        let report = analyze(&out);
        assert!(report.contains("OCDT 镜像分析报告"));
        assert!(report.contains("128KB 高通"));
        assert!(report.contains("21644"));
        assert!(report.contains("项目号非空，OCDT 有效。"));

        let bad = dir.join("not-ocdt.img");
        std::fs::write(&bad, b"NOTCO").unwrap();
        assert!(analyze(&bad).starts_with("[错误]"));
        assert!(analyze(&dir.join("missing.img")).starts_with("[错误]"));

        std::fs::remove_dir_all(&dir).ok();
    }
}
