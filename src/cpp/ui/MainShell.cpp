#include "ui/MainShell.h"

#include "kc/auth/AuthSession.h"
#include "kc/billing/SubscriptionGate.h"
#include "kc/billing/SubscriptionService.h"
#include "kc/config/AppSettings.h"
#include "kc/diag/FlashHistory.h"
#include "kc/version.h"
#include "ui/ShellStatus.h"
#include "ui/dialogs/GlassDialog.h"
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
#include <QAction>
#include <QApplication>
#include <QDateTime>
#include <QEvent>
#include <QFrame>
#include <QHBoxLayout>
#include <QIcon>
#include <QLabel>
#include <QLineEdit>
#include <QListWidget>
#include <QMenu>
#include <QMouseEvent>
#include <QPainter>
#include <QPixmap>
#include <QPushButton>
#include <QResizeEvent>
#include <QScreen>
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
    return QIcon(appIconPixmap(icon, color, 16));
}

QColor navIconColor(bool active)
{
    return active ? ThemeManager::instance().color(ColorToken::AccentText2)
                  : ThemeManager::instance().color(ColorToken::TextFaint);
}

QFrame* vline(const char* objectName)
{
    auto* f = new QFrame;
    f->setObjectName(QString::fromLatin1(objectName));
    f->setFixedWidth(1);
    f->setFixedHeight(12);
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
    // 初始尺寸跟随实际可用屏幕：1366×768 @125% 的逻辑工作区只有约 1093×614，
    // 固定 1280×820 会直接超出屏幕、底部状态栏被切掉（用户感觉「UI 没适配」）。
    const QRect avail = QGuiApplication::primaryScreen()
                            ? QGuiApplication::primaryScreen()->availableGeometry()
                            : QRect(0, 0, 1280, 820);
    const int initW = qMin(1200, qMax(920, avail.width() - 24));
    const int initH = qMin(760, qMax(600, avail.height() - 24));
    resize(initW, initH);
    // 顶部菜单不再占 240px 侧栏，最小宽度按内容区 1000px + 边距即可。
    setMinimumSize(1040, 600);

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

    // 免费版：右下角读数只有「免费版 / 未登录」两种静态态，无需每秒重算到期时间。

    // 闸门轮询：现在唯一拦截原因是「未登录」，轮询到就直接弹登录窗。
    m_blockedPoll = new QTimer(this);
    m_blockedPoll->setInterval(50);
    connect(m_blockedPoll, &QTimer::timeout, this, &MainShell::pollBlockedNotices);
    m_blockedPoll->start();

    // 默认落在第一页（组顺序里排最前的那组）。
    if (!m_pages.isEmpty()) showPage(0);

    // 品牌签名：窗口标题 + 顶栏品牌旁（KunClient by小坤ovo [· 签名]）。
    // 启动时 main.cpp 已完成 restore()，这里直接读一次即可。
    refreshBrandSignature();

    // Ctrl+K 命令面板：顶部菜单按组收纳 22 页，搜索仍是最快的直达入口。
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
    auto* bodyLay = new QVBoxLayout(body);
    bodyLay->setContentsMargins(0, 0, 0, 0);
    bodyLay->setSpacing(0);

    // 内容区直接铺满：导航已经收进顶栏菜单，不再保留左侧栏。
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
    bar->setFixedHeight(44);

    auto* lay = new QHBoxLayout(bar);
    lay->setContentsMargins(12, 0, 12, 0);
    lay->setSpacing(8);

    // 品牌：KunClient by小坤ovo —— 控制台个性签名跟在后面，见 refreshBrandSignature()。
    m_brandName = new QLabel(QStringLiteral("KunClient"), bar);
    m_brandName->setObjectName(QStringLiteral("shellBrandName"));
    lay->addWidget(m_brandName);

    m_brandVersion = new QLabel(QString::fromLatin1(kc::kVersionString), bar);
    m_brandVersion->setObjectName(QStringLiteral("shellBrandVersion"));
    lay->addWidget(m_brandVersion);

    m_brandSignature = new QLabel(bar);
    m_brandSignature->setObjectName(QStringLiteral("shellBrandSignature"));
    m_brandSignature->setVisible(false);   // 无签名不占位
    lay->addWidget(m_brandSignature);

    lay->addWidget(vline("topBarSep"));

    // 顶部菜单：概览直达，其余四组用下拉菜单收纳，替代原 240px 侧栏。
    auto* menuHost = new QWidget(bar);
    menuHost->setObjectName(QStringLiteral("topMenuBar"));
    m_menuLayout = new QHBoxLayout(menuHost);
    m_menuLayout->setContentsMargins(0, 0, 0, 0);
    m_menuLayout->setSpacing(2);
    lay->addWidget(menuHost);

    m_breadcrumb = new QLabel(bar);
    m_breadcrumb->setObjectName(QStringLiteral("shellCrumb"));
    m_breadcrumb->setMaximumWidth(150);
    lay->addSpacing(4);
    lay->addWidget(m_breadcrumb);

    lay->addStretch(1);

    // 设备胶囊：模式 + 序列号 + 连接态。点它跳设备主页。
    m_deviceChip = new QFrame(bar);
    m_deviceChip->setObjectName(QStringLiteral("deviceChip"));
    m_deviceChip->setCursor(Qt::PointingHandCursor);
    m_deviceChip->setFixedHeight(26);
    {
        auto* chip = new QHBoxLayout(m_deviceChip);
        chip->setContentsMargins(8, 0, 9, 0);
        chip->setSpacing(6);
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
    m_paletteButton->setObjectName(QStringLiteral("topBarAction"));
    m_paletteButton->setToolTip(QStringLiteral("搜索页面（Ctrl+K）"));
    m_paletteButton->setCursor(Qt::PointingHandCursor);
    m_paletteButton->setFixedHeight(24);
    connect(m_paletteButton, &QPushButton::clicked, this, &MainShell::openCommandPalette);
    lay->addWidget(m_paletteButton);

    m_themeToggle = new QPushButton(bar);
    m_themeToggle->setObjectName(QStringLiteral("topBarAction"));
    m_themeToggle->setCursor(Qt::PointingHandCursor);
    m_themeToggle->setFixedHeight(24);
    m_themeToggle->setFixedWidth(28);
    connect(m_themeToggle, &QPushButton::clicked, this, [this] {
        applyTheme(!m_darkTheme);
    });
    lay->addWidget(m_themeToggle);

    return bar;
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
    pr->setContentsMargins(12, 4, 12, 1);
    pr->setSpacing(6);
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
    h->setContentsMargins(12, 4, 12, 5);
    h->setSpacing(8);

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
void MainShell::rebuildTopMenus()
{
    if (!m_menuLayout) return;
    while (QLayoutItem* item = m_menuLayout->takeAt(0)) {
        if (QWidget* w = item->widget()) w->deleteLater();
        delete item;
    }
    m_menuGroupButtons.clear();
    m_menuGroupOrder.clear();
    m_navActions.clear();
    m_actionIconKey.clear();

    struct GroupSpec { const char* tag; const char* label; };
    const GroupSpec specs[] = {
        {"overview", "概览"},
        {"flash", "刷机"},
        {"device", "设备"},
        {"tools", "工具"},
        {"system", "系统"},
    };
    auto* host = qobject_cast<QWidget*>(m_menuLayout->parentWidget());

    for (const GroupSpec& spec : specs) {
        const QString tag = QString::fromLatin1(spec.tag);
        QVector<int> indexes;
        for (int i = 0; i < m_pages.size(); ++i) {
            if (!m_pages[i].hidden && m_pages[i].group == tag) indexes.append(i);
        }
        if (indexes.isEmpty()) continue;

        auto* btn = new QToolButton(host);
        btn->setObjectName(QStringLiteral("topMenuButton"));
        btn->setCursor(Qt::PointingHandCursor);
        btn->setToolButtonStyle(Qt::ToolButtonTextOnly);
        btn->setFixedHeight(28);
        btn->setProperty("navGroup", tag);
        btn->setToolTip(QString::fromUtf8(spec.label));

        if (tag == QLatin1String("overview")) {
            // 概览就是设备主页：一次点击直达，不绕下拉。
            btn->setText(QString::fromUtf8(spec.label));
            const int homeIndex = indexes.first();
            connect(btn, &QToolButton::clicked, this, [this, homeIndex] { showPage(homeIndex); });
        } else {
            btn->setText(QString::fromUtf8(spec.label) + QStringLiteral(" ▾"));
            btn->setPopupMode(QToolButton::InstantPopup);
            auto* menu = new QMenu(btn);
            menu->setObjectName(QStringLiteral("topNavMenu"));
            for (int idx : indexes) {
                const auto& e = m_pages[idx];
                const AppIcon ic = appIconForKey(e.key);
                auto* act = menu->addAction(navIcon(ic, navIconColor(false)), e.title);
                act->setCheckable(true);
                act->setProperty("navIcon", static_cast<int>(ic));
                act->setData(idx);
                connect(act, &QAction::triggered, this, [this, idx] { showPage(idx); });
                m_navActions.insert(e.key, act);
                m_actionIconKey.insert(e.key, e.key);
            }
            btn->setMenu(menu);
        }

        m_menuLayout->addWidget(btn);
        m_menuGroupButtons.insert(tag, btn);
        m_menuGroupOrder.append(tag);
    }
    m_menuLayout->addStretch(1);
    updateTopMenuState(m_stack ? m_stack->currentIndex() : -1);
}

void MainShell::updateTopMenuState(int pageIndex)
{
    const bool valid = pageIndex >= 0 && pageIndex < m_pages.size();
    const QString currentKey = valid ? m_pages[pageIndex].key : QString();
    const QString currentGroup = valid ? m_pages[pageIndex].group : QString();

    for (auto it = m_menuGroupButtons.begin(); it != m_menuGroupButtons.end(); ++it) {
        QToolButton* btn = it.value();
        if (!btn) continue;
        const bool active = valid && it.key() == currentGroup;
        if (btn->property("active").toBool() == active) continue;
        btn->setProperty("active", active);
        btn->style()->unpolish(btn);
        btn->style()->polish(btn);
    }

    for (auto it = m_navActions.begin(); it != m_navActions.end(); ++it) {
        QAction* act = it.value();
        if (!act) continue;
        const bool checked = it.key() == currentKey;
        act->setChecked(checked);
        const QVariant raw = act->property("navIcon");
        if (raw.isValid()) {
            act->setIcon(navIcon(static_cast<AppIcon>(raw.toInt()), navIconColor(checked)));
        }
    }
}

void MainShell::refreshNavIcons()
{
    for (auto it = m_navActions.begin(); it != m_navActions.end(); ++it) {
        QAction* act = it.value();
        if (!act) continue;
        const QVariant raw = act->property("navIcon");
        if (!raw.isValid()) continue;
        act->setIcon(navIcon(static_cast<AppIcon>(raw.toInt()), navIconColor(act->isChecked())));
    }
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
    if (group == QLatin1String("system")) return QStringLiteral("系统");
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
            new XiaomiFastbootPage(this), false, QStringLiteral("官方线刷包 · 回锁 / 保数据 / 清除检测代码"));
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

    // ── 构建顶部菜单（概览直达 + 四组下拉）──────────────────────────────────
    rebuildTopMenus();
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
    updateTopMenuState(pageIndex);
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
    updateTopBarCompact();
}

void MainShell::updateTopBarCompact()
{
    // 1040–1200 的窄窗里，签名/面包屑会让顶栏最小宽度超过窗口，
    // 把 ⌘K 与主题按钮裁掉 —— 窄窗优先保证菜单与右侧操作完整。
    const int w = width();
    if (m_brandSignature)
        m_brandSignature->setVisible(!m_brandSignature->text().isEmpty() && w >= 1160);
    if (m_breadcrumb)
        m_breadcrumb->setVisible(!m_breadcrumb->text().isEmpty() && w >= 1180);
}

void MainShell::resizeEvent(QResizeEvent* event)
{
    QMainWindow::resizeEvent(event);
    updateTopBarCompact();
}

void MainShell::refreshBreadcrumb()
{
    if (!m_breadcrumb) return;
    const int idx = m_stack ? m_stack->currentIndex() : -1;
    if (idx < 0 || idx >= m_pages.size()) return;
    const auto& entry = m_pages[idx];
    const QString full = QStringLiteral("%1 / %2").arg(groupDisplayName(entry.group), entry.title);
    m_breadcrumb->setText(m_breadcrumb->fontMetrics().elidedText(full, Qt::ElideRight, 144));
    m_breadcrumb->setToolTip(full);
    updateTopBarCompact();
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

    // 免费版：状态栏只反映账号登录态；登录后所有功能开放，不再读订阅/到期读数。
    const QString pill = loggedIn ? QStringLiteral("免费版") : QStringLiteral("未登录");
    const QString text = loggedIn ? QStringLiteral("全部功能可用") : QStringLiteral("点击登录");
    const Tone tone = loggedIn ? Tone::Ok : Tone::Idle;

    m_subChipState->updateText(pill);
    m_subChipState->setTone(tone);
    m_subChipText->setText(text);
    m_subChip->setToolTip(loggedIn ? QStringLiteral("免费版 · 所有功能无需订阅")
                                   : QStringLiteral("未登录 · 点击登录"));
}

void MainShell::pollBlockedNotices()
{
    QString module;
    QString reason;
    bool loggedOut = false;
    if (!kc::billing::SubscriptionGate::instance().takeBlockedNotice(&module, &reason, &loggedOut))
        return;

    // 免费版唯一拦截原因是「未登录」：直接引导登录，不再弹付费引导窗。
    Q_UNUSED(module);
    Q_UNUSED(reason);
    if (loggedOut) openLoginFlow();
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
            // 免费版：这块读数只负责在未登录时提供登录入口；已登录无需操作。
            if (!kc::auth::AuthSession::instance().isLoggedIn()) openLoginFlow();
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
    const auto allowed = [this](const QString& group) {
        return !m_focusFlash || group == QLatin1String("flash")
               || group == QLatin1String("device") || group == QLatin1String("overview");
    };
    for (int i = 0; i < m_pages.size(); ++i) {
        const auto& e = m_pages[i];
        auto it = m_navActions.find(e.key);
        if (it != m_navActions.end() && it.value()) {
            it.value()->setVisible(!e.hidden && allowed(e.group));
        }
    }
    for (auto it = m_menuGroupButtons.begin(); it != m_menuGroupButtons.end(); ++it) {
        if (it.value()) it.value()->setVisible(allowed(it.key()));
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