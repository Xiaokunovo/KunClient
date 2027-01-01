//! OFP 解密 —— OPPO / OnePlus MTK 官方固件包的真实解密。
//!
//! 移植自 `MTK9400-Pro/app/v2/ofp.py`（该文件本身注明算法来自
//! [bkerler/oppo_decrypt](https://github.com/bkerler/oppo_decrypt) 的
//! `ofp_mtk_decrypt.py`，MIT License）。
//!
//! # 文件结构
//!
//! ```text
//! [0, 16)                     加密的包头首块（CFB 解密后前 3 字节是 "MMM"）
//! [0, …)                      数据区：若干条目，按条目表里的 start/length 定位
//! [size-0x6C-N*0x60, size-0x6C)  条目表（N 条，每条 0x60 字节，整体被 shuffle 混淆）
//! [size-0x6C, size)           包头（0x6C 字节，同样被 shuffle 混淆）
//! ```
//!
//! # 两道混淆
//!
//! · `shuffle`：逐字节与密钥循环异或后做半字节交换 —— 包头与条目表用它；
//! · `shuffle2`：先异或再交换，只用于从混淆密钥推出 AES key/IV。
//!
//! # 密钥
//!
//! 包里没有密钥 id，只能拿内置密钥表逐个试：用候选 key/IV 对首块做 CFB 解密，
//! 前 3 字节等于 `MMM` 就是对的。
//!
//! # 条目
//!
//! 每条 `[start, length, encLength]`：前 `encLength` 字节是 AES-CFB 密文，
//! 剩下的 `length - encLength` 是明文原样拷贝。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use aes::cipher::{BlockEncrypt, KeyInit};
use aes::Aes128;
use kun_core::bytes::{read_le_u32, read_le_u64};
use kun_core::{Error, Result};

/// 展开总量上限：64 GiB。
pub const MAX_OUTPUT_BYTES: u64 = 64 * 1024 * 1024 * 1024;

/// 包头长度。
const HEADER_LEN: usize = 0x6C;
/// 条目表单条长度。
const ENTRY_LEN: usize = 0x60;
/// 包头混淆密钥。
const HEADER_KEY: &[u8] = b"geyixue";
/// 明文搬运的块大小。
const COPY_CHUNK: u64 = 0x20_0000;

// ── MD5（RFC 1321）────────────────────────────────────────────────────────
//
// 只用一次（推 AES key/IV），不值得为它引入一个依赖；实现直接照 RFC 写。

const MD5_S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

const MD5_K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

const MD5_INIT: [u32; 4] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];

/// 处理一个 64 字节块并更新状态（RFC 1321 主循环）。
fn md5_block(state: &mut [u32; 4], chunk: &[u8]) {
    let mut m = [0u32; 16];
    for (index, slot) in m.iter_mut().enumerate() {
        *slot = read_le_u32(chunk, index * 4).expect("块内偏移有效");
    }
    let [mut a, mut b, mut c, mut d] = *state;
    for i in 0..64 {
        let (f, g) = match i / 16 {
            0 => ((b & c) | (!b & d), i),
            1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
            2 => (b ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (b | !d), (7 * i) % 16),
        };
        let tmp = d;
        d = c;
        c = b;
        let sum = a
            .wrapping_add(f)
            .wrapping_add(MD5_K[i])
            .wrapping_add(m[g]);
        b = b.wrapping_add(sum.rotate_left(MD5_S[i]));
        a = tmp;
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
}

fn md5_digest(state: [u32; 4]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for (index, word) in state.iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// 计算 MD5，返回 16 字节摘要。
pub fn md5(data: &[u8]) -> [u8; 16] {
    let mut state = MD5_INIT;

    // 填充：0x80 后补零到 56 mod 64，末尾 8 字节是 bit 长度（小端）。
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_le_bytes());

    for chunk in padded.chunks_exact(64) {
        md5_block(&mut state, chunk);
    }
    md5_digest(state)
}

/// 流式计算文件 MD5（大固件文件不整读入内存）。
pub fn md5_file(path: &Path) -> std::io::Result<[u8; 16]> {
    let mut file = File::open(path)?;
    let mut state = MD5_INIT;
    let mut buf = [0u8; 64];
    let mut filled = 0usize;
    let mut total: u64 = 0;
    loop {
        let n = file.read(&mut buf[filled..])?;
        if n == 0 {
            break;
        }
        filled += n;
        total = total.wrapping_add(n as u64);
        if filled == 64 {
            md5_block(&mut state, &buf);
            filled = 0;
        }
    }
    let bit_len = total.wrapping_mul(8);
    let mut tail = [0u8; 128];
    tail[..filled].copy_from_slice(&buf[..filled]);
    tail[filled] = 0x80;
    let pad_len = if filled < 56 { 64usize } else { 128usize };
    tail[pad_len - 8..pad_len].copy_from_slice(&bit_len.to_le_bytes());
    md5_block(&mut state, &tail[..64]);
    if pad_len == 128 {
        md5_block(&mut state, &tail[64..128]);
    }
    Ok(md5_digest(state))
}

// ── 混淆 ──────────────────────────────────────────────────────────────────

/// 半字节交换：`0xAB -> 0xBA`。
fn swap_nibbles(byte: u8) -> u8 {
    ((byte & 0x0F) << 4) | ((byte & 0xF0) >> 4)
}

/// 包头/条目表的混淆：逐字节 `key[i % len] XOR 半字节交换(data[i])`。
fn shuffle(key: &[u8], data: &mut [u8]) {
    for (index, byte) in data.iter_mut().enumerate() {
        *byte = key[index % key.len()] ^ swap_nibbles(*byte);
    }
}

/// `shuffle` 的逆运算（仅供测试构造样本与自检；生产路径只需单向 `shuffle`）。
///
/// 由 `b1 = k ^ swap(b0)` 反解：`swap(b0) = k ^ b1`，故 `b0 = swap(k ^ b1)`。
#[cfg(test)]
fn unshuffle(key: &[u8], data: &mut [u8]) {
    for (index, byte) in data.iter_mut().enumerate() {
        *byte = swap_nibbles(key[index % key.len()] ^ *byte);
    }
}

/// 推 AES key/IV 用的混淆：先异或再交换半字节。
fn shuffle2(key: &[u8], data: &mut [u8]) {
    for (index, byte) in data.iter_mut().enumerate() {
        *byte = swap_nibbles(key[index % key.len()] ^ *byte);
    }
}

// ── AES-128-CFB128 ────────────────────────────────────────────────────────

/// AES-128-CFB（`segment_size=128`，整块反馈）加/解密。
///
/// CFB 是对称的：加密用「密文块 → keystream」，解密同样用「密文块 → keystream」，
/// 区别只在反馈的是输入还是输出。这里只实现解密方向需要的部分，
/// 加密方向单独写成 [`cfb_encrypt`] 供测试对拍。
fn cfb_decrypt(key: &[u8], iv: &[u8], data: &mut [u8]) -> Result<()> {
    if key.len() != 16 || iv.len() != 16 {
        return Err(Error::invalid_input("AES-128-CFB 需要 16 字节 key 与 IV"));
    }
    let cipher = Aes128::new_from_slice(key)
        .map_err(|_| Error::invalid_input("AES key 长度非法"))?;
    let mut feedback = [0u8; 16];
    feedback.copy_from_slice(iv);

    for chunk in data.chunks_mut(16) {
        let mut keystream = feedback;
        cipher.encrypt_block((&mut keystream).into());
        // 保存原始密文（CFB 的反馈是密文本体，不是解出来的明文）。
        let mut ciphertext = [0u8; 16];
        ciphertext[..chunk.len()].copy_from_slice(chunk);
        for (index, byte) in chunk.iter_mut().enumerate() {
            *byte ^= keystream[index];
        }
        if chunk.len() == 16 {
            feedback = ciphertext;
        }
        // 不足 16 字节的尾块不产生新反馈（后面没有数据了）。
    }
    Ok(())
}

/// 加密方向（测试与自检用；生产路径只需要解密）。
pub fn cfb_encrypt(key: &[u8], iv: &[u8], data: &mut [u8]) -> Result<()> {
    if key.len() != 16 || iv.len() != 16 {
        return Err(Error::invalid_input("AES-128-CFB 需要 16 字节 key 与 IV"));
    }
    let cipher = Aes128::new_from_slice(key)
        .map_err(|_| Error::invalid_input("AES key 长度非法"))?;
    let mut feedback = [0u8; 16];
    feedback.copy_from_slice(iv);

    for chunk in data.chunks_mut(16) {
        let mut keystream = feedback;
        cipher.encrypt_block((&mut keystream).into());
        for (index, byte) in chunk.iter_mut().enumerate() {
            *byte ^= keystream[index];
        }
        if chunk.len() == 16 {
            feedback.copy_from_slice(chunk);
        }
    }
    Ok(())
}

// ── 密钥表 ────────────────────────────────────────────────────────────────

/// 内置密钥表（移植自 `ofp.py` 的 `_KEYTABLES`）。
///
/// 前 8 组是「混淆密钥 + 加密的 AES key + 加密的 AES IV」，最后一组是明文 key/IV。
const KEYTABLES: [[&str; 3]; 9] = [
    [
        "67657963787565E837D226B69A495D21",
        "F6C50203515A2CE7D8C3E1F938B7E94C",
        "42F2D5399137E2B2813CD8ECDF2F4D72",
    ],
    [
        "9E4F32639D21357D37D226B69A495D21",
        "A3D8D358E42F5A9E931DD3917D9A3218",
        "386935399137416B67416BECF22F519A",
    ],
    [
        "892D57E92A4D8A975E3C216B7C9DE189",
        "D26DF2D9913785B145D18C7219B89F26",
        "516989E4A1BFC78B365C6BC57D944391",
    ],
    [
        "27827963787265EF89D126B69A495A21",
        "82C50203285A2CE7D8C3E198383CE94C",
        "422DD5399181E223813CD8ECDF2E4D72",
    ],
    [
        "3C4A618D9BF2E4279DC758CD535147C3",
        "87B13D29709AC1BF2382276C4E8DF232",
        "59B7A8E967265E9BCABE2469FE4A915E",
    ],
    [
        "1C3288822BF824259DC852C1733127D3",
        "E7918D22799181CF2312176C9E2DF298",
        "3247F889A7B6DECBCA3E28693E4AAAFE",
    ],
    [
        "1E4F32239D65A57D37D2266D9A775D43",
        "A332D3C3E42F5A3E931DD991729A321D",
        "3F2A35399A373377674155ECF28FD19A",
    ],
    [
        "122D57E92A518AFF5E3C786B7C34E189",
        "DD6DF2D9543785674522717219989FB0",
        "12698965A132C76136CC88C5DD94EE91",
    ],
    ["ab3f76d7989207f2", "2bf515b3a9737835", ""],
];

fn hex_to_bytes(text: &str) -> Result<Vec<u8>> {
    if text.len() % 2 != 0 {
        return Err(Error::protocol("密钥表十六进制长度非法"));
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    let bytes = text.as_bytes();
    for pair in bytes.chunks(2) {
        let hi = (pair[0] as char)
            .to_digit(16)
            .ok_or_else(|| Error::protocol("密钥表含非十六进制字符"))?;
        let lo = (pair[1] as char)
            .to_digit(16)
            .ok_or_else(|| Error::protocol("密钥表含非十六进制字符"))?;
        out.push(((hi as u8) << 4) | lo as u8);
    }
    Ok(out)
}

/// 从密钥表第 `index` 组推出 (aes_key, aes_iv)。
fn derive_key(index: usize) -> Result<([u8; 16], [u8; 16])> {
    let table = KEYTABLES
        .get(index)
        .ok_or_else(|| Error::invalid_input("密钥表索引越界"))?;
    if table[2].is_empty() {
        // 明文 key/IV 那一组：直接把 ASCII 当字节。
        let key = table[0].as_bytes();
        let iv = table[1].as_bytes();
        if key.len() != 16 || iv.len() != 16 {
            return Err(Error::protocol("明文密钥长度不是 16"));
        }
        let mut k = [0u8; 16];
        let mut v = [0u8; 16];
        k.copy_from_slice(key);
        v.copy_from_slice(iv);
        return Ok((k, v));
    }

    let obskey = hex_to_bytes(table[0])?;
    let mut encaeskey = hex_to_bytes(table[1])?;
    let mut encaesiv = hex_to_bytes(table[2])?;
    if obskey.len() != 16 || encaeskey.len() != 16 || encaesiv.len() != 16 {
        return Err(Error::protocol("密钥表条目长度不是 16"));
    }
    shuffle2(&obskey, &mut encaeskey);
    shuffle2(&obskey, &mut encaesiv);

    // Python 版是 md5(...).hex()[:16]，即取十六进制串的前 16 个 ASCII 字符当 key。
    let key_hex = hex_encode(&md5(&encaeskey));
    let iv_hex = hex_encode(&md5(&encaesiv));
    let mut key = [0u8; 16];
    let mut iv = [0u8; 16];
    key.copy_from_slice(&key_hex.as_bytes()[..16]);
    iv.copy_from_slice(&iv_hex.as_bytes()[..16]);
    Ok((key, iv))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 用首块试出正确的密钥组。返回 (组号, key, iv)。
fn brute_force_key(reader: &mut impl Read) -> Result<(usize, [u8; 16], [u8; 16])> {
    let mut head = [0u8; 16];
    reader
        .read_exact(&mut head)
        .map_err(|e| Error::io(format!("读取 OFP 首块失败：{e}")))?;
    for index in 0..KEYTABLES.len() {
        let (key, iv) = derive_key(index)?;
        let mut probe = head;
        if cfb_decrypt(&key, &iv, &mut probe).is_err() {
            continue;
        }
        if &probe[..3] == b"MMM" {
            return Ok((index, key, iv));
        }
    }
    Err(Error::protocol(
        "OFP 密钥不匹配：内置密钥表里没有能解开这个包的 key",
    ))
}

/// 去掉填充的 NUL 后按 UTF-8 解码（同 `ofp.py` 的 `_clean`）。
fn clean(raw: &[u8]) -> String {
    let filtered: Vec<u8> = raw.iter().copied().filter(|&b| b != 0).collect();
    String::from_utf8_lossy(&filtered).trim().to_string()
}

fn read_u16_at(bytes: &[u8], offset: usize) -> u16 {
    if offset + 2 > bytes.len() {
        return 0;
    }
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

// ── 包头 / 条目 ────────────────────────────────────────────────────────────

/// OFP 包头（解密后的字段）。
#[derive(Debug, Clone, Default)]
pub struct OfpHeader {
    pub project: String,
    pub cpu: String,
    pub flash_type: String,
    pub project_info: String,
    pub entry_count: u16,
    /// 用的是密钥表第几组。
    pub key_index: usize,
}

/// 包内一个条目。
#[derive(Debug, Clone)]
pub struct OfpEntry {
    /// 包内记录的逻辑名（可能含 NUL 填充）。
    pub name: String,
    /// 数据区起始偏移。
    pub start: u64,
    /// 解密后长度。
    pub length: u64,
    /// 前多少字节是密文（其余为明文原样拷贝）。
    pub encrypted_length: u64,
    /// 落盘用的文件名。
    pub filename: String,
}

impl OfpEntry {
    /// 解密后的总长度。
    pub fn plain_length(&self) -> u64 {
        self.length
    }
}

/// 解析结果。
#[derive(Debug, Clone)]
pub struct OfpInfo {
    pub header: OfpHeader,
    pub entries: Vec<OfpEntry>,
    pub file_size: u64,
}

impl OfpInfo {
    /// 所有条目解出后的总字节数；相加溢出时返回 `u64::MAX`（调用方的上限检查会拒绝）。
    pub fn total_output_bytes(&self) -> u64 {
        self.entries
            .iter()
            .fold(0u64, |acc, e| acc.saturating_add(e.length))
    }

    /// 严格求和：任一步溢出返回 None（用于识别伪造的巨量条目）。
    fn checked_total_output_bytes(&self) -> Option<u64> {
        self.entries
            .iter()
            .try_fold(0u64, |acc, e| acc.checked_add(e.length))
    }
}

/// 判断是不是 MTK OFP（能试出密钥即为是）。
pub fn is_ofp(path: impl AsRef<Path>) -> bool {
    let Ok(mut file) = File::open(path.as_ref()) else {
        return false;
    };
    brute_force_key(&mut file).is_ok()
}

/// 解析 OFP 包头与条目表（不解数据）。
pub fn inspect(path: impl AsRef<Path>) -> Result<OfpInfo> {
    let path = path.as_ref();
    let mut file = File::open(path)
        .map_err(|e| Error::io(format!("打开 OFP 失败：{e}")))?;
    let file_size = file
        .seek(SeekFrom::End(0))
        .map_err(|e| Error::io(format!("读取 OFP 长度失败：{e}")))?;
    if file_size < HEADER_LEN as u64 {
        return Err(Error::invalid_input("OFP 文件太小，不足一个包头"));
    }

    file.seek(SeekFrom::Start(0))
        .map_err(|e| Error::io(format!("OFP 定位失败：{e}")))?;
    let (key_index, _key, _iv) = brute_force_key(&mut file)?;

    // ── 包头 ──
    let header_start = file_size - HEADER_LEN as u64;
    let mut header = read_exact_at(&mut file, header_start, HEADER_LEN)?;
    shuffle(HEADER_KEY, &mut header);

    // Python: "<46s Q 4s 7s 5s H 32s H>"（原生对齐）→ 46 后补 2 字节对齐到 Q。
    let project = clean(&header[0..46]);
    let cpu = clean(&header[60..67]);
    let flash_type = clean(&header[67..72]);
    let entry_count = read_u16_at(&header, 72);
    let project_info = clean(&header[74..106]);

    if entry_count == 0 {
        return Err(Error::protocol("OFP 包头声称 0 个条目"));
    }
    let table_len = entry_count as u64 * ENTRY_LEN as u64;
    if file_size < HEADER_LEN as u64 + table_len {
        return Err(Error::protocol("OFP 条目表长度超出文件大小"));
    }

    // ── 条目表 ──
    let table_start = file_size - table_len - HEADER_LEN as u64;
    let mut table = read_exact_at(&mut file, table_start, table_len as usize)?;
    shuffle(HEADER_KEY, &mut table);

    let mut entries = Vec::with_capacity(entry_count as usize);
    for index in 0..entry_count as usize {
        let at = index * ENTRY_LEN;
        let chunk = &table[at..at + ENTRY_LEN];
        let name = clean(&chunk[0..32]);
        let start = read_le_u64(chunk, 32).unwrap_or(0);
        let length = read_le_u64(chunk, 40).unwrap_or(0);
        let encrypted_length = read_le_u64(chunk, 48).unwrap_or(0);
        let raw_filename = clean(&chunk[56..88]);

        if encrypted_length > length {
            return Err(Error::protocol(format!(
                "OFP 条目 #{index} 密文长度大于总长度"
            )));
        }
        // 同时校验密文区间与整段（密文 + 明文）区间，截断文件会在开始写之前就报错，
        // 不会留半截输出文件。
        if start
            .checked_add(length)
            .map(|end| end > file_size)
            .unwrap_or(true)
        {
            return Err(Error::protocol(format!(
                "OFP 条目 #{index} 数据区间超出文件大小"
            )));
        }

        // 文件名安全处理：只取 basename，拒绝 `..`。
        let filename = sanitize_filename(&raw_filename, index);

        entries.push(OfpEntry {
            name,
            start,
            length,
            encrypted_length,
            filename,
        });
    }

    let info = OfpInfo {
        header: OfpHeader {
            project,
            cpu,
            flash_type,
            project_info,
            entry_count,
            key_index,
        },
        entries,
        file_size,
    };
    let Some(total) = info.checked_total_output_bytes() else {
        return Err(Error::invalid_input(
            "OFP 展开总量溢出（条目长度合计超出 64 位）",
        ));
    };
    if total > MAX_OUTPUT_BYTES {
        return Err(Error::invalid_input(format!(
            "OFP 展开总量 {total} 超过 64 GiB 上限"
        )));
    }
    Ok(info)
}

fn read_exact_at(file: &mut File, offset: u64, len: usize) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))
        .map_err(|e| Error::io(format!("OFP 定位失败：{e}")))?;
    let mut buffer = vec![0u8; len];
    file.read_exact(&mut buffer)
        .map_err(|e| Error::io(format!("OFP 读取失败：{e}")))?;
    Ok(buffer)
}

/// 文件名安全化：取 basename、拒绝空/`.`/`..`，非法时回退到序号名。
fn sanitize_filename(raw: &str, index: usize) -> String {
    let normalized = raw.replace('\\', "/");
    let base = normalized.rsplit('/').next().unwrap_or("").trim();
    if base.is_empty() || base == "." || base == ".." || base.contains(':') {
        return format!("ofp_part_{index:03}.bin");
    }
    base.to_string()
}

/// 把一个条目解密写到 `writer`，返回写出字节数。
pub fn decrypt_entry_to<W: Write>(
    path: impl AsRef<Path>,
    entry: &OfpEntry,
    writer: &mut W,
) -> Result<u64> {
    let mut file = File::open(path.as_ref())
        .map_err(|e| Error::io(format!("打开 OFP 失败：{e}")))?;
    let (_index, key, iv) = brute_force_key(&mut file)?;
    write_entry(&mut file, &key, &iv, entry, writer)
}

fn write_entry<W: Write>(
    file: &mut File,
    key: &[u8; 16],
    iv: &[u8; 16],
    entry: &OfpEntry,
    writer: &mut W,
) -> Result<u64> {
    let mut written = 0u64;

    // ① 密文段：AES-CFB 解密。分块流式处理（COPY_CHUNK 是 16 的倍数，只有最后一块
    //    可能不足 16 字节，直接对有效字节做 XOR 与"补零再解"等价），避免把几 GB 的
    //    system.bin 整个读进内存。
    if entry.encrypted_length > 0 {
        file.seek(SeekFrom::Start(entry.start))
            .map_err(|e| Error::io(format!("OFP 定位失败：{e}")))?;
        let cipher = Aes128::new_from_slice(key)
            .map_err(|_| Error::invalid_input("AES key 长度非法"))?;
        let mut feedback = [0u8; 16];
        feedback.copy_from_slice(iv);
        let mut buffer = vec![0u8; COPY_CHUNK as usize];
        let mut remaining = entry.encrypted_length;
        while remaining > 0 {
            let step = remaining.min(COPY_CHUNK) as usize;
            file.read_exact(&mut buffer[..step])
                .map_err(|e| Error::io(format!("OFP 读取密文失败：{e}")))?;
            for chunk in buffer[..step].chunks_mut(16) {
                let mut keystream = feedback;
                cipher.encrypt_block((&mut keystream).into());
                let mut ciphertext = [0u8; 16];
                ciphertext[..chunk.len()].copy_from_slice(chunk);
                for (index, byte) in chunk.iter_mut().enumerate() {
                    *byte ^= keystream[index];
                }
                if chunk.len() == 16 {
                    feedback = ciphertext;
                }
            }
            writer
                .write_all(&buffer[..step])
                .map_err(|e| Error::io(format!("写出条目失败：{e}")))?;
            written += step as u64;
            remaining -= step as u64;
        }
    }

    // ② 明文段：原样拷贝。
    let mut remaining = entry
        .length
        .checked_sub(entry.encrypted_length)
        .ok_or_else(|| Error::protocol("OFP 条目密文长度大于总长度"))?;
    let mut offset = entry
        .start
        .checked_add(entry.encrypted_length)
        .ok_or_else(|| Error::protocol("OFP 条目偏移溢出"))?;
    let mut buffer = vec![0u8; COPY_CHUNK as usize];
    while remaining > 0 {
        let step = remaining.min(COPY_CHUNK) as usize;
        file.seek(SeekFrom::Start(offset))
            .map_err(|e| Error::io(format!("OFP 定位失败：{e}")))?;
        file.read_exact(&mut buffer[..step])
            .map_err(|e| Error::io(format!("OFP 读取明文失败：{e}")))?;
        writer
            .write_all(&buffer[..step])
            .map_err(|e| Error::io(format!("写出条目失败：{e}")))?;
        offset += step as u64;
        remaining -= step as u64;
        written += step as u64;
    }

    writer
        .flush()
        .map_err(|e| Error::io(format!("条目落盘失败：{e}")))?;
    if written != entry.length {
        return Err(Error::protocol(format!(
            "条目 {} 写出长度不一致：{written} / {}",
            entry.name, entry.length
        )));
    }
    Ok(written)
}

/// 解密出的一个文件。
#[derive(Debug, Clone)]
pub struct DecryptedFile {
    pub name: String,
    pub path: std::path::PathBuf,
    pub bytes: u64,
}

/// 解密全部条目到 `out_dir`。单个条目失败不影响其他条目。
pub fn decrypt_all(
    path: impl AsRef<Path>,
    out_dir: impl AsRef<Path>,
) -> Result<(OfpHeader, Vec<DecryptedFile>, Vec<(String, String)>)> {
    let path = path.as_ref();
    let out_dir = out_dir.as_ref();
    let info = inspect(path)?;
    std::fs::create_dir_all(out_dir)
        .map_err(|e| Error::io(format!("创建输出目录失败：{e}")))?;

    let mut file = File::open(path)
        .map_err(|e| Error::io(format!("打开 OFP 失败：{e}")))?;
    let (_index, key, iv) = brute_force_key(&mut file)?;

    let mut done = Vec::new();
    let mut failed = Vec::new();
    for entry in &info.entries {
        let target = out_dir.join(&entry.filename);
        let result = (|| -> Result<u64> {
            let mut out = File::create(&target)
                .map_err(|e| Error::io(format!("创建 {} 失败：{e}", target.display())))?;
            write_entry(&mut file, &key, &iv, entry, &mut out)
        })();
        match result {
            Ok(bytes) => done.push(DecryptedFile {
                name: entry.name.clone(),
                path: target,
                bytes,
            }),
            Err(e) => failed.push((entry.filename.clone(), e.message.clone())),
        }
    }
    Ok((info.header, done, failed))
}

/// 只解密一个条目到 `out_dir`。
pub fn decrypt_one(
    path: impl AsRef<Path>,
    entry_name: &str,
    out_dir: impl AsRef<Path>,
) -> Result<DecryptedFile> {
    let path = path.as_ref();
    let out_dir = out_dir.as_ref();
    let info = inspect(path)?;
    let needle = entry_name.to_lowercase();
    let entry = info
        .entries
        .iter()
        .find(|e| {
            e.name.to_lowercase() == needle || e.filename.to_lowercase() == needle
        })
        .ok_or_else(|| Error::not_found(format!("OFP 里没有条目 {entry_name}")))?;

    std::fs::create_dir_all(out_dir)
        .map_err(|e| Error::io(format!("创建输出目录失败：{e}")))?;
    let target = out_dir.join(&entry.filename);
    let mut out = File::create(&target)
        .map_err(|e| Error::io(format!("创建 {} 失败：{e}", target.display())))?;
    let bytes = decrypt_entry_to(path, entry, &mut out)?;
    Ok(DecryptedFile {
        name: entry.name.clone(),
        path: target,
        bytes,
    })
}

/// 条目名 → 长度，供 CLI / UI 列表使用。
pub fn list_entries(path: impl AsRef<Path>) -> Result<Vec<(String, u64)>> {
    let info = inspect(path)?;
    Ok(info
        .entries
        .iter()
        .map(|e| (e.name.clone(), e.length))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn dir_for(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("kun-ofp-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn md5_matches_rfc1321_vectors() {
        assert_eq!(hex_encode(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex_encode(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            hex_encode(&md5(b"message digest")),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            hex_encode(&md5(b"abcdefghijklmnopqrstuvwxyz")),
            "c3fcd3d76192e4007dfb496cca67e13b"
        );
        assert_eq!(
            hex_encode(&md5(
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            )),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    #[test]
    fn aes_cfb128_matches_nist_sp800_38a() {
        // NIST SP 800-38A F.3.13 CFB128-AES128
        let key = hex_to_bytes("2b7e151628aed2a6abf7158809cf4f3c").unwrap();
        let iv = hex_to_bytes("000102030405060708090a0b0c0d0e0f").unwrap();
        let plaintext = hex_to_bytes(
            "6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e51",
        )
        .unwrap();
        let expected =
            hex_to_bytes("3b3fd92eb72dad20333449f8e83cfb4ac8a64537a0b3a93fcde3cdad9f1ce58b")
                .unwrap();

        let mut buffer = plaintext.clone();
        cfb_encrypt(&key, &iv, &mut buffer).unwrap();
        assert_eq!(buffer, expected, "CFB128 加密应与 NIST 向量一致");

        cfb_decrypt(&key, &iv, &mut buffer).unwrap();
        assert_eq!(buffer, plaintext, "解密应还原明文");
    }

    #[test]
    fn cfb_handles_unaligned_tail() {
        let key = hex_to_bytes("2b7e151628aed2a6abf7158809cf4f3c").unwrap();
        let iv = hex_to_bytes("000102030405060708090a0b0c0d0e0f").unwrap();
        for len in [1usize, 15, 16, 17, 31, 33] {
            let original: Vec<u8> = (0..len).map(|i| (i * 7 + 3) as u8).collect();
            let mut buffer = original.clone();
            cfb_encrypt(&key, &iv, &mut buffer).unwrap();
            // 解密时补零到 16 的倍数（生产路径就是这么做的）
            let padded = (buffer.len() + 15) / 16 * 16;
            buffer.resize(padded, 0);
            cfb_decrypt(&key, &iv, &mut buffer).unwrap();
            assert_eq!(&buffer[..len], &original[..], "长度 {len} 应往返一致");
        }
    }

    #[test]
    fn shuffle_roundtrips_via_unshuffle() {
        let mut data = b"0123456789abcdef".to_vec();
        let original = data.clone();
        shuffle(HEADER_KEY, &mut data);
        assert_ne!(data, original, "混淆应改变内容");
        unshuffle(HEADER_KEY, &mut data);
        assert_eq!(data, original, "unshuffle 应还原");
    }

    #[test]
    fn derives_all_keytables() {
        for index in 0..KEYTABLES.len() {
            let (key, iv) = derive_key(index).unwrap();
            assert_eq!(key.len(), 16);
            assert_eq!(iv.len(), 16);
        }
        assert!(derive_key(KEYTABLES.len()).is_err());
    }

    #[test]
    fn sanitize_filename_blocks_traversal() {
        assert_eq!(sanitize_filename("boot.img", 0), "boot.img");
        assert_eq!(sanitize_filename("../../etc/passwd", 1), "passwd");
        assert_eq!(sanitize_filename("a\\b\\c.img", 2), "c.img");
        assert_eq!(sanitize_filename("..", 3), "ofp_part_003.bin");
        assert_eq!(sanitize_filename("", 4), "ofp_part_004.bin");
    }

    /// 用密钥表最后一组（明文 key/IV）构造一个最小 OFP，验证完整解析 + 解密。
    fn build_ofp(entries: &[(&str, &[u8], &[u8])]) -> Vec<u8> {
        // entries: (filename, encrypted_plain, plain_tail)
        let index = KEYTABLES.len() - 1;
        let (key, iv) = derive_key(index).unwrap();
        let _ = index;

        let mut body = Vec::new();
        let mut table = Vec::new();

        // 首块魔数：真实 OFP 的首 16 字节解密后以 "MMM" 开头，`brute_force_key`
        // 就是靠它认密钥的。这里照做，让合成样本走完全相同的识别路径。
        let mut magic_plain = *b"MMM_OFPSYNTHETIC";
        cfb_encrypt(&key, &iv, &mut magic_plain).unwrap();
        body.extend_from_slice(&magic_plain);

        for (filename, enc_plain, tail) in entries {
            let start = body.len() as u64;
            let mut cipher = enc_plain.to_vec();
            let padded = (cipher.len() + 15) / 16 * 16;
            cipher.resize(padded, 0);
            cfb_encrypt(&key, &iv, &mut cipher).unwrap();
            let encrypted_length = enc_plain.len() as u64;
            body.extend_from_slice(&cipher[..enc_plain.len()]);
            body.extend_from_slice(tail);
            let length = encrypted_length + tail.len() as u64;

            let mut record = vec![0u8; ENTRY_LEN];
            let name = b"logical_name";
            record[..name.len()].copy_from_slice(name);
            record[32..40].copy_from_slice(&start.to_le_bytes());
            record[40..48].copy_from_slice(&length.to_le_bytes());
            record[48..56].copy_from_slice(&encrypted_length.to_le_bytes());
            let fname = filename.as_bytes();
            record[56..56 + fname.len()].copy_from_slice(fname);
            table.extend_from_slice(&record);
        }

        // 包头
        let mut header = vec![0u8; HEADER_LEN];
        let project = b"20888";
        header[..project.len()].copy_from_slice(project);
        let cpu = b"MT6991";
        header[60..60 + cpu.len()].copy_from_slice(cpu);
        let flash = b"UFS";
        header[67..67 + flash.len()].copy_from_slice(flash);
        header[72..74].copy_from_slice(&(entries.len() as u16).to_le_bytes());
        let info = b"test-project-info";
        header[74..74 + info.len()].copy_from_slice(info);
        // 落盘的是「明文经 unshuffle 编码」后的字节 —— inspect 侧用 shuffle 解回来。
        unshuffle(HEADER_KEY, &mut header);

        unshuffle(HEADER_KEY, &mut table);

        let mut file = body;
        file.extend_from_slice(&table);
        file.extend_from_slice(&header);
        file
    }

    #[test]
    fn parses_and_decrypts_synthetic_ofp() {
        let dir = dir_for("roundtrip");
        let path = dir.join("test.ofp");

        let payload_a: Vec<u8> = (0..64u8).map(|i| i.wrapping_mul(3)).collect();
        let payload_b: Vec<u8> = (0..32u8).map(|i| i.wrapping_add(17)).collect();
        let tail: &[u8] = b"PLAINTEXT_TAIL";
        let img = build_ofp(&[
            ("boot.img", &payload_a, tail),
            ("system.img", &payload_b, b""),
        ]);
        fs::write(&path, &img).unwrap();

        assert!(is_ofp(&path), "应识别为 OFP");

        let info = inspect(&path).unwrap();
        assert_eq!(info.header.project, "20888");
        assert_eq!(info.header.cpu, "MT6991");
        assert_eq!(info.header.flash_type, "UFS");
        assert_eq!(info.header.project_info, "test-project-info");
        assert_eq!(info.header.entry_count, 2);
        assert_eq!(info.entries.len(), 2);
        assert_eq!(info.entries[0].filename, "boot.img");
        assert_eq!(info.entries[0].length, 64 + tail.len() as u64);
        assert_eq!(info.entries[0].encrypted_length, 64);
        assert_eq!(info.entries[1].filename, "system.img");
        assert_eq!(info.entries[1].encrypted_length, 32);
        assert_eq!(info.entries[1].length, 32);

        let out = dir.join("out");
        let (header, done, failed) = decrypt_all(&path, &out).unwrap();
        assert_eq!(header.project, "20888");
        assert!(failed.is_empty(), "不应有失败项：{failed:?}");
        assert_eq!(done.len(), 2);

        let boot = fs::read(out.join("boot.img")).unwrap();
        let mut expected = payload_a.clone();
        expected.extend_from_slice(tail);
        assert_eq!(boot, expected, "boot.img 解密内容应完全一致");

        let system = fs::read(out.join("system.img")).unwrap();
        assert_eq!(system, payload_b);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_file_without_matching_key() {
        let dir = dir_for("nokey");
        let path = dir.join("junk.ofp");
        fs::write(&path, vec![0x5Au8; 4096]).unwrap();
        assert!(!is_ofp(&path));
        let err = inspect(&path).unwrap_err();
        assert!(
            err.message.contains("密钥") || err.message.contains("首块"),
            "应报密钥不匹配，实际：{}",
            err.message
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn decrypt_one_selects_by_name() {
        let dir = dir_for("one");
        let path = dir.join("t.ofp");
        let payload: Vec<u8> = (0..48u8).collect();
        let img = build_ofp(&[("a.img", &payload, b""), ("b.img", &payload, b"")]);
        fs::write(&path, &img).unwrap();

        let out = dir.join("one_out");
        let result = decrypt_one(&path, "b.img", &out).unwrap();
        assert_eq!(result.bytes, 48);
        assert_eq!(fs::read(&result.path).unwrap(), payload);

        let err = decrypt_one(&path, "zzz.img", &dir.join("x")).unwrap_err();
        assert_eq!(err.kind, kun_core::ErrorKind::NotFound);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lists_entries() {
        let dir = dir_for("list");
        let path = dir.join("l.ofp");
        let img = build_ofp(&[("x.img", &[1u8; 16], b"AB"), ("y.img", &[2u8; 8], b"")]);
        fs::write(&path, &img).unwrap();
        let entries = list_entries(&path).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].1, 18);
        assert_eq!(entries[1].1, 8);
        let _ = fs::remove_dir_all(&dir);
    }
}
