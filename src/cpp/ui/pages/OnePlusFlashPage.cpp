#include "ui/pages/OnePlusFlashPage.h"

#include "kc/auth/MembershipService.h"
#include "kc/tools/PlatformToolsManager.h"
#include "ui/ShellStatus.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/ConfettiOverlay.h"
#include "ui/widgets/LogView.h"

#include "kc/diag/FlashHistory.h"
#include "ui/widgets/NotificationBar.h"
#include "ui/widgets/ToolProgressBar.h"
#include "ui/widgets/UiKit.h"

#include <QDateTime>
#include <QDir>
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
#include <QProcess>
#include <QPushButton>
#include <QRegularExpression>
#include <QThreadPool>
#include <QScrollArea>
#include <QVBoxLayout>

#include <functional>

namespace kc::ui {
namespace {

class LambdaTask : public QRunnable {
public:
    explicit LambdaTask(std::function<void()> fn) : m_fn(std::move(fn)) { setAutoDelete(true); }
    void run() override { m_fn(); }

private:
    std::function<void()> m_fn;
};

QString formatSeconds(qint64 started)
{
    return QStringLiteral("%1秒").arg((QDateTime::currentMSecsSinceEpoch() - started) / 1000.0,
                                      0, 'f', 2);
}

} // namespace

OnePlusFlashPage::OnePlusFlashPage(QWidget* parent)
    : BasePage(parent)
{
    setTitle(QStringLiteral("一加刷写"));
    buildUi();
}

OnePlusFlashPage::~OnePlusFlashPage() = default;

void OnePlusFlashPage::buildUi()
{
    // 2026-11 产品风重排：
    //   旧版把「刷写包 / 刷写操作」两张手写卡塞进一个 QScrollArea，日志裸挂在
    //   最底下 —— 内容本来就不多，先给滚动区的结果是大窗口下下半屏空着、
    //   日志被挤成一条。现在按「选包 → 刷写 → 看日志」三张卡纵向铺满，
    //   日志吃剩余高度，不再套滚动区。
    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(16, 12, 16, 10);
    layout->setSpacing(16);

    m_notify = new NotificationBar(this);
    m_notify->hide();
    registerNotifyBar(m_notify);
    layout->addWidget(m_notify);

    // ── 卡 1：刷写包 ────────────────────────────────────────────────────
    auto* packageCard = new Card(QStringLiteral("刷写包"), this);
    packageCard->setSubtitle(QStringLiteral("支持 .ofp / .ops / .ozip / .zip / .bin"));
    auto* packageBody = packageCard->bodyLayout();

    m_localFileEdit = new QLineEdit(packageCard);
    m_localFileEdit->setPlaceholderText(QStringLiteral("刷写包路径"));
    auto* fileHost = new QWidget(packageCard);
    auto* fileRow = new QHBoxLayout(fileHost);
    fileRow->setContentsMargins(0, 0, 0, 0);
    fileRow->setSpacing(8);
    fileRow->addWidget(m_localFileEdit, 1);
    m_browseButton = new QPushButton(QStringLiteral("浏览…"), fileHost);
    setButtonRole(m_browseButton, ButtonRole::Secondary);
    fileRow->addWidget(m_browseButton);
    packageBody->addWidget(new FieldRow(QStringLiteral("刷写包"), fileHost, packageCard));
    connect(m_browseButton, &QPushButton::clicked, this, [this] { browseLocal(); });
    layout->addWidget(packageCard);

    // ── 卡 2：刷写操作 ──────────────────────────────────────────────────
    auto* actionCard = new Card(QStringLiteral("刷写操作"), this);
    actionCard->setSubtitle(QStringLiteral("一键刷写会按扩展名自动选 adb / fastboot 链路"));
    auto* actionBody = actionCard->bodyLayout();

    auto* actionRow = new QHBoxLayout;
    actionRow->setSpacing(8);

    m_stopButton = new QPushButton(QStringLiteral("停止"), actionCard);
    setButtonRole(m_stopButton, ButtonRole::Danger);
    m_fastbootDButton = new QPushButton(QStringLiteral("重启FastbootD"), actionCard);
    setButtonRole(m_fastbootDButton, ButtonRole::Secondary);
    m_formatDataButton = new QPushButton(QStringLiteral("格式化数据"), actionCard);
    // 会清空用户数据 → 危险动作红描边（不抢主操作的强调位）。
    setButtonRole(m_formatDataButton, ButtonRole::Danger);
    m_extractButton = new QPushButton(QStringLiteral("提取Payload"), actionCard);
    setButtonRole(m_extractButton, ButtonRole::Secondary);
    // 2.3.6：页头（标题 + 主操作）按用户反馈整体删除后，「一键刷写」随页头消失 ——
    // 这里补回主操作按钮（Primary，动作行最右，与 EDL / MTK 页同一节奏）。
    for (QPushButton* b : { m_stopButton, m_fastbootDButton,
                            m_formatDataButton, m_extractButton }) {
        m_busyButtons.append(b);
        actionRow->addWidget(b);
    }
    actionRow->addStretch();
    m_startButton = new QPushButton(QStringLiteral("一键刷写"), actionCard);
    setButtonRole(m_startButton.data(), ButtonRole::Primary);
    m_startButton->setToolTip(QStringLiteral("按包类型自动分流 adb edl / fastboot 链路"));
    m_startButton->setEnabled(m_busy.loadAcquire() == 0);
    actionRow->addWidget(m_startButton.data());
    connect(m_startButton, &QPushButton::clicked, this, [this] { startFlash(); });
    actionBody->addLayout(actionRow);

    connect(m_stopButton, &QPushButton::clicked, this, [this] { stopFlash(); });
    connect(m_fastbootDButton, &QPushButton::clicked, this, [this] { rebootFastbootD(); });
    connect(m_formatDataButton, &QPushButton::clicked, this, [this] { formatData(); });
    connect(m_extractButton, &QPushButton::clicked, this, [this] { extractPayload(); });

    m_progress = new ToolProgressBar(actionCard);
    actionBody->addWidget(m_progress);
    m_progressLabel = new QLabel(QStringLiteral("就绪"), actionCard);
    m_progressLabel->setObjectName(QStringLiteral("statusValue"));
    // 状态里常带百分比 / 耗时，等宽字体让数字不左右跳。
    {
        QFont mono = QFontDatabase::systemFont(QFontDatabase::FixedFont);
        mono.setPointSizeF(m_progressLabel->font().pointSizeF());
        m_progressLabel->setFont(mono);
    }
    actionBody->addWidget(m_progressLabel);
    layout->addWidget(actionCard);

    // ── 卡 3：日志（吃剩余高度）────────────────────────────────────────
    auto* logCard = new Card(QStringLiteral("运行日志"), this);
    auto* log = new LogView(logCard);
    log->setMinimumHeight(120);
    logCard->bodyLayout()->addWidget(log, 1);
    registerLogView(log);
    // 第二轮版式：日志吃剩余高度，收起后把空间还给上面的进度卡。
    logCard->setCollapsible();
    layout->addWidget(logCard, 1);
}

void OnePlusFlashPage::contributeHeaderActions(QHBoxLayout* actions)
{
    // 页头已按用户反馈整体删除（MainShell::refreshPageHeader 是空实现），
    // 「一键刷写」已归位回动作卡动作行（buildUi）。保留空实现维持契约；
    // 不要在这里再创建第二个「一键刷写」。
    Q_UNUSED(actions);
}

void OnePlusFlashPage::setBusy(bool busy)
{
    m_busy.storeRelease(busy ? 1 : 0);
    for (QPushButton* b : m_busyButtons) {
        if (b) b->setEnabled(!busy);
    }
    if (m_startButton) m_startButton->setEnabled(!busy);
}

void OnePlusFlashPage::browseLocal()
{
    const QString path = QFileDialog::getOpenFileName(
        this, QStringLiteral("选择刷写包"), QString(),
        QStringLiteral("OPLUS刷写包 (*.ofp *.ops *.ozip *.zip);;Payload文件 (*.bin);;所有文件 (*.*)"));
    if (path.isEmpty()) return;
    m_localFileEdit->setText(path);
}

// ─────────────────────────────────────────────────────────────────────────────
//  云端下载：已随服务器功能移除（停更离线版 2.0.6）
// ─────────────────────────────────────────────────────────────────────────────

void OnePlusFlashPage::stopFlash()
{
    m_flashCancel.storeRelease(1);
    m_progress->setValue(0);
    m_progressLabel->setText(QStringLiteral("已停止"));
    logInfo(QStringLiteral("[欧加线刷] 刷写已停止"));
}

// ─────────────────────────────────────────────────────────────────────────────
//  一键刷写（对应 C# BtnStartFlash_Click，按扩展名分流）
// ─────────────────────────────────────────────────────────────────────────────

void OnePlusFlashPage::startFlash()
{
    if (m_busy.loadAcquire() != 0) return;

    const QString file = m_localFileEdit->text().trimmed();
    if (file.isEmpty() || !QFileInfo::exists(file)) {
        error(QStringLiteral("请选择有效的刷写包文件"));
        return;
    }

    const QString ext = QFileInfo(file).suffix().toLower();
    if (!kc::MembershipService::ensureAllowed(QStringLiteral("OnePlus 一键刷写"),
                                              QStringLiteral("oneplus.flash")))
        return;
    if (ThemedMessageBox::warning(this, QStringLiteral("确认刷写"),
                             QStringLiteral("确认开始刷写？\n文件: %1").arg(file),
                             QMessageBox::Yes | QMessageBox::No, QMessageBox::No) != QMessageBox::Yes)
        return;
    if (!kc::MembershipService::consume(QStringLiteral("oneplus.flash"))) return;

    logView()->appendSection(QStringLiteral("线刷刷写"));
    m_progress->setValue(0);
    m_progressLabel->setText(QStringLiteral("刷写中..."));
    setBusy(true);
    m_flashCancel.storeRelease(0);

    QThreadPool::globalInstance()->start(new LambdaTask([this, file] {
        ShellStatus::beginTask(QStringLiteral("线刷刷写"));
        flashCore(file);
        ShellStatus::endTask();
    }));
}

void OnePlusFlashPage::flashCore(const QString& file)
{
    const qint64 started = QDateTime::currentMSecsSinceEpoch();
    const QString ext = QFileInfo(file).suffix().toLower();
    bool ok = false;

    PlatformToolsManager tools;
    if (!tools.ensureToolsExist()) {
        logError(QStringLiteral("[欧加线刷] 平台工具不可用，请检查网络后重试"));
        logView()->appendFooter(QStringLiteral("失败, 耗时: %1").arg(formatSeconds(started)));
        runOnUi([this] {
            m_progressLabel->setText(QStringLiteral("刷写失败"));
            setBusy(false);
        });
        return;
    }

    if (ext == QStringLiteral("ofp") || ext == QStringLiteral("ops")) {
        // 对应 C#：`adb edl "<file>"`。
        logInfo(QStringLiteral("[欧加线刷] 使用edl刷写 %1").arg(QFileInfo(file).fileName()));
        logView()->beginOperation(QStringLiteral("adb edl %1").arg(QFileInfo(file).fileName()));
        const auto r = tools.executeAdb(QStringLiteral("edl \"%1\"").arg(file), 60 * 60 * 1000);
        logView()->appendOperation(QStringLiteral("adb edl %1").arg(QFileInfo(file).fileName()), r.success);
        ok = r.success;
        if (ok) {
            logSuccess(QStringLiteral("[欧加线刷] 刷写完成"));
        } else {
            logError(QStringLiteral("[欧加线刷] 刷写失败: %1").arg(r.error));
        }
    } else if (ext == QStringLiteral("ozip") || ext == QStringLiteral("zip")) {
        // 本地解压（C# 用 ZipFile；Qt 侧用系统自带 bsdtar —— Windows 10+ 的 tar.exe 支持 zip）。
        logInfo(QStringLiteral("[欧加线刷] 解压刷写包..."));
        const QString extractDir = QDir::temp().filePath(
            QStringLiteral("KunClient_oneplus_%1")
                .arg(QDateTime::currentMSecsSinceEpoch(), 8, 16, QLatin1Char('0')));
        QDir().mkpath(extractDir);

        QProcess unzip;
        unzip.setProgram(QStringLiteral("tar"));
        unzip.setNativeArguments(QStringLiteral("-xf \"%1\" -C \"%2\"").arg(file, extractDir));
        unzip.start();
        if (!unzip.waitForStarted(5000) || !unzip.waitForFinished(30 * 60 * 1000) ||
            unzip.exitCode() != 0) {
            logError(QStringLiteral("[欧加线刷] 解压失败: %1")
                         .arg(QString::fromLocal8Bit(unzip.readAllStandardError()).trimmed()));
            logView()->appendFooter(QStringLiteral("失败, 耗时: %1").arg(formatSeconds(started)));
            runOnUi([this] {
                m_progressLabel->setText(QStringLiteral("解压失败"));
                setBusy(false);
            });
            return;
        }

        const QString payloadBin = QDir(extractDir).filePath(QStringLiteral("payload.bin"));
        if (QFileInfo::exists(payloadBin)) {
            logInfo(QStringLiteral("[欧加线刷] 检测到payload.bin，使用fastboot刷写..."));
            ok = flashPayloadCore(extractDir);
        } else {
            const QStringList imgs =
                QDir(extractDir).entryList({ QStringLiteral("*.img") }, QDir::Files);
            if (!imgs.isEmpty()) {
                logInfo(QStringLiteral("[欧加线刷] 找到 %1 个镜像，逐个刷写...").arg(imgs.size()));
                for (int i = 0; i < imgs.size(); ++i) {
                    if (m_flashCancel.loadAcquire() != 0) { ok = false; break; }
                    const QString imgName = QFileInfo(imgs.at(i)).completeBaseName();
                    const QString imgPath = QDir(extractDir).filePath(imgs.at(i));
                    const auto r = tools.executeFastboot(
                        QStringLiteral("flash %1 \"%2\"").arg(imgName, imgPath), 600000);
                    if (!r.success)
                        logWarning(QStringLiteral("[Fastboot错误] %1").arg(r.error.trimmed()));
                    const double pct = static_cast<double>(i + 1) / imgs.size() * 100.0;
                    ShellStatus::report(std::nullopt, imgName, std::nullopt, std::nullopt, pct, -1.0);
                    runOnUi([this, pct] { m_progress->setValue(pct); });
                }
                ok = !m_flashCancel.loadAcquire();
                if (ok) logSuccess(QStringLiteral("[欧加线刷] 刷写完成"));
            } else {
                logError(QStringLiteral("[欧加线刷] 未找到可刷写的镜像文件"));
            }
        }
    } else if (ext == QStringLiteral("bin")) {
        logInfo(QStringLiteral("[欧加线刷] 使用fastboot刷写payload.bin..."));
        ok = flashPayloadCore(file);
    } else {
        logError(QStringLiteral("[欧加线刷] 不认识的刷写包类型: .%1").arg(ext));
    }

    logView()->appendFooter(QStringLiteral("%1, 耗时: %2")
                                .arg(ok ? QStringLiteral("完成") : QStringLiteral("失败"),
                                     formatSeconds(started)));
    const qint64 elapsedMs = QDateTime::currentMSecsSinceEpoch() - started;
    const QString packageName = QFileInfo(file).fileName();
    runOnUi([this, ok, elapsedMs, packageName] {
        // 落一条刷机记录（年度报告 / 成就的数据源），成败都记。
        kc::diag::FlashRecord rec;
        rec.time = QDateTime::currentDateTime();
        rec.operation = QStringLiteral("写入");
        rec.device = QStringLiteral("欧加（OPPO/一加）设备");
        rec.package = packageName;
        rec.success = ok;
        rec.message = ok ? QStringLiteral("欧加线刷完成") : QStringLiteral("欧加线刷失败");
        rec.durationMs = elapsedMs;
        kc::diag::FlashHistory::instance().append(rec);

        if (ok) {
            m_progress->setValue(100);
            m_progressLabel->setText(QStringLiteral("刷写完成"));
            success(QStringLiteral("刷写完成"));
            kc::ui::celebrateFlashSuccess(this->window());
        } else {
            m_progressLabel->setText(QStringLiteral("刷写失败"));
        }
        setBusy(false);
    });
}

/// C# FlashPayloadAsync：flash_all.bat → rawprogram*.xml → 逐个 *.img。
bool OnePlusFlashPage::flashPayloadCore(const QString& payloadPath)
{
    const QString payloadDir = QFileInfo(payloadPath).absolutePath();

    const QString flashAllBat = QDir(payloadDir).filePath(QStringLiteral("flash_all.bat"));
    if (QFileInfo::exists(flashAllBat)) {
        logInfo(QStringLiteral("[欧加线刷] 执行 flash_all.bat..."));
        PlatformToolsManager tools;
        const auto r = tools.executeScriptStreaming(flashAllBat, payloadDir,
                                                    [this](const QString& line) {
                                                        if (!line.trimmed().isEmpty())
                                                            logInfo(line.trimmed());
                                                    });
        if (r.exitCode != 0) {
            logError(QStringLiteral("[欧加线刷] flash_all.bat 失败，退出码 %1（详见上方脚本输出）")
                         .arg(r.exitCode));
            return false;
        }
        logSuccess(QStringLiteral("[欧加线刷] flash_all.bat 执行完成"));
        return true;
    }

    // rawprogram*.xml（照 C# 的命令口径移植）。
    const QStringList rawprograms =
        QDir(payloadDir).entryList({ QStringLiteral("rawprogram*.xml") }, QDir::Files);
    if (!rawprograms.isEmpty()) {
        PlatformToolsManager tools;
        for (const QString& xml : rawprograms) {
            if (m_flashCancel.loadAcquire() != 0) return false;
            logInfo(QStringLiteral("[欧加线刷] 刷写: %1").arg(xml));
            const QString xmlPath = QDir(payloadDir).filePath(xml);
            const auto r = tools.executeFastboot(
                QStringLiteral("flash rawprogram \"%1\"").arg(xmlPath), 600000);
            if (!r.success)
                logWarning(QStringLiteral("[Fastboot错误] %1").arg(r.error.trimmed()));
        }
        return true;
    }

    // 逐个 *.img。
    const QStringList imgs = QDir(payloadDir).entryList({ QStringLiteral("*.img") }, QDir::Files);
    PlatformToolsManager tools;
    for (int i = 0; i < imgs.size(); ++i) {
        if (m_flashCancel.loadAcquire() != 0) return false;
        const QString name = QFileInfo(imgs.at(i)).completeBaseName();
        const QString imgPath = QDir(payloadDir).filePath(imgs.at(i));
        logInfo(QStringLiteral("[欧加线刷] flash %1...").arg(name));
        const auto r = tools.executeFastboot(
            QStringLiteral("flash %1 \"%2\"").arg(name, imgPath), 600000);
        if (!r.success)
            logWarning(QStringLiteral("[Fastboot错误] %1").arg(r.error.trimmed()));
        const double pct = static_cast<double>(i + 1) / imgs.size() * 100.0;
        runOnUi([this, pct] { m_progress->setValue(pct); });
    }
    return true;
}

// ─────────────────────────────────────────────────────────────────────────────
//  单命令按钮（对应 C# RunAdbCommand / RunFastbootCommand）
// ─────────────────────────────────────────────────────────────────────────────

void OnePlusFlashPage::rebootFastbootD()
{
    if (m_busy.loadAcquire() != 0) return;
    logView()->appendSection(QStringLiteral("重启到FastbootD模式"));
    setBusy(true);
    QThreadPool::globalInstance()->start(
        new LambdaTask([this] { runAdbCore(QStringLiteral("reboot fastboot"), QStringLiteral("重启到FastbootD模式")); }));
}

void OnePlusFlashPage::formatData()
{
    if (m_busy.loadAcquire() != 0) return;
    if (!kc::MembershipService::ensureAllowed(QStringLiteral("Fastboot 擦除 / 格式化"),
                                              QStringLiteral("fastboot.erase")))
        return;
    if (ThemedMessageBox::warning(this, QStringLiteral("确认"),
                             QStringLiteral("格式化数据会清除所有用户数据，确定？"),
                             QMessageBox::Yes | QMessageBox::No, QMessageBox::No) != QMessageBox::Yes)
        return;
    if (!kc::MembershipService::consume(QStringLiteral("fastboot.erase"))) return;
    logView()->appendSection(QStringLiteral("格式化数据"));
    setBusy(true);
    QThreadPool::globalInstance()->start(
        new LambdaTask([this] { runFastbootCore(QStringLiteral("-w"), QStringLiteral("格式化数据")); }));
}

void OnePlusFlashPage::extractPayload()
{
    if (m_busy.loadAcquire() != 0) return;

    const QString file = m_localFileEdit->text().trimmed();
    if (file.isEmpty() || !file.endsWith(QStringLiteral(".bin"), Qt::CaseInsensitive)) {
        error(QStringLiteral("请选择payload.bin文件"));
        return;
    }

    if (!kc::MembershipService::ensureAllowed(QStringLiteral("Payload 分区提取"),
                                              QStringLiteral("payload.extract")))
        return;
    const QString parentDir =
        QFileDialog::getExistingDirectory(this, QStringLiteral("选择提取目录"));
    if (parentDir.isEmpty()) return;
    if (!kc::MembershipService::consume(QStringLiteral("payload.extract"))) return;

    logView()->appendSection(QStringLiteral("提取 Payload"));
    logInfo(QStringLiteral("[欧加线刷] 提取Payload: %1").arg(file));
    setBusy(true);
    QThreadPool::globalInstance()->start(new LambdaTask([this, file, parentDir] {
        const qint64 started = QDateTime::currentMSecsSinceEpoch();
        const QString extractDir = QDir(parentDir).filePath(QStringLiteral("payload_extracted"));
        QDir().mkpath(extractDir);
        PlatformToolsManager tools;
        tools.ensureToolsExist();
        const auto r = tools.executeAdb(
            QStringLiteral("payload unpack -o \"%1\" -i \"%2\"").arg(extractDir, file), 600000);
        if (r.success) {
            logSuccess(QStringLiteral("[欧加线刷] 提取完成: %1").arg(extractDir));
            runOnUi([this] { m_progressLabel->setText(QStringLiteral("提取完成")); });
        } else {
            logError(QStringLiteral("[欧加线刷] 提取失败: %1").arg(r.error));
            runOnUi([this] { m_progressLabel->setText(QStringLiteral("提取失败")); });
        }
        logView()->appendFooter(QStringLiteral("%1, 耗时: %2")
                                    .arg(r.success ? QStringLiteral("完成") : QStringLiteral("失败"),
                                         formatSeconds(started)));
        runOnUi([this] { setBusy(false); });
    }));
}

void OnePlusFlashPage::runAdbCore(const QString& args, const QString& desc)
{
    const qint64 started = QDateTime::currentMSecsSinceEpoch();
    bool ok = false;
    logInfo(QStringLiteral("[ADB] %1: adb %2").arg(desc, args));
    PlatformToolsManager tools;
    if (tools.ensureToolsExist()) {
        const auto r = tools.executeAdb(args, 120000);
        ok = r.success;
        if (ok && !r.output.trimmed().isEmpty()) logInfo(r.output.trimmed());
        if (!r.error.trimmed().isEmpty()) logWarning(QStringLiteral("[ADB错误] %1").arg(r.error.trimmed()));
    } else {
        logError(QStringLiteral("[ADB] 平台工具不可用，请检查网络后重试"));
    }
    logView()->appendFooter(QStringLiteral("%1, 耗时: %2")
                                .arg(ok ? QStringLiteral("完成") : QStringLiteral("失败"),
                                     formatSeconds(started)));
    runOnUi([this] { setBusy(false); });
}

void OnePlusFlashPage::runFastbootCore(const QString& args, const QString& desc)
{
    const qint64 started = QDateTime::currentMSecsSinceEpoch();
    bool ok = false;
    logInfo(QStringLiteral("[Fastboot] %1: fastboot %2").arg(desc, args));
    PlatformToolsManager tools;
    if (tools.ensureToolsExist()) {
        const auto r = tools.executeFastboot(args, 120000);
        ok = r.success;
        if (ok && !r.output.trimmed().isEmpty()) logInfo(r.output.trimmed());
        if (!r.error.trimmed().isEmpty())
            logWarning(QStringLiteral("[Fastboot错误] %1").arg(r.error.trimmed()));
    } else {
        logError(QStringLiteral("[Fastboot] 平台工具不可用，请检查网络后重试"));
    }
    logView()->appendFooter(QStringLiteral("%1, 耗时: %2")
                                .arg(ok ? QStringLiteral("完成") : QStringLiteral("失败"),
                                     formatSeconds(started)));
    runOnUi([this] { setBusy(false); });
}

} // namespace kc::ui
