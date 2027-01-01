#include "ui/pages/AboutPage.h"

#include "kc/version.h"
#include "kc/config/AppSettings.h"
#include "kc/diag/FlashHistory.h"
#include "kc/diag/FlashStats.h"
#include "kc/diag/Achievements.h"
#include "ui/dialogs/FlashWrappedDialog.h"
#include "ui/dialogs/FortuneDialog.h"
#include "ui/widgets/ConfettiOverlay.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/UpdateCheck.h"
#include "ui/widgets/AchievementBadge.h"
#include "ui/widgets/UiKit.h"
#include "ui/widgets/NotificationBar.h"

#include <QApplication>
#include <QCheckBox>
#include <QColor>
#include <QDate>
#include <QDateTime>
#include <QDesktopServices>
#include <QFile>
#include <QFormLayout>
#include <QFrame>
#include <QGridLayout>
#include <QHBoxLayout>
#include <QLabel>
#include <QMouseEvent>
#include <QPixmap>
#include <QPushButton>
#include <QScrollArea>
#include <QSettings>
#include <QSignalBlocker>
#include <QThreadPool>
#include <QTimer>
#include <QUrl>
#include <QVBoxLayout>

namespace kc::ui {
namespace {

constexpr const char* kWebsiteUrl = "https://kunawa.cn";

// ── 彩蛋参数：连点版本号 7 次 ───────────────────────────────────────────────
//  触发方式见 AboutPage::eventFilter / triggerVersionEgg；改门槛只动这两个常量。
constexpr int kVersionClickTarget = 7;          ///< 需要连点的次数
constexpr qint64 kVersionClickWindowMs = 800;   ///< 相邻两次点击的最大间隔
constexpr int kVersionPulseOnMs = 160;          ///< 脉冲第一段（强调色）时长
constexpr int kVersionPulseSettleMs = 260;      ///< 脉冲第二段（回落到弱化色）时长
// 彩蛋：关于页 logo 连点 5 次 → 彩带 + 宠物 XP
constexpr int kLogoClickTarget = 5;
constexpr qint64 kLogoClickWindowMs = 1500;

// 鸣谢 / 反馈人员名单：口径与官网 website/src/components/Showcase.tsx 的 Team()
// 一致，C# 参照页 AboutPage.xaml 同源。
//
// 为什么必须分成两块：鸣谢偏「代码 / 资源 / 测试」投入，反馈偏「缺陷与体验
// 问题上报」——两者是不同身份，混在一张表里会把这层区分抹掉。
//
// ⚠️ 中文/emoji 一律走 QString::fromUtf8（本文件是 UTF-8）。窄字面量经
//    QLatin1String 会把 UTF-8 多字节解成 "Â©" 这种乱码，同 copyrightText() 的红线。
struct CreditEntry {
    const char* name;
    const char* note;
};

constexpr CreditEntry kCreditList[] = {
    {"香菜", "服务器支持 · QQ: 3328761646"},
    {"魚", "UI 设计 · QQ: 1708315952"},
    {"张天师", "QQ: 3098258542"},
    {"Ramdisk", "QQ: 2669016593"},
    {"小楠xiaonan", "QQ: 487825006"},
    {"清辞", "QQ: 3756541352"},
    {"皓皓的小月", "QQ: 1541420886"},
    {"木尘", "QQ: 1742192857"},
    {"GitHub", "技术平台"},
};

constexpr CreditEntry kFeedbackList[] = {
    {"河南省省长-青墨", "QQ: 2117598242"},
    {"♂甩@棍🇨🇳", "QQ: 2433862624"},
    {"是宝不是贝^", "QQ: 1781653834"},
};

// 官方联系方式（C# 参照页 AboutPage.xaml 的「联系方式」块）。
constexpr CreditEntry kContactList[] = {
    {"QQ", "2089449185"},
    {"Email", "2089449185@qq.com"},
};

QString copyrightText()
{
    // © 是非 ASCII 字符：窄字面量经 QLatin1String 会把 UTF-8 字节解成 "Â©"，
    // 必须走 QStringLiteral（源码即 UTF-8，与文件内其他中文字符串同口径）。
    return QStringLiteral("© 2024-2026 KunClient");
}

} // namespace

AboutPage::AboutPage(QWidget* parent)
    : BasePage(parent)
{
    setTitle(QStringLiteral("关于"));
    buildUi();
}

void AboutPage::buildUi()
{
    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(12, 8, 12, 8);
    layout->setSpacing(16);

    m_notify = new NotificationBar(this);
    m_notify->hide();
    registerNotifyBar(m_notify);
    layout->addWidget(m_notify);

    auto* scroll = new QScrollArea(this);
    scroll->setWidgetResizable(true);
    scroll->setFrameShape(QFrame::NoFrame);
    scroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    layout->addWidget(scroll, 1);

    auto* host = new QWidget;
    auto* hostLayout = new QVBoxLayout(host);
    hostLayout->setContentsMargins(0, 0, 4, 0);
    hostLayout->setSpacing(16);

    // 2026-11 产品风重排：单列拉太长（6 张卡），改成两列 ——
    // 左列「关于这个工具」（品牌 / 版本 / 免责），右列「关于这些人」（联系 / 鸣谢 / 反馈）。
    auto* columns = new QHBoxLayout;
    columns->setContentsMargins(0, 0, 0, 0);
    columns->setSpacing(16);
    auto* leftCol = new QVBoxLayout;
    leftCol->setSpacing(16);
    auto* rightCol = new QVBoxLayout;
    rightCol->setSpacing(16);
    columns->addLayout(leftCol, 1);
    columns->addLayout(rightCol, 1);
    hostLayout->addLayout(columns);

    // ── 品牌区：logo + 名称 + 一句定位（放进英雄卡，不再是一条居中的裸文字）──
    {
        auto* hero = new Card(QString(), host);
        auto* heroRow = new QHBoxLayout;
        heroRow->setContentsMargins(0, 0, 0, 0);
        heroRow->setSpacing(16);

        if (QFile::exists(QStringLiteral(":/icons/logo.png"))) {
            m_logoLabel = new QLabel(hero);
            m_logoLabel->setObjectName(QStringLiteral("aboutLogo"));
            m_logoLabel->setPixmap(QPixmap(QStringLiteral(":/icons/logo.png"))
                                       .scaled(64, 64, Qt::KeepAspectRatio, Qt::SmoothTransformation));
            m_logoLabel->setAlignment(Qt::AlignCenter);
            m_logoLabel->setFixedSize(64, 64);
            m_logoLabel->setCursor(Qt::PointingHandCursor);
            m_logoLabel->setToolTip(QStringLiteral("戳我"));
            m_logoLabel->installEventFilter(this);
            heroRow->addWidget(m_logoLabel, 0, Qt::AlignVCenter);
        }

        auto* textCol = new QVBoxLayout;
        textCol->setContentsMargins(0, 0, 0, 0);
        textCol->setSpacing(4);

        auto* name = new QLabel(QStringLiteral("KunClient"), hero);
        name->setObjectName(QStringLiteral("brandVendor"));
        textCol->addWidget(name);

        auto* subtitle = new QLabel(QStringLiteral("高通 EDL · 联发科 BROM 一站式刷写"), hero);
        subtitle->setObjectName(QStringLiteral("subtitle"));
        textCol->addWidget(subtitle);

        auto* verPill = new StatusPill(
            QStringLiteral("v%1").arg(QString::fromLatin1(kc::kVersionString)), Tone::Accent, hero);
        textCol->addWidget(verPill, 0, Qt::AlignLeft);

        heroRow->addLayout(textCol, 1);
        hero->bodyLayout()->addLayout(heroRow);
        leftCol->addWidget(hero);
    }

    // ── 版本信息 ─────────────────────────────────────────────────────────
    auto* versionCard = makeCard(QStringLiteral("版本信息"));
    auto* versionForm = new QFormLayout;
    versionForm->setLabelAlignment(Qt::AlignRight);
    versionForm->setHorizontalSpacing(10);
    versionForm->setVerticalSpacing(6);

    // 与 C# 同一红线：值里不带前缀 —— 左边标签已经是「版本:」。
    m_versionLabel = new QLabel(QString::fromLatin1(kc::kVersionString), versionCard);
    versionForm->addRow(QStringLiteral("版本:"), m_versionLabel);

    // ── 彩蛋：连点版本号 7 次 ───────────────────────────────────────────────
    //  给版本号标签装事件过滤器（判定逻辑在 eventFilter()）、换成手型光标当暗号。
    //  脉冲用 QTimer + QSS 推进（见 triggerVersionEgg）—— 绝不动 geometry：
    //  这个标签归 QFormLayout 管，改几何会被布局下一次重排推回去，中途还会闪。
    m_versionLabel->setCursor(Qt::PointingHandCursor);
    m_versionLabel->installEventFilter(this);

    m_versionPulseTimer = new QTimer(this);
    m_versionPulseTimer->setSingleShot(true);
    connect(m_versionPulseTimer, &QTimer::timeout, this, [this] {
        if (!m_versionLabel) return;
        // 第一段结束 → 第二段（主色落到亮一档的 Accent2），再等一拍收尾。
        if (m_versionPulseStage == 1) {
            m_versionPulseStage = 2;
            const QColor soft = ThemeManager::instance().color(ColorToken::Accent2);
            m_versionLabel->setStyleSheet(
                QStringLiteral("color: %1; font-weight: 600;").arg(soft.name()));
            m_versionPulseTimer->start(kVersionPulseSettleMs);
            return;
        }
        // 收尾：清掉局部 QSS，颜色 / 字重回到全局样式表的继承态。
        m_versionPulseStage = 0;
        m_versionLabel->setStyleSheet(QString());
    });

    auto* engine = new QLabel(QString::fromLatin1(kc::kEdlEngineVersion), versionCard);
    versionForm->addRow(QStringLiteral("EDL 引擎:"), engine);

    auto* website = new QLabel(
        QStringLiteral("<a href=\"%1\">%1</a>").arg(QLatin1String(kWebsiteUrl)), versionCard);
    website->setOpenExternalLinks(true);
    website->setTextInteractionFlags(Qt::TextBrowserInteraction);
    versionForm->addRow(QStringLiteral("官网:"), website);

    // 使用许可（2026-12 免费版）：全部功能免费，链接指向用户协议条款页。
    auto* license = new QLabel(
        QStringLiteral("<a href=\"https://kunawa.cn/terms\">免费版 · MIT 开源</a>"), versionCard);
    license->setOpenExternalLinks(true);
    license->setTextInteractionFlags(Qt::TextBrowserInteraction);
    versionForm->addRow(QStringLiteral("使用许可:"), license);

    auto* author = new QLabel(QStringLiteral("小坤ovo"), versionCard);
    versionForm->addRow(QStringLiteral("作者:"), author);

    static_cast<QVBoxLayout*>(versionCard->layout())->addLayout(versionForm);

    // ── 刷机成就（2026-11-14）───────────────────────────────────────
    //  全部由本机 FlashHistory 推导：清了历史成就回滚，不留「解锁了找不到依据」
    //  的悬案。badge 按 achievementTable() 顺序摆网格，onActivated 时整体重算。
    auto* achCard = makeCard(QStringLiteral("刷机成就"));
    m_achievementSummary = new QLabel(achCard);
    m_achievementSummary->setObjectName(QStringLiteral("subtitle"));
    m_achievementSummary->setWordWrap(true);
    static_cast<QVBoxLayout*>(achCard->layout())->addWidget(m_achievementSummary);

    auto* badgeGrid = new QGridLayout;
    badgeGrid->setContentsMargins(0, 0, 0, 0);
    badgeGrid->setSpacing(4);
    const int badgeCount = kc::diag::achievementTable().size();
    for (int i = 0; i < badgeCount; ++i) {
        auto* badge = new AchievementBadge(achCard);
        badgeGrid->addWidget(badge, i / 5, i % 5, Qt::AlignCenter);
        m_achievementBadges.append(badge);
    }
    static_cast<QVBoxLayout*>(achCard->layout())->addLayout(badgeGrid);

    auto* wrappedRow = new QHBoxLayout;
    wrappedRow->setSpacing(8);
    auto* wrappedBtn = new QPushButton(QStringLiteral("生成刷机年度报告"), achCard);
    wrappedBtn->setObjectName(QStringLiteral("primaryButton"));
    wrappedBtn->setCursor(Qt::PointingHandCursor);
    connect(wrappedBtn, &QPushButton::clicked, this, [this] {
        FlashWrappedDialog dialog(this);
        dialog.exec();
    });
    wrappedRow->addWidget(wrappedBtn);
    auto* fortuneBtn = new QPushButton(QStringLiteral("今日刷机黄历"), achCard);
    fortuneBtn->setObjectName(QStringLiteral("secondaryButton"));
    fortuneBtn->setCursor(Qt::PointingHandCursor);
    fortuneBtn->setToolTip(QStringLiteral("每天一条刷机签——纯娱乐，不影响任何决策"));
    connect(fortuneBtn, &QPushButton::clicked, this, [this] {
        FortuneDialog dialog(this);
        dialog.exec();
    });
    wrappedRow->addWidget(fortuneBtn);
    wrappedRow->addStretch(1);
    static_cast<QVBoxLayout*>(achCard->layout())->addLayout(wrappedRow);
    refreshAchievements();

    // 检查更新卡（2026-11-17；2026-12-17 增加 Beta 推送勾选）
    auto* updateCard = makeCard(QStringLiteral("云端更新"));
    auto* updateInfo = new QLabel(updateCard);
    updateInfo->setObjectName(QStringLiteral("subtitle"));
    updateInfo->setWordWrap(true);
    updateInfo->setText(QStringLiteral(
        "当前版本 %1。发现新版本时点这里：下载 → SHA-256 + ECDSA 校验 → 静默安装（安装版）或替换重启（便携版）。")
        .arg(QString::fromLatin1(kc::kVersionString)));

    m_betaUpdateCheck = new QCheckBox(QStringLiteral("接收 Beta 测试版更新推送"), updateCard);
    m_betaUpdateCheck->setObjectName(QStringLiteral("betaUpdateToggle"));
    m_betaUpdateCheck->setChecked(kc::AppSettings::current().receiveBetaUpdates);
    m_betaUpdateCheck->setToolTip(QStringLiteral(
        "默认只推送正式版；勾选后检查更新会请求 Beta 通道，可能收到尚未稳定的测试版本。"));
    connect(m_betaUpdateCheck, &QCheckBox::toggled, this, [](bool on) {
        auto& s = kc::AppSettings::current();
        s.receiveBetaUpdates = on;
        s.save();
    });

    auto* updateBtn = new QPushButton(QStringLiteral("检查更新"), updateCard);
    updateBtn->setObjectName(QStringLiteral("secondaryButton"));
    updateBtn->setCursor(Qt::PointingHandCursor);
    connect(updateBtn, &QPushButton::clicked, this, [this] {
        kc::ui::runUpdateCheck(this, kc::ui::UpdateCheckMode::Interactive);
    });
    auto* updateLayout = static_cast<QVBoxLayout*>(updateCard->layout());
    updateLayout->addWidget(updateInfo);
    updateLayout->addWidget(m_betaUpdateCheck);
    updateLayout->addWidget(updateBtn, 0, Qt::AlignLeft);

    // ── 鸣谢 / 反馈人员 ──────────────────────────────────────────────────
    // 两张名片同款排布：左列姓名（右对齐成一列）+ 右列说明，与「版本信息」
    // 卡同一口径（QFormLayout），不另外发明列表样式。
    const auto makeRosterCard = [this](const QString& title, const CreditEntry* rows,
                                       int count) {
        auto* card = makeCard(title);
        auto* form = new QFormLayout;
        form->setLabelAlignment(Qt::AlignRight);
        form->setHorizontalSpacing(10);
        form->setVerticalSpacing(6);
        for (int i = 0; i < count; ++i) {
            auto* note = new QLabel(QString::fromUtf8(rows[i].note), card);
            form->addRow(QString::fromUtf8(rows[i].name), note);
        }
        static_cast<QVBoxLayout*>(card->layout())->addLayout(form);
        return card;
    };

    // ── 联系方式 ─────────────────────────────────────────────────────────
    // 名单口径同 C# 参照页 AboutPage.xaml 第 128-151 行（QQ / Email 两行）。
    auto* contactCard = makeRosterCard(QStringLiteral("联系方式"), kContactList,
                                       int(sizeof(kContactList) / sizeof(kContactList[0])));

    auto* creditCard =
        makeRosterCard(QStringLiteral("鸣谢"), kCreditList,
                       int(sizeof(kCreditList) / sizeof(kCreditList[0])));
    auto* feedbackCard =
        makeRosterCard(QStringLiteral("反馈人员"), kFeedbackList,
                       int(sizeof(kFeedbackList) / sizeof(kFeedbackList[0])));

    // ── 「关于收费」卡片已删除（2026-10-21）─────────────────────────────
    // 付费体系整体下线后，这张卡还写着「工具收费只会用于维护工具与维护服务器」——
    // 与「全部功能免费」直接冲突，用户要求删掉。以后若恢复收费再按新口径加回来。

    // ── 免责声明（摘要）──────────────────────────────────────────────────
    auto* legalCard = makeCard(QStringLiteral("免责声明"));
    auto* disclaimer = new QLabel(legalCard);
    disclaimer->setWordWrap(true);
    disclaimer->setText(
        QStringLiteral("本工具仅供学习交流与合法的设备维护使用。刷机操作存在风险，"
                       "包括但不限于设备无法开机、数据丢失、失去保修等。使用本工具即表示"
                       "您已了解并接受上述风险，并自行承担相应后果。")
        + QStringLiteral("\n"));
    // 法律文本直连官网 —— 关于页是用户最常停留的页面，条款入口应该就在眼前。
    auto* legalLinks = new QLabel(
        QStringLiteral("<a href=\"https://kunawa.cn/terms\">《用户协议》</a> · "
                       "<a href=\"https://kunawa.cn/privacy\">《隐私政策》</a> · "
                       "<a href=\"https://kunawa.cn/disclaimer\">《免责声明》</a>"), legalCard);
    legalLinks->setObjectName(QStringLiteral("subtitle"));
    legalLinks->setOpenExternalLinks(true);
    legalLinks->setTextInteractionFlags(Qt::TextBrowserInteraction);
    auto* warning = new QLabel(QStringLiteral("请在操作前务必备份重要数据。"), legalCard);
    warning->setWordWrap(true);
    auto* legalLayout = static_cast<QVBoxLayout*>(legalCard->layout());
    legalLayout->addWidget(disclaimer);
    legalLayout->addWidget(legalLinks);
    legalLayout->addWidget(warning);

    // ── 版权行 ───────────────────────────────────────────────────────────
    auto* copyright = new QLabel(copyrightText(), host);
    copyright->setAlignment(Qt::AlignCenter);
    copyright->setEnabled(false);

    hostLayout->addWidget(versionCard);
    // 顺序：左列「关于工具」= 版本 → 免责；右列「关于人」= 联系方式 → 鸣谢 → 反馈人员。
    // 先「这是什么东西」「责任边界」，再看「怎么找到我们」「谁帮了忙」。
    leftCol->addWidget(versionCard);
    leftCol->addWidget(achCard);
    leftCol->addWidget(updateCard);
    leftCol->addWidget(legalCard);
    leftCol->addStretch(1);
    rightCol->addWidget(contactCard);
    rightCol->addWidget(creditCard);
    rightCol->addWidget(feedbackCard);
    rightCol->addStretch(1);

    hostLayout->addWidget(copyright);
    hostLayout->addStretch();
    scroll->setWidget(host);
}

// ─────────────────────────────────────────────────────────────────────────────
//  彩蛋：连点版本号 7 次
//
//  维护者须知（这不是 bug）：
//    · 触发点 = 「版本信息」卡片里那一行的版本号标签；
//    · 门槛 = 连续 7 次左键点击，**相邻两次间隔 < 800ms**，任何一次超时都从头计数；
//    · 效果 = 版本号标签一次样式脉冲（强调色 → 回落）。（Toast 已于 2026-10-31 移除）
//  为什么用 QTimer + QSS 而不是 QPropertyAnimation：这个标签由 QFormLayout 摆位，
//  改 geometry 的动画会被布局下一次重排无声吃掉，还会在中途闪一下错位
//  （见 Motion.h 里「布局管辖的控件不能用 reveal/conceal」那条红线的同一原因）。
// ─────────────────────────────────────────────────────────────────────────────
bool AboutPage::eventFilter(QObject* watched, QEvent* event)
{
    // 只认版本号标签 / 关于页 logo 自己的左键**按下**。
    // 🔴 不用 MouseButtonRelease：QLabel 在 textInteractionFlags 为 NoTextInteraction
    //    时会把 press / release 都 ignore() 掉，事件随后沿父链上传；按下这一拍
    //    一定先送到指针下的控件（这里就是标签）并先过事件过滤器，最稳。
    //    对一个连点彩蛋来说「按下即算一次」与「松开才算」没有体验差异。
    if (watched == m_logoLabel && event->type() == QEvent::MouseButtonPress) {
        auto* mouse = static_cast<QMouseEvent*>(event);
        if (mouse->button() != Qt::LeftButton) return BasePage::eventFilter(watched, event);

        const qint64 now = QDateTime::currentMSecsSinceEpoch();
        if (m_logoClickCount == 0 || now - m_logoLastClickMs >= kLogoClickWindowMs) {
            m_logoClickCount = 1;
        } else {
            ++m_logoClickCount;
        }
        m_logoLastClickMs = now;

        if (m_logoClickCount >= kLogoClickTarget) {
            m_logoClickCount = 0;
            // 彩带 + chime + 宠物经验 +3（与刷机成功同一条庆祝链路）。
            kc::ui::celebrateFlashSuccess(this);
            if (m_notify) {
                m_notify->notify(QStringLiteral("彩蛋：logo 害羞了，奖一口 XP"),
                                 NotifyLevel::Success, 4000);
            }
        }
        // 不 return true：logo 就是普通展示，戳了点戳了点也不挡。
    }
    if (watched == m_versionLabel && event->type() == QEvent::MouseButtonPress) {
        auto* mouse = static_cast<QMouseEvent*>(event);
        if (mouse->button() != Qt::LeftButton) return BasePage::eventFilter(watched, event);

        const qint64 now = QDateTime::currentMSecsSinceEpoch();
        // 超时（或这是第一下）就从头数；连续点击才累加。
        if (m_versionClickCount == 0 || now - m_versionLastClickMs >= kVersionClickWindowMs) {
            m_versionClickCount = 1;
        } else {
            ++m_versionClickCount;
        }
        m_versionLastClickMs = now;

        if (m_versionClickCount >= kVersionClickTarget) {
            m_versionClickCount = 0;
            triggerVersionEgg();
        }
        // 不 return true：这个标签本来也不消费点击，照常让它走完流程。
    }
    return BasePage::eventFilter(watched, event);
}

void AboutPage::triggerVersionEgg()
{
    if (!m_versionLabel) return;

    // 文案口径：贴着「刷机工具」主题的开发者玩笑（9008 = 高通 EDL 的 QDLoader 端口）。

    // 样式脉冲：强调色 + 加粗 → 亮一档 → 清空局部 QSS 回落到全局样式表。
    // 只碰 color / font-weight，字形宽度变化由 QFormLayout 自己重排，不会与布局打架。
    m_versionPulseTimer->stop();
    m_versionPulseStage = 1;
    const QColor accent = ThemeManager::instance().color(ColorToken::Accent);
    m_versionLabel->setStyleSheet(
        QStringLiteral("color: %1; font-weight: 700;").arg(accent.name()));
    m_versionPulseTimer->start(kVersionPulseOnMs);

    // ── 2026-11-14：连点 7 次兼任「霓虹彩虹」隐藏主题开关 ─────────────────
    //  第一次 7 连击：切到 Rainbow（隐藏主题，没有任何 UI 入口）；
    //  再连 7 次：回到深色。QSettings appearance/theme 持久化，重启后生效。
    //  顶栏主题切换钮仍然有效（点它 = setDark，回到浅/深二态并盖掉 rainbow）。
    auto& theme = ThemeManager::instance();
    const bool toRainbow = !theme.isRainbow();
    theme.setTheme(toRainbow ? ThemeId::Rainbow : ThemeId::Dark);
    if (qApp) theme.apply(*qApp);
    {
        QSettings st(QStringLiteral("KunAwa"), QStringLiteral("KunClient"));
        st.setValue(QStringLiteral("appearance/theme"),
                    toRainbow ? QStringLiteral("rainbow") : QStringLiteral("dark"));
        st.setValue(QStringLiteral("appearance/darkTheme"), true);
    }
    if (m_notify) {
        m_notify->notify(toRainbow ? QStringLiteral("彩蛋已触发：霓虹彩虹主题上线（再连点 7 次恢复深色）")
                                   : QStringLiteral("彩蛋已触发：回到深色主题"),
                         NotifyLevel::Success, 5000);
    }
}

void AboutPage::onActivated()
{
    refreshAchievements();
    if (m_betaUpdateCheck) {
        const QSignalBlocker blocker(m_betaUpdateCheck);
        m_betaUpdateCheck->setChecked(kc::AppSettings::current().receiveBetaUpdates);
    }
}

void AboutPage::refreshAchievements()
{
    if (!m_achievementSummary || m_achievementBadges.isEmpty()) return;

    const auto records = kc::diag::FlashHistory::instance().records();
    const auto stats = kc::diag::analyzeFlashHistory(records, 0);   // 成就看全部历史
    const auto statuses = kc::diag::evaluateAchievements(stats);

    int unlocked = 0;
    for (const auto& s : statuses) if (s.unlocked) ++unlocked;

    m_achievementSummary->setText(
        QStringLiteral("全部由本机刷机记录推导，不联网 · 累计 %1 次操作 · 成功率 %2% · 已解锁 %3 / %4")
            .arg(stats.total)
            .arg(stats.successRate(), 0, 'f', 1)
            .arg(unlocked)
            .arg(statuses.size()));

    for (int i = 0; i < m_achievementBadges.size() && i < statuses.size(); ++i)
        m_achievementBadges[i]->setStatus(statuses[i]);
}

QFrame* AboutPage::makeCard(const QString& title)
{
    auto* card = new QFrame(this);
    card->setFrameShape(QFrame::StyledPanel);
    // 🔴 2026-11-01：必须设 objectName，否则 QSS 的 QFrame#card 规则命中不了它 ——
    //    卡片是透明的，整页文字直接压在壁纸上（浅色主题实测 2.28:1，几乎读不出）。
    //    这条规则在 light.qss/dark.qss 里都有，漏的是这边的 objectName。
    card->setObjectName(QStringLiteral("card"));
    card->setAttribute(Qt::WA_StyledBackground, true);
    auto* layout = new QVBoxLayout(card);
    layout->setContentsMargins(16, 14, 16, 14);
    layout->setSpacing(10);

    auto* label = new QLabel(title, card);
    label->setObjectName(QStringLiteral("groupHeader"));
    layout->addWidget(label);
    return card;
}

} // namespace kc::ui
