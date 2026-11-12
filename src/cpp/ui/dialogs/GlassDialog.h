#pragma once

// GlassDialog 兼容壳（2026-11 新 UI）：玻璃材质已移除，保留同名类与 API，
// 底层改为 AnimatedDialog + 纯 QSS 卡片外观，避免大面积调用方改动。

#include "ui/dialogs/AnimatedDialog.h"

#include <QHBoxLayout>
#include <QLabel>
#include <QPushButton>
#include <QVBoxLayout>

#include <functional>

namespace kc::ui {

class GlassDialog : public AnimatedDialog {
    Q_OBJECT

public:
    explicit GlassDialog(QWidget* parent = nullptr);
    ~GlassDialog() override = default;

    void setTitle(const QString& text);
    QVBoxLayout* bodyLayout() const { return m_bodyLayout; }

    enum class ButtonKind { Ghost, Primary, Danger };
    QPushButton* addButton(const QString& text, ButtonKind kind,
                           std::function<void()> onClick);
    QPushButton* addButton(const QString& text, bool primary,
                           std::function<void()> onClick)
    {
        return addButton(text, primary ? ButtonKind::Primary : ButtonKind::Ghost,
                         std::move(onClick));
    }
    void setRadius(qreal /*radius*/) {} // 兼容，QSS 控制圆角

private:
    void applyStyle();

    QLabel* m_title = nullptr;
    QWidget* m_body = nullptr;
    QVBoxLayout* m_bodyLayout = nullptr;
    QHBoxLayout* m_buttonRow = nullptr;
};

} // namespace kc::ui
