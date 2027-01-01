//! 小米 `<sig>` 认证的内置兼容签名。
//!
//! ## 来源与许可
//!
//! 签名数据来自 **GeekFlashCore**（<https://gitee.com/geekflashtool/GeekFlashCore>，
//! AGPL-3.0），`src/GeekFlashCore.Protocol.Qcom/Vendors/Xiaomi/XiaomiAuthentication.cs`
//! 的 `BuiltInSignatures`。该项目的注释说明它们「用于参考小米 EDL 流程的兼容签名，
//! 按顺序尝试、从不写入日志」。
//!
//! 🔴 **许可证提醒**：AGPL-3.0 与本项目的 GPL-3.0 相容（AGPLv3 可并入 GPLv3 作品），
//! 但**必须**保留来源与许可声明，否则是许可证违规。完整声明见仓库根目录的
//! `src/rust2/THIRD_PARTY-NOTICES-COPIED-CODE.md`；打包脚本也会检查该文件随包分发。
//!
//! ## 适用范围（重要限制）
//!
//! 这组签名只对 **Snapdragon 888 及更早**的小米/红米机型有效。
//! 原因：早期 Firehose 只校验「是不是已知的合法签名」，不把签名绑定到
//! 具体的设备 challenge，所以一组通用签名能过多个机型。
//!
//! **8 Gen 1（SM8450）及之后改了校验方式**，这组签名不再有效 ——
//! 那些机型必须让用户提供自己的签名（签名与 challenge 绑定）。
//!
//! ## 为什么写死在代码里
//!
//! 它们是**静态常量**，与设备无关、不需要联网、不需要用户操作。
//! 对 888 及更早的机型，用户插上设备点一下就能过认证 —— 这是最好的体验。
//! 如果不内置，每个用户都得自己去搜这些 base64 串。
//!
//! 但正因为是写死的，**日志里绝不能打印签名内容**（含片段）：
//! 那等于把认证材料公开。只打印序号。

/// 小米签名固定 256 字节（2048 位 RSA）。
pub const SIGNATURE_LENGTH: usize = 256;

/// 内置兼容签名（Base64 原串）。
///
/// 顺序有意义：从最通用的开始，命中即停。前几个是最常见的 888/870 机型。
pub const BUILTIN_SIGNATURES: [&str; 5] = [
    "vzXWATo51hZr4Dh+a5sA/Q4JYoP4Ee3oFZSGbPZ2tBsaMupn+6tPbZDkXJRLUzAqHaMtlPMKaOHrEWZysCkgCJqpOPkUZNaSbEKpPQ6uiOVJpJwA/PmxuJ72inzSPevriMAdhQrNUqgyu4ATTEsOKnoUIuJTDBmzCeuh/34SOjTdO4Pc+s3ORfMD0TX+WImeUx4c9xVdSL/xirPl/BouhfuwFd4qPPyO5RqkU/fevEoJWGHaFjfI302c9k7EpfRUhq1z+wNpZblOHujB0/3/7VOkK8KtSvwLkmVF/t9ECiry6G5iVGEOyqMlktNlIAbr2MMYXn6b4Y3GDCkhPJ5LUkQ==",
    "k246jlc8rQfBZ2RLYSF4Ndha1P3bfYQKK3IlQy/NoTp8GSz6l57RZRfmlwsbB99sUW/sgfaWj89//dvDl6Fiwso+XXYSSqF2nxshZLObdpMLTMZ1GffzOYd2d/ToryWChoK8v05ZOlfn4wUyaZJT4LHMXZ0NVUryvUbVbxjW5SkLpKDKwkMfnxnEwaOddmT/q0ip4RpVk4aBmDW4TfVnXnDSX9tRI+ewQP4hEI8K5tfZ0mfyycYa0FTGhJPcTTP3TQzy1Krc1DAVLbZ8IqGBrW13YWN/cMvaiEzcETNyA4N3kOaEXKWodnkwucJv2nEnJWTKNHY9NS9f5Cq3OPs4pQ==",
    "k246jlc8rQfBZ2RLYSF4Ndha1P3bfYQKK3IlQy/NoTp8GSz6l57RZRfmlwsbB99sUW/sgfaWj89//dvDl6Fiwso+XXYSSqF2nxshZLObdpMLTMZ1GffzOYd2d/ToryWChoK8v05ZYAAAEQUyaZJT4LHMXZ0NVUryvUbVbxjW5SkLpKDKwkMfnxnEwaOddmT/q0ip4RpVk4aBmDW4TfVnXnDSX9tRI+ewQP4hEI8K5tfZ0mfyycYa0FTGhJPcTTP3TQzy1Krc1DAVLbZ8IqGBrW13YWN/cMvaiEzcETNyA4N3kOaEXKWodnkwucJv2nEnJWTKNHY9NS9f5Cq3OPs4pQ==",
    "k246jlc8rQfBZ2RLYSF4Ndha1P3bfYQKK3IlQy/NoTp8GSz6l57RZRfmlwsbB99sUW/sgfaWj89//dvDl6Fiwso+XXYSSqF2nxshZLObdpMLTMZ1GffzOYd2d/ToryWChoK8v05ZYAAAAgUyaZJT4LHMXZ0NVUryvUbVbxjW5SkLpKDKwkMfnxnEwaOddmT/q0ip4RpVk4aBmDW4TfVnXnDSX9tRI+ewQP4hEI8K5tfZ0mfyycYa0FTGhJPcTTP3TQzy1Krc1DAVLbZ8IqGBrW13YWN/cMvaiEzcETNyA4N3kOaEXKWodnkwucJv2nEnJWTKNHY9NS9f5Cq3OPs4pQ==",
    "YAAAAQgAk246jlc8rQfBZ2RLYSF4Ndha1P3bfYQKK3IlQy/NoTp8GSz6l57RZRfmlwsbB99sUW/sgfaWj89//dvDl6Fiwso+XXYSSqF2nxshZLObdpMLTMZ1GffzOYd2d/ToryWChoK8v05ZOlfn4wUyaZJT4LHMXZ0NVUryvUbVbxjW5SkLpKDKwkMfnxnEwaOddmT/q0ip4RpVk4aBmDW4TfVnXnDSX9tRI+ewQP4hEI8K5tfZ0mfyycYa0FTGhJPcTTP3TQzy1Krc1DAVLbZ8IqGBrW13YWN/cMvaiEzcETNyA4N3kOaEXKWodnkwucJv2nEnJWTKNHY9NS9f5Cq3OPs4pQ==",
];

/// 解码第 `index` 个内置签名。
///
/// 上游实现（GeekFlashCore `DecodeBuiltInSignature`）对 **#0** 和 **#4** 各做了一次
/// 字符串替换 —— 那两处是原作者在搬运时修正的笔误（原始串里有个字符被另一个版本
/// 的签名串污染了）。这里照搬，否则解码出来的 256 字节有错，设备一定拒绝。
///
/// 返回 `None` 表示该条解码失败或长度不对（数据错误，跳过而不是 panic）。
pub fn decode_builtin(index: usize, encoded: &str) -> Option<Vec<u8>> {
    let mut text = encoded.to_string();
    // 与上游 DecodeBuiltInSignature 完全一致的两处修正
    match index {
        0 => text = text.replace("ZblOHujB0/3/7", "ZblOHuj0B3/7"),
        4 => text = text.replace("NS9f5Cq3OPs4pQ==", "NS9f5A=="),
        _ => {}
    }
    let bytes = base64_decode(&text)?;
    if bytes.len() != SIGNATURE_LENGTH {
        return None;
    }
    Some(bytes)
}

/// 最小 Base64 解码（标准字母表 + `=` 填充）。
///
/// 不引第三方 crate：整个项目只在这里需要 base64，为 40 行代码加一个依赖不值得，
/// 而且解码逻辑越简单越不容易出安全漏洞。
fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }

    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    // 去掉尾部填充，但要记下有几个 —— 用于校验长度合法性
    let mut data = clean.as_slice();
    let mut padding = 0usize;
    while let [rest @ .., b'='] = data {
        data = rest;
        padding += 1;
    }
    if padding > 2 {
        return None;
    }
    if (data.len() + padding) % 4 != 0 {
        return None;
    }

    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let mut chunk = [0u8; 4];
    for group in data.chunks(4) {
        let mut len = group.len();
        if len == 0 {
            break;
        }
        // 最后一组可能不足 4 字节（填充已剥离）
        for (i, &byte) in group.iter().enumerate() {
            chunk[i] = value(byte)?;
        }
        for slot in chunk.iter_mut().skip(len) {
            *slot = 0;
        }
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        if len > 2 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
        }
        if len > 3 {
            out.push((chunk[2] << 6) | chunk[3]);
        }
        len = 0;
        let _ = len;
    }
    Some(out)
}

/// 这个芯片是否可能适用内置签名（888 及更早）。
///
/// 只用于**给用户提示**，不用于拦截：判断错了用户还能手动选签名，
/// 但提前说一句「这个机型内置签名可能不管用」能省很多试错。
pub fn chip_may_use_builtin(chip: &str) -> bool {
    matches!(
        chip,
        "SM8150" | "SM8250" | "SM8350" | "SDM845" | "SM7150" | "SM7250" | "SM7125" | "SM6115"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 五条内置签名都要能解出 256 字节。
    ///
    /// 这是最基础的正确性：任何一条长度不对，试到它时设备一定拒绝，
    /// 而用户看到的是「所有签名都不管用」——很难归因到某一条数据坏了。
    #[test]
    fn every_builtin_signature_decodes_to_256_bytes() {
        for (index, encoded) in BUILTIN_SIGNATURES.iter().enumerate() {
            let bytes = decode_builtin(index, encoded)
                .unwrap_or_else(|| panic!("第 {index} 条内置签名解码失败"));
            assert_eq!(
                bytes.len(),
                SIGNATURE_LENGTH,
                "第 {index} 条长度应为 {SIGNATURE_LENGTH}，实际 {}",
                bytes.len()
            );
        }
    }

    /// #0 与 #4 的修正**不是可选美化，而是必需** —— 原始串有错，必须先修正。
    ///
    /// 实测（用 Python base64 交叉验证）：
    ///   · #0 原始串 345 字符（345 % 4 == 1），**本身就不是合法 base64**；
    ///     修正后 344 字符 → 解出正好 256 字节。
    ///   · #4 原始串 352 字符 → 解出 **262 字节**（多 6 字节）；
    ///     修正后 344 字符 → 256 字节。
    ///
    /// 所以这条测试的意义是：**证明修正是必需的，不是可有可无的清理**。
    /// 如果有人「优化」掉那两行 replace，测试立刻红。
    #[test]
    fn index_zero_and_four_corrections_are_required() {
        // #0：原始串长度非法（345），我的解码器必须拒绝
        assert_eq!(
            BUILTIN_SIGNATURES[0].len() % 4,
            1,
            "#0 原始串长度 345，不是 4 的倍数 —— 这就是为什么必须修正"
        );
        assert!(
            base64_decode(BUILTIN_SIGNATURES[0]).is_none(),
            "#0 未修正应解码失败（非法 base64）"
        );
        let fixed0 = decode_builtin(0, BUILTIN_SIGNATURES[0]).expect("修正后应能解码");
        assert_eq!(fixed0.len(), SIGNATURE_LENGTH, "#0 修正后必须是 256 字节");

        // #4：原始串长度合法但多解出 6 字节，修正后才对
        let raw4 = base64_decode(BUILTIN_SIGNATURES[4]).expect("#4 原串长度合法");
        assert_eq!(
            raw4.len().saturating_sub(SIGNATURE_LENGTH),
            6,
            "#4 未修正时比 256 多 6 字节（实测 262）"
        );
        let fixed4 = decode_builtin(4, BUILTIN_SIGNATURES[4]).expect("修正后应能解码");
        assert_eq!(fixed4.len(), SIGNATURE_LENGTH, "#4 修正后必须是 256 字节");
        assert_ne!(raw4, fixed4, "#4 的修正应改变解码结果");
    }

    #[test]
    fn rejects_bad_base64() {
        assert!(decode_builtin(1, "not base64 at all!!!").is_none());
        assert!(decode_builtin(1, "AAAA").is_none(), "长度不对应拒绝");
        assert!(decode_builtin(1, "").is_none());
    }

    #[test]
    fn base64_roundtrip_matches_known_vectors() {
        // "Hello" → SGVsbG8=
        assert_eq!(base64_decode("SGVsbG8=").unwrap(), b"Hello");
        // 无填充的 4 字节组
        assert_eq!(base64_decode("SGVsbG8h").unwrap(), b"Hello!");
        // 空输入
        assert_eq!(base64_decode("").unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn chip_hint_covers_888_and_earlier() {
        assert!(chip_may_use_builtin("SM8350"), "888 应适用");
        assert!(chip_may_use_builtin("SM8250"), "865 应适用");
        assert!(!chip_may_use_builtin("SM8450"), "8 Gen 1 不应适用");
        assert!(!chip_may_use_builtin("SM8550"), "8 Gen 2 不应适用");
    }
    /// 许可证声明文件必须存在且包含来源信息。
    ///
    /// 签名数据来自 AGPL-3.0 的 GeekFlashCore。AGPLv3 §5 要求保留显著声明；
    /// 声明文件被误删/改名而没人发现，就是许可证违规 —— 这条测试守住它。
    #[test]
    fn license_notice_exists_and_names_source() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("应能定位到 src/rust2");
        let notice = root.join("THIRD_PARTY-NOTICES-COPIED-CODE.md");
        let text = std::fs::read_to_string(&notice)
            .unwrap_or_else(|e| panic!("声明文件缺失 {}：{e}", notice.display()));
        assert!(
            text.contains("GeekFlashCore"),
            "声明必须写明来源项目名"
        );
        assert!(
            text.contains("AGPL"),
            "声明必须写明来源许可"
        );
        assert!(
            text.contains("xiaomi_sig.rs"),
            "声明必须写明使用位置"
        );
    }}
