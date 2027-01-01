//! 小米 `<sig>` 认证的内置免授权签名。
//!
//! ## 来源
//!
//! 5 条十六进制签名取自两份参考实现，二者逐字节一致（按 `sig1..sig5` 顺序）：
//!
//! - **edl9008**：`src/xiaomi.cpp` 的 `kSigHex` / `rust/src/xiaomi.rs` 的 `SIG_HEX`，
//!   注释标明来自高通工具箱 `QCEDLSENDFH-MI_NOAUTH` 流程的 `sig1..sig5`；
//! - **Shawu Tool**：`ShawuTool/Services/QC9008/MiAuth.cs` 的 `XIAOMI_AUTH_SIGNATURES`。
//!
//! 之前这里放的是 GeekFlashCore 的 5 条 Base64 串（顺序不同、解码前还要做两处字符修正）；
//! 现改为直接使用参考工具里的 5 条原始十六进制签名，顺序也与参考工具一致。
//! 完整来源声明见仓库根目录的 `THIRD_PARTY-NOTICES-COPIED-CODE.md`。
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
//!
//! 但正因为是写死的，**日志里绝不能打印签名内容**（含片段）：
//! 那等于把认证材料公开。只打印序号。

/// 小米签名固定 256 字节（2048 位 RSA）。
pub const SIGNATURE_LENGTH: usize = 256;

/// 内置免授权签名（十六进制原串，每条 512 个字符 = 256 字节）。
///
/// 顺序与 edl9008 `authNoAuth` / Shawu Tool `SendMiAuthAsync` 完全一致：`sig1..sig5`。
pub const BUILTIN_SIGNATURES: [&str; 5] = [
    // sig1
    "BF35D6013A39D6166BE0387E6B9B00FD0E096283F811EDE81594866CF676B41B1A32EA67FBAB4F6D90E45C944B53302A1DA32D94F30A68E1EB116672B02920089AA938F91464D6926C42A93D0EAE88E549A49C00FCF9B1B89EF68A7CD23DEBEB88C01D850ACD52A832BB80134C4B0E2A7A1422E2530C19B309EBA1FF7E123A34DD3B83DCFACDCE45F303D135FE58899E531E1CF7155D48BFF18AB3E5FC1A2E85FBB015DE2A3CFC8EE51AA453F7DEBC4A095861DA1637C8DF4D9CF64EC4A5F45486AD73FB036965B94E1EE8F4077FFB54E90AF0AB52BF02E499517FB7D1028ABCBA1B98951843B2A8C964B4D94801BAF630C6179FA6F86371830A484F2792D491",
    // sig2
    "600000010800936E3A8E573CAD07C167644B61217835D85AD4FDDB7D840A2B7225432FCDA13A7C192CFA979ED16517E6970B1B07DF6C516FEC81F6968FCF7FFDDBC397A162C2CA3E5D76124AA1769F1B2164B39B76930B4CC67519F7F339877677F4E8AF25828682BCBF4E593A57E7E30532699253E0B1CC5D9D0D554AF2BD46D56F18D6E5290BA4A0CAC2431F9F19C4C1A39D7664FFAB48A9E11A559386819835B84DF5675E70D25FDB5123E7B040FE21108F0AE6D7D9D267F2C9C61AD054C68493DC4D33F74D0CF2D4AADCD430152DB67C22A181AD6D7761637F70CBDA884CDC11337203837790E6845CA5A8767930B9C26FDA71272564CA34763D352F5FE4",
    // sig3
    "936E3A8E573CAD07C167644B61217835D85AD4FDDB7D840A2B7225432FCDA13A7C192CFA979ED16517E6970B1B07DF6C516FEC81F6968FCF7FFDDBC397A162C2CA3E5D76124AA1769F1B2164B39B76930B4CC67519F7F339877677F4E8AF25828682BCBF4E59600000110532699253E0B1CC5D9D0D554AF2BD46D56F18D6E5290BA4A0CAC2431F9F19C4C1A39D7664FFAB48A9E11A559386819835B84DF5675E70D25FDB5123E7B040FE21108F0AE6D7D9D267F2C9C61AD054C68493DC4D33F74D0CF2D4AADCD430152DB67C22A181AD6D7761637F70CBDA884CDC11337203837790E6845CA5A8767930B9C26FDA71272564CA34763D352F5FE42AB738FB38A5",
    // sig4
    "936E3A8E573CAD07C167644B61217835D85AD4FDDB7D840A2B7225432FCDA13A7C192CFA979ED16517E6970B1B07DF6C516FEC81F6968FCF7FFDDBC397A162C2CA3E5D76124AA1769F1B2164B39B76930B4CC67519F7F339877677F4E8AF25828682BCBF4E593A57E7E30532699253E0B1CC5D9D0D554AF2BD46D56F18D6E5290BA4A0CAC2431F9F19C4C1A39D7664FFAB48A9E11A559386819835B84DF5675E70D25FDB5123E7B040FE21108F0AE6D7D9D267F2C9C61AD054C68493DC4D33F74D0CF2D4AADCD430152DB67C22A181AD6D7761637F70CBDA884CDC11337203837790E6845CA5A8767930B9C26FDA71272564CA34763D352F5FE42AB738FB38A5",
    // sig5
    "936E3A8E573CAD07C167644B61217835D85AD4FDDB7D840A2B7225432FCDA13A7C192CFA979ED16517E6970B1B07DF6C516FEC81F6968FCF7FFDDBC397A162C2CA3E5D76124AA1769F1B2164B39B76930B4CC67519F7F339877677F4E8AF25828682BCBF4E59600000020532699253E0B1CC5D9D0D554AF2BD46D56F18D6E5290BA4A0CAC2431F9F19C4C1A39D7664FFAB48A9E11A559386819835B84DF5675E70D25FDB5123E7B040FE21108F0AE6D7D9D267F2C9C61AD054C68493DC4D33F74D0CF2D4AADCD430152DB67C22A181AD6D7761637F70CBDA884CDC11337203837790E6845CA5A8767930B9C26FDA71272564CA34763D352F5FE42AB738FB38A5",
];

/// 把一条十六进制内置签名解码成 256 字节。
///
/// 返回 `None` 表示该条不是合法十六进制或长度不对（数据错误，跳过而不是 panic）。
pub fn decode_builtin(encoded: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = encoded
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.len() != SIGNATURE_LENGTH * 2 || clean.len() % 2 != 0 {
        return None;
    }
    fn nibble(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    let mut out = Vec::with_capacity(SIGNATURE_LENGTH);
    for pair in clean.chunks_exact(2) {
        let hi = nibble(pair[0])?;
        let lo = nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

/// 这个芯片是否可能适用内置签名（骁龙 888 及更早）。
///
/// 这是**唯一判据**：弹窗提示与自动重试都调用它。
/// 骁龙 888 之后（SM8450 及更新平台）签名绑定设备 challenge，不再适用；
/// 未知芯片（`None` / 识别不了的 msm_id）一律返回 `false` —— 不盲试，
/// 避免在新机型上反复发签名导致无法读取存储芯片 / 字库信息。
pub fn chip_may_use_builtin(chip: &str) -> bool {
    matches!(
        chip,
        "SM8150" | "SM8250" | "SM8350" | "SDM845" | "SM7150" | "SM7250" | "SM7125" | "SM6115"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 五条内置签名都要是 512 个十六进制字符，并能解出 256 字节。
    #[test]
    fn every_builtin_signature_decodes_to_256_bytes() {
        for (index, encoded) in BUILTIN_SIGNATURES.iter().enumerate() {
            assert_eq!(
                encoded.len(),
                SIGNATURE_LENGTH * 2,
                "第 {index} 条应是 {} 个十六进制字符",
                SIGNATURE_LENGTH * 2
            );
            let bytes = decode_builtin(encoded)
                .unwrap_or_else(|| panic!("第 {index} 条内置签名解码失败"));
            assert_eq!(
                bytes.len(),
                SIGNATURE_LENGTH,
                "第 {index} 条长度应为 {SIGNATURE_LENGTH}，实际 {}",
                bytes.len()
            );
        }
    }

    /// 顺序与 edl9008 / Shawu Tool 一致（sig1..sig5），且五条互不相同。
    #[test]
    fn builtin_signatures_keep_reference_order() {
        let decoded: Vec<Vec<u8>> = BUILTIN_SIGNATURES
            .iter()
            .map(|s| decode_builtin(s).expect("内置签名应可解码"))
            .collect();
        assert_eq!(&decoded[0][..8], &[0xBF, 0x35, 0xD6, 0x01, 0x3A, 0x39, 0xD6, 0x16], "sig1");
        assert_eq!(&decoded[1][..8], &[0x60, 0x00, 0x00, 0x01, 0x08, 0x00, 0x93, 0x6E], "sig2");
        assert_eq!(&decoded[2][..8], &[0x93, 0x6E, 0x3A, 0x8E, 0x57, 0x3C, 0xAD, 0x07], "sig3");
        assert_eq!(&decoded[3][..8], &[0x93, 0x6E, 0x3A, 0x8E, 0x57, 0x3C, 0xAD, 0x07], "sig4");
        assert_eq!(&decoded[4][..8], &[0x93, 0x6E, 0x3A, 0x8E, 0x57, 0x3C, 0xAD, 0x07], "sig5");
        for i in 0..decoded.len() {
            for j in (i + 1)..decoded.len() {
                assert_ne!(decoded[i], decoded[j], "第 {i} 与第 {j} 条不应重复");
            }
        }
    }

    #[test]
    fn rejects_bad_hex() {
        assert!(decode_builtin("not hex at all!!!").is_none());
        assert!(decode_builtin("AAAA").is_none(), "长度不对应拒绝");
        assert!(decode_builtin("").is_none());
        assert!(decode_builtin(&"Z".repeat(SIGNATURE_LENGTH * 2)).is_none());
        // 合法长度的非法字符应拒绝
        let mut bad = BUILTIN_SIGNATURES[0].to_string();
        bad.replace_range(0..1, "G");
        assert!(decode_builtin(&bad).is_none());
    }

    #[test]
    fn chip_hint_covers_888_and_earlier() {
        assert!(chip_may_use_builtin("SM8350"), "888 应适用");
        assert!(chip_may_use_builtin("SM8250"), "865 应适用");
        assert!(!chip_may_use_builtin("SM8450"), "8 Gen 1 不应适用");
        assert!(!chip_may_use_builtin("SM8550"), "8 Gen 2 不应适用");
        assert!(!chip_may_use_builtin("SM8650"), "8 Gen 3 不应适用");
        assert!(!chip_may_use_builtin("SM8750"), "8 Elite 不应适用");
        assert!(!chip_may_use_builtin("001CA0E1"), "未知芯片按不适用处理（不盲试）");
        assert!(!chip_may_use_builtin(""), "空芯片线索不盲试");
    }

    /// 来源声明文件必须存在且包含来源信息。
    #[test]
    fn license_notice_exists_and_names_source() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("应能定位到 src/beta-1.0");
        let notice = root.join("THIRD_PARTY-NOTICES-COPIED-CODE.md");
        let text = std::fs::read_to_string(&notice)
            .unwrap_or_else(|e| panic!("声明文件缺失 {}：{e}", notice.display()));
        assert!(
            text.contains("edl9008") && text.contains("Shawu Tool"),
            "声明必须写明来源项目名"
        );
        assert!(
            text.contains("QCEDLSENDFH-MI_NOAUTH"),
            "声明必须写明原始流程"
        );
        assert!(
            text.contains("xiaomi_sig.rs"),
            "声明必须写明使用位置"
        );
    }
}
