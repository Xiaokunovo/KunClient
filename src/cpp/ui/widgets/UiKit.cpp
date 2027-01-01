#include "ui/widgets/UiKit.h"

#include "ui/theme/ThemeManager.h"

#include <QHBoxLayout>
#include <QLabel>
#include <QPushButton>
#include <QSizePolicy>
#include <QStyle>
#include <QVBoxLayout>

namespace kc::ui {
namespace {

/// 卡片/区块的统一内边距。紧凑产品风（2026-12）：内容四周 12px，顶部 8px、底部 10px。
constexpr int kCardPadH = 12;
constexpr int kCardPadTop = 8;
constexpr int kCardPadBottom = 10;

QLabel* makeLabel(const QString& text, const char* objectName, QWidget* parent)
{
    auto* label = new QLabel(text, parent);
    label->setObjectName(QString::fromLatin1(objectName));
    label->setTextInteractionFlags(Qt::TextSelectableByMouse);
    return label;
}

} // namespace

const char* toneName(Tone tone)
{
    switch (tone) {
        case Tone::Ok: return "ok";
        case Tone::Warn: return "warn";
        case Tone::Danger: return "danger";
        case Tone::Accent: return "accent";
        case Tone::Idle:
        default: return "idle";
    }
}

namespace {
/// 改 QSS 属性后必须 repolish，否则样式不会重算（Qt 只认 style 变化事件）。
void repolish(QWidget* w)
{
    if (!w) return;
    w->style()->unpolish(w);
    w->style()->polish(w);
    w->update();
}
} // namespace

void setButtonRole(QWidget* button, ButtonRole role, bool small)
{
    if (!button) return;
    const char* name = "btnSecondary";
    switch (role) {
        case ButtonRole::Primary: name = "btnPrimary"; break;
        case ButtonRole::Secondary: name = "btnSecondary"; break;
        case ButtonRole::Ghost: name = "btnGhost"; break;
        case ButtonRole::Danger: name = "btnDanger"; break;
        case ButtonRole::DangerSolid: name = "btnDangerSolid"; break;
    }
    button->setObjectName(QString::fromLatin1(name));
    button->setProperty("btnSize", small ? "sm" : "md");
    button->setCursor(Qt::PointingHandCursor);
    if (auto* pb = qobject_cast<QPushButton*>(button)) pb->setFocusPolicy(Qt::StrongFocus);
    repolish(button);
}

// ─────────────────────────────────────────────────────────────────────────────
//  Card
// ─────────────────────────────────────────────────────────────────────────────
Card::Card(const QString& title, QWidget* parent) : QFrame(parent)
{
    setObjectName(QStringLiteral("card"));
    setAttribute(Qt::WA_StyledBackground, true);
    setFrameShape(QFrame::NoFrame);

    m_outer = new QVBoxLayout(this);
    m_outer->setContentsMargins(kCardPadH, kCardPadTop, kCardPadH, kCardPadBottom);
    m_outer->setSpacing(8);

    // 标题行：标题 + 副标题在左，动作区在右。标题为空时整行不建（纯容器卡）。
    if (!title.isEmpty()) {
        m_headerHost = new QWidget(this);
        m_headerRow = new QHBoxLayout(m_headerHost);
        m_headerRow->setContentsMargins(0, 0, 0, 0);
        m_headerRow->setSpacing(10);

        auto* textCol = new QVBoxLayout;
        textCol->setContentsMargins(0, 0, 0, 0);
        textCol->setSpacing(2);

        m_title = makeLabel(title, "cardTitle", m_headerHost);
        m_subtitle = makeLabel(QString(), "cardSubtitle", m_headerHost);
        m_subtitle->hide();
        m_subtitle->setWordWrap(true);

        textCol->addWidget(m_title);
        textCol->addWidget(m_subtitle);
        m_headerRow->addLayout(textCol, 1);

        m_actionHost = new QWidget(m_headerHost);
        m_actions = new QHBoxLayout(m_actionHost);
        m_actions->setContentsMargins(0, 0, 0, 0);
        m_actions->setSpacing(6);
        m_headerRow->addWidget(m_actionHost, 0, Qt::AlignTop);

        m_outer->addWidget(m_headerHost);
    }

    m_body = new QWidget(this);
    auto* bodyLay = new QVBoxLayout(m_body);
    bodyLay->setContentsMargins(0, 0, 0, 0);
    bodyLay->setSpacing(7);
    m_outer->addWidget(m_body, 1);
}

void Card::setSubtitle(const QString& text)
{
    if (!m_subtitle) return;
    m_subtitle->setText(text);
    m_subtitle->setVisible(!text.isEmpty());
}

QHBoxLayout* Card::actionLayout()
{
    // 标题为空时动作区没建出来：这里补建一个占位头，避免调用方拿到空指针。
    if (!m_actions) {
        m_headerHost = new QWidget(this);
        m_headerRow = new QHBoxLayout(m_headerHost);
        m_headerRow->setContentsMargins(0, 0, 0, 0);
        m_headerRow->addStretch(1);
        m_actionHost = new QWidget(m_headerHost);
        m_actions = new QHBoxLayout(m_actionHost);
        m_actions->setContentsMargins(0, 0, 0, 0);
        m_actions->setSpacing(6);
        m_headerRow->addWidget(m_actionHost);
        m_outer->insertWidget(0, m_headerHost);
    }
    return m_actions;
}

QVBoxLayout* Card::bodyLayout()
{
    return qobject_cast<QVBoxLayout*>(m_body->layout());
}

QHBoxLayout* Card::footerLayout()
{
    if (!m_footerHost) {
        auto* sep = makeSeparator(this);
        m_outer->addWidget(sep);

        m_footerHost = new QWidget(this);
        m_footerHost->setObjectName(QStringLiteral("cardFooter"));
        m_footer = new QHBoxLayout(m_footerHost);
        m_footer->setContentsMargins(0, 8, 0, 0);
        m_footer->setSpacing(8);
        m_footer->addStretch(1);
        m_outer->addWidget(m_footerHost);
    }
    return m_footer;
}

void Card::setCollapsible(QWidget* target)
{
    // 先过 actionLayout()：标题为空的容器卡会补建占位头，按钮才有地方挂。
    auto* actions = actionLayout();
    m_collapseTarget = target ? target : m_body;

    m_collapseBtn = new QPushButton(QStringLiteral("收起"));
    // 收起是「视图操作」不是业务动作 → Ghost 小号，跟停止/导出这类按钮同一排不抢戏。
    setButtonRole(m_collapseBtn, ButtonRole::Ghost, true);
    m_collapseBtn->setToolTip(QStringLiteral("收起内容只留标题行，再点展开"));
    actions->addWidget(m_collapseBtn);

    connect(m_collapseBtn, &QPushButton::clicked, this, [this] {
        setCollapsed(!m_collapsed);
    });
}

void Card::setCollapsed(bool collapsed)
{
    if (!m_collapseBtn || !m_collapseTarget) return;
    m_collapsed = collapsed;
    m_collapseTarget->setVisible(!m_collapsed);
    m_collapseBtn->setText(m_collapsed ? QStringLiteral("展开") : QStringLiteral("收起"));
}

// ─────────────────────────────────────────────────────────────────────────────
//  FieldRow
// ─────────────────────────────────────────────────────────────────────────────
FieldRow::FieldRow(const QString& label, QWidget* control, QWidget* parent) : QWidget(parent)
{
    setObjectName(QStringLiteral("fieldRow"));
    auto* row = new QHBoxLayout(this);
    row->setContentsMargins(0, 0, 0, 0);
    row->setSpacing(10);

    auto* key = makeLabel(label, "fieldLabel", this);
    key->setMinimumWidth(kDefaultLabelWidth);
    key->setAlignment(Qt::AlignLeft | Qt::AlignVCenter);
    row->addWidget(key, 0);

    if (control) {
        control->setParent(this);
        row->addWidget(control, 1);
    } else {
        row->addStretch(1);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  StatusPill
// ─────────────────────────────────────────────────────────────────────────────
StatusPill::StatusPill(const QString& text, Tone tone, QWidget* parent) : QLabel(parent)
{
    setObjectName(QStringLiteral("statusPill"));
    setAlignment(Qt::AlignCenter);
    setSizePolicy(QSizePolicy::Maximum, QSizePolicy::Fixed);
    setTone(tone);
    updateText(text);
}

void StatusPill::setTone(Tone tone)
{
    setProperty("tone", QString::fromLatin1(toneName(tone)));
    repolish(this);
}

void StatusPill::updateText(const QString& text)
{
    QLabel::setText(text);
    setVisible(!text.isEmpty());
}

// ─────────────────────────────────────────────────────────────────────────────
//  StatTile
// ─────────────────────────────────────────────────────────────────────────────
StatTile::StatTile(const QString& label, QWidget* parent) : QWidget(parent)
{
    setObjectName(QStringLiteral("statTile"));
    auto* col = new QVBoxLayout(this);
    col->setContentsMargins(0, 0, 0, 0);
    col->setSpacing(4);

    m_label = makeLabel(label, "statLabel", this);
    col->addWidget(m_label);

    auto* valueRow = new QHBoxLayout;
    valueRow->setContentsMargins(0, 0, 0, 0);
    valueRow->setSpacing(6);
    m_value = makeLabel(QStringLiteral("-"), "statValue", this);
    m_unit = makeLabel(QString(), "statUnit", this);
    m_unit->setAlignment(Qt::AlignBottom);
    valueRow->addWidget(m_value, 0, Qt::AlignBottom);
    valueRow->addWidget(m_unit, 0, Qt::AlignBottom);
    valueRow->addStretch(1);
    col->addLayout(valueRow);

    m_hint = makeLabel(QString(), "statHint", this);
    m_hint->setWordWrap(true);
    m_hint->hide();
    col->addWidget(m_hint);
}

void StatTile::setValue(const QString& value, const QString& unit)
{
    if (m_value) m_value->setText(value.isEmpty() ? QStringLiteral("-") : value);
    if (m_unit) {
        m_unit->setText(unit);
        m_unit->setVisible(!unit.isEmpty());
    }
}

void StatTile::setHint(const QString& hint)
{
    if (!m_hint) return;
    m_hint->setText(hint);
    m_hint->setVisible(!hint.isEmpty());
}

void StatTile::setTone(Tone tone)
{
    if (m_value) m_value->setProperty("tone", QString::fromLatin1(toneName(tone)));
    repolish(m_value);
}

// ─────────────────────────────────────────────────────────────────────────────
//  EmptyState
// ─────────────────────────────────────────────────────────────────────────────
EmptyState::EmptyState(const QString& title, const QString& text, QWidget* parent)
    : QWidget(parent)
{
    setObjectName(QStringLiteral("emptyState"));
    auto* col = new QVBoxLayout(this);
    col->setContentsMargins(12, 12, 12, 12);
    col->setSpacing(6);
    col->setAlignment(Qt::AlignCenter);

    m_title = makeLabel(title, "emptyStateTitle", this);
    m_title->setAlignment(Qt::AlignCenter);
    col->addWidget(m_title);

    m_text = makeLabel(text, "emptyStateText", this);
    m_text->setAlignment(Qt::AlignCenter);
    m_text->setWordWrap(true);
    col->addWidget(m_text);

    m_actionRow = new QHBoxLayout;
    m_actionRow->setContentsMargins(0, 8, 0, 0);
    m_actionRow->setSpacing(8);
    m_actionRow->addStretch(1);
    m_actionRow->addStretch(1);
    col->addLayout(m_actionRow);
}

void EmptyState::setAction(QWidget* button)
{
    if (!button || !m_actionRow) return;
    button->setParent(this);
    // 插在两侧 stretcher 中间，保持居中。
    m_actionRow->insertWidget(1, button, 0, Qt::AlignCenter);
}

void EmptyState::setTitle(const QString& title)
{
    if (m_title) m_title->setText(title);
}

void EmptyState::setText(const QString& text)
{
    if (m_text) m_text->setText(text);
}

// ─────────────────────────────────────────────────────────────────────────────
//  SectionHeader
// ─────────────────────────────────────────────────────────────────────────────
SectionHeader::SectionHeader(const QString& text, QWidget* parent) : QWidget(parent)
{
    auto* row = new QHBoxLayout(this);
    row->setContentsMargins(2, 6, 2, 2);
    row->setSpacing(8);
    row->addWidget(makeLabel(text, "sectionEyebrow", this), 0);
    row->addStretch(1);
}

QFrame* makeSeparator(QWidget* parent)
{
    auto* line = new QFrame(parent);
    line->setObjectName(QStringLiteral("cardHeaderSep"));
    line->setFrameShape(QFrame::HLine);
    line->setFixedHeight(1);
    return line;
}

} // namespace kc::ui