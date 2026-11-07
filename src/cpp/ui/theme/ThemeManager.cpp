#include "ui/theme/ThemeManager.h"

#include "kc/config/AppSettings.h"   // 玻璃透明度：卡片不透明度 / 界面透明

#include <QApplication>
#include <QFile>
#include <QPalette>

#include <algorithm>

namespace kc::ui {
namespace {

/// QSS 里的玻璃参数占位符（Qt 的 QSS 不支持 CSS 变量，只能在加载时替换成数字）。
/// 用它们的地方见 resources/*.qss 的 glass 段。
constexpr const char* kAlphaPage  = "%GLASS_PAGE%";    // 页面根底色（界面透明）
constexpr const char* kAlphaCard  = "%GLASS_CARD%";    // 卡片 / 顶栏（卡片不透明度 × CardBg 基准）
constexpr const char* kAlphaPanel = "%GLASS_PANEL%";   // 页签条 / 状态栏（× SurfaceAlt 基准）

// 2026-10-17 液态玻璃材质：卡片不再是「一层平涂的半透明白」，而是
// 「上亮下暗的垂直渐变 + 顶边高光」。iOS 的玻璃体积感全靠这两样，
// 平涂只会读成「磨砂塑料」。渐变两端由同一个 cardOpacity 派生，
// 滑条一拉两端同步走，不会出现「越调越不像玻璃」。
constexpr const char* kAlphaCardHi = "%GLASS_CARD_HI%";   // 卡片渐变亮端（× 1.18）
constexpr const char* kAlphaCardLo = "%GLASS_CARD_LO%";   // 卡片渐变暗端（× 0.82）
constexpr const char* kAlphaPageHi = "%GLASS_PAGE_HI%";   // 页面底渐变亮端
constexpr const char* kAlphaPageLo = "%GLASS_PAGE_LO%";   // 页面底渐变暗端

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

// ═════════ 深色主题（「石墨台面」）═════════
// 与 ThemeManager.cs 的 DarkTokens 逐条同步。
const TokenEntry kDarkTokens[] = {
    {ColorToken::Bg,              "Theme.Bg",              0xFF17191C},
    {ColorToken::BgTint,          "Theme.BgTint",          0xB017191C},
    // 🔴 2026-11-01：CardBg / Surface 基色 alpha 从 0x9E(62%) 提到 0xFF。
    //    基色带 alpha 会让「卡片不透明度」滑条失效（拉到 100% 也只有 62%），
    //    深色卡片因此永远是半透灰，亮壁纸透上来把正文压成低对比。
    //    改不透明后滑条 0↔100 才是真 0↔100，默认 86% 就是 86%。
    //    SurfaceAlt 保留一点 alpha（它是 chrome 层的次级面，本就该透）。
    {ColorToken::Surface,         "Theme.Surface",         0xFFFFFFFF},
    {ColorToken::SurfaceAlt,      "Theme.SurfaceAlt",      0xE623262C},
    {ColorToken::SurfaceElevated, "Theme.SurfaceElevated", 0xFFFFFFFF},
    {ColorToken::CardBg,          "Theme.CardBg",          0xFFFFFFFF},
    {ColorToken::CardBorder,      "Theme.CardBorder",      0xFF3A3F47},
    {ColorToken::Text,            "Theme.TextPrimary",     0xFFE6E8EB},
    {ColorToken::TextMuted,       "Theme.TextSecondary",   0xFFA8AEB8},
    {ColorToken::TextFaint,       "Theme.TextTertiary",    0xFF7A818C},
    {ColorToken::Border,          "Theme.Border",          0xFF3A3F47},
    {ColorToken::BorderSubtle,    "Theme.BorderSubtle",    0xFF2C3037},
    {ColorToken::Accent,          "Theme.Accent",          0xFF0A84FF},
    {ColorToken::Accent2,         "Theme.Accent2",         0xFF5AB0FF},
    {ColorToken::AccentText,      "Theme.AccentText",      0xFF04203D},
    {ColorToken::AccentText2,     "Theme.AccentText2",     0xFF8EC8FF},
    {ColorToken::AccentSubtle,    "Theme.AccentSubtle",    0xFF14283F},
    {ColorToken::AccentSoft,      "Theme.AccentSoft",      0x330A84FF},
    {ColorToken::AccentHover,     "Theme.AccentHover",     0xFF3D9BFF},
    {ColorToken::AccentPressed,   "Theme.AccentPressed",   0xFF0A6FD8},
    {ColorToken::Hover,           "Theme.Hover",           0xFF262A31},
    {ColorToken::Press,           "Theme.Press",           0xFF303640},
    {ColorToken::InputBg,         "Theme.InputBg",         0xD11A1D22},
    {ColorToken::InputBorder,     "Theme.InputBorder",     0xFF3A3F47},
    {ColorToken::InputHover,      "Theme.InputHover",      0xFF55606E},
    {ColorToken::InputFocus,      "Theme.InputFocus",      0xFF0A84FF},
    {ColorToken::Success,         "Theme.Success",         0xFF46B87A},
    {ColorToken::SuccessBg,       "Theme.SuccessBg",       0xFF16281E},
    {ColorToken::Warning,         "Theme.Warning",         0xFFD8A23F},
    {ColorToken::WarningBg,       "Theme.WarningBg",       0xFF2B2517},
    {ColorToken::WarningText,     "Theme.WarningText",     0xFFD8A23F},
    {ColorToken::Danger,          "Theme.Danger",          0xFFE86A5C},
    {ColorToken::DangerBg,        "Theme.DangerBg",        0xFF2E1D1B},
    {ColorToken::Ok,              "Theme.OkGreen",         0xFF46B87A},
    {ColorToken::OkBg,            "Theme.OkGreenBg",       0xFF16281E},
    {ColorToken::Info,            "Theme.Info",            0xFF0A84FF},
    {ColorToken::InfoBg,          "Theme.InfoBg",          0xFF14283F},
    {ColorToken::LogInfo,         "Theme.LogInfo",         0xFF5AB0FF},
    {ColorToken::LogSuccess,      "Theme.LogSuccess",      0xFF46B87A},
    {ColorToken::LogWarning,      "Theme.LogWarning",      0xFFD8A23F},
    {ColorToken::LogError,        "Theme.LogError",        0xFFE86A5C},
    // 深色侧的轨道同样看不见（#262B33 压在 #20242C 卡上 1.09:1）。
    // 取 #434C5C → 1.8:1：比浅色那档略重一档，因为深色下低对比更难分辨。
    {ColorToken::ProgTrack,       "Theme.ProgTrack",       0xFF434C5C},
    {ColorToken::ProgressText,    "Theme.ProgressText",    0xFFFFFFFF},
    {ColorToken::PanelHeadBg,     "Theme.PanelHeadBg",     0xBF20242B},
    {ColorToken::GridLine,        "Theme.GridLine",        0xFF2C3239},
    {ColorToken::TabStripBg,      "Theme.TabStripBg",      0xBF1B2026},
    {ColorToken::StatusBarBg,     "Theme.StatusBarBg",     0xBF1C2128},
    {ColorToken::BtnBorder,       "Theme.BtnBorder",       0xFF2C5F91},
    {ColorToken::BtnText,         "Theme.BtnText",         0xFF8EC8FF},
    {ColorToken::BtnHoverBg,      "Theme.BtnHoverBg",      0xFF22303F},
    {ColorToken::GroupHeader,     "Theme.GroupHeader",     0xFF8EC8FF},
    {ColorToken::GlassEdgeTop,    "Theme.GlassEdgeTop",    0x4DFFFFFF},
    {ColorToken::GlassEdgeBottom, "Theme.GlassEdgeBottom", 0x59000000},
    {ColorToken::GlassSolid,      "Theme.GlassSolid",      0xF21E2126},
    {ColorToken::ShadowColor,     "Theme.ShadowColor",     0x40000000},
    {ColorToken::RowHover,        "Theme.RowHover",        0xFF242A33},
    {ColorToken::RowSelected,     "Theme.RowSelected",     0xFF1E3350},
};

// ═════════ 浅色主题（「经典蓝白」），默认 ═════════
const TokenEntry kLightTokens[] = {
    {ColorToken::Bg,              "Theme.Bg",              0xFFFAFBFF},
    {ColorToken::BgTint,          "Theme.BgTint",          0xA0FAFBFF},
    // 🔴 2026-11-01 可读性修复（两处，都是「内容层不该透」）：
    //
    // ① CardBg / Surface 基色 alpha 提到 0xFF。
    //    基色带 alpha 会让「卡片不透明度」滑条**语义失效**：原来基色 0x94(148)，
    //    滑条拉到 100% 时合成 alpha 也只有 148/255 = 58%，卡片永远是半透的灰纱，
    //    暗色壁纸直接透到正文后面 —— 实测浅色卡片压出 #C0C0C8 的灰块，
    //    TextMuted 只剩 3.55:1、TextFaint 只剩 1.50:1，整页小字发虚。
    //    基色改成不透明后，滑条 0%↔100% 才是真 0%↔100%，默认 86% 就是 86%。
    //
    // ② TextFaint 原 #939EAB 本身就是不达标值（纯白底也只有 2.72:1，不是玻璃的锅）。
    //    收到 #5F6B79：压在 86% 合成底上 4.86:1、纯白底 5.35:1，两级都过 AA。
    {ColorToken::Surface,         "Theme.Surface",         0xFFFFFFFF},
    {ColorToken::SurfaceAlt,      "Theme.SurfaceAlt",      0xF2F4F7FE},
    {ColorToken::SurfaceElevated, "Theme.SurfaceElevated", 0xFFFFFFFF},
    {ColorToken::CardBg,          "Theme.CardBg",          0xFFFFFFFF},
    {ColorToken::CardBorder,      "Theme.CardBorder",      0xFFD5DEEB},
    {ColorToken::Text,            "Theme.TextPrimary",     0xFF1F2329},
    {ColorToken::TextMuted,       "Theme.TextSecondary",   0xFF55606C},
    {ColorToken::TextFaint,       "Theme.TextTertiary",    0xFF5F6B79},
    {ColorToken::Border,          "Theme.Border",          0xFFD5DEEB},
    {ColorToken::BorderSubtle,    "Theme.BorderSubtle",    0xFFE4EAF4},
    {ColorToken::Accent,          "Theme.Accent",          0xFF0A84FF},
    {ColorToken::Accent2,         "Theme.Accent2",         0xFF3E9BFF},
    {ColorToken::AccentText,      "Theme.AccentText",      0xFFFFFFFF},
    {ColorToken::AccentText2,     "Theme.AccentText2",     0xFF0A6BD6},
    {ColorToken::AccentSubtle,    "Theme.AccentSubtle",    0xFFE9F2FF},
    {ColorToken::AccentSoft,      "Theme.AccentSoft",      0x330A84FF},
    {ColorToken::AccentHover,     "Theme.AccentHover",     0xFF3E9BFF},
    {ColorToken::AccentPressed,   "Theme.AccentPressed",   0xFF0069D9},
    {ColorToken::Hover,           "Theme.Hover",           0xFFEEF4FE},
    {ColorToken::Press,           "Theme.Press",           0xFFE2EDFC},
    {ColorToken::InputBg,         "Theme.InputBg",         0xE6FFFFFF},
    {ColorToken::InputBorder,     "Theme.InputBorder",     0xFFCFDDEE},
    {ColorToken::InputHover,      "Theme.InputHover",      0xFFA9C7E6},
    {ColorToken::InputFocus,      "Theme.InputFocus",      0xFF0A84FF},
    // 🔴 2026-10-30 对比度修复：四档状态色压在各自的浅底上时全部低于
    //    WCAG AA 的 4.5:1（自动化对比度审计扫出来的）：
    //      Success #34A06A on #EBF7F0 = 2.99:1
    //      Warning #C07A16 on #FDF5E8 = 3.50:1
    //      Danger  #D0503F on #FCEFED = 4.36:1
    //      Info    #0A84FF on #E9F2FF = 3.77:1
    //    这四组是「状态提示条」的前景/背景（NotificationBar / 状态标签都用它），
    //    而状态提示恰恰是**最需要一眼看清**的东西。加深前景后：
    //      Success #1E7A4C = 4.84:1 / Warning #8F5C06 = 5.21:1
    //      Danger  #C22218 = 5.34:1 / Info    #1F63A8 = 5.61:1
    //    背景色不动 —— 浅底本身没问题，是前景太亮。
    {ColorToken::Success,         "Theme.Success",         0xFF1E7A4C},
    {ColorToken::SuccessBg,       "Theme.SuccessBg",       0xFFEBF7F0},
    {ColorToken::Warning,         "Theme.Warning",         0xFF8F5C06},
    {ColorToken::WarningBg,       "Theme.WarningBg",       0xFFFDF5E8},
    {ColorToken::WarningText,     "Theme.WarningText",     0xFF8F5C06},
    {ColorToken::Danger,          "Theme.Danger",          0xFFC22218},
    {ColorToken::DangerBg,        "Theme.DangerBg",        0xFFFCEFED},
    {ColorToken::Ok,              "Theme.OkGreen",         0xFF1E7A4C},
    {ColorToken::OkBg,            "Theme.OkGreenBg",       0xFFEBF7F0},
    {ColorToken::Info,            "Theme.Info",            0xFF1F63A8},
    {ColorToken::InfoBg,          "Theme.InfoBg",          0xFFE9F2FF},
    {ColorToken::LogInfo,         "Theme.LogInfo",         0xFF0A6BD6},
    {ColorToken::LogSuccess,      "Theme.LogSuccess",      0xFF1E7A4C},
    {ColorToken::LogWarning,      "Theme.LogWarning",      0xFF8F5C06},
    {ColorToken::LogError,        "Theme.LogError",        0xFFD0503F},
    // 🔴 2026-11-02：进度条**轨道**原来是 #EDF3FA —— 压在白色卡片上 1.12:1，
    //    等于没有轨道。Payload / 欧加线刷 / 文件传输几页的进度条因此读成
    //    「一串孤零零的 0.00% 数字浮在白底上」，看不出是进度条。
    //    非文本 UI 元素的门槛是 3:1，但轨道不需要那么重：取 1.5:1（#C9D4E3），
    //    既读得出「一条凹槽」，又不会抢走蓝色填充的注意力。
    {ColorToken::ProgTrack,       "Theme.ProgTrack",       0xFFC9D4E3},
    {ColorToken::ProgressText,    "Theme.ProgressText",    0xFFFFFFFF},
    {ColorToken::PanelHeadBg,     "Theme.PanelHeadBg",     0xCCF4F7FE},
    {ColorToken::GridLine,        "Theme.GridLine",        0xFFE9EFF7},
    {ColorToken::TabStripBg,      "Theme.TabStripBg",      0xCCF0F4FF},
    {ColorToken::StatusBarBg,     "Theme.StatusBarBg",     0xCCF0F4FF},
    {ColorToken::BtnBorder,       "Theme.BtnBorder",       0xFFB9D5F5},
    {ColorToken::BtnText,         "Theme.BtnText",         0xFF0A6BD6},
    {ColorToken::BtnHoverBg,      "Theme.BtnHoverBg",      0xFFF3F8FF},
    {ColorToken::GroupHeader,     "Theme.GroupHeader",     0xFF2A3441},
    {ColorToken::GlassEdgeTop,    "Theme.GlassEdgeTop",    0xF2FFFFFF},
    {ColorToken::GlassEdgeBottom, "Theme.GlassEdgeBottom", 0x40000000},
    {ColorToken::GlassSolid,      "Theme.GlassSolid",      0xF2FFFFFF},
    {ColorToken::ShadowColor,     "Theme.ShadowColor",     0x14000000},
    {ColorToken::RowHover,        "Theme.RowHover",        0xFFF2F7FE},
    {ColorToken::RowSelected,     "Theme.RowSelected",     0xFFDFEBFB},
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
    const TokenEntry* table = m_dark ? kDarkTokens : kLightTokens;
    const size_t count = m_dark ? (sizeof(kDarkTokens) / sizeof(kDarkTokens[0]))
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
    // 直接写 token 表：它是 QSS 占位符的取值来源，也是 colorByKey 的来源
    // （下面统一把字符串表重建一次，避免两处不一致）。
    const auto setToken = [this](ColorToken token, const QColor& c) {
        m_colors[static_cast<int>(token)] = c;
    };

    // 深色主题：主色偏亮（压在深底上要够跳），派生色一律往亮走。
    // 浅色主题：主色要压暗（压在白底上要够沉），「深一档」是往下压。
    const QColor accent2 = m_dark ? lighten(a, 0.30) : lighten(a, 0.14);
    const QColor hover = m_dark ? lighten(a, 0.14) : darken(a, 0.06);
    const QColor pressed = m_dark ? darken(a, 0.10) : darken(a, 0.16);
    const QColor text2 = m_dark ? lighten(a, 0.52) : darken(a, 0.20);
    const QColor subtle = m_dark ? tintToward(a, QColor(0x17, 0x19, 0x1C), 0.18)
                                 : tintToward(a, Qt::white, 0.12);

    setToken(ColorToken::Accent, a);
    setToken(ColorToken::Accent2, accent2);
    setToken(ColorToken::AccentHover, hover);
    setToken(ColorToken::AccentPressed, pressed);
    setToken(ColorToken::AccentText2, text2);
    setToken(ColorToken::AccentSubtle, subtle);
    setToken(ColorToken::AccentSoft, QColor(a.red(), a.green(), a.blue(), 0x33));
    setToken(ColorToken::InputFocus, a);
    setToken(ColorToken::Info, a);
    setToken(ColorToken::InfoBg, subtle);

    // 字符串表同步（colorByKey / 自绘控件取色都走它）。
    // 键名与 token 的对应关系在 token 表里，这里按 token 反查一次即可。
    const TokenEntry* table = m_dark ? kDarkTokens : kLightTokens;
    const size_t count = m_dark ? (sizeof(kDarkTokens) / sizeof(kDarkTokens[0]))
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

QString ThemeManager::expandAccent(const QString& qss) const
{
    const QColor a = color(ColorToken::Accent);
    const QColor a2 = color(ColorToken::Accent2);
    // %ACCENT_DEEP% 只出现在浅色 QSS 里：白底上要一个更沉的主色才够对比。
    // 直接用 AccentText2（浅色 = 深一档的主色、深色 = 亮一档）语义刚好对上。
    const QColor deep = color(ColorToken::AccentText2);
    const QColor subtle = color(ColorToken::AccentSubtle);

    const auto hex = [](const QColor& c) { return c.name(QColor::HexRgb).toUpper(); };

    QString out = qss;
    // 🔴 先长后短：%ACCENT2_R% 必须在 %ACCENT% 之前换掉，否则会被切成
    //    "<主色>2_R%" 这种残渣（纯文本替换没有词边界）。
    out.replace(QLatin1String("%ACCENT2_R%"), QString::number(a2.red()));
    out.replace(QLatin1String("%ACCENT2_G%"), QString::number(a2.green()));
    out.replace(QLatin1String("%ACCENT2_B%"), QString::number(a2.blue()));
    out.replace(QLatin1String("%ACCENT2%"), hex(a2));

    out.replace(QLatin1String("%ACCENT_R%"), QString::number(a.red()));
    out.replace(QLatin1String("%ACCENT_G%"), QString::number(a.green()));
    out.replace(QLatin1String("%ACCENT_B%"), QString::number(a.blue()));

    out.replace(QLatin1String("%ACCENT_SUBTLE%"), hex(subtle));
    out.replace(QLatin1String("%ACCENT_DEEP%"), hex(deep));
    out.replace(QLatin1String("%ACCENT%"), hex(a));
    return out;
}

void ThemeManager::setDark(bool dark) {
    if (m_dark == dark) return;
    m_dark = dark;
    loadTokenTable();
    emit themeChanged(m_dark);
}

void ThemeManager::toggle() {
    setDark(!m_dark);
}

void ThemeManager::apply(QApplication& app) {
    // 临时诊断开关：KC_NOSTYLE=1 时跳过样式表。
    if (qEnvironmentVariableIsSet("KC_NOSTYLE")) return;
    const QString path = m_dark ? QStringLiteral(":/styles/dark.qss")
                                : QStringLiteral(":/styles/light.qss");
    QFile f(path);
    if (f.open(QIODevice::ReadOnly | QIODevice::Text)) {
        // 先换强调色占位符，再换玻璃 alpha —— 两步都是纯文本替换，顺序无关，
        // 但分开写便于各自维护（强调色是 2026-10-24 新增的一层）。
        app.setStyleSheet(expandAccent(expandGlassAlpha(QString::fromUtf8(f.readAll()))));
    }

    // 🔴 2026-10-30：把主题色同步进 QPalette。
    //
    // 为什么必须做：项目里有几处**自绘图标**（顶栏最小化 / 最大化 / 关闭按钮等）
    // 靠 `palette().color(QPalette::ButtonText)` 取色，注释写的是「该色由 QSS 的
    // color: 驱动」。实测**并不成立**：
    //   QSS 里 #windowButton 写的是 #5F6B7A（4.78:1，达标），
    //   但 palette() 拿到的是 #8D96A3（2.64:1，低于非文本 3:1 门槛）——
    //   QSS 的 color 只影响 style 绘制，不保证回写调色板。
    // 浅色主题下窗口按钮因此偏淡（对比度审计扫出来的）。
    // 这里按主题显式写一次，自绘控件就有确定的值可读。
    QPalette pal = app.palette();
    pal.setColor(QPalette::ButtonText, m_dark ? QColor(0xA6, 0xB2, 0xC0)
                                              : QColor(0x5F, 0x6B, 0x7A));
    pal.setColor(QPalette::WindowText, m_dark ? QColor(0xE9, 0xED, 0xF3)
                                              : QColor(0x1C, 0x1C, 0x1E));
    // 🔴 输入框的 placeholder 也要提亮。
    //    Qt 默认的 PlaceholderText 是半透明灰（浅色下实测 #8C8C8E / 3.30:1）。
    //    本项目的 placeholder 不全是「可选提示」——FastbootFlash 里
    //    「选择线刷包 / 固件目录，自动匹配 boot.img 等分区镜像」是**操作指引**，
    //    淡到看不清等于没写。提到 4.8:1 左右，仍是提示层级但读得清。
    pal.setColor(QPalette::PlaceholderText, m_dark ? QColor(0x8E, 0x9A, 0xA8)
                                                   : QColor(0x5F, 0x6B, 0x7A));
    // 🔴 2026-11-02：超链接颜色也必须按主题写。
    //    About 页「官网: https://kunawa.cn」是一个 QLabel 富文本 <a>，
    //    QSS 里没有、也不该有它的规则 —— 富文本链接吃的是 **QPalette::Link**。
    //    Qt 默认值是写死的深蓝 #0000BE 一档（实测渲染成 rgb(0,62,146)）：
    //      · 浅色主题：压在卡片白底上 9.98:1，没问题（所以一直没人发现）；
    //      · 深色主题：压在 #313641 卡片上 **1.22:1** —— 整条链接等于隐形。
    //    深色下改用 AccentText2（#8EC8FF，6.9:1），浅色下改用 AccentText2
    //    （#0A6BD6，5.4:1），与 QSS 里 #quickLink 的取色口径一致。
    pal.setColor(QPalette::Link, m_dark ? QColor(0x8E, 0xC8, 0xFF)
                                        : QColor(0x0A, 0x6B, 0xD6));
    pal.setColor(QPalette::LinkVisited, m_dark ? QColor(0xB4, 0xA6, 0xFF)
                                               : QColor(0x6A, 0x3F, 0xC4));
    app.setPalette(pal);
    // 加载失败时保留既有样式，绝不抛。
}

// ─────────────────────────────────────────────────────────────────────────────
//  玻璃透明度：QSS 占位符 → 实际 alpha（2026-10-12）
//
//  为什么要在加载时替换：Qt 的 QSS **不支持 CSS 变量**，而「卡片不透明度 /
//  界面透明」两个滑条的值是运行时可变的 —— 静态样式表写死就永远是死的。
//
//  语义逐条对齐 C# MainWindow.ApplyUiTransparency / ApplyCardOpacity：
//    · 界面透明 = 0 → 页面根完全不透明（看不到背景）；= 1 → 全透出（背景全露）；
//    · 卡片不透明度 = 1 → 令牌自带的玻璃基准 alpha 原样（玻璃还在）；= 0 → 真全透明。
//      基准 alpha 取自令牌表（CardBg / SurfaceAlt），主题一换自动跟着变，
//      不再手写数字（写死 = 换主题就失配）。
// ─────────────────────────────────────────────────────────────────────────────
QString ThemeManager::expandGlassAlpha(const QString& qss) const
{
    const auto& s = kc::AppSettings::current();
    const double cardOpacity = qBound(0.0, s.cardOpacity, 1.0);
    const double uiTransparency = qBound(0.0, s.uiTransparency, 1.0);

    const int cardBase = qMax(1, color(ColorToken::CardBg).alpha());
    const int panelBase = qMax(1, color(ColorToken::SurfaceAlt).alpha());

    QString out = qss;
    // 🔴 2026-11-01：页面底不再是「0 ~ 255 纯线性」。
    //
    // 原来 pageA = (1-uiTransparency)*255，默认 uiTransparency=1.0 → pageA=0，
    // 页面底**完全透明**。后果不是「能看见壁纸」，而是**内容层彻底失去层次**：
    // 实测浅色卡片实底 #F0F0F4 与页底 #DCDCE0 只差 1.20:1、深色 1.18:1 ——
    // 一屏卡片全靠 1px 描边找边界，扫读时像一张糊在一起的纸。
    // （这正是 DESIGN.md 里写的「chrome 玻璃 / content 承载面」两层没落地。）
    //
    // 现在页面底给一个**可读性下限** kPageFloor：滑条拉满时仍保留这一层底，
    // 往 0 拉时在它之上继续加厚到完全不透明。两头都成立：
    //   · 拉满 = 壁纸还能透出约 20%（看得出是动态背景）；
    //   · 拉到底 = 页面完全不透明（想要实底也行）。
    // 配合 QSS 里页底换成**冷灰蓝**（#DFE6F2 一档，比卡片暗），卡片浮在页底之上，
    // 卡片/页底差 1.39:1 —— 这是「分层」而不是「描边找边界」。
    constexpr int kPageFloor = 205;   // ≈80% 不透明
    const int pageA = qRound(kPageFloor + (255 - kPageFloor) * (1.0 - uiTransparency));
    const int cardA = qRound(cardOpacity * cardBase);

    out.replace(QLatin1String(kAlphaPage), QString::number(pageA));
    out.replace(QLatin1String(kAlphaCard), QString::number(cardA));
    out.replace(QLatin1String(kAlphaPanel),
                QString::number(qRound(cardOpacity * panelBase)));

    // 渐变两端：只动「同一个值」的 ±18%，两端永远以 cardOpacity 为轴，
    // 拉到 0 时整张卡片彻底消失（不是留下一条灰边）。
    out.replace(QLatin1String(kAlphaCardHi), QString::number(qBound(0, qRound(cardA * 1.18), 255)));
    out.replace(QLatin1String(kAlphaCardLo), QString::number(qBound(0, qRound(cardA * 0.82), 255)));
    // 页面渐变两端的摆幅收窄到 ±4%：页面底是「一整块面」，端点差太多会读成两条横带。
    out.replace(QLatin1String(kAlphaPageHi), QString::number(qBound(0, qRound(pageA * 1.04), 255)));
    out.replace(QLatin1String(kAlphaPageLo), QString::number(qBound(0, qRound(pageA * 0.96), 255)));
    return out;
}

void ThemeManager::refreshStyleSheet()
{
    // 滑条改动后必须重新套一次样式表：alpha 是替换进 QSS 文本的，不重放就还是旧值。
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
