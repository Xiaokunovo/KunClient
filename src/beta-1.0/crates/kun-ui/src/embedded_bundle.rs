//! 单文件分发：exe 末尾内嵌一个「随包资源」ZIP，首次运行自动展开到缓存目录。
//!
//! 为什么需要它：C++ 版靠平铺目录（exe 旁 platform-tools/）分发，用户下载的是
//! 一个压缩包；而「只要一个 exe」意味着工具必须在 exe 内部，运行时再落地。
//!
//! 格式（自定义，够用且不易误判）：
//!
//! ```text
//! [ exe 本体 ][ 资源 ZIP ][ 尾部索引 32 字节 ]
//! ```
//!
//! 尾部索引（小端）：
//! - `offset: u64`   资源 ZIP 在文件中的起始偏移
//! - `size:   u64`   资源 ZIP 字节数
//! - `magic: [u8;8]` 固定 `KCEMBED1`
//!
//! 索引放在**末尾**是为了不必解析 PE 结构；ZIP 本身带自己的目录，能独立校验。
//!
//! 展开策略：写到 `%LOCALAPPDATA%\KunClientState\cache\{platform-tools,scrcpy}`，
//! 并写一个 `.bundle-version` 标记。版本一致就跳过，避免每次启动都解 40MB。

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use kun_app::config::paths;

/// 尾部索引魔数。改格式时同步改这个值，旧包会因为找不到索引而被当作「无内嵌资源」。
const MAGIC: &[u8; 8] = b"KCEMBED1";
const INDEX_LEN: u64 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bundle {
    pub offset: u64,
    pub size: u64,
}

/// 从当前 exe 里读出资源包位置；没有（普通构建 / 已被剥离）时返回 `None`。
pub fn locate() -> Option<Bundle> {
    let exe = std::env::current_exe().ok()?;
    locate_in(&exe)
}

/// 尾部索引之后允许出现的附加数据上限（Authenticode 数字签名表等）。
///
/// 2027-01-01 发现：对单文件 exe 做 Authenticode 签名（signtool）后，Windows 会把证书表追加到
/// 文件末尾，`KCEMBED1` 索引不再位于最后 24 字节 → 旧的「只读末尾 24 字节」逻辑找不到内嵌资源，
/// 签名版启动后不展开 platform-tools / scrcpy（`ensure_installed` 静默返回 `Ok(false)`）。
/// 现在末尾不是索引时，会在末尾这段窗口内向前找「索引紧跟在资源 ZIP 之后」的记录。
const TRAILING_SLACK_MAX: u64 = 4 * 1024 * 1024;

pub fn locate_in(exe: &Path) -> Option<Bundle> {
    let mut file = std::fs::File::open(exe).ok()?;
    let len = file.metadata().ok()?.len();
    if len < INDEX_LEN {
        return None;
    }
    // ① 旧格式：索引就在文件末尾 24 字节（未签名）。
    file.seek(SeekFrom::End(-(INDEX_LEN as i64))).ok()?;
    let mut tail = [0u8; INDEX_LEN as usize];
    file.read_exact(&mut tail).ok()?;
    if &tail[16..24] == MAGIC {
        let offset = u64::from_le_bytes(tail[0..8].try_into().ok()?);
        let size = u64::from_le_bytes(tail[8..16].try_into().ok()?);
        // 越界即视为损坏：宁可当作没有内嵌包，也不去读一段不属于 ZIP 的字节。
        if size != 0 && offset.checked_add(size)? <= len - INDEX_LEN {
            return Some(Bundle { offset, size });
        }
        return None;
    }
    // ② 索引后面还跟着数据（Authenticode 签名）：在末尾窗口里向前找完整的 24 字节索引。
    let window_start = len.saturating_sub(TRAILING_SLACK_MAX);
    let mut buf = vec![0u8; (len - window_start) as usize];
    file.seek(SeekFrom::Start(window_start)).ok()?;
    file.read_exact(&mut buf).ok()?;
    if buf.len() < INDEX_LEN as usize {
        return None;
    }
    let mut i = buf.len() - 8;
    loop {
        if &buf[i..i + 8] == MAGIC && i >= 16 {
            let rec = &buf[i - 16..i + 8];
            let offset = u64::from_le_bytes(rec[0..8].try_into().ok()?);
            let size = u64::from_le_bytes(rec[8..16].try_into().ok()?);
            let index_start = window_start + (i as u64) - 16;
            // 只认严格紧跟在资源 ZIP 之后的索引：offset + size == index_start，且不越界。
            if size != 0
                && offset.checked_add(size) == Some(index_start)
                && index_start <= len - INDEX_LEN
            {
                return Some(Bundle { offset, size });
            }
        }
        if i == 0 {
            break;
        }
        i -= 1;
    }
    None
}

/// 确保随包工具可用。返回 `Ok(true)` 表示本次真的展开过。
///
/// 失败**不能**让程序起不来：展开失败时返回错误字符串，调用方打日志继续跑
/// （用户仍可通过云端下载补齐工具）。
pub fn ensure_installed(version: &str) -> Result<bool, String> {
    let Some(bundle) = locate() else { return Ok(false) };

    let exe = std::env::current_exe().map_err(|e| format!("定位自身 exe 失败：{e}"))?;
    let bytes = read_and_verify(&exe, bundle)?;
    let cache = paths::cache_root();
    let marker = cache.join(".bundle-version");
    if std::fs::read_to_string(&marker).ok().as_deref() == Some(version) {
        return Ok(false);
    }

    extract_bytes(&bytes, &cache)?;
    // 标记最后写：中途失败时下次启动会重来，不会留下「版本对但文件缺」的状态。
    let _ = std::fs::write(&marker, version);
    Ok(true)
}

fn extract(exe: &Path, bundle: Bundle, cache: &Path) -> Result<(), String> {
    let bytes = read_and_verify(exe, bundle)?;
    extract_bytes(&bytes, cache)
}

fn read_and_verify(exe: &Path, bundle: Bundle) -> Result<Vec<u8>, String> {
    let mut file = std::fs::File::open(exe).map_err(|e| format!("打开自身失败：{e}"))?;
    file.seek(SeekFrom::Start(bundle.offset))
        .map_err(|e| format!("定位资源段失败：{e}"))?;
    let mut bytes = vec![0u8; bundle.size as usize];
    file.read_exact(&mut bytes)
        .map_err(|e| format!("读取资源段失败：{e}"))?;

    // 正式单文件包由构建脚本注入 ZIP 的 SHA-256（option_env! 编译进 exe）。
    // 读取后、创建缓存目录或解压任何文件之前校验，防止被替换/截断的资源进入工具目录。
    // 开发构建没有固定摘要；官方打包脚本必须设置该变量。
    if let Some(expected) = pinned_bundle_sha256() {
        if !bundle_digest_matches(&bytes, expected) {
            return Err("内嵌资源 SHA-256 与构建时的固定摘要不一致，拒绝展开".to_string());
        }
    }
    Ok(bytes)
}

fn pinned_bundle_sha256() -> Option<&'static str> {
    option_env!("KUN_EMBED_BUNDLE_SHA256")
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn bundle_digest_matches(bytes: &[u8], expected: &str) -> bool {
    use sha2::{Digest, Sha256};
    let actual = format!("{:x}", Sha256::digest(bytes));
    actual.eq_ignore_ascii_case(expected.trim())
}

fn extract_bytes(bytes: &[u8], cache: &Path) -> Result<(), String> {
    let reader = std::io::Cursor::new(bytes);
    let mut archive =
        zip::ZipArchive::new(reader).map_err(|e| format!("内嵌资源包损坏：{e}"))?;

    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("读取内嵌条目失败：{e}"))?;
        // `enclosed_name` 拒绝绝对路径与 `..`：压缩包来自我们自己，但这条
        // 检查是防止资源在构建期被误塞入穿越路径时的最后一道闸。
        let Some(rel) = entry.enclosed_name() else { continue };
        if entry.is_dir() {
            std::fs::create_dir_all(cache.join(&rel))
                .map_err(|e| format!("创建目录失败 {}：{e}", rel.display()))?;
            continue;
        }
        let dest = cache.join(&rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建目录失败 {}：{e}", parent.display()))?;
        }
        let mut out = std::fs::File::create(&dest)
            .map_err(|e| format!("写入 {} 失败：{e}", dest.display()))?;
        std::io::copy(&mut entry, &mut out)
            .map_err(|e| format!("写入 {} 失败：{e}", dest.display()))?;
        out.flush().ok();
    }
    Ok(())
}

/// 把资源 ZIP 追加到 exe 末尾并写索引（构建脚本用不到，这里保留给打包工具）。
///
/// 仅供打包器调用：`append_bundle(exe, zip_bytes)` 之后 exe 即可自解压。
pub fn append_bundle(exe: &Path, zip: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new().append(true).open(exe)?;
    let offset = file.metadata()?.len();
    file.write_all(zip)?;
    let mut tail = Vec::with_capacity(INDEX_LEN as usize);
    tail.extend_from_slice(&offset.to_le_bytes());
    tail.extend_from_slice(&(zip.len() as u64).to_le_bytes());
    tail.extend_from_slice(MAGIC);
    file.write_all(&tail)?;
    Ok(())
}

/// 展开后的工具目录（供界面提示「工具在哪」）。
pub fn installed_dir() -> PathBuf {
    paths::cache_root()
}

/// 资源包标识：用来判断缓存里的工具是否与当前 exe 内嵌的一致。
///
/// 不读 ZIP 内容，只用「偏移 + 长度」当指纹 —— 换一个包，这两个值几乎必然变。
/// 真正的版本语义交给调用方（拼上 CARGO_PKG_VERSION）。
pub fn stamp() -> String {
    match locate() {
        Some(b) => format!("{:x}-{:x}", b.offset, b.size),
        None => "none".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_zip() -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("platform-tools/adb.exe", opts).unwrap();
            zip.write_all(b"fake-adb").unwrap();
            zip.start_file("scrcpy/scrcpy.exe", opts).unwrap();
            zip.write_all(b"fake-scrcpy").unwrap();
            zip.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn appended_bundle_is_located_and_extracted() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("KunClient.exe");
        std::fs::write(&exe, b"MZ-fake-exe-body").unwrap();
        append_bundle(&exe, &make_zip()).unwrap();

        let bundle = locate_in(&exe).expect("应能找到内嵌资源");
        assert_eq!(bundle.offset, 16);

        let cache = dir.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        extract(&exe, bundle, &cache).unwrap();
        assert_eq!(
            std::fs::read(cache.join("platform-tools/adb.exe")).unwrap(),
            b"fake-adb"
        );
        assert_eq!(
            std::fs::read(cache.join("scrcpy/scrcpy.exe")).unwrap(),
            b"fake-scrcpy"
        );
    }

    #[test]
    fn bundle_still_located_when_authenticode_signature_follows_index() {
        // 2027-01-01：signtool 签名会把证书表追加到文件末尾，KCEMBED1 不再是最后 24 字节；
        // 旧逻辑在这种情况下返回 None（签名版不展开随包工具），这里回归锁住修复。
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("signed.exe");
        std::fs::write(&exe, b"MZ-fake-exe-body").unwrap();
        append_bundle(&exe, &make_zip()).unwrap();
        let mut bytes = std::fs::read(&exe).unwrap();
        bytes.extend_from_slice(&vec![0xA5u8; 8192]); // 模拟 WIN_CERTIFICATE（长度远超 24 字节）
        std::fs::write(&exe, &bytes).unwrap();

        let bundle = locate_in(&exe).expect("签名数据追在索引后面时仍应找到内嵌资源");
        assert_eq!(bundle.offset, 16);
        let cache = dir.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        extract(&exe, bundle, &cache).unwrap();
        assert_eq!(
            std::fs::read(cache.join("platform-tools/adb.exe")).unwrap(),
            b"fake-adb"
        );
    }

    #[test]
    fn plain_exe_without_bundle_returns_none() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("plain.exe");
        std::fs::write(&exe, b"MZ no bundle here").unwrap();
        assert!(locate_in(&exe).is_none());
    }

    #[test]
    fn truncated_or_corrupt_bundle_is_ignored_not_panicked() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("bad.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        assert!(locate_in(&exe).is_none(), "太短的文件不能 panic");

        // 索引写着越界偏移 → 视为无效，而不是去读越界区域
        let mut body = b"MZ-body".to_vec();
        body.extend_from_slice(&u64::MAX.to_le_bytes());
        body.extend_from_slice(&100u64.to_le_bytes());
        body.extend_from_slice(MAGIC);
        std::fs::write(&exe, &body).unwrap();
        assert!(locate_in(&exe).is_none());
    }

    #[test]
    fn bundle_with_parent_traversal_entries_never_escapes_cache() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("evil.exe");
        std::fs::write(&exe, b"MZ").unwrap();

        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("../escaped.txt", opts).unwrap();
            zip.write_all(b"nope").unwrap();
            zip.finish().unwrap();
        }
        append_bundle(&exe, &buf.into_inner()).unwrap();

        let cache = dir.path().join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        extract(&exe, locate_in(&exe).unwrap(), &cache).unwrap();
        assert!(
            !dir.path().join("escaped.txt").exists(),
            "`..` 条目必须被丢弃"
        );
    }

    #[test]
    fn embedded_bundle_digest_detects_changed_or_truncated_bytes() {
        use sha2::{Digest, Sha256};
        let bytes = make_zip();
        let expected = format!("{:x}", Sha256::digest(&bytes));
        assert!(bundle_digest_matches(&bytes, &expected));
        assert!(bundle_digest_matches(&bytes, &expected.to_uppercase()));
        assert!(!bundle_digest_matches(&bytes, &"0".repeat(64)));
        assert!(!bundle_digest_matches(&bytes[..bytes.len() - 1], &expected));
    }
}
