//! 界面文字契约：
//! 1. 渲染层不额外给所有字形加粗（2026-12-27「字太粗」的直接原因）；
//! 2. 辅助文字在暖纸底上保持可读，不会淡成“白字”。

use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

fn channel(v: u8) -> f64 {
    let s = f64::from(v) / 255.0;
    if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
}

fn luminance(rgb: (u8, u8, u8)) -> f64 {
    0.2126 * channel(rgb.0) + 0.7152 * channel(rgb.1) + 0.0722 * channel(rgb.2)
}

fn contrast(a: (u8, u8, u8), b: (u8, u8, u8)) -> f64 {
    let (l1, l2) = if luminance(a) >= luminance(b) {
        (luminance(a), luminance(b))
    } else {
        (luminance(b), luminance(a))
    };
    (l1 + 0.05) / (l2 + 0.05)
}

#[test]
fn glyphs_are_not_globally_emboldened_by_a_femtovg_patch() {
    // 根因：曾把 femtovg 按路径换成一个全局 embolden(+0.32px/+0.10px) 的副本，
    // 于是 400 字重也像粗体、笔画发糊。这里锁死：不用该补丁，文本光栅化保留原始字重。
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cargo = std::fs::read_to_string(workspace.join("Cargo.toml")).expect("读取工作区 Cargo.toml");
    assert!(!cargo.contains("femtovg = { path = \"third_party/femtovg\" }"), "不要再启用全局加粗的 femtovg 路径补丁");
    assert!(!cargo.contains("EMBOLDEN_REGULAR"), "全局字形加粗参数不能留在设计说明里被重新启用");

    let femtovg_text = std::fs::read_to_string(workspace.join("third_party/femtovg/src/text.rs"))
        .expect("读取 third_party/femtovg/src/text.rs");
    assert!(!femtovg_text.contains(".embolden("), "swash 光栅化不能再给所有字形统一加粗");

    // 界面只保留正常的设计字重：不靠把 400 调到 500、把 500 调到 600 来“补偿浓度”。
    let theme = read("ui/theme/theme.slint");
    assert!(theme.contains("out property <string> font-family:"), "字体族应保留可选映射");
    assert!(theme.contains("\"Microsoft YaHei UI\""), "默认界面字体不应改成其他字族");
}

#[test]
fn muted_and_faint_text_keep_readable_contrast_on_warm_paper_and_dark_theme() {
    let theme = read("ui/theme/theme.slint");
    for line in [
        "out property <color> text-muted: dark ? #C1CBD8 : #43505F;",
        "out property <color> text-faint: dark ? #A7B3C4 : #5A6572;",
    ] {
        assert!(theme.contains(line), "辅助文字颜色必须使用显式实色，避免半透明叠暖底变白：{line}");
    }

    // 浅色实色直接按亮度算对比度；深色同理。阈值 4.5:1 对应 WCAG AA 的正文标准。
    for (fg, bg, label) in [
        ((0x43, 0x50, 0x5F), (0xF6, 0xE7, 0xDB), "浅色 muted / 暖纸底"),
        ((0x5A, 0x65, 0x72), (0xF6, 0xE7, 0xDB), "浅色 faint / 暖纸底"),
        ((0x5A, 0x65, 0x72), (0xFF, 0xFB, 0xF5), "浅色 faint / 卡片底"),
        ((0x43, 0x50, 0x5F), (0xFF, 0xFB, 0xF5), "浅色 muted / 卡片底"),
        ((0xC1, 0xCB, 0xD8), (0x24, 0x16, 0x14), "深色 muted / 卡片底"),
        ((0xA7, 0xB3, 0xC4), (0x1A, 0x0E, 0x0C), "深色 faint / 背景"),
    ] {
        let ratio = contrast(fg, bg);
        assert!(ratio >= 4.5, "{label} 对比度 {ratio:.2}:1 低于 4.5:1");
    }
}
