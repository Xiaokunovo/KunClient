#include "ui/dialogs/ToolDialog.h"

#include "ui/theme/ThemeManager.h"

#include <QFrame>
#include <QHBoxLayout>
#include <QLabel>
#include <QPushButton>
#include <QShowEvent>
#include <QVBoxLayout>

namespace kc::ui {

ToolDialog::ToolDialog(QWidget* parent)
    : AnimatedDialog(parent)
{
    setWindowFlags(Qt::Dialog | Qt::FramelessWindowHint);
    setAttribute(Qt::WA_TranslucentBackground, true);
    setModal(true);

    // 外层留白（透明），内层 #toolDialogRoot 由全局 QSS 画实色圆角卡片。
    auto* outer = new QVBoxLayout(this);
    outer->setContentsMargins(1, 1, 1, 1);
    auto* root = new QFrame(this);
    root->setObjectName(QStringLiteral("toolDialogRoot"));
    outer->addWidget(root);

    auto* layout = new QVBoxLayout(root);
    layout->setContentsMargins(16, 12, 16, 10);
    layout->setSpacing(12);

    m_title = new QLabel(root);
    m_title->setObjectName(QStringLiteral("toolDialogTitle"));
    m_title->setWordWrap(true);
    m_title->hide();
    layout->addWidget(m_title);

    m_body = new QWidget(root);
    m_bodyLayout = new QVBoxLayout(m_body);
    m_bodyLayout->setContentsMargins(0, 0, 0, 0);
    m_bodyLayout->setSpacing(8);
    layout->addWidget(m_body);

    auto* buttonHost = new QWidget(root);
    m_buttonRow = new QHBoxLayout(buttonHost);
    m_buttonRow->setContentsMargins(0, 0, 0, 0);
    m_buttonRow->setSpacing(10);
    m_buttonRow->addStretch(1);
    layout->addWidget(buttonHost);
}

ToolDialog::~ToolDialog() = default;

void ToolDialog::setTitle(const QString& text)
{
    m_title->setText(text);
    m_title->setVisible(!text.isEmpty());
}

void ToolDialog::setRadius(qreal radius)
{
    // 圆角现由 QSS 定死；保留接口只为兼容旧调用点。
    m_radius = radius;
}

QPushButton* ToolDialog::addButton(const QString& text, ButtonKind kind,
                                   std::function<void()> onClick)
{
    auto* btn = new QPushButton(text, this);
    btn->setCursor(Qt::PointingHandCursor);
    btn->setMinimumHeight(34);
    btn->setMinimumWidth(96);

    // 🔴 按钮外观走全局 QSS（objectName），不用控件级 setStyleSheet：
    //    frameless 透明窗口里控件级 background 会被别的规则盖掉（历史实测）。
    if (kind == ButtonKind::Danger) {
        btn->setObjectName(QStringLiteral("btnDangerSolid"));
    } else if (kind == ButtonKind::Primary) {
        btn->setObjectName(QStringLiteral("btnPrimary"));
    } else {
        btn->setObjectName(QStringLiteral("btnSecondary"));
    }

    m_buttonRow->addWidget(btn);
    if (onClick) {
        QObject::connect(btn, &QPushButton::clicked, this, [onClick] { onClick(); });
    }
    return btn;
}

void ToolDialog::showEvent(QShowEvent* event)
{
    AnimatedDialog::showEvent(event);   // 入场淡入 + 上浮
    adjustSize();
}

} // namespace kc::ui
