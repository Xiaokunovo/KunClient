#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  ToolDialog —— 统一工具弹窗基类（GlassDialog 的实色继任者，2026-11-07）
//
//  与旧 GlassDialog 的差别只有「皮」：不再采样壁纸磨砂折射，而是 QSS 的
//  `#toolDialogRoot` 实色卡片（白底 / 深色底 + 1px 描边 + 12px 圆角）。
//  API 一比一保留（setTitle / bodyLayout / addButton / setRadius），
//  旧弹窗子类只需改基类名与 include。
//
//  用法：
//      auto* dlg = new ToolDialog(parent);
//      dlg->setTitle("擦除分区");
//      dlg->bodyLayout()->addWidget(new QLabel("...", dlg));
//      dlg->addButton("取消", false, [dlg]{ dlg->reject(); });
//      dlg->addButton("擦除", ToolDialog::ButtonKind::Danger, [dlg]{ ...; dlg->accept(); });
//      dlg->exec();
// ─────────────────────────────────────────────────────────────────────────────

#include "ui/dialogs/AnimatedDialog.h"

#include <QString>

#include <functional>
#include <utility>

class QLabel;
class QHBoxLayout;
class QPushButton;
class QVBoxLayout;

namespace kc::ui {

class ToolDialog : public AnimatedDialog {
    Q_OBJECT

public:
    explicit ToolDialog(QWidget* parent = nullptr);
    ~ToolDialog() override;

    void setTitle(const QString& text);
    /// 正文容器布局（往这里塞任意控件）。
    QVBoxLayout* bodyLayout() const { return m_bodyLayout; }

    /// 按钮种类：Ghost（描边次级）/ Primary（强调色实心）/ Danger（危险红实心）。
    enum class ButtonKind { Ghost, Primary, Danger };

    /// 追加一个底部按钮。
    QPushButton* addButton(const QString& text, ButtonKind kind,
                           std::function<void()> onClick);
    /// 兼容重载：primary=true 等价 Primary，false 等价 Ghost。
    QPushButton* addButton(const QString& text, bool primary,
                           std::function<void()> onClick)
    {
        return addButton(text, primary ? ButtonKind::Primary : ButtonKind::Ghost,
                         std::move(onClick));
    }
    /// 圆角（px）。保留以兼容旧调用点；新皮由 QSS 定死，这里只存不查。
    void setRadius(qreal radius);

protected:
    void showEvent(QShowEvent* event) override;

private:
    QLabel* m_title = nullptr;
    QWidget* m_body = nullptr;
    QVBoxLayout* m_bodyLayout = nullptr;
    QHBoxLayout* m_buttonRow = nullptr;
    qreal m_radius = 12.0;
};

} // namespace kc::ui
