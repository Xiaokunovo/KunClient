#include "ui/pages/SettingsPage.h"

#include "kc/auth/AuthSession.h"
#include "kc/billing/SubscriptionService.h"
#include "kc/config/AppSettings.h"
#include "kc/diag/LogCollector.h"
#include "kc/diag/SessionLog.h"
#include "kc/update/UpdateService.h"
#include "kc/version.h"
#include "ui/MainShell.h"
#include "ui/dialogs/AppealDialog.h"
#include "ui/dialogs/LoginDialog.h"
#include "ui/dialogs/ThemedMessageBox.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/NotificationBar.h"
#include "ui/widgets/SegmentedControl.h"
#include "ui/widgets/UiKit.h"

#include <QApplication>
#include <QCheckBox>
#include <QColor>
#include <QComboBox>
#include <QDateTime>
#include <QDesktopServices>
#include <QDialog>
#include <QDir>
#include <QFile>
#include <QFileDialog>
#include <QSysInfo>
#include <QFrame>
#include <QHBoxLayout>
#include <QLabel>
#include <QPointer>
#include <QPushButton>
#include <QResizeEvent>
#include <QScrollArea>
#include <QSettings>
#include <QSpinBox>
#include <QStyle>
#include <QTextStream>
#include <QTimer>
#include <QUrl>
#include <QVBoxLayout>

namespace kc::ui {

SettingsPage::SettingsPage(QWidget* parent) : BasePage(parent)
{
    setObjectName(QStringLiteral("settingsPage"));
    setTitle(QStringLiteral("设置"));
    buildUi();
    loadFromSettings();
    // 订阅状态可能因外部动作变化（支付成功 / 兑换 / 试用 / 401 清态），
    // 账号卡里的那一行跟着刷，避免和订阅页显示不一致。
    connect(&kc::billing::SubscriptionService::instance(),
            &kc::billing::SubscriptionService::stateChanged, this,
            [this] { refreshSubscriptionRow(); });
}

void SettingsPage::onActivated() { loadFromSettings(); }

QFrame* SettingsPage::makeCard(const QString& title)
{
    // 兼容旧签名，内部改走 UiKit::Card（统一内边距与圆角，不再各页写一套）。
    auto* card = new Card(title, this);
    return card;
}

namespace {

/// 设置页的「行」：左标签 + 右控件（右对齐）。与 FieldRow 的区别是这里再叠一行
/// 说明文字（设置项几乎都需要一句「改了会怎样」）。
QWidget* settingRow(const QString& label, QWidget* control, const QString& hint, QWidget* parent)
{
    auto* host = new QWidget(parent);
    host->setObjectName(QStringLiteral("settingsRow"));
    auto* col = new QVBoxLayout(host);
    col->setContentsMargins(0, 2, 0, 2);
    col->setSpacing(3);

    auto* row = new FieldRow(label, control, host);
    col->addWidget(row);

    if (!hint.isEmpty()) {
        auto* h = new QLabel(hint, host);
        h->setObjectName(QStringLiteral("fieldHint"));
        // 说明文字缩进到标签列之后，和控件左边缘对齐，读起来是一个整体。
        auto* indent = new QHBoxLayout;
        indent->setContentsMargins(FieldRow::kDefaultLabelWidth + 12, 0, 0, 0);
        indent->setSpacing(0);
        h->setWordWrap(true);
        indent->addWidget(h);
        col->addLayout(indent);
    }
    return host;
}

} // namespace

void SettingsPage::buildUi()
{
    auto* root = new QVBoxLayout(this);
    root->setContentsMargins(0, 0, 0, 0);
    root->setSpacing(0);
    m_notify = new NotificationBar(this);
    root->addWidget(m_notify);

    auto* scroll = new QScrollArea(this);
    scroll->setWidgetResizable(true);
    scroll->setFrameShape(QFrame::NoFrame);
    scroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    auto* body = new QWidget(scroll);
    // 第二轮版式（2026-11）：两列从 QGridLayout 换成可翻向的 QHBoxLayout。
    // grid 的列在窄窗只会被压扁、不会自己堆叠；box 翻 direction 就是一列。
    // 阈值见 resizeEvent()：冒烟最窄档 1152（页面可用宽约 900）仍是两列，
    // 1280/1440 也照旧 —— 测试行为与改前完全一致，窄于此才上下堆叠。
    m_cols = new QHBoxLayout(body);
    m_cols->setContentsMargins(28, 4, 28, 16);
    m_cols->setSpacing(16);

    // 两列布局：左列「外观 + 刷机引擎」，右列「校验 + 诊断 + 账号 + 法务」。
    // 设置项多而单列会拉得很长，两列在 1280 宽下正好一屏；窄窗口由 resizeEvent()
    // 把 m_cols 翻成上下堆叠，而不是让 grid 把两列各自压扁。
    auto* leftCol = new QVBoxLayout;
    leftCol->setSpacing(16);
    auto* rightCol = new QVBoxLayout;
    rightCol->setSpacing(16);

    // ── 外观 ───────────────────────────────────────────────────────────────
    {
        auto* card = new Card(QString::fromUtf8(u8"外观"), body);
        card->setSubtitle(QString::fromUtf8(u8"主题与强调色，改完立即生效"));

        // 主题：分段控件（浅色 / 深色），比「切换 深色/浅色」按钮直观 ——
        // 按钮看不出当前处于哪一档，分段控件一眼就能看出。
        auto* seg = new SegmentedControl(card);
        seg->addItem(QString::fromUtf8(u8"浅色"), 0);
        seg->addItem(QString::fromUtf8(u8"深色"), 1);
        seg->setCurrentIndex(ThemeManager::instance().isDark() ? 1 : 0);
        seg->setFixedHeight(30);
        connect(seg, &SegmentedControl::currentIndexChanged, this, [this](int index) {
            if (m_loading) return;
            const bool dark = index == 1;
            if (auto* sh = MainShell::instance()) {
                QMetaObject::invokeMethod(sh, "applyTheme", Qt::DirectConnection,
                                          Q_ARG(bool, dark));
            } else {
                ThemeManager::instance().setDark(dark);
                if (qApp) ThemeManager::instance().apply(*qApp);
            }
        });
        card->bodyLayout()->addWidget(settingRow(QString::fromUtf8(u8"主题"), seg, QString(), card));

        // 强调色：8 个圆点 + 选中环。圆点直径 20，靠 QSS 的 border-radius 做圆。
        auto* accentRow = new QWidget(card);
        auto* ah = new QHBoxLayout(accentRow);
        ah->setContentsMargins(0, 0, 0, 0);
        ah->setSpacing(8);
        const QStringList colors = {QStringLiteral("#2563EB"), QStringLiteral("#0F9D58"),
            QStringLiteral("#E8590C"), QStringLiteral("#D92D20"), QStringLiteral("#8B5CF6"),
            QStringLiteral("#0891B2"), QStringLiteral("#111827")};
        for (const QString& col : colors) {
            auto* b = new QPushButton(accentRow);
            b->setFixedSize(22, 22);
            b->setCursor(Qt::PointingHandCursor);
            b->setToolTip(col);
            b->setProperty("accentHex", col);
            b->setObjectName(QStringLiteral("accentChip"));
            b->setCheckable(true);
            b->setStyleSheet(
                QStringLiteral("QPushButton#accentChip{background:%1;border-radius:11px;"
                               "border:2px solid transparent;}"
                               "QPushButton#accentChip:checked{border-color:%2;}"
                               "QPushButton#accentChip:hover{border-color:rgba(15,23,42,.28);}")
                    .arg(col, col));
            connect(b, &QPushButton::clicked, this, [this, col] { applyAccentColor(QColor(col)); });
            m_accentChips.push_back(b);
            ah->addWidget(b);
        }
        ah->addStretch();
        card->bodyLayout()->addWidget(
            settingRow(QString::fromUtf8(u8"强调色"), accentRow,
                       QString::fromUtf8(u8"只影响按钮、进度条、选中态与焦点环；语义色（成功/警告/危险）不跟着变"),
                       card));

        // 法务版本：原来单独占一张卡，其实它就是一行读数，并进外观卡更紧凑。
        m_legalState = new QLabel(QStringLiteral("-"), card);
        m_legalState->setObjectName(QStringLiteral("fieldValue"));
        card->bodyLayout()->addWidget(settingRow(QString::fromUtf8(u8"法务版本"), m_legalState,
                                                 QString(), card));

        leftCol->addWidget(card);
    }

    // ── 刷机引擎 ───────────────────────────────────────────────────────────
    {
        auto* card = new Card(QString::fromUtf8(u8"刷机引擎"), body);
        card->setSubtitle(QString::fromUtf8(u8"影响 MTK 串口速率与刷写并发度"));

        m_engineBaud = new QComboBox(card);
        for (int b : {115200, 230400, 460800, 921600}) {
            m_engineBaud->addItem(QString::number(b), b);
        }
        card->bodyLayout()->addWidget(settingRow(
            QString::fromUtf8(u8"MTK 串口波特率"), m_engineBaud,
            QString::fromUtf8(u8"部分机型在 921600 下握手更快；高速 EDL 走 USB bulk，不受此值影响"),
            card));

        m_engineThreads = new QSpinBox(card);
        m_engineThreads->setRange(0, 64);
        m_engineThreads->setSpecialValueText(QString::fromUtf8(u8"自动"));
        m_engineThreads->setFixedWidth(120);
        card->bodyLayout()->addWidget(settingRow(
            QString::fromUtf8(u8"工作线程数"), m_engineThreads,
            QString::fromUtf8(u8"自动 = 按 CPU 核数；影响校验、下载与解包，不影响刷写本身"), card));

        m_engineCompat = new QCheckBox(QString::fromUtf8(u8"兼容模式（牺牲速度换稳定）"), card);
        card->bodyLayout()->addWidget(m_engineCompat);
        m_preFlashBackup = new QCheckBox(QString::fromUtf8(u8"刷机前自动备份关键分区"), card);
        card->bodyLayout()->addWidget(m_preFlashBackup);

        leftCol->addWidget(card);
    }

    // ── EDL 校验 ───────────────────────────────────────────────────────────
    {
        auto* card = new Card(QString::fromUtf8(u8"EDL 通信与校验"), body);
        card->setSubtitle(QString::fromUtf8(u8"刷完自动回读，确认写进去的内容真的对"));

        m_edlPostVerify = new QComboBox(card);
        m_edlPostVerify->addItem(QString::fromUtf8(u8"关闭（最快）"), QStringLiteral("off"));
        m_edlPostVerify->addItem(QString::fromUtf8(u8"抽样校验（推荐）"), QStringLiteral("sample"));
        m_edlPostVerify->addItem(QString::fromUtf8(u8"全量采样（慢、更严格）"), QStringLiteral("full"));
        m_edlPostVerify->setToolTip(QString::fromUtf8(
            u8"抽样：首尾 + 分片边界 + 32 个随机点；全量：256 个随机点。\n"
            u8"两种都比对「读回内容的 SHA-256」与「源镜像同偏移的内容」，不再只验长度。"));
        card->bodyLayout()->addWidget(settingRow(
            QString::fromUtf8(u8"刷后校验"), m_edlPostVerify,
            QString::fromUtf8(u8"通信异常时会自动中止回读，不影响本次刷写结果的判定"), card));

        m_edlEraseWait = new QSpinBox(card);
        m_edlEraseWait->setRange(80, 500);
        m_edlEraseWait->setSingleStep(20);
        m_edlEraseWait->setSuffix(QStringLiteral(" ms"));
        m_edlEraseWait->setFixedWidth(120);
        m_edlEraseWait->setToolTip(QString::fromUtf8(
            u8"擦除后回读哨兵前的等待时间。UFS 的 UNMAP 是异步的：等得太短会把\n"
            u8"「还没落地」误判成「假擦除」。慢盘/偶发假擦除报错时调大到 400~500ms。"));
        card->bodyLayout()->addWidget(settingRow(
            QString::fromUtf8(u8"擦除等待"), m_edlEraseWait,
            QString::fromUtf8(u8"默认 350ms；慢盘上偶发「擦除失败」时可调大到 400~500ms"), card));

        rightCol->addWidget(card);
    }

    // ── 诊断与日志 ─────────────────────────────────────────────────────────
    {
        auto* card = new Card(QString::fromUtf8(u8"诊断与日志"), body);

        auto* openLog = new QPushButton(QString::fromUtf8(u8"打开日志目录"), card);
        setButtonRole(openLog, ButtonRole::Secondary, /*small=*/true);
        connect(openLog, &QPushButton::clicked, this, [] {
            QDesktopServices::openUrl(QUrl::fromLocalFile(kc::diag::SessionLog::logDir()));
        });

        auto* exportDiag = new QPushButton(QString::fromUtf8(u8"导出诊断信息"), card);
        setButtonRole(exportDiag, ButtonRole::Secondary, /*small=*/true);
        connect(exportDiag, &QPushButton::clicked, this, [this] {
            const QString path = QFileDialog::getSaveFileName(
                this, QString::fromUtf8(u8"导出诊断信息"), QStringLiteral("KunClient-diag.txt"),
                QStringLiteral("Text (*.txt)"));
            if (path.isEmpty()) return;
            // 没有独立的 exportDiagnostic API：这里用 collectRecentLogs（纯函数，按时间→新）
            // 拼最近日志 + 版本/系统信息一起写出去，口径与日志上传弹窗一致。
            const QVector<kc::diag::LogFileItem> files = kc::diag::collectRecentLogs();
            QFile out(path);
            const bool okOut = out.open(QIODevice::WriteOnly | QIODevice::Truncate | QIODevice::Text);
            if (okOut) {
                out.write(QByteArrayLiteral("KunClient 诊断信息\n版本: "));
                out.write(kc::kVersionString);
                out.write(QByteArrayLiteral("\n系统: "));
                out.write(QSysInfo::productType().toUtf8());
                out.write(QByteArrayLiteral(" "));
                out.write(QSysInfo::productVersion().toUtf8());
                out.write(QByteArrayLiteral("\n导出时间: "));
                out.write(QDateTime::currentDateTime().toString(Qt::ISODate).toUtf8());
                out.write(QByteArrayLiteral("\n\n"));
                for (const kc::diag::LogFileItem& item : files) {
                    out.write(QByteArrayLiteral("==== ") + item.name.toUtf8() +
                              QByteArrayLiteral(" ====\n"));
                    out.write(item.content);
                    out.write(QByteArrayLiteral("\n"));
                }
            }
            out.close();
            if (okOut) {
                m_notify->notify(
                    QString::fromUtf8(u8"已导出（含 %1 个日志）：").arg(files.size()) + path,
                    NotifyLevel::Success, 3000);
                return;
            }
            m_notify->notify(QString::fromUtf8(u8"导出失败：") + out.errorString(),
                             NotifyLevel::Error, 4000);
        });

        auto* btnRow = new QWidget(card);
        auto* bh = new QHBoxLayout(btnRow);
        bh->setContentsMargins(0, 0, 0, 0);
        bh->setSpacing(8);
        bh->addWidget(openLog);
        bh->addWidget(exportDiag);
        bh->addStretch(1);
        card->bodyLayout()->addWidget(btnRow);

        rightCol->addWidget(card);
    }

    // ── 账号 ───────────────────────────────────────────────────────────────
    {
        auto* card = new Card(QString::fromUtf8(u8"账号"), body);
        card->setSubtitle(QString::fromUtf8(u8"不登录也能刷机；云端更新与云端驱动才需要账号"));

        m_accountName = new QLabel(QStringLiteral("-"), card);
        m_accountName->setObjectName(QStringLiteral("fieldValue"));
        card->bodyLayout()->addWidget(
            settingRow(QString::fromUtf8(u8"当前账号"), m_accountName, QString(), card));

        // 订阅状态：与订阅页同源（SubscriptionService::entitlement），只读展示。
        m_subState = new QLabel(QString::fromUtf8(u8"未登录"), card);
        m_subState->setObjectName(QStringLiteral("subStateText"));
        m_subState->setProperty("tone", "idle");
        card->bodyLayout()->addWidget(settingRow(
            QString::fromUtf8(u8"订阅状态"), m_subState,
            QString::fromUtf8(u8"订阅方案、续费与兑换码在「订阅」页管理"), card));

        m_loginButton = new QPushButton(QString::fromUtf8(u8"登录"), card);
        setButtonRole(m_loginButton, ButtonRole::Primary, /*small=*/true);
        connect(m_loginButton, &QPushButton::clicked, this, &SettingsPage::openLoginDialog);

        m_manageSub = new QPushButton(QString::fromUtf8(u8"管理订阅"), card);
        setButtonRole(m_manageSub, ButtonRole::Secondary, /*small=*/true);
        connect(m_manageSub, &QPushButton::clicked, this, [] {
            // 订阅页已删除：改为弹订阅操作窗（同一入口，不再切页）。
            if (auto* shell = MainShell::instance()) {
                QMetaObject::invokeMethod(shell, "openSubscriptionDialog", Qt::DirectConnection);
            }
        });

        m_logoutButton = new QPushButton(QString::fromUtf8(u8"退出登录"), card);
        setButtonRole(m_logoutButton, ButtonRole::Secondary, /*small=*/true);
        connect(m_logoutButton, &QPushButton::clicked, this, [this] {
            kc::auth::AuthSession::instance().logout();
            // 登出必须同时清掉订阅权益与闸门快照，否则会出现「没登录但功能还开着」。
            kc::billing::SubscriptionService::instance().clearForLogout();
            refreshAccountRow();
            refreshSubscriptionRow();
            m_notify->notify(QString::fromUtf8(u8"已退出登录"), NotifyLevel::Info, 2000);
        });

        auto* accountBtns = new QWidget(card);
        auto* ah2 = new QHBoxLayout(accountBtns);
        ah2->setContentsMargins(0, 0, 0, 0);
        ah2->setSpacing(8);
        ah2->addWidget(m_manageSub);
        ah2->addWidget(m_loginButton);
        ah2->addWidget(m_logoutButton);
        ah2->addStretch(1);
        card->bodyLayout()->addWidget(accountBtns);

        rightCol->addWidget(card);
    }

    // stretch 各 1 = 两列等宽（原 grid 的 setColumnStretch）；AlignTop = 卡片
    // 顶部对齐、不把整列拉满（原 grid 的 AlignTop）。窄窗翻向后自动上下堆叠。
    m_cols->addLayout(leftCol, 1);
    m_cols->addLayout(rightCol, 1);
    scroll->setWidget(body);
    root->addWidget(scroll, 1);

    // ── 粘底保存条 ─────────────────────────────────────────────────────────
    // 为什么搬到页底而不是塞在「关于与法务」卡里：保存是全页动作，藏在最后一张
    // 卡片里意味着用户要滚到底才能保存，而改完外观后根本找不到保存按钮。
    auto* footer = new QFrame(this);
    footer->setObjectName(QStringLiteral("pageFooter"));
    auto* fl = new QHBoxLayout(footer);
    fl->setContentsMargins(28, 10, 28, 10);
    fl->setSpacing(10);

    auto* footerHint = new QLabel(
        QString::fromUtf8(u8"外观改动立即生效；刷机引擎与校验项需要点右侧保存"), footer);
    footerHint->setObjectName(QStringLiteral("pageFooterHint"));
    fl->addWidget(footerHint);
    fl->addStretch(1);

    auto* resetBtn = new QPushButton(QString::fromUtf8(u8"恢复默认"), footer);
    setButtonRole(resetBtn, ButtonRole::Ghost);
    connect(resetBtn, &QPushButton::clicked, this, [this] {
        m_engineBaud->setCurrentIndex(0);
        m_engineThreads->setValue(0);
        m_engineCompat->setChecked(false);
        m_preFlashBackup->setChecked(true);
        m_edlPostVerify->setCurrentIndex(1);
        m_edlEraseWait->setValue(350);
    });
    fl->addWidget(resetBtn);

    auto* saveBtn = new QPushButton(QString::fromUtf8(u8"保存设置"), footer);
    setButtonRole(saveBtn, ButtonRole::Primary);
    connect(saveBtn, &QPushButton::clicked, this, &SettingsPage::applyAndSave);
    fl->addWidget(saveBtn);

    root->addWidget(footer);
    registerNotifyBar(m_notify);
}

void SettingsPage::resizeEvent(QResizeEvent* event)
{
    BasePage::resizeEvent(event);
    if (!m_cols) return;

    // 第二轮版式：两列 → 窄窗上下堆叠。口径与 AndroidToolsPage 同一族：
    // 主窗最小 1152 时页面可用宽约 900（两列各 ~430 正常），所以阈值取 860 ——
    // 冒烟三档（1152/1280/1440）全在阈值之上，测试行为与改前一致；
    // 再窄（系统缩放 / 小屏）才翻成单列，避免设置卡被 grid 压扁。
    const bool narrow = width() < 860;
    const bool stacked = m_cols->direction() == QBoxLayout::TopToBottom;
    if (narrow == stacked) return;

    m_cols->setDirection(narrow ? QBoxLayout::TopToBottom : QBoxLayout::LeftToRight);
    m_cols->invalidate();
}

void SettingsPage::loadFromSettings()
{
    m_loading = true;
    auto& s = kc::AppSettings::current();
    if (m_engineBaud) {
        int idx = m_engineBaud->findData(s.engineMtkBaud);
        if (idx >= 0) m_engineBaud->setCurrentIndex(idx);
    }
    if (m_engineThreads) m_engineThreads->setValue(s.engineThreads);
    if (m_engineCompat) m_engineCompat->setChecked(s.engineCompatMode);
    if (m_preFlashBackup) m_preFlashBackup->setChecked(s.preFlashBackup);
    if (m_edlPostVerify) {
        const int idx = m_edlPostVerify->findData(s.edlPostFlashVerify.trimmed().toLower());
        m_edlPostVerify->setCurrentIndex(idx >= 0 ? idx : 1);   // 缺省 = 抽样
    }
    if (m_edlEraseWait) m_edlEraseWait->setValue(s.edlEraseSentinelWaitMs);
    if (m_legalState) m_legalState->setText(QString::number(s.legalAcceptedVersion));
    syncAccentChips();
    refreshAccountRow();
    refreshSubscriptionRow();
    m_loading = false;
}

void SettingsPage::persist()
{
    auto& s = kc::AppSettings::current();
    if (m_engineBaud) s.engineMtkBaud = m_engineBaud->currentData().toInt();
    if (m_engineThreads) s.engineThreads = m_engineThreads->value();
    if (m_engineCompat) s.engineCompatMode = m_engineCompat->isChecked();
    if (m_preFlashBackup) s.preFlashBackup = m_preFlashBackup->isChecked();
    if (m_edlPostVerify) {
        const QString mode = m_edlPostVerify->currentData().toString();
        if (mode == QLatin1String("off") || mode == QLatin1String("sample") ||
            mode == QLatin1String("full")) {
            s.edlPostFlashVerify = mode;
        }
    }
    if (m_edlEraseWait) {
        // 与 AppSettings::load() 的钳制口径一致（80~500），避免界面存进越界值。
        s.edlEraseSentinelWaitMs = qBound(80, m_edlEraseWait->value(), 500);
    }
    s.save();
    s.applyRuntime();
}

void SettingsPage::applyAndSave()
{
    persist();
    if (m_notify) m_notify->notify(QString::fromUtf8(u8"设置已保存"), NotifyLevel::Success, 2000);
}

void SettingsPage::applyAccentColor(const QColor& c)
{
    auto& s = kc::AppSettings::current();
    s.accentColor = c.isValid() ? c.name(QColor::HexRgb).toUpper() : QString();
    ThemeManager::instance().setAccent(c);
    if (qApp) ThemeManager::instance().apply(*qApp);
    s.save();
    syncAccentChips();
}

void SettingsPage::syncAccentChips()
{
    const QString cur = kc::AppSettings::current().accentColor.toUpper();
    for (auto* b : m_accentChips) {
        if (!b) continue;
        b->setChecked(cur == b->property("accentHex").toString().toUpper());
    }
}

void SettingsPage::refreshSubscriptionRow()
{
    if (!m_subState) return;

    const bool loggedIn = kc::auth::AuthSession::instance().isLoggedIn();
    const auto entitlement = kc::billing::SubscriptionService::instance().entitlement();

    QString text;
    const char* tone = "idle";
    if (!loggedIn) {
        text = QString::fromUtf8(u8"未登录");
    } else if (entitlement.isTrial()) {
        text = QString::fromUtf8(u8"试用中");
        if (entitlement.daysLeft > 0) text += QString::fromUtf8(u8"（剩 %1 天）").arg(entitlement.daysLeft);
        tone = "accent";
    } else if (entitlement.isActive()) {
        text = QString::fromUtf8(u8"订阅中");
        if (!entitlement.planName.isEmpty()) text += QStringLiteral(" · ") + entitlement.planName;
        if (entitlement.daysLeft > 0) text += QString::fromUtf8(u8"（剩 %1 天）").arg(entitlement.daysLeft);
        tone = "ok";
    } else if (entitlement.status == QLatin1String("expired")
               || (entitlement.periodEndMs > 0
                   && entitlement.periodEndMs <= QDateTime::currentMSecsSinceEpoch())) {
        text = QString::fromUtf8(u8"已过期");
        tone = "warn";
    } else {
        text = QString::fromUtf8(u8"未订阅");
    }

    m_subState->setText(text);
    m_subState->setProperty("tone", QString::fromLatin1(tone));
    m_subState->style()->unpolish(m_subState);
    m_subState->style()->polish(m_subState);
    m_subState->update();
}

void SettingsPage::refreshAccountRow()
{
    if (!m_accountName) return;
    auto& a = kc::auth::AuthSession::instance();
    const bool loggedIn = a.isLoggedIn();
    m_accountName->setText(loggedIn ? a.username() : QString::fromUtf8(u8"未登录"));
    // 未登录 → 显示「登录」；已登录 → 显示「退出登录」。两个按钮互斥显隐，
    // 避免出现「已登录还能点登录 / 未登录却有一个退出按钮」这种自相矛盾的状态。
    if (m_loginButton) m_loginButton->setVisible(!loggedIn);
    if (m_logoutButton) m_logoutButton->setVisible(loggedIn);
}

void SettingsPage::openLoginDialog()
{
    auto& session = kc::auth::AuthSession::instance();
    if (session.isLoggedIn()) {
        refreshAccountRow();
        return;
    }

    kc::ui::LoginDialog login(this);
    QPointer<kc::ui::LoginDialog> guard(&login);

    // 三种登录方式共用同一套结果回流：成功 → reportLoginSuccess，封禁 → 申诉入口，
    // 其余 → 内联红字。回调捕 QPointer 而不是裸引用：登录是异步的，用户可能在
    // 网络回包前就把窗口关了（窗口析构后裸引用必悬垂）。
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

    if (login.exec() == QDialog::Accepted) {
        refreshAccountRow();
        // 登录响应里已经带了下发的 entitlement：先同步再刷新，避免等网络那几秒
        // 被订阅闸门误拦（例如用户登录后立刻点云端功能）。
        auto& subscription = kc::billing::SubscriptionService::instance();
        subscription.syncFromSession();
        subscription.refresh();
        refreshSubscriptionRow();
        if (m_notify) m_notify->notify(QString::fromUtf8(u8"登录成功"), NotifyLevel::Success, 2000);
    }
}

} // namespace kc::ui
