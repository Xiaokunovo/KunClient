#include "ui/pages/XiaomiFastbootPage.h"

#include "kc/auth/MembershipService.h"
#include "kc/tools/PlatformToolsManager.h"
#include "ui/ShellStatus.h"
#include "ui/widgets/ConfettiOverlay.h"
#include "ui/widgets/LogView.h"

#include "kc/diag/FlashHistory.h"
#include "ui/widgets/NotificationBar.h"
#include "ui/widgets/UiKit.h"

#include <QCheckBox>
#include <QCoreApplication>
#include <QDateTime>
#include <QDir>
#include <QFile>
#include <QFileDialog>
#include <QFileInfo>
#include <QFontDatabase>
#include <QFrame>
#include <QHBoxLayout>
#include <QLabel>
#include <QLineEdit>
#include <QMessageBox>
#include "ui/dialogs/ThemedMessageBox.h"
#include <QPointer>
#include <QProgressBar>
#include <QPushButton>
#include <QRunnable>
#include <QSettings>
#include <QSignalBlocker>
#include <QThreadPool>
#include <QScrollArea>
#include <QVBoxLayout>

#include <functional>

namespace kc::ui {
namespace {

/// 把一段函数体丢进全局线程池（等价 C# 的 Task.Run）。
class LambdaTask : public QRunnable {
public:
    explicit LambdaTask(std::function<void()> fn) : m_fn(std::move(fn)) { setAutoDelete(true); }
    void run() override { m_fn(); }

private:
    std::function<void()> m_fn;
};

} // namespace

XiaomiFastbootPage::XiaomiFastbootPage(QWidget* parent)
    : BasePage(parent)
{
    setTitle(QStringLiteral("小米线刷"));
    buildUi();
    detectRom();
}

void XiaomiFastbootPage::buildUi()
{
    // 2026-11 产品风重排：
    //   旧版把三张手写卡塞在 QScrollArea 里、日志裸挂在最下面 —— 内容只有三行
    //   配置，滚动区永远滚不动，反而把日志压到屏幕外。现在三张卡直接铺满，
    //   日志吃剩余高度；每张卡统一用 UiKit::Card（20px 内边距 / 16px 圆角）。
    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(12, 8, 12, 8);
    layout->setSpacing(16);

    m_notify = new NotificationBar(this);
    m_notify->hide();
    registerNotifyBar(m_notify);
    layout->addWidget(m_notify);

    // ── 卡 1：线刷包 ────────────────────────────────────────────────────
    auto* romCard = new Card(QStringLiteral("线刷包"), this);
    romCard->setSubtitle(QStringLiteral("解压后的目录（含 flash_all*.bat）或官方 .tgz"));
    auto* romBody = romCard->bodyLayout();
    m_romPathEdit = new QLineEdit(romCard);
    m_romPathEdit->setPlaceholderText(
        QStringLiteral("线刷包目录（根目录需含 flash_all*.bat），或直接选官方 .tgz 自动解压"));
    connect(m_romPathEdit, &QLineEdit::textChanged, this,
            [this](const QString&) { detectRom(); });

    auto* romHost = new QWidget(romCard);
    auto* romRow = new QHBoxLayout(romHost);
    romRow->setContentsMargins(0, 0, 0, 0);
    romRow->setSpacing(8);
    romRow->addWidget(m_romPathEdit, 1);

    m_browseFolderButton = new QPushButton(QStringLiteral("浏览目录"), romHost);
    m_browseTgzButton = new QPushButton(QStringLiteral("选择 .tgz"), romHost);
    m_rescanButton = new QPushButton(QStringLiteral("重新扫描"), romHost);
    setButtonRole(m_browseFolderButton, ButtonRole::Secondary);
    setButtonRole(m_browseTgzButton, ButtonRole::Secondary);
    setButtonRole(m_rescanButton, ButtonRole::Ghost);
    for (QPushButton* b : { m_browseFolderButton, m_browseTgzButton, m_rescanButton }) {
        m_busyButtons.append(b);
        romRow->addWidget(b);
    }
    connect(m_browseFolderButton, &QPushButton::clicked, this, [this] { browseFolder(); });
    connect(m_browseTgzButton, &QPushButton::clicked, this, [this] { browseTgz(); });
    connect(m_rescanButton, &QPushButton::clicked, this, [this] { detectRom(); });
    romBody->addWidget(new FieldRow(QStringLiteral("线刷包"), romHost, romCard));

    m_romInfoLabel = new QLabel(
        QStringLiteral("请选择解压后的线刷包目录（根目录需含 flash_all*.bat），或直接选择官方 .tgz 线刷包自动解压"),
        romCard);
    m_romInfoLabel->setObjectName(QStringLiteral("cardHint"));
    m_romInfoLabel->setWordWrap(true);
    romBody->addWidget(m_romInfoLabel);
    layout->addWidget(romCard);

    // ── 卡 2：设备 ──────────────────────────────────────────────────────
    auto* deviceCard = new Card(QStringLiteral("设备"), this);
    deviceCard->setSubtitle(QStringLiteral("Fastboot 模式下检测"));
    auto* deviceBody = deviceCard->bodyLayout();
    auto* deviceRow = new QHBoxLayout;
    deviceRow->setSpacing(10);
    m_deviceInfoLabel = new QLabel(
        QStringLiteral("未检测 · 请确认设备已进入 Fastboot 模式并安装驱动"), deviceCard);
    m_deviceInfoLabel->setObjectName(QStringLiteral("fieldValue"));
    m_deviceInfoLabel->setWordWrap(true);
    m_detectButton = new QPushButton(QStringLiteral("检测设备"), deviceCard);
    // 主操作是「开始刷写」，检测设备是前置动作 → 描边次级。
    setButtonRole(m_detectButton, ButtonRole::Secondary);
    m_busyButtons.append(m_detectButton);
    connect(m_detectButton, &QPushButton::clicked, this, [this] { detectDevice(); });
    deviceRow->addWidget(m_deviceInfoLabel, 1);
    deviceRow->addWidget(m_detectButton);
    deviceBody->addLayout(deviceRow);
    layout->addWidget(deviceCard);

    // ── 卡 3：刷写（勾选项 + 进度）──────────────────────────────────────
    auto* flashCard = new Card(QStringLiteral("刷写"), this);
    flashCard->setSubtitle(
        QStringLiteral("勾选回锁 / 保数据 / 清除检测代码 · 只保留刷写命令（含切换槽位 / 重启）"));
    auto* flashBody = flashCard->bodyLayout();

    // 选项行（与 EDL / MTK 页同款复选框）：不让用户对 flash_all*.bat 文件名，
    // 勾选项直接决定用包里哪一个脚本；最终用哪个脚本、清不清数据 / 回不回锁在下面实时显示。
    auto* optionsRow = new QHBoxLayout;
    optionsRow->setSpacing(14);
    m_relockCheck = new QCheckBox(QStringLiteral("回锁"), flashCard);
    m_relockCheck->setToolTip(QStringLiteral(
        "重新锁定 Bootloader：使用线刷包内的回锁脚本（flash_all_lock.bat / flash_all_lock_crclist.bat）。\n"
        "⚠ 回锁后若刷写中断可能变砖，且数据无法恢复"));
    connect(m_relockCheck, &QCheckBox::toggled, this, [this](bool checked) {
        if (checked && m_keepDataCheck) {
            QSignalBlocker blocker(m_keepDataCheck);
            m_keepDataCheck->setChecked(false);
        }
        updateScriptHint();
    });
    m_keepDataCheck = new QCheckBox(QStringLiteral("保数据"), flashCard);
    m_keepDataCheck->setToolTip(QStringLiteral(
        "保留数据刷写：使用 flash_all_except_data_storage.bat（保留用户数据与内置存储，仅刷写系统分区）。\n"
        "不能与「回锁」同时勾选（官方回锁脚本会清除全部数据）"));
    connect(m_keepDataCheck, &QCheckBox::toggled, this, [this](bool checked) {
        if (checked && m_relockCheck) {
            QSignalBlocker blocker(m_relockCheck);
            m_relockCheck->setChecked(false);
        }
        updateScriptHint();
    });
    m_sanitizeCheck = new QCheckBox(QStringLiteral("清除检测代码"), flashCard);
    m_sanitizeCheck->setToolTip(QStringLiteral(
        "刷写前自动清除官方脚本里的机型校验（getvar / findstr）、防回滚、crclist / sparsecrclist 校验\n"
        "与 `|| ... exit /B 1` 失败中止，只保留刷写命令（含 set_active 切换槽位 / reboot 自动重启）。\n"
        "取消勾选则按官方脚本原样执行，校验不通过会中途退出"));
    m_sanitizeCheck->setChecked(
        QSettings().value(QStringLiteral("xiaomi/sanitizeChecks"), true).toBool());
    connect(m_sanitizeCheck, &QCheckBox::toggled, this, [this](bool checked) {
        QSettings().setValue(QStringLiteral("xiaomi/sanitizeChecks"), checked);
        updateScriptHint();
    });
    optionsRow->addWidget(m_relockCheck);
    optionsRow->addWidget(m_keepDataCheck);
    optionsRow->addWidget(m_sanitizeCheck);
    optionsRow->addStretch();
    flashBody->addLayout(optionsRow);

    // 当前勾选项实际会用到的脚本（清不清数据、回不回锁、清不清检测代码）—— 实时跟着勾选变。
    m_scriptDescLabel = new QLabel(flashCard);
    m_scriptDescLabel->setObjectName(QStringLiteral("cardHint"));
    m_scriptDescLabel->setWordWrap(true);
    flashBody->addWidget(m_scriptDescLabel);

    auto* actionRow = new QHBoxLayout;
    actionRow->setSpacing(10);
    m_stopButton = new QPushButton(QStringLiteral("停止"), flashCard);
    setButtonRole(m_stopButton, ButtonRole::Danger);
    m_stopButton->setEnabled(false);
    // 2.3.6：页头（标题 + 主操作）按用户反馈整体删除后，「开始刷写」随页头消失 ——
    // 补回主操作按钮（Primary，动作行最右，与 EDL / MTK 页同一节奏）。
    actionRow->addWidget(m_stopButton);
    actionRow->addStretch();
    m_startButton = new QPushButton(QStringLiteral("开始刷写"), flashCard);
    setButtonRole(m_startButton.data(), ButtonRole::Primary);
    m_startButton->setToolTip(
        QStringLiteral("按勾选项执行所选脚本：清除检测代码时只保留刷写命令（含切换槽位 / 重启）"));
    m_startButton->setEnabled(false);
    actionRow->addWidget(m_startButton.data());
    connect(m_startButton, &QPushButton::clicked, this, [this] { startFlash(); });
    connect(m_stopButton, &QPushButton::clicked, this, [this] { stopFlash(); });
    flashBody->addLayout(actionRow);

    auto* progressRow = new QHBoxLayout;
    progressRow->setSpacing(10);
    m_stageLabel = new QLabel(QStringLiteral("空闲"), flashCard);
    m_stageLabel->setObjectName(QStringLiteral("fieldValue"));
    m_progress = new QProgressBar(flashCard);
    m_progress->setRange(0, 100);
    m_progress->setValue(0);
    m_pctLabel = new QLabel(QStringLiteral("0%"), flashCard);
    m_pctLabel->setObjectName(QStringLiteral("fieldValue"));
    m_pctLabel->setFixedWidth(48);
    m_pctLabel->setAlignment(Qt::AlignRight | Qt::AlignVCenter);
    // 百分比是数字读数：等宽字体让它不随数字宽度左右跳。
    {
        QFont mono = QFontDatabase::systemFont(QFontDatabase::FixedFont);
        mono.setPointSizeF(m_pctLabel->font().pointSizeF());
        m_pctLabel->setFont(mono);
    }
    progressRow->addWidget(m_stageLabel);
    progressRow->addWidget(m_progress, 1);
    progressRow->addWidget(m_pctLabel);
    flashBody->addLayout(progressRow);
    layout->addWidget(flashCard);

    // ── 卡 4：日志（吃剩余高度）─────────────────────────────────────────
    auto* logCard = new Card(QStringLiteral("运行日志"), this);
    auto* log = new LogView(logCard);
    log->setMinimumHeight(120);
    logCard->bodyLayout()->addWidget(log, 1);
    registerLogView(log);
    // 第二轮版式：日志吃剩余高度，收起后把空间还给上面的进度卡。
    logCard->setCollapsible();
    layout->addWidget(logCard, 1);
}

void XiaomiFastbootPage::contributeHeaderActions(QHBoxLayout* actions)
{
    // 页头已按用户反馈整体删除（MainShell::refreshPageHeader 是空实现），
    // 「开始刷写」已归位回刷写卡动作行（buildUi）。保留空实现维持契约；
    // 不要在这里再创建第二个「开始刷写」。
    Q_UNUSED(actions);
}

void XiaomiFastbootPage::onActivated()
{
    detectRom();
}

// ─────────────────────────────────────────────────────────────────────────────
//  忙碌闸门
// ─────────────────────────────────────────────────────────────────────────────

void XiaomiFastbootPage::setBusy(bool busy)
{
    m_busy.storeRelease(busy ? 1 : 0);
    for (QPushButton* b : m_busyButtons) {
        if (b) b->setEnabled(!busy);
    }
    if (m_startButton) m_startButton->setEnabled(!busy && currentScript() != nullptr);
    m_stopButton->setEnabled(busy);
    m_romPathEdit->setEnabled(!busy);
    const bool hasLock = kc::tools::hasXiaomiLockScript(m_scripts);
    const bool hasKeep = kc::tools::hasXiaomiKeepDataScript(m_scripts);
    if (m_relockCheck) m_relockCheck->setEnabled(!busy && hasLock);
    if (m_keepDataCheck) m_keepDataCheck->setEnabled(!busy && hasKeep);
    if (m_sanitizeCheck) m_sanitizeCheck->setEnabled(!busy);
}

void XiaomiFastbootPage::setProgress(int percent)
{
    runOnUi([this, percent] {
        m_progress->setValue(percent);
        m_pctLabel->setText(QStringLiteral("%1%").arg(percent));
    });
}

void XiaomiFastbootPage::setStage(const QString& text)
{
    runOnUi([this, text] {
        if (m_stageLabel) m_stageLabel->setText(text);
    });
}

// ─────────────────────────────────────────────────────────────────────────────
//  ROM 选择 / 检测
// ─────────────────────────────────────────────────────────────────────────────

void XiaomiFastbootPage::browseFolder()
{
    if (m_busy.loadAcquire() != 0) return;
    const QString dir = QFileDialog::getExistingDirectory(
        this, QStringLiteral("选择线刷包目录（根目录需含 flash_all*.bat）"));
    if (dir.isEmpty()) return;
    m_romPathEdit->setText(dir);
}

void XiaomiFastbootPage::browseTgz()
{
    if (m_busy.loadAcquire() != 0) return;
    const QString archive = QFileDialog::getOpenFileName(
        this, QStringLiteral("选择小米官方线刷包（.tgz）"), QString(),
        QStringLiteral("小米线刷包 (*.tgz *.tar.gz);;所有文件 (*.*)"));
    if (archive.isEmpty()) return;

    // a.tgz → a；a.tar.gz → a.tar（再去一次尾巴）。
    QString destName = QFileInfo(archive).completeBaseName();
    if (destName.endsWith(QStringLiteral(".tar"), Qt::CaseInsensitive))
        destName.chop(4);
    const QString dest = QFileInfo(archive).absolutePath() + QStringLiteral("/") + destName;

    QDir destDir(dest);
    if (destDir.exists() && !destDir.entryList(QDir::AllEntries | QDir::NoDotAndDotDot).isEmpty()) {
        error(QStringLiteral("解压目录已存在且非空，请先手动清理或重命名：\n%1").arg(dest));
        return;
    }

    setBusy(true);
    m_progress->setRange(0, 0);   // 忙碌指示
    setStage(QStringLiteral("正在解压线刷包…"));
    logView()->appendSection(QStringLiteral("解压线刷包"));
    logInfo(QStringLiteral("[小米线刷] 解压 %1").arg(archive));
    logInfo(QStringLiteral("[小米线刷] 目标目录 %1").arg(dest));
    const qint64 started = QDateTime::currentMSecsSinceEpoch();
    QThreadPool::globalInstance()->start(new LambdaTask(
        [this, archive, dest, started] {
            PlatformToolsManager tools;
            const auto r = tools.extractTarGz(
                archive, dest, [this](const QString& line) { logInfo(QStringLiteral("[tar] %1").arg(line)); });
            const bool ok = r.success;
            runOnUi([this, ok, dest, r, started] {
                m_progress->setRange(0, 100);
                setProgress(0);
                setStage(QStringLiteral("空闲"));
                setBusy(false);
                const double seconds = (QDateTime::currentMSecsSinceEpoch() - started) / 1000.0;
                logView()->appendFooter(
                    QStringLiteral("%1, 耗时: %2秒")
                        .arg(ok ? QStringLiteral("完成") : QStringLiteral("失败"),
                             QString::number(seconds, 'f', 2)));
                if (!ok) {
                    logError(QStringLiteral("[小米线刷] 解压失败: %1").arg(r.error));
                    error(QStringLiteral("解压失败: %1").arg(r.error));
                    return;
                }
                logSuccess(QStringLiteral("[小米线刷] 解压完成"));
                // 官方包有的带一层根目录，有的直接铺在根上：根上没有 flash_all*.bat
                // 且只有唯一子目录时进入子目录。
                QString root = dest;
                if (kc::tools::discoverXiaomiFlashScripts(root).isEmpty()) {
                    const QStringList dirs = QDir(root).entryList(QDir::Dirs | QDir::NoDotAndDotDot);
                    const QStringList files = QDir(root).entryList(QDir::Files);
                    if (dirs.size() == 1 && files.isEmpty())
                        root = root + QStringLiteral("/") + dirs.first();
                }
                m_romPathEdit->setText(root);
                success(QStringLiteral("解压完成，已加载线刷包"));
            });
        }));
}

void XiaomiFastbootPage::detectRom()
{
    if (!m_romPathEdit) return;
    m_romDir = m_romPathEdit->text().trimmed();
    if (m_romDir.isEmpty()) {
        m_scripts.clear();
        refreshScriptOptions();
        m_romInfoLabel->setText(
            QStringLiteral("请选择解压后的线刷包目录（根目录需含 flash_all*.bat），或直接选择官方 .tgz 线刷包自动解压"));
        return;
    }
    if (!QDir(m_romDir).exists()) {
        m_scripts.clear();
        refreshScriptOptions();
        m_romInfoLabel->setText(QStringLiteral("目录不存在，请重新选择"));
        return;
    }

    // 按目录里实际存在的 flash_all*.bat 动态发现（全刷 / 保留数据 / 全刷回锁 ...）。
    m_scripts = kc::tools::discoverXiaomiFlashScripts(m_romDir);
    refreshScriptOptions();

    const QString imagesDir = m_romDir + QStringLiteral("/images");
    int imageCount = -1;
    if (QDir(imagesDir).exists()) {
        imageCount = QDir(imagesDir).entryList(QStringList{ QStringLiteral("*.img"), QStringLiteral("*.mbn"),
                                                             QStringLiteral("*.bin") },
                                               QDir::Files)
                         .size();
    }

    QString text;
    if (m_scripts.isEmpty()) {
        text = QStringLiteral("未找到 flash_all 系列脚本（flash_all.bat / flash_all_lock.bat 等），所选目录可能不是线刷包");
    } else {
        QStringList names;
        for (const auto& s : m_scripts) names << s.fileName;
        text = QStringLiteral("可用刷写脚本 %1 个：%2")
                   .arg(m_scripts.size())
                   .arg(names.join(QStringLiteral(" / ")));
    }
    text += imageCount >= 0 ? QStringLiteral(" ｜ images 镜像 %1 个").arg(imageCount)
                            : QStringLiteral(" ｜ 未找到 images 目录");

    m_romInfoLabel->setText(text);
    logInfo(QStringLiteral("[小米线刷] ROM 检测: %1").arg(text));
}

const kc::tools::XiaomiFlashScriptInfo* XiaomiFastbootPage::currentScript() const
{
    const bool relock = m_relockCheck && m_relockCheck->isChecked();
    const bool keepData = m_keepDataCheck && m_keepDataCheck->isChecked();
    const int idx = kc::tools::pickXiaomiFlashScript(m_scripts, relock, keepData);
    return idx >= 0 ? &m_scripts.at(idx) : nullptr;
}

void XiaomiFastbootPage::refreshScriptOptions()
{
    if (!m_relockCheck || !m_keepDataCheck || !m_sanitizeCheck) return;
    const bool busy = m_busy.loadAcquire() != 0;
    const bool hasLock = kc::tools::hasXiaomiLockScript(m_scripts);
    const bool hasKeep = kc::tools::hasXiaomiKeepDataScript(m_scripts);

    {
        QSignalBlocker b1(m_relockCheck);
        QSignalBlocker b2(m_keepDataCheck);
        // 包变了：当前勾的档位包里没有 → 取消；只剩回锁脚本 → 自动勾「回锁」，避免没有可用脚本。
        if (!hasLock) m_relockCheck->setChecked(false);
        if (!hasKeep) m_keepDataCheck->setChecked(false);
        if (!m_scripts.isEmpty() && !m_relockCheck->isChecked() &&
            kc::tools::pickXiaomiFlashScript(m_scripts, false, m_keepDataCheck->isChecked()) < 0) {
            if (hasLock) {
                m_keepDataCheck->setChecked(false);
                m_relockCheck->setChecked(true);
            }
        }
    }

    m_relockCheck->setEnabled(!busy && hasLock);
    m_keepDataCheck->setEnabled(!busy && hasKeep);
    m_sanitizeCheck->setEnabled(!busy);
    m_relockCheck->setToolTip(hasLock
        ? QStringLiteral("重新锁定 Bootloader：使用线刷包内的回锁脚本（flash_all_lock.bat / flash_all_lock_crclist.bat）。\n"
                         "⚠ 回锁后若刷写中断可能变砖，且数据无法恢复")
        : QStringLiteral("线刷包内没有回锁脚本（flash_all_lock*.bat），无法回锁"));
    m_keepDataCheck->setToolTip(hasKeep
        ? QStringLiteral("保留数据刷写：使用 flash_all_except_data_storage.bat（保留用户数据与内置存储，仅刷写系统分区）。\n"
                         "不能与「回锁」同时勾选（官方回锁脚本会清除全部数据）")
        : QStringLiteral("线刷包内没有保留所有数据的脚本（flash_all_except_data_storage.bat），无法保数据刷写"));

    updateScriptHint();
    if (m_startButton && !busy)
        m_startButton->setEnabled(currentScript() != nullptr);
}

void XiaomiFastbootPage::updateScriptHint()
{
    if (!m_scriptDescLabel) return;
    if (m_scripts.isEmpty()) {
        m_scriptDescLabel->setText(
            QStringLiteral("未找到可用的刷写脚本 · 请选择官方线刷包目录（根目录含 flash_all*.bat）或 .tgz"));
        return;
    }
    const auto* info = currentScript();
    if (!info) {
        if (m_relockCheck && m_relockCheck->isChecked())
            m_scriptDescLabel->setText(
                QStringLiteral("线刷包内没有回锁脚本（flash_all_lock*.bat），请取消勾选「回锁」"));
        else if (m_keepDataCheck && m_keepDataCheck->isChecked())
            m_scriptDescLabel->setText(
                QStringLiteral("线刷包内没有保留所有数据的脚本（flash_all_except_data_storage.bat），请取消勾选「保数据」"));
        else
            m_scriptDescLabel->setText(QStringLiteral("线刷包内没有可用的刷写脚本（flash_all*.bat）"));
        return;
    }
    const QString name = info->title == info->fileName
        ? info->fileName
        : QStringLiteral("%1（%2）").arg(info->title, info->fileName);
    QString text = QStringLiteral("将使用：%1 — %2").arg(name, info->description);
    if (info->locksBl)
        text += QStringLiteral(" ⚠ 回锁后若刷写中断可能变砖。");
    const bool sanitize = !m_sanitizeCheck || m_sanitizeCheck->isChecked();
    if (!sanitize)
        text += QStringLiteral(" 未勾选「清除检测代码」：按官方脚本原样执行，校验不通过会中途退出。");
    m_scriptDescLabel->setText(text);
}

// ─────────────────────────────────────────────────────────────────────────────
//  设备检测
// ─────────────────────────────────────────────────────────────────────────────

void XiaomiFastbootPage::detectDevice()
{
    if (m_busy.loadAcquire() != 0) return;
    setBusy(true);
    logView()->appendSection(QStringLiteral("检测设备"));
    const qint64 started = QDateTime::currentMSecsSinceEpoch();
    QThreadPool::globalInstance()->start(
        new LambdaTask([this, started] { detectDeviceCore(started); }));
}

void XiaomiFastbootPage::detectDeviceCore(qint64 started)
{
    PlatformToolsManager tools(
        [this](const QString& msg) { logInfo(QStringLiteral("· %1").arg(msg)); });
    if (!tools.ensureToolsExist()) {
        logError(QStringLiteral("[小米线刷] fastboot 工具不可用，请检查网络后重试"));
        error(QStringLiteral("fastboot 工具不可用，请检查网络后重试"));
        runOnUi([this] { setBusy(false); });
        return;
    }

    const auto r = tools.executeFastboot(QStringLiteral("devices"), 15000);
    const QString text = r.output + QStringLiteral("\n") + r.error;
    QString serial;
    for (const QString& raw : text.split(QLatin1Char('\n'))) {
        const QString line = raw.trimmed();
        if (line.endsWith(QStringLiteral("fastboot"))) {
            serial = line.section(QLatin1Char(' '), 0, 0);
            break;
        }
    }

    if (serial.isEmpty()) {
        logWarning(QStringLiteral("[小米线刷] 未检测到 Fastboot 设备"));
        runOnUi([this] {
            m_deviceInfoLabel->setText(
                QStringLiteral("未检测到 Fastboot 设备 · 请确认设备已进入 Fastboot 模式并安装驱动"));
            setBusy(false);
        });
        const double failSeconds = (QDateTime::currentMSecsSinceEpoch() - started) / 1000.0;
        logView()->appendFooter(QStringLiteral("失败, 耗时: %1秒").arg(failSeconds, 0, 'f', 2));
        return;
    }

    const auto getVar = [&](const QString& key) {
        const auto v = tools.executeFastboot(QStringLiteral("getvar %1").arg(key), 10000);
        const QString out = v.output + QStringLiteral("\n") + v.error;
        for (const QString& raw : out.split(QLatin1Char('\n'))) {
            QString line = raw.trimmed();
            if (line.startsWith(QStringLiteral("(bootloader)"), Qt::CaseInsensitive))
                line = line.mid(12).trimmed();
            if (line.startsWith(key + QStringLiteral(":"))) {
                QString val = line.mid(key.size() + 1).trimmed();
                if (val.isEmpty() || val == QStringLiteral("(null)")) val = QStringLiteral("-");
                return val;
            }
        }
        return QStringLiteral("-");
    };

    const QString product = getVar(QStringLiteral("product"));
    const QString anti = getVar(QStringLiteral("anti"));
    const QString unlocked = getVar(QStringLiteral("unlocked"));
    const QString slot = getVar(QStringLiteral("current-slot"));
    const QString unlockedText = unlocked == QStringLiteral("yes") ? QStringLiteral("已解锁")
                                 : unlocked == QStringLiteral("no") ? QStringLiteral("未解锁")
                                                                    : QStringLiteral("未知");

    const QString info = QStringLiteral("序列号 %1 ｜ 机型 %2 ｜ 反回滚 %3 ｜ Bootloader %4 ｜ 槽位 %5")
                             .arg(serial, product, anti, unlockedText, slot);
    logSuccess(QStringLiteral("[小米线刷] 设备已连接: %1（%2）").arg(serial, product));

    runOnUi([this, info] {
        m_deviceInfoLabel->setText(info);
        setBusy(false);
    });
    const double seconds = (QDateTime::currentMSecsSinceEpoch() - started) / 1000.0;
    logView()->appendFooter(QStringLiteral("完成, 耗时: %1秒").arg(seconds, 0, 'f', 2));
    setShellStatus(serial, QStringLiteral("Fastboot 模式"), product);
}

// ─────────────────────────────────────────────────────────────────────────────
//  刷写
// ─────────────────────────────────────────────────────────────────────────────

void XiaomiFastbootPage::startFlash()
{
    if (m_busy.loadAcquire() != 0) return;

    const QString romDir = m_romPathEdit->text().trimmed();
    m_romDir = romDir;
    if (romDir.isEmpty() || !QDir(romDir).exists()) {
        error(QStringLiteral("请先选择线刷包目录"));
        return;
    }

    const bool relock = m_relockCheck && m_relockCheck->isChecked();
    const bool keepData = m_keepDataCheck && m_keepDataCheck->isChecked();
    const auto* picked = currentScript();
    if (!picked) {
        if (m_scripts.isEmpty())
            error(QStringLiteral("未找到可用的刷写脚本，请确认所选目录是官方线刷包（根目录含 flash_all*.bat）"));
        else if (relock)
            error(QStringLiteral("线刷包内没有回锁脚本（flash_all_lock*.bat），请取消勾选「回锁」"));
        else if (keepData)
            error(QStringLiteral("线刷包内没有保留所有数据的脚本（flash_all_except_data_storage.bat），请取消勾选「保数据」"));
        else
            error(QStringLiteral("线刷包内没有可用的刷写脚本（flash_all*.bat）"));
        return;
    }

    const QString scriptPath = QDir(romDir).filePath(picked->fileName);
    if (!QFile::exists(scriptPath)) {
        error(QStringLiteral("刷写脚本不存在: %1\n请重新扫描线刷包目录").arg(picked->fileName));
        return;
    }

    // 二次确认：按实际会用到的脚本给出后果（回锁档额外带砖头警告）。
    const QString title = picked->title;
    const bool locksBl = picked->locksBl;
    const bool sanitize = !m_sanitizeCheck || m_sanitizeCheck->isChecked();
    QString confirmText = picked->description;
    if (locksBl)
        confirmText += QStringLiteral("\n⚠ 回锁后若刷写中断可能变砖，且数据无法恢复。");
    if (sanitize) {
        confirmText += QStringLiteral("\n\n刷写前会自动清除该脚本中的检测 / 校验代码（机型校验、防回滚、"
                                      "crclist 校验、失败中止），只保留刷写命令（含 set_active 切换槽位与 reboot 重启）。");
    } else {
        confirmText += QStringLiteral("\n\n未勾选「清除检测代码」：将按该官方脚本原样执行，"
                                      "脚本内的机型校验 / 防回滚 / crclist 校验与失败中止都会保留，校验不通过会中途退出。");
    }
    confirmText += QStringLiteral("\n确定继续？");
    if (ThemedMessageBox::warning(this, QStringLiteral("确认刷写"), confirmText,
                             QMessageBox::Yes | QMessageBox::No, QMessageBox::No) != QMessageBox::Yes)
        return;

    // 二次确认必须在扣额度之前（与 C# 一致：确认通过后才 GuardAndConsume）。
    if (!kc::MembershipService::guardAndConsume(QStringLiteral("小米线刷"),
                                                QStringLiteral("fastboot.flash")))
        return;

    setBusy(true);
    setProgress(0);
    setStage(QStringLiteral("准备刷写…"));
    m_cancel.storeRelease(0);
    logView()->appendSection(QStringLiteral("线刷刷写（%1）").arg(title));
    logInfo(QStringLiteral("[小米线刷] 开始刷写: %1（%2）· %3")
                .arg(title, picked->fileName,
                     sanitize ? QStringLiteral("清除检测代码") : QStringLiteral("原样执行")));
    logInfo(QStringLiteral("[小米线刷] ROM 目录: %1").arg(romDir));
    const qint64 started = QDateTime::currentMSecsSinceEpoch();
    QThreadPool::globalInstance()->start(
        new LambdaTask([this, scriptPath, title, romDir, started, sanitize] {
            ShellStatus::beginTask(QStringLiteral("线刷刷写"));
            flashCore(scriptPath, title, romDir, sanitize);
            ShellStatus::endTask();
            runOnUi([this] { setBusy(false); });
        }));
}

void XiaomiFastbootPage::stopFlash()
{
    if (m_busy.loadAcquire() == 0) return;
    logWarning(QStringLiteral("[小米线刷] 正在停止刷写进程…"));
    setStage(QStringLiteral("正在停止…"));
    m_cancel.storeRelease(1);
}

void XiaomiFastbootPage::flashCore(const QString& scriptPath, const QString& scriptTitle,
                                   const QString& romDir, bool sanitizeScript)
{
    const qint64 started = QDateTime::currentMSecsSinceEpoch();
    const auto cancelled = [this] { return m_cancel.loadAcquire() != 0; };

    PlatformToolsManager tools(
        [this](const QString& msg) { logInfo(QStringLiteral("· %1").arg(msg)); });
    if (!tools.ensureToolsExist()) {
        logError(QStringLiteral("[小米线刷] fastboot 工具不可用，请检查网络后重试"));
        error(QStringLiteral("fastboot 工具不可用，请检查网络后重试"));
        setStage(QStringLiteral("刷写失败"));
        logView()->appendFooter(QStringLiteral("失败, 耗时: 0.00秒"));
        return;
    }

    // 设备必须在线：没有 fastboot 设备就不起脚本。
    const auto dev = tools.executeFastboot(QStringLiteral("devices"), 15000);
    if (!dev.success ||
        !(dev.output + dev.error).contains(QStringLiteral("fastboot"), Qt::CaseInsensitive)) {
        error(QStringLiteral("未检测到 Fastboot 设备，请确认设备已进入 Fastboot 模式并安装驱动"));
        setStage(QStringLiteral("刷写失败"));
        logView()->appendFooter(QStringLiteral("失败, 耗时: 0.00秒"));
        return;
    }

    // ── 读取官方脚本 → 勾选「清除检测代码」时生成净化脚本，只保留刷写命令 ──
    //   官方 flash_all*.bat 里混着机型校验（getvar | findstr）、防回滚校验、
    //   crclist / sparsecrclist 校验写和 `|| ... exit /B 1`。其中 crclist 排在
    //   erase boot 之后，降级 / 跨版本时校验失败会直接退出 → boot 已擦、系统没刷完
    //   → 卡 Fastboot / 黑砖。所以默认生成一份「净化脚本」再执行：
    //   只留 flash / erase / set_active / reboot（以及回锁的 flashing lock / oem lock）。
    //   用户取消勾选「清除检测代码」时不改一个字，直接原样执行官方脚本。
    QString runPath = scriptPath;
    QString cleanedPath;   // 仅净化模式：刷写结束自动删除
    int estSteps = 1;

    if (sanitizeScript) {
        QFile src(scriptPath);
        if (!src.open(QIODevice::ReadOnly)) {
            error(QStringLiteral("无法读取刷写脚本: %1").arg(scriptPath));
            setStage(QStringLiteral("刷写失败"));
            logView()->appendFooter(QStringLiteral("失败, 耗时: 0.00秒"));
            return;
        }
        const QByteArray rawScript = src.readAll();
        src.close();

        const kc::tools::XiaomiSanitizeResult san = kc::tools::sanitizeXiaomiFlashScript(
            kc::tools::decodeXiaomiFlashScript(rawScript));

        if (san.keptCommands <= 0) {
            logError(QStringLiteral("[小米线刷] 清洗脚本后没有任何可用的刷写命令: %1").arg(scriptPath));
            error(QStringLiteral("脚本 %1 已清除检测代码，但没有可执行的刷写命令")
                      .arg(QFileInfo(scriptPath).fileName()));
            setStage(QStringLiteral("刷写失败"));
            logView()->appendFooter(QStringLiteral("失败, 耗时: 0.00秒"));
            return;
        }

        logInfo(QStringLiteral("[小米线刷] 自动清除脚本检测代码: 移除检测/校验 %1 行"
                               "（机型校验 %2 · 防回滚 %3 · crclist 校验 %4），剥离失败中止 %5 处；"
                               "保留刷写命令 %6 条%7（含 set_active 切换槽位 / reboot 自动重启）")
                    .arg(san.droppedChecks())
                    .arg(san.droppedModelCheck)
                    .arg(san.droppedAntiCheck)
                    .arg(san.droppedCrcCheck)
                    .arg(san.droppedGuards)
                    .arg(san.keptCommands)
                    .arg(san.keptAux > 0 ? QStringLiteral(" + 辅助命令 %1 条").arg(san.keptAux)
                                         : QString()));
        for (const QString& sample : san.removedChecks)
            logInfo(QStringLiteral("[小米线刷] 已清除检测代码: %1")
                        .arg(sample.size() > 140 ? sample.left(140) + QStringLiteral("…") : sample));

        // 写出净化脚本：优先放线刷包根目录（%~dp0 仍指向 images 所在目录）；
        // 目录不可写时退回系统临时目录，并把 %~dp0 替换成 ROM 的绝对路径。
        cleanedPath = QDir(romDir).filePath(QStringLiteral("kun_flash_auto.bat"));
        QString cleanedText = san.text;
        bool wroteCleaned = false;
        {
            QFile f(cleanedPath);
            if (f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
                const QByteArray bytes = cleanedText.toLocal8Bit();
                wroteCleaned = (f.write(bytes) == bytes.size() && f.flush());
                f.close();
            }
            if (!wroteCleaned) {
                cleanedPath = QDir(QDir::tempPath())
                                  .filePath(QStringLiteral("kun_flash_auto_%1.bat")
                                                .arg(QCoreApplication::applicationPid()));
                QString native = QDir(romDir).absolutePath();
                native.replace(QLatin1Char('/'), QLatin1Char('\\'));
                if (!native.endsWith(QLatin1Char('\\'))) native.append(QLatin1Char('\\'));
                cleanedText.replace(QStringLiteral("%~dp0"), native, Qt::CaseInsensitive);
                QFile f2(cleanedPath);
                if (f2.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
                    const QByteArray bytes = cleanedText.toLocal8Bit();
                    wroteCleaned = (f2.write(bytes) == bytes.size() && f2.flush());
                }
            }
        }
        if (!wroteCleaned) {
            error(QStringLiteral("无法写出临时净化脚本（线刷包目录与系统临时目录都不可写）"));
            setStage(QStringLiteral("刷写失败"));
            logView()->appendFooter(QStringLiteral("失败, 耗时: 0.00秒"));
            return;
        }
        runPath = cleanedPath;
        estSteps = qMax(1, san.keptCommands);
        logInfo(QStringLiteral("[小米线刷] 净化脚本: %1（只保留刷写命令）").arg(cleanedPath));
    } else {
        // 未勾选「清除检测代码」：原样执行官方脚本（不写临时文件、不改一个字）。
        QFile src(scriptPath);
        if (!src.open(QIODevice::ReadOnly)) {
            error(QStringLiteral("无法读取刷写脚本: %1").arg(scriptPath));
            setStage(QStringLiteral("刷写失败"));
            logView()->appendFooter(QStringLiteral("失败, 耗时: 0.00秒"));
            return;
        }
        const QString original = kc::tools::decodeXiaomiFlashScript(src.readAll());
        src.close();
        int fastbootLines = 0;
        const QStringList lines = original.split(QLatin1Char('\n'));
        for (const QString& line : lines) {
            if (line.contains(QStringLiteral("fastboot"), Qt::CaseInsensitive)) ++fastbootLines;
        }
        estSteps = qMax(1, fastbootLines);
        logInfo(QStringLiteral("[小米线刷] 未勾选「清除检测代码」：按官方脚本原样执行"
                               "（保留机型校验 / 防回滚 / crclist 校验与失败中止）"));
    }

    // 刷写结束（成功 / 失败 / 停止）后自动删掉临时净化脚本（原样执行时为空，不删任何东西）。
    struct TempScriptCleanup {
        QString path;
        ~TempScriptCleanup() { if (!path.isEmpty()) QFile::remove(path); }
    } scriptCleanup{ cleanedPath };
    (void)scriptCleanup;

    logInfo(QStringLiteral("[小米线刷] 预计刷写步骤 %1 步").arg(estSteps));

    // 行分类（等价 C# OnScriptLine，LogView append* 线程安全，直接在工作线程调）。
    int doneSteps = 0;
    bool failedSeen = false;
    const auto onLine = [&](const QString& line) {
        if (line.contains(QStringLiteral("FAILED"), Qt::CaseInsensitive)) {
            failedSeen = true;
            logError(line);
            setStage(QStringLiteral("出现失败步骤"));
            return;
        }
        if (line.contains(QStringLiteral("Finished. Total time"))) {
            ++doneSteps;
            setProgress(qMin(100, doneSteps * 100 / estSteps));
            ShellStatus::report(std::nullopt, std::nullopt, std::nullopt, std::nullopt,
                                qMin(100.0, doneSteps * 100.0 / estSteps), -1.0);
            logInfo(line);
        } else if (line.contains(QStringLiteral("Sending '")) ||
                   line.contains(QStringLiteral("Writing '"))) {
            setStage(line.trimmed());
            // Sending/Writing 'xxx' → 状态栏分区名同步推进。
            const int q1 = line.indexOf(QLatin1Char('\''));
            const int q2 = line.indexOf(QLatin1Char('\''), q1 + 1);
            if (q1 >= 0 && q2 > q1)
                ShellStatus::report(std::nullopt, line.mid(q1 + 1, q2 - q1 - 1), std::nullopt,
                                    std::nullopt, std::nullopt, -1.0);
            logInfo(line);
        } else {
            logInfo(line);
        }
    };

    logInfo(QStringLiteral("[小米线刷] 启动%1（脚本 %2，工作目录 = ROM 目录）")
                .arg(sanitizeScript ? QStringLiteral("净化脚本") : QStringLiteral("官方脚本"),
                     scriptTitle));
    const auto r = tools.executeScriptStreaming(runPath, romDir, onLine, cancelled);

    if (r.cancelled) {
        logWarning(QStringLiteral("[小米线刷] 已手动停止，设备可能处于半刷写状态，建议重新完整刷写"));
        error(QStringLiteral("刷写已停止"));
        setStage(QStringLiteral("已停止"));
        return;
    }
    const bool xiaomiOk = (r.exitCode == 0 && !failedSeen);
    if (xiaomiOk) {
        setProgress(100);
        setStage(QStringLiteral("刷写完成"));
        logSuccess(QStringLiteral("[小米线刷] 线刷完成"));
        success(QStringLiteral("线刷完成，设备将自动重启"));
        kc::ui::celebrateFlashSuccess(this->window());
    } else {
        setStage(QStringLiteral("刷写失败"));
        const QString reason = failedSeen ? QStringLiteral("脚本输出含 FAILED")
                                          : QStringLiteral("退出码 %1").arg(r.exitCode);
        if (sanitizeScript)
            logError(QStringLiteral("[小米线刷] 线刷失败（%1）：脚本内的检测代码已清除，不会再因机型 / 防回滚校验中止；"
                                    "请检查日志红字、镜像是否完整与机型是否匹配")
                         .arg(reason));
        else
            logError(QStringLiteral("[小米线刷] 线刷失败（%1）：未勾选「清除检测代码」，按官方脚本原样执行，"
                                    "可能因机型 / 防回滚 / crclist 校验中止；请检查日志红字与镜像是否完整")
                         .arg(reason));
        error(QStringLiteral("线刷失败（%1）").arg(reason));
    }

    {
        // 落一条刷机记录（年度报告 / 成就的数据源），成败都记。
        kc::diag::FlashRecord rec;
        rec.time = QDateTime::currentDateTime();
        rec.operation = QStringLiteral("写入");
        rec.device = QStringLiteral("小米设备");
        rec.package = QFileInfo(scriptPath).fileName();
        rec.success = xiaomiOk;
        rec.message = xiaomiOk ? QStringLiteral("小米线刷完成") : QStringLiteral("小米线刷失败");
        rec.durationMs = QDateTime::currentMSecsSinceEpoch() - started;
        kc::diag::FlashHistory::instance().append(rec);
    }
    const double seconds = (QDateTime::currentMSecsSinceEpoch() - started) / 1000.0;
    logView()->appendFooter(
        QStringLiteral("%1, 耗时: %2秒")
            .arg(xiaomiOk ? QStringLiteral("完成") : QStringLiteral("失败"),
                 QString::number(seconds, 'f', 2)));
}

} // namespace kc::ui
