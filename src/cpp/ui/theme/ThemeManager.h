#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  ThemeManager — 运行时主题引擎
//
//  移植自 v1.x C# 客户端 ThemeManager.cs + DesignTokens.xaml。
//  把当前主题色板暴露为访问器：QWidget 子类通过 ThemeManager 取色，
//  避免在每个控件里写死色值（写死 = 深色主题下的一块浅色补丁）。
//
//  ⚠️ 项目红线（与 DesignTokens.xaml / ThemeManager.cs 一致）：
//    · 无实心填充按钮 —— 主/危险动作只靠**描边粗细 + 字重**区分；
//    · 圆角只允许 4 和 8 两档（其余取值不得出现在本框架里）。
//  令牌因此只提供这两档 radii。
// ─────────────────────────────────────────────────────────────────────────────

#include <QColor>
#include <QHash>
#include <QObject>
#include <QString>

class QApplication;

namespace kc::ui {

/// 设计令牌：颜色。名称与 C# token 表逐条对应（去掉 Theme. 前缀）。
enum class ColorToken {
    Bg, BgTint,
    Surface, SurfaceAlt, SurfaceElevated,
    CardBg, CardBorder,
    Text, TextMuted, TextFaint,
    Border, BorderSubtle,
    Accent, Accent2, AccentText, AccentText2, AccentSubtle, AccentSoft,
    AccentHover, AccentPressed,
    Hover, Press,
    InputBg, InputBorder, InputHover, InputFocus,
    Success, SuccessBg,
    Warning, WarningBg, WarningText,
    Danger, DangerBg,
    Ok, OkBg,
    Info, InfoBg,
    LogInfo, LogSuccess, LogWarning, LogError,
    ProgTrack, ProgressText,
    PanelHeadBg, GridLine, TabStripBg, StatusBarBg,
    BtnBorder, BtnText, BtnHoverBg, GroupHeader,
    GlassEdgeTop, GlassEdgeBottom, GlassSolid,
    ShadowColor, RowHover, RowSelected,

    // ── 2026-11 产品风重设计新增（只增不改：旧令牌沿用，语义细化）───────────
    /// 禁用态文字（≥3:1 但不抢眼）。旧代码用 #AAB2BD 只有 2.14:1。
    TextDisabled,
    /// 次级面 / 三级面：表头与只读框（Surface2）→ 悬停与禁用底（Surface3）。
    Surface2, Surface3,
    /// 输入框 / 按钮的描边（比卡片描边重一档，才看得出「这里可以点」）。
    LineStrong,
    /// 悬停描边。
    LineHover,
    /// 卡片内部的细线（比 Line 更淡，用于分组内的分隔）。
    LineSoft,
    /// 表格网格线。
    Grid,
    GridSoft,
    /// 控制层：输入框底 / 进度轨道。
    Control, Track,
    /// 危险色的实心/悬停/按下/禁用/描边五档（按钮与状态条共用）。
    DangerSolid, DangerHover, DangerPressed, DangerDisabled, DangerBorder,
    OkHover, OkDisabled,
    WarnBorder, WarnStrong,
    /// 强调色的极淡衬底（比 AccentSubtle 更淡，用于 hover 白底微染）。
    AccentTint,
    /// 强调色圆点的悬停描边。
    AccentChipHover,
    /// 半透明遮罩（压在半透明底上的浮层）。
    Overlay,
    /// 滚动条把手（常态 / 悬停）。
    ScrollHandle, ScrollHandleHover,
};

/// 主题标识。Light/Dark 是设置页可见的两档；Rainbow 是藏在关于页彩蛋里的
/// 隐藏主题（连点版本号 7 次解锁，再点 7 次回到深色）。
enum class ThemeId { Light = 0, Dark = 1, Rainbow = 2 };

/// 设计令牌：圆角。ColorOS 17 设计语言（2026-10-14 起取代旧 4/8 两档）：
/// 大圆角是「流体云」卡片语言的骨架，按控件体量分五档取用。
/// 2026-11 产品风重设计：四档收到 8 / 10 / 16 / 20 / 24，
/// 卡片更大、控件略收 —— 小控件用 12 会显得「胖」，按钮一行排列时尤其明显。
enum class RadiusToken {
    /// 8px —— 小控件 / 徽标 / 进度条 / 标签胶囊。
    Small = 8,
    /// 10px —— 按钮 / 输入框 / 下拉 / 列表行。
    Medium = 10,
    /// 16px —— 卡片 / 面板容器。
    Large = 16,
    /// 20px —— 弹窗 / 浮层。
    XLarge = 20,
    /// 24px —— 英雄卡 / 页面根容器。
    XXLarge = 24,
};

/// 设计令牌：间距刻度（8 的倍数，工具版面用）。
enum class SpaceToken {
    Xs = 4,
    Sm = 8,
    Md = 12,
    Lg = 16,
    Xl = 24,
};

/// 设计令牌：字号（pt）。
enum class FontToken {
    Caption = 9,
    Small = 10,
    Body = 11,
    Subtitle = 12,
    Title = 14,
};

/// 设计令牌：字重（对应 C# FontWeights）。
enum class WeightToken {
    Normal = 400,
    Medium = 500,
    SemiBold = 600,
    Bold = 700,
};

/// 运行时主题引擎单例。
/// 所有页面通过它取色、取圆角，并监听 themeChanged 重绘。
class ThemeManager : public QObject {
    Q_OBJECT

public:
    static ThemeManager& instance();

    /// 当前主题标识（含隐藏的彩虹主题）。
    ThemeId themeId() const { return m_theme; }
    /// 当前是否为彩虹隐藏主题。
    bool isRainbow() const { return m_theme == ThemeId::Rainbow; }
    /// 切到指定主题（不落盘；落盘由调用方走 QSettings appearance/theme）。
    /// 与 setDark 一样**不**自动 refreshStyleSheet —— 调用方负责 apply()。
    void setTheme(ThemeId id);

    bool isDark() const { return m_dark; }
    void setDark(bool dark);
    void toggle();

    /// 强调色（2026-10-24）。传无效色（默认构造的 QColor）= 恢复主题内置色。
    /// 设了之后：
    ///   · Accent / Accent2 / Hover / Pressed / Subtle / Soft / InputFocus / Info
    ///     全部由它派生（见 applyAccentOverride）；
    ///   · QSS 里的 %ACCENT% / %ACCENT2% / %ACCENT_DEEP% / %ACCENT_SUBTLE%
    ///     以及 rgba(%ACCENT_R%, …) 三件套都跟着替换。
    /// 🔴 AccentText **不派生**：它是「压在主色上的文字色」，深色主题是深蓝黑、
    ///    浅色主题是纯白，由设计定死。跟着主色算会让默认外观就变样。
    void setAccent(const QColor& accent);
    QColor accent() const { return m_accent; }

    /// 按当前主题令牌展开 :/styles/app.qss 并 apply 到 app。
    /// 加载失败时静默保留既有样式（不抛）。
    /// 🔴 2026-11：原来的 dark.qss / light.qss 两份文件合并成单一模板 app.qss，
    ///    深色不再复制一份规则，只换令牌值（见 kDarkTokens / kLightTokens）。
    void apply(QApplication& app);

    /// 重新套用当前样式表 —— 强调色改动后必须调（占位符是替换进 QSS 文本的，
    /// 不重放就还是旧值）。
    void refreshStyleSheet();

    // ── 令牌访问器 ────────────────────────────────────────────────────────
    QColor color(ColorToken token) const;

    /// 按 QSS 里的键名取色（如 "Theme.Accent"）—— 供既有代码沿用字符串键。
    QColor colorByKey(const QString& key) const;

    /// 圆角像素值（Small=4 / Large=8）。
    int radius(RadiusToken token) const { return static_cast<int>(token); }

    /// 间距刻度像素值。
    int space(SpaceToken token) const { return static_cast<int>(token); }

    /// 字号 pt。
    int fontSize(FontToken token) const { return static_cast<int>(token); }

    /// 字重（可直接喂给 QFont::setWeight）。
    int weight(WeightToken token) const { return static_cast<int>(token); }

    /// 强调色/危险色文字压在底色上的对比文字色（AccentText）。
    QColor onAccent() const { return color(ColorToken::AccentText); }

    /// 把样式模板里的 %TOKEN% 全部替换成当前主题的具体颜色。
    /// apply() 内部调用；单独暴露是为了让单测能直接断言「模板里不许残留占位符」。
    QString expandTokens(const QString& qss) const;

signals:
    /// 主题切换后发出（dark = 新主题是否深色）。
    void themeChanged(bool dark);

private:
    ThemeManager();
    ThemeManager(const ThemeManager&) = delete;
    ThemeManager& operator=(const ThemeManager&) = delete;

    void loadTokenTable();

    /// 用 m_accent 覆盖 Accent 系列 token（m_accent 无效时什么都不做）。
    /// loadTokenTable() 末尾会调它 —— 切主题时派生规则不同（浅色主题的
    /// 「深一档」和深色主题的「亮一档」方向相反），必须重算。
    void applyAccentOverride();

    /// 把 QSS 里的令牌占位符换成当前值（已并入 expandTokens，旧入口移除）。

    ThemeId m_theme = ThemeId::Light;
    /// m_theme != Light 的镜像缓存（loadTokenTable / applyAccentOverride 按深色语义派生）。
    bool m_dark = false;
    /// 用户自定义的强调色。无效 = 用主题内置的 #0A84FF。
    QColor m_accent;
    // 逐 token 一张查表：索引 = static_cast<int>(ColorToken)。
    // 🔴 数组上界必须跟着枚举的**最后一个**取值走；漏改会在运行期越界写。
    QColor m_colors[static_cast<int>(ColorToken::ScrollHandleHover) + 1];
    // 字符串键 → 颜色（供 colorByKey 用）。
    QHash<QString, QColor> m_byKey;
};

} // namespace kc::ui
