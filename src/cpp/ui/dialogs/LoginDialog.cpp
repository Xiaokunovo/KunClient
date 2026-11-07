#include "ui/dialogs/LoginDialog.h"

#include "kc/config/ClientConfig.h"
#include "kc/version.h"
#include "ui/dialogs/DisclaimerDialog.h"   // 只取 LegalVersion（条款版本唯一真源）
#include "ui/theme/Motion.h"
#include "ui/theme/ThemeManager.h"

#include <QAbstractButton>
#include <QButtonGroup>
#include <QCheckBox>
#include <QDateTime>
#include <QDesktopServices>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QFrame>
#include <QGuiApplication>
#include <QHBoxLayout>
#include <QJsonDocument>
#include <QJsonObject>
#include <QKeyEvent>
#include <QLabel>
#include <QLineEdit>
#include <QMouseEvent>
#include <QPushButton>
#include <QScreen>
#include <QScrollArea>
#include <QScrollBar>
#include <QSettings>
#include <QShowEvent>
#include <QSizePolicy>
#include <QStyle>
#include <QTimer>
#include <QUrl>
#include <QVBoxLayout>
#include <QWindow>

namespace kc::ui {
namespace {

// ── 尺寸常量 ────────────────────────────────────────────────────────────────
//  🔴 这里只放「窗口 / 卡片 / 滚动区上限」这类布局骨架尺寸。
//     按钮、输入框的高度一律靠 QSS 的 min-height —— 有样式表时 setFixedHeight()
//     会被 QStyleSheetStyle 静默忽略（项目红线）。
//     唯一例外是表单滚动区：它的高度必须由「当前页内容高 vs 屏幕可用高」动态算，
//     QSS 表达不了这种依赖，所以见 relayout() 里的说明。

/// 窗口宽度。与 C# 原版 460 同档，也是 ThemedMessageBox 注释里点名的「登录框同级」。
constexpr int kWindowWidth = 460;
/// 卡片外留白（C# RootBorder Padding=16）：让玻璃卡片浮在页面底色上。
constexpr int kOuterMargin = 16;
/// 卡片内衬（C# Padding="28,24,28,18"）。
constexpr int kPadH = 28;
constexpr int kPadTop = 24;
constexpr int kPadBottom = 18;
/// 表单滚动区高度上限占屏幕可用高度的比例。
/// 参考 C# ApplyModeHeight：注册页在 768 高的屏上必须能滚，否则底部法务勾选行被静默裁掉。
/// 取 0.62 而不是更大：留给品牌头 / 标题 / 页签 / 主按钮 / 页脚这些**不参与缩放**的
/// 外框（768 屏上约占 350px），否则整窗会先被第二轮压缩，白算一遍。
constexpr double kFormHeightRatio = 0.62;
/// 表单区高度下限（再小就连两个输入框都放不下）。
constexpr int kFormMinHeight = 160;
/// 窗口与屏幕可用区之间保留的余量（C# ApplyModeHeight 的 `area.Height - 20`）。
/// 贴满屏幕时既没有拖动余地，任务栏一出现又会被压一次。
constexpr int kScreenMargin = 20;

/// 页签文案（顺序与 Mode 枚举一一对应）。
const char* const kTabLabels[] = { "密码登录", "密钥登录", "邮箱登录", "注册" };

/// 每个页签的标题 / 副标题（对齐 C# SwitchMode）。
struct ModeCopy {
    const char* title;
    const char* subtitle;
};
const ModeCopy kModeCopy[] = {
    { "欢迎回来", "登录你的账户以继续使用" },
    { "密钥登录", "输入密钥即可自动登录" },
    { "邮箱登录", "使用邮箱验证码快速登录" },
    { "创建账户", "注册新账户以使用完整功能" },
};

/// QSettings 键：登录框自己的 UI 偏好（**不是**登录态 —— 登录态归 AuthSession）。
/// 放 QSettings 而不是 AppSettings：这三项纯属「窗口怎么摆」，与刷机配置无关，
/// 不该让它们参与 AppSettings 的版本迁移。
constexpr const char* kKeyRemember = "login/remember";
constexpr const char* kKeyAutoLogin = "login/autoLogin";
constexpr const char* kKeyLastUser = "login/lastUsername";

/// 忙碌态看门狗时长。AuthSession 的正常往返远小于它；超时只解除 UI 锁定，
/// **不**替宿主判失败 —— 万一请求其实成功了，硬报错反而误导。
constexpr int kBusyWatchdogMs = 30000;
/// 验证码倒计时秒数（C# StartCountdown 的 60）。
constexpr int kCodeCountdownSeconds = 60;

/// 用户名规则（与 C# KunFlashTool.Core.Services.UsernameRule 逐字对应）。
/// 客户端这道只是**即时反馈**，真正的门槛永远在服务端。
QString usernameError(const QString& raw)
{
    const QString s = raw.trimmed();
    if (s.isEmpty()) return {};   // 空值属于「没填」，交给必填校验，不在这里报「纯数字」

    const QString charsetMsg =
        QStringLiteral("用户名需 2-24 位，支持中文、字母、数字、下划线、中划线、点和 @");

    // ① 先判「纯数字」，再判字符集 —— 顺序与 server.js / 控制台 / C# 三处保持一致。
    //    全角数字 １２３ 不在字符集白名单里，若字符集优先会报「用户名需 2-24 位…」，
    //    用户看着莫名其妙（明明都是数字）。纯数字优先后，任何入口都得到同一句话。
    bool allDigits = true;
    for (const QChar ch : s) {
        // QChar::isDigit() 只认 Nd（十进制数字），与 C# 的
        // Rune.GetUnicodeCategory == DecimalDigitNumber 同口径。
        // Nl / No（罗马数字 Ⅻ、上标 ²、分数 ½）过不了下面的字符集白名单，
        // 最终仍会被拒 —— 只是文案走字符集那条，不会误放行。
        if (!ch.isDigit()) {
            allDigits = false;
            break;
        }
    }
    if (allDigits) {
        return QStringLiteral("用户名不能是纯数字，请混入字母、中文或下划线（例如 kun123）");
    }

    // ② 字符集：中文 + 字母 + 数字 + _ . - @，2-24 位。
    if (s.size() < 2 || s.size() > 24) return charsetMsg;
    for (const QChar ch : s) {
        const ushort u = ch.unicode();
        const bool ok = (u >= 0x4E00 && u <= 0x9FFF)                       // 中文
                        || (ch >= QLatin1Char('A') && ch <= QLatin1Char('Z'))
                        || (ch >= QLatin1Char('a') && ch <= QLatin1Char('z'))
                        || (ch >= QLatin1Char('0') && ch <= QLatin1Char('9'))
                        || ch == QLatin1Char('_') || ch == QLatin1Char('-')
                        || ch == QLatin1Char('.') || ch == QLatin1Char('@');
        if (!ok) return charsetMsg;
    }
    return {};
}

/// 字段小标题（C# ThemedFieldLabel）。统一走 QSS 的 #loginFieldLabel 一条规则。
QLabel* makeFieldLabel(const QString& text, QWidget* parent)
{
    auto* label = new QLabel(text, parent);
    label->setObjectName(QStringLiteral("loginFieldLabel"));
    return label;
}

/// 提示 / 说明小字（C# FontSize=11 + TextTertiary）。复用 #loginHint。
QLabel* makeHint(const QString& text, QWidget* parent)
{
    auto* label = new QLabel(text, parent);
    label->setObjectName(QStringLiteral("loginHint"));
    label->setWordWrap(true);
    return label;
}

/// 把属性驱动的 QSS 选择器真正刷新一遍。
/// 🔴 只 setProperty 不 unpolish/polish 是**不会重绘**的（项目既有约定，见 ScreenMirrorPage）。
void repolish(QWidget* w)
{
    if (!w || !w->style()) return;
    w->style()->unpolish(w);
    w->style()->polish(w);
    w->update();
}

/// 把窗口挪到屏幕（或父窗口所在屏）正中。
void centerOnScreen(QWidget* w, QWidget* parent)
{
    if (!w) return;
    QScreen* screen = nullptr;
    if (parent) {
        screen = QGuiApplication::screenAt(parent->mapToGlobal(parent->rect().center()));
    }
    if (!screen) screen = QGuiApplication::primaryScreen();
    const QRect avail = screen ? screen->availableGeometry() : QRect(0, 0, 1280, 800);
    const QSize sz = w->size();
    w->move(avail.center().x() - sz.width() / 2, avail.center().y() - sz.height() / 2);
}

} // namespace

// ══════════════════════════════════════════════════════════════════════════════

LoginDialog::LoginDialog(QWidget* parent)
    : AnimatedDialog(parent)
{
    setObjectName(QStringLiteral("loginDialog"));
    setWindowTitle(QStringLiteral("登录 · KunClient"));
    // 无边框 + 透明底：卡片背景由内层 QFrame#loginRoot 提供。
    // 🔴 顶层 widget 上 QSS 画不出来（ThemedMessageBox / MainShell 都踩过），
    //    所以 WA_TranslucentBackground 必须有，且卡片必须是**子** QFrame。
    setWindowFlags(Qt::Dialog | Qt::FramelessWindowHint);
    setAttribute(Qt::WA_TranslucentBackground, true);
    setModal(true);
    // 登录框是「居中模态大窗」，按 AnimatedDialog 的口径只要淡入、不要上浮
    // （用户 2026-10-11 的意见：模态顶层窗口飘一下显得不稳）。
    setRiseEnabled(false);

    buildUi();
    loadUiState();
    applyMode(Mode::Password, /*animate=*/false);
    startFooterClock();

    // 🔴 构造函数里**不发任何网络请求**（单测会建窗但从不 show()）。
    //    这里连服务器地址都只是本地文件解析（ClientConfig），不碰网络。
}

LoginDialog::~LoginDialog()
{
    // 定时器都挂在 this 名下，父对象析构会自动停；这里显式停一次，
    // 让「关窗后还在 Tick」这类问题在代码里留下痕迹（C# 版就漏过这一步）。
    stopFooterClock();
    stopSendCodeCountdown();
}

// ── 构建 ────────────────────────────────────────────────────────────────────

void LoginDialog::buildUi()
{
    auto* root = new QVBoxLayout(this);
    root->setContentsMargins(kOuterMargin, kOuterMargin, kOuterMargin, kOuterMargin);
    root->setSpacing(0);

    // 卡片本体：1px 描边 + 26px 圆角（与 #msgRoot / #disclaimerDialog 同档）。
    m_card = new QFrame(this);
    m_card->setObjectName(QStringLiteral("loginRoot"));
    auto* cardLayout = new QVBoxLayout(m_card);
    cardLayout->setContentsMargins(0, 0, 0, 0);
    cardLayout->setSpacing(0);

    buildTitleBar(cardLayout);

    // ── 内容区 ────────────────────────────────────────────────────────────
    auto* body = new QWidget(m_card);
    body->setObjectName(QStringLiteral("loginBody"));
    auto* bodyLayout = new QVBoxLayout(body);
    bodyLayout->setContentsMargins(kPadH, kPadTop, kPadH, 0);
    bodyLayout->setSpacing(0);

    // 品牌头：纯文字彩色品牌（客户端已全面弃用图形 logo）。
    // 两段不同色只能在富文本里内联；尺寸/字重也一起写在富文本里 ——
    // 全局 QSS 的 `* { font-size: 13px }` 会盖掉 setFont()，富文本的内联样式才是最终生效的那一层。
    const bool dark = ThemeManager::instance().isDark();
    auto* brand = new QLabel(body);
    brand->setTextFormat(Qt::RichText);
    brand->setAlignment(Qt::AlignHCenter);
    brand->setText(QStringLiteral("<span style='font-size:16px; font-weight:700; color:%1'>Kun</span>"
                                  "<span style='font-size:16px; font-weight:700; color:%2'>Client</span>")
                       .arg(dark ? QStringLiteral("#F5F8FC") : QStringLiteral("#12161C"),
                            dark ? QStringLiteral("#6FB4FF") : QStringLiteral("#0A6BD6")));
    bodyLayout->addWidget(brand);

    auto* brandSub = new QLabel(QStringLiteral("高通EDL线刷工具"), body);
    brandSub->setObjectName(QStringLiteral("loginHint"));
    brandSub->setAlignment(Qt::AlignHCenter);
    bodyLayout->addSpacing(6);
    bodyLayout->addWidget(brandSub);
    bodyLayout->addSpacing(22);

    // 标题区：左对齐，与下面字段的左边界对齐（C# 注释：原来居中，视觉上会漂）。
    m_title = new QLabel(body);
    m_title->setObjectName(QStringLiteral("loginTitle"));
    bodyLayout->addWidget(m_title);

    m_subtitle = new QLabel(body);
    m_subtitle->setObjectName(QStringLiteral("loginSubtitle"));
    m_subtitle->setWordWrap(true);
    bodyLayout->addSpacing(4);
    bodyLayout->addWidget(m_subtitle);
    bodyLayout->addSpacing(18);

    // ── 下划线页签：四等分 + 整行下方一条分隔线 ──────────────────────────
    // 用 QPushButton + checkable + QButtonGroup(exclusive)，选中态交给 QSS 的 :checked
    // （比手改动态属性再 repolish 更省事，也不会漏刷新）。
    auto* tabBar = new QFrame(body);
    tabBar->setObjectName(QStringLiteral("loginTabBar"));
    auto* tabRow = new QHBoxLayout(tabBar);
    tabRow->setContentsMargins(0, 0, 0, 0);
    tabRow->setSpacing(0);

    m_tabGroup = new QButtonGroup(this);
    m_tabGroup->setExclusive(true);
    for (int i = 0; i < 4; ++i) {
        auto* tab = new QPushButton(QString::fromUtf8(kTabLabels[i]), tabBar);
        tab->setObjectName(QStringLiteral("loginTab"));
        tab->setCheckable(true);
        tab->setCursor(Qt::PointingHandCursor);
        // 页签不吃焦点：Tab 键应当在输入框之间走，落在页签上会让用户莫名其妙。
        tab->setFocusPolicy(Qt::NoFocus);
        m_tabGroup->addButton(tab, i);
        tabRow->addWidget(tab, 1);
    }
    bodyLayout->addWidget(tabBar);
    bodyLayout->addSpacing(16);

    // ── 状态横幅：放在标题与表单之间，出错时一眼能看到，不必往下找 ────────
    buildStatusBanner(bodyLayout);

    // ── 表单区（可滚）────────────────────────────────────────────────────
    m_formScroll = new QScrollArea(body);
    m_formScroll->setObjectName(QStringLiteral("loginFormScroll"));
    m_formScroll->setWidgetResizable(true);
    m_formScroll->setFrameShape(QScrollArea::NoFrame);
    m_formScroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    m_formScroll->setVerticalScrollBarPolicy(Qt::ScrollBarAsNeeded);
    // 视口必须自绘透明，否则会在卡片上盖一块灰底（#infoScroll / #msgScroll 同样处理过；
    // 本类的 objectName 不在 QSS 里，所以只能走属性这条路）。
    m_formScroll->viewport()->setAutoFillBackground(false);
    m_formScroll->setAutoFillBackground(false);

    m_formHost = new QWidget(m_formScroll);
    m_formHost->setObjectName(QStringLiteral("loginFormHost"));
    m_formHost->setAutoFillBackground(false);
    auto* hostLayout = new QVBoxLayout(m_formHost);
    hostLayout->setContentsMargins(0, 0, 0, 0);
    hostLayout->setSpacing(0);

    m_passwordPage = buildPasswordPage();
    m_keyPage = buildKeyPage();
    m_emailPage = buildEmailPage();
    m_registerPage = buildRegisterPage();
    hostLayout->addWidget(m_passwordPage);
    hostLayout->addWidget(m_keyPage);
    hostLayout->addWidget(m_emailPage);
    hostLayout->addWidget(m_registerPage);
    hostLayout->addStretch(1);

    m_formScroll->setWidget(m_formHost);
    bodyLayout->addWidget(m_formScroll, 1);

    // 「记住登录状态 / 下次自动登录」放在表单下方：C# 在密码框正下方，
    // 但这里页签共用一条，放表单外才能四页一致。
    buildRememberRow(bodyLayout);

    cardLayout->addWidget(body, 1);

    // ── 底部动作区：主按钮 + 页脚 + 服务器行，固定在卡片底部 ───────────────
    auto* footerWrap = new QWidget(m_card);
    auto* footerLayout = new QVBoxLayout(footerWrap);
    footerLayout->setContentsMargins(kPadH, 12, kPadH, kPadBottom);
    footerLayout->setSpacing(0);
    buildActionAndFooter(footerLayout);
    buildServerRow(footerLayout);
    cardLayout->addWidget(footerWrap);

    root->addWidget(m_card, 1);

    // 页签切换：统一走 applyMode，别让每个按钮各改一份状态。
    connect(m_tabGroup, &QButtonGroup::idClicked, this, [this](int id) {
        const bool wasRegister = (m_mode == Mode::Register);
        applyMode(static_cast<Mode>(id), /*animate=*/true);
        // 「用户主动切到注册」才发信号；程序化 setMode() 不发，避免宿主被重复通知。
        if (!wasRegister && m_mode == Mode::Register) emit registerRequested();
    });

    // 宽度钉死（460 是「两行能读完」的实测平衡点），高度交给内容。
    setMinimumWidth(kWindowWidth);
    setMaximumWidth(kWindowWidth);
    relayout();
}

void LoginDialog::buildTitleBar(QVBoxLayout* cardLayout)
{
    // 标题栏只放品牌字样 + 关闭钮。C# 用的是系统标题栏（WindowStyle=SingleBorderWindow），
    // 本项目弹窗全无边框，所以自绘一条 —— 同时兼任「拖窗口的抓手」。
    auto* titleBar = new QFrame(m_card);
    titleBar->setObjectName(QStringLiteral("loginTitleBar"));
    auto* row = new QHBoxLayout(titleBar);
    row->setContentsMargins(18, 10, 12, 10);
    row->setSpacing(8);

    auto* brand = new QLabel(QStringLiteral("KunClient"), titleBar);
    brand->setObjectName(QStringLiteral("loginTitleBrand"));
    row->addWidget(brand, 1);

    auto* close = new QPushButton(QStringLiteral("✕"), titleBar);
    close->setObjectName(QStringLiteral("loginCloseButton"));
    close->setToolTip(QStringLiteral("关闭（未登录将退出程序）"));
    close->setCursor(Qt::ArrowCursor);
    // 关闭 = reject → main.cpp 的 `exec() != Accepted` 分支 → 退出程序。
    // 🔴 忙碌时**不禁用**它：请求卡住时用户必须能退出。
    connect(close, &QPushButton::clicked, this, [this] { reject(); });
    row->addWidget(close);

    cardLayout->addWidget(titleBar);
}

QWidget* LoginDialog::buildPasswordPage()
{
    auto* page = new QWidget(m_formHost);
    auto* col = new QVBoxLayout(page);
    col->setContentsMargins(0, 0, 0, 0);
    col->setSpacing(0);

    col->addWidget(makeFieldLabel(QStringLiteral("用户名"), page));
    col->addSpacing(7);
    m_username = new QLineEdit(page);
    m_username->setObjectName(QStringLiteral("loginInput"));
    m_username->setPlaceholderText(QStringLiteral("请输入用户名"));
    m_username->setClearButtonEnabled(true);
    col->addWidget(m_username);
    col->addSpacing(16);

    col->addWidget(makeFieldLabel(QStringLiteral("密码"), page));
    col->addSpacing(7);
    m_password = new QLineEdit(page);
    m_password->setObjectName(QStringLiteral("loginInput"));
    m_password->setEchoMode(QLineEdit::Password);   // 密码掩码
    m_password->setPlaceholderText(QStringLiteral("请输入密码"));
    col->addWidget(m_password);
    col->addSpacing(8);

    // 「忘记密码？」：右对齐的文字链。C# 原版没有这一项，是任务要求补的入口。
    // 本版只给内联提示 + 信号，不弹 QMessageBox（红线：不打断）。
    auto* forgotRow = new QHBoxLayout;
    forgotRow->setContentsMargins(0, 0, 0, 0);
    forgotRow->addStretch(1);
    m_forgot = new QPushButton(QStringLiteral("忘记密码？"), page);
    m_forgot->setObjectName(QStringLiteral("loginBackLink"));
    m_forgot->setCursor(Qt::PointingHandCursor);
    m_forgot->setFocusPolicy(Qt::NoFocus);
    forgotRow->addWidget(m_forgot);
    col->addLayout(forgotRow);
    col->addStretch(1);

    // 回车：用户名 → 密码（**不**直接提交，否则用户还没输密码就被发出去）；
    // 密码 → 提交。QLineEdit 会消费掉 returnPressed，不会再冒泡到 keyPressEvent。
    connect(m_username, &QLineEdit::returnPressed, this, [this] {
        if (m_password) m_password->setFocus();
    });
    connect(m_password, &QLineEdit::returnPressed, this, [this] { submit(); });
    connect(m_forgot, &QPushButton::clicked, this, [this] {
        const QString name = username();
        if (name.isEmpty()) {
            showError(QStringLiteral("请先填用户名，再点「忘记密码？」"));
            if (m_username) m_username->setFocus();
            return;
        }
        showInfo(QStringLiteral("请到官网控制台重置密码，重置后用新密码登录。"));
        emit forgotPasswordRequested(name);
    });

    return page;
}

QWidget* LoginDialog::buildKeyPage()
{
    auto* page = new QWidget(m_formHost);
    auto* col = new QVBoxLayout(page);
    col->setContentsMargins(0, 0, 0, 0);
    col->setSpacing(0);

    col->addWidget(makeFieldLabel(QStringLiteral("密钥"), page));
    col->addSpacing(7);
    m_key = new QLineEdit(page);
    m_key->setObjectName(QStringLiteral("loginInput"));
    m_key->setPlaceholderText(QStringLiteral("KUN-XXXX-XXXX-XXXX"));
    m_key->setClearButtonEnabled(true);
    col->addWidget(m_key);
    col->addSpacing(8);
    col->addWidget(makeHint(QStringLiteral("形如 KUN-XXXX-XXXX-XXXX，可在控制台「我的密钥」里生成"), page));
    col->addStretch(1);

    connect(m_key, &QLineEdit::returnPressed, this, [this] { submit(); });
    return page;
}

QWidget* LoginDialog::buildEmailPage()
{
    auto* page = new QWidget(m_formHost);
    auto* col = new QVBoxLayout(page);
    col->setContentsMargins(0, 0, 0, 0);
    col->setSpacing(0);

    col->addWidget(makeFieldLabel(QStringLiteral("邮箱"), page));
    col->addSpacing(7);
    m_email = new QLineEdit(page);
    m_email->setObjectName(QStringLiteral("loginInput"));
    m_email->setPlaceholderText(QStringLiteral("name@example.com"));
    m_email->setClearButtonEnabled(true);
    col->addWidget(m_email);
    col->addSpacing(16);

    col->addWidget(makeFieldLabel(QStringLiteral("验证码"), page));
    col->addSpacing(7);
    auto* codeRow = new QHBoxLayout;
    codeRow->setContentsMargins(0, 0, 0, 0);
    codeRow->setSpacing(10);
    m_code = new QLineEdit(page);
    m_code->setObjectName(QStringLiteral("loginInput"));
    m_code->setPlaceholderText(QStringLiteral("6 位数字"));
    m_code->setMaxLength(8);
    codeRow->addWidget(m_code, 1);
    m_sendCode = new QPushButton(QStringLiteral("发送验证码"), page);
    m_sendCode->setObjectName(QStringLiteral("loginSendCode"));
    m_sendCode->setCursor(Qt::PointingHandCursor);
    m_sendCode->setFocusPolicy(Qt::NoFocus);
    codeRow->addWidget(m_sendCode, 0);
    col->addLayout(codeRow);
    col->addStretch(1);

    connect(m_code, &QLineEdit::returnPressed, this, [this] { submit(); });
    connect(m_sendCode, &QPushButton::clicked, this, [this] {
        const QString mail = m_email ? m_email->text().trimmed() : QString();
        if (mail.isEmpty()) {
            showError(QStringLiteral("请输入邮箱"));
            if (m_email) m_email->setFocus();
            return;
        }
        if (!mail.contains(QLatin1Char('@')) || mail.endsWith(QLatin1Char('@'))) {
            showError(QStringLiteral("邮箱格式看起来不对，请检查"));
            if (m_email) m_email->setFocus();
            return;
        }
        clearStatus();
        // 点了就起倒计时：宿主拿到信号立刻发请求，失败再走 reportCodeSendFailed 撤掉。
        // 这样「成功」不需要回报，省一次无谓的往返。
        startSendCodeCountdown(m_sendCode, kCodeCountdownSeconds);
        emit sendCodeRequested(mail, /*forRegister=*/false);
    });

    return page;
}

QWidget* LoginDialog::buildRegisterPage()
{
    auto* page = new QWidget(m_formHost);
    auto* col = new QVBoxLayout(page);
    col->setContentsMargins(0, 0, 0, 0);
    col->setSpacing(0);

    col->addWidget(makeFieldLabel(QStringLiteral("邮箱"), page));
    col->addSpacing(7);
    m_regEmail = new QLineEdit(page);
    m_regEmail->setObjectName(QStringLiteral("loginInput"));
    m_regEmail->setPlaceholderText(QStringLiteral("name@example.com"));
    m_regEmail->setClearButtonEnabled(true);
    col->addWidget(m_regEmail);
    col->addSpacing(14);

    col->addWidget(makeFieldLabel(QStringLiteral("验证码"), page));
    col->addSpacing(7);
    auto* regCodeRow = new QHBoxLayout;
    regCodeRow->setContentsMargins(0, 0, 0, 0);
    regCodeRow->setSpacing(10);
    m_regCode = new QLineEdit(page);
    m_regCode->setObjectName(QStringLiteral("loginInput"));
    m_regCode->setPlaceholderText(QStringLiteral("6 位数字"));
    m_regCode->setMaxLength(8);
    regCodeRow->addWidget(m_regCode, 1);
    m_regSendCode = new QPushButton(QStringLiteral("发送验证码"), page);
    m_regSendCode->setObjectName(QStringLiteral("loginSendCode"));
    m_regSendCode->setCursor(Qt::PointingHandCursor);
    m_regSendCode->setFocusPolicy(Qt::NoFocus);
    regCodeRow->addWidget(m_regSendCode, 0);
    col->addLayout(regCodeRow);
    col->addSpacing(14);

    col->addWidget(makeFieldLabel(QStringLiteral("用户名（不能是纯数字）"), page));
    col->addSpacing(7);
    m_regUsername = new QLineEdit(page);
    m_regUsername->setObjectName(QStringLiteral("loginInput"));
    m_regUsername->setPlaceholderText(QStringLiteral("2-24 位，支持中文 / 字母 / 数字 / _ . - @"));
    m_regUsername->setClearButtonEnabled(true);
    col->addWidget(m_regUsername);
    col->addSpacing(14);

    col->addWidget(makeFieldLabel(QStringLiteral("密码（至少 6 位）"), page));
    col->addSpacing(7);
    m_regPassword = new QLineEdit(page);
    m_regPassword->setObjectName(QStringLiteral("loginInput"));
    m_regPassword->setEchoMode(QLineEdit::Password);
    m_regPassword->setPlaceholderText(QStringLiteral("至少 6 位"));
    col->addWidget(m_regPassword);
    col->addSpacing(14);

    col->addWidget(makeFieldLabel(QStringLiteral("确认密码"), page));
    col->addSpacing(7);
    m_regConfirm = new QLineEdit(page);
    m_regConfirm->setObjectName(QStringLiteral("loginInput"));
    m_regConfirm->setEchoMode(QLineEdit::Password);
    m_regConfirm->setPlaceholderText(QStringLiteral("再输一次"));
    col->addWidget(m_regConfirm);
    col->addSpacing(16);

    // 法务合规：不勾选不允许注册（服务端 /api/v1/auth/code-register 还会独立再拦一次，
    // 前端勾选不是唯一门槛）。
    // 🔴 勾选框与条款文字**并列**，不是把文字当 Content —— 否则点条款链接会
    //    顺带把勾选切换掉（C# 版专门写过这条注释）。
    auto* agreeRow = new QHBoxLayout;
    agreeRow->setContentsMargins(0, 0, 0, 0);
    agreeRow->setSpacing(4);
    m_regAgree = new QCheckBox(page);
    m_regAgree->setCursor(Qt::PointingHandCursor);
    agreeRow->addWidget(m_regAgree, 0, Qt::AlignTop);

    auto* agreeText = new QLabel(page);
    agreeText->setObjectName(QStringLiteral("loginHint"));
    agreeText->setTextFormat(Qt::RichText);
    agreeText->setWordWrap(true);
    agreeText->setText(QStringLiteral("我已阅读并同意 "
                                      "<a href='terms'>《用户协议》</a>"
                                      "<a href='privacy'>《隐私政策》</a>"
                                      "<a href='disclaimer'>《免责声明》</a>"));
    // 链接用系统浏览器打开官网对应文档（与 C# OpenLegalDoc 同口径：
    // serverUrl + /terms/ | /privacy/ | /disclaimer/）。
    agreeText->setTextInteractionFlags(Qt::TextBrowserInteraction);
    agreeText->setOpenExternalLinks(false);
    connect(agreeText, &QLabel::linkActivated, this, [this](const QString& doc) {
        const QString base = kc::ClientConfig::ServerUrl();
        const QUrl url(base + QLatin1Char('/') + doc + QLatin1Char('/'));
        if (!QDesktopServices::openUrl(url)) {
            showError(QStringLiteral("无法打开条款页面：%1").arg(url.toString()));
        }
    });
    agreeRow->addWidget(agreeText, 1);
    col->addLayout(agreeRow);
    col->addStretch(1);

    connect(m_regConfirm, &QLineEdit::returnPressed, this, [this] { submit(); });
    connect(m_regSendCode, &QPushButton::clicked, this, [this] {
        const QString mail = m_regEmail ? m_regEmail->text().trimmed() : QString();
        if (mail.isEmpty()) {
            showError(QStringLiteral("请输入邮箱"));
            if (m_regEmail) m_regEmail->setFocus();
            return;
        }
        if (!mail.contains(QLatin1Char('@')) || mail.endsWith(QLatin1Char('@'))) {
            showError(QStringLiteral("邮箱格式看起来不对，请检查"));
            if (m_regEmail) m_regEmail->setFocus();
            return;
        }
        clearStatus();
        startSendCodeCountdown(m_regSendCode, kCodeCountdownSeconds);
        emit sendCodeRequested(mail, /*forRegister=*/true);
    });

    return page;
}

void LoginDialog::buildStatusBanner(QVBoxLayout* cardLayout)
{
    // 外面再套一层「带下边距的壳」：横幅隐藏时连壳一起隐藏，
    // 那 14px 的下边距才不会留下来变成一道空缝。
    // 壳有独立 objectName：显示/隐藏的是它（不是 #loginStatus 本身），
    // 探针与调试要靠这个名字判断「状态区到底占没占位」。
    m_statusWrap = new QWidget(m_card);
    m_statusWrap->setObjectName(QStringLiteral("loginStatusWrap"));
    auto* wrapLayout = new QVBoxLayout(m_statusWrap);
    wrapLayout->setContentsMargins(0, 0, 0, 14);
    wrapLayout->setSpacing(0);

    // 用 QWidget（不是 QLabel）：里面是「图标 + 文案」两段，且要靠 state 属性切配色。
    // 🔴 普通 QWidget 子类必须 WA_StyledBackground，否则 QSS 的 background 不画（项目红线）。
    m_status = new QWidget(m_statusWrap);
    m_status->setObjectName(QStringLiteral("loginStatus"));
    m_status->setAttribute(Qt::WA_StyledBackground, true);
    m_status->setProperty("state", QStringLiteral("error"));

    auto* row = new QHBoxLayout(m_status);
    row->setContentsMargins(12, 9, 12, 9);
    row->setSpacing(8);

    m_statusIcon = new QLabel(m_status);
    m_statusIcon->setObjectName(QStringLiteral("loginStatusIcon"));
    m_statusIcon->setAlignment(Qt::AlignTop | Qt::AlignHCenter);
    row->addWidget(m_statusIcon, 0, Qt::AlignTop);

    m_statusText = new QLabel(m_status);
    m_statusText->setObjectName(QStringLiteral("loginStatusText"));
    m_statusText->setWordWrap(true);
    m_statusText->setTextInteractionFlags(Qt::TextSelectableByMouse);
    row->addWidget(m_statusText, 1);

    // 🔴 必须真的加进壳的布局：只 new 出来、parent 设成壳是不够的 ——
    //    那样横幅不在布局里，壳会塌成「只剩那 14px 下边距」的一条缝，
    //    红字被裁成半个字（截图实测过）。
    wrapLayout->addWidget(m_status);

    m_statusWrap->hide();   // 初始收起：没消息时不占位
    cardLayout->addWidget(m_statusWrap);
}

void LoginDialog::buildRememberRow(QVBoxLayout* cardLayout)
{
    m_rememberRow = new QWidget(m_card);
    auto* row = new QHBoxLayout(m_rememberRow);
    row->setContentsMargins(0, 14, 0, 0);
    row->setSpacing(14);

    m_remember = new QCheckBox(QStringLiteral("记住登录状态"), m_rememberRow);
    m_remember->setCursor(Qt::PointingHandCursor);
    row->addWidget(m_remember);

    m_autoLogin = new QCheckBox(QStringLiteral("下次自动登录"), m_rememberRow);
    m_autoLogin->setCursor(Qt::PointingHandCursor);
    row->addWidget(m_autoLogin);
    row->addStretch(1);

    // 「自动登录」从属于「记住登录状态」：不记住 = 没有 token 可自动，勾了也没意义。
    // 直接跟着置灰 + 取消勾选，避免留下一个「看着生效其实无效」的勾。
    connect(m_remember, &QCheckBox::toggled, this, [this] { syncRememberEnabled(); });

    // 记住登录状态只在「密码 / 密钥 / 邮箱」三页有意义；注册页隐藏（C# SwitchMode 同口径）。
    cardLayout->addWidget(m_rememberRow);
}

void LoginDialog::buildActionAndFooter(QVBoxLayout* cardLayout)
{
    m_action = new QPushButton(QStringLiteral("登 录"), m_card);
    m_action->setObjectName(QStringLiteral("loginAction"));
    m_action->setCursor(Qt::PointingHandCursor);
    m_action->setDefault(true);
    connect(m_action, &QPushButton::clicked, this, [this] { submit(); });
    cardLayout->addWidget(m_action);

    m_footer = new QLabel(m_card);
    m_footer->setObjectName(QStringLiteral("loginFooter"));
    m_footer->setAlignment(Qt::AlignHCenter);
    cardLayout->addSpacing(12);
    cardLayout->addWidget(m_footer);
}

void LoginDialog::buildServerRow(QVBoxLayout* cardLayout)
{
    // 服务器地址：C# 版藏在托盘菜单里，本版没有托盘，就放到页脚下面一行 ——
    // 它属于「出问题时才用」的软配置，不该占表单的位置。
    auto* wrap = new QWidget(m_card);
    auto* col = new QVBoxLayout(wrap);
    col->setContentsMargins(0, 8, 0, 0);
    col->setSpacing(6);

    auto* row = new QHBoxLayout;
    row->setContentsMargins(0, 0, 0, 0);
    row->setSpacing(6);

    m_serverLabel = new QLabel(wrap);
    m_serverLabel->setObjectName(QStringLiteral("loginHint"));
    m_serverLabel->setTextInteractionFlags(Qt::TextSelectableByMouse);
    // 长地址（自建内网域名）要能省略，否则会把整行顶宽。
    m_serverLabel->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Preferred);
    row->addWidget(m_serverLabel, 1);

    m_serverToggle = new QPushButton(QStringLiteral("服务器设置"), wrap);
    m_serverToggle->setObjectName(QStringLiteral("loginBackLink"));
    m_serverToggle->setCursor(Qt::PointingHandCursor);
    m_serverToggle->setFocusPolicy(Qt::NoFocus);
    row->addWidget(m_serverToggle, 0);
    col->addLayout(row);

    // 展开后的编辑区：输入框 + 保存 + 恢复默认。
    m_serverEditor = new QWidget(wrap);
    auto* editRow = new QHBoxLayout(m_serverEditor);
    editRow->setContentsMargins(0, 0, 0, 0);
    editRow->setSpacing(6);

    m_serverEdit = new QLineEdit(m_serverEditor);
    m_serverEdit->setObjectName(QStringLiteral("loginInput"));
    m_serverEdit->setPlaceholderText(QStringLiteral("https://kunawa.cn"));
    editRow->addWidget(m_serverEdit, 1);

    m_serverSave = new QPushButton(QStringLiteral("保存"), m_serverEditor);
    m_serverSave->setObjectName(QStringLiteral("loginSendCode"));
    m_serverSave->setCursor(Qt::PointingHandCursor);
    m_serverSave->setFocusPolicy(Qt::NoFocus);
    editRow->addWidget(m_serverSave, 0);

    m_serverReset = new QPushButton(QStringLiteral("恢复默认"), m_serverEditor);
    m_serverReset->setObjectName(QStringLiteral("loginSendCode"));
    m_serverReset->setCursor(Qt::PointingHandCursor);
    m_serverReset->setFocusPolicy(Qt::NoFocus);
    editRow->addWidget(m_serverReset, 0);

    m_serverEditor->hide();
    col->addWidget(m_serverEditor);

    cardLayout->addWidget(wrap);

    connect(m_serverToggle, &QPushButton::clicked, this, [this] {
        const bool show = !m_serverEditor->isVisible();
        if (show && m_serverEdit) m_serverEdit->setText(kc::ClientConfig::ServerUrl());
        m_serverEditor->setVisible(show);
        if (show && m_serverEdit) {
            m_serverEdit->setFocus();
            m_serverEdit->selectAll();
        }
        relayout();
    });
    connect(m_serverSave, &QPushButton::clicked, this, [this] {
        const QString text = m_serverEdit ? m_serverEdit->text().trimmed() : QString();
        if (writeServerUrl(text)) {
            showInfo(QStringLiteral("服务器地址已保存：%1").arg(kc::ClientConfig::ServerUrl()));
            m_serverEditor->hide();
            relayout();
        } else {
            showError(QStringLiteral("这个地址不可用（远程必须是 https，或本地 / 内网地址）。"
                                     "要连自建服务器请设置环境变量 KUNCLIENT_ALLOW_CUSTOM_SERVER=1。"));
        }
    });
    connect(m_serverReset, &QPushButton::clicked, this, [this] {
        if (writeServerUrl(QString())) {
            showInfo(QStringLiteral("已恢复内置默认地址：%1").arg(kc::ClientConfig::ServerUrl()));
            m_serverEditor->hide();
            relayout();
        }
    });
    connect(m_serverEdit, &QLineEdit::returnPressed, m_serverSave, &QPushButton::click);

    refreshServerLabel();
}

// ── 状态机 ──────────────────────────────────────────────────────────────────

QString LoginDialog::actionText() const
{
    if (m_busy) {
        switch (m_mode) {
        case Mode::Register: return QStringLiteral("正在注册…");
        default:             return QStringLiteral("正在登录…");
        }
    }
    switch (m_mode) {
    case Mode::Key:      return QStringLiteral("密钥登录");
    case Mode::Email:    return QStringLiteral("邮箱登录");
    case Mode::Register: return QStringLiteral("创建账户");
    case Mode::Password:
    default:             return QStringLiteral("登 录");
    }
}

void LoginDialog::applyMode(Mode mode, bool animate)
{
    m_mode = mode;
    const int index = static_cast<int>(mode);

    // 页签选中态：QButtonGroup 互斥，直接改 check 就行（QSS :checked 会自动跟）。
    if (m_tabGroup) {
        if (auto* btn = m_tabGroup->button(index)) btn->setChecked(true);
    }

    // 只显示当前页；其余 hide()。隐藏页在布局里不占高度，
    // 所以 relayout() 取到的 sizeHint 天然就是「当前页」的。
    QWidget* pages[] = { m_passwordPage, m_keyPage, m_emailPage, m_registerPage };
    for (int i = 0; i < 4; ++i) {
        if (pages[i]) pages[i]->setVisible(i == index);
    }

    // 标题 / 副标题跟着页签走。
    if (m_title) m_title->setText(QString::fromUtf8(kModeCopy[index].title));
    if (m_subtitle) m_subtitle->setText(QString::fromUtf8(kModeCopy[index].subtitle));

    // 记住登录状态只在三页有意义；注册页藏起来（C# SwitchMode 同口径）。
    if (m_rememberRow) m_rememberRow->setVisible(mode != Mode::Register);

    updateActionButton();
    clearStatus();

    // 切页签后表单必须回到顶部 —— 否则会停在上一页的滚动位置，
    // 看见的是本页的中间部分（C# ApplyModeHeight 里的 ScrollToTop）。
    if (m_formScroll) {
        if (auto* bar = m_formScroll->verticalScrollBar()) bar->setValue(0);
    }

    relayout();

    // 表单区「长出来」。🔴 只做**纯淡入**，不用 Motion::reveal：
    //    reveal 内部会 move()，而这里的页由布局管辖，下一次重排会把位置推回去 ——
    //    结果是「淡」生效、「位移」被无声吃掉，中途还闪一下错位（Motion.h 的红线）。
    if (animate) {
        if (QWidget* active = pages[index]) Motion::fadeIn(active, 180);
    }

    focusFirstEmpty();
}

void LoginDialog::setMode(Mode mode)
{
    applyMode(mode, /*animate=*/false);
}

void LoginDialog::updateActionButton()
{
    if (!m_action) return;
    m_action->setText(actionText());
    // 注册页用 QSS 里现成的 `#loginAction[variant="success"]` 绿色档
    // （C# 的 RegisterButton 也是 success 配色），其余页清掉属性回主色。
    const bool success = (m_mode == Mode::Register);
    const QString variant = success ? QStringLiteral("success") : QString();
    if (m_action->property("variant").toString() != variant) {
        m_action->setProperty("variant", variant);
        repolish(m_action);
    }
    // 🔴 忙碌时禁用主按钮（防重复提交），但关闭钮不禁用（见 setBusy）。
    m_action->setEnabled(!m_busy);
}

void LoginDialog::syncRememberEnabled()
{
    if (!m_remember || !m_autoLogin) return;
    const bool remember = m_remember->isChecked();
    m_autoLogin->setEnabled(remember && !m_busy);
    if (!remember) m_autoLogin->setChecked(false);
}

void LoginDialog::submit()
{
    // 忙碌中直接吞掉：回车冒泡 / 连点都会走到这里，只允许一次提交。
    // 🔴 不能用「登录成功后才置位」的守卫 —— 那种守卫在请求**之前**是空的，等于没有。
    if (m_busy) return;

    clearStatus();

    switch (m_mode) {
    case Mode::Password: {
        const QString name = username();
        const QString pass = m_password ? m_password->text() : QString();
        if (name.isEmpty() || pass.isEmpty()) {
            showError(QStringLiteral("请输入用户名和密码"));
            focusFirstEmpty();
            return;
        }
        setBusy(true);
        emit loginRequested(name, pass, rememberChecked());
        break;
    }
    case Mode::Key: {
        const QString key = m_key ? m_key->text().trimmed() : QString();
        if (key.isEmpty()) {
            showError(QStringLiteral("请输入密钥"));
            if (m_key) m_key->setFocus();
            return;
        }
        setBusy(true);
        emit keyLoginRequested(key, rememberChecked());
        break;
    }
    case Mode::Email: {
        const QString mail = m_email ? m_email->text().trimmed() : QString();
        const QString code = m_code ? m_code->text().trimmed() : QString();
        if (mail.isEmpty() || code.isEmpty()) {
            showError(QStringLiteral("请输入邮箱和验证码"));
            focusFirstEmpty();
            return;
        }
        setBusy(true);
        emit emailLoginRequested(mail, code, rememberChecked());
        break;
    }
    case Mode::Register: {
        const QString mail = m_regEmail ? m_regEmail->text().trimmed() : QString();
        const QString code = m_regCode ? m_regCode->text().trimmed() : QString();
        const QString name = m_regUsername ? m_regUsername->text().trimmed() : QString();
        const QString pass = m_regPassword ? m_regPassword->text() : QString();
        const QString confirm = m_regConfirm ? m_regConfirm->text() : QString();

        if (mail.isEmpty() || code.isEmpty() || name.isEmpty() || pass.isEmpty()) {
            showError(QStringLiteral("请填写完整信息"));
            focusFirstEmpty();
            return;
        }
        // 用户名规则先拦一道：让用户在点按钮的那一刻就看到原因，不用等一次往返。
        const QString nameErr = usernameError(name);
        if (!nameErr.isEmpty()) {
            showError(nameErr);
            if (m_regUsername) m_regUsername->setFocus();
            return;
        }
        if (pass.size() < 6) {
            showError(QStringLiteral("密码至少 6 位"));
            if (m_regPassword) m_regPassword->setFocus();
            return;
        }
        if (pass != confirm) {
            showError(QStringLiteral("两次密码不一致"));
            if (m_regConfirm) m_regConfirm->setFocus();
            return;
        }
        // 法务合规：必须先勾选同意条款（服务端还会独立再拦一次）。
        if (!m_regAgree || !m_regAgree->isChecked()) {
            showError(QStringLiteral("请先阅读并同意《用户协议》《隐私政策》《免责声明》"));
            return;
        }
        setBusy(true);
        emit registerSubmitted(mail, code, name, pass);
        break;
    }
    }
}

QLineEdit* LoginDialog::firstEmptyField() const
{
    switch (m_mode) {
    case Mode::Password:
        if (m_username && m_username->text().trimmed().isEmpty()) return m_username;
        if (m_password && m_password->text().isEmpty()) return m_password;
        return nullptr;
    case Mode::Key:
        return (m_key && m_key->text().trimmed().isEmpty()) ? m_key : nullptr;
    case Mode::Email:
        if (m_email && m_email->text().trimmed().isEmpty()) return m_email;
        if (m_code && m_code->text().trimmed().isEmpty()) return m_code;
        return nullptr;
    case Mode::Register:
        if (m_regEmail && m_regEmail->text().trimmed().isEmpty()) return m_regEmail;
        if (m_regCode && m_regCode->text().trimmed().isEmpty()) return m_regCode;
        if (m_regUsername && m_regUsername->text().trimmed().isEmpty()) return m_regUsername;
        if (m_regPassword && m_regPassword->text().isEmpty()) return m_regPassword;
        if (m_regConfirm && m_regConfirm->text().isEmpty()) return m_regConfirm;
        return nullptr;
    }
    return nullptr;
}

void LoginDialog::focusFirstEmpty()
{
    if (m_busy) return;
    if (QLineEdit* field = firstEmptyField()) {
        field->setFocus();
        return;
    }
    // 都填满了：把焦点给当前页第一个输入框，回车路径才顺。
    switch (m_mode) {
    case Mode::Password: if (m_username) m_username->setFocus(); break;
    case Mode::Key:      if (m_key) m_key->setFocus(); break;
    case Mode::Email:    if (m_email) m_email->setFocus(); break;
    case Mode::Register: if (m_regEmail) m_regEmail->setFocus(); break;
    }
}

// ── 宿主回话 ────────────────────────────────────────────────────────────────

void LoginDialog::setBusy(bool busy)
{
    m_busy = busy;

    // 输入框 / 页签 / 发送验证码 / 主按钮全部禁用；关闭钮不动（见头文件）。
    const QList<QLineEdit*> inputs = {
        m_username, m_password, m_key, m_email, m_code,
        m_regEmail, m_regCode, m_regUsername, m_regPassword, m_regConfirm,
        m_serverEdit,
    };
    for (QLineEdit* edit : inputs) {
        if (edit) edit->setEnabled(!busy);
    }
    const QList<QPushButton*> buttons = { m_forgot, m_sendCode, m_regSendCode,
                                          m_serverToggle, m_serverSave, m_serverReset };
    for (QPushButton* btn : buttons) {
        if (btn) btn->setEnabled(!busy);
    }
    if (m_remember) m_remember->setEnabled(!busy);
    if (m_autoLogin) m_autoLogin->setEnabled(!busy && m_remember && m_remember->isChecked());
    if (m_regAgree) m_regAgree->setEnabled(!busy);
    if (m_tabGroup) {
        for (QAbstractButton* btn : m_tabGroup->buttons()) btn->setEnabled(!busy);
    }

    updateActionButton();

    if (busy) {
        // 看门狗：宿主一直不回话时把 UI 解开，否则用户被锁死在「正在登录…」。
        // 只解除锁定、不替宿主判失败 —— 万一请求其实成功了，硬报错反而误导。
        if (!m_busyWatchdog) {
            m_busyWatchdog = new QTimer(this);
            m_busyWatchdog->setSingleShot(true);
            connect(m_busyWatchdog, &QTimer::timeout, this, [this] {
                if (!m_busy) return;
                setBusy(false);
                showError(QStringLiteral("登录请求超时，请检查网络后重试。"));
            });
        }
        m_busyWatchdog->start(kBusyWatchdogMs);
    } else if (m_busyWatchdog) {
        m_busyWatchdog->stop();
    }
}

void LoginDialog::showError(const QString& message)
{
    if (!m_status || !m_statusText || !m_statusIcon || !m_statusWrap) return;
    m_status->setProperty("state", QStringLiteral("error"));
    m_statusIcon->setText(QStringLiteral("✕"));
    m_statusText->setText(message);
    m_statusWrap->show();
    // 属性改了必须 repolish，否则配色还是上一次的（项目既有约定）。
    repolish(m_status);
    // 出现时淡入：状态条是「突然多出来的一行」，硬切会把下面的表单顶一下。
    Motion::fadeIn(m_statusWrap, 160);
    relayout();
}

void LoginDialog::showInfo(const QString& message)
{
    if (!m_status || !m_statusText || !m_statusIcon || !m_statusWrap) return;
    m_status->setProperty("state", QStringLiteral("ok"));
    m_statusIcon->setText(QStringLiteral("✓"));
    m_statusText->setText(message);
    m_statusWrap->show();
    repolish(m_status);
    Motion::fadeIn(m_statusWrap, 160);
    relayout();
}

void LoginDialog::clearStatus()
{
    if (!m_statusWrap) return;
    m_statusWrap->hide();
    if (m_statusText) m_statusText->clear();
    if (m_statusIcon) m_statusIcon->clear();
    relayout();
}

void LoginDialog::reportLoginSuccess(const QString& username)
{
    m_lastUsername = username.trimmed().isEmpty() ? this->username() : username.trimmed();

    setBusy(false);
    // 偏好落盘：下次启动回填用户名 / 勾选态。**密码不落盘**
    // （C# 2026-10-09 的收紧口径），所以这里只存「谁」和「要不要记住」。
    saveUiState();

    showInfo(QStringLiteral("登录成功，正在进入…"));
    emit loggedIn(m_lastUsername);

    // accept() → main.cpp 的 `exec() == Accepted` → 进主界面。
    // 退场动画由 AnimatedDialog::done 负责，这里不用管。
    accept();
}

void LoginDialog::reportLoginFailure(const QString& message)
{
    setBusy(false);
    showError(message.isEmpty() ? QStringLiteral("登录失败，请稍后重试") : message);
    // 失败后把焦点还给密码框：用户多半是密码打错了，直接重输最顺。
    if (m_mode == Mode::Password && m_password) {
        m_password->setFocus();
        m_password->selectAll();
    }
}

void LoginDialog::reportAccountBanned(const QString& message)
{
    setBusy(false);
    showError(message.isEmpty() ? QStringLiteral("账号已被封禁，暂无法登录") : message);
    // 本类不依赖 AppealDialog（那个由别人并行实现，可能还没生成）——
    // 只把意图抛出去，宿主决定弹不弹申诉窗。
    emit appealRequested(m_lastUsername.isEmpty() ? username() : m_lastUsername);
}

void LoginDialog::reportCodeSendFailed(const QString& message)
{
    stopSendCodeCountdown();
    showError(message.isEmpty() ? QStringLiteral("验证码发送失败，请稍后重试") : message);
}

// ── 布局 / 外观 ─────────────────────────────────────────────────────────────

int LoginDialog::availableHeight() const
{
    QScreen* screen = nullptr;
    if (parentWidget()) {
        screen = QGuiApplication::screenAt(
            parentWidget()->mapToGlobal(parentWidget()->rect().center()));
    }
    if (!screen) screen = QGuiApplication::primaryScreen();
    return screen ? screen->availableGeometry().height() : 800;
}

int LoginDialog::formCapHeight() const
{
    return qMax(kFormMinHeight, static_cast<int>(availableHeight() * kFormHeightRatio));
}

void LoginDialog::relayout()
{
    // 表单区高度 = 当前页内容的自然高度，但不超过屏幕可用高度的一个比例。
    // 为什么不用固定高度：四个页签内容高度差很大（注册页比密钥页高约 150px），
    // 固定高度只能按最高那页留 —— 密码 / 密钥页上方会空一大截，注册页又贴边。
    // 🔴 这里是本文件唯一用 setFixedHeight 的地方，且它**不是**被 QSS 管辖的控件：
    //    高度取决于「当前页内容高 vs 屏幕可用高」，QSS 表达不了这种依赖。
    QWidget* active = nullptr;
    switch (m_mode) {
    case Mode::Password: active = m_passwordPage; break;
    case Mode::Key:      active = m_keyPage; break;
    case Mode::Email:    active = m_emailPage; break;
    case Mode::Register: active = m_registerPage; break;
    }
    if (!m_formScroll || !active) return;

    const int contentH = active->sizeHint().height();
    int formH = qBound(kFormMinHeight, contentH, formCapHeight());
    m_formScroll->setFixedHeight(formH);

    // 窗口高度跟着内容走：交给布局自己算最稳（adjustSize），再把窗口高度
    // 对齐到卡片的 sizeHint —— 手算「标题栏 + 品牌 + 页签 + 状态 + 表单 + …」
    // 只要有一处 QSS 改了 padding 就会错位。
    if (!m_card) return;
    m_card->adjustSize();
    int total = m_card->sizeHint().height() + kOuterMargin * 2;

    // 🔴 第二轮：整窗超出屏幕可用高度时，超出量**只能从表单区扣**。
    //    固定比例（kFormHeightRatio）单独用不够 —— 品牌头 / 标题 / 页签 / 页脚
    //    这些不参与缩放的外框在 768 高的屏上约占 350px，注册页按比例算出来的
    //    表单高度加上去就是 800px，底部按钮会被顶出屏幕外（实测）。
    //    留 kScreenMargin 的余量（C# 版是 area.Height - 20）：贴满屏幕时窗口
    //    既没有拖动余地，任务栏一出现就又会被压一次。
    const int avail = availableHeight() - kScreenMargin;
    if (total > avail) {
        const int shrunk = qMax(kFormMinHeight, formH - (total - avail));
        if (shrunk != formH) {
            m_formScroll->setFixedHeight(shrunk);
            m_card->adjustSize();
            total = m_card->sizeHint().height() + kOuterMargin * 2;
        }
    }
    resize(kWindowWidth, total);
}

void LoginDialog::refreshServerLabel()
{
    if (!m_serverLabel) return;
    m_serverLabel->setText(QStringLiteral("服务器：%1").arg(kc::ClientConfig::ServerUrl()));
    m_serverLabel->setToolTip(kc::ClientConfig::ServerUrl());
}

bool LoginDialog::writeServerUrl(const QString& url)
{
    // 走 ClientConfig::Accept（归一化 + 主机白名单），**不是**单纯拼一下字符串：
    // 否则「输入框里写 https://evil.example.com」会显示保存成功，但下次读取
    // 在白名单那一关被丢掉、静默回落内置地址 —— 用户看到的是「改了没生效」。
    const QString accepted = url.trimmed().isEmpty()
                                 ? kc::ClientConfig::Accept(kc::ClientConfig::DefaultServerUrl())
                                 : kc::ClientConfig::Accept(url);
    if (accepted.isEmpty()) return false;

    // 写用户级配置（%LOCALAPPDATA%\KunClientState\KunClient.config.json）。
    // 为什么不写 exe 同目录：打包目录要干净，装在 Program Files 下也没有写权限。
    const QString path = kc::ClientConfig::UserConfigFilePath();
    QJsonObject obj;
    // 保留文件里已有的其它字段（用户可能手工加过东西）。
    {
        QFile existing(path);
        if (existing.open(QIODevice::ReadOnly)) {
            const QJsonDocument doc = QJsonDocument::fromJson(existing.readAll());
            if (doc.isObject()) obj = doc.object();
        }
    }
    if (obj.isEmpty()) {
        obj.insert(QStringLiteral("_说明"),
                   QStringLiteral("KunClient 用户级软配置：登录框「服务器设置」修改后的地址写在这里，"
                                  "优先级高于程序内嵌的默认值。删除本文件即恢复默认地址。"));
    }
    obj.insert(QStringLiteral("serverUrl"), accepted);

    const QString dir = QFileInfo(path).absolutePath();
    if (!dir.isEmpty()) QDir().mkpath(dir);

    QFile out(path);
    if (!out.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        // 只读目录等场景：写不进去就是「本次也没生效」（ClientConfig 每次都现读文件），
        // 所以必须报失败，不能假装成功。
        return false;
    }
    out.write(QJsonDocument(obj).toJson(QJsonDocument::Indented));
    out.close();

    refreshServerLabel();
    emit serverUrlChanged(accepted);
    return true;
}

// ── 偏好 / 时钟 ─────────────────────────────────────────────────────────────

void LoginDialog::loadUiState()
{
    QSettings settings;

    // 用户名回填：只是「上次是谁」，不是凭据。
    const QString last = settings.value(QString::fromLatin1(kKeyLastUser)).toString();
    if (m_username && !last.isEmpty()) m_username->setText(last);
    if (m_regUsername && !last.isEmpty()) m_regUsername->setText(last);

    // 🔴 密码**永不回填**。老版本 C# 曾把明文密码写进 login.dat，
    //    收紧存储后也刻意不回填 —— 否则「历史遗留的密码」会在界面上复活。
    if (m_remember)
        m_remember->setChecked(settings.value(QString::fromLatin1(kKeyRemember), false).toBool());
    if (m_autoLogin)
        m_autoLogin->setChecked(settings.value(QString::fromLatin1(kKeyAutoLogin), false).toBool());
    syncRememberEnabled();
}

void LoginDialog::saveUiState()
{
    QSettings settings;
    settings.setValue(QString::fromLatin1(kKeyRemember), rememberChecked());
    settings.setValue(QString::fromLatin1(kKeyAutoLogin), autoLoginChecked());
    if (!m_lastUsername.isEmpty()) {
        settings.setValue(QString::fromLatin1(kKeyLastUser), m_lastUsername);
    }
}

void LoginDialog::startFooterClock()
{
    updateFooter();
    if (!m_clock) {
        m_clock = new QTimer(this);
        m_clock->setInterval(1000);
        connect(m_clock, &QTimer::timeout, this, [this] { updateFooter(); });
    }
    m_clock->start();
}

void LoginDialog::stopFooterClock()
{
    if (m_clock) m_clock->stop();
}

void LoginDialog::updateFooter()
{
    if (!m_footer) return;
    // 文案对齐 C# UpdateFooter：Ver:x.y.z · by 小坤ovo · HH:mm:ss
    m_footer->setText(QStringLiteral("Ver:%1 · by 小坤ovo · %2")
                          .arg(QString::fromLatin1(kc::kVersionString),
                               QDateTime::currentDateTime().toString(QStringLiteral("HH:mm:ss"))));
}

// ── 验证码倒计时 ────────────────────────────────────────────────────────────

void LoginDialog::startSendCodeCountdown(QPushButton* button, int seconds)
{
    if (!button || seconds <= 0) return;

    // 同一时刻只允许一个在跑：先撤掉上一个（用户在两个页签之间来回点时会撞上）。
    stopSendCodeCountdown();

    m_codeButton = button;
    m_codeButtonText = button->text();
    m_codeRemaining = seconds;
    button->setEnabled(false);
    button->setText(QStringLiteral("%1s").arg(m_codeRemaining));

    if (!m_codeTimer) {
        m_codeTimer = new QTimer(this);
        m_codeTimer->setInterval(1000);
        connect(m_codeTimer, &QTimer::timeout, this, [this] { tickSendCodeCountdown(); });
    }
    m_codeTimer->start();
}

void LoginDialog::tickSendCodeCountdown()
{
    if (!m_codeButton) {
        stopSendCodeCountdown();
        return;
    }
    --m_codeRemaining;
    if (m_codeRemaining <= 0) {
        stopSendCodeCountdown();
        return;
    }
    m_codeButton->setText(QStringLiteral("%1s").arg(m_codeRemaining));
}

void LoginDialog::stopSendCodeCountdown()
{
    if (m_codeTimer) m_codeTimer->stop();
    if (m_codeButton) {
        // 还原文案 + 重新可点。忙碌态下不要解禁（登录请求还没回来）。
        m_codeButton->setText(m_codeButtonText.isEmpty() ? QStringLiteral("发送验证码")
                                                         : m_codeButtonText);
        m_codeButton->setEnabled(!m_busy);
    }
    m_codeButton = nullptr;
    m_codeButtonText.clear();
    m_codeRemaining = 0;
}

// ── 事件 ────────────────────────────────────────────────────────────────────

void LoginDialog::showEvent(QShowEvent* event)
{
    // 🔴 必须先调基类：AnimatedDialog::showEvent 负责
    //    停旧动画 / m_inPlayed=false / m_closing=false / windowOpacity=1 / 播入场。
    //    漏了这一步，弹窗第二次打开会整窗全透明（项目踩过的坑）。
    AnimatedDialog::showEvent(event);

    // 每次打开都复位本类自己的状态：上一次的报错、忙碌态、倒计时不能带过来。
    setBusy(false);
    clearStatus();
    stopSendCodeCountdown();
    if (m_serverEditor) m_serverEditor->hide();
    refreshServerLabel();

    // 打开时把窗口摆到屏幕正中。放在 showEvent 而不是构造函数里：
    // 构造时窗口还没上屏，QScreen 拿到的可用区不一定是用户当前那块屏。
    centerOnScreen(this, parentWidget());

    startFooterClock();
    relayout();
    focusFirstEmpty();
}

void LoginDialog::hideEvent(QHideEvent* event)
{
    // 关窗后定时器继续 Tick 就是白烧 CPU（C# 版专门补过这一步）。
    stopFooterClock();
    stopSendCodeCountdown();
    AnimatedDialog::hideEvent(event);
}

void LoginDialog::keyPressEvent(QKeyEvent* event)
{
    // 回车 = 提交当前页签（C# Window_KeyDown）。
    // 输入框自己已经接了 returnPressed 并消费掉事件，所以这里只兜住
    // 「焦点不在输入框上」的那条路（例如刚打开、或点了页签之后）。
    if (event->key() == Qt::Key_Return || event->key() == Qt::Key_Enter) {
        event->accept();
        submit();
        return;
    }
    AnimatedDialog::keyPressEvent(event);
}

void LoginDialog::mousePressEvent(QMouseEvent* event)
{
    // 无边框窗：按住空白处拖窗口（与 WelcomeDialog / 主窗口顶栏同一套原生 startSystemMove）。
    if (event->button() == Qt::LeftButton && windowHandle()) {
        windowHandle()->startSystemMove();
        event->accept();
        return;
    }
    AnimatedDialog::mousePressEvent(event);
}

// ── 访问器 ──────────────────────────────────────────────────────────────────

QString LoginDialog::username() const
{
    if (m_mode == Mode::Register) {
        return m_regUsername ? m_regUsername->text().trimmed() : QString();
    }
    return m_username ? m_username->text().trimmed() : QString();
}

bool LoginDialog::rememberChecked() const
{
    return m_remember && m_remember->isChecked();
}

bool LoginDialog::autoLoginChecked() const
{
    return m_autoLogin && m_autoLogin->isEnabled() && m_autoLogin->isChecked();
}

int LoginDialog::legalVersion()
{
    // 单一真源转发：不在这里再抄一个数字 —— 抄了就是第五份拷贝，
    // 条款一改必然有一份漏掉（项目已经因为「四处版本号漂移」踩过）。
    return DisclaimerDialog::LegalVersion;
}

} // namespace kc::ui
