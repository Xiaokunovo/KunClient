#include "ui/pages/DeviceHomePage.h"

#include "kc/auth/MembershipService.h"
#include "kc/devices/DeviceWatcher.h"
#include "kc/devices/UsbDeviceNotifier.h"
#include "kc/diag/FlashHistory.h"
#include "kc/tools/PlatformToolsManager.h"
#include "kc/tools/ResourcePack.h"
#include "ui/widgets/AppIcons.h"
#include "ui/dialogs/HealthReportDialog.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/LogView.h"
#include "ui/widgets/NotificationBar.h"
#include "ui/widgets/UiKit.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QDesktopServices>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QFont>
#include <QFrame>
#include <QFontMetrics>
#include <QGridLayout>
#include <QHBoxLayout>
#include <QHeaderView>
#include <QLabel>
#include <QMenu>
#include <QProcess>
#include <QPushButton>
#include <QScreen>
#include <QRegularExpression>
#include <QRunnable>
#include <QScrollArea>
#include <QStackedWidget>
#include <QTableWidget>
#include <QThreadPool>
#include <QTimer>
#include <QUrl>
#include <QVBoxLayout>

#include <functional>

namespace kc::ui {
namespace {

/// 从最近一轮读数里拼一份「体检报告」输入。读数在这里是**未截断的原始值**
/// （"78%"、"2026-09-05"、df 的原始输出…），解析不出来的维度一律传 -1 =
/// 报告里按「未知（中性 70 分）」计。
///
/// 2026-11-18：改为直接吃 m_lastInfo，而不是从界面标签回读 —— 型号 / 电量 /
/// 分辨率 已从键值网格里删掉（面板顶部四块读数砖已经展示），再按标签找就找不到了。
kc::ui::HealthReportInput gatherHealthInput(const QHash<QString, QString>& info)
{
    const auto textOf = [&info](const QString& key) -> QString {
        const QString text = info.value(key).trimmed();
        return (text == QStringLiteral("-")) ? QString() : text;
    };

    kc::ui::HealthReportInput in;
    QString model = textOf(QStringLiteral("型号"));
    if (model.isEmpty()) model = textOf(QStringLiteral("产品名"));
    in.model = model.isEmpty() ? QStringLiteral("未知设备") : model;

    // 电量："78%" → 78
    const QRegularExpression intRe(QStringLiteral("(\\d+)"));
    if (const auto m = intRe.match(textOf(QStringLiteral("电量"))); m.hasMatch())
        in.batteryLevel = m.captured(1).toInt();

    // 安全补丁："2026-09-05" → 2026
    const QRegularExpression yearRe(QStringLiteral("^(\\d{4})"));
    if (const auto m = yearRe.match(textOf(QStringLiteral("安全补丁"))); m.hasMatch())
        in.securityPatchYear = m.captured(1).toInt();

    // Root 状态：「已获取 Root」/「未 Root」
    const QString root = textOf(QStringLiteral("Root 状态"));
    if (root.contains(QStringLiteral("已获取"))) in.rootKnown = 1;
    else if (root.contains(QStringLiteral("未"))) in.rootKnown = 0;

    // 存储空间：df /data 原始输出，抠 "blocks used available use%"
    const QRegularExpression dfRe(QStringLiteral("(\\d+)\\s+(\\d+)\\s+(\\d+)\\s+(\\d+)%"));
    if (const auto m = dfRe.match(textOf(QStringLiteral("存储空间"))); m.hasMatch()) {
        const double total = m.captured(1).toDouble();
        const double avail = m.captured(3).toDouble();
        if (total > 0) in.storageFreePercent = int(avail * 100.0 / total);
    }

    // 引导状态：「已锁定」/「已解锁」
    const QString boot = textOf(QStringLiteral("引导状态"));
    if (boot.contains(QStringLiteral("解锁"))) in.bootloaderLocked = 0;
    else if (boot.contains(QStringLiteral("锁定"))) in.bootloaderLocked = 1;

    return in;
}

/// 把一段函数体丢进全局线程池（等价 C# 的 Task.Run）。
class LambdaTask : public QRunnable {
public:
    explicit LambdaTask(std::function<void()> fn) : m_fn(std::move(fn)) { setAutoDelete(true); }
    void run() override { m_fn(); }

private:
    std::function<void()> m_fn;
};

/// 就绪检查的本地探测（纯只读，worker 线程可调）：
/// 平台工具 = 四件套是否齐全（**不**触发云端下载）；scrcpy = 云端/随包下载链路的
/// 统一口径 —— 缓存目录 → exe/scrcpy → exe/resources/scrcpy → exe 根目录递归找
/// scrcpy.exe（与投屏页 / 「下载资源包」完全一致，不会出现「投屏页已就绪、
/// 首页却显示缺失」的两口径）。
/// toolsError 可空；两项都 ok 时 *toolsError 内容无意义。
void probeReadiness(bool* toolsOk, bool* scrcpyOk, QString* toolsError)
{
    // 平台工具：本地四件套检查（**不**触发云端下载 —— 进页面不该偷偷拉 20 MB）。
    const bool tools = ::kc::PlatformToolsManager::platformToolsReady(toolsError);

    // scrcpy：递归探测（缓存目录里云端解压出来的顶层文件夹也能命中）。
    const bool scrcpy = !::kc::tools::findLocalScrcpy().isEmpty();

    if (toolsOk) *toolsOk = tools;
    if (scrcpyOk) *scrcpyOk = scrcpy;
}

/// adb / fastboot 一律走**随包平台工具**（与其它页一致），随包缺失才回落 PATH。
/// 之前本页直接跑裸命令名，等于把「能不能检测到设备」交给用户的 PATH ——
/// 随包工具明明在，PATH 里没有就永远显示「未连接」。
QString toolPath(const QString& program)
{
    static const QString adb = ::kc::PlatformToolsManager().adbPath();
    static const QString fastboot = ::kc::PlatformToolsManager().fastbootPath();
    if (program == QLatin1String("adb") && QFile::exists(adb)) return adb;
    if (program == QLatin1String("fastboot") && QFile::exists(fastboot)) return fastboot;
    return program;
}

/// 起进程前的组件完整性检查：adb.exe 缺同目录 AdbWinApi.dll 时 Windows 会弹
/// 系统错误框，而本页每 5 秒探一轮 → 弹窗关了又冒。组件不齐直接当「没探到」。
bool toolReady(const QString& exePath)
{
    const QFileInfo info(exePath);
    if (!info.isAbsolute()) return true;   // 走 PATH 的裸命令名，无法预检
    return ::kc::PlatformToolsManager::ensureBinaryReady(exePath, nullptr);
}

/// 执行一条外部命令并返回合并后的 stdout（超时 / 失败返回空串）。
/// 与 C# RunCommand 等价：进程不存在时静默返回空（不抛）。
QString runCommand(const QString& program, const QStringList& args, int timeoutMs = 4000)
{
    const QString exe = toolPath(program);
    if (!toolReady(exe)) return {};

    QProcess process;
    process.setProcessChannelMode(QProcess::MergedChannels);
    process.start(exe, args);
    if (!process.waitForStarted(1500)) return {};
    if (!process.waitForFinished(timeoutMs)) {
        process.kill();
        process.waitForFinished(500);
    }
    return QString::fromUtf8(process.readAllStandardOutput()).trimmed();
}

bool processExists(const QString& program)
{
    const QString exe = toolPath(program);
    if (!toolReady(exe)) return false;

    QProcess process;
    process.start(exe, { QStringLiteral("--version") });
    return process.waitForStarted(800);
}

/// getprop 输出里按 key 取一行值（行格式：[key]: [value]）。
QString getProp(const QString& props, const QString& key)
{
    for (const QString& rawLine : props.split(QLatin1Char('\n'))) {
        const QString line = rawLine.trimmed();
        if (!line.startsWith(QStringLiteral("[") + key)) continue;
        const int close = line.indexOf(QStringLiteral("]:"));
        if (close < 0) continue;
        return line.mid(close + 2).trimmed();
    }
    return {};
}

/// `MemTotal:        7657472 kB` → `7478 MB`（取 kB 数 / 1024）。
QString parseRamMb(const QString& memInfo)
{
    if (memInfo.isEmpty()) return {};
    const QStringList parts = memInfo.split(QRegularExpression(QStringLiteral("[\\s\\t]+")),
                                            Qt::SkipEmptyParts);
    for (const QString& part : parts) {
        bool ok = false;
        const qint64 kb = part.toLongLong(&ok);
        if (ok && kb > 1024) return QStringLiteral("%1 MB").arg(kb / 1024);
    }
    return {};
}

/// `wm size` 输出 `Physical size: 1080x2400`（还可能有 Override 行）→ 取最后一组。
QString parseResolution(const QString& wmSize)
{
    if (wmSize.isEmpty()) return {};
    static const QRegularExpression re(QStringLiteral("(\\d{3,5})\\s*x\\s*(\\d{3,5})"));
    QRegularExpressionMatch last;
    auto it = re.globalMatch(wmSize);
    while (it.hasNext()) last = it.next();
    if (!last.hasMatch()) return {};
    return QStringLiteral("%1 × %2").arg(last.captured(1), last.captured(2));
}

} // namespace

DeviceHomePage::DeviceHomePage(QWidget* parent)
    : BasePage(parent)
{
    setTitle(QStringLiteral("主页"));

    buildUi();

    // USB 插拔一次物理变化会连发多条 PnP 事件，去抖到 600ms 只触发一轮探测。
    m_usbDebounce = new QTimer(this);
    m_usbDebounce->setSingleShot(true);
    m_usbDebounce->setInterval(600);
    connect(m_usbDebounce, &QTimer::timeout, this, [this] { refreshAsync(); });

    // 自动刷新（5s 一轮）：**默认开启** —— 进页即刷、5 秒一轮、退页即停
    // （2026-11-14：去掉手动/自动双按钮，改成纯常驻自动刷新）。
    m_autoRefresh = new QTimer(this);
    m_autoRefresh->setInterval(5000);
    connect(m_autoRefresh, &QTimer::timeout, this, [this] { refreshAsync(); });

    m_watcher = new DeviceWatcher(this);

    // USB 插拔钩子：设备切模式时自动重探（仅在页面可见时生效）。
    if (auto* notifier = UsbDeviceNotifier::instance()) {
        notifier->initialize();
        connect(notifier, &UsbDeviceNotifier::deviceChanged, this, [this] {
            if (!isVisible()) return;
            m_usbDebounce->start();
        });
    }
}

DeviceHomePage::~DeviceHomePage()
{
    // 🔴 2026-11 修复（关闭窗口必崩 0xC0000005）：
    //
    //    ① 本页 onActivated() 就 refreshAsync()，任务在全局线程池里跑
    //       adb/fastboot（单条最长 4s）。关窗时任务往往还在跑，里面 detect()
    //       会摸 m_watcher / m_infoValues 等成员 —— 先等池子清空再析构。
    //
    //    ② 更关键的一条：本页把 refreshHistory() 里表格 model 的信号连到了
    //       「空态/表格互斥」的回调上。QTableWidget 析构时内部 QTableModel 会
    //       再发一次 modelReset，而此刻本页的 QStackedWidget 已在析构 ——
    //       回调里去 setCurrentWidget 就是 use-after-free。
    //       gdb 回溯：QStackedLayout::currentWidget ← modelReset ← ~QTableModel
    //                 ← deleteChildren ← ~QStackedWidget ← ~DeviceHomePage。
    //       在派生类析构的最前面把表格 model 的信号直接断开（**只断这一条链**，
    //       不要用无参 disconnect() —— 那会连 QObject::destroyed 一起断掉，
    //       Qt 会打印 "wildcard call disconnects from destroyed signal" 警告）。
    if (m_historyTable) {
        if (QAbstractItemModel* model = m_historyTable->model()) {
            disconnect(model, nullptr, this, nullptr);
        }
    }
    QThreadPool::globalInstance()->waitForDone(8000);
}

void DeviceHomePage::contributeHeaderActions(QHBoxLayout* actions)
{
    // 页头已按用户反馈整体删除（MainShell::refreshPageHeader 是空实现），
    // 「命令行 ›」已收进左面板标题行的「更多」菜单（buildUi）。保留空实现维持契约；
    // 不要在这里再创建第二个「命令行 ›」。
    Q_UNUSED(actions);
}

void DeviceHomePage::buildUi()
{
    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(16, 10, 16, 10);
    layout->setSpacing(10);

    // 页面内通知条（BasePage 通过 registerNotifyBar 取用）。
    m_notify = new NotificationBar(this);
    m_notify->hide();
    registerNotifyBar(m_notify);
    layout->addWidget(m_notify);

    // ─────────────────────────────────────────────────────────────────────
    //  2026-11-18 重排版：单栏沉浸式（取消左右两栏）。
    //  通栏横幅 Hero → 四块读数砖 → 读数列表（有值才显示）→ 可折叠的「快捷操作」
    //  → 就绪检查 → 最近刷机 → 执行日志。整页纵向可滚（横向永远关闭）。
    // ─────────────────────────────────────────────────────────────────────
    auto* scroll = new QScrollArea(this);
    scroll->setWidgetResizable(true);
    scroll->setFrameShape(QFrame::NoFrame);
    scroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    scroll->setObjectName(QStringLiteral("homeScroll"));

    auto* host = new QWidget;
    host->setObjectName(QStringLiteral("homeHost"));
    auto* body = new QVBoxLayout(host);
    body->setContentsMargins(0, 0, 0, 0);
    body->setSpacing(10);
    scroll->setWidget(host);

    // ═════════ 通栏横幅 Hero（随模式着色）═════════
    //  2026-11-18：不再是「卡片里的一行」，而是整宽横幅：圆形字形 + 模式大字 +
    //  连接药丸 + 提示，右侧顶部是「更多」菜单（体检报告 / 命令行 / 设备管理器）。
    auto* banner = new QFrame(host);
    banner->setObjectName(QStringLiteral("homeBanner"));
    auto* bannerLayout = new QHBoxLayout(banner);
    bannerLayout->setContentsMargins(18, 16, 18, 16);
    bannerLayout->setSpacing(16);

    auto* moreButton = new QPushButton(QStringLiteral("更多"), banner);
    setButtonRole(moreButton, ButtonRole::Ghost, /*small=*/true);
    moreButton->setToolTip(QStringLiteral("更多操作：命令行 / 体检报告 / 设备管理器"));
    moreButton->setCursor(Qt::PointingHandCursor);
    connect(moreButton, &QPushButton::clicked, this, [this, moreButton] {
        QMenu menu(moreButton);
        menu.setObjectName(QStringLiteral("homeMoreMenu"));
        const QColor iconColor = ThemeManager::instance().color(ColorToken::TextMuted);
        menu.addAction(QIcon(appIconPixmap(AppIcon::Terminal, iconColor, 16)),
                       QStringLiteral("命令行  ›"), [this] {
                           emit navigationRequested(QStringLiteral("CommandConsole"));
                       });
        menu.addAction(QIcon(appIconPixmap(AppIcon::Info, iconColor, 16)),
                       QStringLiteral("体检报告"), [this] {
                           HealthReportDialog dialog(gatherHealthInput(m_lastInfo), this);
                           dialog.exec();
                       });
        menu.addSeparator();
        menu.addAction(QIcon(appIconPixmap(AppIcon::Toolbox, iconColor, 16)),
                       QStringLiteral("打开设备管理器"), [this] { openDeviceManager(); });
        const QSize menuSize = menu.sizeHint();
        const QPoint below =
            moreButton->mapToGlobal(QPoint(0, moreButton->height() + 4));
        const QPoint above = moreButton->mapToGlobal(QPoint(0, -menuSize.height() - 4));
        const QScreen* screen = moreButton->screen();
        const QRect belowRect(below, menuSize);
        menu.popup(screen && !screen->availableGeometry().contains(belowRect) ? above : below);
    });

    // ── 设备身份区：大圆形手机字形（随模式着色）+ 模式大字 ─────────────────
    //  模式色是这横幅的视觉锚点：已连上什么「一眼可见」，比一行小字强得多。
    auto* heroPanel = new QFrame(banner);
    heroPanel->setObjectName(QStringLiteral("deviceHeroPanel"));
    auto* heroRow = new QHBoxLayout(heroPanel);
    heroRow->setContentsMargins(0, 0, 0, 0);
    heroRow->setSpacing(14);

    m_glyph = new QLabel(heroPanel);
    m_glyph->setObjectName(QStringLiteral("deviceGlyph"));
    m_glyph->setProperty("tone", QStringLiteral("idle"));
    m_glyph->setFixedSize(72, 72);
    m_glyph->setAlignment(Qt::AlignCenter);
    m_glyph->setPixmap(appIconPixmap(AppIcon::Phone,
                                     ThemeManager::instance().color(ColorToken::TextMuted), 40));
    heroRow->addWidget(m_glyph, 0, Qt::AlignVCenter);

    auto* heroText = new QVBoxLayout;
    heroText->setContentsMargins(0, 0, 0, 0);
    heroText->setSpacing(6);
    m_modeLabel = new QLabel(QStringLiteral("未连接"), heroPanel);
    m_modeLabel->setObjectName(QStringLiteral("heroModeLabel"));
    heroText->addWidget(m_modeLabel);
    auto* pillRow = new QHBoxLayout;
    pillRow->setSpacing(8);
    m_connPill = new StatusPill(QStringLiteral("未连接"), Tone::Idle, heroPanel);
    pillRow->addWidget(m_connPill);
    // 解锁状态：hero 横幅上「一眼可见」的第二个药丸；只有有结论时才显示。
    m_unlockPill = new StatusPill(QStringLiteral("BL 状态"), Tone::Idle, heroPanel);
    m_unlockPill->setToolTip(QStringLiteral("Bootloader 解锁状态"));
    m_unlockPill->hide();
    pillRow->addWidget(m_unlockPill);
    pillRow->addStretch(1);
    heroText->addLayout(pillRow);
    m_hintLabel = new QLabel(heroPanel);
    m_hintLabel->setObjectName(QStringLiteral("deviceHintLabel"));
    m_hintLabel->setWordWrap(true);
    heroText->addWidget(m_hintLabel);
    heroRow->addLayout(heroText, 1);

    bannerLayout->addWidget(heroPanel, 1);
    bannerLayout->addWidget(moreButton, 0, Qt::AlignTop);
    body->addWidget(banner);

    // ── 四块读数砖（1×4 通栏横排）：型号 / Android / 电量 / 分辨率 ───────────
    auto* vitals = new QGridLayout;
    vitals->setHorizontalSpacing(12);
    vitals->setVerticalSpacing(8);
    m_modelTile = new StatTile(QStringLiteral("设备型号"), host);
    m_modelTile->setValue(QStringLiteral("-"));
    m_androidTile = new StatTile(QStringLiteral("Android 版本"), host);
    m_androidTile->setValue(QStringLiteral("-"));
    m_batteryTile = new StatTile(QStringLiteral("电量"), host);
    m_batteryTile->setValue(QStringLiteral("-"));
    m_resolutionTile = new StatTile(QStringLiteral("分辨率"), host);
    m_resolutionTile->setValue(QStringLiteral("-"));
    vitals->addWidget(m_modelTile, 0, 0);
    vitals->addWidget(m_androidTile, 0, 1);
    vitals->addWidget(m_batteryTile, 0, 2);
    vitals->addWidget(m_resolutionTile, 0, 3);
    for (int c = 0; c < 4; ++c) vitals->setColumnStretch(c, 1);
    body->addLayout(vitals);

    // ── 读数列表（有值才显示；按 键值对 逐行列出）─────────────
    auto* infoEmptyHint = new QLabel(QStringLiteral("连接设备后显示详细读数"), host);
    infoEmptyHint->setObjectName(QStringLiteral("cardHint"));
    infoEmptyHint->setWordWrap(true);
    m_infoEmptyHint = infoEmptyHint;
    body->addWidget(infoEmptyHint);

    // 读数区：由卡内滚动列表承载（见 buildInfoSection），有值才显示。
    body->addWidget(buildInfoSection());

    // ═════════ 快捷操作（合折叠：默认收起，点展开）═════════
    auto* quick = new Card(QStringLiteral("快捷操作"), host);
    quick->setSubtitle(QStringLiteral("按当前模式自动下发 adb / fastboot"));
    // 通道提示：applyMode 动态刷新，放标题行右侧，让「自动选通道」这件事可见。
    m_modeNote = new QLabel(QStringLiteral("未检测到设备"), quick);
    m_modeNote->setObjectName(QStringLiteral("cardHint"));
    quick->actionLayout()->addWidget(m_modeNote);

    auto* tileGrid = new QGridLayout;
    tileGrid->setHorizontalSpacing(8);
    tileGrid->setVerticalSpacing(8);
    quick->bodyLayout()->setSpacing(8);
    int tileIndex = 0;
    const auto iconColor = ThemeManager::instance().color(ColorToken::TextMuted);
    const auto addTile = [&](AppIcon icon, const QString& label, const QString& tip,
                             const std::function<void()>& onClick) {
        auto* tile = new QPushButton(label, quick->body());
        tile->setObjectName(QStringLiteral("opTile"));
        tile->setCursor(Qt::PointingHandCursor);
        tile->setIcon(QIcon(appIconPixmap(icon, iconColor, 18)));
        tile->setIconSize(QSize(18, 18));
        tile->setToolTip(tip);
        // 🔴 高度由 QSS 的 `min-height` 决定，**不要**用 setFixedHeight()：
        //    样式表里有 min-height 时 QStyleSheetStyle 会接管尺寸约束，
        //    setFixedHeight 会被无声忽略（2026-10-16 实测：设了 58px 仍渲染 20px）。
        connect(tile, &QPushButton::clicked, this, onClick);
        tileGrid->addWidget(tile, tileIndex / 3, tileIndex % 3);
        ++tileIndex;
        return tile;
    };

    addTile(AppIcon::Bolt, QStringLiteral("重启系统"),
            QStringLiteral("ADB: adb reboot　/　Fastboot: fastboot reboot"),
            [this] { runDeviceOp(DeviceOp::Reboot); });
    addTile(AppIcon::Package, QStringLiteral("重启Recovery"),
            QStringLiteral("ADB: adb reboot recovery　/　Fastboot: fastboot reboot recovery"),
            [this] { runDeviceOp(DeviceOp::RebootRecovery); });
    addTile(AppIcon::Cpu, QStringLiteral("重启Bootloader"),
            QStringLiteral("ADB: adb reboot bootloader　/　Fastboot: fastboot reboot-bootloader"),
            [this] { runDeviceOp(DeviceOp::RebootBootloader); });
    addTile(AppIcon::Chip, QStringLiteral("重启EDL"),
            QStringLiteral("ADB: adb reboot edl　/　Fastboot: fastboot reboot-edl"),
            [this] { runDeviceOp(DeviceOp::RebootEdl); });
    addTile(AppIcon::Layers, QStringLiteral("重启FastbootD"),
            QStringLiteral("ADB: adb reboot fastboot　/　Fastboot: fastboot reboot fastboot"),
            [this] { runDeviceOp(DeviceOp::RebootFastbootD); });
    addTile(AppIcon::Terminal, QStringLiteral("免BL进EDL"),
            QStringLiteral("ADB: adb reboot edl　/　Fastboot: fastboot oem edl + reboot edl"),
            [this] { runDeviceOp(DeviceOp::EnterEdl); });

    for (int c = 0; c < 3; ++c) tileGrid->setColumnStretch(c, 1);
    for (int r = 0; r < 2; ++r) tileGrid->setRowStretch(r, 1);
    quick->bodyLayout()->addLayout(tileGrid);

    // Fastboot 专用：只这两个动作是 Fastboot-only 的，单独归一行，
    // 不进通用瓦片网格（与 ADB 动作混排会让「该点哪行」变回问题）。
    quick->bodyLayout()->addWidget(makeSeparator(quick->body()));
    auto* fastbootRow = new QHBoxLayout;
    fastbootRow->setSpacing(8);
    auto* fastbootLabel = new QLabel(QStringLiteral("Fastboot 专用"), quick->body());
    fastbootLabel->setObjectName(QStringLiteral("cardHint"));
    fastbootRow->addWidget(fastbootLabel);
    auto* unlockBtn = new QPushButton(QStringLiteral("解锁 BL"), quick->body());
    setButtonRole(unlockBtn, ButtonRole::Secondary, /*small=*/true);
    unlockBtn->setToolTip(QStringLiteral("仅 Fastboot 模式：fastboot oem unlock"));
    connect(unlockBtn, &QPushButton::clicked, this, [this] { runDeviceOp(DeviceOp::UnlockBl); });
    auto* bootStateBtn = new QPushButton(QStringLiteral("查看引导状态"), quick->body());
    setButtonRole(bootStateBtn, ButtonRole::Secondary, /*small=*/true);
    bootStateBtn->setToolTip(QStringLiteral("仅 Fastboot 模式：fastboot getvar unlocked"));
    connect(bootStateBtn, &QPushButton::clicked, this, [this] { runDeviceOp(DeviceOp::BootState); });
    fastbootRow->addSpacing(4);
    fastbootRow->addWidget(unlockBtn);
    fastbootRow->addWidget(bootStateBtn);
    fastbootRow->addStretch(1);
    quick->bodyLayout()->addLayout(fastbootRow);
    // 合折叠：标题行常驻，默认收起，点击展开 —— 不占一屏，又不把常用动作藏死。
    quick->setCollapsible();
    quick->setCollapsed(true);
    body->addWidget(quick);

    // ── 就绪检查：横向双轨（名 + 药丸一行， hint 一行），比竖排省一半高度 ──
    auto* ready = new Card(QStringLiteral("就绪检查"), host);
    ready->setSubtitle(QString());   // 一屏优先：标题自解释，副标题不占行高
    m_readinessButton = new QPushButton(QStringLiteral("重新检查"), ready);
    setButtonRole(m_readinessButton, ButtonRole::Ghost, /*small=*/true);
    connect(m_readinessButton, &QPushButton::clicked, this, [this] { refreshReadinessAsync(); });
    ready->actionLayout()->addWidget(m_readinessButton);
    // 一键补齐入口：缺什么下什么（platform-tools 随包/云端 + scrcpy 云端）。
    // 两个都齐时隐藏 —— 不给一个「点了也没事」的常驻按钮。
    m_downloadPackButton = new QPushButton(QStringLiteral("下载资源包"), ready);
    setButtonRole(m_downloadPackButton, ButtonRole::Primary, /*small=*/true);
    m_downloadPackButton->setToolTip(
        QStringLiteral("platform-tools / scrcpy 缺失时，从云端一次补齐（约 16 MB）"));
    connect(m_downloadPackButton, &QPushButton::clicked, this,
            [this] { downloadResourcePackAsync(); });
    ready->actionLayout()->addWidget(m_downloadPackButton);

    auto* readyRow = new QHBoxLayout;
    readyRow->setContentsMargins(0, 0, 0, 0);
    readyRow->setSpacing(12);
    const auto addCheck = [&](const QString& name, const QString& checkingHint,
                              StatusPill** pill, QLabel** hint) {
        auto* group = new QVBoxLayout;
        group->setContentsMargins(0, 0, 0, 0);
        group->setSpacing(4);
        auto* line = new QHBoxLayout;
        line->setSpacing(8);
        auto* nameLabel = new QLabel(name, ready->body());
        nameLabel->setObjectName(QStringLiteral("fieldLabel"));
        *pill = new StatusPill(QStringLiteral("检查中"), Tone::Idle, ready->body());
        line->addWidget(nameLabel);
        line->addWidget(*pill);
        line->addStretch(1);
        group->addLayout(line);
        *hint = new QLabel(checkingHint, ready->body());
        (*hint)->setObjectName(QStringLiteral("cardHint"));
        (*hint)->setWordWrap(true);
        group->addWidget(*hint);
        readyRow->addLayout(group, 1);
    };
    addCheck(QStringLiteral("platform-tools"), QStringLiteral("正在检查 adb / fastboot…"),
             &m_toolsPill, &m_toolsHint);
    addCheck(QStringLiteral("scrcpy"), QStringLiteral("正在检查投屏程序…"),
             &m_scrcpyPill, &m_scrcpyHint);
    ready->bodyLayout()->addLayout(readyRow);
    body->addWidget(ready);

    // ── 最近刷机：FlashHistory 前 5 条（时间 / 操作 / 结果 / 耗时）─────────
    //  stretch=1 吸收右列多余高度：左右两列等高，视觉收口在底部一条线。
    auto* recent = new Card(QStringLiteral("最近刷机"), host);
    // 不挂副标题：紧凑优先，完整记录在刷机页（EDL 页头已有同样指引）。
    recent->setSubtitle(QString());

    m_historyStack = new QStackedWidget(recent->body());
    m_historyStack->setObjectName(QStringLiteral("historyStack"));

    m_historyTable = new QTableWidget(0, 4, m_historyStack);
    m_historyTable->setObjectName(QStringLiteral("historyTable"));
    m_historyTable->setHorizontalHeaderLabels(
        { QStringLiteral("时间"), QStringLiteral("操作"), QStringLiteral("结果"),
          QStringLiteral("耗时") });
    m_historyTable->verticalHeader()->setVisible(false);
    m_historyTable->verticalHeader()->setDefaultSectionSize(22);
    m_historyTable->setSelectionBehavior(QAbstractItemView::SelectRows);
    m_historyTable->setSelectionMode(QAbstractItemView::SingleSelection);
    m_historyTable->setEditTriggers(QAbstractItemView::NoEditTriggers);
    m_historyTable->setWordWrap(false);
    m_historyTable->setShowGrid(false);
    m_historyTable->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    m_historyTable->horizontalHeader()->setSectionResizeMode(0, QHeaderView::ResizeToContents);
    m_historyTable->horizontalHeader()->setSectionResizeMode(1, QHeaderView::Stretch);
    m_historyTable->horizontalHeader()->setSectionResizeMode(2, QHeaderView::Fixed);
    m_historyTable->horizontalHeader()->setSectionResizeMode(3, QHeaderView::Fixed);
    m_historyTable->setColumnWidth(2, 64);
    m_historyTable->setColumnWidth(3, 92);
    m_historyTable->setMinimumHeight(132);
    m_historyTable->horizontalHeaderItem(2)->setTextAlignment(Qt::AlignCenter);
    m_historyTable->horizontalHeaderItem(3)->setTextAlignment(Qt::AlignRight | Qt::AlignVCenter);

    m_historyEmpty = new EmptyState(
        QStringLiteral("还没有刷机记录"),
        QStringLiteral("完成一次刷机或备份后，这里会显示每条记录的结果与耗时。"), m_historyStack);

    m_historyStack->addWidget(m_historyTable);
    m_historyStack->addWidget(m_historyEmpty);
    m_historyStack->setCurrentWidget(m_historyEmpty);
    recent->bodyLayout()->addWidget(m_historyStack, 1);
    body->addWidget(recent);

    // ── 执行日志：默认折叠（一屏让位给设备面板与操作）────────────────────
    auto* logCard = new Card(QStringLiteral("执行日志"), host);
    // 默认折叠时副标题是屏上唯一说明文字，留在标题旁挤一屏高度不划算 —— 去掉它。
    logCard->setSubtitle(QString());
    auto* log = new LogView(logCard->body());
    log->setMinimumHeight(180);
    registerLogView(log);
    logCard->bodyLayout()->addWidget(log, 1);
    // 2026-11-16：日志默认收起（卡片只留标题行），点「展开」再看 ——
    // 日志是「出问题时才看」的东西，不该占掉设备面板下面那块地方。
    logCard->setCollapsible();
    logCard->setCollapsed(true);
    body->addWidget(logCard);

    layout->addWidget(scroll, 1);

    // 初始即上色（applyMode），不然首轮 detect 返回前提示行是空的。
    applyMode(Mode::None);
    clearInfo();
}
QWidget* DeviceHomePage::buildInfoSection()
{
    // 只读读数：不再单独成卡（卡中卡观感差），直接铺进单栏。
    // 2026-11-18：读数区改为**列表**（key → value 逐行），值为空时整块隐藏
    // （见 relayoutInfo()）—— 没插设备时不再铺一屏的「-」。
    auto* scroll = new QScrollArea(this);
    scroll->setObjectName(QStringLiteral("infoScroll"));
    scroll->setWidgetResizable(true);
    scroll->setFrameShape(QFrame::NoFrame);
    scroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    scroll->setMinimumHeight(120);
    m_infoSection = scroll;

    auto* host = new QWidget;
    host->setObjectName(QStringLiteral("infoScrollHost"));
    auto* list = new QVBoxLayout(host);
    list->setContentsMargins(0, 0, 0, 4);
    list->setSpacing(2);

    // 合规：不采集序列号 / Android ID 等设备唯一标识。
    // 型号 / Android 版本 / 电量 / 分辨率 已在面板顶部四块读数砖展示，这里不再重复；
    // 其余字段有值才显示，避免「一排排破折号」把面板撑长。
    const QStringList keys = {
        QStringLiteral("版本号"),        // build
        QStringLiteral("品牌"),          // brand
        QStringLiteral("产品名"),        // product
        QStringLiteral("设备代号"),      // codename
        QStringLiteral("芯片平台"),      // platform
        QStringLiteral("内核版本"),      // kernel
        QStringLiteral("安全补丁"),      // patch
        QStringLiteral("基带版本"),      // baseband
        QStringLiteral("运行内存"),      // ram
        QStringLiteral("屏幕密度"),      // density
        QStringLiteral("启动槽位"),      // slot
        QStringLiteral("A-B 分区"),      // ab
        QStringLiteral("电池温度"),      // batteryTemp
        QStringLiteral("存储空间"),      // storage
        QStringLiteral("Root 状态"),     // root
        QStringLiteral("引导状态"),      // bootloader
        QStringLiteral("USB 调试"),      // usbDebug
    };

    m_infoKeys = keys;
    m_infoValues.clear();
    m_infoCells.clear();
    m_infoGrid = list;   // relayoutInfo() 用同一容器做「行」的 re-add（QGridLayout → QVBoxLayout）
    // 合规：不采集序列号 / Android ID 等设备唯一标识。
    // 型号 / Android 版本 / 电量 / 分辨率 已在上方四块读数砖展示，这里不再重复；
    // 其余字段有值才显示，避免「一排排破折号」把页面撑长。
    for (int i = 0; i < keys.size(); ++i) {
        const QString& name = keys.at(i);
        auto* row = new QWidget(host);
        auto* rowLayout = new QHBoxLayout(row);
        rowLayout->setContentsMargins(0, 0, 0, 0);
        rowLayout->setSpacing(16);
        auto* key = new QLabel(name, row);
        key->setObjectName(QStringLiteral("infoKey"));
        key->setFixedWidth(150);
        auto* value = new QLabel(QStringLiteral("-"), row);
        value->setObjectName(QStringLiteral("infoValue"));
        // 2026-11-16：值一律单行 —— 长字段（内核 / 基带 / 版本号）折行会抬高
        // 所在行，进而把页面 preferred 顶出一屏（执行日志被裁在屏外）。
        // QLabel 没有 elide API，截断在 applyInfo 里用 QFontMetrics 手动做，
        // 完整读数挂 tooltip。
        value->setTextInteractionFlags(Qt::TextSelectableByMouse);
        value->setWordWrap(false);
        value->setToolTip(QStringLiteral("-"));
        rowLayout->addWidget(key);
        rowLayout->addWidget(value, 1);
        list->addWidget(row);
        m_infoValues.insert(name, value);
        m_infoCells.insert(name, row);
    }

    scroll->setWidget(host);
    return scroll;
}

/// 只把「有值」的读数排进列表，空读数的行彻底藏掉。
/// 没设备时整块读数区（含上方分隔线）一起隐藏 —— 这是主页上最占地方、
/// 又全是「-」的那一段。
void DeviceHomePage::relayoutInfo()
{
    if (!m_infoGrid) return;

    int visible = 0;
    for (const QString& key : m_infoKeys) {
        QWidget* row = m_infoCells.value(key, nullptr);
        QLabel* value = m_infoValues.value(key, nullptr);
        if (!row || !value) continue;

        const QString text = value->text().trimmed();
        const bool show = !text.isEmpty() && text != QStringLiteral("-");
        m_infoGrid->removeWidget(row);
        row->setVisible(show);
        if (show) {
            m_infoGrid->addWidget(row);
            ++visible;
        }
    }

    const bool any = visible > 0;
    if (m_infoSection) m_infoSection->setVisible(any);
    if (m_infoEmptyHint) m_infoEmptyHint->setVisible(!any);
}

// ─────────────────────────────────────────────────────────────────────────────
//  就绪检查（后台线程探测，结果回 UI 线程着色）
// ─────────────────────────────────────────────────────────────────────────────

void DeviceHomePage::refreshReadinessAsync()
{
    if (m_readinessRunning) return;
    m_readinessRunning = true;
    if (m_readinessButton) {
        m_readinessButton->setEnabled(false);
        m_readinessButton->setText(QStringLiteral("检查中…"));
    }

    QPointer<DeviceHomePage> guard(this);
    QThreadPool::globalInstance()->start(new LambdaTask([guard] {
        bool toolsOk = false;
        bool scrcpyOk = false;
        QString toolsError;
        probeReadiness(&toolsOk, &scrcpyOk, &toolsError);

        if (!guard) return;
        QMetaObject::invokeMethod(
            guard.data(),
            [guard, toolsOk, scrcpyOk, toolsError] {
                if (!guard) return;
                guard->applyReadiness(toolsOk, scrcpyOk, toolsError);
            },
            Qt::QueuedConnection);
    }));
}

void DeviceHomePage::applyReadiness(bool toolsOk, bool scrcpyOk,
                                    const QString& toolsHint)
{
    m_readinessRunning = false;
    if (m_readinessButton) {
        m_readinessButton->setEnabled(!m_packRunning);
        m_readinessButton->setText(QStringLiteral("重新检查"));
    }
    // 两个都齐就没什么可下的 —— 隐藏「下载资源包」，避免给出一个空动作。
    if (m_downloadPackButton) {
        m_downloadPackButton->setVisible(!(toolsOk && scrcpyOk));
        if (!m_packRunning) {
            m_downloadPackButton->setEnabled(true);
            m_downloadPackButton->setText(QStringLiteral("下载资源包"));
        }
    }

    const auto setPill = [](StatusPill* pill, bool ok) {
        if (!pill) return;
        pill->setTone(ok ? Tone::Ok : Tone::Danger);
        pill->updateText(ok ? QStringLiteral("就绪") : QStringLiteral("缺失"));
    };
    setPill(m_toolsPill, toolsOk);
    setPill(m_scrcpyPill, scrcpyOk);

    if (m_toolsHint) {
        m_toolsHint->setText(
            toolsOk ? QStringLiteral("adb / fastboot / AdbWinApi.dll 均已就位")
                    : QStringLiteral("缺失：点上方「下载资源包」从云端补齐（约 5 MB），"
                                     "或重新运行安装包。%1")
                          .arg(toolsHint));
    }
    if (m_scrcpyHint) {
        m_scrcpyHint->setText(scrcpyOk
                                  ? QStringLiteral("已找到 scrcpy（随包或缓存）")
                                  : QStringLiteral("缺失：点上方「下载资源包」从云端补齐"
                                                   "（约 11 MB），或把 scrcpy 解压到 exe 旁。"));
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  下载资源包：platform-tools + scrcpy 一次补齐（缺什么下什么）
//
//  点「下载资源包」→ worker 线程跑 ensureResourcePack（本地随包优先 → 云端兜底）
//  → 回 UI 线程重新探测并刷新就绪卡。下载约 16 MB，弱网下可能要十几秒 ——
//  按钮进入「正在下载…」态，期间禁用「重新检查」。
//  注意：这里**不**自动弹日志区（默认折叠），失败走 error()/成功走 success()，
//  细节写执行日志。
// ─────────────────────────────────────────────────────────────────────────────
void DeviceHomePage::downloadResourcePackAsync()
{
    if (m_packRunning) return;
    m_packRunning = true;
    if (m_downloadPackButton) {
        m_downloadPackButton->setEnabled(false);
        m_downloadPackButton->setText(QStringLiteral("正在下载…"));
        m_downloadPackButton->setVisible(true);
    }
    if (m_readinessButton) m_readinessButton->setEnabled(false);
    logInfo(QStringLiteral("[主页] 开始补齐资源包（platform-tools + scrcpy）…"));

    QPointer<DeviceHomePage> guard(this);
    QThreadPool::globalInstance()->start(new LambdaTask([guard] {
        const auto r = ::kc::tools::ensureResourcePack(nullptr,
                                                       [guard](const QString& line) {
                                                           if (guard) guard->logInfo(line);
                                                       });

        bool toolsOk = false;
        bool scrcpyOk = false;
        QString toolsError;
        probeReadiness(&toolsOk, &scrcpyOk, &toolsError);

        if (!guard) return;
        QMetaObject::invokeMethod(
            guard.data(),
            [guard, r, toolsOk, scrcpyOk, toolsError] {
                if (!guard) return;
                guard->m_packRunning = false;
                if (guard->m_downloadPackButton) {
                    guard->m_downloadPackButton->setEnabled(true);
                    guard->m_downloadPackButton->setText(QStringLiteral("下载资源包"));
                }
                if (guard->m_readinessButton) guard->m_readinessButton->setEnabled(true);
                guard->applyReadiness(toolsOk, scrcpyOk, toolsError);

                if (toolsOk && scrcpyOk) {
                    if (r.toolsAttempted || r.scrcpyAttempted) {
                        guard->logSuccess(QStringLiteral("[主页] 资源包补齐完成"));
                        guard->success(QStringLiteral("资源包已就位"));
                    } else {
                        guard->success(QStringLiteral("资源包本来就齐全，无需下载"));
                    }
                } else {
                    const QString reason = r.error.isEmpty()
                                               ? QStringLiteral("部分组件仍缺失，请检查网络后重试")
                                               : r.error;
                    guard->logWarning(QStringLiteral("[主页] 资源包补齐失败：%1").arg(reason));
                    guard->error(QStringLiteral("资源包补齐失败：%1").arg(reason), 6000);
                }
            },
            Qt::QueuedConnection);
    }));
}

// ─────────────────────────────────────────────────────────────────────────────
//  最近刷机（FlashHistory 前 5 条）
// ─────────────────────────────────────────────────────────────────────────────

void DeviceHomePage::refreshHistory()
{
    if (!m_historyTable || !m_historyStack) return;

    const auto records = kc::diag::FlashHistory::instance().records();
    const int count = qMin(static_cast<int>(records.size()), 5);

    const auto& theme = ThemeManager::instance();
    const QColor textColor = theme.color(ColorToken::Text);
    const QColor mutedColor = theme.color(ColorToken::TextMuted);
    const QColor okColor = theme.color(ColorToken::LogSuccess);
    const QColor failColor = theme.color(ColorToken::LogError);

    const QSignalBlocker blocker(m_historyTable);
    m_historyTable->setRowCount(count);
    for (int row = 0; row < count; ++row) {
        const kc::diag::FlashRecord& record = records.at(row);

        auto* timeItem = new QTableWidgetItem(
            record.time.toString(QStringLiteral("MM-dd HH:mm")));
        timeItem->setForeground(mutedColor);
        timeItem->setToolTip(record.time.toString(QStringLiteral("yyyy-MM-dd HH:mm:ss")));
        m_historyTable->setItem(row, 0, timeItem);

        QString operation = record.operation;
        if (!record.device.trimmed().isEmpty())
            operation += QStringLiteral(" · ") + record.device;
        auto* opItem = new QTableWidgetItem(operation);
        opItem->setForeground(textColor);
        opItem->setToolTip(record.message);
        m_historyTable->setItem(row, 1, opItem);

        auto* resultItem = new QTableWidgetItem(record.success ? QStringLiteral("成功")
                                                               : QStringLiteral("失败"));
        resultItem->setForeground(record.success ? okColor : failColor);
        resultItem->setTextAlignment(Qt::AlignCenter);
        m_historyTable->setItem(row, 2, resultItem);

        QString duration;
        if (record.durationMs < 1000) {
            duration = QStringLiteral("%1 ms").arg(record.durationMs);
        } else if (record.durationMs < 60000) {
            duration = QStringLiteral("%1 秒").arg(record.durationMs / 1000.0, 0, 'f', 1);
        } else {
            duration = QStringLiteral("%1 分 %2 秒")
                           .arg(record.durationMs / 60000)
                           .arg((record.durationMs % 60000) / 1000);
        }
        auto* durationItem = new QTableWidgetItem(duration);
        durationItem->setForeground(mutedColor);
        durationItem->setTextAlignment(Qt::AlignRight | Qt::AlignVCenter);
        m_historyTable->setItem(row, 3, durationItem);
    }

    m_historyStack->setCurrentWidget(count == 0 ? static_cast<QWidget*>(m_historyEmpty)
                                                : static_cast<QWidget*>(m_historyTable));
}

void DeviceHomePage::onActivated()
{
    refreshAsync();
    // 就绪检查与刷机历史是本地只读探测：每次进页刷新一次，成本可忽略。
    refreshReadinessAsync();
    refreshHistory();
    // 自动刷新：进页即开（5s 一轮，重入闸门天然防堆积）。
    if (m_autoRefresh) m_autoRefresh->start();
}

void DeviceHomePage::onDeactivated()
{
    if (m_usbDebounce) m_usbDebounce->stop();
    if (m_autoRefresh) m_autoRefresh->stop();   // 离页即停，不在后台空转
}

void DeviceHomePage::refreshAsync()
{
    // 重入闸门：USB 插拔 / 可见性变化 / 手动刷新可能几乎同时打到，
    // 已有一轮在跑就把需求记成 pending，跑完再补一轮。
    if (m_detectRunning) {
        m_detectPending = true;
        return;
    }
    m_detectRunning = true;

    // 线程池跑检测（等价 C# 的 Task.Run），完成后回 UI 线程收尾。
    QPointer<DeviceHomePage> self(this);
    class DetectTask : public QRunnable {
    public:
        // 🔴 只持有 QPointer，**不存裸指针** —— 存了就会有人忍不住在判空前
        //    先用它（这正是 2026-10-30 那次崩溃的成因）。
        explicit DetectTask(QPointer<DeviceHomePage> guard) : m_guard(guard) {}
        void run() override
        {
            // 🔴 2026-10-30 崩溃修复（DeviceHomePage 约 12% 概率 exit=139）：
            //
            //    原代码是 `m_page->detect();` 打头，**然后**才 `m_guard.data()`
            //    判空 —— 顺序反了。任务在全局线程池里排队，页面完全可能在
            //    轮到这个任务之前就被销毁（切页 / 关窗 / 探针退出），
            //    此时裸指针已是野指针，detect() 一进去就段错误。
            //    守卫必须**先**查，查不到直接返回。
            DeviceHomePage* page = m_guard.data();
            if (!page) return;

            page->detect();

            // 排队回 UI 线程时同样要带守卫：从「排队」到「执行」之间还有窗口期，
            // 裸指针 lambda 在这段里会悬空。捕获 QPointer，真正执行时再取一次。
            QMetaObject::invokeMethod(
                page,
                [guard = m_guard] {
                    DeviceHomePage* p = guard.data();
                    if (!p) return;
                    p->m_detectRunning = false;
                    if (p->m_detectPending) {
                        p->m_detectPending = false;
                        p->refreshAsync();
                    }
                },
                Qt::QueuedConnection);
        }

    private:
        QPointer<DeviceHomePage> m_guard;
    };
    QThreadPool::globalInstance()->start(new DetectTask(self));
}

void DeviceHomePage::detect()
{
    // 🔴 2026-11 修复（进程退出时段错误 0xC0000005，约必现）：
    //
    //    detect() 在**线程池**里跑，而它一开始就摸成员（m_watcher / m_stickiness /
    //    m_infoValues / m_modeLabel / m_infoKeys …）。外层 DetectTask 虽然先用
    //    QPointer 判了空，但「判空 → 进 detect → 摸成员」之间页面仍可能被销毁
    //    —— 关窗 / 切页 / 截图探针退出都会触发。实测：DeviceHomePage 是唯一
    //    onActivated 里就 refreshAsync 的页面，所以它几乎是必崩的那一个。
    //
    //    这里在 worker 线程里再取一次**活着的**页面指针对比：只有仍挂在
    //    QApplication 上（未被 destroy）才继续。配合析构里的 waitForDone()
    //    （见 ~DeviceHomePage），保证 detect 运行期间对象一定存活。
    if (!isVisible() && !window()) {
        // 已经脱离窗口树：说明正在或已经被销毁，直接不再触碰任何成员。
        m_detectRunning = false;
        return;
    }

    Mode mode = Mode::None;
    QHash<QString, QString> values;
    // 仅在「抢 adb 服务」真的发生 / 被拒时非空 —— 没探到设备时把原因摆到提示行，
    // 否则用户只能对着「未连接」猜是线的问题还是驱动的问题。
    QString takeoverHint;

    // ── ADB ────────────────────────────────────────────────────────────
    const bool haveAdb = processExists(QStringLiteral("adb"));
    if (haveAdb) {
        // `adb devices` 只有「序列号\tdevice」行才算在线。表头 `List of devices
        // attached` 里也含 device 字样，所以必须按行尾精确匹配。
        const auto probeAdbOnline = []() {
            const QString devices =
                runCommand(QStringLiteral("adb"), { QStringLiteral("devices") });
            const QStringList lines = devices.split(QLatin1Char('\n'));
            for (int i = 1; i < lines.size(); ++i) {
                if (lines.at(i).trimmed().endsWith(QStringLiteral("\tdevice"))) return true;
            }
            return false;
        };

        bool online = probeAdbOnline();

        // 探不到设备时，先怀疑「5037 被别的 adb 版本占着」：机器上常同时躺着
        // 好几个 adb.exe（System32 里被别的工具塞进去的旧版、Android Studio 的、
        // 其它刷机工具的）。adb server 是单例，谁先占住 5037 谁当服务端，后来者
        // 只能当客户端 —— 版本不同就报 server version doesn't match，直接连不上，
        // 于是设备明明插着却永远「未连接」。抢回服务端后再探一次。
        // （内部有 30s 冷却，不会在 1.5s 一轮的轮询里反复重启服务。）
        if (!online) {
            static ::kc::PlatformToolsManager tools;
            const ::kc::PlatformToolsManager::TakeoverResult takeover =
                tools.takeOverAdbServer();
            if (takeover.attempted) {
                takeoverHint = takeover.detail;
                if (takeover.ok) online = probeAdbOnline();
            }
        }

        if (online) {
            const QString buildType =
                runCommand(QStringLiteral("adb"),
                           { QStringLiteral("shell"), QStringLiteral("getprop"),
                             QStringLiteral("ro.build.type") });
            mode = (buildType == QStringLiteral("userdebug") || buildType == QStringLiteral("eng"))
                       ? Mode::Recovery
                       : Mode::Adb;
        }
    }

    // ── Fastboot ───────────────────────────────────────────────────────
    if (mode == Mode::None) {
        const QString fb = runCommand(QStringLiteral("fastboot"), { QStringLiteral("devices") });
        if (fb.contains(QStringLiteral("fastboot"))) mode = Mode::Fastboot;
    }

    // ── EDL 9008（DeviceWatcher 枚举，非侵入式）─────────────────────────
    if (mode == Mode::None) {
        const QList<::kc::DeviceInfo> watcherDevices = m_watcher->allDevices();
        for (const ::kc::DeviceInfo& dev : watcherDevices) {
            if (dev.type == ::kc::DeviceType::Edl9008) {
                mode = Mode::Edl;
                break;
            }
        }
    }

    // ── 连接状态粘滞 ────────────────────────────────────────────────────
    //  探测抖动（adb 服务刚起 / 模式切换中间态 / fastboot 重新枚举）会让状态
    //  标签来回闪。规则：状态成立后至少保持 10s，之后连续 4 次探不到才清除；
    //  探到**另一个**非 0 模式（真切换）立即采纳 —— 确定性事件不粘滞。
    //  🔴 必须在读设备信息**之前**定下有效模式：否则粘滞保住的 ADB 状态
    //     会跳过 getprop，标签显示 ADB 而读数全空。
    mode = static_cast<Mode>(m_stickiness.apply(static_cast<int>(mode),
                                                QDateTime::currentMSecsSinceEpoch()));

    // ── 设备信息（仅 ADB / Recovery 可读 getprop；一次 getprop 全量 dump
    //    本地解析，避免 C# 注释里说的「每项一次 adb 往返」拖慢刷新）───────
    if (mode == Mode::Adb || mode == Mode::Recovery) {
        values.insert(QStringLiteral("型号"),
                      runCommand(QStringLiteral("adb"),
                                 { QStringLiteral("shell"), QStringLiteral("getprop"),
                                   QStringLiteral("ro.product.model") }));
        values.insert(QStringLiteral("Android 版本"),
                      runCommand(QStringLiteral("adb"),
                                 { QStringLiteral("shell"), QStringLiteral("getprop"),
                                   QStringLiteral("ro.build.version.release") }));
        values.insert(QStringLiteral("版本号"),
                      runCommand(QStringLiteral("adb"),
                                 { QStringLiteral("shell"), QStringLiteral("getprop"),
                                   QStringLiteral("ro.build.display.id") }));
        values.insert(QStringLiteral("品牌"),
                      runCommand(QStringLiteral("adb"),
                                 { QStringLiteral("shell"), QStringLiteral("getprop"),
                                   QStringLiteral("ro.product.brand") }));

        const QString props =
            runCommand(QStringLiteral("adb"),
                       { QStringLiteral("shell"), QStringLiteral("getprop") });
        values.insert(QStringLiteral("产品名"), getProp(props, QStringLiteral("ro.product.name")));
        values.insert(QStringLiteral("设备代号"), getProp(props, QStringLiteral("ro.product.device")));
        values.insert(QStringLiteral("芯片平台"), getProp(props, QStringLiteral("ro.board.platform")));
        values.insert(QStringLiteral("安全补丁"),
                      getProp(props, QStringLiteral("ro.build.version.security_patch")));
        values.insert(QStringLiteral("基带版本"),
                      getProp(props, QStringLiteral("gsm.version.baseband")));
        values.insert(QStringLiteral("USB 调试"),
                      getProp(props, QStringLiteral("persist.sys.usb.config")));

        values.insert(QStringLiteral("内核版本"),
                      runCommand(QStringLiteral("adb"),
                                 { QStringLiteral("shell"), QStringLiteral("cat"),
                                   QStringLiteral("/proc/version") }));
        values.insert(QStringLiteral("运行内存"),
                      parseRamMb(runCommand(QStringLiteral("adb"),
                                            { QStringLiteral("shell"), QStringLiteral("grep"),
                                              QStringLiteral("MemTotal"), QStringLiteral("/proc/meminfo") })));
        values.insert(QStringLiteral("分辨率"),
                      parseResolution(runCommand(QStringLiteral("adb"),
                                                 { QStringLiteral("shell"), QStringLiteral("wm"),
                                                   QStringLiteral("size") })));

        const QString density = getProp(props, QStringLiteral("ro.sf.lcd_density")).trimmed();
        values.insert(QStringLiteral("屏幕密度"),
                      density.isEmpty() ? QString()
                                        : density + QStringLiteral(" dpi"));

        const QString slot = getProp(props, QStringLiteral("ro.boot.slot_suffix")).trimmed();
        values.insert(QStringLiteral("启动槽位"),
                      slot.compare(QStringLiteral("_a"), Qt::CaseInsensitive) == 0
                          ? QStringLiteral("A 槽")
                          : slot.compare(QStringLiteral("_b"), Qt::CaseInsensitive) == 0
                                ? QStringLiteral("B 槽")
                                : QStringLiteral("不适用（非 A/B）"));
        values.insert(QStringLiteral("A-B 分区"),
                      getProp(props, QStringLiteral("ro.build.ab_update")).trimmed()
                              == QStringLiteral("true")
                          ? QStringLiteral("支持")
                          : QStringLiteral("不支持"));

        // 一次 dumpsys battery 里同时抠出电量与温度（对齐 C#：不能抠到 level 就 break）。
        const QString battery =
            runCommand(QStringLiteral("adb"),
                       { QStringLiteral("shell"), QStringLiteral("dumpsys"),
                         QStringLiteral("battery") }, 15000);
        for (const QString& raw : battery.split(QLatin1Char('\n'))) {
            const QString line = raw.trimmed();
            if (line.startsWith(QStringLiteral("level:"), Qt::CaseInsensitive))
                values.insert(QStringLiteral("电量"),
                              line.mid(6).trimmed() + QStringLiteral("%"));
            else if (line.startsWith(QStringLiteral("temperature:"), Qt::CaseInsensitive))
                values.insert(QStringLiteral("电池温度"),
                              QStringLiteral("%1 °C")
                                  .arg(line.mid(12).trimmed().toInt() / 10.0, 0, 'f', 1));
        }

        values.insert(QStringLiteral("存储空间"),
                      runCommand(QStringLiteral("adb"),
                                 { QStringLiteral("shell"), QStringLiteral("df"),
                                   QStringLiteral("/data") }, 15000));

        const QString rootCheck =
            runCommand(QStringLiteral("adb"),
                       { QStringLiteral("shell"), QStringLiteral("su"), QStringLiteral("-c"),
                         QStringLiteral("id") }, 8000);
        values.insert(QStringLiteral("Root 状态"),
                      rootCheck.contains(QStringLiteral("uid=0")) ? QStringLiteral("已获取 Root")
                                                                  : QStringLiteral("未 Root"));

        // verifiedbootstate：green=已锁定，其余按已解锁显示（对齐 C#）。
        const QString bootState =
            runCommand(QStringLiteral("adb"),
                       { QStringLiteral("shell"), QStringLiteral("getprop"),
                         QStringLiteral("ro.boot.verifiedbootstate") });
        values.insert(QStringLiteral("引导状态"),
                      bootState.trimmed() == QStringLiteral("green") ? QStringLiteral("已锁定")
                                                                     : QStringLiteral("已解锁"));
    } else if (mode == Mode::Fastboot) {
        // 合规：不读 getvar serialno（设备唯一标识）。
        values.insert(QStringLiteral("产品名"),
                      runCommand(QStringLiteral("fastboot"),
                                 { QStringLiteral("getvar"), QStringLiteral("product") }));
        // 解锁状态（hero 横幅展示）：fastboot getvar unlocked → yes / no。
        // 解析不出来就什么都不插 —— hero 只在有结论时才显示解锁药丸。
        const QString unlocked = runCommand(QStringLiteral("fastboot"),
                                            { QStringLiteral("getvar"), QStringLiteral("unlocked") });
        if (unlocked.contains(QStringLiteral("yes"), Qt::CaseInsensitive))
            values.insert(QStringLiteral("引导状态"), QStringLiteral("已解锁"));
        else if (unlocked.contains(QStringLiteral("no"), Qt::CaseInsensitive))
            values.insert(QStringLiteral("引导状态"), QStringLiteral("已锁定"));
    }

    const Mode finalMode = mode;
    const QHash<QString, QString> finalValues = values;
    const QString finalHint = takeoverHint;
    // 🔴 2026-11 修复：这里原来是 runOnUi([this, ...]) —— 裸 this 被投进 UI 事件
    //    队列，而 detect() 在线程池里跑，从「排队」到「执行」之间页面完全可能
    //    已经析构（关窗 / 切页 / 截图探针退出），一执行就是 use-after-free，
    //    表现为退出时必崩。改为捕获 QPointer，执行时再取一次活指针。
    QPointer<DeviceHomePage> uiGuard(this);
    runOnUi([uiGuard, finalMode, finalValues, finalHint] {
        DeviceHomePage* self = uiGuard.data();
        if (!self) return;
        self->applyMode(finalMode);
        if (finalMode == Mode::Adb || finalMode == Mode::Recovery || finalMode == Mode::Fastboot)
            self->applyInfo(finalValues);
        else
            self->clearInfo();
        if (finalMode != Mode::None) {
            self->m_adbHint.clear();   // 连上了，之前那条接管结论就过期了
            // 型号读数已从键值网格下线（面板四块读数砖承载），这里直接吃最新一轮
            // 原始读数：ADB 的 型号 → Fastboot 的 产品名 → 未知设备。
            QString model = self->m_lastInfo.value(QStringLiteral("型号")).trimmed();
            if (model.isEmpty() || model == QStringLiteral("-"))
                model = self->m_lastInfo.value(QStringLiteral("产品名")).trimmed();
            const QString device = model.isEmpty() || model == QStringLiteral("-")
                                       ? QStringLiteral("未知设备")
                                       : model;
            const QString modeText = self->m_modeLabel->text();
            self->setShellStatus(device, modeText);
        } else {
            // 「5037 被别的 adb 版本占着」和「线没插好」在界面上长得一模一样，
            // 有接管结论就把它顶到提示行，别让用户对着「未连接」瞎猜。
            if (!finalHint.isEmpty()) self->m_adbHint = finalHint;
            if (self->m_hintLabel && !self->m_adbHint.isEmpty())
                self->m_hintLabel->setText(self->m_adbHint);
            self->setShellStatus(QStringLiteral("未连接设备"), QStringLiteral("未连接"));
        }
    });
}

void DeviceHomePage::applyInfo(const QHash<QString, QString>& values)
{
    // 原始值留给「体检报告」（界面标签会被省略号截断，且部分字段已不在网格里）。
    m_lastInfo = values;
    for (const QString& key : m_infoKeys) {
        QLabel* value = m_infoValues.value(key);
        if (!value) continue;
        const QString text = values.value(key).trimmed();
        const QString shown = text.isEmpty() ? QStringLiteral("-") : text;
        // QFontMetrics 截断到当前宽度（页面已布局，此时 width 可用）。
        const int w = value->width();
        value->setText(w > 24 ? QFontMetrics(value->font())
                                    .elidedText(shown, Qt::ElideMiddle, w - 4)
                              : shown);
        // 完整读数挂 tooltip：单行展示被裁了，悬停能看全文。
        value->setToolTip(shown);
    }
    // 面板读数砖：型号 / Android 版本 / 电量 / 分辨率。
    const auto reading = [&values](const QString& key) {
        const QString text = values.value(key).trimmed();
        return text.isEmpty() ? QStringLiteral("-") : text;
    };
    if (m_modelTile) m_modelTile->setValue(reading(QStringLiteral("型号")));
    if (m_androidTile) m_androidTile->setValue(reading(QStringLiteral("Android 版本")));
    if (m_batteryTile) m_batteryTile->setValue(reading(QStringLiteral("电量")));
    if (m_resolutionTile) m_resolutionTile->setValue(reading(QStringLiteral("分辨率")));
    // hero 横幅：Bootloader 解锁状态药丸（有结论才显示）。
    if (m_unlockPill) {
        const QString bs = values.value(QStringLiteral("引导状态")).trimmed();
        if (bs.isEmpty()) {
            m_unlockPill->hide();
        } else {
            m_unlockPill->show();
            if (bs == QStringLiteral("已解锁")) {
                m_unlockPill->setTone(Tone::Ok);
                m_unlockPill->updateText(QStringLiteral("BL 已解锁"));
                m_unlockPill->setToolTip(QStringLiteral("Bootloader 已解锁 —— 可以刷入自定义镜像"));
            } else {
                m_unlockPill->setTone(Tone::Idle);
                m_unlockPill->updateText(QStringLiteral("BL 已锁定"));
                m_unlockPill->setToolTip(QStringLiteral("Bootloader 已锁定 —— 刷入自定义镜像需要先解锁"));
            }
        }
    }
    // 空字段不占位：把「有值」的读数重新排进列表；全空则整块隐藏。
    relayoutInfo();
}

void DeviceHomePage::applyMode(Mode mode)
{
    m_mode = mode;
    setModeLabel(mode);
    const bool online = mode != Mode::None;
    m_hintLabel->setText(online ? QStringLiteral("设备已就绪")
                                : QStringLiteral("插入设备后自动检测（ADB / Fastboot / EDL）"));

    if (m_connPill) {
        switch (mode) {
        case Mode::Adb:
            m_connPill->setTone(Tone::Ok);
            m_connPill->updateText(QStringLiteral("已连接 · ADB"));
            break;
        case Mode::Recovery:
            m_connPill->setTone(Tone::Ok);
            m_connPill->updateText(QStringLiteral("已连接 · Recovery"));
            break;
        case Mode::Fastboot:
            m_connPill->setTone(Tone::Warn);
            m_connPill->updateText(QStringLiteral("已连接 · Fastboot"));
            break;
        case Mode::Edl:
            m_connPill->setTone(Tone::Danger);
            m_connPill->updateText(QStringLiteral("已连接 · EDL 9008"));
            break;
        case Mode::None:
        default:
            m_connPill->setTone(Tone::Idle);
            m_connPill->updateText(QStringLiteral("未连接"));
            break;
        }
    }

    // 通道提示：让「自动选 adb / fastboot」这件事可见（快捷操作卡标题行右侧）。
    if (m_modeNote) {
        QString note;
        switch (mode) {
        case Mode::Adb:      note = QStringLiteral("当前 ADB 模式 · 操作走 adb"); break;
        case Mode::Recovery: note = QStringLiteral("当前 Recovery 模式 · 操作走 adb"); break;
        case Mode::Fastboot: note = QStringLiteral("当前 Fastboot 模式 · 操作走 fastboot"); break;
        case Mode::Edl:      note = QStringLiteral("当前 EDL(9008) · 请用刷机页"); break;
        case Mode::None:
        default:             note = QStringLiteral("未检测到设备 · 插入后自动选通道"); break;
        }
        m_modeNote->setText(note);
    }
}

void DeviceHomePage::setModeLabel(Mode mode)
{
    const auto& theme = ThemeManager::instance();
    QString text;
    QColor color;
    const char* glyphTone = "idle";
    switch (mode) {
    case Mode::Adb:
        text = QStringLiteral("ADB 模式");
        color = theme.color(ColorToken::LogSuccess);
        glyphTone = "ok";
        break;
    case Mode::Recovery:
        text = QStringLiteral("Recovery 模式");
        color = theme.color(ColorToken::LogWarning);
        glyphTone = "warn";
        break;
    case Mode::Fastboot:
        text = QStringLiteral("Fastboot 模式");
        color = theme.color(ColorToken::LogWarning);
        glyphTone = "warn";
        break;
    case Mode::Edl:
        text = QStringLiteral("EDL 模式 (9008)");
        color = theme.color(ColorToken::LogError);
        glyphTone = "danger";
        break;
    case Mode::None:
    default:
        text = QStringLiteral("未连接");
        color = theme.color(ColorToken::TextMuted);
        glyphTone = "idle";
        break;
    }
    m_modeLabel->setText(text);

    QPalette pal = m_modeLabel->palette();
    pal.setColor(QPalette::WindowText, color);
    m_modeLabel->setPalette(pal);

    // 大圆形字形：底色随模式 tone 走，字形本色用同一语义色；改属性后要 repolish。
    if (m_glyph) {
        m_glyph->setProperty("tone", QString::fromLatin1(glyphTone));
        m_glyph->setPixmap(appIconPixmap(AppIcon::Phone, color, 36));
        m_glyph->style()->unpolish(m_glyph);
        m_glyph->style()->polish(m_glyph);
        m_glyph->update();
    }
}

void DeviceHomePage::clearInfo()
{
    m_lastInfo.clear();
    for (const QString& key : m_infoKeys) {
        if (QLabel* value = m_infoValues.value(key)) {
            value->setText(QStringLiteral("-"));
            value->setToolTip(QString());
        }
    }
    if (m_modelTile) m_modelTile->setValue(QStringLiteral("-"));
    if (m_androidTile) m_androidTile->setValue(QStringLiteral("-"));
    if (m_batteryTile) m_batteryTile->setValue(QStringLiteral("-"));
    if (m_resolutionTile) m_resolutionTile->setValue(QStringLiteral("-"));
    // 未连接设备：hero 解锁状态药丸一并隐藏。
    if (m_unlockPill) m_unlockPill->hide();
    // 未连接设备：整块读数区隐藏，主页只留身份区 + 四块读数砖。
    relayoutInfo();
}

// ─────────────────────────────────────────────────────────────────────────────
//  快捷操作（线程池执行；日志三明治：Section 起头 → Footer 收尾）
// ─────────────────────────────────────────────────────────────────────────────

void DeviceHomePage::runShellAsync(const QString& program, const QStringList& args,
                                   const QString& section, const QString& doneHint)
{
    logView()->appendSection(section);
    QPointer<DeviceHomePage> self(this);
    QThreadPool::globalInstance()->start(new LambdaTask([this, self, program, args, doneHint] {
        const qint64 started = QDateTime::currentMSecsSinceEpoch();
        const QString output = runCommand(program, args, 15000);
        const double seconds = (QDateTime::currentMSecsSinceEpoch() - started) / 1000.0;
        runOnUi([this, self, output, doneHint, seconds] {
            if (!output.trimmed().isEmpty()) logInfo(output.trimmed());
            logInfo(doneHint);
            success(doneHint);
            logView()->appendFooter(QStringLiteral("完成, 耗时: %1秒").arg(seconds, 0, 'f', 2));
        });
    }));
}

void DeviceHomePage::runAdbReboot(const QString& args)
{
    // 与 C# RunReboot 同口径：一次重启就是一次操作，同步返回即结束。
    runShellAsync(QStringLiteral("adb"), args.split(QLatin1Char(' ')),
                  QStringLiteral("重启设备 (adb %1)").arg(args),
                  QStringLiteral("已发送: adb %1").arg(args));
}

void DeviceHomePage::runFastbootOp(const QString& args)
{
    runShellAsync(QStringLiteral("fastboot"), args.split(QLatin1Char(' ')),
                  QStringLiteral("Fastboot 操作 (fastboot %1)").arg(args),
                  QStringLiteral("已发送: fastboot %1").arg(args));
}

void DeviceHomePage::runDeviceOp(DeviceOp op)
{
    // 设备主页的快捷操作同样走全功能订阅闸门（重启 / 解锁 BL / 读引导状态 / 进 EDL）。
    // 纯本地动作（主题、打开目录、查看记录）不拦。
    if (!kc::MembershipService::ensureAllowed(QStringLiteral("设备主页"),
                                               QStringLiteral("device.quick_op"))) {
        return;
    }

    // 免 BL 进 EDL 是两段式（fastboot 先 oem edl 再 reboot edl），已有实现，复用。
    if (op == DeviceOp::EnterEdl) {
        enterEdl();
        return;
    }

    const bool adbMode = (m_mode == Mode::Adb || m_mode == Mode::Recovery);
    const bool fastbootMode = (m_mode == Mode::Fastboot);

    // EDL(9008) 下这两条通道都不通 —— 说清楚，别让用户以为是按钮坏了。
    if (m_mode == Mode::Edl) {
        logWarning(QStringLiteral("[主页] 设备处于 EDL(9008) 模式，快捷操作不可用"));
        error(QStringLiteral("设备已经在 EDL(9008) 模式了，请到「刷机」组用 Qualcomm 页进行刷写。"));
        return;
    }

    // 只有 Fastboot 通道才有的两个动作。
    if (op == DeviceOp::UnlockBl || op == DeviceOp::BootState) {
        if (!fastbootMode) {
            const QString where = (m_mode == Mode::None)
                                      ? QStringLiteral("未检测到设备")
                                      : QStringLiteral("当前不是 Fastboot 模式");
            logWarning(QStringLiteral("[主页] %1，该操作仅 Fastboot 支持").arg(where));
            error(QStringLiteral("%1。解锁 BL / 读取引导状态只能在 Fastboot 模式下执行，"
                                 "请先点「重启Bootloader」。").arg(where));
            return;
        }
        if (op == DeviceOp::BootState) {
            queryBootState();
        } else {
            runFastbootOp(QStringLiteral("oem unlock"));
        }
        return;
    }

    // 同一个动作在两条通道里的命令行（各自 CLI 的公开命令）。
    QString adbArgs;
    QString fbArgs;
    switch (op) {
    case DeviceOp::Reboot:
        adbArgs = QStringLiteral("reboot");
        fbArgs = QStringLiteral("reboot");
        break;
    case DeviceOp::RebootRecovery:
        adbArgs = QStringLiteral("reboot recovery");
        fbArgs = QStringLiteral("reboot recovery");
        break;
    case DeviceOp::RebootBootloader:
        adbArgs = QStringLiteral("reboot bootloader");
        fbArgs = QStringLiteral("reboot-bootloader");   // fastboot 用连字符形式
        break;
    case DeviceOp::RebootEdl:
        adbArgs = QStringLiteral("reboot edl");
        fbArgs = QStringLiteral("reboot-edl");
        break;
    case DeviceOp::RebootFastbootD:
        adbArgs = QStringLiteral("reboot fastboot");
        fbArgs = QStringLiteral("reboot fastboot");     // bootloader → fastbootd
        break;
    case DeviceOp::UnlockBl:
    case DeviceOp::BootState:
    case DeviceOp::EnterEdl:
        return;   // 上面已处理
    }

    if (fastbootMode) {
        runFastbootOp(fbArgs);
    } else {
        // ADB / Recovery / 未检测到（未检测到时沿用历史口径：照样发 adb，
        // 失败信息会自己落到日志里，比点不动更容易排查）。
        Q_UNUSED(adbMode);
        runAdbReboot(adbArgs);
    }
}

void DeviceHomePage::queryBootState()
{
    // 合规：只读设备级引导状态（fastboot getvar unlocked），不取任何唯一标识。
    logView()->appendSection(QStringLiteral("引导状态"));
    QPointer<DeviceHomePage> self(this);
    QThreadPool::globalInstance()->start(new LambdaTask([this, self] {
        const QString unlocked = runCommand(QStringLiteral("fastboot"),
                                            { QStringLiteral("getvar"), QStringLiteral("unlocked") });
        runOnUi([this, self, unlocked] {
            if (unlocked.contains(QStringLiteral("yes"), Qt::CaseInsensitive)) {
                logInfo(QStringLiteral("[Fastboot] Bootloader 状态: 已解锁"));
            } else if (!unlocked.isEmpty()) {
                logInfo(QStringLiteral("[Fastboot] Bootloader 状态: 已锁定"));
            } else {
                logWarning(QStringLiteral("[Fastboot] 未检测到 fastboot 设备"));
            }
        });
    }));
}

void DeviceHomePage::enterEdl()
{
    // 对齐 C# BtnEnterEdl_Click：只用公开文档里的两条命令。
    // 不实现「读 token 免解 BL」——那是绕过设备鉴权（厂商密钥签名），本工具不做。
    QPointer<DeviceHomePage> self(this);
    if (m_mode == Mode::Adb || m_mode == Mode::Recovery) {
        runShellAsync(QStringLiteral("adb"), { QStringLiteral("reboot"), QStringLiteral("edl") },
                      QStringLiteral("进入 EDL (adb reboot edl)"),
                      QStringLiteral("已发送 adb reboot edl，请查看设备管理器是否出现 9008 端口"));
        return;
    }
    if (m_mode == Mode::Fastboot) {
        logView()->appendSection(QStringLiteral("进入 EDL (fastboot)"));
        QThreadPool::globalInstance()->start(new LambdaTask([this, self] {
            const qint64 started = QDateTime::currentMSecsSinceEpoch();
            const QString oemOut = runCommand(QStringLiteral("fastboot"),
                                              { QStringLiteral("oem"), QStringLiteral("edl") }, 15000);
            runOnUi([this, self, oemOut] {
                if (!oemOut.trimmed().isEmpty()) logInfo(oemOut.trimmed());
                logInfo(QStringLiteral("已发送: fastboot oem edl"));
            });
            const QString rebootOut = runCommand(QStringLiteral("fastboot"),
                                                 { QStringLiteral("reboot"), QStringLiteral("edl") }, 15000);
            const double seconds = (QDateTime::currentMSecsSinceEpoch() - started) / 1000.0;
            runOnUi([this, self, rebootOut, seconds] {
                if (!rebootOut.trimmed().isEmpty()) logInfo(rebootOut.trimmed());
                logInfo(QStringLiteral("已发送: fastboot reboot edl"));
                success(QStringLiteral("已依次尝试 fastboot oem edl / reboot edl。若设备管理器没有出现 9008 端口，"
                                       "说明该机型已封锁命令，需深度刷机线或短接测试点。"));
                logView()->appendFooter(QStringLiteral("完成, 耗时: %1秒").arg(seconds, 0, 'f', 2));
            });
        }));
        return;
    }
    logWarning(QStringLiteral("[主页] 未检测到在线设备，无法进入 EDL"));
    error(QStringLiteral("没有检测到 ADB / Fastboot 设备，请先连接手机"));
}

void DeviceHomePage::openDeviceManager()
{
    // devmgmt.msc 是 mmc 管理单元，必须走 Shell 执行（QProcess::startDetached 走
    // ShellExecute 语义由 QDesktopServices 提供，等价 C# 的 UseShellExecute = true）。
    if (QDesktopServices::openUrl(QUrl(QStringLiteral("file:///C:/Windows/System32/devmgmt.msc")))) {
        logInfo(QStringLiteral("[系统] 已打开设备管理器"));
        success(QStringLiteral("已打开设备管理器"));
    } else {
        const QString message = QStringLiteral("打开设备管理器失败：可手动运行 devmgmt.msc");
        logError(QStringLiteral("[系统] %1").arg(message));
        error(message);
    }
}

} // namespace kc::ui
