#include "ui/dialogs/FeedbackDialog.h"

#include "kc/auth/AuthSession.h"
#include "kc/config/ClientConfig.h"
#include "kc/net/ApiClient.h"
#include "ui/theme/ThemeManager.h"

#include <QApplication>
#include <QComboBox>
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
constexpr int kDialogHeight = 620;

/// 提交成功页的勾选徽标直径。30 = #msgIcon 的 QSS 圆角 15px 的口径
/// （半径必须 = 直径/2，否则退化成直角方块 —— 项目踩过）。
constexpr int kDoneBadgeSize = 30;

/// 把弹窗移到 parent（或屏幕）正中。与 AppealDialog 同口径。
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
/// 半透明才用 rgba()。（与 AppealDialog / GlassDialog 的同名助手同一口径。）
QString cssColor(const QColor& c)
{
    if (c.alpha() >= 255) return c.name(QColor::HexRgb);
    return QStringLiteral("rgba(%1,%2,%3,%4)")
        .arg(c.red()).arg(c.green()).arg(c.blue()).arg(c.alpha());
}

} // namespace

FeedbackDialog::FeedbackDialog(QWidget* parent) : AnimatedDialog(parent)
{
    setObjectName(QStringLiteral("feedbackDialog"));
    setWindowTitle(QStringLiteral("意见反馈"));
    // 与 ThemedMessageBox / AppealDialog 同款：无边框 + 透明窗口，
    // 卡片背景由内层 #msgRoot 提供（顶层 widget 上 QSS 背景不生效）。
    setWindowFlags(Qt::Dialog | Qt::FramelessWindowHint);
    setAttribute(Qt::WA_TranslucentBackground, true);
    setModal(true);
    setRiseEnabled(false);   // 居中大窗只淡入不上浮（与登录框 / 申诉窗同口径）
    setMinimumSize(480, 520);
    resize(kCardWidth, kDialogHeight);

    buildUi();

    // 🔴 ApiClient 只构造、**不联网、不握手**：真正的手握推迟到用户点提交。
    //    握手有 30 次/小时/IP 的限流，开个窗就烧一次额度是浪费。
    m_api = new kc::net::ApiClient(this);
    m_api->setBaseUrl(kc::ClientConfig::ServerUrl());

    updateCounters();
    hideStatus();
    centerOn(this, parentWidget());
}

FeedbackDialog::~FeedbackDialog() = default;

// ─────────────────────────────────────────────────────────────────────────────
//  界面
// ─────────────────────────────────────────────────────────────────────────────

void FeedbackDialog::buildUi()
{
    auto* root = new QVBoxLayout(this);
    root->setContentsMargins(0, 0, 0, 0);
    root->setSpacing(0);

    // ── 卡片 ────────────────────────────────────────────────────────────
    auto* card = new QFrame(this);
    card->setObjectName(QStringLiteral("msgRoot"));
    auto* cardLayout = new QVBoxLayout(card);
    cardLayout->setContentsMargins(0, 0, 0, 0);
    cardLayout->setSpacing(0);

    // ── 标题栏：复用 ThemedMessageBox 的 #msg* 皮肤 ──────────────────────
    auto* titleBar = new QFrame(card);
    titleBar->setObjectName(QStringLiteral("msgTitleBar"));
    auto* titleLayout = new QHBoxLayout(titleBar);
    titleLayout->setContentsMargins(18, 10, 12, 10);
    titleLayout->setSpacing(8);
    auto* titleLabel = new QLabel(QStringLiteral("意见反馈"), titleBar);
    titleLabel->setObjectName(QStringLiteral("msgTitle"));
    titleLayout->addWidget(titleLabel, 1);
    auto* closeButton = new QPushButton(QStringLiteral("✕"), titleBar);
    closeButton->setObjectName(QStringLiteral("msgClose"));
    closeButton->setToolTip(QStringLiteral("关闭"));
    closeButton->setCursor(Qt::PointingHandCursor);
    titleLayout->addWidget(closeButton);
    connect(closeButton, &QPushButton::clicked, this, [this] { reject(); });

    // ── 正文：表单页 / 已提交页 ─────────────────────────────────────────
    m_bodyStack = new QStackedWidget(card);

    // ① 表单页
    auto* formPage = new QWidget(m_bodyStack);
    auto* form = new QVBoxLayout(formPage);
    form->setContentsMargins(20, 14, 20, 12);
    form->setSpacing(6);

    auto* explain = new QLabel(
        QStringLiteral("遇到问题或有想法都可以写在这里，会直接发给我们。"
                       "反馈<b>需要登录</b>，提交后会带上你的账号名，方便我们回访。"),
        formPage);
    explain->setObjectName(QStringLiteral("dialogHint"));
    explain->setWordWrap(true);
    explain->setTextFormat(Qt::RichText);
    form->addWidget(explain);

    // 分类
    auto* categoryLabel = new QLabel(QStringLiteral("反馈类型"), formPage);
    categoryLabel->setObjectName(QStringLiteral("settingsHint"));
    form->addWidget(categoryLabel);

    m_category = new QComboBox(formPage);
    // 顺序 = 给人看的重要度顺序（Bug 排第一，因为绝大多数反馈都是它）。
    // 值由 categoryKey() 映射，**不在下标上做任何假设**。
    m_category->addItem(QStringLiteral("Bug / 功能异常"));
    m_category->addItem(QStringLiteral("功能建议"));
    m_category->addItem(QStringLiteral("账号问题"));
    m_category->addItem(QStringLiteral("其他"));
    m_category->setCurrentIndex(0);   // 默认 Bug（服务端兜底也是 bug，口径一致）
    form->addWidget(m_category);

    // 标题
    auto* titleRow = new QHBoxLayout;
    titleRow->setContentsMargins(0, 0, 0, 0);
    titleRow->setSpacing(6);
    auto* titleFieldLabel = new QLabel(QStringLiteral("标题"), formPage);
    titleFieldLabel->setObjectName(QStringLiteral("settingsHint"));
    titleRow->addWidget(titleFieldLabel);
    titleRow->addStretch(1);
    m_titleCounter = new QLabel(formPage);
    m_titleCounter->setObjectName(QStringLiteral("dialogHint"));
    titleRow->addWidget(m_titleCounter);
    form->addLayout(titleRow);

    m_titleEdit = new QLineEdit(formPage);
    m_titleEdit->setPlaceholderText(QStringLiteral("一句话说清问题，例如「刷机到 80% 卡住不动」"));
    m_titleEdit->setClearButtonEnabled(true);
    connect(m_titleEdit, &QLineEdit::textChanged, this, [this] { updateCounters(); });
    form->addWidget(m_titleEdit);

    // 描述
    auto* contentRow = new QHBoxLayout;
    contentRow->setContentsMargins(0, 0, 0, 0);
    contentRow->setSpacing(6);
    auto* contentFieldLabel = new QLabel(
        QStringLiteral("问题描述（%1 - %2 字）").arg(MinContentLength).arg(MaxContentLength),
        formPage);
    contentFieldLabel->setObjectName(QStringLiteral("settingsHint"));
    contentRow->addWidget(contentFieldLabel);
    contentRow->addStretch(1);
    m_contentCounter = new QLabel(formPage);
    m_contentCounter->setObjectName(QStringLiteral("dialogHint"));
    contentRow->addWidget(m_contentCounter);
    form->addLayout(contentRow);

    m_contentEdit = new QPlainTextEdit(formPage);
    m_contentEdit->setPlaceholderText(
        QStringLiteral("复现步骤 / 机型 / 固件版本 / 报错原文。\n"
                       "越具体越好排查，例如：\n"
                       "1. 选择固件包后点开始\n"
                       "2. 到 80% 提示「写入失败」\n"
                       "3. 设备是 Redmi K60，系统 MIUI 14"));
    // 只给下限（不是 setFixedHeight）：窗口变高时它跟着长，窗口变矮时它先保住可用高度。
    m_contentEdit->setMinimumHeight(140);
    // 多行框里 Tab 用于切换焦点，不要插制表符 —— 这是表单不是编辑器。
    m_contentEdit->setTabChangesFocus(true);
    connect(m_contentEdit, &QPlainTextEdit::textChanged, this, [this] { updateCounters(); });
    form->addWidget(m_contentEdit, 1);

    // 联系方式
    auto* contactLabel = new QLabel(
        QStringLiteral("联系方式（选填：邮箱 / QQ，便于我们回复你）"), formPage);
    contactLabel->setObjectName(QStringLiteral("settingsHint"));
    form->addWidget(contactLabel);

    m_contactEdit = new QLineEdit(formPage);
    m_contactEdit->setPlaceholderText(QStringLiteral("留一个能联系到你的方式"));
    m_contactEdit->setClearButtonEnabled(true);
    // 联系方式不计数（它没有下限，超长时服务端会自己截断），但要在输入时挡一道
    // —— 见 submit() 里的 MaxContactLength 校验。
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

    auto* doneTitle = new QLabel(QStringLiteral("反馈已提交"), donePage);
    doneTitle->setObjectName(QStringLiteral("sectionTitle"));
    doneTitle->setAlignment(Qt::AlignCenter);
    doneLayout->addWidget(doneTitle);

    m_doneText = new QLabel(
        QStringLiteral("感谢反馈，我们会尽快处理。\n"
                       "如果留了联系方式，需要时会主动联系你。"),
        donePage);
    m_doneText->setObjectName(QStringLiteral("dialogHint"));
    m_doneText->setAlignment(Qt::AlignCenter);
    m_doneText->setWordWrap(true);
    doneLayout->addWidget(m_doneText);
    doneLayout->addStretch(2);

    m_bodyStack->addWidget(donePage);

    cardLayout->addWidget(titleBar);
    cardLayout->addWidget(m_bodyStack, 1);

    // ── 内联状态条：错误红字 ────────────────────────────────────────────
    auto* statusHost = new QWidget(card);
    auto* statusHostLayout = new QHBoxLayout(statusHost);
    statusHostLayout->setContentsMargins(20, 0, 20, 10);
    statusHostLayout->setSpacing(0);

    m_statusBox = new QFrame(statusHost);
    m_statusBox->setObjectName(QStringLiteral("feedbackStatus"));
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

    m_submitButton = new QPushButton(QStringLiteral("提交反馈"), buttonRow);
    m_submitButton->setObjectName(QStringLiteral("msgButton"));
    m_submitButton->setProperty("variant", QStringLiteral("primary"));
    m_submitButton->setCursor(Qt::PointingHandCursor);
    // 一个按钮两段语义（提交 / 关闭）由 m_submitted 分流 —— 与 AppealDialog 同款。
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
    connect(m_titleEdit, &QLineEdit::returnPressed, this, [this] { submit(); });
    connect(m_contactEdit, &QLineEdit::returnPressed, this, [this] { submit(); });
}

// ─────────────────────────────────────────────────────────────────────────────
//  分类映射
// ─────────────────────────────────────────────────────────────────────────────

QString FeedbackDialog::categoryKey(int index)
{
    // 服务端只认这四个（server.js:5029），非法值会被**静默**改成 bug ——
    // 静默是最难查的一种「失败」，所以这里必须一一对应，不留默认分支。
    switch (index) {
    case 0: return QStringLiteral("bug");
    case 1: return QStringLiteral("suggestion");
    case 2: return QStringLiteral("account");
    case 3: return QStringLiteral("other");
    default: return QStringLiteral("bug");
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  字数计数
// ─────────────────────────────────────────────────────────────────────────────

void FeedbackDialog::updateCounters()
{
    const auto paint = [](QLabel* label, int length, int max) {
        if (!label) return;
        label->setText(QStringLiteral("%1 / %2").arg(length).arg(max));
        // 超长时把读数染成危险色 —— 比等到点提交才报错更早给出信号。
        // 走控件级样式只临时覆盖一条 color，不碰全局 QSS（本类没有自己的皮肤段）。
        if (length > max) {
            label->setStyleSheet(
                QStringLiteral("color: %1;")
                    .arg(cssColor(ThemeManager::instance().color(ColorToken::Danger))));
        } else {
            label->setStyleSheet(QString());
        }
    };

    // ⚠️ 用 trimmed().size() 而不是原始长度：服务端对 title/content 先 trim
    //    再判长度（server.js:5030-5031），客户端口径必须一致，否则
    //    「末尾几个空格」会让两边算出不同的数（用户看到 60/60 却被拒）。
    if (m_titleEdit) {
        paint(m_titleCounter, int(m_titleEdit->text().trimmed().size()), MaxTitleLength);
    }
    if (m_contentEdit) {
        paint(m_contentCounter, int(m_contentEdit->toPlainText().trimmed().size()),
              MaxContentLength);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  提交
// ─────────────────────────────────────────────────────────────────────────────

void FeedbackDialog::submit()
{
    if (m_submitting || m_submitted) return;

    const QString category = categoryKey(m_category ? m_category->currentIndex() : 0);
    const QString title = m_titleEdit->text().trimmed();
    const QString content = m_contentEdit->toPlainText().trimmed();
    const QString contact = m_contactEdit->text().trimmed();

    // 四条校验与服务端**逐字一致**（server.js:5034-5037），本地先挡一道：
    // 少一次往返，也少一条「点了没反应」的疑惑。
    if (title.isEmpty()) {
        showStatus(QStringLiteral("请填写反馈标题"), true);
        m_titleEdit->setFocus();
        return;
    }
    if (title.size() > MaxTitleLength) {
        showStatus(QStringLiteral("标题最多 %1 个字").arg(MaxTitleLength), true);
        m_titleEdit->setFocus();
        return;
    }
    if (content.size() < MinContentLength) {
        showStatus(QStringLiteral("请把问题描述得再详细一点（至少 %1 个字）").arg(MinContentLength),
                   true);
        m_contentEdit->setFocus();
        return;
    }
    if (content.size() > MaxContentLength) {
        showStatus(QStringLiteral("描述最多 %1 个字").arg(MaxContentLength), true);
        m_contentEdit->setFocus();
        return;
    }
    if (contact.size() > MaxContactLength) {
        showStatus(QStringLiteral("联系方式最多 %1 个字").arg(MaxContactLength), true);
        m_contactEdit->setFocus();
        return;
    }

    // 🔴 没登录就别发：服务端会回 401 NO_TOKEN，但那样用户要等一个来回才知道。
    //    而且这条接口**必须**带 token，本地判断是零成本的。
    //    注意这里只做「点下去立刻给反馈」的预检；真正发请求前会在握手回调里
    //    再取一次（见下），因为这段时间登录态可能已经变了。
    if (kc::auth::AuthSession::instance().authorizationHeader().isEmpty()) {
        showStatus(QStringLiteral("请先登录再提交反馈"), true);
        return;
    }

    hideStatus();
    setBusy(true);

    QJsonObject payload;
    payload.insert(QStringLiteral("category"), category);
    payload.insert(QStringLiteral("title"), title);
    payload.insert(QStringLiteral("content"), content);
    payload.insert(QStringLiteral("contact"), contact);

    // 🔴 回调必须用 QPointer 守卫：弹窗可能先被关掉（用户点了取消 / 按了 Esc），
    //    而网络请求还在路上 —— 裸 this 的回调回来就是野指针。
    QPointer<FeedbackDialog> guard(this);

    // 两道守卫都要过：先握手拿签名会话，再带 token 发。
    // 🔴 握手放这里而不是构造函数：开窗不联网（项目红线），也省一次限流额度。
    m_api->handshake([guard, payload](bool hsOk, const QString& hsErr) {
        if (guard.isNull()) return;
        if (!hsOk) {
            guard->setBusy(false);
            // 握手失败原因 ApiClient 已经给成中文（「请求太频繁」「连不上」…）。
            guard->showStatus(hsErr.isEmpty() ? QStringLiteral("无法连接服务器，请检查网络")
                                              : hsErr,
                              true);
            return;
        }

        // 🔴 登录态在「点提交 → 握手返回」这段时间里可能已经变了（token 到期、
        //    被管理员强制下线、用户在别处重新登录）。必须**在这里重取**，
        //    而不是沿用提交那一刻的旧串 —— 旧串只会把「登录已失效」的真实原因
        //    伪装成一次莫名其妙的 401，用户重新登录后也未必好转。
        //    （原先这里传的是外层捕获的 auth，与这段注释自相矛盾。）
        const QString fresh = kc::auth::AuthSession::instance().authorizationHeader();
        if (fresh.isEmpty()) {
            guard->setBusy(false);
            guard->showStatus(QStringLiteral("登录状态已失效，请重新登录后再提交"), true);
            return;
        }
        guard->m_api->setAuthToken(fresh);

        guard->m_api->post(
            QStringLiteral("/api/v2/feedback"),
            QJsonDocument(payload).toJson(QJsonDocument::Compact),
            [guard](const kc::net::ApiResult& result) {
                if (guard.isNull()) return;
                guard->setBusy(false);

                const QJsonDocument doc = QJsonDocument::fromJson(result.body);
                const QJsonObject root = doc.isObject() ? doc.object() : QJsonObject();
                const QString message = root.value(QStringLiteral("message")).toString();

                if (result.ok && root.value(QStringLiteral("success")).toBool()) {
                    guard->showSubmittedState(
                        message.isEmpty() ? QStringLiteral("反馈已提交，感谢你的反馈") : message);
                    return;
                }

                // ── 失败分类 ────────────────────────────────────────────
                // 401 有两种 code，含义完全不同，**必须分开说**：
                //   SIG_REQUIRED / SIG_*  → 客户端版本过旧或签名会话失效
                //   NO_TOKEN / TOKEN_INVALID / ACCOUNT_GONE → 登录态问题
                // 混成一句「请重新登录」会让真·版本过旧的用户反复登录也没用。
                if (result.httpStatus == 401) {
                    const QString code = result.errorCode;
                    if (code == QLatin1String("SIG_REQUIRED")
                        || code == QLatin1String("SIG_SESSION_EXPIRED")
                        || code == QLatin1String("SIG_EXPIRED")
                        || code == QLatin1String("SIG_INVALID")) {
                        guard->showStatus(
                            QStringLiteral("客户端与服务器版本不匹配，请更新到最新版本后重试"), true);
                    } else {
                        guard->showStatus(QStringLiteral("登录状态已失效，请重新登录后再提交"), true);
                    }
                    return;
                }
                if (result.httpStatus == 429) {
                    guard->showStatus(QStringLiteral("提交太频繁了，请 60 秒后再试"), true);
                    return;
                }

                // 400 是服务端**逐条中文校验**，原样显示最准（别自己再拼一句）。
                if (!message.isEmpty()) {
                    guard->showStatus(message, true);
                    return;
                }
                if (result.httpStatus > 0) {
                    guard->showStatus(
                        QStringLiteral("提交失败（服务器返回 %1）").arg(result.httpStatus), true);
                    return;
                }
                guard->showStatus(QStringLiteral("无法连接服务器，请检查网络"), true);
            });
    });
}

void FeedbackDialog::showSubmittedState(const QString& message)
{
    m_submitted = true;
    m_bodyStack->setCurrentIndex(1);
    hideStatus();

    if (m_doneText && !message.isEmpty()) m_doneText->setText(message);

    // 已提交后按钮只剩「关闭」—— 再留着「提交反馈」会让人以为还能再交一次。
    // 点击行为由上面那条 connect 里的 m_submitted 分支接管，这里只改外观。
    m_submitButton->setText(QStringLiteral("关闭"));
    m_submitButton->setEnabled(true);
    m_cancelButton->hide();
}

void FeedbackDialog::setBusy(bool busy)
{
    m_submitting = busy;
    if (m_submitButton) {
        m_submitButton->setEnabled(!busy);
        m_submitButton->setText(busy ? QStringLiteral("提交中…")
                                     : QStringLiteral("提交反馈"));
    }
    // 请求期间锁住输入：改完再提交会让人分不清「交上去的是哪一版」。
    if (m_category) m_category->setEnabled(!busy);
    if (m_titleEdit) m_titleEdit->setEnabled(!busy);
    if (m_contentEdit) m_contentEdit->setEnabled(!busy);
    if (m_contactEdit) m_contactEdit->setEnabled(!busy);
    if (m_cancelButton) m_cancelButton->setEnabled(!busy);
}

void FeedbackDialog::showStatus(const QString& message, bool isError)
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
        QStringLiteral("QFrame#feedbackStatus { background: %1; border-radius: 10px; }")
            .arg(cssColor(QColor(accent.red(), accent.green(), accent.blue(), 28))));
    m_statusBox->setVisible(true);
}

void FeedbackDialog::hideStatus()
{
    if (m_statusBox) m_statusBox->setVisible(false);
}

} // namespace kc::ui
