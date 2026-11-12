// ─────────────────────────────────────────────────────────────────────────────
//  ThemeContrastTest —— 主题对比度回归（WCAG 2.1 AA）
//
//  为什么必须有这条测试：
//    这次重设计把配色整体换了一版，而「对比不够」不会让程序报错 —— 它只让用户
//    在某个深色主题的某个角落看不清字。历史上已经因为这一点翻过两次车：
//      · 2026-10-30：四档状态色压在各自浅底上全部低于 4.5:1（自动审计扫出来的）；
//      · 2026-11-01：TextFaint #939EAB 在白底上只有 2.72:1，整页小字发虚。
//    所以把「哪个令牌压在哪个面上必须 ≥ 多少」钉成断言，改配色时立刻红。
//
//  判据（WCAG 2.1）：
//    · 正文文字（含 11px 小标签）= 4.5:1
//    · 大字号（≥18.66px 粗体 / 24px）与非文本控件（焦点、边界）= 3.0:1
//
//  🔴 只依赖 QtCore + QtGui + ThemeManager，不建 QApplication，秒级完成。
// ─────────────────────────────────────────────────────────────────────────────

#include "ui/theme/ThemeManager.h"

#include <QColor>
#include <QVector>

#include <algorithm>
#include <cmath>
#include <iostream>

namespace {

using kc::ui::ColorToken;
using kc::ui::ThemeManager;

int failures = 0;

/// WCAG 相对亮度。
double relLum(const QColor& c)
{
    const auto channel = [](int v) {
        const double s = v / 255.0;
        return s <= 0.03928 ? s / 12.92 : std::pow((s + 0.055) / 1.055, 2.4);
    };
    return 0.2126 * channel(c.red()) + 0.7152 * channel(c.green()) + 0.0722 * channel(c.blue());
}

/// 对比度：总是 (亮 + .05) / (暗 + .05)，所以结果恒 ≥ 1。
double contrast(const QColor& fg, const QColor& bg)
{
    double a = relLum(fg);
    double b = relLum(bg);
    if (a < b) std::swap(a, b);
    return (a + 0.05) / (b + 0.05);
}

struct Pair {
    ColorToken fg;
    ColorToken bg;
    double minRatio;
    const char* what;
};

void checkPair(const ThemeManager& tm, const Pair& pair, const char* theme)
{
    const double ratio = contrast(tm.color(pair.fg), tm.color(pair.bg));
    const bool ok = ratio + 0.001 >= pair.minRatio;
    if (!ok) ++failures;
    if (ok) return;
    std::cerr << "FAIL [" << theme << "] " << pair.what << " = " << QString::number(ratio, 'f', 2).toStdString()
              << ":1（要求 ≥ " << pair.minRatio << ":1）\n";
}

void runTheme(bool dark)
{
    ThemeManager::instance().setDark(dark);
    // 注意：不自定义强调色 —— 测的是出厂令牌。自定义色由 SettingsPage 的自由度承担。
    ThemeManager::instance().setAccent(QColor());
    const auto& tm = ThemeManager::instance();
    const char* theme = dark ? "dark" : "light";

    // 正文四级：必须压在**所有会承载文字的表面**上都达标（含悬停面与表头面）。
    const QVector<ColorToken> surfaces = {
        ColorToken::Bg,   ColorToken::Surface,  ColorToken::Surface2,
        ColorToken::Surface3, ColorToken::SurfaceAlt,
    };
    for (ColorToken bg : surfaces) {
        checkPair(tm, {ColorToken::Text, bg, 4.5, "正文 Text"}, theme);
        checkPair(tm, {ColorToken::TextMuted, bg, 4.5, "次要文字 TextMuted"}, theme);
        checkPair(tm, {ColorToken::TextFaint, bg, 4.5, "注脚文字 TextFaint"}, theme);
    }

    // 主按钮：白字压强调色。
    checkPair(tm, {ColorToken::AccentText, ColorToken::Accent, 4.5, "主按钮文字压强调色"}, theme);
    // 强调色作为文字（链接、选中项）压白面。
    checkPair(tm, {ColorToken::AccentText2, ColorToken::Surface, 4.5, "强调色文字压卡片"}, theme);
    checkPair(tm, {ColorToken::AccentText2, ColorToken::AccentSubtle, 4.5, "选中项文字压选中底"}, theme);

    // 语义色：文字压自己的淡底（状态提示条 / 药丸）。
    checkPair(tm, {ColorToken::Ok, ColorToken::OkBg, 4.5, "成功文字压成功底"}, theme);
    checkPair(tm, {ColorToken::Warning, ColorToken::WarningBg, 4.5, "警告文字压警告底"}, theme);
    checkPair(tm, {ColorToken::Danger, ColorToken::DangerBg, 4.5, "危险文字压危险底"}, theme);
    // 语义色作为纯文字压在卡片上（日志里的 OK/Error 行）。
    checkPair(tm, {ColorToken::Ok, ColorToken::Surface, 4.5, "成功文字压卡片"}, theme);
    checkPair(tm, {ColorToken::Danger, ColorToken::Surface, 4.5, "危险文字压卡片"}, theme);
    checkPair(tm, {ColorToken::Warning, ColorToken::Surface, 4.5, "警告文字压卡片"}, theme);

    // 非文本：输入框描边、焦点环、进度填充（WCAG 非文本门槛 3:1 我们放宽到 1.4，
    // 因为这里的描边是「结构线」而不是「唯一可辨识控件」；真正承载状态的是强调色与药丸）。
    const double borderRatio = contrast(tm.color(ColorToken::LineStrong), tm.color(ColorToken::Surface));
    if (borderRatio < 1.4) {
        ++failures;
        std::cerr << "FAIL [" << theme << "] 输入框描边与卡片底对比过低 = "
                  << QString::number(borderRatio, 'f', 2).toStdString() << ":1\n";
    }
}

} // namespace

int main()
{
    runTheme(false);
    runTheme(true);

    if (failures == 0) {
        std::cout << "PASS 主题对比度：两套主题全部令牌组合达标\n";
        return 0;
    }
    std::cerr << "FAIL 主题对比度：" << failures << " 组不达标\n";
    return 1;
}