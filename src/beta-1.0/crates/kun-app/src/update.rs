//! 更新链路：版本比较、更新包校验、安装脚本 —— 移植自 `kc/update/{UpdateVerifier,UpdateService,ApplyScript}.h/cpp`。
//!
//! 🔴 安全口径（与 C++ SECURITY.md 一致）：只比对 SHA-256 **不够**——哈希与包来自同一服务器，
//!    必须再验 ECDSA P-256 签名。公钥未配置 / 哈希不符 / 签名无效 → 一律失败关闭。
//! 签名覆盖明文固定为 `version\nfile\nsha256`。
//! 安装脚本中的路径必须是 Windows 原生反斜杠（cmd 内建 move/copy/start 不认正斜杠）。

use base64::Engine;
use serde_json::Value;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageManifest {
    pub version: String,
    pub file: String,
    pub sha256: String,
    pub signature_base64: String,
}

impl PackageManifest {
    pub fn signed_payload(&self) -> Vec<u8> {
        format!("{}\n{}\n{}", self.version, self.file, self.sha256).into_bytes()
    }
}

fn str_field(v: &Value, key: &str) -> String {
    crate::json_util::str_field_trimmed(v, key)
}

fn first_nonempty(a: String, b: String) -> String {
    crate::json_util::first_nonempty(a, b)
}

pub fn parse_manifest(json: &[u8]) -> Result<PackageManifest, String> {
    let doc: Value = serde_json::from_slice(json).map_err(|e| format!("签名清单 JSON 解析失败: {}", e))?;
    let obj = doc.as_object().ok_or_else(|| "签名清单顶层不是对象".to_string())?;
    let data = obj.get("data").unwrap_or(&doc);
    let manifest = PackageManifest {
        version: str_field(data, "version"),
        file: str_field(data, "file"),
        sha256: str_field(data, "sha256").to_lowercase(),
        signature_base64: first_nonempty(str_field(data, "sig"), str_field(data, "signatureBase64")),
    };
    if manifest.version.is_empty() || manifest.file.is_empty() {
        return Err("签名清单缺少 version / file".to_string());
    }
    if manifest.sha256.len() != 64 || !manifest.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("签名清单 sha256 不是 64 位十六进制".to_string());
    }
    if manifest.signature_base64.is_empty() {
        return Err("签名清单缺少 sig".to_string());
    }
    // 这些字段进入换行分隔的签名原文，并在下载前决定文件名/路由。拒绝控制字符、
    // 空白、路径分隔符和脚本元字符，避免规范化后的字段与签名原文产生歧义。
    if manifest.version.len() > 128
        || !manifest.version.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_'))
    {
        return Err("签名清单 version 含非法字符或过长".to_string());
    }
    if manifest.file.len() > 128
        || manifest.file.starts_with('.')
        || !manifest.file.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        || !manifest.file.to_ascii_lowercase().ends_with(".exe")
    {
        return Err("签名清单 file 必须是同一目录下的 ASCII .exe 文件名".to_string());
    }
    Ok(manifest)
}

pub fn file_sha256(path: &std::path::Path) -> String {
    use sha2::{Digest, Sha256};
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 128 * 1024];
    loop {
        match std::io::Read::read(&mut file, &mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return String::new(),
        }
    }
    hex::encode(hasher.finalize())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VerifyResult {
    pub ok: bool,
    pub hash_ok: bool,
    pub sig_ok: bool,
    pub error: String,
}

/// 签名验证器抽象。生产用 [`P256Verifier`]，测试可注入假实现。
pub trait SignatureVerifier {
    /// 是否已配置验签材料；未配置的验证器必须返回 false（失败关闭）。
    fn configured(&self) -> bool {
        true
    }
    fn verify(&self, payload: &[u8], signature_base64: &str) -> bool;
}

/// 内置 P-256 公钥（base64 of 65-byte uncompressed SEC1 point）。
///
/// 2026-12-17：与 C++ 正式版 `kc/update/UpdateVerifier.cpp` 使用同一把公钥
/// （对应离线保存的 `.keys/update-private.pem`）。之前这里留空且只读环境变量，
/// 导致发布出去的 Rust beta 点「一键更新并安装」永远报「更新验签公钥未配置」，
/// 也就是用户反馈的「beta 无法云更新」。环境变量 / 文件仍可覆盖，方便轮换。
pub const UPDATE_PUBLIC_KEY_BASE64: &str =
    "BOaoZdVSiImqT8ikviYQpyLzCpnqLKQu2sebEVSeOCsavyvgW4mJZ8DCy/eTrUZlt5+YIdPvHEBNeqlUO8FBYZE=";

pub const ENV_UPDATE_PUBLIC_KEY_BASE64: &str = "KUN_UPDATE_PUBLIC_KEY_BASE64";
pub const ENV_UPDATE_PUBLIC_KEY_FILE: &str = "KUN_UPDATE_PUBLIC_KEY_FILE";

/// 读取验签公钥：环境变量优先，其次是文件，最后回落到内置公钥。
/// 环境变量/文件 trim 后为空视为未设置；都为空且内置公钥为空才返回 `None`。
pub fn update_public_key() -> Option<String> {
    if let Ok(value) = std::env::var(ENV_UPDATE_PUBLIC_KEY_BASE64) {
        let value = value.trim();
        if !value.is_empty() {
            return Some(value.to_string());
        }
    }
    if let Ok(path) = std::env::var(ENV_UPDATE_PUBLIC_KEY_FILE) {
        let path = path.trim();
        if !path.is_empty() {
            if let Ok(content) = std::fs::read_to_string(path) {
                let value = content.trim();
                if !value.is_empty() {
                    return Some(value.to_string());
                }
            }
        }
    }
    let builtin = UPDATE_PUBLIC_KEY_BASE64.trim();
    if builtin.is_empty() {
        None
    } else {
        Some(builtin.to_string())
    }
}

pub struct P256Verifier {
    public_key_base64: String,
}

impl P256Verifier {
    pub fn new(public_key_base64: impl Into<String>) -> Self {
        Self { public_key_base64: public_key_base64.into() }
    }

    /// 从环境构造验证器；未配置时得到空串，[`SignatureVerifier::configured`] 返回 false。
    pub fn from_env() -> Self {
        Self::new(update_public_key().unwrap_or_default())
    }

    pub fn configured(&self) -> bool {
        !self.public_key_base64.trim().is_empty()
    }
}

impl SignatureVerifier for P256Verifier {
    fn configured(&self) -> bool {
        !self.public_key_base64.trim().is_empty()
    }
    fn verify(&self, payload: &[u8], signature_base64: &str) -> bool {
        use p256::ecdsa::signature::DigestVerifier;
        use p256::ecdsa::{Signature, VerifyingKey};
        use sha2::{Digest, Sha256};
        if !self.configured() {
            return false;
        }
        let Ok(key_bytes) = base64::engine::general_purpose::STANDARD.decode(self.public_key_base64.trim().as_bytes()) else {
            return false;
        };
        let Ok(key) = VerifyingKey::from_sec1_bytes(&key_bytes) else {
            return false;
        };
        let Ok(sig_bytes) = base64::engine::general_purpose::STANDARD.decode(signature_base64.trim().as_bytes()) else {
            return false;
        };
        // Node crypto.sign 产出 DER；同时容忍 P1363（raw r||s）以兼容不同签名端。
        let signature = Signature::from_der(&sig_bytes)
            .or_else(|_| Signature::from_slice(&sig_bytes))
            .ok();
        let Some(signature) = signature else { return false };
        key.verify_digest(Sha256::new_with_prefix(payload), &signature).is_ok()
    }
}

pub fn verify_signature_only(
    payload: &[u8],
    signature_base64: &str,
    verifier: &dyn SignatureVerifier,
) -> bool {
    verifier.verify(payload, signature_base64)
}

/// 在信任版本号、选择下载地址或写临时文件之前验证整份清单。
/// 调用方不能只看 SHA-256：哈希也由这份清单声明，必须由固定公钥对应的私钥背书。
pub fn verify_manifest(
    manifest: &PackageManifest,
    verifier: &dyn SignatureVerifier,
) -> Result<(), String> {
    if !verifier.configured() {
        return Err("更新签名公钥未配置，拒绝使用清单".to_string());
    }
    if !verify_signature_only(&manifest.signed_payload(), &manifest.signature_base64, verifier) {
        return Err("更新清单签名校验失败，拒绝下载或安装".to_string());
    }
    Ok(())
}

/// 两层校验：哈希不匹配时不验签（反正已不可信）；公钥未配置直接失败。
pub fn verify_package(
    path: &std::path::Path,
    manifest: &PackageManifest,
    verifier: &dyn SignatureVerifier,
) -> VerifyResult {
    let mut result = VerifyResult::default();
    if !verifier.configured() {
        result.error = "更新签名公钥未配置，拒绝安装".to_string();
        return result;
    }
    let actual = file_sha256(path);
    if actual.is_empty() {
        result.error = "读取更新包失败".to_string();
        return result;
    }
    if actual != manifest.sha256 {
        result.error = "更新包哈希不匹配（可能传输损坏或被替换）".to_string();
        return result;
    }
    result.hash_ok = true;
    if !verifier.verify(&manifest.signed_payload(), &manifest.signature_base64) {
        result.error = "更新包签名校验失败".to_string();
        return result;
    }
    result.sig_ok = true;
    result.ok = true;
    result
}

// ───────────────────── 版本比较 ─────────────────────

/// 比较 `a > b`（点分数字版本，缺失段按 0）。
pub fn version_newer(a: &str, b: &str) -> bool {
    use std::cmp::Ordering;

    let cand = ParsedVersion::parse(a);
    let cur = ParsedVersion::parse(b);
    if cand == cur {
        return false;
    }
    let cand_pre = !cand.pre.is_empty();
    let cur_pre = !cur.pre.is_empty();

    // 2026-12-16 用户要求「正式版能收到 beta 版本的更新」：
    // 1) 当前是正式版、候选是 beta → 一律视为有更新，即使 beta 的数字版本更低
    //    （例：已安装 3.1.7 正式版 → 服务端发布 1.0.0-beta-20261212）。
    if cand_pre && !cur_pre {
        return true;
    }
    // 2) 当前是 beta、候选是正式版 → 只接受同一主线的正式版收尾（如 1.0.0-beta → 1.0.0），
    //    避免把 1.0.0-beta 测试版又“降级”回旧的 3.x 正式版。
    if !cand_pre && cur_pre {
        return match cmp_version_core(&cand.core, &cur.core) {
            Ordering::Greater => cand.core.first() == cur.core.first(),
            Ordering::Equal => true,
            Ordering::Less => false,
        };
    }
    // 3) 同一通道：数字核心优先，其次比预发布标签（beta 日期 / rc 序号）与构建号。
    match cmp_version_core(&cand.core, &cur.core) {
        Ordering::Greater => true,
        Ordering::Less => false,
        Ordering::Equal => {
            let t = cmp_version_tokens(&cand.pre, &cur.pre);
            if t != Ordering::Equal {
                t == Ordering::Greater
            } else {
                cmp_version_tokens(&cand.build, &cur.build) == Ordering::Greater
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedVersion {
    core: Vec<u64>,
    /// 预发布/后缀标签："beta-20261212" → ["beta","20261212"]
    pre: Vec<String>,
    /// "+" 后的构建元数据
    build: Vec<String>,
}

impl ParsedVersion {
    fn parse(raw: &str) -> Self {
        // 只解析版本号本体；界面展示串里的「· by 小坤ovo」直接截掉
        let raw = raw.split('·').next().unwrap_or(raw).trim();
        let raw = if (raw.starts_with('v') || raw.starts_with('V'))
            && raw[1..].chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
        {
            &raw[1..]
        } else {
            raw
        };
        let (main, build_raw) = match raw.split_once('+') {
            Some((m, b)) => (m, b),
            None => (raw, ""),
        };
        let chars: Vec<char> = main.chars().collect();
        let mut core = Vec::new();
        let mut i = 0;
        loop {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            if i == start {
                break;
            }
            let digits: String = chars[start..i].iter().collect();
            core.push(digits.parse::<u64>().unwrap_or(0));
            if i < chars.len() && chars[i] == '.' {
                i += 1;
            } else {
                break;
            }
        }
        let rest: String = chars[i..].iter().collect();
        Self {
            core,
            pre: tokenize_version_part(&rest),
            build: tokenize_version_part(build_raw),
        }
    }
}

/// 把 "beta-20261212" / "rc1" / "beta.2" 拆成可比较的 token 列表。
fn tokenize_version_part(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for chunk in raw.split(|c: char| !c.is_alphanumeric()) {
        if chunk.is_empty() {
            continue;
        }
        let mut current = String::new();
        let mut last_digit: Option<bool> = None;
        for ch in chunk.chars() {
            let is_digit = ch.is_ascii_digit();
            if let Some(prev) = last_digit {
                if prev != is_digit && !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            current.push(ch);
            last_digit = Some(is_digit);
        }
        if !current.is_empty() {
            tokens.push(current);
        }
    }
    tokens
}

fn cmp_version_core(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let n = a.len().max(b.len());
    for i in 0..n {
        let x = *a.get(i).unwrap_or(&0);
        let y = *b.get(i).unwrap_or(&0);
        if x != y {
            return x.cmp(&y);
        }
    }
    std::cmp::Ordering::Equal
}

fn cmp_version_tokens(a: &[String], b: &[String]) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    for i in 0..a.len().max(b.len()) {
        match (a.get(i), b.get(i)) {
            (Some(x), Some(y)) => {
                let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(nx), Ok(ny)) => nx.cmp(&ny),
                    _ => x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase()),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            // "beta" < "beta-20261212"：多出来的构建段视为更新
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => return Ordering::Equal,
        }
    }
    Ordering::Equal
}

// ───────────────────── 安装脚本（纯字符串） ─────────────────────

pub fn native_path(path: &str) -> String {
    path.replace('/', "\\")
}

/// 生成「替换 exe 并重启」的 cmd 脚本。
pub fn build_apply_update_script(current_exe: &str, verified_package_path: &str) -> String {
    let old = native_path(current_exe);
    let new = native_path(verified_package_path);
    format!(
        "@echo off\r\nchcp 65001 >nul\r\nsetlocal\r\nset \"OLD={old}\"\r\nset \"NEW={new}\"\r\nset \"BAK={old}.bak\"\r\n\
\r\nrem 等原进程退出（最多 30 秒）\r\nset /a tries=0\r\n:wait\r\nset /a tries+=1\r\nif %tries% gtr 60 goto fail\r\n\
move /y \"%OLD%\" \"%BAK%\" >nul 2>&1\r\nif errorlevel 1 (\r\n  ping -n 1 -w 500 127.0.0.1 >nul\r\n  goto wait\r\n)\r\n\
\r\nrem 放新文件\r\ncopy /y \"%NEW%\" \"%OLD%\" >nul 2>&1\r\nif errorlevel 1 goto rollback\r\n\
\r\nrem 替换成功：直接删除旧版本备份，不留 .bak\r\ndel /f /q \"%BAK%\" >nul 2>&1\r\n\
\r\nstart \"\" \"%OLD%\"\r\ndel \"%NEW%\" >nul 2>&1\r\nstart /b cmd /c del \"%~f0\" >nul 2>&1\r\nexit /b 0\r\n\
\r\n:rollback\r\nmove /y \"%BAK%\" \"%OLD%\" >nul 2>&1\r\n:fail\r\necho.\r\n\
echo 更新失败，已回滚到原版本。请到官网手动下载新版本。\r\npause\r\nexit /b 1\r\n"
    )
}

/// 生成「等退出 → 静默安装 → 拉起」的 cmd 脚本（安装版更新）。
pub fn build_update_relaunch_script(app_exe: &str, pid: i64, setup_path: &str, setup_args: &[String]) -> String {
    let app = native_path(app_exe);
    let setup = native_path(setup_path);
    let mut setup_cmd = format!("\"{}\"", setup);
    for arg in setup_args {
        setup_cmd.push_str(&format!(" \"{}\"", arg));
    }
    format!(
        "@echo off\r\nchcp 65001 >nul\r\nsetlocal\r\nset \"APP={app}\"\r\nset \"APID={}\"\r\n:waitapp\r\n\
tasklist /FI \"PID eq %APID%\" /NH 2>nul | find \"%APID%\" >nul\r\nif not errorlevel 1 (\r\n\
  ping -n 1 -w 300 127.0.0.1 >nul\r\n  goto waitapp\r\n)\r\n\
rem 主程序已退出、文件已解锁：静默安装并等它结束\r\ntitle KunClient 正在更新\r\n\
echo.\r\necho  正在安装新版本，请稍候（不要关闭此窗口）...\r\necho.\r\n\
start \"\" /wait {setup_cmd}\r\nping -n 4 -w 500 127.0.0.1 >nul\r\n\
echo  安装阶段结束，正在启动 KunClient...\r\nif exist \"%APP%\" start \"\" \"%APP%\"\r\n\
start /b cmd /c del \"%~f0\" >nul 2>&1\r\nexit /b 0\r\n",
        pid.max(0)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_parse_and_payload() {
        let doc = serde_json::json!({
            "version": "3.1.8",
            "file": "KunClient-3.1.8.exe",
            "sha256": "A".repeat(64),
            "sig": "c2ln"
        });
        let m = parse_manifest(doc.to_string().as_bytes()).unwrap();
        assert_eq!(m.sha256, "a".repeat(64));
        assert_eq!(String::from_utf8(m.signed_payload()).unwrap(), format!("3.1.8\nKunClient-3.1.8.exe\n{}", "a".repeat(64)));
        let bad = serde_json::json!({ "version": "x" });
        assert!(parse_manifest(bad.to_string().as_bytes()).is_err());
    }

    #[test]
    fn manifest_rejects_ambiguous_fields_and_unsigned_metadata() {
        for (version, file) in [
            ("1.0.1\nKunClient.exe", "KunClient.exe"),
            ("1.0.1", "../KunClient.exe"),
            ("1.0.1", "sub/KunClient.exe"),
            ("1.0.1", "KunClient%PATH%.exe"),
            ("1.0.1", ".hidden.exe"),
            ("1.0.1", "KunClient.cmd"),
        ] {
            let doc = serde_json::json!({
                "version": version, "file": file, "sha256": "a".repeat(64), "sig": "c2ln"
            });
            assert!(parse_manifest(doc.to_string().as_bytes()).is_err(), "{version:?} {file:?}");
        }

        use p256::ecdsa::signature::Signer;
        use p256::ecdsa::{Signature, SigningKey};
        let key = SigningKey::from_bytes(&[7u8; 32].into()).unwrap();
        let public_b64 = base64::engine::general_purpose::STANDARD.encode(
            key.verifying_key().to_encoded_point(false).as_bytes(),
        );
        let verifier = P256Verifier::new(public_b64);
        let mut manifest = PackageManifest {
            version: "1.0.1".into(),
            file: "KunClient-1.0.1.exe".into(),
            sha256: "a".repeat(64),
            signature_base64: String::new(),
        };
        assert!(verify_manifest(&manifest, &verifier).is_err());
        let sig: Signature = key.sign(&manifest.signed_payload());
        manifest.signature_base64 = base64::engine::general_purpose::STANDARD.encode(sig.to_der().as_bytes());
        verify_manifest(&manifest, &verifier).unwrap();
        // 即使签名格式正确，改动元数据（版本、文件名或哈希）也必须失败。
        for field in ["version", "file", "hash"] {
            let mut changed = manifest.clone();
            match field {
                "version" => changed.version = "1.0.2".into(),
                "file" => changed.file = "KunClient-other.exe".into(),
                _ => changed.sha256 = "b".repeat(64),
            }
            assert!(verify_manifest(&changed, &verifier).is_err(), "{field}");
        }
        assert!(verify_manifest(&manifest, &P256Verifier::new("")).is_err());
    }

    struct FakeVerifier(bool);
    impl SignatureVerifier for FakeVerifier {
        fn verify(&self, _payload: &[u8], _signature_base64: &str) -> bool { self.0 }
    }

    #[test]
    fn verify_hash_mismatch_short_circuits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pkg.exe");
        std::fs::write(&path, b"MZdata").unwrap();
        let manifest = PackageManifest {
            version: "1".into(),
            file: "pkg.exe".into(),
            sha256: "0".repeat(64),
            signature_base64: "sig".into(),
        };
        let r = verify_package(&path, &manifest, &FakeVerifier(true));
        assert!(!r.ok && !r.hash_ok);
    }

    /// 与 `tools/sign-update.mjs` 的真实口径互操作：DER 签名 + 65 字节未压缩 SEC1 公钥。
    /// 这枚密钥是测试内随机生成的临时密钥，不用于任何发布包。
    #[test]
    fn p256_verifier_accepts_sign_tool_signature() {
        use base64::Engine as _;
        use p256::ecdsa::signature::Signer;
        use p256::ecdsa::{Signature, SigningKey};
        use p256::elliptic_curve::rand_core::OsRng;
        use sha2::{Digest, Sha256};

        let key = SigningKey::random(&mut OsRng);
        let public_b64 = base64::engine::general_purpose::STANDARD.encode(
            key.verifying_key().to_encoded_point(false).as_bytes(),
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("KunClient-test.exe");
        let bytes = b"MZ-signed-package";
        std::fs::write(&path, bytes).unwrap();
        let mut manifest = PackageManifest {
            version: "1.0.1".into(),
            file: "KunClient-test.exe".into(),
            sha256: hex::encode(Sha256::digest(bytes)),
            signature_base64: String::new(),
        };
        let sig: Signature = key.sign(&manifest.signed_payload());
        manifest.signature_base64 = base64::engine::general_purpose::STANDARD.encode(sig.to_der().as_bytes());

        let verifier = P256Verifier::new(&public_b64);
        let ok = verify_package(&path, &manifest, &verifier);
        assert!(ok.ok && ok.hash_ok && ok.sig_ok, "{ok:?}");

        // 换一个公钥必须失败（失败关闭）
        let other = P256Verifier::new("AAAA");
        assert!(!verify_package(&path, &manifest, &other).ok);

        // 包被篡改：哈希不符时短电路，不验签
        std::fs::write(&path, b"MZ-tampered").unwrap();
        let bad = verify_package(&path, &manifest, &verifier);
        assert!(!bad.ok && !bad.hash_ok);
    }

    #[test]
    fn version_and_scripts() {
        assert!(version_newer("3.1.8", "3.1.7"));
        assert!(version_newer("3.2.0", "3.1.9"));
        assert!(!version_newer("3.1.7", "3.1.7"));
        // 2026-12-16：正式版能收到 beta 更新（即使 beta 数字版本更低，如 3.1.7 → 1.0.0-beta）
        assert!(version_newer("1.0.0-beta-20261212", "3.1.7"));
        assert!(version_newer("1.0.0-beta-20261212", "3.1.8"));
        assert!(version_newer("1.0.0-beta", "1.0.0"));
        // beta 之间：日期/序号更大才算新
        assert!(version_newer("1.0.0-beta-20261216", "1.0.0-beta-20261212"));
        assert!(!version_newer("1.0.0-beta-20261212", "1.0.0-beta-20261212"));
        assert!(!version_newer("1.0.0-beta-20261212", "1.0.0-beta-20261216"));
        assert!(version_newer("1.0.0-beta.2", "1.0.0-beta.1"));
        assert!(version_newer("1.0.1-beta-20261212", "1.0.0-beta-20261212"));
        // beta 正式收尾：1.0.0-beta → 1.0.0 可更新，但不回退到旧的 3.x 正式版
        assert!(version_newer("1.0.0", "1.0.0-beta-20261212"));
        assert!(version_newer("1.0.1", "1.0.0-beta-20261212"));
        assert!(!version_newer("3.1.8", "1.0.0-beta-20261212"));
        // v 前缀 / 构建元数据
        assert!(version_newer("v3.1.8", "3.1.7"));
        assert!(version_newer("1.0.0+20261216", "1.0.0+20261212"));
        assert!(!version_newer("1.0.0+20261212", "1.0.0+20261216"));
        let script = build_apply_update_script("E:/app/KunClient.exe", "E:/tmp/new.exe");
        assert!(!script.contains("E:/"));
        assert!(script.contains("E:\\app\\KunClient.exe"));
        assert!(script.contains(":rollback"));
        // 替换成功后直接删掉 .bak 备份；失败回滚分支仍保留 BAK。
        assert!(script.contains("del /f /q \"%BAK%\""));
        let relaunch = build_update_relaunch_script("E:/app/KunClient.exe", 1234, "E:/tmp/Setup.exe", &["/S".into()]);
        assert!(!relaunch.contains("E:/"));
        assert!(relaunch.contains("\"E:\\tmp\\Setup.exe\" \"/S\""));
    }

    // 环境变量是进程全局状态：本模块的用例串行执行并在结束时恢复原值。
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct EnvGuard {
        base64: Option<String>,
        file: Option<String>,
    }

    impl EnvGuard {
        fn new() -> Self {
            let guard = Self {
                base64: std::env::var(ENV_UPDATE_PUBLIC_KEY_BASE64).ok(),
                file: std::env::var(ENV_UPDATE_PUBLIC_KEY_FILE).ok(),
            };
            unsafe {
                std::env::remove_var(ENV_UPDATE_PUBLIC_KEY_BASE64);
                std::env::remove_var(ENV_UPDATE_PUBLIC_KEY_FILE);
            }
            guard
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            unsafe {
                match &self.base64 {
                    Some(v) => std::env::set_var(ENV_UPDATE_PUBLIC_KEY_BASE64, v),
                    None => std::env::remove_var(ENV_UPDATE_PUBLIC_KEY_BASE64),
                }
                match &self.file {
                    Some(v) => std::env::set_var(ENV_UPDATE_PUBLIC_KEY_FILE, v),
                    None => std::env::remove_var(ENV_UPDATE_PUBLIC_KEY_FILE),
                }
            }
        }
    }

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn builtin_public_key_enables_cloud_update_verification() {
        let _lock = env_lock();
        let _guard = EnvGuard::new();
        assert_eq!(update_public_key().as_deref(), Some(UPDATE_PUBLIC_KEY_BASE64));
        let verifier = P256Verifier::from_env();
        assert!(verifier.configured());
        // 配置了公钥不代表任意签名都能过：伪造签名必须失败。
        assert!(!verifier.verify(b"payload", "c2ln"));
    }

    #[test]
    fn update_public_key_reads_env_then_file() {
        let _lock = env_lock();
        let _guard = EnvGuard::new();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("key.b64");
        std::fs::write(&file, "  KEY-FROM-FILE  \r\n").unwrap();

        unsafe {
            std::env::set_var(ENV_UPDATE_PUBLIC_KEY_FILE, file.to_string_lossy().as_ref());
        }
        assert_eq!(update_public_key().as_deref(), Some("KEY-FROM-FILE"));
        assert!(P256Verifier::from_env().configured());

        unsafe {
            std::env::set_var(ENV_UPDATE_PUBLIC_KEY_BASE64, "  KEY-FROM-ENV \n");
        }
        assert_eq!(update_public_key().as_deref(), Some("KEY-FROM-ENV"));
        assert!(P256Verifier::from_env().configured());

        unsafe {
            std::env::set_var(ENV_UPDATE_PUBLIC_KEY_BASE64, "   ");
        }
        assert_eq!(update_public_key().as_deref(), Some("KEY-FROM-FILE"));
    }
}
