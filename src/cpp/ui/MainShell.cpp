#include "ui/MainShell.h"

#include "kc/auth/AuthSession.h"
#include "kc/billing/SubscriptionGate.h"
#include "kc/billing/SubscriptionService.h"
#include "kc/config/AppSettings.h"
#include "kc/diag/FlashHistory.h"
#include "kc/version.h"
#include "ui/ShellStatus.h"
#include "ui/dialogs/GlassDialog.h"
#include "ui/dialogs/SubscriptionUpsellDialog.h"
#include "ui/pages/AboutPage.h"
#include "ui/pages/AndroidToolsPage.h"
#include "ui/pages/AppManagerPage.h"
#include "ui/pages/BasePage.h"
#include "ui/pages/BatchFlashPage.h"
#include "ui/pages/CloudDriverPage.h"
#include "ui/pages/CommandConsolePage.h"
#include "ui/pages/DeviceHomePage.h"
#include "ui/pages/EdlFlashPage.h"
#include "ui/pages/FastbootFlashPage.h"
#include "ui/pages/FileTransferPage.h"
#include "ui/pages/MtkFlashPage.h"
#include "ui/pages/OnePlusFlashPage.h"
#include "ui/pages/PayloadPage.h"
#include "ui/pages/ScreenMirrorPage.h"
#include "ui/pages/SettingsPage.h"
#include "ui/dialogs/SubscriptionDialog.h"
#include "ui/pages/VisualFlashPage.h"
#include "ui/pages/XiaomiFastbootPage.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/AppIcons.h"
#include "ui/widgets/NotificationBar.h"
#include "ui/widgets/PetWidget.h"
#include "ui/widgets/ToolProgressBar.h"
#include "ui/widgets/UiKit.h"

#include <QAbstractButton>
#include <QApplication>
#include <QButtonGroup>
#include <QDateTime>
#include <QEvent>
#include <QFrame>
#include <QHBoxLayout>
#include <QIcon>
#include <QLabel>
#include <QLineEdit>
#include <QListWidget>
#include <QMouseEvent>
#include <QPainter>
#include <QPixmap>
#include <QPushButton>
#include <QScrollArea>
#include <QSettings>
#include <QShortcut>
#include <QFontMetrics>
#include <QSizePolicy>
#include <QStackedWidget>
#include <QStyle>
#include <QTimer>
#include <QToolButton>
#include <QVBoxLayout>

namespace kc::ui {

MainShell* MainShell::s_instance = nullptr;

namespace {

QIcon navIcon(AppIcon icon, const QColor& color)
{
    return QIcon(appIconPixmap(icon, color, 18));
}

QColor navIconColor(bool active)
{
    return active ? ThemeManager::instance().color(ColorToken::AccentText2)
                  : ThemeManager::instance().color(ColorToken::TextFaint);
}

/// 侧栏导航项：图标 + 文字，选中态是强调色淡底药丸（见 app.qss #navItem）。
class NavButton final : public QToolButton {
public:
    explicit NavButton(const QString& text, QWidget* parent = nullptr) : QToolButton(parent)
    {
        setText(text);
        setToolButtonStyle(Qt::ToolButtonTextBesideIcon);
        setCheckable(true);
        setCursor(Qt::PointingHandCursor);
        setSizePolicy(QSizePolicy::Expanding, QSizePolicy::Fixed);
        setFixedHeight(34);
        setIconSize(QSize(18, 18));
        setObjectName(QStringLiteral("navItem"));
    }
};

QFrame* vline(const char* objectName)
{
    auto* f = new QFrame;
    f->setObjectName(QString::fromLatin1(objectName));
    f->setFixedWidth(1);
    f->setFixedHeight(14);
    return f;
}

/// 状态栏一组：「键」小字 + 「值」正文。三组（设备 / 任务 / 传输）之间才画线。
QLabel* statusKey(const QString& text)
{
    auto* l = new QLabel(text);
    l->setObjectName(QStringLiteral("statusKey"));
    return l;
}

QLabel* statusValue(const QString& text, const char* personality = nullptr)
{
    auto* l = new QLabel(text);
    l->setObjectName(personality ? QString::fromLatin1(personality)
                                 : QStringLiteral("statusValue"));
    return l;
}

} // namespace

MainShell::MainShell(QWidget* parent) : QMainWindow(parent)
{
    s_instance = this;
    setWindowTitle(QStringLiteral("KunClient by小坤ovo"));
    resize(1280, 820);
    // 🔴 最小窗口不是随便定的：240 导航 + 2×28 页边距 + 各页最小内容宽。
    //    以前定 1024×680，而 EDL / MTK 这类双栏页的最小内容宽就有 1000+，
    //    于是「窗口能拖到的最小尺寸」以下全是裁切与横向滚动条 —— 用户看到的是
    //    「右侧按钮少一半」，而不是「窗口太小」。宁可把窗口卡大一点。
    setMinimumSize(1152, 740);

    buildUi();
    registerPages();

    // 主题：**跟随 main.cpp 已经定好的值**，这里不再重读 QSettings。
    //
    // 🔴 旧实现这里用 st.value("appearance/darkTheme") 覆盖了一次，结果
    //    `KunClient.exe --dark` 被持久化的浅色设置盖回去 —— 探针/截图脚本
    //    永远只能出浅色图，深色主题的问题（缺 CSS、低对比）一直没被人看见。
    //    main.cpp 的优先级是「CLI 参数 > 持久化设置」，ThemeManager 里已经是
    //    最终结果，这里只需跟随；同时不落盘（避免把命令行覆盖写进用户设置）。
    m_darkTheme = ThemeManager::instance().isDark();
    if (ThemeManager::instance().isRainbow()) {
        // 彩虹隐藏主题：main.cpp 已经按 Rainbow 令牌 apply 过了。这里若再走
        // applyThemeInternal → setDark(true)，会把彩虹直接盖回深色（setDark
        // 是浅/深二态入口）。只补图标与导航色，不动主题、不落盘。
        refreshNavIcons();
        if (m_themeToggle) {
            m_themeToggle->setText(QStringLiteral("☀"));
            m_themeToggle->setToolTip(QStringLiteral("彩虹主题（隐藏）——点一下回到浅色"));
        }
    } else {
        applyThemeInternal(m_darkTheme, /*persist=*/false);
    }
    // 彩蛋改主题（AboutPage 连点版本号 7 次 → 彩虹）不经过 applyThemeInternal，
    // 这里跟一拍：顶栏主题钮图标 + 导航图标颜色不至于停留在旧主题。
    connect(&ThemeManager::instance(), &ThemeManager::themeChanged, this, [this](bool dark) {
        m_darkTheme = dark;
        if (m_themeToggle) {
            m_themeToggle->setText(dark ? QStringLiteral("☀") : QStringLiteral("☾"));
            m_themeToggle->setToolTip(dark ? QStringLiteral("切到浅色") : QStringLiteral("切到深色"));
        }
        refreshNavIcons();
    });

    connect(&ShellStatus::instance(), &ShellStatus::changed, this, [this] { syncShellStatus(); },
            Qt::QueuedConnection);
    syncShellStatus();

    // ── 订阅中心：顶栏胶囊 → 闸门轮询 ─────────────────────────────────────
    // SubscriptionService 的启动由 main.cpp 在 AuthSession::restore() 之后完成
    // （见 docs/subscription-system.md 5.1）；外壳只订阅信号 + 读快照，不重复 start()。
    auto& subscription = kc::billing::SubscriptionService::instance();
    connect(&subscription, &kc::billing::SubscriptionService::stateChanged, this,
            [this] { refreshSubChip(); });
    connect(&subscription, &kc::billing::SubscriptionService::loginRequired, this, [this] {
        // token 失效：胶囊与页面统一回到「未登录」态，由用户从设置/订阅页重新登录。
        refreshSubChip();
    });
    refreshSubChip();

    // 右下角剩余时间每秒重算：天数不会天天变，但「最后一天」要能看到小时/分钟在走，
    // 而且跨过到期点必须立刻切成「已过期」——否则用户会以为还能用。
    m_subTick = new QTimer(this);
    m_subTick->setInterval(1000);
    connect(m_subTick, &QTimer::timeout, this, [this] {
        // 只在有明确到期时间时才需要每秒刷（未登录/作者/未订阅都是静态文案）。
        const auto ent = kc::billing::SubscriptionService::instance().entitlement();
        if (ent.periodEndMs > 0) refreshSubChip();
    });
    m_subTick->start();

    // 闸门轮询：250ms 取一次「刚才被拦了什么」，2 秒防抖后弹订阅引导。
    m_blockedPoll = new QTimer(this);
    m_blockedPoll->setInterval(250);
    connect(m_blockedPoll, &QTimer::timeout, this, &MainShell::pollBlockedNotices);
    m_blockedPoll->start();

    m_upsellDebounce = new QTimer(this);
    m_upsellDebounce->setSingleShot(true);
    m_upsellDebounce->setInterval(2000);
    connect(m_upsellDebounce, &QTimer::timeout, this, &MainShell::showUpsell);

    // 默认落在第一页（组顺序里排最前的那组）。
    if (!m_pages.isEmpty()) showPage(0);

    // 品牌签名：窗口标题 + 顶栏品牌旁（KunClient by小坤ovo [· 签名]）。
    // 启动时 main.cpp 已完成 restore()，这里直接读一次即可。
    refreshBrandSignature();

    // Ctrl+K 命令面板：22 页全塞进侧栏之后，「找页」比「点页」快得多。
    auto* paletteShortcut = new QShortcut(QKeySequence(QStringLiteral("Ctrl+K")), this);
    connect(paletteShortcut, &QShortcut::activated, this, [this] { openCommandPalette(); });
}

MainShell::~MainShell()
{
    if (s_instance == this) s_instance = nullptr;
}

// ─────────────────────────────────────────────────────────────────────────────
//  界面骨架
// ─────────────────────────────────────────────────────────────────────────────
void MainShell::buildUi()
{
    auto* central = new QWidget(this);
    central->setObjectName(QStringLiteral("shellRoot"));
    auto* root = new QVBoxLayout(central);
    root->setContentsMargins(0, 0, 0, 0);
    root->setSpacing(0);

    m_topBar = qobject_cast<QFrame*>(buildTopBar());
    root->addWidget(m_topBar);

    auto* body = new QWidget(central);
    body->setObjectName(QStringLiteral("shellBody"));
    auto* bodyLay = new QHBoxLayout(body);
    bodyLay->setContentsMargins(0, 0, 0, 0);
    bodyLay->setSpacing(0);

    m_navPane = buildNavPane();
    bodyLay->addWidget(m_navPane);

    // 内容列 = 页面栈。
    auto* content = new QWidget(body);
    content->setObjectName(QStringLiteral("contentArea"));
    auto* contentLay = new QVBoxLayout(content);
    contentLay->setContentsMargins(0, 0, 0, 0);
    contentLay->setSpacing(0);

    m_stack = new QStackedWidget(content);
    m_stack->setObjectName(QStringLiteral("pageStack"));
    contentLay->addWidget(m_stack, 1);

    bodyLay->addWidget(content, 1);

    // ── 软更新提示条（2026-11-17）─────────────────────────────
    //  启动时若发现新版本（非强制更新），从这里滑出一条轻量提示；
    //  点击右侧「前往」可直接打开「关于」页查看 / 升级。
    m_softUpdateBar = new kc::ui::NotificationBar(central, kc::ui::NotifyLevel::Info);
    m_softUpdateBar->setObjectName(QStringLiteral("softUpdateBar"));
    root->addWidget(m_softUpdateBar);

    root->addWidget(body, 1);
    m_statusBar = qobject_cast<QFrame*>(buildStatusBar());
    root->addWidget(m_statusBar);

    setCentralWidget(central);
}

QWidget* MainShell::buildTopBar()
{
    auto* bar = new QFrame(this);
    bar->setObjectName(QStringLiteral("shellTopBar"));
    bar->setFixedHeight(54);

    auto* lay = new QHBoxLayout(bar);
    lay->setContentsMargins(16, 0, 16, 0);
    lay->setSpacing(10);

    // 品牌：KunClient by小坤ovo —— 控制台个性签名（登录响应下发，落盘缓存，
    // 离线可见最后一次签名）跟在后面，见 refreshBrandSignature()。
    m_brandName = new QLabel(QStringLiteral("KunClient by小坤ovo"), bar);
    m_brandName->setObjectName(QStringLiteral("navBrand"));
    lay->addWidget(m_brandName);

    m_brandVersion = new QLabel(QString::fromLatin1(kc::kVersionString), bar);
    m_brandVersion->setObjectName(QStringLiteral("navBrandVersion"));
    lay->addWidget(m_brandVersion);

    m_brandSignature = new QLabel(bar);
    m_brandSignature->setObjectName(QStringLiteral("navBrandSignature"));
    m_brandSignature->setVisible(false);   // 无签名不占位
    lay->addWidget(m_brandSignature);

    // 面包屑：分组 / 页名 —— 工具型界面要能一眼看出「我在哪」。
    lay->addSpacing(8);
    m_breadcrumb = new QLabel(bar);
    m_breadcrumb->setObjectName(QStringLiteral("shellCrumb"));
    lay->addWidget(m_breadcrumb);

    lay->addStretch(1);

    // 设备胶囊：模式 + 序列号 + 连接态。点它跳设备主页。
    m_deviceChip = new QFrame(bar);
    m_deviceChip->setObjectName(QStringLiteral("deviceChip"));
    m_deviceChip->setCursor(Qt::PointingHandCursor);
    m_deviceChip->setFixedHeight(30);
    {
        auto* chip = new QHBoxLayout(m_deviceChip);
        chip->setContentsMargins(10, 0, 11, 0);
        chip->setSpacing(8);
        m_chipMode = new QLabel(QStringLiteral("未连接"), m_deviceChip);
        m_chipMode->setObjectName(QStringLiteral("deviceChipMode"));
        m_chipState = new StatusPill(QString(), Tone::Idle, m_deviceChip);
        m_chipId = new QLabel(QStringLiteral("-"), m_deviceChip);
        m_chipId->setObjectName(QStringLiteral("deviceChipId"));
        chip->addWidget(m_chipMode);
        chip->addWidget(m_chipState);
        chip->addWidget(vline("deviceChipSep"));
        chip->addWidget(m_chipId);
    }
    lay->addWidget(m_deviceChip);

    // 命令面板入口
    m_paletteButton = new QPushButton(QStringLiteral("⌘K"), bar);
    m_paletteButton->setObjectName(QStringLiteral("navCollapseBtn"));
    m_paletteButton->setToolTip(QStringLiteral("搜索页面（Ctrl+K）"));
    m_paletteButton->setCursor(Qt::PointingHandCursor);
    m_paletteButton->setFixedHeight(28);
    connect(m_paletteButton, &QPushButton::clicked, this, &MainShell::openCommandPalette);
    lay->addWidget(m_paletteButton);

    m_themeToggle = new QPushButton(bar);
    m_themeToggle->setObjectName(QStringLiteral("navCollapseBtn"));
    m_themeToggle->setCursor(Qt::PointingHandCursor);
    m_themeToggle->setFixedHeight(28);
    connect(m_themeToggle, &QPushButton::clicked, this, [this] {
        applyTheme(!m_darkTheme);
    });
    lay->addWidget(m_themeToggle);

    return bar;
}

QWidget* MainShell::buildNavPane()
{
    auto* pane = new QFrame(this);
    pane->setObjectName(QStringLiteral("navPane"));
    pane->setFixedWidth(240);

    auto* lay = new QVBoxLayout(pane);
    lay->setContentsMargins(10, 10, 10, 10);
    lay->setSpacing(4);

    m_navScroll = new QScrollArea(pane);
    m_navScroll->setObjectName(QStringLiteral("navScroll"));
    m_navScroll->setWidgetResizable(true);
    m_navScroll->setFrameShape(QFrame::NoFrame);
    m_navScroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    m_navBody = new QWidget(m_navScroll);
    m_navBody->setObjectName(QStringLiteral("navBody"));
    new QVBoxLayout(m_navBody);
    m_navBody->layout()->setContentsMargins(0, 0, 0, 0);
    m_navBody->layout()->setSpacing(2);
    m_navScroll->setWidget(m_navBody);
    lay->addWidget(m_navScroll, 1);

    m_navGroup = new QButtonGroup(this);
    m_navGroup->setExclusive(true);

    m_navCollapseBtn = new QPushButton(QStringLiteral("«  收起"), pane);
    m_navCollapseBtn->setObjectName(QStringLiteral("navCollapseBtn"));
    m_navCollapseBtn->setCursor(Qt::PointingHandCursor);
    m_navCollapseBtn->setFixedHeight(30);
    connect(m_navCollapseBtn, &QPushButton::clicked, this, [this] {
        setNavCollapsed(!m_navCollapsed);
    });
    lay->addWidget(m_navCollapseBtn);

    return pane;
}

QWidget* MainShell::buildStatusBar()
{
    auto* bar = new QFrame(this);
    bar->setObjectName(QStringLiteral("shellStatusBar"));
    auto* v = new QVBoxLayout(bar);
    v->setContentsMargins(0, 0, 0, 0);
    v->setSpacing(0);

    // ── 进度行（忙时才出现；空闲时完全收起，不留一条 0% 的空槽）───────────
    m_progressRow = new QFrame(bar);
    m_progressRow->setObjectName(QStringLiteral("statusProgressRow"));
    auto* pr = new QHBoxLayout(m_progressRow);
    pr->setContentsMargins(16, 6, 16, 2);
    pr->setSpacing(8);
    m_barTotal = new ToolProgressBar(m_progressRow);
    m_barTotal->setObjectName(QStringLiteral("statusBarTotal"));
    m_barTotal->setFixedHeight(14);
    m_barPart = new ToolProgressBar(m_progressRow);
    m_barPart->setObjectName(QStringLiteral("statusBarPart"));
    m_barPart->setFixedHeight(14);
    pr->addWidget(statusKey(QStringLiteral("总进度")));
    pr->addWidget(m_barTotal, 3);
    pr->addWidget(statusKey(QStringLiteral("分区")));
    pr->addWidget(m_barPart, 2);
    v->addWidget(m_progressRow);
    m_progressRow->setVisible(false);

    // ── 读数行：三组。组内「键 值」靠留白，组间一条线 —— 不再每格都画竖线 ──
    auto* row = new QFrame(bar);
    row->setObjectName(QStringLiteral("statusInfoRow"));
    auto* h = new QHBoxLayout(row);
    h->setContentsMargins(16, 6, 16, 7);
    h->setSpacing(10);

    m_statusDevice = statusValue(QStringLiteral("-"), "statusMono");
    m_statusLink = statusValue(QStringLiteral("等待连接"));
    m_statusMode = statusValue(QStringLiteral("-"));
    m_statusProtocol = statusValue(QStringLiteral("正常"));
    m_statusTask = statusValue(QStringLiteral("-"));
    m_statusPartition = statusValue(QStringLiteral("-"));
    m_statusSpeed = statusValue(QStringLiteral("-"), "statusMono");
    m_statusTotal = statusValue(QStringLiteral("-"), "statusMono");
    m_statusPercent = statusValue(QStringLiteral("0%"), "statusMono");

    // 组① 设备
    h->addWidget(statusKey(QStringLiteral("设备")));
    h->addWidget(m_statusDevice);
    h->addWidget(statusKey(QStringLiteral("模式")));
    h->addWidget(m_statusMode);
    h->addWidget(m_statusLink);
    h->addWidget(vline("statusGroupSep"));

    // 组② 任务（占剩余宽度，长分区名靠 elide 收）
    h->addWidget(statusKey(QStringLiteral("任务")));
    h->addWidget(m_statusTask, 1);
    h->addWidget(m_statusPartition);
    h->addWidget(vline("statusGroupSep"));

    // 组③ 传输
    h->addWidget(m_statusSpeed);
    h->addWidget(m_statusTotal);
    h->addWidget(m_statusPercent);

    // ── 组④ 订阅（右下角，常驻 + 实时更新）──────────────────────────────
    //  2026-11 用户要求：删掉订阅页，把「剩余时间」放到右下角。
    //  所以这块读数是状态栏最右端固定的一项，文字由 refreshSubChip 每秒重算。
    //  仍然可点：续费 / 兑换 / 换套餐需要入口，点它弹 SubscriptionDialog。
    h->addWidget(vline("statusGroupSep"));
    m_subChip = new QFrame(row);
    m_subChip->setObjectName(QStringLiteral("subChip"));
    m_subChip->setCursor(Qt::PointingHandCursor);
    {
        auto* chip = new QHBoxLayout(m_subChip);
        chip->setContentsMargins(6, 0, 6, 0);
        chip->setSpacing(6);
        m_subChipState = new StatusPill(QString(), Tone::Idle, m_subChip);
        m_subChipText = new QLabel(m_subChip);
        m_subChipText->setObjectName(QStringLiteral("subChipText"));
        chip->addWidget(m_subChipState);
        chip->addWidget(m_subChipText);
    }
    m_subChip->installEventFilter(this);
    h->addWidget(m_subChip);

    // ── 组⑤ 宠物「阿鲲」（2026-11-14）─────────────────────────────────
    //  纯自绘小团子：每次刷写成功长一口经验（+3），25 经验一级。
    //  开关在设置页「彩蛋」卡；关了就 setVisible(false)，整格收起不占布局。
    h->addWidget(vline("statusGroupSep"));
    m_pet = new PetWidget(row);
    h->addWidget(m_pet);

    v->addWidget(row);
    return bar;
}

// ─────────────────────────────────────────────────────────────────────────────
//  导航
// ─────────────────────────────────────────────────────────────────────────────
void MainShell::addNavSection(QVBoxLayout* lay, const QString& label)
{
    auto* l = new QLabel(label, m_navBody);
    l->setObjectName(QStringLiteral("navSection"));
    lay->addSpacing(10);
    lay->addWidget(l);
    m_navGroupLabels.insert(label, label);
}

QToolButton* MainShell::addNavItem(QVBoxLayout* lay, const QString& key,
                                   const QString& title, int pageIndex)
{
    auto* btn = new NavButton(title, m_navBody);
    btn->setProperty("navKey", key);
    btn->setProperty("pageIndex", pageIndex);
    btn->setToolTip(title);
    // 按分组/key 选图标（与 appIconForKey 同一张表，不再另抄一份）。
    const AppIcon ic = appIconForKey(key);
    btn->setIcon(navIcon(ic, navIconColor(false)));
    btn->setProperty("navIcon", static_cast<int>(ic));
    // 激活时图标同步换成强调色，避免「蓝底 + 灰图标」的割裂感。
    connect(btn, &QToolButton::toggled, btn, [btn, ic](bool active) {
        btn->setIcon(navIcon(ic, navIconColor(active)));
    });
    connect(btn, &QToolButton::clicked, this, [this, pageIndex] { showPage(pageIndex); });
    m_navGroup->addButton(btn);
    lay->addWidget(btn);
    return btn;
}

void MainShell::refreshNavIcons()
{
    if (!m_navGroup) return;
    for (QAbstractButton* btn : m_navGroup->buttons()) {
        const QVariant raw = btn->property("navIcon");
        if (!raw.isValid()) continue;
        const auto ic = static_cast<AppIcon>(raw.toInt());
        btn->setIcon(navIcon(ic, navIconColor(btn->isChecked())));
    }
}

void MainShell::setNavCollapsed(bool collapsed)
{
    m_navCollapsed = collapsed;
    if (!m_navPane) return;
    m_navPane->setFixedWidth(collapsed ? 64 : 240);
    if (m_navCollapseBtn) m_navCollapseBtn->setText(collapsed ? QStringLiteral("»")
                                                              : QStringLiteral("«  收起"));
    // 折叠态：只留图标，隐藏文字与分组标题（tooltip 顶替文字）。
    for (auto* btn : m_navGroup->buttons()) {
        auto* tb = qobject_cast<QToolButton*>(btn);
        if (!tb) continue;
        tb->setToolButtonStyle(collapsed ? Qt::ToolButtonIconOnly
                                         : Qt::ToolButtonTextBesideIcon);
    }
    const auto sections = m_navBody->findChildren<QLabel*>(QStringLiteral("navSection"));
    for (QLabel* label : sections) label->setVisible(!collapsed);
}

QString MainShell::groupDisplayName(const QString& group) const
{
    if (group == QLatin1String("overview")) return QStringLiteral("概览");
    if (group == QLatin1String("flash")) return QStringLiteral("刷机");
    if (group == QLatin1String("device")) return QStringLiteral("设备");
    if (group == QLatin1String("tools")) return QStringLiteral("工具");
    if (group == QLatin1String("cloud")) return QStringLiteral("工具");
    if (group == QLatin1String("advanced")) return QStringLiteral("工具");
    if (group == QLatin1String("settings")) return QStringLiteral("系统");
    return group;
}

// ─────────────────────────────────────────────────────────────────────────────
//  页面注册
// ─────────────────────────────────────────────────────────────────────────────
void MainShell::addPage(const QString& key, const QString& title, const QString& group,
                        BasePage* page, bool hidden, const QString& subtitle)
{
    if (!page) return;
    page->setTitle(title);
    page->setSubtitle(subtitle);
    m_stack->addWidget(page);
    connect(page, &BasePage::shellStatusChanged, this,
            [](const QString& device, const QString& mode, const QString& hint) {
                ShellStatus::setDevice(device, mode, hint);
            });
    m_pages.push_back(PageEntry{key, title, subtitle, group, page, hidden});
}

void MainShell::registerPages()
{
    // 分组顺序 = 导航顺序 = 用户上手路径：先看概览，再刷机，再设备/工具/系统。
    // 每个页面都带一句副标题 —— 页面头没有说明文字的话，用户只能靠猜。

    // ── 概览组 ─────────────────────────────────────────────────────────────
    {
        auto* home = new DeviceHomePage(this);
        connect(home, &DeviceHomePage::navigationRequested, this, &MainShell::navigateTo);
        addPage(QStringLiteral("DeviceHome"), QStringLiteral("设备主页"), QStringLiteral("overview"),
                home, false, QStringLiteral("连接状态、快捷入口与运行日志"));
    }

    // ── 刷机组 ─────────────────────────────────────────────────────────────
    addPage(QStringLiteral("EdlFlash"), QStringLiteral("Qualcomm EDL"), QStringLiteral("flash"),
            new EdlFlashPage(this), false, QStringLiteral("9008 深刷：分区表读写、备份与整包写入"));
    {
        auto* fb = new FastbootFlashPage(this);
        connect(fb, &FastbootFlashPage::navigationRequested, this, &MainShell::navigateTo);
        addPage(QStringLiteral("FastbootFlash"), QStringLiteral("FASTBOOT"), QStringLiteral("flash"),
                fb, false, QStringLiteral("Bootloader 模式刷写：镜像匹配与可视进度"));
    }
    addPage(QStringLiteral("Payload"), QStringLiteral("Payload"), QStringLiteral("flash"),
            new PayloadPage(this), false, QStringLiteral("payload.bin 解析、提取与直刷"));
    addPage(QStringLiteral("OnePlusFlash"), QStringLiteral("欧加线刷"), QStringLiteral("flash"),
            new OnePlusFlashPage(this), false, QStringLiteral("OPPO / 一加官方线刷包"));
    addPage(QStringLiteral("XiaomiFastboot"), QStringLiteral("小米线刷"), QStringLiteral("flash"),
            new XiaomiFastbootPage(this), false, QStringLiteral("官方 tgz 线刷包与 flash_all 脚本"));
    addPage(QStringLiteral("MtkFlash"), QStringLiteral("MTK"), QStringLiteral("flash"),
            new MtkFlashPage(this), false, QStringLiteral("BROM 握手、DA 直写与 scatter 分区表"));
    // 全部页面默认可见：不再按订阅 / 会员状态隐藏页面。
    addPage(QStringLiteral("VisualFlash"), QStringLiteral("可视刷写"), QStringLiteral("flash"),
            new VisualFlashPage(this), false, QStringLiteral("按分区逐项选择镜像后写入"));
    {
        auto* batch = new BatchFlashPage(this);
        m_batchFlashPage = batch;
        addPage(QStringLiteral("BatchFlash"), QStringLiteral("批量刷机"), QStringLiteral("flash"),
                batch, false, QStringLiteral("多台设备排队，一条流程跑完"));
    }

    // ── 设备组 ─────────────────────────────────────────────────────────────
    addPage(QStringLiteral("AndroidTools"), QStringLiteral("安卓工具"), QStringLiteral("device"),
            new AndroidToolsPage(this), false,
            QStringLiteral("Super 合并、OFP/OPS 解包、字库与 CDT"));
    addPage(QStringLiteral("ScreenMirror"), QStringLiteral("投屏"), QStringLiteral("device"),
            new ScreenMirrorPage(this), false, QStringLiteral("scrcpy 镜像与键鼠控制"));
    addPage(QStringLiteral("AppManager"), QStringLiteral("应用管理"), QStringLiteral("device"),
            new AppManagerPage(this), false, QStringLiteral("安装、卸载、导出与权限"));
    addPage(QStringLiteral("FileTransfer"), QStringLiteral("文件传输"), QStringLiteral("device"),
            new FileTransferPage(this), false, QStringLiteral("推拉文件与目录浏览"));

    // ── 工具组 ─────────────────────────────────────────────────────────────
    addPage(QStringLiteral("CommandConsole"), QStringLiteral("命令行"), QStringLiteral("tools"),
            new CommandConsolePage(this), false, QStringLiteral("adb / fastboot 命令直通"));
    addPage(QStringLiteral("CloudDriver"), QStringLiteral("云端驱动"), QStringLiteral("tools"),
            new CloudDriverPage(this), false, QStringLiteral("云端驱动库与本地缓存"));

    // ── 系统组 ─────────────────────────────────────────────────────────────
    // 订阅页已删除（2026-11 用户要求）：剩余时间常驻状态栏右下角，
    // 续费/兑换等操作改由点击那块读数弹出 SubscriptionDialog（见 openSubscriptionDialog）。
    m_settingsPage = new SettingsPage(this);
    addPage(QStringLiteral("Settings"), QStringLiteral("设置"), QStringLiteral("system"),
            m_settingsPage, false, QStringLiteral("外观、刷机行为与诊断"));
    addPage(QStringLiteral("About"), QStringLiteral("关于"), QStringLiteral("system"),
            new AboutPage(this), false, QStringLiteral("版本、开源信息与联系"));

    // ── 构建导航树 ─────────────────────────────────────────────────────────
    auto* lay = qobject_cast<QVBoxLayout*>(m_navBody->layout());
    if (!lay) return;
    const auto addGroup = [&](const QString& tag) {
        bool any = false;
        for (const auto& e : m_pages) if (!e.hidden && e.group == tag) { any = true; break; }
        if (!any) return;
        addNavSection(lay, groupDisplayName(tag));
        for (int i = 0; i < m_pages.size(); ++i) {
            const auto& e = m_pages[i];
            if (e.hidden || e.group != tag) continue;
            auto* btn = addNavItem(lay, e.key, e.title, i);
            m_navButtons.insert(e.key, btn);
        }
    };
    addGroup(QStringLiteral("overview"));
    addGroup(QStringLiteral("flash"));
    addGroup(QStringLiteral("device"));
    addGroup(QStringLiteral("tools"));
    addGroup(QStringLiteral("system"));
    lay->addStretch(1);
}

// ─────────────────────────────────────────────────────────────────────────────
//  页面切换 / 页面头
// ─────────────────────────────────────────────────────────────────────────────
void MainShell::navigateTo(const QString& key)
{
    if (key.isEmpty() || key.compare(QStringLiteral("console"), Qt::CaseInsensitive) == 0) {
        showConsole();
        return;
    }
    for (int i = 0; i < m_pages.size(); ++i) {
        if (m_pages[i].key.compare(key, Qt::CaseInsensitive) == 0) {
            showPage(i);
            return;
        }
    }
}

void MainShell::showConsole()
{
    // 新 UI 无独立控制台主屏：回到首个可见页。
    for (int i = 0; i < m_pages.size(); ++i) {
        if (!m_pages[i].hidden) { showPage(i); return; }
    }
}

void MainShell::setActiveTab(const QString& tab, bool navigate)
{
    if (!navigate) return;
    if (tab.isEmpty() || tab == QLatin1String("all")) { showConsole(); return; }
    for (int i = 0; i < m_pages.size(); ++i) {
        if (!m_pages[i].hidden && m_pages[i].group == tab) { showPage(i); return; }
    }
}

void MainShell::showPage(int pageIndex)
{
    if (pageIndex < 0 || pageIndex >= m_pages.size()) return;
    const int stackIndex = pageIndex;
    const int prev = m_stack->currentIndex();
    if (prev == stackIndex) {
        if (m_pages[pageIndex].page) m_pages[pageIndex].page->onActivated();
        refreshPageHeader();
        return;
    }
    if (prev >= 0 && prev < m_pages.size() && m_pages[prev].page)
        m_pages[prev].page->onDeactivated();
    m_stack->setCurrentIndex(stackIndex);
    if (m_pages[pageIndex].page) m_pages[pageIndex].page->onActivated();
    if (auto btn = m_navButtons.value(m_pages[pageIndex].key)) btn->setChecked(true);
    refreshPageHeader();
    refreshBreadcrumb();
}

void MainShell::refreshPageHeader()
{
    // 页头已按用户要求整体删除（连带页头主操作按钮）——此处保留空实现，
    // 维持 navigateTo() 等调用点不变；各页面的 contributeHeaderActions()
    // 也因此不再生效，但保留作为以后恢复页头时的现成挂点。
}

// ─────────────────────────────────────────────────────────────────────────────
//  品牌签名（2026-11-14）
// ─────────────────────────────────────────────────────────────────────────────
void MainShell::refreshBrandSignature()
{
    // 控制台「概览 → 个性签名」设置的签名随登录响应下发、落盘 login.dat，
    // 离线 / 服务器不可达时显示最后一次的缓存签名；没登录 / 没设置 → 只剩
    // "KunClient by小坤ovo"，不留 dangling 分隔符。
    const QString sig = kc::auth::AuthSession::instance().signature().trimmed();
    setWindowTitle(sig.isEmpty() ? QStringLiteral("KunClient by小坤ovo")
                                 : QStringLiteral("KunClient by小坤ovo · ") + sig);
    if (!m_brandSignature) return;
    if (sig.isEmpty()) {
        m_brandSignature->setText(QString());
        m_brandSignature->setToolTip(QString());
        m_brandSignature->setVisible(false);
        return;
    }
    // 最长显示 ~170px 后省略；完整签名挂 tooltip。
    m_brandSignature->setText(m_brandSignature->fontMetrics().elidedText(
        sig, Qt::ElideRight, 170));
    m_brandSignature->setToolTip(sig);
    m_brandSignature->setVisible(true);
}

void MainShell::refreshBreadcrumb()
{
    if (!m_breadcrumb) return;
    const int idx = m_stack ? m_stack->currentIndex() : -1;
    if (idx < 0 || idx >= m_pages.size()) return;
    const auto& entry = m_pages[idx];
    m_breadcrumb->setText(
        QStringLiteral("%1  /  %2").arg(groupDisplayName(entry.group), entry.title));
}

// ─────────────────────────────────────────────────────────────────────────────
//  主题
// ─────────────────────────────────────────────────────────────────────────────
void MainShell::applyTheme(bool dark)
{
    // 用户主动切换（设置页按钮 / 顶栏切换按钮）：落盘。
    applyThemeInternal(dark, /*persist=*/true);
}

void MainShell::applyThemeInternal(bool dark, bool persist)
{
    m_darkTheme = dark;
    ThemeManager::instance().setDark(dark);
    // 强调色跟随设置
    const QColor accent(kc::AppSettings::current().accentColor);
    if (accent.isValid()) ThemeManager::instance().setAccent(accent);
    if (qApp) ThemeManager::instance().apply(*qApp);
    refreshNavIcons();

    // 只有「用户真的点了切换」才落盘。构造期 / 探针路径不写，否则
    // `--dark` 截一次图就把用户的外观设置改成了深色。
    if (persist) {
        QSettings st(QStringLiteral("KunAwa"), QStringLiteral("KunClient"));
        st.setValue(QStringLiteral("appearance/darkTheme"), dark);
        // 用户显式选了浅/深 → 顺带把隐藏主题键覆盖掉，否则重启后
        // 启动路径看到 appearance/theme="rainbow" 会把用户的选择盖走。
        st.setValue(QStringLiteral("appearance/theme"),
                    dark ? QStringLiteral("dark") : QStringLiteral("light"));
    }
    if (m_themeToggle)
        m_themeToggle->setText(dark ? QStringLiteral("☀") : QStringLiteral("☾"));
    if (m_themeToggle) m_themeToggle->setToolTip(dark ? QStringLiteral("切到浅色")
                                                      : QStringLiteral("切到深色"));
}

// ─────────────────────────────────────────────────────────────────────────────
//  状态栏同步
// ─────────────────────────────────────────────────────────────────────────────
void MainShell::syncShellStatus()
{
    const auto snap = ShellStatus::instance().snapshot();

    if (m_statusDevice) m_statusDevice->setText(snap.device);
    if (m_statusMode) m_statusMode->setText(snap.mode);
    if (m_statusProtocol) m_statusProtocol->setText(snap.protocol);
    if (m_statusLink) {
        m_statusLink->setText(snap.link);
        m_statusLink->setProperty("tone", snap.linkState == QLatin1String("ok")      ? "ok"
                                          : snap.linkState == QLatin1String("failed") ? "danger"
                                                                                      : "idle");
        m_statusLink->style()->unpolish(m_statusLink);
        m_statusLink->style()->polish(m_statusLink);
    }
    if (m_statusTask) {
        const QString t = snap.elapsed.isEmpty() ? snap.task
                                                 : QStringLiteral("%1 · %2").arg(snap.task, snap.elapsed);
        m_statusTask->setText(t);
    }
    if (m_statusPartition) m_statusPartition->setText(snap.partition);
    if (m_statusSpeed) m_statusSpeed->setText(snap.speed.isEmpty() ? QStringLiteral("-") : snap.speed);
    if (m_statusTotal) m_statusTotal->setText(snap.totalSize.isEmpty() ? QStringLiteral("-")
                                                                      : snap.totalSize);
    if (m_statusPercent) m_statusPercent->setText(QStringLiteral("%1%").arg(qRound(snap.percent)));

    // 顶栏设备胶囊：模式 + 连接态 + 标识。比状态栏更醒目，是「一眼看设备」的入口。
    if (m_chipMode) {
        const bool idle = snap.linkState == QLatin1String("idle");
        m_chipMode->setText(idle ? QStringLiteral("未连接") : snap.mode);
    }
    if (m_chipId) m_chipId->setText(snap.device);
    if (m_chipState) {
        const bool ok = snap.linkState == QLatin1String("ok");
        const bool failed = snap.linkState == QLatin1String("failed");
        m_chipState->updateText(ok ? QStringLiteral("已连接")
                                   : failed ? QStringLiteral("异常") : QStringLiteral("待连接"));
        m_chipState->setTone(ok ? Tone::Ok : failed ? Tone::Danger : Tone::Idle);
    }

    const bool showBars = snap.busy;
    if (m_progressRow) m_progressRow->setVisible(showBars);
    if (m_barTotal) m_barTotal->setValue(snap.percent);
    if (m_barPart) {
        m_barPart->setVisible(showBars && snap.partitionVisible);
        m_barPart->setValue(snap.partitionPercent);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  订阅中心：顶栏胶囊 / 闸门轮询 / 引导
// ─────────────────────────────────────────────────────────────────────────────
void MainShell::refreshSubChip()
{
    if (!m_subChip || !m_subChipState || !m_subChipText) return;

    const bool loggedIn = kc::auth::AuthSession::instance().isLoggedIn();
    const auto entitlement = kc::billing::SubscriptionService::instance().entitlement();

    QString pill;
    QString text;
    Tone tone = Tone::Idle;

    // 用「有效当前时间」算剩余量：时钟回拨时不会倒着走（与闸门口径一致）。
    const qint64 nowMs = QDateTime::currentMSecsSinceEpoch();
    const qint64 effNow = entitlement.effectiveNowMs(nowMs);
    const qint64 leftMs = entitlement.periodEndMs > 0 ? entitlement.periodEndMs - effNow : -1;

    // 剩余量分档：>1 天说「天」，<1 天说「时:分」，已过期说「已过期」。
    // 为什么不统一到秒：状态栏只有几十像素宽，秒在跳动时像计时器一样抢注意力，
    // 而订阅到期是「天」级事件；最后一小时才精确到分钟是有意义的提醒。
    const auto remainingText = [leftMs]() -> QString {
        if (leftMs < 0) return QString();
        const qint64 totalMin = leftMs / 60000;
        if (totalMin <= 0) return QStringLiteral("不足 1 分钟");
        if (totalMin >= 24 * 60) {
            const qint64 days = totalMin / (24 * 60);
            return QStringLiteral("%1 天").arg(days);
        }
        const qint64 h = totalMin / 60;
        const qint64 m = totalMin % 60;
        return QStringLiteral("%1:%2").arg(h, 2, 10, QLatin1Char('0')).arg(m, 2, 10, QLatin1Char('0'));
    };

    if (!loggedIn) {
        pill = QStringLiteral("未登录");
        text = QStringLiteral("订阅 -");
        tone = Tone::Idle;
    } else if (entitlement.isStaff) {
        // 管理员 / 开发者：不受订阅限制，统一显示「免订阅」，不再显示倒计时。
        pill = QStringLiteral("免订阅");
        text = QStringLiteral("不受限");
        tone = Tone::Accent;
    } else if (!entitlement.enforced) {
        pill = QStringLiteral("免费");
        text = QStringLiteral("校验已关闭");
        tone = Tone::Ok;
    } else if (entitlement.isTrial()) {
        pill = QStringLiteral("试用");
        text = leftMs > 0 ? remainingText() : QStringLiteral("已结束");
        tone = leftMs > 0 ? Tone::Accent : Tone::Warn;
    } else if (entitlement.isActive() || (entitlement.periodEndMs > 0 && leftMs <= 0)) {
        // 订阅记录还在但已过到期点：服务端下次刷新前 status 可能仍是 active，
        // 所以**以剩余量为准**判定，否则会出现「订阅 · 已到期」这种自相矛盾的读数。
        const bool over = leftMs <= 0;
        pill = over ? QStringLiteral("已过期") : QStringLiteral("订阅");
        text = over ? QStringLiteral("去续费") : remainingText();
        // 最后 3 天转警告色：续费是用户唯一需要「现在做」的动作。
        tone = over ? Tone::Warn
                    : (leftMs > 3LL * 24 * 3600 * 1000 ? Tone::Ok : Tone::Warn);
    } else if (entitlement.periodEndMs > 0 && leftMs <= 0) {
        pill = QStringLiteral("已过期");
        text = QStringLiteral("去续费");
        tone = Tone::Warn;
    } else {
        pill = QStringLiteral("未订阅");
        text = QStringLiteral("去开通");
        tone = Tone::Idle;
    }

    m_subChipState->updateText(pill);
    m_subChipState->setTone(tone);
    m_subChipText->setText(text);

    QString tip = QStringLiteral("订阅状态 · 点击续费 / 兑换");
    if (loggedIn && !entitlement.planName.isEmpty()) {
        tip = QStringLiteral("%1").arg(entitlement.planName);
        if (entitlement.periodEndMs > 0) {
            tip += QStringLiteral(" · 到期 %1").arg(
                QDateTime::fromMSecsSinceEpoch(entitlement.periodEndMs)
                    .toString(QStringLiteral("yyyy-MM-dd HH:mm")));
        }
        tip += QStringLiteral(" · 点击续费 / 兑换");
    } else if (!loggedIn) {
        tip = QStringLiteral("未登录 · 点击登录");
    }
    m_subChip->setToolTip(tip);
}

void MainShell::pollBlockedNotices()
{
    QString module;
    QString reason;
    bool loggedOut = false;
    if (!kc::billing::SubscriptionGate::instance().takeBlockedNotice(&module, &reason, &loggedOut))
        return;

    // 只保留最新一条：连续被拦（同一次点击链里可能触发多层闸门）不该弹一串窗。
    m_upsellModule = module;
    m_upsellReason = reason;
    m_upsellLoggedOut = loggedOut;
    if (m_upsellActive) return;
    if (!m_upsellPending) {
        m_upsellPending = true;
        if (m_upsellDebounce) m_upsellDebounce->start();
    }
}

void MainShell::showUpsell()
{
    m_upsellPending = false;
    if (m_upsellActive) return;
    m_upsellActive = true;

    const QString module = m_upsellModule;
    const QString reason = m_upsellReason;
    const bool loggedOut = m_upsellLoggedOut;
    m_upsellModule.clear();
    m_upsellReason.clear();
    m_upsellLoggedOut = false;
    m_upsellWantsUpgrade = false;
    m_upsellWantsLogin = false;

    // 未登录先开登录框：闸门对「没登录」的统一结论也是拒绝，先登录才有意义。
    if (loggedOut && !kc::auth::AuthSession::instance().isLoggedIn()) openLoginFlow();
    const bool stillLoggedOut = loggedOut && !kc::auth::AuthSession::instance().isLoggedIn();

    SubscriptionUpsellDialog dialog(module, reason, stillLoggedOut, this);
    connect(&dialog, &SubscriptionUpsellDialog::upgradeRequested, this,
            [this] { m_upsellWantsUpgrade = true; });
    connect(&dialog, &SubscriptionUpsellDialog::loginRequested, this,
            [this] { m_upsellWantsLogin = true; });
    dialog.exec();

    m_upsellActive = false;
    if (m_upsellWantsLogin) openLoginFlow();
    if (m_upsellWantsUpgrade) openSubscriptionDialog();
}

void MainShell::openLoginFlow()
{
    if (kc::auth::AuthSession::instance().isLoggedIn()) {
        refreshSubChip();
        return;
    }
    // 复用设置页那套登录接线（密码 / 密钥 / 邮箱 + 申诉 + 验证码倒计时），
    // 不再在订阅页和外壳各复制一遍。
    if (m_settingsPage) m_settingsPage->openLoginDialog();
    refreshSubChip();
}

void MainShell::openSubscriptionDialog()
{
    // 每次打开都拉一次：套餐价格、到期时间、订单状态都可能在这期间变了。
    SubscriptionDialog dialog(this);
    connect(&dialog, &SubscriptionDialog::loginRequested, this, [this, &dialog] {
        dialog.reject();          // 先关订阅窗，避免和登录框叠在一起
        openLoginFlow();
    });
    dialog.reloadFromServer();
    dialog.exec();
    // 关窗后立刻刷新右下角读数（可能在窗里续费/兑换成功了）；
    // 设置页的「订阅状态」行自己监听 stateChanged，不用这里推。
    refreshSubChip();
}

QWidget* MainShell::createSubscriptionDialogForProbe()
{
    // 非模态：与 openSubscriptionDialog 同一份内容，只是不 exec()。
    auto* dialog = new SubscriptionDialog(this);
    dialog->setAttribute(Qt::WA_DeleteOnClose, true);
    dialog->reloadFromServer();
    return dialog;
}

bool MainShell::eventFilter(QObject* watched, QEvent* event)
{
    if (watched == m_subChip && event->type() == QEvent::MouseButtonRelease) {
        auto* mouse = static_cast<QMouseEvent*>(event);
        if (mouse->button() == Qt::LeftButton) {
            // 订阅页已删除（2026-11 用户要求），入口改为就地弹操作窗：
            // 未登录先登录，登录后给「套餐 / 兑换 / 试用 / 订单」。
            if (!kc::auth::AuthSession::instance().isLoggedIn()) openLoginFlow();
            else openSubscriptionDialog();
            return true;
        }
    }
    return QMainWindow::eventFilter(watched, event);
}

void MainShell::setFocusFlashMode(bool on)
{
    m_focusFlash = on;
    refreshFocusFilter();
}

void MainShell::refreshFocusFilter()
{
    for (int i = 0; i < m_pages.size(); ++i) {
        const auto& e = m_pages[i];
        auto it = m_navButtons.find(e.key);
        if (it == m_navButtons.end() || !it.value()) continue;
        if (e.hidden) { it.value()->setVisible(false); continue; }
        if (!m_focusFlash) { it.value()->setVisible(true); continue; }
        it.value()->setVisible(e.group == QLatin1String("flash")
                               || e.group == QLatin1String("device")
                               || e.group == QLatin1String("overview"));
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  命令面板
//
//  2026-11 新设计 · 收尾：这个面板曾是全项目唯一一个不走统一对话框骨架的弹窗
//  （手搭 QDialog + FramelessWindowHint + WA_TranslucentBackground + QFrame 卡片），
//  外框 / 圆角 / 令牌全都绕开骨架自己拼一份。现在迁到 GlassDialog
//  （AnimatedDialog 底座 + 标题/body/底栏 + 令牌外观），与刷机记录、擦除确认等
//  弹窗同一骨架；搜索框与列表沿用 #commandSearch / #commandList 两条 QSS 不变。
// ─────────────────────────────────────────────────────────────────────────────
void MainShell::openCommandPalette()
{
    auto* dlg = new GlassDialog(this);
    auto* body = dlg->bodyLayout();

    auto* search = new QLineEdit(dlg);
    search->setObjectName(QStringLiteral("commandSearch"));
    search->setPlaceholderText(QStringLiteral("输入页面名，回车跳转…"));
    search->setClearButtonEnabled(true);
    body->addWidget(search);

    auto* list = new QListWidget(dlg);
    list->setObjectName(QStringLiteral("commandList"));
    list->setAlternatingRowColors(false);
    list->setSelectionMode(QAbstractItemView::SingleSelection);
    body->addWidget(list, 1);

    for (int i = 0; i < m_pages.size(); ++i) {
        const auto& e = m_pages[i];
        if (e.hidden) continue;
        auto* item = new QListWidgetItem(
            QStringLiteral("%1   ·   %2").arg(e.title, groupDisplayName(e.group)), list);
        item->setData(Qt::UserRole, i);
    }

    const auto go = [this, dlg, list] {
        if (auto* item = list->currentItem()) {
            const int index = item->data(Qt::UserRole).toInt();
            dlg->accept();
            showPage(index);
        }
    };
    connect(list, &QListWidget::itemActivated, dlg, [go](QListWidgetItem*) { go(); });
    connect(search, &QLineEdit::textChanged, dlg, [list](const QString& text) {
        for (int i = 0; i < list->count(); ++i) {
            auto* item = list->item(i);
            item->setHidden(!item->text().contains(text, Qt::CaseInsensitive));
        }
        for (int i = 0; i < list->count(); ++i) {
            if (!list->item(i)->isHidden()) { list->setCurrentRow(i); break; }
        }
    });
    connect(search, &QLineEdit::returnPressed, dlg, [go] { go(); });

    dlg->resize(520, 420);
    if (list->count() > 0) list->setCurrentRow(0);
    search->setFocus();
    dlg->exec();
    dlg->deleteLater();
}

} // namespace kc::ui