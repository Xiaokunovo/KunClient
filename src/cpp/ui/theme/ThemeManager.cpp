#include "ui/theme/ThemeManager.h"

#include <QApplication>
#include <QDebug>
#include <QFile>
#include <QFontDatabase>
#include <QPair>
#include <QPalette>
#include <QStringList>
#include <QVector>

#include "kc/config/AppSettings.h"

#include <algorithm>
#include <cmath>

namespace kc::ui {
namespace {

struct TokenEntry {
    ColorToken token;
    const char* key;   // QSS 键名（Theme.xxx），与 DesignTokens.xaml / ThemeManager.cs 同步
    quint32 argb;      // 0xAARRGGBB
};

/// 线性插值混合（t = 0 取 a，1 取 b）。
QColor mixColor(const QColor& a, const QColor& b, qreal t)
{
    const qreal k = std::clamp(t, 0.0, 1.0);
    return QColor(qRound(a.red() + (b.red() - a.red()) * k),
                  qRound(a.green() + (b.green() - a.green()) * k),
                  qRound(a.blue() + (b.blue() - a.blue()) * k));
}

QColor lighten(const QColor& c, qreal amount) { return mixColor(c, Qt::white, amount); }
QColor darken(const QColor& c, qreal amount) { return mixColor(c, Qt::black, amount); }

/// 把颜色往主题底色里「沉」下去，得到一块低饱和的衬底（AccentSubtle）。
/// 直接 darken 会得到同色相的深色，在浅色主题里会很脏；混底才是对的做法。
QColor tintToward(const QColor& c, const QColor& bg, qreal amount)
{
    return mixColor(bg, c, std::clamp(amount, 0.0, 1.0));
}

/// 相对亮度（WCAG 2.x）：0 = 纯黑，1 = 纯白。
qreal relativeLuminance(const QColor& c)
{
    const auto channel = [](int v) {
        qreal s = v / 255.0;
        return s <= 0.04045 ? s / 12.92 : std::pow((s + 0.055) / 1.055, 2.4);
    };
    return 0.2126 * channel(c.red()) + 0.7152 * channel(c.green()) + 0.0722 * channel(c.blue());
}

// ═════════ 深色主题（产品风 · 石墨台面）═════════
// 2026-11 重设计：表面五级靠色阶差分层，文字四级每档约 1.35 倍拉开，
// 最深一级（TextFaint）在所有承载面上都 ≥4.5:1（见 tests/ThemeContrastTest.cpp）。
const TokenEntry kDarkTokens[] = {
    {ColorToken::Bg,              "Theme.Bg",              0xFF0E1116},
    {ColorToken::BgTint,          "Theme.BgTint",          0xB00E1116},
    {ColorToken::Surface,         "Theme.Surface",         0xFF151A21},
    {ColorToken::SurfaceAlt,      "Theme.SurfaceAlt",      0xFF1A2028},
    {ColorToken::SurfaceElevated, "Theme.SurfaceElevated", 0xFF212832},
    {ColorToken::CardBg,          "Theme.CardBg",          0xFF151A21},
    {ColorToken::CardBorder,      "Theme.CardBorder",      0xFF2A313B},
    {ColorToken::Text,            "Theme.TextPrimary",     0xFFE7EBF0},
    {ColorToken::TextMuted,       "Theme.TextSecondary",   0xFFA9B4C0},
    // 🔴 2026-11 重设计：TextFaint 从 #7F8B99 提到 #8C98A6。
    //    #7F8B99 压在 SurfaceAlt(#1A2028) 上只有 4.28:1 —— 而表头、只读框、
    //    卡片底栏都用的这个面，11px 小标签正好落在那上面。
    //    提到 #8C98A6 后：压 Surface 6.3:1 / 压 SurfaceAlt 5.0:1，两档都过 AA。
    {ColorToken::TextFaint,       "Theme.TextTertiary",    0xFF8C98A6},
    {ColorToken::TextDisabled,    "Theme.TextDisabled",    0xFF5C6672},
    {ColorToken::Border,          "Theme.Border",          0xFF2A313B},
    {ColorToken::BorderSubtle,    "Theme.BorderSubtle",    0xFF232A34},
    {ColorToken::Accent,          "Theme.Accent",          0xFF6EA8FF},
    {ColorToken::Accent2,         "Theme.Accent2",         0xFF8CBDFF},
    {ColorToken::AccentText,      "Theme.AccentText",      0xFF06121F},
    {ColorToken::AccentText2,     "Theme.AccentText2",     0xFF8CBDFF},
    {ColorToken::AccentSubtle,    "Theme.AccentSubtle",    0xFF16283C},
    {ColorToken::AccentSoft,      "Theme.AccentSoft",      0x336EA8FF},
    {ColorToken::AccentHover,     "Theme.AccentHover",     0xFF8CBDFF},
    {ColorToken::AccentPressed,   "Theme.AccentPressed",   0xFF5A93E8},
    {ColorToken::AccentTint,      "Theme.AccentTint",      0xFF18202B},
    {ColorToken::AccentChipHover, "Theme.AccentChipHover", 0x59A9B4C0},
    {ColorToken::Hover,           "Theme.Hover",           0xFF1F2731},
    {ColorToken::Press,           "Theme.Press",           0xFF28313D},
    {ColorToken::Surface2,        "Theme.Surface2",        0xFF1A2028},
    {ColorToken::Surface3,        "Theme.Surface3",        0xFF212832},
    {ColorToken::Control,         "Theme.Control",         0xFF1A2028},
    {ColorToken::Track,           "Theme.Track",           0xFF262E3A},
    {ColorToken::InputBg,         "Theme.InputBg",         0xFF1A2028},
    {ColorToken::InputBorder,     "Theme.InputBorder",     0xFF2E3641},
    {ColorToken::InputHover,      "Theme.InputHover",      0xFF3D4653},
    {ColorToken::InputFocus,      "Theme.InputFocus",      0xFF6EA8FF},
    {ColorToken::LineStrong,      "Theme.LineStrong",      0xFF2E3641},
    {ColorToken::LineHover,       "Theme.LineHover",       0xFF3D4653},
    {ColorToken::LineSoft,        "Theme.LineSoft",        0xFF232A34},
    {ColorToken::Grid,            "Theme.GridLineStrong",  0xFF262E3A},
    {ColorToken::GridSoft,        "Theme.GridSoft",        0xFF202730},
    {ColorToken::Success,         "Theme.Success",         0xFF4ADE80},
    {ColorToken::SuccessBg,       "Theme.SuccessBg",       0xFF10291B},
    {ColorToken::Warning,         "Theme.Warning",         0xFFF2B44C},
    {ColorToken::WarningBg,       "Theme.WarningBg",       0xFF2B2312},
    {ColorToken::WarningText,     "Theme.WarningText",     0xFFF2B44C},
    {ColorToken::WarnBorder,      "Theme.WarnBorder",      0xFF644E1F},
    {ColorToken::WarnStrong,      "Theme.WarnStrong",      0xFFF2B44C},
    {ColorToken::Danger,          "Theme.Danger",          0xFFFF7B72},
    {ColorToken::DangerBg,        "Theme.DangerBg",        0xFF2C1717},
    {ColorToken::DangerSolid,     "Theme.DangerSolid",     0xFFE5534B},
    {ColorToken::DangerHover,     "Theme.DangerHover",     0xFFF07167},
    {ColorToken::DangerPressed,   "Theme.DangerPressed",   0xFFC93C34},
    {ColorToken::DangerDisabled,  "Theme.DangerDisabled",  0xFF7A3B38},
    {ColorToken::DangerBorder,    "Theme.DangerBorder",    0xFF6B2B28},
    {ColorToken::Ok,              "Theme.OkGreen",         0xFF4ADE80},
    {ColorToken::OkBg,            "Theme.OkGreenBg",       0xFF10291B},
    {ColorToken::OkHover,         "Theme.OkHover",         0xFF6BE896},
    {ColorToken::OkDisabled,      "Theme.OkDisabled",      0xFF2C5741},
    {ColorToken::Info,            "Theme.Info",            0xFF6EA8FF},
    {ColorToken::InfoBg,          "Theme.InfoBg",          0xFF16283C},
    {ColorToken::LogInfo,         "Theme.LogInfo",         0xFF8CBDFF},
    {ColorToken::LogSuccess,      "Theme.LogSuccess",      0xFF4ADE80},
    {ColorToken::LogWarning,      "Theme.LogWarning",      0xFFF2B44C},
    {ColorToken::LogError,        "Theme.LogError",        0xFFFF7B72},
    {ColorToken::ProgTrack,       "Theme.ProgTrack",       0xFF262E3A},
    {ColorToken::ProgressText,    "Theme.ProgressText",    0xFFFFFFFF},
    {ColorToken::PanelHeadBg,     "Theme.PanelHeadBg",     0xFF1A2028},
    {ColorToken::GridLine,        "Theme.GridLine",        0xFF262E3A},
    {ColorToken::TabStripBg,      "Theme.TabStripBg",      0xFF151A21},
    {ColorToken::StatusBarBg,     "Theme.StatusBarBg",     0xFF12161C},
    {ColorToken::BtnBorder,       "Theme.BtnBorder",       0xFF2E3641},
    {ColorToken::BtnText,         "Theme.BtnText",         0xFF8CBDFF},
    {ColorToken::BtnHoverBg,      "Theme.BtnHoverBg",      0xFF1F2731},
    {ColorToken::GroupHeader,     "Theme.GroupHeader",     0xFFA9B4C0},
    {ColorToken::GlassEdgeTop,    "Theme.GlassEdgeTop",    0x4DFFFFFF},
    {ColorToken::GlassEdgeBottom, "Theme.GlassEdgeBottom", 0x59000000},
    {ColorToken::GlassSolid,      "Theme.GlassSolid",      0xF21A2028},
    {ColorToken::ShadowColor,     "Theme.ShadowColor",     0x66000000},
    {ColorToken::RowHover,        "Theme.RowHover",        0xFF1F2731},
    {ColorToken::RowSelected,     "Theme.RowSelected",     0xFF17293D},
    {ColorToken::Overlay,         "Theme.Overlay",         0xF2151A21},
    {ColorToken::ScrollHandle,    "Theme.ScrollHandle",    0x73A9B4C0},
    {ColorToken::ScrollHandleHover, "Theme.ScrollHandleHover", 0xB3A9B4C0},
};

// ═════════ 浅色主题（产品风 · 白面分层），默认 ═════════
// 对比度实测（白卡 #FFFFFF 上）：Text 17.85 / TextMuted 7.69 / TextFaint 4.97 /
// Accent 5.17 / Ok 5.85 / Warn 5.43 / Danger 6.57 —— 正文一级全部过 AA。
// 🔴 旧的 #8A93A0 只有 3.11:1、旧强调色 #0A84FF 压白底 3.65:1，全部换掉。
const TokenEntry kLightTokens[] = {
    {ColorToken::Bg,              "Theme.Bg",              0xFFF6F7F9},
    {ColorToken::BgTint,          "Theme.BgTint",          0xA0F6F7F9},
    {ColorToken::Surface,         "Theme.Surface",         0xFFFFFFFF},
    {ColorToken::SurfaceAlt,      "Theme.SurfaceAlt",      0xFFF8FAFC},
    {ColorToken::SurfaceElevated, "Theme.SurfaceElevated", 0xFFFFFFFF},
    {ColorToken::CardBg,          "Theme.CardBg",          0xFFFFFFFF},
    {ColorToken::CardBorder,      "Theme.CardBorder",      0xFFE4E7EC},
    {ColorToken::Text,            "Theme.TextPrimary",     0xFF0F172A},
    {ColorToken::TextMuted,       "Theme.TextSecondary",   0xFF475467},
    {ColorToken::TextFaint,       "Theme.TextTertiary",    0xFF667085},
    {ColorToken::TextDisabled,    "Theme.TextDisabled",    0xFF98A2B3},
    {ColorToken::Border,          "Theme.Border",          0xFFE4E7EC},
    {ColorToken::BorderSubtle,    "Theme.BorderSubtle",    0xFFEEF1F5},
    {ColorToken::Accent,          "Theme.Accent",          0xFF2563EB},
    {ColorToken::Accent2,         "Theme.Accent2",         0xFF3B82F6},
    {ColorToken::AccentText,      "Theme.AccentText",      0xFFFFFFFF},
    {ColorToken::AccentText2,     "Theme.AccentText2",     0xFF1D4ED8},
    {ColorToken::AccentSubtle,    "Theme.AccentSubtle",    0xFFEFF4FF},
    {ColorToken::AccentSoft,      "Theme.AccentSoft",      0x332563EB},
    {ColorToken::AccentHover,     "Theme.AccentHover",     0xFF3B82F6},
    {ColorToken::AccentPressed,   "Theme.AccentPressed",   0xFF1D4ED8},
    {ColorToken::AccentTint,      "Theme.AccentTint",      0xFFF5F8FF},
    {ColorToken::AccentChipHover, "Theme.AccentChipHover", 0x400F172A},
    {ColorToken::Hover,           "Theme.Hover",           0xFFF1F4F8},
    {ColorToken::Press,           "Theme.Press",           0xFFE8EDF3},
    {ColorToken::Surface2,        "Theme.Surface2",        0xFFF8FAFC},
    {ColorToken::Surface3,        "Theme.Surface3",        0xFFF1F4F8},
    {ColorToken::Control,         "Theme.Control",         0xFFFFFFFF},
    {ColorToken::Track,           "Theme.Track",           0xFFE7ECF3},
    {ColorToken::InputBg,         "Theme.InputBg",         0xFFFFFFFF},
    {ColorToken::InputBorder,     "Theme.InputBorder",     0xFFD0D5DD},
    {ColorToken::InputHover,      "Theme.InputHover",      0xFF98A2B3},
    {ColorToken::InputFocus,      "Theme.InputFocus",      0xFF2563EB},
    {ColorToken::LineStrong,      "Theme.LineStrong",      0xFFD0D5DD},
    {ColorToken::LineHover,       "Theme.LineHover",       0xFF98A2B3},
    {ColorToken::LineSoft,        "Theme.LineSoft",        0xFFEEF1F5},
    {ColorToken::Grid,            "Theme.GridLineStrong",  0xFFEEF1F5},
    {ColorToken::GridSoft,        "Theme.GridSoft",        0xFFF2F4F7},
    {ColorToken::Success,         "Theme.Success",         0xFF087443},
    {ColorToken::SuccessBg,       "Theme.SuccessBg",       0xFFECFDF3},
    {ColorToken::Warning,         "Theme.Warning",         0xFFB54708},
    {ColorToken::WarningBg,       "Theme.WarningBg",       0xFFFFFAEB},
    {ColorToken::WarningText,     "Theme.WarningText",     0xFFB54708},
    {ColorToken::WarnBorder,      "Theme.WarnBorder",      0xFFFEDF89},
    {ColorToken::WarnStrong,      "Theme.WarnStrong",      0xFFB54708},
    {ColorToken::Danger,          "Theme.Danger",          0xFFB42318},
    {ColorToken::DangerBg,        "Theme.DangerBg",        0xFFFEF3F2},
    {ColorToken::DangerSolid,     "Theme.DangerSolid",     0xFFD92D20},
    {ColorToken::DangerHover,     "Theme.DangerHover",     0xFFE04A3F},
    {ColorToken::DangerPressed,   "Theme.DangerPressed",   0xFFB42318},
    {ColorToken::DangerDisabled,  "Theme.DangerDisabled",  0xFFF0B4B0},
    {ColorToken::DangerBorder,    "Theme.DangerBorder",    0xFFFDA29B},
    {ColorToken::Ok,              "Theme.OkGreen",         0xFF087443},
    {ColorToken::OkBg,            "Theme.OkGreenBg",       0xFFECFDF3},
    {ColorToken::OkHover,         "Theme.OkHover",         0xFF0A9152},
    {ColorToken::OkDisabled,      "Theme.OkDisabled",      0xFFA9D6BC},
    {ColorToken::Info,            "Theme.Info",            0xFF2563EB},
    {ColorToken::InfoBg,          "Theme.InfoBg",          0xFFEFF4FF},
    {ColorToken::LogInfo,         "Theme.LogInfo",         0xFF1D4ED8},
    {ColorToken::LogSuccess,      "Theme.LogSuccess",      0xFF087443},
    {ColorToken::LogWarning,      "Theme.LogWarning",      0xFFB54708},
    {ColorToken::LogError,        "Theme.LogError",        0xFFB42318},
    {ColorToken::ProgTrack,       "Theme.ProgTrack",       0xFFE7ECF3},
    {ColorToken::ProgressText,    "Theme.ProgressText",    0xFFFFFFFF},
    {ColorToken::PanelHeadBg,     "Theme.PanelHeadBg",     0xFFF8FAFC},
    {ColorToken::GridLine,        "Theme.GridLine",        0xFFEEF1F5},
    {ColorToken::TabStripBg,      "Theme.TabStripBg",      0xFFF8FAFC},
    {ColorToken::StatusBarBg,     "Theme.StatusBarBg",     0xFFF8FAFC},
    {ColorToken::BtnBorder,       "Theme.BtnBorder",       0xFFD0D5DD},
    {ColorToken::BtnText,         "Theme.BtnText",         0xFF1D4ED8},
    {ColorToken::BtnHoverBg,      "Theme.BtnHoverBg",      0xFFF1F4F8},
    {ColorToken::GroupHeader,     "Theme.GroupHeader",     0xFF475467},
    {ColorToken::GlassEdgeTop,    "Theme.GlassEdgeTop",    0xF2FFFFFF},
    {ColorToken::GlassEdgeBottom, "Theme.GlassEdgeBottom", 0x40000000},
    {ColorToken::GlassSolid,      "Theme.GlassSolid",      0xF2FFFFFF},
    {ColorToken::ShadowColor,     "Theme.ShadowColor",     0x1A0F172A},
    {ColorToken::RowHover,        "Theme.RowHover",        0xFFF8FAFC},
    {ColorToken::RowSelected,     "Theme.RowSelected",     0xFFEFF4FF},
    {ColorToken::Overlay,         "Theme.Overlay",         0xF0FFFFFF},
    {ColorToken::ScrollHandle,    "Theme.ScrollHandle",    0x730F172A},
    {ColorToken::ScrollHandleHover, "Theme.ScrollHandleHover", 0xB30F172A},
};

// ═════════ 隐藏主题「霓虹彩虹」（2026-11-14）════════════════════════════════
//  没有任何 UI 入口——只有关于页彩蛋（连点版本号 7 次）能解锁，解锁状态
//  由 QSettings appearance/theme="rainbow" 持久化。配色口径：近黑深紫底 +
//  糖果系霓虹（热粉主 / 青 cyan 辅 / 薄荷绿 success），Glow 辉光感靠
//  AccentSoft / AccentSubtle 的半透明粉撑起来。对比度目标与深色同级
//  （Text ≥ 12:1，TextFaint ≥ 4.5:1）。
const TokenEntry kRainbowTokens[] = {
    {ColorToken::Bg,              "Theme.Bg",              0xFF120A1F},
    {ColorToken::BgTint,          "Theme.BgTint",          0xB2120A1F},
    {ColorToken::Surface,         "Theme.Surface",         0xFF1B1128},
    {ColorToken::SurfaceAlt,      "Theme.SurfaceAlt",      0xFF221631},
    {ColorToken::SurfaceElevated, "Theme.SurfaceElevated", 0xFF2A1D3D},
    {ColorToken::CardBg,          "Theme.CardBg",          0xFF1B1128},
    {ColorToken::CardBorder,      "Theme.CardBorder",      0xFF33244D},
    {ColorToken::Text,            "Theme.TextPrimary",     0xFFF2ECFA},
    {ColorToken::TextMuted,       "Theme.TextSecondary",   0xFFBBAEDB},
    {ColorToken::TextFaint,       "Theme.TextTertiary",    0xFF9D91C0},
    {ColorToken::TextDisabled,    "Theme.TextDisabled",    0xFF6B5E93},
    {ColorToken::Border,          "Theme.Border",          0xFF33244D},
    {ColorToken::BorderSubtle,    "Theme.BorderSubtle",    0xFF2A1F42},
    {ColorToken::Accent,          "Theme.Accent",          0xFFFF4D8D},
    {ColorToken::Accent2,         "Theme.Accent2",         0xFF4DD7FF},
    {ColorToken::AccentText,      "Theme.AccentText",      0xFF26020F},
    {ColorToken::AccentText2,     "Theme.AccentText2",     0xFF8FE9FF},
    {ColorToken::AccentSubtle,    "Theme.AccentSubtle",    0xFF2A1530},
    {ColorToken::AccentSoft,      "Theme.AccentSoft",      0x33FF4D8D},
    {ColorToken::AccentHover,     "Theme.AccentHover",     0xFFFF6BA3},
    {ColorToken::AccentPressed,   "Theme.AccentPressed",   0xFFE33A79},
    {ColorToken::AccentTint,      "Theme.AccentTint",      0xFF241530},
    {ColorToken::AccentChipHover, "Theme.AccentChipHover", 0x59BBAEDB},
    {ColorToken::Hover,           "Theme.Hover",           0xFF261833},
    {ColorToken::Press,           "Theme.Press",           0xFF2E1F3F},
    {ColorToken::Surface2,        "Theme.Surface2",        0xFF221631},
    {ColorToken::Surface3,        "Theme.Surface3",        0xFF2A1D3D},
    {ColorToken::Control,         "Theme.Control",         0xFF221631},
    {ColorToken::Track,           "Theme.Track",           0xFF2E2145},
    {ColorToken::InputBg,         "Theme.InputBg",         0xFF221631},
    {ColorToken::InputBorder,     "Theme.InputBorder",     0xFF3E2C5E},
    {ColorToken::InputHover,      "Theme.InputHover",      0xFF54407E},
    {ColorToken::InputFocus,      "Theme.InputFocus",      0xFF4DD7FF},
    {ColorToken::LineStrong,      "Theme.LineStrong",      0xFF3E2C5E},
    {ColorToken::LineHover,       "Theme.LineHover",       0xFF54407E},
    {ColorToken::LineSoft,        "Theme.LineSoft",        0xFF2A1F42},
    {ColorToken::Grid,            "Theme.GridLineStrong",  0xFF2E2145},
    {ColorToken::GridSoft,        "Theme.GridSoft",        0xFF251A38},
    {ColorToken::Success,         "Theme.Success",         0xFF3DFFB2},
    {ColorToken::SuccessBg,       "Theme.SuccessBg",       0xFF0E2B21},
    {ColorToken::Warning,         "Theme.Warning",         0xFFFFD84D},
    {ColorToken::WarningBg,       "Theme.WarningBg",       0xFF2E250E},
    {ColorToken::WarningText,     "Theme.WarningText",     0xFFFFD84D},
    {ColorToken::WarnBorder,      "Theme.WarnBorder",      0xFF6E5A17},
    {ColorToken::WarnStrong,      "Theme.WarnStrong",      0xFFFFD84D},
    {ColorToken::Danger,          "Theme.Danger",          0xFFFF5C5C},
    {ColorToken::DangerBg,        "Theme.DangerBg",        0xFF2E0F1A},
    {ColorToken::DangerSolid,     "Theme.DangerSolid",     0xFFFF4D4D},
    {ColorToken::DangerHover,     "Theme.DangerHover",     0xFFFF7676},
    {ColorToken::DangerPressed,   "Theme.DangerPressed",   0xFFE03333},
    {ColorToken::DangerDisabled,  "Theme.DangerDisabled",  0xFF7A3636},
    {ColorToken::DangerBorder,    "Theme.DangerBorder",    0xFF662A2A},
    {ColorToken::Ok,              "Theme.OkGreen",         0xFF3DFFB2},
    {ColorToken::OkBg,            "Theme.OkGreenBg",       0xFF0E2B21},
    {ColorToken::OkHover,         "Theme.OkHover",         0xFF6BFFCE},
    {ColorToken::OkDisabled,      "Theme.OkDisabled",      0xFF245C44},
    {ColorToken::Info,            "Theme.Info",            0xFF4DD7FF},
    {ColorToken::InfoBg,          "Theme.InfoBg",          0xFF0F2A38},
    {ColorToken::LogInfo,         "Theme.LogInfo",         0xFF8FE9FF},
    {ColorToken::LogSuccess,      "Theme.LogSuccess",      0xFF3DFFB2},
    {ColorToken::LogWarning,      "Theme.LogWarning",      0xFFFFD84D},
    {ColorToken::LogError,        "Theme.LogError",        0xFFFF5C5C},
    {ColorToken::ProgTrack,       "Theme.ProgTrack",       0xFF2E2145},
    {ColorToken::ProgressText,    "Theme.ProgressText",    0xFFFFFFFF},
    {ColorToken::PanelHeadBg,     "Theme.PanelHeadBg",     0xFF221631},
    {ColorToken::GridLine,        "Theme.GridLine",        0xFF2E2145},
    {ColorToken::TabStripBg,      "Theme.TabStripBg",      0xFF1B1128},
    {ColorToken::StatusBarBg,     "Theme.StatusBarBg",     0xFF150D22},
    {ColorToken::BtnBorder,       "Theme.BtnBorder",       0xFF3E2C5E},
    {ColorToken::BtnText,         "Theme.BtnText",         0xFF8FE9FF},
    {ColorToken::BtnHoverBg,      "Theme.BtnHoverBg",      0xFF261833},
    {ColorToken::GroupHeader,     "Theme.GroupHeader",     0xFFBBAEDB},
    {ColorToken::GlassEdgeTop,    "Theme.GlassEdgeTop",    0x4DFFFFFF},
    {ColorToken::GlassEdgeBottom, "Theme.GlassEdgeBottom", 0x59000000},
    {ColorToken::GlassSolid,      "Theme.GlassSolid",      0xF2221631},
    {ColorToken::ShadowColor,     "Theme.ShadowColor",     0x7A000000},
    {ColorToken::RowHover,        "Theme.RowHover",        0xFF261833},
    {ColorToken::RowSelected,     "Theme.RowSelected",     0xFF2A1A3E},
    {ColorToken::Overlay,         "Theme.Overlay",         0xF21B1128},
    {ColorToken::ScrollHandle,    "Theme.ScrollHandle",    0x73BBAEDB},
    {ColorToken::ScrollHandleHover, "Theme.ScrollHandleHover", 0xB3BBAEDB},
};

} // namespace

ThemeManager& ThemeManager::instance() {
    static ThemeManager mgr;
    return mgr;
}

ThemeManager::ThemeManager() {
    loadTokenTable();
}

void ThemeManager::loadTokenTable() {
    const TokenEntry* table = m_theme == ThemeId::Rainbow ? kRainbowTokens
                            : m_dark ? kDarkTokens : kLightTokens;
    const size_t count = m_theme == ThemeId::Rainbow ? (sizeof(kRainbowTokens) / sizeof(kRainbowTokens[0]))
                       : m_dark ? (sizeof(kDarkTokens) / sizeof(kDarkTokens[0]))
                                : (sizeof(kLightTokens) / sizeof(kLightTokens[0]));
    m_byKey.clear();
    for (size_t i = 0; i < count; ++i) {
        const TokenEntry& e = table[i];
        const QColor c = QColor::fromRgba(e.argb);
        m_colors[static_cast<int>(e.token)] = c;
        m_byKey.insert(QString::fromLatin1(e.key), c);
    }
    applyAccentOverride();
}

void ThemeManager::applyAccentOverride()
{
    if (!m_accent.isValid()) return;

    const QColor a = m_accent;
    // 2026-11-16：过暗 / 过亮的自定义强调色自动往「可读」方向校正：
    //   · 深色主题选近黑（#111827）→ 主按钮跟 Bg 融成一片，进度条几乎不可见，
    //     选中环也不透明到看不见 —— 界面点了像没反应。自动提亮到可读亮度；
    //   · 浅色主题选接近白的亮黄 → 同理压暗。
    // 只影响「派生出来的按钮面 / 进度条 / 选中态」；用户 settings 里存的 hex 不篡改。
    // 默认强调色都在安全区间里，校正量为 0，行为不变。
    QColor base = a;
    const qreal L = relativeLuminance(a);
    if (m_dark && L < 0.28)
        base = lighten(a, std::clamp((0.28 - L) * 2.0, 0.0, 0.65));
    else if (!m_dark && L > 0.78)
        base = darken(a, std::clamp((L - 0.78) * 0.7, 0.0, 0.45));
    // 直接写 token 表：它是 QSS 占位符的取值来源，也是 colorByKey 的来源
    // （下面统一把字符串表重建一次，避免两处不一致）。
    const auto setToken = [this](ColorToken token, const QColor& c) {
        m_colors[static_cast<int>(token)] = c;
    };

    // 深色主题：主色偏亮（压在深底上要够跳），派生色一律往亮走。
    // 浅色主题：主色要压暗（压在白底上要够沉），「深一档」是往下压。
    const QColor accent2 = m_dark ? lighten(base, 0.30) : lighten(base, 0.14);
    const QColor hover = m_dark ? lighten(base, 0.14) : darken(base, 0.06);
    const QColor pressed = m_dark ? darken(base, 0.10) : darken(base, 0.16);
    const QColor text2 = m_dark ? lighten(base, 0.52) : darken(base, 0.20);
    const QColor subtle = m_dark ? tintToward(base, QColor(0x0E, 0x11, 0x16), 0.18)
                                 : tintToward(base, Qt::white, 0.12);

    setToken(ColorToken::Accent, base);
    setToken(ColorToken::Accent2, accent2);
    setToken(ColorToken::AccentHover, hover);
    setToken(ColorToken::AccentPressed, pressed);
    setToken(ColorToken::AccentText2, text2);
    setToken(ColorToken::AccentSubtle, subtle);
    setToken(ColorToken::AccentSoft, QColor(base.red(), base.green(), base.blue(), 0x33));
    setToken(ColorToken::InputFocus, base);
    setToken(ColorToken::Info, base);
    setToken(ColorToken::InfoBg, subtle);

    // 字符串表同步（colorByKey / 自绘控件取色都走它）。
    // 键名与 token 的对应关系在 token 表里，这里按 token 反查一次即可。
    const TokenEntry* table = m_theme == ThemeId::Rainbow ? kRainbowTokens
                            : m_dark ? kDarkTokens : kLightTokens;
    const size_t count = m_theme == ThemeId::Rainbow ? (sizeof(kRainbowTokens) / sizeof(kRainbowTokens[0]))
                       : m_dark ? (sizeof(kDarkTokens) / sizeof(kDarkTokens[0]))
                                : (sizeof(kLightTokens) / sizeof(kLightTokens[0]));
    for (size_t i = 0; i < count; ++i) {
        const TokenEntry& e = table[i];
        m_byKey.insert(QString::fromLatin1(e.key), m_colors[static_cast<int>(e.token)]);
    }
}

void ThemeManager::setAccent(const QColor& accent)
{
    const QColor next = accent.isValid() ? accent : QColor();
    if (next.rgba() == m_accent.rgba()) return;

    m_accent = next;
    loadTokenTable();        // 重置整张表 + 重新应用覆盖
    refreshStyleSheet();     // 重放 QSS（%ACCENT% 是替换进文本的）
    emit themeChanged(m_dark);
}

QString ThemeManager::expandTokens(const QString& qss) const
{
    // ═════════════════════════════════════════════════════════════════════════
    //  令牌展开：%TOKEN% → 当前主题的具体颜色。
    //
    //  🔴 这套表是 app.qss 的**唯一取值口径**。app.qss 里不许出现写死的 hex，
    //     否则深色主题下就是一块浅色补丁（旧 dark.qss 时代的历史包袱）。
    //
    //  🔴 替换顺序必须「先长后短」：%ACCENT_2% 之类要是排在短名之前被匹配掉，
    //     会留下 "<颜色>_2%" 这种残渣 —— 纯文本替换没有词边界。
    //     所以下面按占位符**长度降序**排一遍再换，不再靠人肉维持顺序。
    // ═════════════════════════════════════════════════════════════════════════
    const auto hex = [](const QColor& c) { return c.name(QColor::HexRgb).toUpper(); };
    // alpha 色要保留透明度（rgba 形式），QSS 的 border/背景都吃 rgba。
    const auto rgba = [](const QColor& c) {
        return QStringLiteral("rgba(%1, %2, %3, %4)")
            .arg(c.red())
            .arg(c.green())
            .arg(c.blue())
            .arg(QString::number(c.alphaF(), 'f', 3));
    };

    // 颜色令牌 → 颜色（有 alpha 的自动走 rgba，不透明的走 hex）。
    const auto colorText = [&](ColorToken token) {
        const QColor c = color(token);
        return c.alpha() == 255 ? hex(c) : rgba(c);
    };

    QVector<QPair<QString, QString>> table;
    const auto add = [&table](const char* placeholder, const QString& value) {
        table.append({QString::fromLatin1(placeholder), value});
    };

    // ── 表面 / 描边 / 文字 ───────────────────────────────────────────────────
    add("%BG%", colorText(ColorToken::Bg));
    add("%RAIL%", colorText(ColorToken::Surface2));
    add("%SURFACE%", colorText(ColorToken::Surface));
    add("%SURFACE2%", colorText(ColorToken::Surface2));
    add("%SURFACE3%", colorText(ColorToken::Surface3));
    add("%CONTROL%", colorText(ColorToken::Control));
    add("%TRACK%", colorText(ColorToken::Track));
    add("%OVERLAY%", colorText(ColorToken::Overlay));
    add("%LINE%", colorText(ColorToken::Border));
    add("%LINE2%", colorText(ColorToken::LineStrong));
    add("%LINE3%", colorText(ColorToken::LineHover));
    add("%LINE_SOFT%", colorText(ColorToken::LineSoft));
    add("%GRID%", colorText(ColorToken::Grid));
    add("%GRID_SOFT%", colorText(ColorToken::GridSoft));
    add("%TEXT%", colorText(ColorToken::Text));
    add("%TEXT2%", colorText(ColorToken::TextMuted));
    add("%TEXT3%", colorText(ColorToken::TextFaint));
    add("%TEXT_DISABLED%", colorText(ColorToken::TextDisabled));
    add("%ON_ACCENT%", colorText(ColorToken::AccentText));
    add("%ON_ACCENT_85%", rgba(QColor(color(ColorToken::AccentText).red(),
                                     color(ColorToken::AccentText).green(),
                                     color(ColorToken::AccentText).blue(), 217)));

    // ── 语义色 ───────────────────────────────────────────────────────────────
    add("%OK%", colorText(ColorToken::Ok));
    add("%OK_HOVER%", colorText(ColorToken::OkHover));
    add("%OK_DISABLED%", colorText(ColorToken::OkDisabled));
    add("%OK_BG%", colorText(ColorToken::OkBg));
    add("%WARN%", colorText(ColorToken::Warning));
    add("%WARN_STRONG%", colorText(ColorToken::WarnStrong));
    add("%WARN_BG%", colorText(ColorToken::WarningBg));
    add("%WARN_BORDER%", colorText(ColorToken::WarnBorder));
    add("%DANGER%", colorText(ColorToken::Danger));
    add("%DANGER_SOLID%", colorText(ColorToken::DangerSolid));
    add("%DANGER_HOVER%", colorText(ColorToken::DangerHover));
    add("%DANGER_PRESSED%", colorText(ColorToken::DangerPressed));
    add("%DANGER_DISABLED%", colorText(ColorToken::DangerDisabled));
    add("%DANGER_BORDER%", colorText(ColorToken::DangerBorder));
    add("%DANGER_BG%", colorText(ColorToken::DangerBg));

    // ── 强调色（可被用户自定义色覆盖，所以必须走令牌而不是字面量）───────────
    const QColor a = color(ColorToken::Accent);
    add("%ACCENT2%", colorText(ColorToken::Accent2));
    add("%ACCENT2_R%", QString::number(color(ColorToken::Accent2).red()));
    add("%ACCENT2_G%", QString::number(color(ColorToken::Accent2).green()));
    add("%ACCENT2_B%", QString::number(color(ColorToken::Accent2).blue()));
    add("%ACCENT_PRESSED%", colorText(ColorToken::AccentPressed));
    add("%ACCENT_SUBTLE%", colorText(ColorToken::AccentSubtle));
    add("%ACCENT_DEEP%", colorText(ColorToken::AccentText2));
    add("%ACCENT_ON%", colorText(ColorToken::AccentText));
    add("%ACCENT_TINT%", colorText(ColorToken::AccentTint));
    add("%ACCENT_CHIP_HOVER%", colorText(ColorToken::AccentChipHover));
    add("%ACCENT_R%", QString::number(a.red()));
    add("%ACCENT_G%", QString::number(a.green()));
    add("%ACCENT_B%", QString::number(a.blue()));
    add("%ACCENT%", colorText(ColorToken::Accent));

    // ── 滚动条把手 ───────────────────────────────────────────────────────────
    add("%SCROLL_HANDLE%", colorText(ColorToken::ScrollHandle));
    add("%SCROLL_HANDLE_HOVER%", colorText(ColorToken::ScrollHandleHover));

    // ── 圆角 / 间距（产品风三档；QSS 里写死圆角会和不圆角的控件混在一起）────
    add("%R_SM%", QString::number(radius(RadiusToken::Small)));
    add("%R_CTRL%", QString::number(radius(RadiusToken::Medium)));
    add("%R_CARD%", QString::number(radius(RadiusToken::Large)));
    add("%R_DLG%", QString::number(radius(RadiusToken::XLarge)));

    // 长度降序：保证 %ACCENT2% 先于 %ACCENT% 被换掉。
    std::sort(table.begin(), table.end(), [](const auto& l, const auto& r) {
        return l.first.size() > r.first.size();
    });

    QString out = qss;
    for (const auto& pair : table) out.replace(pair.first, pair.second);
    return out;
}

void ThemeManager::setDark(bool dark) {
    // setDark 是「浅色 / 深色」二态入口：调用方（主题切换钮、设置页）不需要知道
    // 彩蛋隐藏主题的存在，它们点一下 = 回到普通主题。想进彩虹主题走 setTheme()。
    setTheme(dark ? ThemeId::Dark : ThemeId::Light);
}

void ThemeManager::setTheme(ThemeId id) {
    if (m_theme == id) return;
    m_theme = id;
    m_dark = (id != ThemeId::Light);   // 彩虹主题在调色板 / 强调色派生上按深色处理
    loadTokenTable();
    emit themeChanged(m_dark);
}

void ThemeManager::toggle() {
    setDark(!m_dark);
}

void ThemeManager::apply(QApplication& app) {
    // 临时诊断开关：KC_NOSTYLE=1 时跳过样式表。
    if (qEnvironmentVariableIsSet("KC_NOSTYLE")) return;
    // 2026-11：单一模板 app.qss。深色不另存一份规则，只换令牌值。
    QFile f(QStringLiteral(":/styles/app.qss"));
    if (f.open(QIODevice::ReadOnly | QIODevice::Text)) {
        QString expanded = expandTokens(QString::fromUtf8(f.readAll()));
        // 用户字体（设置页「界面字体」）：以 **QSS 注入**而不是 QApplication::setFont
        // —— QApplication::setFont 的文档原话：「不要和 QSS 一起用；字体的全局定制
        // 要用 font 这个 QSS 属性」。注入通用选择器后，选/恢复字体 = 一次 repolish，
        // 所有 widget 立即吃到新字体，不需要重启。
        const QString fontPath = kc::AppSettings::current().fontFilePath;
        if (!fontPath.isEmpty()) {
            // 同一文件只注册一次（addApplicationFont 会真加进去，反复 apply 会堆积条目）。
            static QString s_cachedPath;
            static QStringList s_cachedFamilies;
            if (s_cachedPath != fontPath) {
                const int fontId = QFontDatabase::addApplicationFont(fontPath);
                s_cachedFamilies = fontId >= 0 ? QFontDatabase::applicationFontFamilies(fontId)
                                               : QStringList();
                s_cachedPath = fontPath;
            }
            if (!s_cachedFamilies.isEmpty()) {
                // 字体族名不可能真带双引号，去掉防止把注入的规则弄坏。
                QString fam = s_cachedFamilies.first();
                fam.replace(QLatin1Char('"'), QLatin1String(" "));
                expanded += QStringLiteral("\nQWidget { font-family: \"%1\"; }\n").arg(fam);
            }
        }
        app.setStyleSheet(expanded);
        // 🔴 展开残留自检：模板里有占位符没被表覆盖 = 样式里出现字面 "%FOO%"，
        //    Qt 会静默忽略整条声明（表现为「这条规则没生效」而没有任何报错）。
        //    这里只在调试环境打印，正常路径不产生额外开销。
        if (qEnvironmentVariableIsSet("KC_QSS_DEBUG") && expanded.contains(QLatin1Char('%'))) {
            const int at = expanded.indexOf(QLatin1Char('%'));
            qWarning("ThemeManager: app.qss 展开后仍有未替换的占位符：%s",
                     qPrintable(expanded.mid(at, 24)));
        }
    }

    // 🔴 主题色同步进 QPalette：项目里有几处**自绘图标**靠
    //    `palette().color(QPalette::ButtonText)` 取色，而 QSS 的 color 只影响
    //    style 绘制、不保证回写调色板。这里按令牌显式写一次。
    //    2026-11 重设计：值全部改成从令牌取，不再写死 —— 否则改配色还要改这里。
    QPalette pal = app.palette();
    pal.setColor(QPalette::ButtonText, color(ColorToken::TextMuted));
    pal.setColor(QPalette::WindowText, color(ColorToken::Text));
    // 输入框 placeholder：本项目的 placeholder 常常是「操作指引」而不是可选提示，
    // 淡到看不清等于没写。给 TextFaint（白底 4.97:1 / 深底 5.04:1）。
    pal.setColor(QPalette::PlaceholderText, color(ColorToken::TextFaint));
    // 富文本 <a> 吃的是 QPalette::Link，QSS 管不到：给 AccentText2。
    pal.setColor(QPalette::Link, color(ColorToken::AccentText2));
    pal.setColor(QPalette::LinkVisited, color(ColorToken::AccentText2));
    // 高亮（选中文字）也跟随强调色，避免系统默认蓝在深色下刺眼。
    pal.setColor(QPalette::Highlight, color(ColorToken::Accent));
    pal.setColor(QPalette::HighlightedText, color(ColorToken::AccentText));
    pal.setColor(QPalette::Base, color(ColorToken::Surface));
    pal.setColor(QPalette::Window, color(ColorToken::Bg));
    pal.setColor(QPalette::Text, color(ColorToken::Text));
    pal.setColor(QPalette::Button, color(ColorToken::Surface));
    app.setPalette(pal);
    // 用户字体在上面的 QSS 注入里处理（font-family 通用选择器），这里不再 setFont ——
    // Qt 文档明确要求别把 setFont 和 QSS 混用。
    // 加载失败时保留既有样式，绝不抛。
}

// ─────────────────────────────────────────────────────────────────────────────
//  玻璃透明度机制已于 2026-11-07 随「简洁工具版」重设计移除：
//  新 QSS 全部为实色分层，不再有 %GLASS_*% 占位符与「卡片不透明度 / 界面透明」
//  两根滑条对应的运行时替换。此处仅保留说明，防止后来人按旧注释找回该机制。
// ─────────────────────────────────────────────────────────────────────────────

void ThemeManager::refreshStyleSheet()
{
    // 强调色改动后必须重新套一次样式表：占位符是替换进 QSS 文本的，不重放就还是旧值。
    if (qApp) apply(*qApp);
}

QColor ThemeManager::color(ColorToken token) const {
    const int idx = static_cast<int>(token);
    if (idx < 0 || idx >= static_cast<int>(sizeof(m_colors) / sizeof(m_colors[0])))
        return QColor(Qt::transparent);
    return m_colors[idx];
}

QColor ThemeManager::colorByKey(const QString& key) const {
    auto it = m_byKey.constFind(key);
    return it != m_byKey.constEnd() ? it.value() : QColor(Qt::transparent);
}

} // namespace kc::ui
