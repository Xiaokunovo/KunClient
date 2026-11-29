//! 协议加密原语 —— 移植自 `kc/security/`（Sha256/Digest/AesGcm/HKDF）。
//!
//! 与服务端逐字一致（server.js 的 `apiEncKeysOf` 与本模块一一对应）：
//!   · HKDF-SHA256（RFC 5869）：ikm → prk → okm，salt = sid，info = "kunclient-enc-v1/c2s"|"…/s2c"
//!   · AES-256-GCM（AAD = "KunClient-ENC-v1"），12 字节随机 IV，密文带 GCM tag
//!   · HMAC-SHA256（`X-Sig-*` 请求签名）

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

use kun_core::error::{Error, Result};

/// HKDF-SHA256（RFC 5869）。`salt` 缺省时按 RFC 用全零块代替。
pub fn hkdf_sha256(ikm: &[u8], salt: &[u8], info: &[u8], out_len: usize) -> Vec<u8> {
    let salt_effective: &[u8] = if salt.is_empty() { &[0u8; 32] } else { salt };
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(salt_effective)
        .expect("HMAC 接受任意长度的 key");
    mac.update(ikm);
    let prk = mac.finalize().into_bytes();

    let mut okm = Vec::with_capacity(out_len + 32);
    let mut t: Vec<u8> = Vec::new();
    let mut counter = 1u8;
    while okm.len() < out_len {
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&prk).expect("HMAC key 派生自 PRK，固定 32 字节");
        mac.update(&t);
        mac.update(info);
        mac.update(&[counter]);
        t = mac.finalize().into_bytes().to_vec();
        okm.extend_from_slice(&t);
        counter += 1;
    }
    okm.truncate(out_len);
    okm
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key)
        .expect("HMAC 接受任意长度的 key");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}

pub fn sha256_hex(data: &[u8]) -> String {
    sha256(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// AES-256-GCM 的 AAD（与 server.js 的 `ENC_AAD` 一字不差）。
pub const ENC_AAD: &[u8] = b"KunClient-ENC-v1";
pub const ENC_ALG: &str = "A256GCM";

pub fn aes_gcm_encrypt(key: &[u8; 32], iv: &[u8; 12], plaintext: &[u8]) -> Vec<u8> {
    let cipher = Aes256Gcm::new_from_slice(key).expect("AES-256 密钥固定 32 字节");
    cipher
        .encrypt(Nonce::from_slice(iv), Payload { msg: plaintext, aad: ENC_AAD })
        .expect("GCM 加密不会失败")
}

pub fn aes_gcm_decrypt(key: &[u8; 32], iv: &[u8; 12], ciphertext: &[u8]) -> Result<Vec<u8>> {
    let cipher = Aes256Gcm::new_from_slice(key).expect("AES-256 密钥固定 32 字节");
    cipher
        .decrypt(Nonce::from_slice(iv), Payload { msg: ciphertext, aad: ENC_AAD })
        .map_err(|_| Error::protocol("响应解密失败，请重新连接后重试"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hkdf_rfc5869_case1() {
        let ikm = [0x0b; 22];
        let salt: [u8; 13] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let info: [u8; 10] = [0xf0, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9];
        let okm = hkdf_sha256(&ikm, &salt, &info, 42);
        let expected: [u8; 42] = [
            0x3c, 0xb2, 0x5f, 0x25, 0xfa, 0xac, 0xd5, 0x7a, 0x90, 0x43, 0x4f, 0x64, 0xd0, 0x36,
            0x2f, 0x2a, 0x2d, 0x2d, 0x0a, 0x90, 0xcf, 0x1a, 0x5a, 0x4c, 0x5d, 0xb0, 0x2d, 0x56,
            0xec, 0xc4, 0xc5, 0xbf, 0x34, 0x00, 0x72, 0x08, 0xd5, 0xb8, 0x87, 0x18, 0x58, 0x65,
        ];
        assert_eq!(okm, expected);
    }

    #[test]
    fn hmac_rfc4231_case2() {
        assert_eq!(
            hmac_sha256(b"Jefe", b"what do ya want for nothing?")
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn sha256_hex_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn aes_gcm_roundtrip() {
        let key = [0x42u8; 32];
        let iv = [7u8; 12];
        let plaintext = b"hello kunclient";
        let ciphertext = aes_gcm_encrypt(&key, &iv, plaintext);
        assert_eq!(ciphertext.len(), plaintext.len() + 16); // + GCM tag
        let decrypted = aes_gcm_decrypt(&key, &iv, &ciphertext).unwrap();
        assert_eq!(decrypted, plaintext);
        // 密文被篡改 → 解密失败
        let mut tampered = ciphertext.clone();
        tampered[0] ^= 1;
        assert!(aes_gcm_decrypt(&key, &iv, &tampered).is_err());
    }
}
