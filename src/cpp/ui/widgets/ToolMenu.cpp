#include "ui/widgets/ToolMenu.h"

#include <QAction>
#include <QScreen>
#include <QShowEvent>

#include <functional>
#include <utility>

namespace kc::ui {

ToolMenu::ToolMenu(QWidget* parent)
    : QMenu(parent)
{
    setObjectName(QStringLiteral("toolMenu"));
    // 保持无边框感由 QSS 控制；允许原生阴影以免 Win32 透明窗口问题。
    setWindowFlags(windowFlags() | Qt::Popup | Qt::FramelessWindowHint | Qt::NoDropShadowWindowHint);
    setAttribute(Qt::WA_TranslucentBackground, false);
    applyStyle();
}

void ToolMenu::applyStyle()
{
    // 🔴 2026-11 重设计：这里原来是**窗口级 setStyleSheet**，写死了 6 个浅色 hex
    //    （白底 + #0A84FF 高亮）。弹出式 QMenu 是独立顶层窗口，它自己那份样式表
    //    会盖掉全局的 app.qss —— 深色主题下菜单永远是白的，属于「浅色补丁」。
    //    现在什么都不设：QMenu 的底、圆角、项高亮、分隔线全部由 app.qss 的
    //    `QMenu` / `QMenu::item:selected` 规则驱动，两套主题自动跟随。
    setStyleSheet(QString());
}

void ToolMenu::addItem(const QIcon& icon, const QString& text,
                       std::function<void()> onTrigger, bool checked)
{
    QAction* act = new QAction(icon, text, this);
    act->setCheckable(checked);
    if (checked) act->setChecked(true);
    if (onTrigger) {
        auto cb = std::make_shared<std::function<void()>>(std::move(onTrigger));
        connect(act, &QAction::triggered, this, [cb]() { (*cb)(); });
    }
    addAction(act);
}

void ToolMenu::popupAt(const QRect& anchorGlobal)
{
    QPoint pos(anchorGlobal.left(), anchorGlobal.bottom() + 4);
    if (QScreen* screen = this->screen()) {
        const QRect avail = screen->availableGeometry();
        const QSize hint = sizeHint();
        if (pos.y() + hint.height() > avail.bottom() && anchorGlobal.top() - hint.height() - 4 >= avail.top())
            pos.setY(anchorGlobal.top() - hint.height() - 4);
        if (pos.x() + hint.width() > avail.right())
            pos.setX(qMax(avail.left(), avail.right() - hint.width()));
    }
    popup(pos);
}

void ToolMenu::execAt(const QRect& anchorGlobal)
{
    popupAt(anchorGlobal);
    exec();
}

void ToolMenu::dismiss(bool /*animate*/)
{
    hide();
}

void ToolMenu::showEvent(QShowEvent* event)
{
    QMenu::showEvent(event);
}

} // namespace kc::ui
