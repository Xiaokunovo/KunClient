//! MTK 模块的合规契约测试。
//!
//! ## 背景
//!
//! 仓库根 `docs/COMPLIANCE.md` §3.1 承诺「不提供清除 FRP、解锁账号锁或
//! 绕过激活验证的功能」。§3.4 补充了 MTK exploit 框架的边界：
//! **只提供契约与占位实现，不含任何利用逻辑或设备侧载荷**。
//!
//! 这些承诺靠人工维护容易漂移 —— 有人加个 `payload.bin` 或写个
//! `patch_heap()` 就破了，但没人会记得回来改文档。这条测试把它机械化。
//!
//! ## 三条红线
//!
//! 1. MTK 模块里不能出现 FRP / 账号锁绕过；
//! 2. exploit 框架里不能出现设备 I/O（占位实现必须「不发任何命令」）；
//! 3. exploit 框架里不能出现内嵌二进制载荷（`include_bytes!`）。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

/// MTK 新增模块清单。
const MTK_MODULES: [&str; 4] = [
    "src/storage.rs",
    "src/boot_control.rs",
    "src/exploit.rs",
    "src/crypto.rs",
];

/// MTK 模块里不能出现 FRP 绕过相关标识。
///
/// ⚠ 只查**代码标识**（函数名/常量名），不查注释 —— 注释里说明
/// 「本模块不做 FRP 绕过」是必要的 documenting。
#[test]
fn mtk_modules_have_no_frp_bypass() {
    for module in MTK_MODULES {
        let src = read(module);
        for (i, line) in src.lines().enumerate() {
            let trimmed = line.trim();
            // 跳过注释行
            if trimmed.starts_with("//") {
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            for needle in ["remove_frp", "clear_frp", "frp_clear", "bypass_frp"] {
                assert!(
                    !lower.contains(needle),
                    "{module}:{} 出现 FRP 绕过标识 `{needle}` —— 违反 COMPLIANCE §3.1\n  {trimmed}",
                    i + 1
                );
            }
        }
    }
}

/// exploit 框架里不能有设备 I/O。
///
/// 占位实现必须**不发任何命令**。如果将来有人往占位里加了 `transport.write_all`，
/// 就意味着「框架自带了利用动作」—— 违反 §3.4。
#[test]
fn exploit_placeholders_perform_no_device_io() {
    let src = read("src/exploit.rs");
    for (i, line) in src.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        for needle in [
            "write_all",
            "read_exact",
            "send_command",
            "transport.",
            "serial",
            "usb",
            "exec_cmd",
        ] {
            assert!(
                !trimmed.to_ascii_lowercase().contains(needle),
                "exploit.rs:{} 出现设备 I/O 调用 `{needle}` —— 占位实现不得读写设备（COMPLIANCE §3.4）\n  {trimmed}",
                i + 1
            );
        }
    }
}

/// exploit 框架里不能内嵌二进制载荷。
///
/// penumbra 的 exploit 实现里有 `include_bytes!("...payload.bin")`（真实载荷）。
/// 我们**不允许**这样 —— 框架只留契约与占位，载荷由宿主在运行时提供。
#[test]
fn exploit_framework_embeds_no_binary_payload() {
    let src = read("src/exploit.rs");
    for (i, line) in src.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        assert!(
            !trimmed.contains("include_bytes!"),
            "exploit.rs:{} 内嵌了二进制载荷 —— 框架不得自带设备侧载荷（COMPLIANCE §3.4）\n  {trimmed}",
            i + 1
        );
        assert!(
            !trimmed.contains("include_bytes"),
            "exploit.rs:{} 内嵌了二进制载荷 —— 框架不得自带设备侧载荷（COMPLIANCE §3.4）\n  {trimmed}",
            i + 1
        );
    }
}

/// 新增模块里不能有硬编码的设备地址表。
///
/// 真实利用算法必然包含「哪个地址打什么补丁」这类表。框架层不允许有。
#[test]
fn mtk_modules_contain_no_exploit_address_tables() {
    for module in MTK_MODULES {
        let src = read(module);
        // 找形如 `0x100A00` 这样的大块十六进制常量（≥ 6 位十六进制）
        for (i, line) in src.lines().enumerate() {
            let trimmed = line.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            for token in trimmed.split(|c: char| !c.is_ascii_hexdigit() && c != 'x' && c != 'X') {
                let hex = token.trim_start_matches("0x").trim_start_matches("0X");
                if hex.len() >= 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                    // 排除常见的协议常量（非地址）
                    let known_constants = [
                        "42414342", // bootctrl magic
                        "4d4d4d4d", // seccfg start magic
                        "45454545", // seccfg end magic
                    ];
                    if !known_constants.contains(&hex.to_ascii_lowercase().as_str()) {
                        panic!(
                            "{module}:{} 出现疑似地址的常量 0x{hex} —— 模块层不应有设备地址表（COMPLIANCE §3.4）\n  {trimmed}",
                            i + 1
                        );
                    }
                }
            }
        }
    }
}

/// seccfg 的解锁变体必须保留 `enc_hash`。
///
/// 改哈希会让设备认为签名不匹配而卡在开机画面 —— 那是**变砖**，
/// 比不解锁更糟。保留式修改是唯一安全的做法（COMPLIANCE §3.5）。
#[test]
fn seccfg_unlock_preserves_hash() {
    let src = read("src/boot_control.rs");
    let start = src
        .find("pub fn unlocked_variant")
        .expect("缺少 unlocked_variant");
    let body: String = src[start..].chars().take(400).collect();
    assert!(
        body.contains("self.clone()"),
        "unlocked_variant 必须基于 clone 修改（保留原字段）"
    );
    assert!(
        !body.contains("enc_hash = [0"),
        "unlocked_variant 绝不能清空 enc_hash"
    );
    assert!(
        !body.contains("enc_hash: [0u8; 32]"),
        "unlocked_variant 绝不能替换 enc_hash"
    );
}

/// 声明「只参考不复制」的来源注释必须在每个参考 penumbra 的模块里。
///
/// AGPL-3.0 §5 要求保留显著声明；而且没写清楚来源的话，
/// 后人分不清哪些是抄的、哪些是原创的。
#[test]
fn penumbra_referenced_modules_declare_provenance() {
    for module in ["src/storage.rs", "src/boot_control.rs", "src/exploit.rs", "src/crypto.rs"] {
        let src = read(module);
        assert!(
            src.contains("penumbra"),
            "{module} 参考了 penumbra 却没有注明来源 —— AGPLv3 §5 要求保留声明"
        );
        assert!(
            src.contains("AGPL"),
            "{module} 必须写明来源许可"
        );
        assert!(
            src.contains("不复制代码") || src.contains("不复制"),
            "{module} 必须说明是「参考思路、独立实现」"
        );
    }
}
