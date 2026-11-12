#include "ui/dialogs/GlassDialog.h"

#include "ui/theme/ThemeManager.h"
#include "ui/widgets/UiKit.h"

#include <QFrame>
#include <utility>

namespace kc::ui {

GlassDialog::GlassDialog(QWidget* parent) : AnimatedDialog(parent)
{
    setObjectName(QStringLiteral("glassDialog"));
    setModal(true);

    auto* root = new QVBoxLayout(this);
    root->setContentsMargins(24, 20, 24, 18);
    root->setSpacing(14);

    m_title = new QLabel(this);
    m_title->setObjectName(QStringLiteral("dialogTitle"));
    m_title->hide();
    root->addWidget(m_title);

    m_body = new QWidget(this);
    m_body->setObjectName(QStringLiteral("dialogBody"));
    m_bodyLayout = new QVBoxLayout(m_body);
    m_bodyLayout->setContentsMargins(0, 0, 0, 0);
    m_bodyLayout->setSpacing(10);
    root->addWidget(m_body, 1);

    auto* btnHost = new QWidget(this);
    m_buttonRow = new QHBoxLayout(btnHost);
    m_buttonRow->setContentsMargins(0, 6, 0, 0);
    m_buttonRow->setSpacing(8);
    m_buttonRow->addStretch(1);
    root->addWidget(btnHost);

    // 🔴 2026-11 重设计：这里是**窗口级** setStyleSheet，之前写死了 5 个 hex ——
    //    深色主题下弹窗永远是白底黑字，是「浅色补丁」的典型。现在全部走令牌，
    //    并且只声明本窗自己的三件事（底、标题、按钮角色），其余继承全局 app.qss。
    applyStyle();
    connect(&ThemeManager::instance(), &ThemeManager::themeChanged, this,
            [this](bool) { applyStyle(); });
}

void GlassDialog::applyStyle()
{
    const auto& tm = ThemeManager::instance();
    const auto hex = [](const QColor& c) { return c.name(QColor::HexRgb).toUpper(); };
    const QColor surface = tm.color(ColorToken::Surface);
    const QColor border = tm.color(ColorToken::Border);
    const QColor text = tm.color(ColorToken::Text);
    const int radius = tm.radius(RadiusToken::XLarge);

    setStyleSheet(
        QStringLiteral(
            "QDialog#glassDialog { background: %1; border: 1px solid %2; border-radius: %3px; }"
            "QLabel#dialogTitle { color: %4; font-size: 16px; font-weight: 600; }")
            .arg(hex(surface), hex(border))
            .arg(radius)
            .arg(hex(text)));
}

void GlassDialog::setTitle(const QString& text)
{
    if (!m_title) return;
    m_title->setText(text);
    m_title->setVisible(!text.isEmpty());
}

QPushButton* GlassDialog::addButton(const QString& text, ButtonKind kind,
                                    std::function<void()> onClick)
{
    auto* btn = new QPushButton(text, this);
    // 按钮角色走 UiKit 的四种：primary / secondary(ghost) / dangerSolid。
    setButtonRole(btn,
                  kind == ButtonKind::Primary ? ButtonRole::Primary
                  : kind == ButtonKind::Danger ? ButtonRole::DangerSolid
                                               : ButtonRole::Secondary);
    if (onClick) {
        auto cb = std::make_shared<std::function<void()>>(std::move(onClick));
        connect(btn, &QPushButton::clicked, this, [cb]() { (*cb)(); });
    }
    m_buttonRow->addWidget(btn);
    return btn;
}

} // namespace kc::ui