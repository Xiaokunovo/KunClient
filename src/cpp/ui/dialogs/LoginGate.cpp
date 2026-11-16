#include "ui/dialogs/LoginGate.h"

#include "kc/auth/AuthSession.h"
#include "ui/dialogs/AppealDialog.h"
#include "ui/dialogs/LoginDialog.h"

#include <QPointer>
#include <QString>

namespace kc::ui {

bool runBlockingLogin(QWidget* parent)
{
    auto& session = kc::auth::AuthSession::instance();
    if (session.isLoggedIn()) return true;

    kc::ui::LoginDialog login(parent);
    QPointer<kc::ui::LoginDialog> guard(&login);

    // 与 SettingsPage::openLoginDialog 同款三种方式回流（复制的是接线、刻意不
    // 共享函数——那边结尾要刷新账号/订阅行，这边只要一个 bool）。
    const auto onResult = [guard](const kc::auth::LoginResult& r) {
        if (!guard) return;
        if (r.ok()) {
            guard->reportLoginSuccess(r.username);
        } else if (r.outcome == kc::auth::LoginOutcome::Banned) {
            guard->reportAccountBanned(r.message);
        } else {
            guard->reportLoginFailure(r.message);
        }
    };

    QObject::connect(&login, &kc::ui::LoginDialog::loginRequested, &login,
                     [&session, guard, onResult](const QString& user, const QString& pass,
                                                 bool remember) {
                         if (!guard) return;
                         guard->setBusy(true);
                         session.login(user, pass, remember, onResult);
                     });
    QObject::connect(&login, &kc::ui::LoginDialog::keyLoginRequested, &login,
                     [&session, guard, onResult](const QString& key, bool remember) {
                         if (!guard) return;
                         guard->setBusy(true);
                         session.loginWithKey(key, remember, onResult);
                     });
    QObject::connect(&login, &kc::ui::LoginDialog::emailLoginRequested, &login,
                     [&session, guard, onResult](const QString& mail, const QString& code,
                                                 bool remember) {
                         if (!guard) return;
                         guard->setBusy(true);
                         session.loginWithEmailCode(mail, code, remember, onResult);
                     });
    QObject::connect(&login, &kc::ui::LoginDialog::sendCodeRequested, &login,
                     [&session, guard](const QString& mail) {
                         if (!guard) return;
                         session.requestEmailCode(mail, [guard](bool ok, const QString& message) {
                             if (!guard) return;
                             if (!ok) {
                                 guard->reportCodeSendFailed(message);
                             } else {
                                 guard->showInfo(QString::fromUtf8(u8"验证码已发送，请查收邮箱"));
                             }
                         });
                     });
    QObject::connect(&login, &kc::ui::LoginDialog::appealRequested, &login,
                     [&login](const QString& username) {
                         kc::ui::AppealDialog appeal(username, &login);
                         appeal.exec();
                         if (appeal.isSubmitted()) {
                             login.showInfo(
                                 QString::fromUtf8(u8"申诉已提交，请等待人工复核。"));
                         }
                     });

    return login.exec() == QDialog::Accepted;
}

} // namespace kc::ui
