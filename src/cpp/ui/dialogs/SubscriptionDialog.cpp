#include "ui/dialogs/SubscriptionDialog.h"

#include "kc/auth/AuthSession.h"
#include "ui/dialogs/CheckoutDialog.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/NotificationBar.h"
#include "ui/widgets/UiKit.h"

#include <QDateTime>
#include <QFrame>
#include <QGridLayout>
#include <QHBoxLayout>
#include <QLabel>
#include <QLineEdit>
#include <QPointer>
#include <QDialog>
#include <QPushButton>
#include <QScrollArea>
#include <QSizePolicy>
#include <QStyle>
#include <QVBoxLayout>

#include <algorithm>

namespace kc::ui {
namespace {

/// 分 → 展示金额。整数元不带小数点（与服务端 price_cents 的口径一致：2800 → ￥28）。
QString moneyText(int cents)
{
    if (cents <= 0) return QStringLiteral("￥0");
    const int yuan = cents / 100;
    const int rest = cents % 100;
    if (rest == 0) return QStringLiteral("￥%1").arg(yuan);
    return QStringLiteral("￥%1.%2").arg(yuan).arg(rest, 2, 10, QLatin1Char('0'));
}

/// 改 QSS 动态属性后必须 repolish，否则配色不重算（Qt 只认 style 变化事件）。
void repolish(QWidget* w)
{
    if (!w) return;
    w->style()->unpolish(w);
    w->style()->polish(w);
    w->update();
}

/// 值标签（与设置页同一观感：fieldValue 右列加粗）。
QLabel* valueLabel(QWidget* parent)
{
    auto* label = new QLabel(QStringLiteral("-"), parent);
    label->setObjectName(QStringLiteral("fieldValue"));
    return label;
}

/// 订单状态 → 药丸配色。
Tone orderTone(const QString& status)
{
    if (status == QLatin1String("paid")) return Tone::Ok;
    if (status == QLatin1String("pending")) return Tone::Warn;
    if (status == QLatin1String("refunded")) return Tone::Danger;
    return Tone::Idle;   // closed / 未知
}

} // namespace

SubscriptionDialog::SubscriptionDialog(QWidget* parent) : GlassDialog(parent)
{
    setObjectName(QStringLiteral("subscriptionDialog"));
    setTitle(QStringLiteral("订阅"));
    // 弹窗尺寸：套餐是左右两张卡，窄了会挤成「月付一半、年付一半」读不清；
    // 高度限制在 720 以内，矮屏上内部滚动而不是把按钮顶出窗外。
    resize(760, 680);
    setMinimumSize(680, 520);
    buildUi();

    // 数据层 → 本页：只在 UI 线程（SubscriptionService 的约定）。
    auto& svc = kc::billing::SubscriptionService::instance();
    connect(&svc, &kc::billing::SubscriptionService::stateChanged, this, [this] {
        refreshStatus();
        refreshTrial();
        refreshRedeemState();
    });
    connect(&svc, &kc::billing::SubscriptionService::plansChanged, this,
            &SubscriptionDialog::refreshPlanCards);
    connect(&svc, &kc::billing::SubscriptionService::ordersChanged, this,
            &SubscriptionDialog::refreshOrders);
    connect(&svc, &kc::billing::SubscriptionService::errorOccurred, this,
            [this](const QString& message) {
                if (!message.isEmpty() && m_notify) {
                    m_notify->notify(message, NotifyLevel::Error, 5000);
                }
            });
    connect(&svc, &kc::billing::SubscriptionService::loginRequired, this, [this] {
        if (m_notify) {
            m_notify->notify(QStringLiteral("登录状态已失效，请重新登录"),
                             NotifyLevel::Warning, 5000);
        }
        refreshStatus();
        refreshRedeemState();
    });

    // 底部动作：关闭。订阅窗是「看一眼/办件事就关」的模态，不需要第二个主按钮。
    // GlassDialog 的 addButton 会装进它自带的按钮行（右对齐）。
    addButton(QStringLiteral("关闭"), GlassDialog::ButtonKind::Ghost,
              [this] { accept(); });

    refreshStatus();
    refreshPlanCards();
    refreshTrial();
    refreshOrders();
    refreshRedeemState();
}

SubscriptionDialog::~SubscriptionDialog() = default;

// ─────────────────────────────────────────────────────────────────────────────
//  界面骨架
// ─────────────────────────────────────────────────────────────────────────────
void SubscriptionDialog::buildUi()
{
    // GlassDialog 已经提供了 title 栏 + bodyLayout（QSS 卡片外观、入场动画）。
    auto* root = bodyLayout();
    root->setContentsMargins(0, 0, 0, 0);
    root->setSpacing(0);

    m_notify = new NotificationBar(this);
    m_notify->hide();
    root->addWidget(m_notify);

    auto* scroll = new QScrollArea(this);
    scroll->setWidgetResizable(true);
    scroll->setFrameShape(QFrame::NoFrame);
    scroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    root->addWidget(scroll, 1);

    auto* host = new QWidget(scroll);
    auto* col = new QVBoxLayout(host);
    col->setContentsMargins(16, 4, 16, 10);
    col->setSpacing(16);

    // ── 状态卡 ─────────────────────────────────────────────────────────────
    m_statusCard = new Card(QStringLiteral("我的订阅"), host);
    m_statusCard->setObjectName(QStringLiteral("subStatusCard"));
    m_statusCard->setSubtitle(QStringLiteral("账号当前权益、到期时间与可用动作"));
    {
        auto* body = m_statusCard->bodyLayout();

        auto* stateRow = new QHBoxLayout;
        stateRow->setContentsMargins(0, 0, 0, 0);
        stateRow->setSpacing(10);
        m_statePill = new StatusPill(QString(), Tone::Idle, m_statusCard);
        m_stateTitle = new QLabel(m_statusCard);
        m_stateTitle->setObjectName(QStringLiteral("subStateTitle"));
        stateRow->addWidget(m_statePill, 0, Qt::AlignVCenter);
        stateRow->addWidget(m_stateTitle, 0, Qt::AlignVCenter);
        stateRow->addStretch(1);
        body->addLayout(stateRow);

        m_stateText = new QLabel(m_statusCard);
        m_stateText->setObjectName(QStringLiteral("subStateText"));
        m_stateText->setWordWrap(true);
        body->addWidget(m_stateText);

        // 三项读数：当前套餐 / 到期时间 / 剩余天数。两列排，避免状态卡被拉太高。
        auto* fieldsHost = new QWidget(m_statusCard);
        auto* grid = new QGridLayout(fieldsHost);
        grid->setContentsMargins(0, 2, 0, 2);
        grid->setHorizontalSpacing(28);
        grid->setVerticalSpacing(8);
        grid->setColumnStretch(0, 1);
        grid->setColumnStretch(1, 1);

        m_planNameValue = valueLabel(m_statusCard);
        m_expireValue = valueLabel(m_statusCard);
        m_daysValue = valueLabel(m_statusCard);
        grid->addWidget(new FieldRow(QStringLiteral("当前套餐"), m_planNameValue, fieldsHost), 0, 0);
        grid->addWidget(new FieldRow(QStringLiteral("到期时间"), m_expireValue, fieldsHost), 0, 1);
        grid->addWidget(new FieldRow(QStringLiteral("剩余天数"), m_daysValue, fieldsHost), 1, 0);
        body->addWidget(fieldsHost);

        auto* btnRow = new QHBoxLayout;
        btnRow->setContentsMargins(0, 4, 0, 0);
        btnRow->setSpacing(8);
        m_loginBtn = makeActionButton(QStringLiteral("登录"), ButtonRole::Primary, true);
        connect(m_loginBtn, &QPushButton::clicked, this, &SubscriptionDialog::loginRequested);
        m_buyBtn = makeActionButton(QStringLiteral("立即订阅"), ButtonRole::Secondary, true);
        connect(m_buyBtn, &QPushButton::clicked, this, [this] {
            const auto plans = kc::billing::SubscriptionService::instance().plans();
            if (plans.isEmpty()) {
                if (m_notify) {
                    m_notify->notify(QStringLiteral("套餐还没加载出来，请点「刷新」重试"),
                                     NotifyLevel::Info, 3000);
                }
                return;
            }
            const kc::billing::PlanInfo* chosen = nullptr;
            for (const auto& plan : plans) {
                if (plan.featured) { chosen = &plan; break; }
            }
            if (!chosen) {
                for (const auto& plan : plans) {
                    if (plan.durationDays >= 360) { chosen = &plan; break; }
                }
            }
            if (!chosen) chosen = &plans.first();
            openCheckout(chosen->code);
        });
        m_renewBtn = makeActionButton(QStringLiteral("续费"), ButtonRole::Secondary, true);
        connect(m_renewBtn, &QPushButton::clicked, this, &SubscriptionDialog::openCurrentPlanCheckout);
        m_refreshBtn = makeActionButton(QStringLiteral("刷新"), ButtonRole::Ghost, true);
        connect(m_refreshBtn, &QPushButton::clicked, this, &SubscriptionDialog::reloadFromServer);

        btnRow->addWidget(m_loginBtn);
        btnRow->addWidget(m_buyBtn);
        btnRow->addWidget(m_renewBtn);
        btnRow->addWidget(m_refreshBtn);
        btnRow->addStretch(1);
        body->addLayout(btnRow);
    }
    col->addWidget(m_statusCard);

    // ── 套餐卡 ─────────────────────────────────────────────────────────────
    col->addWidget(new SectionHeader(QStringLiteral("选择套餐"), host));
    m_plansHost = new QWidget(host);
    m_plansRow = new QHBoxLayout(m_plansHost);
    m_plansRow->setContentsMargins(0, 0, 0, 0);
    m_plansRow->setSpacing(16);
    col->addWidget(m_plansHost);

    // ── 试用卡（trialEligible 才显示）──────────────────────────────────────
    m_trialCard = new Card(QStringLiteral("免费试用"), host);
    m_trialCard->setSubtitle(QStringLiteral("先体验完整功能，再决定是否订阅"));
    {
        m_trialText = new QLabel(m_trialCard);
        m_trialText->setObjectName(QStringLiteral("subStateText"));
        m_trialText->setWordWrap(true);
        m_trialCard->bodyLayout()->addWidget(m_trialText);

        auto* row = new QHBoxLayout;
        row->setContentsMargins(0, 0, 0, 0);
        row->setSpacing(10);
        m_trialBtn = makeActionButton(QStringLiteral("领取试用"), ButtonRole::Secondary, true);
        connect(m_trialBtn, &QPushButton::clicked, this, &SubscriptionDialog::startTrial);
        m_trialStatus = new QLabel(m_trialCard);
        m_trialStatus->setObjectName(QStringLiteral("subRedeemStatus"));
        row->addWidget(m_trialBtn);
        row->addWidget(m_trialStatus, 1);
        m_trialCard->bodyLayout()->addLayout(row);
    }
    m_trialCard->hide();
    col->addWidget(m_trialCard);

    // ── 兑换码卡 ───────────────────────────────────────────────────────────
    {
        auto* redeemCard = new Card(QStringLiteral("兑换码"), host);
        redeemCard->setSubtitle(QStringLiteral("输入兑换码可直接开通或延长订阅"));

        auto* row = new QHBoxLayout;
        row->setContentsMargins(0, 0, 0, 0);
        row->setSpacing(8);
        m_redeemInput = new QLineEdit(redeemCard);
        m_redeemInput->setObjectName(QStringLiteral("subRedeemInput"));
        m_redeemInput->setPlaceholderText(QStringLiteral("输入兑换码，例如 KUN-XXXX-XXXX-XXXX"));
        m_redeemInput->setClearButtonEnabled(true);
        m_redeemBtn = makeActionButton(QStringLiteral("兑换"), ButtonRole::Secondary, true);
        connect(m_redeemBtn, &QPushButton::clicked, this, &SubscriptionDialog::redeem);
        connect(m_redeemInput, &QLineEdit::returnPressed, this, &SubscriptionDialog::redeem);
        row->addWidget(m_redeemInput, 1);
        row->addWidget(m_redeemBtn);
        redeemCard->bodyLayout()->addLayout(row);

        m_redeemStatus = new QLabel(redeemCard);
        m_redeemStatus->setObjectName(QStringLiteral("subRedeemStatus"));
        m_redeemStatus->setWordWrap(true);
        redeemCard->bodyLayout()->addWidget(m_redeemStatus);
        col->addWidget(redeemCard);
    }

    // ── 订单卡 ─────────────────────────────────────────────────────────────
    {
        auto* ordersCard = new Card(QStringLiteral("订单记录"), host);
        ordersCard->setSubtitle(QStringLiteral("最近 20 笔订单，支付状态以服务端为准"));
        m_ordersBody = ordersCard->bodyLayout();
        m_ordersEmpty = new QLabel(QStringLiteral("还没有订单。开通订阅或使用兑换码后会在这里显示。"),
                                   ordersCard);
        m_ordersEmpty->setObjectName(QStringLiteral("subEmptyHint"));
        m_ordersEmpty->setWordWrap(true);
        m_ordersBody->addWidget(m_ordersEmpty);
        col->addWidget(ordersCard);
    }

    // ── 说明 ───────────────────────────────────────────────────────────────
    {
        auto* notes = new Card(QStringLiteral("说明"), host);
        auto* text = new QLabel(notes);
        text->setObjectName(QStringLiteral("subNoteText"));
        text->setWordWrap(true);
        text->setText(QStringLiteral(
            "· 订阅与账号绑定：换设备登录同一账号即可继续使用。\n"
            "· 续费与兑换都从当前到期日之后叠加，不会浪费剩余天数。\n"
            "· 支付完成后权益会自动刷新；若几分钟后仍未生效，点「刷新」或重启客户端。\n"
            "· 试用每个账号仅限一次；已有付费订阅的账号不能再领取。"));
        notes->bodyLayout()->addWidget(text);
        col->addWidget(notes);
    }

    col->addStretch(1);
    scroll->setWidget(host);
}

QPushButton* SubscriptionDialog::makeActionButton(const QString& text, ButtonRole role, bool small,
                                                const char* /*slotHint*/)
{
    auto* button = new QPushButton(text, m_statusCard);
    setButtonRole(button, role, small);
    return button;
}

// ─────────────────────────────────────────────────────────────────────────────
//  状态卡
// ─────────────────────────────────────────────────────────────────────────────
void SubscriptionDialog::refreshStatus()
{
    const auto& auth = kc::auth::AuthSession::instance();
    const auto entitlement = kc::billing::SubscriptionService::instance().entitlement();
    const bool loggedIn = auth.isLoggedIn();

    QString pillText;
    QString title;
    QString detail;
    Tone tone = Tone::Idle;

    if (!loggedIn) {
        pillText = QStringLiteral("未登录");
        title = QStringLiteral("登录后管理订阅");
        detail = QStringLiteral("登录后可查看套餐、开通/续费、使用兑换码并查看订单。");
        tone = Tone::Idle;
    } else if (entitlement.isTrial()) {
        pillText = QStringLiteral("试用中");
        title = QStringLiteral("试用进行中");
        detail = QStringLiteral("试用期内全部功能可用。到期后可选择套餐继续使用。");
        tone = Tone::Accent;
    } else if (entitlement.isActive()) {
        pillText = QStringLiteral("订阅中");
        title = QStringLiteral("订阅已生效");
        detail = QStringLiteral("全部功能已解锁，续费会在当前到期日之后叠加。");
        tone = Tone::Ok;
    } else {
        const bool expired = entitlement.status == QLatin1String("expired")
                             || (entitlement.periodEndMs > 0
                                 && entitlement.periodEndMs
                                        <= QDateTime::currentMSecsSinceEpoch());
        if (expired) {
            pillText = QStringLiteral("已过期");
            title = QStringLiteral("订阅已过期");
            detail = QStringLiteral("订阅已到期，续费后立即恢复全部功能。");
            tone = Tone::Warn;
        } else {
            pillText = QStringLiteral("未订阅");
            title = QStringLiteral("尚未订阅");
            detail = QStringLiteral("选择下方套餐开通，或使用兑换码直接激活。");
            tone = Tone::Idle;
        }
        if (!entitlement.reason.isEmpty()) detail = entitlement.reason;
    }

    m_statePill->updateText(pillText);
    m_statePill->setTone(tone);
    m_stateTitle->setText(title);
    m_stateText->setText(detail);
    m_stateText->setProperty("tone", QString::fromLatin1(toneName(tone)));
    repolish(m_stateText);

    QString planName = QStringLiteral("-");
    QString expire = QStringLiteral("-");
    QString days = QStringLiteral("-");
    if (loggedIn) {
        if (!entitlement.planName.isEmpty()) {
            planName = entitlement.planName;
        } else if (entitlement.isTrial()) {
            planName = QStringLiteral("免费试用");
        }
        if (entitlement.periodEndMs > 0) {
            expire = QDateTime::fromMSecsSinceEpoch(entitlement.periodEndMs)
                         .toString(QStringLiteral("yyyy-MM-dd HH:mm"));
        }
        if (entitlement.daysLeft > 0) {
            days = QStringLiteral("剩 %1 天").arg(entitlement.daysLeft);
        }
    }
    m_planNameValue->setText(planName);
    m_expireValue->setText(expire);
    m_daysValue->setText(days);

    const bool active = loggedIn && entitlement.isActive();
    const bool trial = loggedIn && entitlement.isTrial();
    const bool expired = loggedIn && !active && !trial
                         && (entitlement.status == QLatin1String("expired")
                             || (entitlement.periodEndMs > 0
                                 && entitlement.periodEndMs
                                        <= QDateTime::currentMSecsSinceEpoch()));
    if (m_loginBtn) m_loginBtn->setVisible(!loggedIn);
    if (m_buyBtn) m_buyBtn->setVisible(loggedIn && !active && !expired);
    if (m_renewBtn) m_renewBtn->setVisible(active || expired);
}

// ─────────────────────────────────────────────────────────────────────────────
//  套餐卡
// ─────────────────────────────────────────────────────────────────────────────
void SubscriptionDialog::refreshPlanCards()
{
    if (!m_plansRow) return;
    while (QLayoutItem* item = m_plansRow->takeAt(0)) {
        if (QWidget* widget = item->widget()) widget->deleteLater();
        delete item;
    }

    QVector<kc::billing::PlanInfo> plans = kc::billing::SubscriptionService::instance().plans();
    if (plans.isEmpty()) {
        auto* hint = new QLabel(QStringLiteral("套餐暂时没加载出来。点「刷新」重试；"
                                              "若一直失败，请检查网络或服务器地址。"),
                                m_plansHost);
        hint->setObjectName(QStringLiteral("subEmptyHint"));
        hint->setWordWrap(true);
        m_plansRow->addWidget(hint, 1);
        return;
    }

    std::sort(plans.begin(), plans.end(), [](const auto& a, const auto& b) {
        if (a.sort != b.sort) return a.sort < b.sort;
        return a.priceCents < b.priceCents;
    });

    // 年付省多少钱：只按「月付价 × 12 − 年付价」算，价格永远来自服务端。
    int monthlyCents = -1;
    int annualCents = -1;
    for (const auto& plan : plans) {
        if (monthlyCents < 0 && plan.durationDays > 0 && plan.durationDays <= 31)
            monthlyCents = plan.priceCents;
        if (annualCents < 0 && plan.durationDays >= 360) annualCents = plan.priceCents;
    }
    const int saveCents = (monthlyCents > 0 && annualCents > 0
                           && annualCents < monthlyCents * 12)
                              ? monthlyCents * 12 - annualCents
                              : 0;

    for (const auto& plan : plans) {
        const bool annual = plan.durationDays >= 360;
        const bool featured = plan.featured || annual;

        auto* card = new QFrame(m_plansHost);
        card->setObjectName(QStringLiteral("subPlanCard"));
        card->setAttribute(Qt::WA_StyledBackground, true);
        card->setProperty("featured", featured);
        card->setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Preferred);

        auto* lay = new QVBoxLayout(card);
        lay->setContentsMargins(18, 16, 18, 16);
        lay->setSpacing(8);

        auto* badgeRow = new QHBoxLayout;
        badgeRow->setContentsMargins(0, 0, 0, 0);
        badgeRow->setSpacing(6);
        if (!plan.badge.isEmpty()) {
            auto* badge = new QLabel(plan.badge, card);
            badge->setObjectName(QStringLiteral("subPlanBadge"));
            badgeRow->addWidget(badge, 0);
        }
        if (annual && saveCents > 0) {
            auto* save = new QLabel(QStringLiteral("省 %1").arg(moneyText(saveCents)), card);
            save->setObjectName(QStringLiteral("subPlanSave"));
            badgeRow->addWidget(save, 0);
        }
        badgeRow->addStretch(1);
        lay->addLayout(badgeRow);

        auto* name = new QLabel(plan.name.isEmpty() ? plan.code : plan.name, card);
        name->setObjectName(QStringLiteral("subPlanName"));
        lay->addWidget(name);

        auto* priceRow = new QHBoxLayout;
        priceRow->setContentsMargins(0, 0, 0, 0);
        priceRow->setSpacing(6);
        auto* price = new QLabel(plan.priceText(), card);
        price->setObjectName(QStringLiteral("subPlanPrice"));
        priceRow->addWidget(price, 0, Qt::AlignBottom);
        const QString duration = planDurationText(plan.durationDays);
        if (!duration.isEmpty()) {
            auto* per = new QLabel(QStringLiteral("/ %1").arg(duration), card);
            per->setObjectName(QStringLiteral("subPlanDuration"));
            priceRow->addWidget(per, 0, Qt::AlignBottom);
        }
        priceRow->addStretch(1);
        lay->addLayout(priceRow);

        const QString monthly = plan.monthlyEquivalentText();
        if (!monthly.isEmpty()) {
            auto* hint = new QLabel(monthly, card);
            hint->setObjectName(QStringLiteral("subPlanHint"));
            lay->addWidget(hint);
        }

        lay->addWidget(makeSeparator(card));

        const QStringList features = {QStringLiteral("· 全部功能解锁（设备 / 工具 / 云端）"),
                                      QStringLiteral("· 云端驱动与云端更新"),
                                      QStringLiteral("· 有效期 %1 天")
                                          .arg(plan.durationDays > 0 ? plan.durationDays : 0)};
        for (const QString& feature : features) {
            auto* line = new QLabel(feature, card);
            line->setObjectName(QStringLiteral("subPlanFeature"));
            lay->addWidget(line);
        }
        lay->addStretch(1);

        auto* buy = new QPushButton(QStringLiteral("立即订阅"), card);
        setButtonRole(buy, featured ? ButtonRole::Primary : ButtonRole::Secondary);
        connect(buy, &QPushButton::clicked, this, [this, code = plan.code] {
            openCheckout(code);
        });
        lay->addWidget(buy);

        m_plansRow->addWidget(card, 1);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  试用 / 兑换 / 订单
// ─────────────────────────────────────────────────────────────────────────────
void SubscriptionDialog::refreshTrial()
{
    if (!m_trialCard) return;
    const auto& auth = kc::auth::AuthSession::instance();
    const auto entitlement = kc::billing::SubscriptionService::instance().entitlement();
    const bool visible = auth.isLoggedIn() && entitlement.trialEnabled && entitlement.trialEligible;
    m_trialCard->setVisible(visible);
    if (!visible) return;

    const int days = entitlement.trialDays > 0 ? entitlement.trialDays : 7;
    m_trialText->setText(QStringLiteral("每个账号仅可领取一次，共 %1 天，领取后立即生效；"
                                        "已有付费订阅或已用过试用则无法再领。")
                             .arg(days));
    if (m_trialBtn) {
        m_trialBtn->setText(QStringLiteral("领取 %1 天试用").arg(days));
        m_trialBtn->setEnabled(true);
    }
    if (m_trialStatus) m_trialStatus->clear();
}

void SubscriptionDialog::startTrial()
{
    if (!requireLogin(QStringLiteral("领取试用"))) return;
    if (m_trialBtn) {
        m_trialBtn->setEnabled(false);
        m_trialStatus->setText(QStringLiteral("正在领取…"));
    }
    QPointer<SubscriptionDialog> guard(this);
    kc::billing::SubscriptionService::instance().startTrial(
        [guard](bool ok, const QString& message) {
            if (!guard) return;
            if (guard->m_trialBtn) guard->m_trialBtn->setEnabled(true);
            if (guard->m_trialStatus) {
                guard->m_trialStatus->setText(ok ? QStringLiteral("试用已开通，权益刷新中…")
                                                 : message);
                guard->m_trialStatus->setProperty("state", ok ? "ok" : "error");
                repolish(guard->m_trialStatus);
            }
            if (ok) {
                kc::billing::SubscriptionService::instance().refresh();
                if (guard->m_notify) {
                    guard->m_notify->notify(QStringLiteral("试用已开通"),
                                            NotifyLevel::Success, 3000);
                }
            }
        });
}

void SubscriptionDialog::refreshRedeemState()
{
    if (!m_redeemBtn || !m_redeemInput) return;
    const bool loggedIn = kc::auth::AuthSession::instance().isLoggedIn();
    m_redeemBtn->setEnabled(loggedIn);
    m_redeemInput->setEnabled(loggedIn);
    if (!loggedIn && m_redeemStatus && m_redeemStatus->text().isEmpty()) {
        m_redeemStatus->setText(QStringLiteral("登录后可使用兑换码。"));
        m_redeemStatus->setProperty("state", "idle");
        repolish(m_redeemStatus);
    } else if (loggedIn && m_redeemStatus && m_redeemStatus->text().isEmpty()) {
        m_redeemStatus->clear();
    }
}

void SubscriptionDialog::setRedeemStatus(const QString& text, const char* state)
{
    if (!m_redeemStatus) return;
    m_redeemStatus->setText(text);
    m_redeemStatus->setProperty("state", QString::fromLatin1(state ? state : "idle"));
    repolish(m_redeemStatus);
}

void SubscriptionDialog::redeem()
{
    if (!requireLogin(QStringLiteral("兑换"))) return;
    const QString code = m_redeemInput ? m_redeemInput->text().trimmed() : QString();
    if (code.isEmpty()) {
        setRedeemStatus(QStringLiteral("请先输入兑换码。"), "error");
        return;
    }
    if (m_redeemBtn) m_redeemBtn->setEnabled(false);
    setRedeemStatus(QStringLiteral("正在兑换…"), "idle");
    QPointer<SubscriptionDialog> guard(this);
    kc::billing::SubscriptionService::instance().redeem(
        code, [guard](bool ok, const QString& message, const QString& planName,
                      const QString& periodEnd) {
            if (!guard) return;
            if (guard->m_redeemBtn) guard->m_redeemBtn->setEnabled(true);
            if (!ok) {
                guard->setRedeemStatus(message, "error");
                return;
            }
            QString text = QStringLiteral("兑换成功");
            if (!planName.isEmpty()) text += QStringLiteral("：%1").arg(planName);
            if (!periodEnd.isEmpty()) text += QStringLiteral("，有效期至 %1").arg(periodEnd);
            guard->setRedeemStatus(text, "ok");
            if (guard->m_redeemInput) guard->m_redeemInput->clear();
            kc::billing::SubscriptionService::instance().refresh();
            kc::billing::SubscriptionService::instance().loadOrders();
        });
}

void SubscriptionDialog::refreshOrders()
{
    if (!m_ordersBody) return;

    // 先清空（m_ordersEmpty 是构造期放进去的占位，按需重建）。
    while (QLayoutItem* item = m_ordersBody->takeAt(0)) {
        if (QWidget* widget = item->widget()) {
            if (widget != m_ordersEmpty) widget->deleteLater();
            else widget->deleteLater();
        }
        delete item;
    }
    m_ordersEmpty = nullptr;

    QVector<kc::billing::OrderInfo> orders = kc::billing::SubscriptionService::instance().orders();
    if (orders.isEmpty()) {
        auto* empty = new QLabel(QStringLiteral("还没有订单。开通订阅或使用兑换码后会在这里显示。"),
                                 this);
        empty->setObjectName(QStringLiteral("subEmptyHint"));
        empty->setWordWrap(true);
        m_ordersBody->addWidget(empty);
        m_ordersEmpty = empty;
        return;
    }

    std::sort(orders.begin(), orders.end(),
              [](const auto& a, const auto& b) { return a.id > b.id; });
    const int count = std::min<int>(20, orders.size());
    for (int i = 0; i < count; ++i) {
        const auto& order = orders[i];

        auto* row = new QWidget(this);
        row->setObjectName(QStringLiteral("subOrderRow"));
        row->setAttribute(Qt::WA_StyledBackground, true);
        auto* lay = new QHBoxLayout(row);
        lay->setContentsMargins(4, 7, 4, 7);
        lay->setSpacing(12);

        auto* textCol = new QVBoxLayout;
        textCol->setContentsMargins(0, 0, 0, 0);
        textCol->setSpacing(2);

        auto* plan = new QLabel(order.planName.isEmpty() ? order.planCode : order.planName, row);
        plan->setObjectName(QStringLiteral("subOrderPlan"));
        textCol->addWidget(plan);

        QString metaText = order.createdAt.isEmpty() ? QStringLiteral("-") : order.createdAt;
        if (!order.orderNo.isEmpty()) metaText += QStringLiteral("  ·  %1").arg(order.orderNo);
        auto* meta = new QLabel(metaText, row);
        meta->setObjectName(QStringLiteral("subOrderMeta"));
        meta->setTextInteractionFlags(Qt::TextSelectableByMouse);
        textCol->addWidget(meta);
        lay->addLayout(textCol, 1);

        auto* amount = new QLabel(order.amountText(), row);
        amount->setObjectName(QStringLiteral("subOrderAmount"));
        lay->addWidget(amount, 0, Qt::AlignVCenter);

        auto* pill = new StatusPill(order.statusLabel(), orderTone(order.status), row);
        lay->addWidget(pill, 0, Qt::AlignVCenter);

        m_ordersBody->addWidget(row);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  动作
// ─────────────────────────────────────────────────────────────────────────────
bool SubscriptionDialog::requireLogin(const QString& action)
{
    if (kc::auth::AuthSession::instance().isLoggedIn()) return true;
    emit loginRequested();
    if (m_notify) {
        m_notify->notify(QStringLiteral("请先登录后再%1").arg(action), NotifyLevel::Info, 3000);
    }
    return false;
}

void SubscriptionDialog::openCheckout(const QString& planCode)
{
    if (planCode.isEmpty()) return;
    if (!requireLogin(QStringLiteral("订阅"))) return;

    QString planName;
    int priceCents = 0;
    for (const auto& plan : kc::billing::SubscriptionService::instance().plans()) {
        if (plan.code == planCode) {
            planName = plan.name;
            priceCents = plan.priceCents;
            break;
        }
    }
    // 价格只用于下单前的「预估展示」；真正金额以 createOrder 返回的订单为准。
    CheckoutDialog dialog(planCode, planName, priceCents, this);
    connect(&dialog, &CheckoutDialog::paymentCompleted, this, [this] {
        kc::billing::SubscriptionService::instance().refresh();
        kc::billing::SubscriptionService::instance().loadOrders();
        if (m_notify) {
            m_notify->notify(QStringLiteral("支付成功，订阅已生效"),
                             NotifyLevel::Success, 4000);
        }
    });
    dialog.exec();
    refreshStatus();
    refreshPlanCards();
}

void SubscriptionDialog::openCurrentPlanCheckout()
{
    const auto entitlement = kc::billing::SubscriptionService::instance().entitlement();
    if (!entitlement.planCode.isEmpty()) {
        openCheckout(entitlement.planCode);
        return;
    }
    // 没有历史套餐（已过期/从未订阅）：退回到「推荐套餐」。
    const auto plans = kc::billing::SubscriptionService::instance().plans();
    if (plans.isEmpty()) {
        if (m_notify) {
            m_notify->notify(QStringLiteral("套餐还没加载出来，请点「刷新」重试"),
                             NotifyLevel::Info, 3000);
        }
        return;
    }
    const kc::billing::PlanInfo* chosen = nullptr;
    for (const auto& plan : plans) {
        if (plan.featured) { chosen = &plan; break; }
    }
    if (!chosen) {
        for (const auto& plan : plans) {
            if (plan.durationDays >= 360) { chosen = &plan; break; }
        }
    }
    if (!chosen) chosen = &plans.first();
    openCheckout(chosen->code);
}

void SubscriptionDialog::reloadFromServer()
{
    auto& svc = kc::billing::SubscriptionService::instance();
    svc.loadPlans();
    svc.loadOrders();
    svc.refresh();
    if (m_notify) {
        m_notify->notify(QStringLiteral("正在刷新订阅信息…"), NotifyLevel::Info, 2000);
    }
}

void SubscriptionDialog::refreshAll()
{
    refreshStatus();
    refreshPlanCards();
    refreshTrial();
    refreshOrders();
    refreshRedeemState();
}

QString SubscriptionDialog::planDurationText(const int durationDays) const
{
    if (durationDays <= 0) return QString();
    if (durationDays >= 360) return QStringLiteral("年");
    if (durationDays >= 28 && durationDays <= 31) return QStringLiteral("月");
    return QStringLiteral("%1 天").arg(durationDays);
}

} // namespace kc::ui