#include "kc/auth/MembershipService.h"

#include "kc/billing/SubscriptionGate.h"

#include <QByteArray>
#include <QString>

namespace kc {

namespace {

/// 兼容旧脚本的 CI / 排障开关（免费版下已无实际作用，保留以免外部脚本报错）。
/// 只认 "1"：写成 "true"/"yes" 是常见笔误，这里宁可不生效也不要误解。
bool skipLicense()
{
    const QByteArray v = qgetenv("KC_SKIP_LICENSE").trimmed();
    return v == "1";
}

} // namespace

QString MembershipService::userName()
{
    // 保持旧的空实现：本类可能在 worker 线程被调用，而 AuthSession::instance()
    // 首次构造会建 QNetworkAccessManager（必须 UI 线程）。用户名展示走 AuthSession。
    return QString();
}

void MembershipService::setUser(const QString&, const QString&, const QString&)
{
    // 免费版没有本地的会员等级/额度需要同步；账号身份由 AuthSession 持有。
}

bool MembershipService::ensureAllowed(const QString& module, const QString& action)
{
    if (skipLicense()) return true;
    // 线程安全：ensure() 只读 SubscriptionGate 的互斥保护快照，绝不发网络/弹窗。
    return billing::SubscriptionGate::instance().ensure(module, action);
}

bool MembershipService::guardAndConsume(const QString& module, const QString& key)
{
    if (skipLicense()) return true;
    return billing::SubscriptionGate::instance().ensure(module, key);
}

bool MembershipService::consume(const QString& key)
{
    if (skipLicense()) return true;
    // 旧签名只有 key（通常是 feature 名），拿它当动作名记录，module 留空由 UI 兜底。
    return billing::SubscriptionGate::instance().ensure(QString(), key);
}

} // namespace kc