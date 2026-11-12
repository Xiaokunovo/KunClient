#include "ui/dialogs/CheckoutDialog.h"

#include "ui/theme/ThemeManager.h"
#include "ui/widgets/UiKit.h"

#include <QApplication>
#include <QClipboard>
#include <QDateTime>
#include <QDesktopServices>
#include <QHBoxLayout>
#include <QLabel>
#include <QPointer>
#include <QPushButton>
#include <QShowEvent>
#include <QTimer>
#include <QUrl>
#include <QVBoxLayout>

namespace kc::ui {
namespace {

QString moneyText(int cents)
{
    if (cents <= 0) return QString();
    const int yuan = cents / 100;
    const int rest = cents % 100;
    if (rest == 0) return QStringLiteral("￥%1").arg(yuan);
    return QStringLiteral("￥%1.%2").arg(yuan).arg(rest, 2, 10, QLatin1Char('0'));
}

QLabel* makeValueLabel(QWidget* parent)
{
    auto* label = new QLabel(QStringLiteral("-"), parent);
    label->setObjectName(QStringLiteral("fieldValue"));
    label->setTextInteractionFlags(Qt::TextSelectableByMouse);
    return label;
}

} // namespace

CheckoutDialog::CheckoutDialog(const QString& planCode, const QString& planName, int priceCents,
                               QWidget* parent)
    : GlassDialog(parent), m_planCode(planCode), m_planName(planName), m_priceCents(priceCents)
{
    setTitle(QStringLiteral("确认订阅"));
    setModal(true);
    setFixedWidth(520);
    buildUi();

    m_pollTimer = new QTimer(this);
    m_pollTimer->setInterval(kPollIntervalMs);
    connect(m_pollTimer, &QTimer::timeout, this, [this] { pollOnce(false); });
}

CheckoutDialog::~CheckoutDialog() = default;

void CheckoutDialog::buildUi()
{
    auto* body = bodyLayout();
    body->setSpacing(10);

    // ── 状态行 ─────────────────────────────────────────────────────────────
    auto* stateRow = new QHBoxLayout;
    stateRow->setContentsMargins(0, 0, 0, 0);
    stateRow->setSpacing(10);
    m_pill = new StatusPill(QString(), Tone::Idle, this);
    m_state = new QLabel(this);
    m_state->setObjectName(QStringLiteral("checkoutState"));
    m_state->setWordWrap(true);
    stateRow->addWidget(m_pill, 0, Qt::AlignTop);
    stateRow->addWidget(m_state, 1);
    body->addLayout(stateRow);

    // ── 订单摘要 ───────────────────────────────────────────────────────────
    auto* summary = new QWidget(this);
    summary->setObjectName(QStringLiteral("checkoutSummary"));
    summary->setAttribute(Qt::WA_StyledBackground, true);
    auto* summaryLay = new QVBoxLayout(summary);
    summaryLay->setContentsMargins(16, 12, 16, 12);
    summaryLay->setSpacing(8);

    m_planValue = makeValueLabel(summary);
    m_amountValue = makeValueLabel(summary);
    m_orderNoValue = makeValueLabel(summary);
    m_expiryValue = makeValueLabel(summary);

    summaryLay->addWidget(new FieldRow(QStringLiteral("套餐"), m_planValue, summary));
    summaryLay->addWidget(new FieldRow(QStringLiteral("金额"), m_amountValue, summary));
    summaryLay->addWidget(new FieldRow(QStringLiteral("订单号"), m_orderNoValue, summary));
    summaryLay->addWidget(new FieldRow(QStringLiteral("支付有效期"), m_expiryValue, summary));
    body->addWidget(summary);

    // ── 支付链接 ───────────────────────────────────────────────────────────
    m_payUrlLabel = new QLabel(this);
    m_payUrlLabel->setObjectName(QStringLiteral("checkoutPayUrl"));
    m_payUrlLabel->setWordWrap(true);
    m_payUrlLabel->setTextInteractionFlags(Qt::TextSelectableByMouse);
    m_payUrlLabel->hide();
    body->addWidget(m_payUrlLabel);

    // ── 提示 ───────────────────────────────────────────────────────────────
    m_hint = new QLabel(this);
    m_hint->setObjectName(QStringLiteral("checkoutHint"));
    m_hint->setWordWrap(true);
    m_hint->setText(QStringLiteral("支付页会在浏览器中打开；完成后本窗每 2 秒自动确认一次，"
                                   "最多等待 5 分钟。「我已完成支付」可立即查询。"));
    body->addWidget(m_hint);

    // ── 按钮 ───────────────────────────────────────────────────────────────
    m_retry = addButton(QStringLiteral("重新下单"), ButtonKind::Ghost, [this] { retryOrder(); });
    m_retry->hide();

    m_later = addButton(QStringLiteral("稍后支付"), ButtonKind::Ghost, [this] { reject(); });

    m_copy = addButton(QStringLiteral("复制链接"), ButtonKind::Ghost, [this] { copyPayUrl(); });

    m_paidCheck = addButton(QStringLiteral("我已完成支付"), ButtonKind::Ghost,
                            [this] { pollOnce(true); });

    m_openPay = addButton(QStringLiteral("打开支付页"), ButtonKind::Primary,
                          [this] { openPayPage(); });

    updateUi();
}

void CheckoutDialog::showEvent(QShowEvent* event)
{
    GlassDialog::showEvent(event);
    if (m_started) return;
    m_started = true;
    createOrder();
}

void CheckoutDialog::createOrder()
{
    m_phase = Phase::Creating;
    m_order = kc::billing::OrderInfo{};
    m_failMessage.clear();
    m_pollError.clear();
    updateUi();

    m_requestInFlight = true;
    QPointer<CheckoutDialog> guard(this);
    kc::billing::SubscriptionService::instance().createOrder(
        m_planCode, [guard](bool ok, const QString& message, const kc::billing::OrderInfo& order) {
            if (!guard) return;
            guard->m_requestInFlight = false;
            if (!ok) {
                guard->m_failMessage =
                    message.isEmpty() ? QStringLiteral("服务端没有返回原因") : message;
                guard->setPhase(Phase::Failed);
                return;
            }
            guard->applyOrder(order);
        });
}

void CheckoutDialog::applyOrder(const kc::billing::OrderInfo& order)
{
    m_order = order;
    m_orderCreatedMs = QDateTime::currentMSecsSinceEpoch();
    m_phase = Phase::Pending;
    m_pollTimer->start();
    updateUi();
}

void CheckoutDialog::setPhase(Phase phase)
{
    m_phase = phase;
    if (phase != Phase::Pending && phase != Phase::Creating && m_pollTimer)
        m_pollTimer->stop();
    updateUi();
}

QString CheckoutDialog::phaseText() const
{
    switch (m_phase) {
        case Phase::Creating: return QStringLiteral("创建订单中");
        case Phase::Pending: return QStringLiteral("待支付");
        case Phase::Paid: return QStringLiteral("支付成功");
        case Phase::Closed: return QStringLiteral("已关闭");
        case Phase::Timeout: return QStringLiteral("已超时");
        case Phase::Failed: return QStringLiteral("下单失败");
    }
    return QStringLiteral("未知");
}

const char* CheckoutDialog::phaseTone() const
{
    switch (m_phase) {
        case Phase::Paid: return "ok";
        case Phase::Pending: return "accent";
        case Phase::Closed:
        case Phase::Timeout: return "warn";
        case Phase::Failed: return "danger";
        default: return "idle";
    }
}

QString CheckoutDialog::amountText() const
{
    if (m_order.amountCents > 0) return m_order.amountText();
    return moneyText(m_priceCents);
}

void CheckoutDialog::updateUi()
{
    if (!m_pill) return;
    m_pill->updateText(phaseText());
    const QString tone = QString::fromLatin1(phaseTone());
    m_pill->setProperty("tone", tone);
    m_pill->setTone(tone == QLatin1String("ok")      ? Tone::Ok
                    : tone == QLatin1String("accent") ? Tone::Accent
                    : tone == QLatin1String("warn")   ? Tone::Warn
                    : tone == QLatin1String("danger") ? Tone::Danger
                                                      : Tone::Idle);

    QString stateText;
    switch (m_phase) {
        case Phase::Creating:
            stateText = QStringLiteral("正在向服务器创建订单…");
            break;
        case Phase::Pending:
            stateText = QStringLiteral("订单已创建，请打开支付页完成支付。");
            break;
        case Phase::Paid:
            stateText = QStringLiteral("支付成功，订阅权益已生效。");
            break;
        case Phase::Closed:
            stateText = QStringLiteral("订单已关闭，未完成支付。可以重新下单再试一次。");
            break;
        case Phase::Timeout:
            stateText = QStringLiteral("等待支付超过 5 分钟，订单可能已失效。请重新下单。");
            break;
        case Phase::Failed:
            stateText = QStringLiteral("下单失败：%1").arg(
                m_failMessage.isEmpty() ? QStringLiteral("未知原因") : m_failMessage);
            break;
    }
    if (m_phase == Phase::Pending && !m_pollError.isEmpty()) {
        stateText += QStringLiteral("\n支付状态查询失败：%1（将继续重试）").arg(m_pollError);
    }
    m_state->setText(stateText);

    if (m_planValue) {
        m_planValue->setText(m_planName.isEmpty() ? m_planCode : m_planName);
    }
    if (m_amountValue) {
        const QString amount = amountText();
        m_amountValue->setText(amount.isEmpty() ? QStringLiteral("-") : amount);
    }
    if (m_orderNoValue) {
        m_orderNoValue->setText(m_order.orderNo.isEmpty() ? QStringLiteral("-") : m_order.orderNo);
    }
    if (m_expiryValue) {
        if (m_order.expiresAtMs > 0) {
            m_expiryValue->setText(
                QDateTime::fromMSecsSinceEpoch(m_order.expiresAtMs)
                    .toString(QStringLiteral("yyyy-MM-dd HH:mm")));
        } else {
            m_expiryValue->setText(QStringLiteral("-"));
        }
    }

    const bool hasPayUrl = !m_order.payUrl.isEmpty();
    if (m_payUrlLabel) {
        m_payUrlLabel->setVisible(m_phase == Phase::Pending && hasPayUrl);
        if (m_phase == Phase::Pending && hasPayUrl) {
            m_payUrlLabel->setText(QStringLiteral("支付链接：%1").arg(m_order.payUrl));
        }
    }

    const bool pending = m_phase == Phase::Pending;
    if (m_openPay) m_openPay->setVisible(pending && hasPayUrl);
    if (m_copy) m_copy->setVisible(pending && hasPayUrl);
    if (m_paidCheck) m_paidCheck->setVisible(pending);
    if (m_retry) m_retry->setVisible(m_phase == Phase::Closed || m_phase == Phase::Timeout
                                     || m_phase == Phase::Failed);
    if (m_later) m_later->setText(m_phase == Phase::Paid ? QStringLiteral("关闭")
                                                         : QStringLiteral("稍后支付"));
}

void CheckoutDialog::pollOnce(bool userInitiated)
{
    if (m_phase != Phase::Pending) return;
    if (m_requestInFlight) return;

    const qint64 now = QDateTime::currentMSecsSinceEpoch();
    if (m_orderCreatedMs > 0 && now - m_orderCreatedMs >= kPollWindowMs) {
        setPhase(Phase::Timeout);
        return;
    }
    if (m_order.id <= 0) return;

    if (userInitiated && m_hint) {
        m_hint->setText(QStringLiteral("正在确认支付结果…若刚完成支付，请稍候几秒再看。"));
    }

    m_requestInFlight = true;
    QPointer<CheckoutDialog> guard(this);
    kc::billing::SubscriptionService::instance().checkOrder(
        m_order.id, [guard, userInitiated](bool ok, const QString& message,
                                           const QString& status) {
            if (!guard) return;
            guard->m_requestInFlight = false;
            if (!ok) {
                guard->m_pollError =
                    message.isEmpty() ? QStringLiteral("网络异常") : message;
                guard->updateUi();
                return;
            }
            guard->m_pollError.clear();

            if (status == QLatin1String("paid")) {
                guard->onPaid();
            } else if (status == QLatin1String("closed")
                       || status == QLatin1String("refunded")) {
                guard->m_failMessage = status == QLatin1String("refunded")
                                           ? QStringLiteral("订单已退款")
                                           : QStringLiteral("订单已关闭（超时未支付或被取消）");
                guard->setPhase(Phase::Closed);
            } else if (userInitiated && guard->m_hint) {
                guard->m_hint->setText(QStringLiteral("暂未收到支付结果：订单仍为待支付状态。"
                                                       "完成支付后本窗会自动刷新。"));
            }
        });
}

void CheckoutDialog::onPaid()
{
    m_pollTimer->stop();
    setPhase(Phase::Paid);
    // 权益刷新会同时更新 AuthSession / 本地缓存 / 闸门快照。
    kc::billing::SubscriptionService::instance().refresh();
    emit paymentCompleted();

    QPointer<CheckoutDialog> guard(this);
    QTimer::singleShot(1400, this, [guard] {
        if (!guard) return;
        guard->accept();
    });
}

void CheckoutDialog::openPayPage()
{
    if (m_order.payUrl.isEmpty()) return;
    QDesktopServices::openUrl(QUrl(m_order.payUrl));
    if (m_hint) {
        m_hint->setText(QStringLiteral("已在浏览器打开支付页。若没有反应，点「复制链接」"
                                       "粘贴到浏览器。"));
    }
}

void CheckoutDialog::copyPayUrl()
{
    if (m_order.payUrl.isEmpty()) return;
    if (QClipboard* clipboard = QApplication::clipboard()) {
        clipboard->setText(m_order.payUrl);
    }
    if (m_hint) m_hint->setText(QStringLiteral("支付链接已复制到剪贴板。"));
}

void CheckoutDialog::retryOrder()
{
    m_pollTimer->stop();
    createOrder();
}

} // namespace kc::ui