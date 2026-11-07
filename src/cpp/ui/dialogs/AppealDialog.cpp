#include "ui/dialogs/AppealDialog.h"

#include "kc/config/ClientConfig.h"
#include "kc/net/ApiClient.h"
#include "ui/theme/ThemeManager.h"

#include <QApplication>
#include <QFrame>
#include <QHBoxLayout>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLabel>
#include <QLineEdit>
#include <QPlainTextEdit>
#include <QPointer>
#include <QPushButton>
#include <QScreen>
#include <QStackedWidget>
#include <QVBoxLayout>

namespace kc::ui {
namespace {

constexpr int kCardWidth = 520;
constexpr int kDialogHeight = 640;
/// 提交成功页的勾选徽标直径。30 = #msgIcon 的 QSS 圆角 15px 的口径
/// （半径必须 = 直径/2，否则退化成直角方块 —— 项目踩过）。
constexpr int kDoneBadgeSize = 30;

/// 把弹窗移到 parent（或屏幕）正中。
void centerOn(QWidget* w, QWidget* parent)
{
    if (!w) return;
    QScreen* screen = nullptr;
    if (parent) {
        screen = QApplication::screenAt(parent->mapToGlobal(parent->rect().center()));
    }
    if (!screen) screen = QApplication::primaryScreen();
    const QRect avail = screen ? screen->availableGeometry() : QRect(0, 0, 1280, 800);
    const QSize sz = w->size();
    w->move(avail.center().x() - sz.width() / 2, avail.center().y() - sz.height() / 2);
}

/// Qt QSS 的颜色坑：`#aarrggbb` 不认（会静默回退黑）；不透明色一律 `#rrggbb`，
/// 半透明才用 rgba()。（与 GlassDialog 的同名助手同一口径。）
QString cssColor(const QColor& c)
{
    if (c.alpha() >= 255) return c.name(QColor::HexRgb);
    return QStringLiteral("rgba(%1,%2,%3,%4)")
        .arg(c.red()).arg(c.green()).arg(c.blue()).arg(c.alpha());
}

} // namespace

AppealDialog::AppealDialog(const QString& username, QWidget* parent)
    : AnimatedDialog(parent)
{
    setObjectName(QStringLiteral("appealDialog"));
    setWindowTitle(QStringLiteral("账号申诉"));
    // 与 ThemedMessageBox 同款：无边框 + 透明窗口，卡片背景由内层 #msgRoot 提供
    // （顶层 widget 上 QSS 背景不生效，见 ThemedMessageBox.h 的红线注释）。
    setWindowFlags(Qt::Dialog | Qt::FramelessWindowHint);
    setAttribute(Qt::WA_TranslucentBackground, true);
    setModal(true);
    setRiseEnabled(false);   // 居中大窗只淡入不上浮（与登录框 / 欢迎窗同口径）
    setMinimumSize(480, 540);
    resize(kCardWidth, kDialogHeight);

    buildUi();

    if (!username.trimmed().isEmpty()) m_usernameEdit->setText(username.trimmed());

    // ApiClient 只构造、不联网：真正的 POST 在用户点「提交申诉」时才发生。
    // 🔴 也**不握手** —— 申诉端点是公开的，握手只会白烧服务端 30 次/小时的额度。
    m_api = new kc::net::ApiClient(this);
    m_api->setBaseUrl(kc::ClientConfig::ServerUrl());

    updateCounter();
    hideStatus();
    updateBanSummary();
    centerOn(this, parentWidget());
}

AppealDialog::~AppealDialog() = default;

// ─────────────────────────────────────────────────────────────────────────────
//  界面
// ─────────────────────────────────────────────────────────────────────────────

void AppealDialog::buildUi()
{
    auto* root = new QVBoxLayout(this);
    root->setContentsMargins(0, 0, 0, 0);
    root->setSpacing(0);

    // ── 卡片（无边框 + 半透明下背景必须由内层 QFrame 提供）──────────────
    auto* card = new QFrame(this);
    card->setObjectName(QStringLiteral("msgRoot"));
    auto* cardLayout = new QVBoxLayout(card);
    cardLayout->setContentsMargins(0, 0, 0, 0);
    cardLayout->setSpacing(0);

    // ── 标题栏：复用 ThemedMessageBox 的 #msg* 皮肤（深浅两套主题都有规则）──
    auto* titleBar = new QFrame(card);
    titleBar->setObjectName(QStringLiteral("msgTitleBar"));
    auto* titleLayout = new QHBoxLayout(titleBar);
    titleLayout->setContentsMargins(18, 10, 12, 10);
    titleLayout->setSpacing(8);
    auto* titleLabel = new QLabel(QStringLiteral("账号申诉"), titleBar);
    titleLabel->setObjectName(QStringLiteral("msgTitle"));
    titleLayout->addWidget(titleLabel, 1);
    auto* closeButton = new QPushButton(QStringLiteral("✕"), titleBar);
    closeButton->setObjectName(QStringLiteral("msgClose"));
    closeButton->setToolTip(QStringLiteral("关闭"));
    closeButton->setCursor(Qt::PointingHandCursor);
    titleLayout->addWidget(closeButton);
    connect(closeButton, &QPushButton::clicked, this, [this] { reject(); });

    // ── 正文：表单页 / 已提交页 ──────────────────────────────────────────
    m_bodyStack = new QStackedWidget(card);

    // ① 表单页
    auto* formPage = new QWidget(m_bodyStack);
    auto* form = new QVBoxLayout(formPage);
    form->setContentsMargins(20, 16, 20, 12);
    form->setSpacing(7);

    // 封禁信息：原因 + 到期时间。文案由 setBanInfo() 填，这里只建壳。
    m_banSummary = new QLabel(formPage);
    m_banSummary->setObjectName(QStringLiteral("msgText"));
    m_banSummary->setWordWrap(true);
    m_banSummary->setTextFormat(Qt::RichText);
    m_banSummary->setTextInteractionFlags(Qt::TextSelectableByMouse);
    form->addWidget(m_banSummary);

    // 说明：为什么会有这一窗，以及「不会自动解封」这条预期管理。
    auto* explain = new QLabel(
        QStringLiteral("如认为判定有误，可在此提交申诉，我们会人工复核。"
                       "提交后<b>不会自动解封</b>，需要管理员确认；"
                       "同一账号仅允许 1 条待处理申诉、7 天内限 1 次。"),
        formPage);
    explain->setObjectName(QStringLiteral("dialogHint"));
    explain->setWordWrap(true);
    explain->setTextFormat(Qt::RichText);
    form->addWidget(explain);

    auto* usernameLabel = new QLabel(QStringLiteral("账号名"), formPage);
    usernameLabel->setObjectName(QStringLiteral("settingsHint"));
    form->addWidget(usernameLabel);
    m_usernameEdit = new QLineEdit(formPage);
    m_usernameEdit->setPlaceholderText(QStringLiteral("被封禁的账号名"));
    m_usernameEdit->setClearButtonEnabled(true);
    form->addWidget(m_usernameEdit);

    auto* contentLabel = new QLabel(
        QStringLiteral("申诉说明（%1 - %2 字，请尽量说明你的正常使用场景）")
            .arg(MinContentLength).arg(MaxContentLength),
        formPage);
    contentLabel->setObjectName(QStringLiteral("settingsHint"));
    form->addWidget(contentLabel);

    m_contentEdit = new QPlainTextEdit(formPage);
    m_contentEdit->setPlaceholderText(
        QStringLiteral("例如：我当天只插了一台自己的手机做备份，没有运行任何抓包或调试工具……"));
    // 只给下限（不是 setFixedHeight）：窗口变高时它跟着长，窗口变矮时它先保住可用高度。
    m_contentEdit->setMinimumHeight(150);
    // 多行框里 Tab 用于切换焦点，不要插制表符 —— 这是表单不是编辑器。
    m_contentEdit->setTabChangesFocus(true);
    connect(m_contentEdit, &QPlainTextEdit::textChanged, this, [this] { updateCounter(); });
    form->addWidget(m_contentEdit, 1);

    m_counter = new QLabel(formPage);
    m_counter->setObjectName(QStringLiteral("dialogHint"));
    m_counter->setAlignment(Qt::AlignRight);
    form->addWidget(m_counter);

    auto* contactLabel = new QLabel(QStringLiteral("联系方式（选填：邮箱 / QQ，便于回访）"), formPage);
    contactLabel->setObjectName(QStringLiteral("settingsHint"));
    form->addWidget(contactLabel);
    m_contactEdit = new QLineEdit(formPage);
    m_contactEdit->setPlaceholderText(QStringLiteral("留一个能联系到你的方式"));
    m_contactEdit->setClearButtonEnabled(true);
    form->addWidget(m_contactEdit);

    m_bodyStack->addWidget(formPage);

    // ② 已提交页：整页替换表单 —— 留着可编辑的输入框，用户会反复点提交。
    auto* donePage = new QWidget(m_bodyStack);
    auto* doneLayout = new QVBoxLayout(donePage);
    doneLayout->setContentsMargins(28, 28, 28, 24);
    doneLayout->setSpacing(12);
    doneLayout->addStretch(1);

    auto* badgeRow = new QHBoxLayout;
    badgeRow->addStretch(1);
    auto* doneBadge = new QLabel(QStringLiteral("✓"), donePage);
    doneBadge->setObjectName(QStringLiteral("msgIcon"));
    doneBadge->setProperty("variant", QStringLiteral("info"));
    doneBadge->setFixedSize(kDoneBadgeSize, kDoneBadgeSize);
    doneBadge->setAlignment(Qt::AlignCenter);
    badgeRow->addWidget(doneBadge);
    badgeRow->addStretch(1);
    doneLayout->addLayout(badgeRow);

    auto* doneTitle = new QLabel(QStringLiteral("申诉已提交"), donePage);
    doneTitle->setObjectName(QStringLiteral("sectionTitle"));
    doneTitle->setAlignment(Qt::AlignCenter);
    doneLayout->addWidget(doneTitle);

    m_doneText = new QLabel(
        QStringLiteral("我们会人工复核，处理结果会在你下次登录时显示。\n"
                       "申诉不会自动解封，也不需要重复提交。"),
        donePage);
    m_doneText->setObjectName(QStringLiteral("dialogHint"));
    m_doneText->setAlignment(Qt::AlignCenter);
    m_doneText->setWordWrap(true);
    doneLayout->addWidget(m_doneText);
    doneLayout->addStretch(2);

    m_bodyStack->addWidget(donePage);

    cardLayout->addWidget(titleBar);
    cardLayout->addWidget(m_bodyStack, 1);

    // ── 内联状态条：错误红字，**不用 QMessageBox**（会把用户从填了一半的表单上顶开）──
    auto* statusHost = new QWidget(card);
    auto* statusHostLayout = new QHBoxLayout(statusHost);
    statusHostLayout->setContentsMargins(20, 0, 20, 10);
    statusHostLayout->setSpacing(0);

    m_statusBox = new QFrame(statusHost);
    m_statusBox->setObjectName(QStringLiteral("appealStatus"));
    // 普通 QWidget 子类必须开 WA_StyledBackground 才画 QSS 背景；QFrame 自带，
    // 这里保留声明是为了「以后换成 QWidget 也不会静默失效」。
    m_statusBox->setAttribute(Qt::WA_StyledBackground, true);
    auto* statusLayout = new QHBoxLayout(m_statusBox);
    statusLayout->setContentsMargins(12, 8, 12, 8);
    statusLayout->setSpacing(0);
    m_statusText = new QLabel(m_statusBox);
    m_statusText->setWordWrap(true);
    statusLayout->addWidget(m_statusText, 1);
    statusHostLayout->addWidget(m_statusBox, 1);
    cardLayout->addWidget(statusHost);

    // ── 按钮行 ──────────────────────────────────────────────────────────
    auto* buttonRow = new QFrame(card);
    buttonRow->setObjectName(QStringLiteral("msgButtonRow"));
    auto* buttonLayout = new QHBoxLayout(buttonRow);
    buttonLayout->setContentsMargins(16, 0, 16, 14);
    buttonLayout->setSpacing(10);
    buttonLayout->addStretch(1);

    m_cancelButton = new QPushButton(QStringLiteral("取消"), buttonRow);
    m_cancelButton->setObjectName(QStringLiteral("msgButton"));
    m_cancelButton->setCursor(Qt::PointingHandCursor);
    connect(m_cancelButton, &QPushButton::clicked, this, [this] { reject(); });
    buttonLayout->addWidget(m_cancelButton);

    m_submitButton = new QPushButton(QStringLiteral("提交申诉"), buttonRow);
    m_submitButton->setObjectName(QStringLiteral("msgButton"));
    m_submitButton->setProperty("variant", QStringLiteral("primary"));
    m_submitButton->setCursor(Qt::PointingHandCursor);
    // 一个按钮两段语义（提交 / 关闭）由 m_submitted 分流：
    // 换掉 connect 更干净，但那样要在运行时 disconnect 老连接，容易漏。
    connect(m_submitButton, &QPushButton::clicked, this, [this] {
        if (m_submitted) {
            accept();
            return;
        }
        submit();
    });
    buttonLayout->addWidget(m_submitButton);

    cardLayout->addWidget(buttonRow);

    root->addWidget(card);

    // 单行框里敲回车 = 提交（多行框里回车是换行，不抢）。
    connect(m_usernameEdit, &QLineEdit::returnPressed, this, [this] { submit(); });
    connect(m_contactEdit, &QLineEdit::returnPressed, this, [this] { submit(); });
}

// ─────────────────────────────────────────────────────────────────────────────
//  封禁信息
// ─────────────────────────────────────────────────────────────────────────────

void AppealDialog::setBanInfo(const QString& reason, const QDateTime& until, bool permanent)
{
    m_banReason = reason.trimmed();
    m_banUntil = until;
    m_permanent = permanent;
    updateBanSummary();
}

void AppealDialog::updateBanSummary()
{
    if (!m_banSummary) return;

    // 到期时间一律**本地时间**展示：服务端存的是 UTC ISO 串，
    // 直接贴给用户会差好几个小时，比不显示更糟。
    QString when;
    if (m_permanent) {
        when = QStringLiteral("永久封禁");
    } else if (m_banUntil.isValid()) {
        when = QStringLiteral("封禁至 %1")
                   .arg(m_banUntil.toLocalTime().toString(QStringLiteral("yyyy-MM-dd HH:mm")));
    } else {
        when = QStringLiteral("账号封禁中");
    }

    const QString reason = m_banReason.isEmpty() ? QStringLiteral("环境检测异常")
                                                 : m_banReason;
    // 🔴 不写内联颜色：深浅主题共用同一份文本，颜色交给 QSS 的 #msgText。
    m_banSummary->setText(
        QStringLiteral("<p style='margin:0 0 6px 0'><b>%1</b></p>"
                       "<p style='margin:0'>原因：%2</p>")
            .arg(when.toHtmlEscaped(), reason.toHtmlEscaped()));
}

// ─────────────────────────────────────────────────────────────────────────────
//  提交
// ─────────────────────────────────────────────────────────────────────────────

void AppealDialog::updateCounter()
{
    if (!m_counter || !m_contentEdit) return;
    const int length = static_cast<int>(m_contentEdit->toPlainText().trimmed().size());
    m_counter->setText(QStringLiteral("%1 / %2").arg(length).arg(MaxContentLength));
    // 超长时把读数染成危险色 —— 比等到点提交才报错更早给出信号。
    // 走控件级样式只是临时覆盖一条 color，不碰全局 QSS（本类没有自己的皮肤段）。
    if (length > MaxContentLength) {
        m_counter->setStyleSheet(
            QStringLiteral("color: %1;")
                .arg(cssColor(ThemeManager::instance().color(ColorToken::Danger))));
    } else {
        m_counter->setStyleSheet(QString());
    }
}

void AppealDialog::submit()
{
    if (m_submitting || m_submitted) return;

    const QString username = m_usernameEdit->text().trimmed();
    const QString content = m_contentEdit->toPlainText().trimmed();
    const QString contact = m_contactEdit->text().trimmed();

    // 三条校验与服务端逐字一致（server.js:5663-5665），本地先挡一道：
    // 少一次往返，也少一条「点了没反应」的疑惑。
    if (username.isEmpty()) {
        showStatus(QStringLiteral("请填写账号名"), true);
        m_usernameEdit->setFocus();
        return;
    }
    if (content.size() < MinContentLength) {
        showStatus(QStringLiteral("请说明具体情况（至少 %1 个字）").arg(MinContentLength), true);
        m_contentEdit->setFocus();
        return;
    }
    if (content.size() > MaxContentLength) {
        showStatus(QStringLiteral("申诉内容最多 %1 字").arg(MaxContentLength), true);
        m_contentEdit->setFocus();
        return;
    }

    hideStatus();
    setSubmitting(true);

    QJsonObject payload;
    payload.insert(QStringLiteral("username"), username);
    payload.insert(QStringLiteral("content"), content);
    payload.insert(QStringLiteral("contact"), contact);

    // 🔴 免登录：这里**不握手、不带任何 token**，直接打公开的 /api/v2/appeal。
    //    ApiClient::post 在未握手时跳过签名（signRequest 开头就 return），正合适。
    // 🔴 回调必须用 QPointer 守卫：弹窗可能先被关掉（用户点了取消 / 按了 Esc），
    //    而网络请求还在路上 —— 裸 this 的回调回来就是野指针。
    QPointer<AppealDialog> guard(this);
    m_api->post(QStringLiteral("/api/v2/appeal"),
                QJsonDocument(payload).toJson(QJsonDocument::Compact),
                [guard](const kc::net::ApiResult& result) {
        if (guard.isNull()) return;
        guard->setSubmitting(false);

        const QJsonDocument doc = QJsonDocument::fromJson(result.body);
        const QJsonObject root = doc.isObject() ? doc.object() : QJsonObject();
        const QString message = root.value(QStringLiteral("message")).toString();

        if (result.ok && root.value(QStringLiteral("success")).toBool()) {
            guard->showSubmittedState(message.isEmpty()
                                          ? QStringLiteral("申诉已提交，我们会人工复核")
                                          : message);
            return;
        }

        // 失败原因按服务端口径原样显示：400 参数 / 404 账号不存在 /
        // 409 已有待处理或 7 天内已提交 / 429 频率限制。
        if (!message.isEmpty()) {
            guard->showStatus(message, true);
            return;
        }
        if (result.httpStatus > 0) {
            guard->showStatus(QStringLiteral("提交失败（服务器返回 %1）").arg(result.httpStatus),
                              true);
            return;
        }
        guard->showStatus(QStringLiteral("无法连接服务器，请检查网络"), true);
    });
}

void AppealDialog::showSubmittedState(const QString& message)
{
    m_submitted = true;
    m_bodyStack->setCurrentIndex(1);
    hideStatus();

    if (m_doneText && !message.isEmpty()) m_doneText->setText(message);

    // 已提交后按钮只剩「关闭」—— 再留着「提交申诉」会让人以为还能再交一次。
    // 点击行为由上面那条 connect 里的 m_submitted 分支接管，这里只改外观。
    m_submitButton->setText(QStringLiteral("关闭"));
    m_submitButton->setEnabled(true);
    m_cancelButton->hide();
}

void AppealDialog::setSubmitting(bool submitting)
{
    m_submitting = submitting;
    if (m_submitButton) {
        m_submitButton->setEnabled(!submitting);
        m_submitButton->setText(submitting ? QStringLiteral("提交中…")
                                           : QStringLiteral("提交申诉"));
    }
    // 请求期间锁住输入：改完再提交会让人分不清「交上去的是哪一版」。
    if (m_usernameEdit) m_usernameEdit->setEnabled(!submitting);
    if (m_contentEdit) m_contentEdit->setEnabled(!submitting);
    if (m_contactEdit) m_contactEdit->setEnabled(!submitting);
}

void AppealDialog::showStatus(const QString& message, bool isError)
{
    if (!m_statusBox || !m_statusText) return;

    // 🔴 语义色取主题令牌（Danger / Success），不写死 #DC2626：
    //    浅色主题下那个红压在白底上偏刺眼，深色下又偏暗。
    const QColor accent = ThemeManager::instance().color(
        isError ? ColorToken::Danger : ColorToken::Success);
    m_statusText->setText((isError ? QStringLiteral("✕ ") : QStringLiteral("✓ ")) + message);
    m_statusText->setStyleSheet(
        QStringLiteral("color: %1; font-size: 12px;").arg(cssColor(accent)));
    // 底色用**半透明**语义色，让主题背景透出来：写死浅粉/浅绿在深色主题下
    // 会变成一块刺眼的亮斑（C# 版同一处注释）。
    m_statusBox->setStyleSheet(
        QStringLiteral("QFrame#appealStatus { background: %1; border-radius: 10px; }")
            .arg(cssColor(QColor(accent.red(), accent.green(), accent.blue(), 28))));
    m_statusBox->setVisible(true);
}

void AppealDialog::hideStatus()
{
    if (m_statusBox) m_statusBox->setVisible(false);
}

} // namespace kc::ui
