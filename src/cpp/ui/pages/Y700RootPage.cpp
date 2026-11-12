#include "ui/pages/Y700RootPage.h"

#include "kc/auth/MembershipService.h"
#include "kc/root/RootWorker.h"
#include "kc/root/Y700Resources.h"
#include "ui/dialogs/ThemedMessageBox.h"
#include "ui/widgets/LogView.h"
#include "ui/widgets/NotificationBar.h"
#include "ui/widgets/UiKit.h"

#include <QCheckBox>
#include <QComboBox>
#include <QDesktopServices>
#include <QDir>
#include <QFrame>
#include <QGridLayout>
#include <QHBoxLayout>
#include <QLabel>
#include <QMessageBox>
#include <QMetaObject>
#include <QMetaType>
#include <QPointer>
#include <QProgressBar>
#include <QPushButton>
#include <QRunnable>
#include <QScrollArea>
#include <QSerialPortInfo>
#include <QSignalBlocker>
#include <QStyle>
#include <QThread>
#include <QThreadPool>
#include <QUrl>
#include <QVBoxLayout>

#include <functional>
#include <utility>

namespace kc::ui {
namespace {

/// 把一段函数体丢进全局线程池（等价 C# 的 Task.Run；与 AndroidToolsPage 同款）。
class LambdaTask : public QRunnable {
public:
    explicit LambdaTask(std::function<void()> fn) : m_fn(std::move(fn)) { setAutoDelete(true); }
    void run() override { m_fn(); }

private:
    std::function<void()> m_fn;
};

/// 串口指纹：是不是 Qualcomm 9008（EDL）口。
/// 最可靠的是 VID 0x05C6 + PID 0x9008；定制驱动只写 QUSB_BULK，用描述串兜底。
bool isQualcommEdlPort(const QSerialPortInfo& port)
{
    if (port.hasVendorIdentifier() && port.hasProductIdentifier()
        && port.vendorIdentifier() == 0x05c6 && port.productIdentifier() == 0x9008) {
        return true;
    }
    const QString fingerprint = port.description() + QLatin1Char(' ') + port.manufacturer()
                                + QLatin1Char(' ') + port.portName();
    static const char* const kHints[] = {
        "9008", "QDLoader", "Qualcomm HS-USB", "QUSB_BULK", "Sahara", "Firehose",
    };
    for (const char* hint : kHints) {
        if (fingerprint.contains(QLatin1String(hint), Qt::CaseInsensitive)) return true;
    }
    return false;
}

/// 管理器显示名（日志用；与确认框里的版本号保持一致）。
QString managerLabelText(kc::root::RootManagerKind kind)
{
    switch (kind) {
    case kc::root::RootManagerKind::KernelSU: return QStringLiteral("KernelSU 3.3.1 · LKM");
    case kc::root::RootManagerKind::SukiSU: return QStringLiteral("SukiSU 4.2.0 · LKM");
    case kc::root::RootManagerKind::APatch: return QStringLiteral("APatch 11224");
    case kc::root::RootManagerKind::None: break;
    }
    return QStringLiteral("恢复原版");
}

/// 槽位显示名（与下拉文案一致）。
QString slotKeyText(kc::root::SlotTarget slot)
{
    switch (slot) {
    case kc::root::SlotTarget::A: return QStringLiteral("A 槽");
    case kc::root::SlotTarget::B: return QStringLiteral("B 槽");
    case kc::root::SlotTarget::Both: return QStringLiteral("双槽 A + B");
    }
    return QStringLiteral("A 槽");
}

} // namespace

Y700RootPage::Y700RootPage(QWidget* parent)
    : BasePage(parent)
    , m_alive(std::make_shared<std::atomic_bool>(true))
{
    setTitle(QStringLiteral("一键 Root"));
    buildUi();
    rebuildManagerItems();
    refreshPlanUi();
}

Y700RootPage::~Y700RootPage()
{
    stopWorker();
}

// ─────────────────────────────────────────────────────────────────────────────
//  界面
// ─────────────────────────────────────────────────────────────────────────────
void Y700RootPage::buildUi()
{
    auto* root = new QVBoxLayout(this);
    root->setContentsMargins(16, 12, 16, 10);
    root->setSpacing(16);

    m_notify = new NotificationBar(this);
    m_notify->hide();
    registerNotifyBar(m_notify);
    root->addWidget(m_notify);

    // ── 顶部风险条（Warning 色系，不用红）：改性引导分区必须先看见这句话 ────
    {
        auto* banner = new QFrame(this);
        banner->setObjectName(QStringLiteral("card"));
        banner->setAttribute(Qt::WA_StyledBackground, true);
        banner->setFrameShape(QFrame::StyledPanel);
        auto* row = new QHBoxLayout(banner);
        row->setContentsMargins(20, 14, 20, 14);
        row->setSpacing(12);
        auto* badge = new StatusPill(QStringLiteral("高风险操作"), Tone::Warn, banner);
        row->addWidget(badge, 0, Qt::AlignTop);
        auto* risk = new QLabel(
            QStringLiteral("本流程会改写引导分区（boot / init_boot / vbmeta / abl）。"
                           "请保持平板电量 50% 以上，全程不要断开 USB；失败时不要反复重启，"
                           "日志与工作目录会自动保留，便于排障。"),
            banner);
        risk->setObjectName(QStringLiteral("cardHint"));
        risk->setWordWrap(true);
        row->addWidget(risk, 1);
        root->addWidget(banner);
    }

    // ── 上半：设备与方案 + 内置资源（超长可滚）────────────────────────────
    auto* scroll = new QScrollArea(this);
    scroll->setWidgetResizable(true);
    scroll->setFrameShape(QFrame::NoFrame);
    scroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    auto* host = new QWidget(scroll);
    auto* cards = new QVBoxLayout(host);
    cards->setContentsMargins(0, 0, 4, 0);
    cards->setSpacing(16);
    scroll->setWidget(host);

    auto makeKeyLabel = [](const QString& text, QWidget* parent) {
        auto* label = new QLabel(text, parent);
        label->setObjectName(QStringLiteral("fieldLabel"));
        return label;
    };

    // ── 卡片① 设备与方案：机型 / 管理器 / 槽位 三列 ────────────────────────
    {
        auto* card = new Card(QStringLiteral("设备与方案"), host);
        card->setSubtitle(QStringLiteral("9008 端口、机型、管理器与写入槽位"));
        auto* body = card->bodyLayout();

        // 第一行：9008 端口 + 刷新 + 「用 root 权限重启」
        auto* portRow = new QHBoxLayout;
        portRow->setSpacing(10);
        portRow->addWidget(makeKeyLabel(QStringLiteral("9008 端口"), card->body()));
        m_portCombo = new QComboBox(card->body());
        m_portCombo->setMinimumWidth(220);
        m_portCombo->setToolTip(
            QStringLiteral("只列出 Qualcomm 9008（EDL）串口。未选择时，点开始会先尝试通过 ADB "
                         "让已开机的平板自动重启进入 9008。"));
        portRow->addWidget(m_portCombo, 1);
        m_refreshPortsButton = new QPushButton(QStringLiteral("刷新端口"), card->body());
        setButtonRole(m_refreshPortsButton, ButtonRole::Secondary, /*small=*/true);
        m_refreshPortsButton->setToolTip(QStringLiteral("重新枚举 Qualcomm 9008 端口；平板已开机连接时点开始会自动重启进 9008"));
        portRow->addWidget(m_refreshPortsButton);
        m_preferRootCheck = new QCheckBox(QStringLiteral("用 root 权限重启"), card->body());
        m_preferRootCheck->setChecked(true);
        m_preferRootCheck->setToolTip(
            QStringLiteral("已有 root 时先授权 Shell，再执行 reboot edl；没有 su 时自动退化为普通 ADB。"));
        m_preferRootCheck->setCursor(Qt::PointingHandCursor);
        portRow->addWidget(m_preferRootCheck);
        body->addLayout(portRow);

        // 第二行：机型 / 管理器 / 槽位 —— 三列等宽（控件类型保持原样）。
        auto* grid = new QGridLayout;
        grid->setHorizontalSpacing(12);
        grid->setVerticalSpacing(8);

        m_modelCombo = new QComboBox(card->body());
        m_modelCombo->addItem(QStringLiteral("Y700 一代"),
                              static_cast<int>(kc::root::Y700Model::Gen1));
        m_modelCombo->addItem(QStringLiteral("Y700 二代"),
                              static_cast<int>(kc::root::Y700Model::Gen2));
        m_modelCombo->addItem(QStringLiteral("Y700 三代 · TB321"),
                              static_cast<int>(kc::root::Y700Model::Gen3));
        m_modelCombo->addItem(QStringLiteral("Y700 四代 · TB322FC"),
                              static_cast<int>(kc::root::Y700Model::Fourth));
        m_modelCombo->addItem(QStringLiteral("Y700 五代 · TB323FU"),
                              static_cast<int>(kc::root::Y700Model::Gen5));
        m_modelCombo->addItem(QStringLiteral("Y700 无极 · TB324ZC"),
                              static_cast<int>(kc::root::Y700Model::Wuji));
        m_modelCombo->setCurrentIndex(
            m_modelCombo->findData(static_cast<int>(kc::root::Y700Model::Fourth)));

        m_managerCombo = new QComboBox(card->body());
        m_managerCombo->setMinimumWidth(150);

        m_slotCombo = new QComboBox(card->body());
        m_slotCombo->addItem(QStringLiteral("A 槽"), static_cast<int>(kc::root::SlotTarget::A));
        m_slotCombo->addItem(QStringLiteral("B 槽"), static_cast<int>(kc::root::SlotTarget::B));
        m_slotCombo->addItem(QStringLiteral("双槽 A + B"),
                             static_cast<int>(kc::root::SlotTarget::Both));
        m_slotCombo->setToolTip(
            QStringLiteral("选择 Root 写入槽位；双槽分别提取和修补，完成后保留当前启动槽。"
                           "恢复原版沿用原策略（本项禁用）。"));

        grid->addWidget(makeKeyLabel(QStringLiteral("机型"), card->body()), 0, 0);
        grid->addWidget(m_modelCombo, 0, 1);
        grid->addWidget(makeKeyLabel(QStringLiteral("管理器"), card->body()), 0, 2);
        grid->addWidget(m_managerCombo, 0, 3);
        grid->addWidget(makeKeyLabel(QStringLiteral("槽位"), card->body()), 0, 4);
        grid->addWidget(m_slotCombo, 0, 5);
        grid->setColumnStretch(1, 3);
        grid->setColumnStretch(3, 2);
        grid->setColumnStretch(5, 2);
        body->addLayout(grid);

        m_planHint = new QLabel(card->body());
        m_planHint->setObjectName(QStringLiteral("cardHint"));
        m_planHint->setWordWrap(true);
        body->addWidget(m_planHint);
        cards->addWidget(card);
    }

    // ── 卡片② 内置资源：路径 + 就绪 N / 缺失 M ────────────────────────────
    {
        auto* card = new Card(QStringLiteral("内置资源"), host);
        card->setSubtitle(QStringLiteral("写入前会按 manifest.json 逐项核对长度与 SHA256"));
        auto* body = card->bodyLayout();

        auto* pathRow = new QHBoxLayout;
        pathRow->setSpacing(10);
        pathRow->addWidget(makeKeyLabel(QStringLiteral("资源目录"), card->body()));
        m_resourcePathLabel = new QLabel(QStringLiteral("尚未读取"), card->body());
        m_resourcePathLabel->setObjectName(QStringLiteral("statusValue"));
        m_resourcePathLabel->setWordWrap(true);
        m_resourcePathLabel->setTextInteractionFlags(Qt::TextSelectableByMouse);
        pathRow->addWidget(m_resourcePathLabel, 1);
        m_openResourceDirButton = new QPushButton(QStringLiteral("打开目录"), card->body());
        setButtonRole(m_openResourceDirButton, ButtonRole::Ghost, /*small=*/true);
        m_openResourceDirButton->setEnabled(false);
        pathRow->addWidget(m_openResourceDirButton);
        body->addLayout(pathRow);

        auto* statusRow = new QHBoxLayout;
        statusRow->setSpacing(10);
        statusRow->addWidget(makeKeyLabel(QStringLiteral("校验状态"), card->body()));
        m_resourcePill = new StatusPill(QStringLiteral("未校验"), Tone::Idle, card->body());
        statusRow->addWidget(m_resourcePill);
        m_resourceStatusLabel = new QLabel(QStringLiteral("尚未校验"), card->body());
        m_resourceStatusLabel->setObjectName(QStringLiteral("statusValue"));
        m_resourceStatusLabel->setWordWrap(true);
        statusRow->addWidget(m_resourceStatusLabel, 1);
        m_verifyResourcesButton = new QPushButton(QStringLiteral("校验资源"), card->body());
        setButtonRole(m_verifyResourcesButton, ButtonRole::Primary, /*small=*/true);
        m_verifyResourcesButton->setToolTip(
            QStringLiteral("按 manifest.json 逐项核对内置资源的长度与 SHA256（写入前也会再核验）。"));
        statusRow->addWidget(m_verifyResourcesButton);
        body->addLayout(statusRow);

        body->addStretch(1);
        cards->addWidget(card);
    }

    cards->addStretch();
    root->addWidget(scroll, 1);

    // ── 卡片③ 执行（不进滚动区：主按钮 / 分段进度 / 结果必须常驻可见）─────
    {
        auto* execCard = new Card(QStringLiteral("执行"), this);
        execCard->setSubtitle(QStringLiteral("资源准备 → 识别 → 回读 → 修补 → 写入校验"));
        auto* body = execCard->bodyLayout();

        auto* buttonRow = new QHBoxLayout;
        buttonRow->setSpacing(8);
        m_startButton = new QPushButton(QStringLiteral("一键免解 Root"), execCard->body());
        setButtonRole(m_startButton, ButtonRole::Primary);
        m_startButton->setMinimumWidth(170);
        m_startButton->setToolTip(
            QStringLiteral("识别实际内核、启动签名与槽位，读取实际分区后现场修补并重签。未知底层不会套用旧镜像。"));
        m_installManagerButton = new QPushButton(QStringLiteral("安装管理器"), execCard->body());
        setButtonRole(m_installManagerButton, ButtonRole::Secondary);
        m_installManagerButton->setEnabled(false);
        m_cancelButton = new QPushButton(QStringLiteral("取消"), execCard->body());
        setButtonRole(m_cancelButton, ButtonRole::Ghost);
        m_cancelButton->setEnabled(false);
        m_cancelButton->setToolTip(
            QStringLiteral("只取消资源准备 / 读分区阶段；写入分区开始后不可中断。"));
        buttonRow->addWidget(m_startButton);
        buttonRow->addWidget(m_installManagerButton);
        buttonRow->addStretch();
        buttonRow->addWidget(m_cancelButton);
        body->addLayout(buttonRow);

        // 分段进度：5 步药丸（待执行 / 进行中 / 完成），下面保留细进度条报精确百分比。
        auto* stepRow = new QHBoxLayout;
        stepRow->setSpacing(6);
        const QStringList stepNames = { QStringLiteral("准备资源"), QStringLiteral("识别设备"),
                                        QStringLiteral("回读分区"), QStringLiteral("修补重签"),
                                        QStringLiteral("写入校验") };
        m_stepPills.clear();
        for (int i = 0; i < stepNames.size(); ++i) {
            auto* pill = new StatusPill(
                QStringLiteral("%1 %2").arg(i + 1).arg(stepNames.at(i)), Tone::Idle,
                execCard->body());
            m_stepPills.append(pill);
            stepRow->addWidget(pill);
        }
        stepRow->addStretch(1);
        body->addLayout(stepRow);

        auto* progressRow = new QHBoxLayout;
        progressRow->setSpacing(8);
        m_phaseLabel = new QLabel(QStringLiteral("就绪"), execCard->body());
        m_phaseLabel->setObjectName(QStringLiteral("statusLabel"));
        m_phaseLabel->setMinimumWidth(120);
        // 阶段文案可能很长（含端口/计数）；允许被布局压缩，避免把进度条挤没。
        m_phaseLabel->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Preferred);
        m_progressBar = new QProgressBar(execCard->body());
        m_progressBar->setRange(0, 100);
        m_progressBar->setValue(0);
        m_progressBar->setTextVisible(false);
        m_percentLabel = new QLabel(QStringLiteral("0%"), execCard->body());
        m_percentLabel->setObjectName(QStringLiteral("statusValue"));
        m_percentLabel->setAlignment(Qt::AlignRight | Qt::AlignVCenter);
        m_percentLabel->setFixedWidth(46);
        progressRow->addWidget(m_phaseLabel, 2);
        progressRow->addWidget(m_progressBar, 3);
        progressRow->addWidget(m_percentLabel);
        body->addLayout(progressRow);

        auto* resultGrid = new QGridLayout;
        resultGrid->setHorizontalSpacing(10);
        resultGrid->setVerticalSpacing(4);
        resultGrid->setColumnStretch(1, 1);
        resultGrid->setColumnStretch(3, 1);

        m_resultStatus = new QLabel(QStringLiteral("尚未执行"), execCard->body());
        m_resultStatus->setObjectName(QStringLiteral("statusValue"));
        m_resultStatus->setWordWrap(true);
        m_resultSlots = new QLabel(QStringLiteral("—"), execCard->body());
        m_resultSlots->setObjectName(QStringLiteral("statusValue"));
        m_resultReadback = new QLabel(QStringLiteral("—"), execCard->body());
        m_resultReadback->setObjectName(QStringLiteral("statusValue"));
        m_resultManager = new QLabel(QStringLiteral("—"), execCard->body());
        m_resultManager->setObjectName(QStringLiteral("statusValue"));

        resultGrid->addWidget(makeKeyLabel(QStringLiteral("结果"), execCard->body()), 0, 0);
        resultGrid->addWidget(m_resultStatus, 0, 1, 1, 3);
        resultGrid->addWidget(makeKeyLabel(QStringLiteral("写入槽位"), execCard->body()), 1, 0);
        resultGrid->addWidget(m_resultSlots, 1, 1);
        resultGrid->addWidget(makeKeyLabel(QStringLiteral("镜像回读"), execCard->body()), 1, 2);
        resultGrid->addWidget(m_resultReadback, 1, 3);
        resultGrid->addWidget(makeKeyLabel(QStringLiteral("管理器"), execCard->body()), 2, 0);
        resultGrid->addWidget(m_resultManager, 2, 1, 1, 3);
        body->addLayout(resultGrid);

        root->addWidget(execCard, 0);
    }

    // ── 下半：详细日志 ────────────────────────────────────────────────────
    {
        auto* logCard = new Card(QStringLiteral("运行日志"), this);
        logCard->setMinimumHeight(88);
        logCard->setMaximumHeight(118);
        auto* log = new LogView(logCard->body());
        log->setMinimumHeight(48);
        registerLogView(log);
        logCard->bodyLayout()->addWidget(log, 1);
        // 第二轮版式：矮日志条也可收起，把高度还给上面的 Root 操作区。
        logCard->setCollapsible();
        root->addWidget(logCard, 0);
    }

    // ── 接线 ──────────────────────────────────────────────────────────────
    connect(m_refreshPortsButton, &QPushButton::clicked, this,
            [this] { refreshPorts(/*userInitiated=*/true); });
    connect(m_modelCombo, &QComboBox::currentIndexChanged, this, [this](int) {
        rebuildManagerItems();
        refreshPlanUi();
    });
    connect(m_managerCombo, &QComboBox::currentIndexChanged, this,
            [this](int) { refreshPlanUi(); });
    connect(m_slotCombo, &QComboBox::currentIndexChanged, this,
            [this](int) { refreshPlanUi(); });
    connect(m_verifyResourcesButton, &QPushButton::clicked, this,
            [this] { verifyResourcesAsync(/*userInitiated=*/true); });
    connect(m_openResourceDirButton, &QPushButton::clicked, this,
            [this] { openResourceDir(); });
    connect(m_startButton, &QPushButton::clicked, this, [this] { startRoot(); });
    connect(m_installManagerButton, &QPushButton::clicked, this,
            [this] { startInstallManager(); });
    connect(m_cancelButton, &QPushButton::clicked, this, [this] { cancelRun(); });

    // 初始占位项（真正的端口枚举在 onActivated，避免拖慢整个外壳的启动）。
    m_portCombo->addItem(QStringLiteral("自动（开始前通过 ADB 重启进入 9008）"), QString());
    resetStepProgress();
}

void Y700RootPage::updateStepProgress(int percent)
{
    if (m_stepPills.isEmpty()) return;
    const int value = qBound(0, percent, 100);
    // 五段边界：0-14 准备 / 15-34 识别 / 35-59 回读 / 60-84 修补 / 85+ 写入校验。
    static const int kBounds[5] = { 15, 35, 60, 85, 100 };
    int active = 0;
    while (active < 4 && value >= kBounds[active]) ++active;

    for (int i = 0; i < m_stepPills.size(); ++i) {
        StatusPill* pill = m_stepPills.at(i);
        if (value >= 100 || i < active) {
            pill->setTone(Tone::Ok);
        } else if (i == active) {
            pill->setTone(Tone::Accent);
        } else {
            pill->setTone(Tone::Idle);
        }
    }
}

void Y700RootPage::resetStepProgress()
{
    for (StatusPill* pill : m_stepPills) {
        if (pill) pill->setTone(Tone::Idle);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  端口 / 方案状态
// ─────────────────────────────────────────────────────────────────────────────
void Y700RootPage::refreshPorts(bool userInitiated)
{
    if (m_busy || !m_portCombo) return;

    const QString previous = m_portCombo->currentData().toString();
    {
        const QSignalBlocker blocker(m_portCombo);
        m_portCombo->clear();

        int edlCount = 0;
        const auto ports = QSerialPortInfo::availablePorts();
        for (const QSerialPortInfo& port : ports) {
            if (!isQualcommEdlPort(port)) continue;
            ++edlCount;
            const QString description = port.description().trimmed().isEmpty()
                                            ? QStringLiteral("Qualcomm 9008")
                                            : port.description().trimmed();
            m_portCombo->addItem(QStringLiteral("%1 · %2").arg(port.portName(), description),
                                 port.portName());
        }

        if (edlCount == 0) {
            m_portCombo->addItem(QStringLiteral("未发现端口（开始时尝试 ADB 进入 9008）"), QString());
        } else {
            const int index = m_portCombo->findData(previous);
            m_portCombo->setCurrentIndex(index >= 0 ? index : 0);
        }

        if (userInitiated) {
            if (edlCount > 0) {
                logInfo(QStringLiteral("已枚举到 %1 个 Qualcomm 9008 端口。").arg(edlCount));
            } else {
                logWarning(QStringLiteral("未发现 Qualcomm 9008 端口：可保持平板开机（已开 USB 调试）直接点开始，"
                            "程序会先用 ADB 重启进入 9008；也可手动进入后点「刷新端口」。"));
            }
        }
    }
    refreshPlanUi();
}

void Y700RootPage::rebuildManagerItems()
{
    if (!m_managerCombo) return;

    const int previous = m_managerCombo->currentData().toInt();
    const kc::root::Y700Model model = currentModel();

    const QSignalBlocker blocker(m_managerCombo);
    m_managerCombo->clear();
    m_managerCombo->addItem(QStringLiteral("KernelSU"),
                            static_cast<int>(kc::root::RootManagerKind::KernelSU));
    m_managerCombo->addItem(QStringLiteral("SukiSU（杂鱼）"),
                            static_cast<int>(kc::root::RootManagerKind::SukiSU));
    if (model == kc::root::Y700Model::Fourth) {
        m_managerCombo->addItem(QStringLiteral("APatch"),
                                static_cast<int>(kc::root::RootManagerKind::APatch));
        m_managerCombo->addItem(QStringLiteral("恢复原版"), -1);
    }

    int target = m_managerCombo->findData(previous);
    if (target < 0 && previous < 0 && model == kc::root::Y700Model::Fourth) {
        target = m_managerCombo->findData(-1);
    }
    if (target < 0) target = 0;
    m_managerCombo->setCurrentIndex(target);
}

void Y700RootPage::refreshPlanUi()
{
    if (!m_startButton) return;

    const bool restore = restoreSelected();
    const kc::root::Y700Model model = currentModel();
    const bool rootSupported = kc::root::modelRootAvailable(model);
    const QString unsupportedHint = rootSupported
        ? QString()
        : QStringLiteral("%1：%2").arg(kc::root::modelDisplayName(model),
                                       kc::root::modelResourceStatus(model));

    if (m_portCombo) m_portCombo->setEnabled(!m_busy);
    if (m_refreshPortsButton) m_refreshPortsButton->setEnabled(!m_busy);
    if (m_modelCombo) m_modelCombo->setEnabled(!m_busy);
    if (m_managerCombo) m_managerCombo->setEnabled(!m_busy);
    if (m_slotCombo) m_slotCombo->setEnabled(!m_busy && !restore);
    if (m_preferRootCheck) m_preferRootCheck->setEnabled(!m_busy);
    if (m_verifyResourcesButton) m_verifyResourcesButton->setEnabled(!m_busy && !m_resourcesChecking);
    if (m_openResourceDirButton) m_openResourceDirButton->setEnabled(!m_resourceRoot.isEmpty());

    m_startButton->setEnabled(!m_busy && rootSupported);
    m_startButton->setText(restore ? QStringLiteral("一键恢复原版")
                                   : QStringLiteral("一键免解 Root"));
    m_startButton->setToolTip(
        !rootSupported
            ? unsupportedHint
            : (restore ? QStringLiteral("识别当前系统并恢复配套原包启动镜像；完整回读后进入系统，"
                                        "不安装管理器、不回锁 BL。缺少资源或启动链不匹配时停止。")
                       : QStringLiteral("识别实际内核、启动签名与槽位，读取实际分区后现场修补并重签。"
                                        "未知底层不会套用旧镜像。")));

    if (m_installManagerButton) {
        // 单独补装：设备已开机 + USB 调试授权时，用 ADB 直接装所选管理器，
        // 不进入 9008、不写任何分区（恢复原版分支不装管理器）。
        const auto manager = currentManager();
        const bool canInstall = !restore && !m_busy && rootSupported
                                && manager != kc::root::RootManagerKind::None;
        m_installManagerButton->setEnabled(canInstall);
        m_installManagerButton->setToolTip(
            restore ? QStringLiteral("恢复原版不安装管理器。")
                    : QStringLiteral("用 ADB 为已开机的平板单独安装/补装所选管理器；"
                                     "不进入 9008、不写分区。管理器也会随「一键免解 Root」自动安装。"));
    }
    if (m_cancelButton) m_cancelButton->setEnabled(m_busy);

    if (m_planHint) {
        if (!rootSupported) {
            m_planHint->setText(unsupportedHint);
        } else if (restore) {
            m_planHint->setText(
                QStringLiteral("恢复原版（仅四代）：写回配套原厂启动镜像并完整回读；"
                               "不安装管理器、不回锁 BL，已有管理器应用保留。"));
        } else if (model == kc::root::Y700Model::Gen5) {
            m_planHint->setText(
                QStringLiteral("五代 TB323FU：写入 efisp 与所选槽位 init_boot；执行前核验内核、"
                               "4 KiB 与实际启动链。"));
        } else if (model == kc::root::Y700Model::Wuji) {
            m_planHint->setText(
                QStringLiteral("无极 TB324ZC：写入 ABL、efisp 与所选槽位 init_boot；"
                               "执行前核验设备身份与实际启动链。"));
        } else {
            m_planHint->setText(
                QStringLiteral("四代 TB322FC：读实际 boot / init_boot / vbmeta / abl，"
                               "现场修补并 AVB 重签，完整回读通过后才请求启动。"));
        }
    }
}

void Y700RootPage::setLabelState(QLabel* label, const char* state)
{
    if (!label) return;
    label->setProperty("linkState", QString::fromLatin1(state));
    label->style()->unpolish(label);
    label->style()->polish(label);
    label->update();
}

// ─────────────────────────────────────────────────────────────────────────────
//  内置资源校验
// ─────────────────────────────────────────────────────────────────────────────
void Y700RootPage::verifyResourcesAsync(bool userInitiated)
{
    if (m_resourcesChecking) return;

    m_resourcesChecking = true;
    const QString root = m_resourceRoot.isEmpty() ? kc::root::Y700Resources::defaultRoot()
                                                  : m_resourceRoot;
    if (!root.isEmpty() && m_resourcePathLabel) {
        m_resourcePathLabel->setText(QDir::toNativeSeparators(root));
    }
    if (m_resourceStatusLabel) {
        m_resourceStatusLabel->setText(QStringLiteral("正在校验内置资源…"));
        setLabelState(m_resourceStatusLabel, "");
    }
    if (m_verifyResourcesButton) {
        m_verifyResourcesButton->setEnabled(false);
        m_verifyResourcesButton->setText(QStringLiteral("正在校验…"));
    }
    refreshPlanUi();

    QPointer<Y700RootPage> guard(this);
    QThreadPool::globalInstance()->start(new LambdaTask([guard, root, userInitiated] {
        kc::root::Y700Resources resources;
        QString error;
        bool loaded = false;
        if (!root.isEmpty()) {
            loaded = resources.load(root, &error);
        } else {
            loaded = resources.loadDefault(&error);
        }

        int entryCount = 0;
        QStringList failures;
        QString resolvedRoot = root;
        if (loaded) {
            entryCount = resources.entryCount();
            resolvedRoot = resources.rootDir();
            (void)resources.verifyAll(&failures);
        }

        if (!guard) return;
        QMetaObject::invokeMethod(
            guard.data(),
            [guard, loaded, entryCount, failures, resolvedRoot, error, userInitiated] {
                if (!guard) return;
                guard->applyResourceResult(loaded, entryCount, failures, resolvedRoot, error,
                                           userInitiated);
            },
            Qt::QueuedConnection);
    }));
}

void Y700RootPage::applyResourceResult(bool loaded, int entryCount, const QStringList& failures,
                                       const QString& root, const QString& error, bool userInitiated)
{
    m_resourcesChecking = false;
    m_resourcesChecked = loaded;
    m_resourceRoot = root;
    m_resourceTotal = entryCount;
    m_resourceMissing = failures.size();
    m_resourceFailures = failures;

    if (m_verifyResourcesButton) m_verifyResourcesButton->setText(QStringLiteral("校验资源"));

    if (!root.isEmpty() && m_resourcePathLabel) {
        m_resourcePathLabel->setText(QDir::toNativeSeparators(root));
    } else if (m_resourcePathLabel) {
        m_resourcePathLabel->setText(QStringLiteral("未找到内置 y700root 资源目录"));
    }

    if (!loaded) {
        const QString detail = error.isEmpty() ? QStringLiteral("未找到或无法读取 manifest.json") : error;
        if (m_resourceStatusLabel) {
            m_resourceStatusLabel->setText(QStringLiteral("资源清单未加载：%1").arg(detail));
            setLabelState(m_resourceStatusLabel, "failed");
        }
        if (m_resourcePill) {
            m_resourcePill->setTone(Tone::Danger);
            m_resourcePill->updateText(QStringLiteral("缺失"));
        }
        logWarning(QStringLiteral("内置 Root 资源未就绪：%1").arg(detail));
        if (userInitiated) {
            ThemedMessageBox::warning(
                this, QStringLiteral("Root 资源未就绪"),
                QStringLiteral("未找到内置 Root 资源目录或清单：\n%1\n\n"
                               "请确认程序目录下的 y700root\\ 完整（随安装包分发）。"
                               "资源未就绪时不会进入 9008 或写入。")
                    .arg(detail));
        }
    } else {
        const int ready = qMax(0, entryCount - failures.size());
        if (m_resourceStatusLabel) {
            m_resourceStatusLabel->setText(
                QStringLiteral("就绪 %1 / 缺失 %2（清单共 %3 项）")
                    .arg(ready)
                    .arg(failures.size())
                    .arg(entryCount));
            setLabelState(m_resourceStatusLabel, failures.isEmpty() ? "ok" : "failed");
        }
        if (m_resourcePill) {
            m_resourcePill->setTone(failures.isEmpty() ? Tone::Ok : Tone::Warn);
            m_resourcePill->updateText(
                failures.isEmpty()
                    ? QStringLiteral("就绪")
                    : QStringLiteral("缺失 %1 项").arg(failures.size()));
        }
        if (failures.isEmpty()) {
            logSuccess(QStringLiteral("内置 Root 资源校验通过（%1 项，长度 + SHA256 一致）。")
                           .arg(entryCount));
        } else {
            logWarning(QStringLiteral("内置 Root 资源缺失或损坏 %1 项：").arg(failures.size()));
            const int detailed = qMin(failures.size(), 12);
            for (int i = 0; i < detailed; ++i) logWarning(QStringLiteral("· %1").arg(failures.at(i)));
            if (failures.size() > detailed) {
                logWarning(QStringLiteral("· 其余 %1 项略（详见资源清单）").arg(failures.size() - detailed));
            }
            if (userInitiated) {
                ThemedMessageBox::warning(
                    this, QStringLiteral("Root 资源未就绪"),
                    QStringLiteral("内置 Root 资源缺失或损坏 %1 项。\n"
                                   "请重新解压完整程序包后再试；资源修复前不会进入 9008 或写入。\n"
                                   "详细清单见下方运行日志。")
                        .arg(failures.size()));
            }
        }
    }

    refreshPlanUi();
}

void Y700RootPage::openResourceDir()
{
    if (m_resourceRoot.isEmpty()) {
        notify(QStringLiteral("尚未找到内置资源目录。"), static_cast<int>(NotifyLevel::Warning));
        return;
    }
    if (!QDesktopServices::openUrl(QUrl::fromLocalFile(m_resourceRoot))) {
        error(QStringLiteral("无法打开资源目录：%1").arg(QDir::toNativeSeparators(m_resourceRoot)));
        return;
    }
    logInfo(QStringLiteral("已打开资源目录：%1").arg(QDir::toNativeSeparators(m_resourceRoot)));
}

// ─────────────────────────────────────────────────────────────────────────────
//  当前选择
// ─────────────────────────────────────────────────────────────────────────────
kc::root::Y700Model Y700RootPage::currentModel() const
{
    if (!m_modelCombo) return kc::root::Y700Model::Unknown;
    return static_cast<kc::root::Y700Model>(m_modelCombo->currentData().toInt());
}

kc::root::RootManagerKind Y700RootPage::currentManager() const
{
    if (!m_managerCombo || restoreSelected()) return kc::root::RootManagerKind::None;
    return static_cast<kc::root::RootManagerKind>(m_managerCombo->currentData().toInt());
}

kc::root::SlotTarget Y700RootPage::currentSlot() const
{
    if (!m_slotCombo) return kc::root::SlotTarget::A;
    return static_cast<kc::root::SlotTarget>(m_slotCombo->currentData().toInt());
}

bool Y700RootPage::restoreSelected() const
{
    if (!m_managerCombo) return false;
    return m_managerCombo->currentData().toInt() < 0;
}

QString Y700RootPage::confirmText() const
{
    if (restoreSelected()) {
        return QStringLiteral(
                   "是否恢复当前系统的原包初始状态？\n"
                   "恢复后进入系统，不安装 Root 管理器。\n"
                   "仅恢复对应原包启动镜像，不回锁 BL；已有管理器应用保留。");
    }

    QString question;
    switch (currentManager()) {
    case kc::root::RootManagerKind::KernelSU:
        question = QStringLiteral("是否更换为 KernelSU 3.3.1（32680）？");
        break;
    case kc::root::RootManagerKind::SukiSU:
        question = QStringLiteral("是否更换为 杂鱼 SukiSU 4.2.0（40900）？");
        break;
    case kc::root::RootManagerKind::APatch:
        question = QStringLiteral("是否更换为 APatch 11224？");
        break;
    case kc::root::RootManagerKind::None:
        break;
    }

    QString slotText;
    switch (currentSlot()) {
    case kc::root::SlotTarget::A: slotText = QStringLiteral("A 槽"); break;
    case kc::root::SlotTarget::B: slotText = QStringLiteral("B 槽"); break;
    case kc::root::SlotTarget::Both: slotText = QStringLiteral("双槽 A + B"); break;
    }

    QString text = question;
    text += QStringLiteral("\n\n写入槽位：%1\n").arg(slotText);
    switch (currentSlot()) {
    case kc::root::SlotTarget::A:
        text += QStringLiteral("完成后启动：A 槽\n");
        break;
    case kc::root::SlotTarget::B:
        text += QStringLiteral("完成后启动：B 槽\n");
        break;
    case kc::root::SlotTarget::Both:
        text += QStringLiteral("完成后启动：保留当前启动槽\n");
        break;
    }
    text += QStringLiteral("所选槽位分别提取、修补并完整回读。");
    return text;
}

// ─────────────────────────────────────────────────────────────────────────────
//  执行
// ─────────────────────────────────────────────────────────────────────────────
void Y700RootPage::startInstallManager()
{
    if (m_busy || !m_alive->load(std::memory_order_relaxed)) return;
    if (!kc::MembershipService::ensureAllowed(QStringLiteral("Y700 Root"),
                                              QStringLiteral("y700.install_manager")))
        return;

    if (!kc::root::modelRootAvailable(currentModel())) {
        ThemedMessageBox::warning(
            this, QStringLiteral("安装管理器"),
            QStringLiteral("%1：%2").arg(
                kc::root::modelDisplayName(currentModel()),
                kc::root::modelResourceStatus(currentModel())));
        return;
    }

    if (!m_resourcesChecked) {
        if (!m_resourcesChecking) {
            notify(QStringLiteral("正在校验内置 Root 资源，请稍候再试。"),
                   static_cast<int>(NotifyLevel::Info));
            verifyResourcesAsync(/*userInitiated=*/false);
        }
        return;
    }
    if (m_resourceMissing > 0) {
        ThemedMessageBox::warning(
            this, QStringLiteral("安装管理器"),
            QStringLiteral("内置 Root 资源缺失或损坏 %1 项，不能安装。\n"
                           "请点「校验资源」查看详细清单，修复资源后再试。")
                .arg(m_resourceMissing));
        return;
    }
    if (restoreSelected()) {
        ThemedMessageBox::information(this, QStringLiteral("安装管理器"),
                                      QStringLiteral("「恢复原版」不安装管理器，请先切换回具体管理器。"));
        return;
    }
    const kc::root::Y700Model model = currentModel();
    const kc::root::RootManagerKind manager = currentManager();
    if (model == kc::root::Y700Model::Unknown || manager == kc::root::RootManagerKind::None) {
        ThemedMessageBox::warning(this, QStringLiteral("安装管理器"),
                                  QStringLiteral("请先选择机型和管理器。"));
        return;
    }
    if (manager == kc::root::RootManagerKind::APatch
        && model != kc::root::Y700Model::Fourth) {
        ThemedMessageBox::warning(this, QStringLiteral("安装管理器"),
                                  QStringLiteral("该机型不支持 APatch 管理器。"));
        return;
    }

    if (ThemedMessageBox::question(
            this, QStringLiteral("安装管理器"),
            QStringLiteral("将用 ADB 为已开机的平板安装：%1\n\n"
                           "设备需已开机并允许这台电脑调试；不进入 9008、不写分区。\n"
                           "如果系统里已装同包但签名不同，会再询问是否卸载重装。")
                .arg(managerLabelText(manager)),
            QMessageBox::Yes | QMessageBox::No, QMessageBox::No) != QMessageBox::Yes) {
        logInfo(QStringLiteral("已取消安装管理器。"));
        return;
    }

    kc::root::RootRequest request;
    request.model = model;
    request.action = kc::root::RootAction::InstallManager;
    request.manager = manager;
    request.slotTarget = currentSlot();
    request.resourceRoot = m_resourceRoot;
    request.portName = QString();   // 只走 ADB，不需要 9008 端口
    request.preferRoot = m_preferRootCheck && m_preferRootCheck->isChecked();

    ensureWorker();
    if (!m_worker) {
        ThemedMessageBox::critical(this, QStringLiteral("安装管理器"),
                                   QStringLiteral("工作线程创建失败，未执行任何操作。"));
        return;
    }

    m_lastRunRestore = false;
    setBusy(true);
    if (m_phaseLabel) m_phaseLabel->setText(QStringLiteral("准备安装管理器…"));
    if (m_progressBar) m_progressBar->setValue(0);
    if (m_percentLabel) m_percentLabel->setText(QStringLiteral("0%"));
    updateStepProgress(0);
    if (m_resultStatus) m_resultStatus->setText(QStringLiteral("执行中…"));
    if (m_resultSlots) m_resultSlots->setText(QStringLiteral("—"));
    if (m_resultReadback) m_resultReadback->setText(QStringLiteral("—（不写分区）"));
    if (m_resultManager) m_resultManager->setText(QStringLiteral("安装中…"));

    logView()->appendSection(QStringLiteral("安装管理器"));
    logInfo(QStringLiteral("机型：%1；管理器：%2；方式：ADB 单独安装（不进 9008）")
                .arg(kc::root::modelDisplayName(model), managerLabelText(manager)));
    emit startRequested(request);
}

void Y700RootPage::startRoot()
{
    if (m_busy || !m_alive->load(std::memory_order_relaxed)) return;
    // 「恢复原版」与「一键 Root」同入口，按当前选择区分动作键。
    if (!kc::MembershipService::ensureAllowed(QStringLiteral("Y700 Root"),
                                              restoreSelected()
                                                  ? QStringLiteral("y700.restore")
                                                  : QStringLiteral("y700.root")))
        return;

    // 一代/二代/三代：只识别、不支持 Root（与原工具一致）。
    if (!kc::root::modelRootAvailable(currentModel())) {
        ThemedMessageBox::warning(
            this, QStringLiteral("一键 Root"),
            QStringLiteral("%1：%2").arg(
                kc::root::modelDisplayName(currentModel()),
                kc::root::modelResourceStatus(currentModel())));
        return;
    }

    // ① 资源（未校验就先跑一次校验，不弹确认框）
    if (!m_resourcesChecked) {
        if (!m_resourcesChecking) {
            notify(QStringLiteral("正在校验内置 Root 资源，请稍候再试。"),
                   static_cast<int>(NotifyLevel::Info));
            verifyResourcesAsync(/*userInitiated=*/false);
        }
        return;
    }
    if (m_resourceMissing > 0) {
        ThemedMessageBox::warning(
            this, QStringLiteral("一键 Root"),
            QStringLiteral("内置 Root 资源缺失或损坏 %1 项，不能开始。\n"
                           "请点「校验资源」查看详细清单，修复资源后再试；"
                           "资源未就绪时不会进入 9008 或写入。")
                .arg(m_resourceMissing));
        return;
    }

    // ② 端口 / 机型 / 管理器 / 槽位
    const QString port = m_portCombo ? m_portCombo->currentData().toString() : QString();
    if (port.isEmpty()) {
        // 允许不选端口：RootWorker 会先用随包 ADB 把已开机的平板重启进 9008，
        // 再自动枚举端口（原工具的「进入 9008」步骤）。这里只做提示，不拦截。
        logInfo(QStringLiteral("未选择 9008 端口：开始后将先尝试通过 ADB 重启进入 9008。"));
    }

    const kc::root::Y700Model model = currentModel();
    if (model == kc::root::Y700Model::Unknown) {
        ThemedMessageBox::warning(this, QStringLiteral("一键 Root"),
                                  QStringLiteral("请选择目标机型。"));
        return;
    }

    const bool restore = restoreSelected();
    const kc::root::RootManagerKind manager = currentManager();
    if (!restore && manager == kc::root::RootManagerKind::None) {
        ThemedMessageBox::warning(this, QStringLiteral("一键 Root"),
                                  QStringLiteral("请选择要安装的 Root 管理器。"));
        return;
    }

    // ③ 唯一一次确认框（默认按钮 No；取消无任何副作用）
    const QString title = restore ? QStringLiteral("恢复原版") : QStringLiteral("一键 Root");
    if (ThemedMessageBox::question(this, title, confirmText(),
                                   QMessageBox::Yes | QMessageBox::No,
                                   QMessageBox::No) != QMessageBox::Yes) {
        logInfo(QStringLiteral("已取消（未进入 9008、未写入）。"));
        return;
    }

    kc::root::RootRequest request;
    request.model = model;
    request.action = restore ? kc::root::RootAction::RestoreOriginal : kc::root::RootAction::Root;
    request.manager = manager;
    request.slotTarget = currentSlot();
    request.resourceRoot = m_resourceRoot;
    request.portName = port;
    request.preferRoot = m_preferRootCheck && m_preferRootCheck->isChecked();

    ensureWorker();
    if (!m_worker) {
        ThemedMessageBox::critical(this, QStringLiteral("一键 Root"),
                                   QStringLiteral("Root 工作线程创建失败，未执行任何操作。"));
        return;
    }

    m_lastRunRestore = restore;
    setBusy(true);
    if (m_phaseLabel) m_phaseLabel->setText(QStringLiteral("正在准备…"));
    if (m_progressBar) m_progressBar->setValue(0);
    if (m_percentLabel) m_percentLabel->setText(QStringLiteral("0%"));
    updateStepProgress(0);
    if (m_resultStatus) {
        m_resultStatus->setText(QStringLiteral("执行中…"));
        setLabelState(m_resultStatus, "");
    }
    if (m_resultSlots) m_resultSlots->setText(QStringLiteral("识别中…"));
    if (m_resultReadback) m_resultReadback->setText(QStringLiteral("—"));
    if (m_resultManager) m_resultManager->setText(QStringLiteral("—"));

    logView()->appendSection(restore ? QStringLiteral("一键恢复原版") : QStringLiteral("一键免解 Root"));
    logInfo(QStringLiteral("机型：%1；管理器：%2；槽位：%3；端口：%4；用 root 权限重启：%5")
                .arg(kc::root::modelDisplayName(model),
                     restore ? QStringLiteral("恢复原版") : managerLabelText(manager),
                     slotKeyText(currentSlot()),
                     port,
                     request.preferRoot ? QStringLiteral("是") : QStringLiteral("否")));

    emit startRequested(request);
}

void Y700RootPage::cancelRun()
{
    if (!m_worker) return;
    // DirectConnection：跨线程也要立刻落到 worker 的原子取消位上。
    QMetaObject::invokeMethod(m_worker, &kc::root::RootWorker::cancel, Qt::DirectConnection);
    if (m_cancelButton) m_cancelButton->setEnabled(false);
    logWarning(QStringLiteral("已请求取消：资源准备 / 读分区阶段会尽快停止；"
                              "写入分区开始后不可中断，请保持 USB 连接。"));
    if (m_phaseLabel) m_phaseLabel->setText(QStringLiteral("正在取消…（写入开始后不会中断）"));
}

void Y700RootPage::setBusy(bool busy)
{
    m_busy = busy;
    refreshPlanUi();
}

// ─────────────────────────────────────────────────────────────────────────────
//  worker / 线程
// ─────────────────────────────────────────────────────────────────────────────
void Y700RootPage::ensureWorker()
{
    if (m_thread) return;

    qRegisterMetaType<kc::root::RootRequest>("kc::root::RootRequest");
    qRegisterMetaType<kc::root::RootResult>("kc::root::RootResult");

    const std::shared_ptr<std::atomic_bool> alive = m_alive;

    m_thread = new QThread(this);
    m_thread->setObjectName(QStringLiteral("y700-root-worker"));

    m_worker = new kc::root::RootWorker;   // 无 parent：moveToThread 后归线程所有
    m_worker->moveToThread(m_thread);

    kc::root::RootCallbacks callbacks;
    callbacks.log = [this, alive](const QString& line) {
        if (!alive->load(std::memory_order_relaxed)) return;
        logInfo(line);
    };
    callbacks.status = [this, alive](const QString& text) {
        if (!alive->load(std::memory_order_relaxed)) return;
        runOnUi([this, alive, text] {
            if (!alive->load(std::memory_order_relaxed)) return;
            if (!m_phaseLabel) return;
            m_phaseLabel->setText(text);
            m_phaseLabel->setToolTip(text);
        });
    };
    callbacks.progress = [this, alive](int percent) {
        if (!alive->load(std::memory_order_relaxed)) return;
        runOnUi([this, alive, percent] {
            if (!alive->load(std::memory_order_relaxed)) return;
            const int value = qBound(0, percent, 100);
            if (m_progressBar) m_progressBar->setValue(value);
            if (m_percentLabel) m_percentLabel->setText(QStringLiteral("%1%").arg(value));
            updateStepProgress(value);
        });
    };
    callbacks.confirm = [this, alive](const QString& detail) {
        if (!alive->load(std::memory_order_relaxed)) return false;
        return requestConfirm(detail);
    };
    callbacks.androidWait = [this, alive](const QString& text) {
        if (!alive->load(std::memory_order_relaxed)) return;
        runOnUi([this, alive, text] {
            if (!alive->load(std::memory_order_relaxed)) return;
            if (!text.isEmpty() && m_phaseLabel) m_phaseLabel->setText(text);
            if (!text.isEmpty()) logInfo(text);
        });
    };
    m_worker->setCallbacks(callbacks);

    connect(this, &Y700RootPage::startRequested, m_worker, &kc::root::RootWorker::run);
    connect(m_worker, &kc::root::RootWorker::finished, this,
            &Y700RootPage::onWorkerFinished, Qt::QueuedConnection);
    connect(m_worker, &kc::root::RootWorker::stageReady, this,
            [this, alive](const QString& directory) {
                if (!alive->load(std::memory_order_relaxed)) return;
                runOnUi([this, alive, directory] {
                    if (!alive->load(std::memory_order_relaxed)) return;
                    logInfo(QStringLiteral("本次工作目录：%1")
                                .arg(QDir::toNativeSeparators(directory)));
                });
            },
            Qt::QueuedConnection);

    m_thread->start();
}

void Y700RootPage::stopWorker()
{
    if (m_alive) m_alive->store(false, std::memory_order_relaxed);
    if (!m_thread) return;

    if (m_worker) {
        QMetaObject::invokeMethod(m_worker, &kc::root::RootWorker::cancel, Qt::DirectConnection);
    }
    m_thread->quit();
    if (!m_thread->wait(15000)) {
        // worker 卡在不可中断的写盘 / 阻塞确认里：不删除运行中的对象，交给进程退出回收。
        qWarning("Y700RootPage: Root worker 未能在 15s 内停止，保留线程对象以免崩溃。");
        m_thread->setParent(nullptr);
        m_thread = nullptr;
        m_worker = nullptr;
        return;
    }
    delete m_worker;
    m_worker = nullptr;
    delete m_thread;
    m_thread = nullptr;
}

bool Y700RootPage::requestConfirm(const QString& detail)
{
    if (!m_alive->load(std::memory_order_relaxed)) return false;

    bool accepted = false;
    const std::shared_ptr<std::atomic_bool> alive = m_alive;
    // BlockingQueuedConnection：worker 线程卡住等用户回答；UI 线程在弹窗的
    // 嵌套事件循环里照常转（动画/重绘不受影响），所以不会死锁。
    QMetaObject::invokeMethod(
        this,
        [this, alive, detail, &accepted] {
            if (!alive->load(std::memory_order_relaxed)) return;
            logWarning(QStringLiteral("等待确认：%1").arg(detail));
            accepted = ThemedMessageBox::question(
                           this, QStringLiteral("确认实际操作"), detail,
                           QMessageBox::Yes | QMessageBox::No, QMessageBox::No)
                       == QMessageBox::Yes;
            logInfo(accepted ? QStringLiteral("已确认。") : QStringLiteral("已取消本次步骤。"));
        },
        Qt::BlockingQueuedConnection);
    return accepted;
}

void Y700RootPage::onWorkerFinished(bool ok, const QString& message,
                                    const kc::root::RootResult& result)
{
    setBusy(false);
    updateResultCard(ok, message, result);

    if (!m_alive->load(std::memory_order_relaxed)) return;

    const QString summary = message.trimmed().isEmpty()
                                ? (ok ? QStringLiteral("流程完成。") : QStringLiteral("流程已停止，请查看日志。"))
                                : message;
    if (ok) {
        if (m_phaseLabel) m_phaseLabel->setText(summary);
        logView()->appendFooter(QStringLiteral("完成"));
        success(summary);
    } else {
        if (m_phaseLabel) m_phaseLabel->setText(QStringLiteral("现场 Root 已停止，请查看日志。"));
        logView()->appendFooter(QStringLiteral("失败"));
        error(summary);
        ThemedMessageBox::critical(this, QStringLiteral("自动 Root"), summary);
    }
}

void Y700RootPage::updateResultCard(bool ok, const QString& message,
                                    const kc::root::RootResult& result)
{
    if (ok) {
        updateStepProgress(100);
    } else {
        // 失败时把「当前停留步骤」标红，前面已完成的步骤保持绿色。
        const int percent = m_progressBar ? m_progressBar->value() : 0;
        updateStepProgress(percent);
        static const int kBounds[5] = { 15, 35, 60, 85, 100 };
        int active = 0;
        while (active < 4 && percent >= kBounds[active]) ++active;
        if (active < m_stepPills.size() && m_stepPills.at(active))
            m_stepPills.at(active)->setTone(Tone::Danger);
    }
    if (m_resultStatus) {
        m_resultStatus->setText(ok ? QStringLiteral("成功")
                                   : QStringLiteral("失败：%1").arg(
                                         message.trimmed().isEmpty() ? QStringLiteral("请查看日志")
                                                                     : message.trimmed()));
        m_resultStatus->setToolTip(message);
        setLabelState(m_resultStatus, ok ? "ok" : "failed");
    }

    if (m_resultSlots) {
        if (!result.writtenSlots.trimmed().isEmpty()) {
            m_resultSlots->setText(result.writtenSlots);
        } else {
            m_resultSlots->setText(m_lastRunRestore ? QStringLiteral("A 槽（恢复原版）")
                                                    : QStringLiteral("未写入"));
        }
    }

    if (m_resultReadback) {
        if (result.imagesVerified) {
            m_resultReadback->setText(QStringLiteral("已完整回读（SHA256 一致）"));
        } else if (result.imagesWritten) {
            m_resultReadback->setText(QStringLiteral("已写入，回读未完成"));
        } else if (result.writesStarted) {
            m_resultReadback->setText(QStringLiteral("写入已开始，未完成"));
        } else {
            m_resultReadback->setText(QStringLiteral("未执行到写入"));
        }
    }

    if (m_resultManager) {
        if (m_lastRunRestore) {
            m_resultManager->setText(QStringLiteral("不安装（恢复原版）"));
        } else if (result.managerInstalled) {
            const QString label = result.managerLabel.trimmed();
            m_resultManager->setText(label.isEmpty() ? QStringLiteral("已安装")
                                                     : QStringLiteral("已安装（%1）").arg(label));
        } else {
            m_resultManager->setText(QStringLiteral("未安装"));
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  生命周期
// ─────────────────────────────────────────────────────────────────────────────
void Y700RootPage::onActivated()
{
    refreshPorts(/*userInitiated=*/false);
    if (!m_resourcesChecked && !m_resourcesChecking) {
        verifyResourcesAsync(/*userInitiated=*/false);
    }
}

void Y700RootPage::onDeactivated()
{
    // 故意什么都不做：一键 Root 的进入 9008 / 写入 / 等待启动都不可中断，
    // 切页只是隐藏界面，worker 必须继续跑（与 SPEC-UI §6.2 的关窗=隐藏一致）。
}

} // namespace kc::ui
