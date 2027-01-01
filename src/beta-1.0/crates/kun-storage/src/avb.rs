//! AVB 2.0（Android Verified Boot）vbmeta 解析与签名。
//!
//! 能力对齐 Shawu_Tool 的独立 `avb_sign_lib`（`AvbSign.cs`，纯托管实现，无 P/Invoke）：
//!   · 解析带 AVB footer 的分区镜像 / 裸 vbmeta blob：算法、回滚索引、hash 描述符、属性描述符；
//!   · 用**用户自己的 RSA 私钥**（PEM，PKCS#8 / PKCS#1 均可）生成 vbmeta：
//!     SHA256/SHA512 × RSA2048/4096/8192；
//!   · 给任意镜像追加 AVB hash footer（`add_hash_footer`，等价 `avbtool add_hash_footer`）。
//!
//! 只做「签名 / 解析」，不做 dm-verity 树（那属于 verity 镜像而不是 vbmeta）。
//! RSA 运算走 RustCrypto 的 `rsa` crate（已在工作区锁内），哈希走 `sha2`。

use rsa::pkcs1::{DecodeRsaPrivateKey, DecodeRsaPublicKey};
use rsa::pkcs8::{DecodePrivateKey, DecodePublicKey};
use rsa::traits::PublicKeyParts;
use rsa::{BigUint, Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey};
use sha2::{Digest, Sha256, Sha512};

pub const FOOTER_MAGIC: &[u8; 4] = b"AVBf";
pub const HEADER_MAGIC: &[u8; 4] = b"AVB0";
pub const HEADER_SIZE: usize = 256;
pub const FOOTER_SIZE: usize = 64;
pub const BLOCK_SIZE: usize = 4096;
const MAX_VBMETA_SIZE: u64 = 65536;
const MAX_FOOTER_SEARCH: usize = 16384;
const HASH_DESC_TAG: u64 = 2;
const PROP_DESC_TAG: u64 = 0;
const HASH_DESC_FIXED_SIZE: usize = 132;
const PROP_DESC_FIXED_SIZE: usize = 32;
const AVB_VERSION_MAJOR: u32 = 1;
const AVB_VERSION_MINOR: u32 = 3;
const AVB_VERSION_SUB: u32 = 0;

/// AVB 算法类型（`AvbAlgorithmType`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvbAlgorithm {
    None,
    Sha256Rsa2048,
    Sha256Rsa4096,
    Sha256Rsa8192,
    Sha512Rsa2048,
    Sha512Rsa4096,
    Sha512Rsa8192,
}

impl AvbAlgorithm {
    pub const ALL: [AvbAlgorithm; 7] = [
        AvbAlgorithm::None,
        AvbAlgorithm::Sha256Rsa2048,
        AvbAlgorithm::Sha256Rsa4096,
        AvbAlgorithm::Sha256Rsa8192,
        AvbAlgorithm::Sha512Rsa2048,
        AvbAlgorithm::Sha512Rsa4096,
        AvbAlgorithm::Sha512Rsa8192,
    ];

    pub fn from_type(t: u32) -> Option<Self> {
        Some(match t {
            0 => AvbAlgorithm::None,
            1 => AvbAlgorithm::Sha256Rsa2048,
            2 => AvbAlgorithm::Sha256Rsa4096,
            3 => AvbAlgorithm::Sha256Rsa8192,
            4 => AvbAlgorithm::Sha512Rsa2048,
            5 => AvbAlgorithm::Sha512Rsa4096,
            6 => AvbAlgorithm::Sha512Rsa8192,
            _ => return None,
        })
    }

    pub fn as_type(self) -> u32 {
        match self {
            AvbAlgorithm::None => 0,
            AvbAlgorithm::Sha256Rsa2048 => 1,
            AvbAlgorithm::Sha256Rsa4096 => 2,
            AvbAlgorithm::Sha256Rsa8192 => 3,
            AvbAlgorithm::Sha512Rsa2048 => 4,
            AvbAlgorithm::Sha512Rsa4096 => 5,
            AvbAlgorithm::Sha512Rsa8192 => 6,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            AvbAlgorithm::None => "NONE",
            AvbAlgorithm::Sha256Rsa2048 => "SHA256_RSA2048",
            AvbAlgorithm::Sha256Rsa4096 => "SHA256_RSA4096",
            AvbAlgorithm::Sha256Rsa8192 => "SHA256_RSA8192",
            AvbAlgorithm::Sha512Rsa2048 => "SHA512_RSA2048",
            AvbAlgorithm::Sha512Rsa4096 => "SHA512_RSA4096",
            AvbAlgorithm::Sha512Rsa8192 => "SHA512_RSA8192",
        }
    }

    /// 名字（`SHA256_RSA2048` …）→ 算法；大小写不敏感。
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.name().eq_ignore_ascii_case(name.trim()))
    }

    pub fn hash_name(self) -> &'static str {
        match self {
            AvbAlgorithm::None => "",
            AvbAlgorithm::Sha256Rsa2048 | AvbAlgorithm::Sha256Rsa4096 | AvbAlgorithm::Sha256Rsa8192 => "sha256",
            _ => "sha512",
        }
    }

    pub fn hash_len(self) -> usize {
        match self.hash_name() {
            "sha256" => 32,
            "sha512" => 64,
            _ => 0,
        }
    }

    pub fn signature_len(self) -> usize {
        match self {
            AvbAlgorithm::None => 0,
            AvbAlgorithm::Sha256Rsa2048 | AvbAlgorithm::Sha512Rsa2048 => 256,
            AvbAlgorithm::Sha256Rsa4096 | AvbAlgorithm::Sha512Rsa4096 => 512,
            AvbAlgorithm::Sha256Rsa8192 | AvbAlgorithm::Sha512Rsa8192 => 1024,
        }
    }

    /// 编码后公钥 blob 的固定长度（8 + 2 × key_bytes）。
    pub fn public_key_len(self) -> usize {
        match self {
            AvbAlgorithm::None => 0,
            AvbAlgorithm::Sha256Rsa2048 | AvbAlgorithm::Sha512Rsa2048 => 520,
            AvbAlgorithm::Sha256Rsa4096 | AvbAlgorithm::Sha512Rsa4096 => 1032,
            AvbAlgorithm::Sha256Rsa8192 | AvbAlgorithm::Sha512Rsa8192 => 2056,
        }
    }
}

pub fn lookup_algorithm_name(algorithm_type: u32) -> String {
    AvbAlgorithm::from_type(algorithm_type)
        .map(|a| a.name().to_string())
        .unwrap_or_else(|| format!("UNKNOWN({algorithm_type})"))
}

fn read_be_u32(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_be_u64(data: &[u8], at: usize) -> Option<u64> {
    data.get(at..at + 8).map(|b| {
        u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
    })
}

fn write_be_u32(buf: &mut [u8], at: usize, v: u32) {
    buf[at..at + 4].copy_from_slice(&v.to_be_bytes());
}

fn write_be_u64(buf: &mut [u8], at: usize, v: u64) {
    buf[at..at + 8].copy_from_slice(&v.to_be_bytes());
}

fn round_up(value: usize, size: usize) -> usize {
    let rem = value % size;
    if rem != 0 { value + size - rem } else { value }
}

fn round_up_u64(value: u64, size: u64) -> u64 {
    let rem = value % size;
    if rem != 0 { value + size - rem } else { value }
}

fn round_up_to_pow2(mut value: u64) -> u64 {
    if value == 0 {
        return 1;
    }
    value -= 1;
    value |= value >> 1;
    value |= value >> 2;
    value |= value >> 4;
    value |= value >> 8;
    value |= value >> 16;
    value |= value >> 32;
    value + 1
}

fn fixed_ascii(data: &[u8]) -> String {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).trim_end().to_string()
}

// ── Footer ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvbFooter {
    pub version_major: u32,
    pub version_minor: u32,
    pub original_image_size: u64,
    pub vbmeta_offset: u64,
    pub vbmeta_size: u64,
}

impl Default for AvbFooter {
    fn default() -> Self {
        Self {
            version_major: 1,
            version_minor: 0,
            original_image_size: 0,
            vbmeta_offset: 0,
            vbmeta_size: 0,
        }
    }
}

impl AvbFooter {
    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() < FOOTER_SIZE || &data[..4] != FOOTER_MAGIC {
            return None;
        }
        Some(Self {
            version_major: read_be_u32(data, 4)?,
            version_minor: read_be_u32(data, 8)?,
            original_image_size: read_be_u64(data, 12)?,
            vbmeta_offset: read_be_u64(data, 20)?,
            vbmeta_size: read_be_u64(data, 28)?,
        })
    }

    pub fn encode(&self) -> [u8; FOOTER_SIZE] {
        let mut out = [0u8; FOOTER_SIZE];
        out[..4].copy_from_slice(FOOTER_MAGIC);
        write_be_u32(&mut out, 4, self.version_major);
        write_be_u32(&mut out, 8, self.version_minor);
        write_be_u64(&mut out, 12, self.original_image_size);
        write_be_u64(&mut out, 20, self.vbmeta_offset);
        write_be_u64(&mut out, 28, self.vbmeta_size);
        out
    }

    fn is_reasonable(&self, file_size: usize) -> bool {
        if self.version_major > 2 || self.version_minor > 99 {
            return false;
        }
        let size = file_size as u64;
        if self.original_image_size > size || self.vbmeta_offset > size {
            return false;
        }
        if self.vbmeta_size == 0 || self.vbmeta_size > MAX_VBMETA_SIZE {
            return false;
        }
        self.vbmeta_offset + self.vbmeta_size <= size
    }

    /// 自文件尾向前 16 KiB 内找魔数并筛合理字段（与 `AvbSign.FindFooter` 同口径）。
    /// 返回 (footer 在文件中的偏移, footer)。
    pub fn find(data: &[u8]) -> Option<(usize, Self)> {
        if data.len() < FOOTER_SIZE {
            return None;
        }
        let start = data.len().saturating_sub(MAX_FOOTER_SEARCH);
        let mut at = data.len() - FOOTER_SIZE;
        loop {
            if data[at..at + 4] == *FOOTER_MAGIC {
                if let Some(footer) = Self::decode(&data[at..at + FOOTER_SIZE]) {
                    if footer.is_reasonable(data.len()) {
                        return Some((at, footer));
                    }
                }
            }
            if at == start {
                break;
            }
            at -= 1;
        }
        None
    }
}

// ── VBMeta Header ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VbmetaHeader {
    pub required_libavb_version_major: u32,
    pub required_libavb_version_minor: u32,
    pub auth_data_block_size: u64,
    pub aux_data_block_size: u64,
    pub algorithm_type: u32,
    pub hash_offset: u64,
    pub hash_size: u64,
    pub signature_offset: u64,
    pub signature_size: u64,
    pub public_key_offset: u64,
    pub public_key_size: u64,
    pub public_key_metadata_offset: u64,
    pub public_key_metadata_size: u64,
    pub descriptors_offset: u64,
    pub descriptors_size: u64,
    pub rollback_index: u64,
    pub flags: u32,
    pub rollback_index_location: u32,
    pub release_string: String,
}

impl Default for VbmetaHeader {
    fn default() -> Self {
        Self {
            required_libavb_version_major: 1,
            required_libavb_version_minor: 0,
            auth_data_block_size: 0,
            aux_data_block_size: 0,
            algorithm_type: 0,
            hash_offset: 0,
            hash_size: 0,
            signature_offset: 0,
            signature_size: 0,
            public_key_offset: 0,
            public_key_size: 0,
            public_key_metadata_offset: 0,
            public_key_metadata_size: 0,
            descriptors_offset: 0,
            descriptors_size: 0,
            rollback_index: 0,
            flags: 0,
            rollback_index_location: 0,
            release_string: format!("avbtool {AVB_VERSION_MAJOR}.{AVB_VERSION_MINOR}.{AVB_VERSION_SUB}"),
        }
    }
}

impl VbmetaHeader {
    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() < HEADER_SIZE || &data[..4] != HEADER_MAGIC {
            return None;
        }
        Some(Self {
            required_libavb_version_major: read_be_u32(data, 4)?,
            required_libavb_version_minor: read_be_u32(data, 8)?,
            auth_data_block_size: read_be_u64(data, 12)?,
            aux_data_block_size: read_be_u64(data, 20)?,
            algorithm_type: read_be_u32(data, 28)?,
            hash_offset: read_be_u64(data, 32)?,
            hash_size: read_be_u64(data, 40)?,
            signature_offset: read_be_u64(data, 48)?,
            signature_size: read_be_u64(data, 56)?,
            public_key_offset: read_be_u64(data, 64)?,
            public_key_size: read_be_u64(data, 72)?,
            public_key_metadata_offset: read_be_u64(data, 80)?,
            public_key_metadata_size: read_be_u64(data, 88)?,
            descriptors_offset: read_be_u64(data, 96)?,
            descriptors_size: read_be_u64(data, 104)?,
            rollback_index: read_be_u64(data, 112)?,
            flags: read_be_u32(data, 120)?,
            rollback_index_location: read_be_u32(data, 124)?,
            release_string: fixed_ascii(&data[128..176]),
        })
    }

    pub fn encode(&self) -> [u8; HEADER_SIZE] {
        let mut out = [0u8; HEADER_SIZE];
        out[..4].copy_from_slice(HEADER_MAGIC);
        write_be_u32(&mut out, 4, self.required_libavb_version_major);
        write_be_u32(&mut out, 8, self.required_libavb_version_minor);
        write_be_u64(&mut out, 12, self.auth_data_block_size);
        write_be_u64(&mut out, 20, self.aux_data_block_size);
        write_be_u32(&mut out, 28, self.algorithm_type);
        write_be_u64(&mut out, 32, self.hash_offset);
        write_be_u64(&mut out, 40, self.hash_size);
        write_be_u64(&mut out, 48, self.signature_offset);
        write_be_u64(&mut out, 56, self.signature_size);
        write_be_u64(&mut out, 64, self.public_key_offset);
        write_be_u64(&mut out, 72, self.public_key_size);
        write_be_u64(&mut out, 80, self.public_key_metadata_offset);
        write_be_u64(&mut out, 88, self.public_key_metadata_size);
        write_be_u64(&mut out, 96, self.descriptors_offset);
        write_be_u64(&mut out, 104, self.descriptors_size);
        write_be_u64(&mut out, 112, self.rollback_index);
        write_be_u32(&mut out, 120, self.flags);
        write_be_u32(&mut out, 124, self.rollback_index_location);
        let bytes = self.release_string.as_bytes();
        let count = bytes.len().min(47);
        out[128..128 + count].copy_from_slice(&bytes[..count]);
        out
    }
}

// ── 描述符 ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashDescriptor {
    pub image_size: u64,
    pub hash_algorithm: String,
    pub partition_name: String,
    pub salt: Vec<u8>,
    pub digest: Vec<u8>,
    pub flags: u32,
}

impl HashDescriptor {
    /// 解码**含 16 字节头**的完整描述符（与 `AvbSign.ParseHashDescriptor` 入参一致）。
    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() < HASH_DESC_FIXED_SIZE {
            return None;
        }
        let image_size = read_be_u64(data, 16)?;
        let hash_algorithm = fixed_ascii(data.get(24..56)?);
        let name_len = read_be_u32(data, 56)? as usize;
        let salt_len = read_be_u32(data, 60)? as usize;
        let digest_len = read_be_u32(data, 64)? as usize;
        let flags = read_be_u32(data, 68)?;
        let mut at = HASH_DESC_FIXED_SIZE;
        let partition_name = if at + name_len <= data.len() {
            let text = String::from_utf8_lossy(&data[at..at + name_len]).to_string();
            at += name_len;
            text
        } else {
            String::new()
        };
        let salt = if at + salt_len <= data.len() {
            let bytes = data[at..at + salt_len].to_vec();
            at += salt_len;
            bytes
        } else {
            Vec::new()
        };
        let digest = if at + digest_len <= data.len() {
            data[at..at + digest_len].to_vec()
        } else {
            Vec::new()
        };
        Some(Self { image_size, hash_algorithm, partition_name, salt, digest, flags })
    }

    /// 编码为完整的 hash 描述符（含 16 字节头 + 8 字节对齐补零）。
    pub fn encode(&self) -> Vec<u8> {
        let name = self.partition_name.as_bytes();
        let payload = HASH_DESC_FIXED_SIZE - 16 + name.len() + self.salt.len() + self.digest.len();
        let num_bytes = round_up(payload, 8);
        let mut out = vec![0u8; 16 + num_bytes];
        write_be_u64(&mut out, 0, HASH_DESC_TAG);
        write_be_u64(&mut out, 8, num_bytes as u64);
        write_be_u64(&mut out, 16, self.image_size);
        let alg = self.hash_algorithm.as_bytes();
        let alg_len = alg.len().min(32);
        out[24..24 + alg_len].copy_from_slice(&alg[..alg_len]);
        write_be_u32(&mut out, 56, name.len() as u32);
        write_be_u32(&mut out, 60, self.salt.len() as u32);
        write_be_u32(&mut out, 64, self.digest.len() as u32);
        write_be_u32(&mut out, 68, self.flags);
        let mut at = HASH_DESC_FIXED_SIZE;
        out[at..at + name.len()].copy_from_slice(name);
        at += name.len();
        out[at..at + self.salt.len()].copy_from_slice(&self.salt);
        at += self.salt.len();
        out[at..at + self.digest.len()].copy_from_slice(&self.digest);
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyDescriptor {
    pub key: String,
    pub value: String,
}

impl PropertyDescriptor {
    /// 解码**含 16 字节头**的完整描述符。
    pub fn decode(data: &[u8]) -> Option<Self> {
        if data.len() < PROP_DESC_FIXED_SIZE {
            return None;
        }
        let key_len = read_be_u64(data, 16)? as usize;
        let value_len = read_be_u64(data, 24)? as usize;
        let mut at = PROP_DESC_FIXED_SIZE;
        let mut key = String::new();
        if at + key_len <= data.len() {
            key = String::from_utf8_lossy(&data[at..at + key_len]).to_string();
            at += key_len + 1;
        }
        let mut value = String::new();
        if at + value_len <= data.len() {
            value = String::from_utf8_lossy(&data[at..at + value_len]).to_string();
        }
        Some(Self { key, value })
    }

    pub fn encode(&self) -> Vec<u8> {
        let key = self.key.as_bytes();
        let value = self.value.as_bytes();
        let payload = PROP_DESC_FIXED_SIZE - 16 + key.len() + value.len() + 2;
        let num_bytes = round_up(payload, 8);
        let mut out = vec![0u8; 16 + num_bytes];
        write_be_u64(&mut out, 0, PROP_DESC_TAG);
        write_be_u64(&mut out, 8, num_bytes as u64);
        write_be_u64(&mut out, 16, key.len() as u64);
        write_be_u64(&mut out, 24, value.len() as u64);
        let mut at = PROP_DESC_FIXED_SIZE;
        out[at..at + key.len()].copy_from_slice(key);
        at += key.len();
        at += 1; // key 的 NUL 终止符（缓冲区本来就是 0）
        out[at..at + value.len()].copy_from_slice(value);
        out
    }
}

fn parse_descriptors(aux: &[u8], descriptors_size: usize, info: &mut AvbImageInfo) {
    let limit = descriptors_size.min(aux.len());
    let mut i = 0usize;
    while i + 16 <= limit {
        let tag = read_be_u64(aux, i).unwrap_or(0);
        let num_bytes = read_be_u64(aux, i + 8).unwrap_or(0);
        let total = 16usize.checked_add(num_bytes as usize).unwrap_or(usize::MAX);
        if total > aux.len() - i {
            break;
        }
        let slice = &aux[i..i + total];
        match tag {
            HASH_DESC_TAG => {
                if let Some(desc) = HashDescriptor::decode(slice) {
                    info.hash_descriptors.push(desc);
                }
            }
            PROP_DESC_TAG => {
                if let Some(desc) = PropertyDescriptor::decode(slice) {
                    info.property_descriptors.push(desc);
                }
            }
            _ => {}
        }
        let advance = 16 + round_up(num_bytes as usize, 8);
        if advance == 0 {
            break;
        }
        i += advance;
    }
}

// ── 解析 ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AvbImageInfo {
    pub algorithm_name: String,
    pub rollback_index: u64,
    pub flags: u32,
    pub rollback_index_location: u32,
    pub release_string: String,
    pub original_image_size: u64,
    pub image_size: u64,
    pub hash_descriptors: Vec<HashDescriptor>,
    pub property_descriptors: Vec<PropertyDescriptor>,
}

/// 解析镜像：优先找 AVB footer；找不到则按裸 vbmeta blob（`AVB0` 开头）解析。
pub fn parse_image_info(image: &[u8]) -> Option<AvbImageInfo> {
    let Some((_, footer)) = AvbFooter::find(image) else {
        let mut info = parse_vbmeta_blob(image)?;
        info.image_size = image.len() as u64;
        return Some(info);
    };
    let mut info = AvbImageInfo {
        original_image_size: footer.original_image_size,
        image_size: image.len() as u64,
        ..Default::default()
    };
    if footer.vbmeta_size != 0 {
        let start = footer.vbmeta_offset as usize;
        let end = start.checked_add(footer.vbmeta_size as usize);
        if let Some(end) = end {
            if end <= image.len() {
                fill_from_vbmeta(&image[start..end], &mut info);
            }
        }
    }
    Some(info)
}

/// 裸 vbmeta blob（`AVB0` 开头）。
pub fn parse_vbmeta_blob(data: &[u8]) -> Option<AvbImageInfo> {
    let mut info = AvbImageInfo::default();
    if !fill_from_vbmeta(data, &mut info) {
        return None;
    }
    Some(info)
}

fn fill_from_vbmeta(data: &[u8], info: &mut AvbImageInfo) -> bool {
    let Some(header) = VbmetaHeader::decode(data) else {
        return false;
    };
    info.algorithm_name = lookup_algorithm_name(header.algorithm_type);
    info.rollback_index = header.rollback_index;
    info.flags = header.flags;
    info.rollback_index_location = header.rollback_index_location;
    info.release_string = header.release_string.clone();
    let aux_start = HEADER_SIZE.saturating_add(header.auth_data_block_size as usize);
    let aux_size = header.aux_data_block_size as usize;
    if aux_start.checked_add(aux_size).is_some_and(|end| end <= data.len()) {
        parse_descriptors(
            &data[aux_start..aux_start + aux_size],
            header.descriptors_size as usize,
            info,
        );
    }
    true
}

// ── 公钥 / 签名 ─────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvbPublicKeyInfo {
    pub num_bits: u32,
    pub modulus: Vec<u8>,
    pub rr_mod_n: Vec<u8>,
    pub n0_inv: u32,
}

impl AvbPublicKeyInfo {
    /// `num_bits(4 BE) | n0_inv(4 BE) | modulus | rr_mod_n`。
    pub fn encode(&self) -> Vec<u8> {
        let key_bytes = (self.num_bits / 8) as usize;
        let mut out = vec![0u8; 8 + key_bytes * 2];
        write_be_u32(&mut out, 0, self.num_bits);
        write_be_u32(&mut out, 4, self.n0_inv);
        out[8..8 + key_bytes].copy_from_slice(&self.modulus[..key_bytes]);
        out[8 + key_bytes..8 + key_bytes * 2].copy_from_slice(&self.rr_mod_n[..key_bytes]);
        out
    }
}

/// AVB 公钥头里的 `n0inv`：`-(n0^-1) mod 2^32`，其中 n0 = 模数的最低 32 位字
/// （modulus 是大端字节序，取最后 4 字节按大端解读 —— 与 avbtool
/// `2**32 - pow(n & 0xffffffff, -1, 2**32)` 同口径）。
/// 牛顿迭代：x ← x(2 − n0·x) mod 2^32，每轮正确位数翻倍（1→2→4→8→16→32）。
fn mod_inv32(modulus_be: &[u8]) -> u32 {
    let n = modulus_be.len();
    if n < 4 {
        return 0;
    }
    let low = u32::from_be_bytes([
        modulus_be[n - 4],
        modulus_be[n - 3],
        modulus_be[n - 2],
        modulus_be[n - 1],
    ]);
    let mut inv: u32 = 1;
    for _ in 0..5 {
        inv = inv.wrapping_mul(2u32.wrapping_sub(low.wrapping_mul(inv)));
    }
    0u32.wrapping_sub(inv)
}

fn parse_rsa_public(pem: &str) -> Result<RsaPublicKey, String> {
    RsaPublicKey::from_public_key_pem(pem)
        .or_else(|_| RsaPublicKey::from_pkcs1_pem(pem))
        .map_err(|e| format!("解析 RSA 公钥 PEM 失败：{e}"))
}

fn parse_rsa_private(pem: &str) -> Result<RsaPrivateKey, String> {
    RsaPrivateKey::from_pkcs8_pem(pem)
        .or_else(|_| RsaPrivateKey::from_pkcs1_pem(pem))
        .map_err(|e| format!("解析 RSA 私钥 PEM 失败：{e}"))
}

/// 读公钥 PEM（SPKI `PUBLIC KEY` 或 PKCS#1 `RSA PUBLIC KEY`）→ AVB 公钥结构。
pub fn read_public_key_pem(pem: &str) -> Result<AvbPublicKeyInfo, String> {
    let key = parse_rsa_public(pem)?;
    public_key_info(&key)
}

fn public_key_info(key: &RsaPublicKey) -> Result<AvbPublicKeyInfo, String> {
    let modulus_big = key.n();
    let exponent = key.e();
    if *exponent != BigUint::from(65537u32) {
        return Err(format!("仅支持 exponent=65537 的 RSA 密钥，当前 exponent={exponent}"));
    }
    let num_bits = round_up_to_pow2(modulus_big.bits() as u64) as u32;
    let key_bytes = (num_bits / 8) as usize;
    let mut modulus = modulus_big.to_bytes_be();
    if modulus.len() < key_bytes {
        let mut padded = vec![0u8; key_bytes - modulus.len()];
        padded.extend_from_slice(&modulus);
        modulus = padded;
    }
    let n0_inv = mod_inv32(&modulus);
    let r = BigUint::from(1u32) << (num_bits as usize);
    let rr = (&r * &r) % modulus_big;
    let mut rr_mod_n = rr.to_bytes_be();
    if rr_mod_n.len() < key_bytes {
        let mut padded = vec![0u8; key_bytes - rr_mod_n.len()];
        padded.extend_from_slice(&rr_mod_n);
        rr_mod_n = padded;
    }
    Ok(AvbPublicKeyInfo { num_bits, modulus, rr_mod_n, n0_inv })
}

fn rsa_sign_hash(private_key: &RsaPrivateKey, alg: AvbAlgorithm, hash: &[u8]) -> Result<Vec<u8>, String> {
    let padding = match alg.hash_name() {
        "sha256" => Pkcs1v15Sign::new::<Sha256>(),
        "sha512" => Pkcs1v15Sign::new::<Sha512>(),
        _ => return Err(format!("算法 {} 不支持签名", alg.name())),
    };
    let sig = private_key
        .sign(padding, hash)
        .map_err(|e| format!("RSA 签名失败：{e}"))?;
    if sig.len() != alg.signature_len() {
        return Err(format!(
            "签名长度不符：期望 {}，实际 {}",
            alg.signature_len(),
            sig.len()
        ));
    }
    Ok(sig)
}

/// 按算法名算哈希（`sha256` / `sha512`，可带 salt 前缀）。
pub fn compute_hash(algorithm: &str, data: &[u8], salt: &[u8]) -> Result<Vec<u8>, String> {
    match algorithm.to_ascii_lowercase().as_str() {
        "sha256" => {
            let mut hasher = Sha256::new();
            hasher.update(salt);
            hasher.update(data);
            Ok(hasher.finalize().to_vec())
        }
        "sha512" => {
            let mut hasher = Sha512::new();
            hasher.update(salt);
            hasher.update(data);
            Ok(hasher.finalize().to_vec())
        }
        other => Err(format!("不支持的哈希算法：{other}")),
    }
}

/// 用私钥 PEM 生成 vbmeta blob（header + auth + aux，按 64 字节对齐）。
#[allow(clippy::too_many_arguments)]
pub fn generate_vbmeta_blob(
    alg: AvbAlgorithm,
    private_key_pem: &str,
    descriptors: &[Vec<u8>],
    rollback_index: u64,
    flags: u32,
    rollback_index_location: u32,
    required_libavb_version_minor: u32,
    release_string: Option<&str>,
) -> Result<Vec<u8>, String> {
    let private_key = if alg == AvbAlgorithm::None {
        None
    } else {
        Some(parse_rsa_private(private_key_pem)?)
    };
    let mut descriptor_bytes: Vec<u8> = Vec::new();
    for d in descriptors {
        descriptor_bytes.extend_from_slice(d);
    }

    let public_key_blob = if alg.public_key_len() > 0 {
        let key = private_key.as_ref().expect("非 NONE 算法必有私钥");
        let blob = public_key_info(&key.to_public_key())?.encode();
        if blob.len() != alg.public_key_len() {
            return Err(format!(
                "密钥大小不匹配：期望 {}，实际 {}",
                alg.public_key_len(),
                blob.len()
            ));
        }
        blob
    } else {
        Vec::new()
    };

    let hash_len = alg.hash_len();
    let signature_len = alg.signature_len();
    let mut header = VbmetaHeader {
        required_libavb_version_minor,
        algorithm_type: alg.as_type(),
        hash_offset: 0,
        hash_size: hash_len as u64,
        signature_offset: hash_len as u64,
        signature_size: signature_len as u64,
        rollback_index,
        flags,
        rollback_index_location,
        descriptors_offset: 0,
        descriptors_size: descriptor_bytes.len() as u64,
        public_key_offset: descriptor_bytes.len() as u64,
        public_key_size: public_key_blob.len() as u64,
        public_key_metadata_offset: (descriptor_bytes.len() + public_key_blob.len()) as u64,
        public_key_metadata_size: 0,
        aux_data_block_size: round_up_u64(
            (descriptor_bytes.len() + public_key_blob.len()) as u64,
            64,
        ),
        auth_data_block_size: round_up_u64((hash_len + signature_len) as u64, 64),
        ..Default::default()
    };
    if let Some(release) = release_string {
        header.release_string = release.to_string();
    }

    let header_bytes = header.encode();
    let mut aux = vec![0u8; header.aux_data_block_size as usize];
    aux[..descriptor_bytes.len()].copy_from_slice(&descriptor_bytes);
    let pk_at = header.public_key_offset as usize;
    aux[pk_at..pk_at + public_key_blob.len()].copy_from_slice(&public_key_blob);

    let (hash, signature) = if hash_len > 0 {
        let hash = compute_hash(alg.hash_name(), &[header_bytes.as_slice(), &aux].concat(), &[])?;
        let key = private_key.as_ref().expect("非 NONE 算法必有私钥");
        let sig = rsa_sign_hash(key, alg, &hash)?;
        (hash, sig)
    } else {
        (Vec::new(), Vec::new())
    };

    let mut auth = vec![0u8; header.auth_data_block_size as usize];
    auth[..hash.len()].copy_from_slice(&hash);
    let sig_at = header.signature_offset as usize;
    auth[sig_at..sig_at + signature.len()].copy_from_slice(&signature);

    let mut out = Vec::with_capacity(HEADER_SIZE + auth.len() + aux.len());
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(&auth);
    out.extend_from_slice(&aux);
    Ok(out)
}

/// 给镜像追加 AVB hash footer（等价 `avbtool add_hash_footer`）。
#[allow(clippy::too_many_arguments)]
pub fn add_hash_footer(
    image: &[u8],
    partition_name: &str,
    hash_algorithm: &str,
    salt: &[u8],
    alg: AvbAlgorithm,
    private_key_pem: &str,
    rollback_index: u64,
    flags: u32,
    rollback_index_location: u32,
    props: &[(String, String)],
    do_not_use_ab: bool,
) -> Result<Vec<u8>, String> {
    let val = image.len() as u64;
    let trimmed: &[u8] = match AvbFooter::find(image) {
        Some((_, footer)) if footer.original_image_size < image.len() as u64 => {
            &image[..footer.original_image_size as usize]
        }
        _ => image,
    };
    let original_size = trimmed.len() as u64;
    let digest = compute_hash(hash_algorithm, trimmed, salt)?;
    let desc_flags = if do_not_use_ab { 1 } else { 0 };
    let hash_desc = HashDescriptor {
        image_size: original_size,
        hash_algorithm: hash_algorithm.to_string(),
        partition_name: partition_name.to_string(),
        salt: salt.to_vec(),
        digest,
        flags: desc_flags,
    };
    let mut descriptors = vec![hash_desc.encode()];
    for (key, value) in props {
        descriptors.push(PropertyDescriptor { key: key.clone(), value: value.clone() }.encode());
    }
    let mut required_minor = if do_not_use_ab { 1 } else { 0 };
    if rollback_index_location != 0 {
        required_minor = required_minor.max(2);
    }
    let blob = generate_vbmeta_blob(
        alg,
        private_key_pem,
        &descriptors,
        rollback_index,
        flags,
        rollback_index_location,
        required_minor,
        None,
    )?;

    let minimal = original_size + blob.len() as u64 + FOOTER_SIZE as u64;
    let total = val.max(round_up_u64(minimal, BLOCK_SIZE as u64)) as usize;
    let mut out = vec![0u8; total];
    out[..trimmed.len()].copy_from_slice(trimmed);
    let footer_at = total - FOOTER_SIZE;
    let vbmeta_at = footer_at - blob.len();
    out[vbmeta_at..footer_at].copy_from_slice(&blob);
    let footer = AvbFooter {
        original_image_size: original_size,
        vbmeta_offset: vbmeta_at as u64,
        vbmeta_size: blob.len() as u64,
        ..Default::default()
    };
    out[footer_at..].copy_from_slice(&footer.encode());
    Ok(out)
}

/// 读私钥 PEM 并按其位数推默认算法（SHA256_RSA2048/4096/8192）。
pub fn detect_key_algorithm(private_key_pem: &str) -> Result<AvbAlgorithm, String> {
    let key = parse_rsa_private(private_key_pem)?;
    let bits = round_up_to_pow2(key.n().bits() as u64) as u32;
    match bits {
        2048 => Ok(AvbAlgorithm::Sha256Rsa2048),
        4096 => Ok(AvbAlgorithm::Sha256Rsa4096),
        8192 => Ok(AvbAlgorithm::Sha256Rsa8192),
        other => Err(format!("不支持的密钥长度：{other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_PRIVATE_PEM: &str = "-----BEGIN PRIVATE KEY-----
MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQCbwNBweSWM3k75
mGhauw4WAoO0S92J/2BlKs6OpRdhGOdidkeX+3FJh3BEitsgUQXgrSLaIhmksjEM
9TCUNHNQDD7c1PZPTXyRQL9XMQYqU1zBiuTWT89cu1UfyeY7fFr/eMG89hbOxTau
Uvzh57ffRbNjncQ7ZtfDlcNXZoFyXNpoy54M/fh3qSeSOtDbZ+tokveCZCZCQPOC
2z7OnDFwkuFM5PWiCtVGvOSHnh2gA3BgkIECEvhOx6VAZanrShfZ0IPw0T2MZk9J
c5jqJQbVEgXve6/gHfOTub0u5IoaNFsLCK0B8AHUVZa53BGZ5d656U8QZw6Ihdn7
Dkt8PHxtAgMBAAECggEAAxslpeCOYolIoHWCV7DcRanCnko6k9bhFr4P2lp/COqd
nOIdvfFxdNxtiAFIqtrtdD72xMxM9WSUGQ84sizQ7lQfTJXFFbQb1FbVmgHr/rhr
3YKpoioJnosT1h0szLgcwgK2NJen+gFOCsy0UYvffTrCxuYtmCLHEcB/NwxDjAni
IoY9u+hahYQJQsTtUEsJvbR/Xlxqckel9i2LDV20xF1NzkMekU/Mrh/SV82AWEqo
sNxoIXkmjcGJj8W6Ub4FzoI73UlZpQo2Zd6GQ5OcljFH4jJzKpJNr/jYYdXQMPI5
GBuBnawJIsXc0l0vFoNZvXVRf3IphQbWVnjmiCJh5wKBgQDTBHs3BPJ+t1uXy3cF
xMwKnjGxlYcO8+8sQPx4e2oWIxCX/otlzosfq6f1m48gkGFjduJ0CJNMVIe9De5+
myAxQDp+5txgAgSiYfeGDbHn3sBlPGxwH9oL/afsvioLcyk1l4goK68qgWWxCKCu
7vbr+Nq5t6dF7TJkhRCcMOTd9wKBgQC89HtbkLTCdToz5Nl50leehpTnpjHCJfYP
jFA1IgB4KAGjX+gHuiMYDHuwG73St1BJRYbmErNpHWREWdLVGcB0gajLVpxwxjpk
fXGJGLH8thNS85yfY5xQZD7GVAbkclvOlJXkGJUP7SLLt02UJz13jW6X5U2KMaKQ
rnn6hqIvuwKBgFX3TmckudHLyyG0/0E3YlS1C9On8gSyde6WbwR6asan9FunlIye
L2lwmhViEVYX28UUqr7Qu4luKnpnkZC8i8nku6/1RzRJvi+VL6zKKX8n7UOQ8TBg
mYknBmFZO3G8sb4mhI6w9USgwJf1xthde/S4RgtA+YFwV4ZB+3lWJfcTAoGAJx25
d8AiG2tnLB0BBF4N82xK4RWfkWCIarmSVR1/2V/2ztpoz0iyQSU8ab2kcz2tqi1x
eql+aJFEE35Azgqxs6yvw8BfTF1M80agvU/WcMlEgNSbpMdbMa0+7ZGxh5NA/Cf4
S6rnGM/vdxqwPa5N5DTsIxe+EJCr5aWo7Lr4UkcCgYEAt+e+iwknGS7uH3sie4RB
f9m7H3AvW073dCAzYvUDlycolheM2bN5QGyXsS58GogcFHQ8iMAJn67bOvgYx6Ag
ZjZjoPm66r/oCMW+Yc/vS9FPl7YK6V9drvMdVl3T8yuLz89RMBLnRxxXEMCCOS51
mVFaNmp8F+fOkfLUWjB9YYo=
-----END PRIVATE KEY-----";

    const TEST_PUBLIC_PEM: &str = "-----BEGIN PUBLIC KEY-----
MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAm8DQcHkljN5O+ZhoWrsO
FgKDtEvdif9gZSrOjqUXYRjnYnZHl/txSYdwRIrbIFEF4K0i2iIZpLIxDPUwlDRz
UAw+3NT2T018kUC/VzEGKlNcwYrk1k/PXLtVH8nmO3xa/3jBvPYWzsU2rlL84ee3
30WzY53EO2bXw5XDV2aBclzaaMueDP34d6knkjrQ22fraJL3gmQmQkDzgts+zpwx
cJLhTOT1ogrVRrzkh54doANwYJCBAhL4TselQGWp60oX2dCD8NE9jGZPSXOY6iUG
1RIF73uv4B3zk7m9LuSKGjRbCwitAfAB1FWWudwRmeXeuelPEGcOiIXZ+w5LfDx8
bQIDAQAB
-----END PUBLIC KEY-----";

    #[test]
    fn public_key_blob_matches_avb_layout() {
        let info = read_public_key_pem(TEST_PUBLIC_PEM).expect("解析公钥");
        assert_eq!(info.num_bits, 2048);
        assert_eq!(info.modulus.len(), 256);
        assert_eq!(info.rr_mod_n.len(), 256);
        assert_eq!(info.encode().len(), 520, "AVB 公钥 blob 固定 520 字节");
        // n0_inv 满足 n0 * n0_inv ≡ -1 (mod 2^32)
        let n = info.modulus.len();
        let low = u32::from_be_bytes([info.modulus[n - 4], info.modulus[n - 3], info.modulus[n - 2], info.modulus[n - 1]]);
        assert_eq!(low.wrapping_mul(info.n0_inv), 0xffff_ffff, "n0_inv 必须是低 32 位字的负逆");
        assert_eq!(detect_key_algorithm(TEST_PRIVATE_PEM).unwrap(), AvbAlgorithm::Sha256Rsa2048);
    }

    #[test]
    fn generated_vbmeta_parses_and_verifies() {
        let digest = compute_hash("sha256", b"hello avb", b"salt").unwrap();
        let desc = HashDescriptor {
            image_size: 9,
            hash_algorithm: "sha256".to_string(),
            partition_name: "boot".to_string(),
            salt: b"salt".to_vec(),
            digest: digest.clone(),
            flags: 0,
        };
        let prop = PropertyDescriptor { key: "com.android.build.boot.os_version".into(), value: "15".into() };
        let blob = generate_vbmeta_blob(
            AvbAlgorithm::Sha256Rsa2048,
            TEST_PRIVATE_PEM,
            &[desc.encode(), prop.encode()],
            7,
            0,
            0,
            0,
            None,
        )
        .expect("生成 vbmeta");

        let header = VbmetaHeader::decode(&blob[..HEADER_SIZE]).expect("header");
        assert_eq!(header.algorithm_type, 1);
        assert_eq!(header.rollback_index, 7);
        assert_eq!(header.release_string, "avbtool 1.3.0");

        let info = parse_vbmeta_blob(&blob).expect("解析 vbmeta");
        assert_eq!(info.algorithm_name, "SHA256_RSA2048");
        assert_eq!(info.rollback_index, 7);
        assert_eq!(info.hash_descriptors, vec![desc]);
        assert_eq!(info.property_descriptors, vec![prop]);

        // 用公钥验证签名：hash = sha256(header || aux)
        let auth_end = HEADER_SIZE + header.auth_data_block_size as usize;
        let aux = &blob[auth_end..];
        let auth = &blob[HEADER_SIZE..auth_end];
        let hash = auth[..32].to_vec();
        let sig = &auth[header.signature_offset as usize
            ..header.signature_offset as usize + header.signature_size as usize];
        let expected = compute_hash("sha256", &[&blob[..HEADER_SIZE], aux].concat(), &[]).unwrap();
        assert_eq!(hash, expected, "auth 区里的 hash 必须等于 H(header||aux)");
        let public = parse_rsa_public(TEST_PUBLIC_PEM).unwrap();
        public
            .verify(Pkcs1v15Sign::new::<Sha256>(), &hash, sig)
            .expect("签名必须能被公钥验证通过");
    }

    #[test]
    fn add_hash_footer_roundtrip() {
        let image: Vec<u8> = (0..8192u32).map(|i| (i * 31) as u8).collect();
        let salt = b"salted-salt";
        let signed = add_hash_footer(
            &image,
            "system",
            "sha256",
            salt,
            AvbAlgorithm::Sha256Rsa2048,
            TEST_PRIVATE_PEM,
            12,
            0,
            0,
            &[("foo".into(), "bar".into())],
            false,
        )
        .expect("sign image");
        assert_eq!(signed.len() % BLOCK_SIZE, 0, "输出必须按 4096 对齐");
        assert!(signed.len() >= image.len() + 64);

        let info = parse_image_info(&signed).expect("解析带 footer 的镜像");
        assert_eq!(info.original_image_size, 8192);
        assert_eq!(info.algorithm_name, "SHA256_RSA2048");
        assert_eq!(info.rollback_index, 12);
        let hd = &info.hash_descriptors[0];
        assert_eq!(hd.partition_name, "system");
        assert_eq!(hd.hash_algorithm, "sha256");
        assert_eq!(hd.salt, salt);
        assert_eq!(hd.image_size, 8192);
        assert_eq!(hd.digest, compute_hash("sha256", &image, salt).unwrap());
        assert_eq!(info.property_descriptors[0].key, "foo");

        // 裸 vbmeta 解析（把 footer/vbmeta 之外的部分直接当 blob）
        let (_, footer) = AvbFooter::find(&signed).unwrap();
        let blob = &signed[footer.vbmeta_offset as usize
            ..(footer.vbmeta_offset + footer.vbmeta_size) as usize];
        assert!(parse_vbmeta_blob(blob).is_some());
    }

    #[test]
    fn none_algorithm_and_rejects_garbage() {
        let desc = HashDescriptor {
            image_size: 1,
            hash_algorithm: "sha256".into(),
            partition_name: "p".into(),
            salt: vec![],
            digest: vec![1, 2, 3],
            flags: 0,
        };
        let blob = generate_vbmeta_blob(
            AvbAlgorithm::None,
            "",
            &[desc.encode()],
            0,
            0,
            0,
            0,
            Some("custom release"),
        )
        .unwrap();
        let info = parse_vbmeta_blob(&blob).unwrap();
        assert_eq!(info.algorithm_name, "NONE");
        assert_eq!(info.release_string, "custom release");
        assert!(parse_vbmeta_blob(b"not avb data at all").is_none());
        assert!(parse_image_info(&vec![0u8; 8192]).is_none());
    }
}
