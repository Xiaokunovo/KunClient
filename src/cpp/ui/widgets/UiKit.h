#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  UiKit — 产品风重设计（2026-11）的公共组件
//
//  为什么需要它：
//    旧实现里 20 个页面各自 `new QFrame + setObjectName("card")`，标题字号、
//    内边距、按钮角色、标签列宽全靠各页手写 —— 同一屏里并排两张卡，标题 13.5px
//    与 14px、内边距 14 与 16 混着来，看起来就不像一套设计。
//    这里把「卡片 / 字段行 / 状态药丸 / 读数砖 / 空态」收敛成一组构造器，
//    页面只描述**信息**，不再描述**像素**。
//
//  🔴 三条硬约定：
//    1. 组件不写死任何颜色，全部靠 QSS 的 objectName / 属性驱动（见 app.qss）；
//    2. 组件不写死字体，字号字重同样交给 QSS；
//    3. 按钮只允许从 buttonRole() 给出的四种角色里选，禁止再把按钮做成输入框外观。
// ─────────────────────────────────────────────────────────────────────────────

#include <QFrame>
#include <QLabel>
#include <QString>
#include <QWidget>

class QHBoxLayout;
class QPushButton;
class QVBoxLayout;

namespace kc::ui {

/// 按钮角色。对应 app.qss 里的 #btnPrimary / #btnSecondary / #btnGhost / #btnDanger。
enum class ButtonRole {
    Primary,     ///< 强调色实心：每屏最多一个（主操作）。
    Secondary,   ///< 白底描边：常规操作。
    Ghost,       ///< 无底：工具栏 / 行内次级操作。
    Danger,      ///< 红描边红字：危险操作（不用红实心，红实心交给 DangerSolid）。
    DangerSolid, ///< 红实心：仅用于「确认擦除」这类终局确认。
};

/// 状态色，对应 QSS 属性 tone="ok|warn|danger|accent|idle"。
enum class Tone { Idle, Ok, Warn, Danger, Accent };

/// 把 tone 转成 QSS 属性值。
const char* toneName(Tone tone);

/// 给按钮设角色。sm=true 走小号（行内 / 卡片头右侧）。
void setButtonRole(QWidget* button, ButtonRole role, bool small = false);

// ─────────────────────────────────────────────────────────────────────────────
//  Card —— 卡片：标题行（标题 + 副标题 + 右上动作）+ 内容 + 可选底栏
// ─────────────────────────────────────────────────────────────────────────────
class Card : public QFrame {
    Q_OBJECT

public:
    explicit Card(const QString& title = QString(), QWidget* parent = nullptr);

    /// 副标题（标题下方一行说明）。
    void setSubtitle(const QString& text);
    /// 标题右侧的动作区（按钮等），右对齐。
    QHBoxLayout* actionLayout();
    /// 内容区：往里加控件。
    QVBoxLayout* bodyLayout();
    QWidget* body() const { return m_body; }
    /// 底栏（左说明 + 右动作），默认不创建，调用即创建。
    QHBoxLayout* footerLayout();

    /// 可折叠（2026-11 第二轮版式）：往标题右侧动作区追加一个「收起 / 展开」小按钮。
    /// 不传 target 折叠整张卡的 body（日志独占一张卡时用）；
    /// 传了 target 只折叠那一块 —— 进度与日志同卡时折的是日志，
    /// 进度必须一直露着：刷机中它就是这一页的心跳。
    /// 调用时机：动作区其它按钮加完之后再调，这个按钮才落在动作区最右。
    void setCollapsible(QWidget* target = nullptr);
    /// 程序化设置折叠态（要求 setCollapsible 已调用）。设备主页的执行日志
    /// 默认折叠：一屏优先放设备面板与操作，展开后页面滚动。
    void setCollapsed(bool collapsed);

private:
    QVBoxLayout* m_outer = nullptr;
    QLabel* m_title = nullptr;
    QLabel* m_subtitle = nullptr;
    QWidget* m_headerHost = nullptr;
    QHBoxLayout* m_headerRow = nullptr;
    QWidget* m_actionHost = nullptr;
    QHBoxLayout* m_actions = nullptr;
    QWidget* m_body = nullptr;
    QWidget* m_footerHost = nullptr;
    QHBoxLayout* m_footer = nullptr;
    QPushButton* m_collapseBtn = nullptr;
    QWidget* m_collapseTarget = nullptr;
    bool m_collapsed = false;
};

// ─────────────────────────────────────────────────────────────────────────────
//  FieldRow —— 「标签 : 控件」一行。标签列宽统一，同一屏内能成列。
// ─────────────────────────────────────────────────────────────────────────────
class FieldRow : public QWidget {
    Q_OBJECT

public:
    FieldRow(const QString& label, QWidget* control, QWidget* parent = nullptr);
    /// 标签列宽（默认 96）。分组内需要统一时显式指定。
    static constexpr int kDefaultLabelWidth = 96;
};

// ─────────────────────────────────────────────────────────────────────────────
//  StatusPill —— 小号状态药丸（已连接 / 就绪 / 缺失 / 校验通过…）
// ─────────────────────────────────────────────────────────────────────────────
class StatusPill : public QLabel {
    Q_OBJECT

public:
    explicit StatusPill(const QString& text = QString(), Tone tone = Tone::Idle,
                        QWidget* parent = nullptr);
    void setTone(Tone tone);
    /// 空文本自动隐藏（药丸不该占位）。
    void updateText(const QString& text);
};

// ─────────────────────────────────────────────────────────────────────────────
//  StatTile —— 读数砖：小标签 + 大数字 + 单位 + 说明
// ─────────────────────────────────────────────────────────────────────────────
class StatTile : public QWidget {
    Q_OBJECT

public:
    explicit StatTile(const QString& label, QWidget* parent = nullptr);

    void setValue(const QString& value, const QString& unit = QString());
    void setHint(const QString& hint);
    void setTone(Tone tone);

private:
    QLabel* m_label = nullptr;
    QLabel* m_value = nullptr;
    QLabel* m_unit = nullptr;
    QLabel* m_hint = nullptr;
};

// ─────────────────────────────────────────────────────────────────────────────
//  EmptyState —— 空态占位：图标位 + 标题 + 一句「怎么做」+ 可选主操作
// ─────────────────────────────────────────────────────────────────────────────
class EmptyState : public QWidget {
    Q_OBJECT

public:
    EmptyState(const QString& title, const QString& text, QWidget* parent = nullptr);
    /// 可选主操作按钮（例如「选择固件目录」）。
    void setAction(QWidget* button);
    void setTitle(const QString& title);
    void setText(const QString& text);

private:
    QLabel* m_title = nullptr;
    QLabel* m_text = nullptr;
    QHBoxLayout* m_actionRow = nullptr;
};

// ─────────────────────────────────────────────────────────────────────────────
//  SectionHeader —— 卡片之间的分组标题（比卡片标题更轻）
// ─────────────────────────────────────────────────────────────────────────────
class SectionHeader : public QWidget {
    Q_OBJECT

public:
    explicit SectionHeader(const QString& text, QWidget* parent = nullptr);
};

/// 一条水平细线（卡片内分组分隔）。
QFrame* makeSeparator(QWidget* parent = nullptr);

} // namespace kc::ui