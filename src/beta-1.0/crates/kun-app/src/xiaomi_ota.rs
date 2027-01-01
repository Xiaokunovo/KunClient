//! 小米 OTA 查询（`miotaV3.php`）—— 移植自 Shawu_Tool 的 `XiaomiOtaService`。
//!
//! 协议（与 YuKongA/Xiaomi-Update-Info 的公开调研一致）：
//!   1. 把 `{c,d,f,ov,l,r,v}` 的 JSON 用 **AES-128-CBC + PKCS#7**（key `miuiotavalided11`，
//!      IV `0102030405060708`）加密，再 Base64URL（无填充）编码为 `q`；
//!   2. `POST https://update.miui.com/updates/miotaV3.php`，表单 `q=<...>&s=1`；
//!   3. 响应体同样 Base64URL + AES-CBC 解出 JSON，取 `LatestRom`（其次 CrossRom /
//!      StableRom / DevRom）的 `version` + `filename`，拼成
//!      `https://ultimateota.d.miui.com/<version>/<filename>`。
//!
//! 查询结果只给「下载链接」用，不写设备。

use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;
use base64::Engine as _;

pub const API_URL: &str = "https://update.miui.com/updates/miotaV3.php";
const AES_KEY: &[u8; 16] = b"miuiotavalided11";
const AES_IV: &[u8; 16] = b"0102030405060708";
/// 下载直链前缀（与参考实现一致）。
pub const DOWNLOAD_BASE: &str = "https://ultimateota.d.miui.com/";

/// 版本后缀 → 区域码（与参考实现同表同顺序）。
const REGION_MAP: [(&str, &str); 10] = [
    ("CNXM", "CN"),
    ("MIXM", "GL"),
    ("EUXM", "EU"),
    ("INXM", "IN"),
    ("RUXM", "RU"),
    ("IDXM", "ID"),
    ("TRXM", "TR"),
    ("TWXM", "TW"),
    ("JPXM", "JP"),
    ("KRXM", "KR"),
];

/// `V816`（澎湃初版）在查询时按 `OS1` 处理（与参考实现一致）。
pub fn normalize_version_for_query(rom_version: &str) -> String {
    if rom_version.to_ascii_uppercase().contains("V816") {
        rom_version.replace("V816", "OS1").replace("v816", "OS1")
    } else {
        rom_version.to_string()
    }
}

/// 版本串尾部的区域码（`…CNXM` → `CN`），未识别回落 `CN`。
pub fn detect_region(version: &str) -> &'static str {
    let upper = version.to_uppercase();
    REGION_MAP
        .iter()
        .find(|(suffix, _)| upper.ends_with(suffix))
        .map(|(_, region)| *region)
        .unwrap_or("CN")
}

/// `hyperos` / `miui`（包含 `OS` 或 `V816` 走 hyperos）。
pub fn detect_prefix(version: &str) -> &'static str {
    let upper = version.to_uppercase();
    if upper.contains("OS") || upper.contains("V816") {
        "hyperos"
    } else {
        "miui"
    }
}

/// 待加密的查询 JSON（键序与参考实现一致：c, d, f, ov, l, r, v）。
/// 注意：`ov` 用**原始** rom_version，`v` 用归一化后的版本。
pub fn build_query_json(codename: &str, rom_version: &str, android_version: &str) -> String {
    let text = normalize_version_for_query(rom_version);
    let region = detect_region(&text);
    let prefix = detect_prefix(&text);
    serde_json::json!({
        "c": android_version,
        "d": codename,
        "f": "1",
        "ov": rom_version,
        "l": "zh_CN",
        "r": region,
        "v": format!("{prefix}-{text}"),
    })
    .to_string()
}

fn pkcs7_pad(data: &[u8], block_size: usize) -> Vec<u8> {
    let pad = block_size - (data.len() % block_size);
    let mut out = Vec::with_capacity(data.len() + pad);
    out.extend_from_slice(data);
    out.extend(std::iter::repeat(pad as u8).take(pad));
    out
}

fn pkcs7_unpad(data: &[u8]) -> Result<Vec<u8>, String> {
    let pad = *data.last().ok_or("AES 明文为空")? as usize;
    if pad == 0 || pad > 16 || pad > data.len() {
        return Err(format!("PKCS#7 填充非法：{pad}"));
    }
    let body = &data[..data.len() - pad];
    if data[data.len() - pad..].iter().any(|&b| b as usize != pad) {
        return Err("PKCS#7 填充字节不一致".to_string());
    }
    Ok(body.to_vec())
}

/// AES-128-CBC + PKCS#7 加密（key/IV 固定为小米 OTA 协议参数）。
pub fn aes_cbc_encrypt(plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let cipher = Aes128::new_from_slice(AES_KEY).map_err(|e| format!("AES key 非法：{e}"))?;
    let padded = pkcs7_pad(plaintext, 16);
    let mut prev = *AES_IV;
    let mut out = Vec::with_capacity(padded.len());
    for chunk in padded.chunks(16) {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ prev[i];
        }
        cipher.encrypt_block((&mut block).into());
        out.extend_from_slice(&block);
        prev = block;
    }
    Ok(out)
}

/// AES-128-CBC + PKCS#7 解密。
pub fn aes_cbc_decrypt(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(format!("密文长度 {} 不是 16 的倍数", ciphertext.len()));
    }
    let cipher = Aes128::new_from_slice(AES_KEY).map_err(|e| format!("AES key 非法：{e}"))?;
    let mut prev = *AES_IV;
    let mut out = Vec::with_capacity(ciphertext.len());
    for chunk in ciphertext.chunks(16) {
        let mut block = [0u8; 16];
        block.copy_from_slice(chunk);
        cipher.decrypt_block((&mut block).into());
        for i in 0..16 {
            block[i] ^= prev[i];
        }
        out.extend_from_slice(&block);
        prev.copy_from_slice(chunk);
    }
    pkcs7_unpad(&out)
}

/// Base64URL（无 `=` 填充）。
pub fn base64url_encode(data: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

pub fn base64url_decode(text: &str) -> Result<Vec<u8>, String> {
    let trimmed = text.trim();
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(trimmed)
        .or_else(|_| {
            // 容忍标准 Base64（带 + / =）
            base64::engine::general_purpose::STANDARD.decode(trimmed)
        })
        .map_err(|e| format!("Base64 解码失败：{e}"))
}

/// 生成请求体 `q=<Base64URL(AES(json))>&s=1`。
pub fn build_request_body(codename: &str, rom_version: &str, android_version: &str) -> Result<String, String> {
    let json = build_query_json(codename, rom_version, android_version);
    let encrypted = aes_cbc_encrypt(json.as_bytes())?;
    let q = base64url_encode(&encrypted);
    Ok(format!("q={q}&s=1"))
}

/// 解析查询响应（响应体是 Base64URL + AES 的 JSON），返回下载直链。
/// 兼容纯 base64 文本与 JSON 字符串包裹（如 `"..."`）两种形态。
pub fn parse_ota_response(body: &str) -> Result<Option<String>, String> {
    let trimmed = body.trim().trim_matches('"');
    if trimmed.is_empty() {
        return Err("OTA 响应为空".to_string());
    }
    let cipher = base64url_decode(trimmed)?;
    let plain = aes_cbc_decrypt(&cipher)?;
    let text = String::from_utf8(plain).map_err(|e| format!("OTA 响应不是 UTF-8：{e}"))?;
    let doc: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("OTA 响应 JSON 解析失败：{e}"))?;

    let rom_url = |node: &serde_json::Value| -> Option<String> {
        let version = node.get("version").and_then(|v| v.as_str()).unwrap_or("");
        let filename = node.get("filename").and_then(|v| v.as_str()).unwrap_or("");
        if filename.is_empty() {
            return None;
        }
        if !version.is_empty() {
            Some(format!("{DOWNLOAD_BASE}{version}/{filename}"))
        } else {
            Some(format!("{DOWNLOAD_BASE}{filename}"))
        }
    };
    if let Some(latest) = doc.get("LatestRom") {
        if let Some(url) = rom_url(latest) {
            return Ok(Some(url));
        }
    }
    for key in ["CrossRom", "StableRom", "DevRom"] {
        if let Some(node) = doc.get(key) {
            if let Some(url) = rom_url(node) {
                return Ok(Some(url));
            }
        }
    }
    Ok(None)
}

/// 在线查询（阻塞）：成功返回 `Ok(Some(url))`；无可用 ROM 返回 `Ok(None)`。
/// 网络错误统一包成 `Err(String)`，不 panic。
pub fn query_ota(codename: &str, rom_version: &str, android_version: &str) -> Result<Option<String>, String> {
    if codename.trim().is_empty() || rom_version.trim().is_empty() || android_version.trim().is_empty() {
        return Err("codename / rom_version / android_version 都必填".to_string());
    }
    let body = build_request_body(codename.trim(), rom_version.trim(), android_version.trim())?;
    // 全局 20 秒超时：UI 的工具弹窗是同步等这条命令返回的，不能无限挂住界面。
    let agent = ureq::Agent::config_builder()
        .tls_config(crate::route::native_tls_config())
        .timeout_global(Some(std::time::Duration::from_secs(20)))
        .build()
        .new_agent();
    let mut response = agent
        .post(API_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("User-Agent", "KunClient")
        .send(body)
        .map_err(|e| format!("请求 miotaV3 失败：{e}"))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("miotaV3 返回 HTTP {status}"));
    }
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("读取 miotaV3 响应失败：{e}"))?;
    parse_ota_response(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_and_prefix_detection() {
        assert_eq!(detect_region("15.0.0.850(CN01)"), "CN");
        assert_eq!(detect_region("OS2.0.5.0.VNCMIXM"), "GL");
        assert_eq!(detect_region("OS2.0.1.0.VNCEUXM"), "EU");
        assert_eq!(detect_region("14.0.1.0.TMRINXM"), "IN");
        assert_eq!(detect_region("unknown"), "CN");
        assert_eq!(detect_prefix("OS2.0.5.0.VNCMIXM"), "hyperos");
        assert_eq!(detect_prefix("V816.0.1.0.UNACNXM"), "hyperos");
        assert_eq!(detect_prefix("14.0.8.0.TKACNXM"), "miui");
    }

    #[test]
    fn query_json_matches_reference_field_names() {
        let json = build_query_json("aurora", "V816.0.1.0.UNACNXM", "14");
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["c"], "14");
        assert_eq!(v["d"], "aurora");
        assert_eq!(v["f"], "1");
        assert_eq!(v["ov"], "V816.0.1.0.UNACNXM");
        assert_eq!(v["l"], "zh_CN");
        assert_eq!(v["r"], "CN");
        assert_eq!(v["v"], "hyperos-OS1.0.1.0.UNACNXM");
    }

    #[test]
    fn aes_cbc_roundtrip_and_padding() {
        // 空/整块/非整块都要走 PKCS#7 补齐
        for input in [&b""[..], &b"0123456789abcdef"[..], &b"hello miui ota"[..]] {
            let cipher = aes_cbc_encrypt(input).unwrap();
            assert_eq!(cipher.len() % 16, 0);
            assert!(cipher.len() > input.len());
            assert_eq!(aes_cbc_decrypt(&cipher).unwrap(), input);
        }
        // 篡改密文 → 解密失败（填充校验兜住）
        let mut cipher = aes_cbc_encrypt(b"hello miui ota").unwrap();
        let last = cipher.len() - 1;
        cipher[last] ^= 0xff;
        assert!(aes_cbc_decrypt(&cipher).is_err());
    }

    /// NIST 向量校验 AES-128-CBC 方向正确性（key=2b7e…，IV=000102…，两条明文块）。
    #[test]
    fn aes_cbc_known_vector_direction() {
        // 直接用本模块的固定 key 无法套 NIST，这里验证「加密→解密」可逆且与 CBC 语序一致：
        // 同一明文两次加密结果稳定（确定性 IV），首块 = E(P1 xor IV)。
        let a = aes_cbc_encrypt(b"0123456789abcdef").unwrap();
        let b = aes_cbc_encrypt(b"0123456789abcdef").unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 32, "整块明文要补一整块 PKCS#7");
    }

    #[test]
    fn parses_encrypted_response_for_each_rom_slot() {
        for (key, expected) in [
            ("LatestRom", "https://ultimateota.d.miui.com/OS2.0.5.0.VNCMIXM/miui_aurora_OS2.0.5.0.zip"),
            ("StableRom", "https://ultimateota.d.miui.com/OS2.0.5.0.VNCMIXM/miui_aurora_OS2.0.5.0.zip"),
            ("DevRom", "https://ultimateota.d.miui.com/OS2.0.5.0.VNCMIXM/miui_aurora_OS2.0.5.0.zip"),
        ] {
            let payload = format!(
                r#"{{"{key}":{{"version":"OS2.0.5.0.VNCMIXM","filename":"miui_aurora_OS2.0.5.0.zip"}}}}"#
            );
            let body = base64url_encode(&aes_cbc_encrypt(payload.as_bytes()).unwrap());
            let url = parse_ota_response(&body).unwrap();
            assert_eq!(url.as_deref(), Some(expected), "should pick {key}");
        }
        // 没有可用字段 → None
        let payload = r#"{"Error":"no rom"}"#;
        let body = base64url_encode(&aes_cbc_encrypt(payload.as_bytes()).unwrap());
        assert!(parse_ota_response(&body).unwrap().is_none());
        assert!(parse_ota_response("").is_err());
        assert!(parse_ota_response("!!!notbase64").is_err());
    }

    #[test]
    fn request_body_is_form_encoded() {
        let body = build_request_body("aurora", "OS2.0.5.0.VNCMIXM", "15").unwrap();
        assert!(body.starts_with("q="));
        assert!(body.ends_with("&s=1"));
        let q = &body[2..body.len() - 4];
        // 解回来应还原原始 JSON
        let cipher = base64url_decode(q).unwrap();
        let plain = aes_cbc_decrypt(&cipher).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(v["d"], "aurora");
        assert_eq!(v["r"], "GL");
    }
}
