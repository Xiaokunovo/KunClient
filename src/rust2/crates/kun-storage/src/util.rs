//! `kun-storage` 内部的小工具：几处解析器共用的定长字段读取与路径规范化。
//!
//! 这两个函数原先在 `dynamicsuper` / `lpunpack` / `rawprogram` 里各抄了一份
//! （内容逐字相同）。放在这里是为了**只有一处实现**：改行为只改这里。

use std::fs;
use std::path::Path;

/// 读一段定长字段并按 C 字符串处理（遇到第一个 NUL 截断），再 `trim`。
///
/// 越界返回空串 —— 固件包里的字段可能是截断的，解析层不该因此 panic。
pub fn fixed_string(bytes: &[u8], offset: usize, length: usize) -> String {
    let Some(slice) = bytes.get(offset..offset + length) else {
        return String::new();
    };
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_string()
}

/// 取绝对路径字符串；`canonicalize` 失败（文件不存在等）时退回原样字符串。
///
/// 只用于「同一路径的两种写法算不算同一个」这类比较，不做 IO 校验。
pub fn canonical_string(path: &Path) -> String {
    fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_string_stops_at_nul_and_trims() {
        let bytes = b"  abc\0def";
        assert_eq!(fixed_string(bytes, 0, 8), "abc");
        assert_eq!(fixed_string(bytes, 2, 3), "abc");
        assert_eq!(fixed_string(bytes, 0, 100), "");
        assert_eq!(fixed_string(b"abc", 5, 2), "");
    }

    #[test]
    fn canonical_string_falls_back_for_missing_path() {
        let missing = Path::new(r"E:\definitely\not\exist\kun-probe");
        assert_eq!(canonical_string(missing), missing.to_string_lossy());
    }
}
