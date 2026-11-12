#include "ui/dialogs/SubscriptionUpsellDialog.h"

#include "ui/widgets/UiKit.h"

#include <QHBoxLayout>
#include <QLabel>
#include <QPushButton>
#include <QVBoxLayout>

namespace kc::ui {

SubscriptionUpsellDialog::SubscriptionUpsellDialog(const QString& module, const QString& reason,
                                                   bool loggedOut, QWidget* parent)
    : GlassDialog(parent)
{
    setTitle(loggedOut ? QStringLiteral("登录后订阅") : QStringLiteral("需要有效订阅"));
    setModal(true);
    setFixedWidth(460);
    buildUi(module, reason, loggedOut);
}

void SubscriptionUpsellDialog::buildUi(const QString& module, const QString& reason,
                                       bool loggedOut)
{
    auto* body = bodyLayout();
    body->setSpacing(10);

    auto* head = new QHBoxLayout;
    head->setContentsMargins(0, 0, 0, 0);
    head->setSpacing(10);
    auto* pill = new StatusPill(loggedOut ? QStringLiteral("未登录") : QStringLiteral("订阅专属"),
                                loggedOut ? Tone::Idle : Tone::Accent, this);
    head->addWidget(pill, 0, Qt::AlignTop);
    head->addStretch(1);
    body->addLayout(head);

    m_reason = new QLabel(this);
    m_reason->setObjectName(QStringLiteral("upsellReason"));
    m_reason->setWordWrap(true);
    const QString mainText =
        reason.isEmpty()
            ? (loggedOut ? QStringLiteral("登录后才能查看并使用订阅功能。")
                         : QStringLiteral("该功能需要有效订阅：订阅期内全部功能解锁。"))
            : reason;
    m_reason->setText(mainText);
    body->addWidget(m_reason);

    if (!module.isEmpty()) {
        m_step = new QLabel(QStringLiteral("刚才的操作：%1").arg(module), this);
        m_step->setObjectName(QStringLiteral("upsellStep"));
        m_step->setWordWrap(true);
        body->addWidget(m_step);
    }

    if (loggedOut) {
        m_login = addButton(QStringLiteral("登录"), ButtonKind::Ghost, [this] {
            emit loginRequested();
            // 先关引导窗，登录框由外壳弹出；登录成功后再回到订阅引导/订阅页。
            reject();
        });
    }

    addButton(QStringLiteral("稍后"), ButtonKind::Ghost, [this] { reject(); });

    m_upgrade = addButton(QStringLiteral("去订阅"), ButtonKind::Primary, [this] {
        emit upgradeRequested();
        reject();
    });
}

} // namespace kc::ui