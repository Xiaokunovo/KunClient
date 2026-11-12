#pragma once

#include <QMenu>

namespace kc::ui {

/// ToolMenu — 新 UI 的轻量上下文/下拉菜单（替代已删除的 GlassMenu）。
///
/// API 与旧 GlassMenu 保持兼容（addItem/addSeparator/popupAt/execAt），
/// 让消费方只需改类型名即可。外观完全由 QSS（QMenu / QMenu::item）驱动，
/// 不再自绘玻璃。
class ToolMenu : public QMenu {
    Q_OBJECT

public:
    explicit ToolMenu(QWidget* parent = nullptr);
    ~ToolMenu() override = default;

    void addItem(const QIcon& icon, const QString& text,
                 std::function<void()> onTrigger, bool checked = false);
    void addSeparator() { QMenu::addSeparator(); }

    /// 在 anchorGlobal 下方弹出（空间不足时 Qt 自动翻转）。
    void popupAt(const QRect& anchorGlobal);
    /// 模态执行，等价 QMenu::exec。
    void execAt(const QRect& anchorGlobal);
    /// 收起菜单（animate 参数保留兼容，当前直接 hide）。
    void dismiss(bool animate = true);

protected:
    void showEvent(QShowEvent* event) override;

private:
    void applyStyle();
};

} // namespace kc::ui
