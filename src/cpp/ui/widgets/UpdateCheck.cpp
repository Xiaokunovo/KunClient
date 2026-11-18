#include "ui/widgets/UpdateCheck.h"

#include "kc/config/ClientConfig.h"
#include "kc/diag/SessionLog.h"
#include "kc/update/UpdateService.h"
#include "kc/version.h"
#include "ui/dialogs/AnimatedDialog.h"
#include "ui/dialogs/ThemedMessageBox.h"
#include "ui/widgets/NotificationBar.h"

#include <QApplication>
#include <QDateTime>
#include <QDebug>
#include <QFrame>
#include <QHBoxLayout>
#include <QLabel>
#include <QMessageBox>
#include <QProgressBar>
#include <QTimer>
#include <QVBoxLayout>

namespace kc::ui {
namespace {

kc::update::UpdateService* makeService()
{
    auto* service = new kc::update::UpdateService(qApp);
    service->setBaseUrl(kc::ClientConfig::ServerUrl());
    service->setCurrentVersion(QString::fromLatin1(kc::kVersionString));
    return service;
}

/// 更新流程状态机（2026-11-18）：把「检查 → 下载 → 校验 → 安装 → 重启」各关键节点
/// 显式串成状态，每个节点都有日志打点 —— 出问题时能从 session log 里看出卡在哪，
/// 而不是像以前那样全凭「成功分支里悄悄 quit」这种直觉猜的写法。
enum class UpdatePhase {
    Pending,     ///< check 拿到有更新 → 等待下载决策 → 开始下载
    DownloadOk,  ///< 下载 + SHA256/ECDSA 校验通过 → 执行安装/替换
    InstallOk,   ///< 替换/安装脚本已启动 → 退出本进程 → 脚本重启新版本
    Failed,      ///< 任一步失败 → 清理 pending，提示用户
};

QString updatePhaseText(UpdatePhase phase)
{
    switch (phase) {
    case UpdatePhase::Pending: return QStringLiteral("待下载");
    case UpdatePhase::DownloadOk: return QStringLiteral("下载校验通过，执行安装");
    case UpdatePhase::InstallOk: return QStringLiteral("安装/替换已启动，等待重启");
    case UpdatePhase::Failed: return QStringLiteral("失败");
    }
    return QStringLiteral("未知");
}

/// 更新流程关键节点日志（写进 session-YYYYMMDD.log，随「上传日志」一起带给开发者）。
void logUpdateNode(UpdatePhase phase, const QString& node, const QString& detail = QString())
{
    QString text = QStringLiteral("更新 · %1 · %2").arg(updatePhaseText(phase), node);
    const QString d = detail.trimmed();
    if (!d.isEmpty()) text += QStringLiteral("（%1）").arg(d);
    kc::diag::SessionLog::instance().append(QDateTime::currentDateTime(),
                                            QStringLiteral("INFO"), text);
}

/// 更新进度框（2026-11-18 重做）。
///
/// 为什么不用 QProgressDialog：原生进度框只显示「下载 x%」，下载完直接消失，
/// 用户看不到「正在校验 / 正在安装 / 会重启」这几个阶段，也不知道最终成没成功。
/// 这里沿用 ThemedMessageBox 的卡片样式，把四个阶段都摆在同一个窗里：
///   下载（百分比 + MB）→ 校验 → 安装 → 正在重启。
/// 全程不可关闭；结束由流程自己 hide/delete（强制更新本来也没有「取消」）。
class UpdateProgressDialog : public AnimatedDialog {
public:
    UpdateProgressDialog(QWidget* parent, const QString& version)
        : AnimatedDialog(parent)
    {
        setWindowFlags(Qt::Dialog | Qt::FramelessWindowHint);
        setAttribute(Qt::WA_TranslucentBackground, true);
        setWindowModality(Qt::ApplicationModal);
        setWindowTitle(QStringLiteral("KunClient 更新"));

        auto* card = new QFrame(this);
        card->setObjectName(QStringLiteral("msgRoot"));
        card->setFixedWidth(460);
        auto* cardLayout = new QVBoxLayout(card);
        cardLayout->setContentsMargins(0, 0, 0, 0);
        cardLayout->setSpacing(0);

        auto* titleBar = new QFrame(card);
        titleBar->setObjectName(QStringLiteral("msgTitleBar"));
        auto* titleLayout = new QHBoxLayout(titleBar);
        titleLayout->setContentsMargins(18, 10, 18, 10);
        auto* title = new QLabel(QStringLiteral("正在升级到 %1").arg(version), titleBar);
        title->setObjectName(QStringLiteral("msgTitle"));
        titleLayout->addWidget(title);
        cardLayout->addWidget(titleBar);

        auto* body = new QFrame(card);
        body->setObjectName(QStringLiteral("msgBody"));
        auto* bodyLayout = new QVBoxLayout(body);
        bodyLayout->setContentsMargins(20, 16, 20, 18);
        bodyLayout->setSpacing(10);

        m_stage = new QLabel(QStringLiteral("正在连接服务器…"), body);
        m_stage->setObjectName(QStringLiteral("msgText"));
        m_stage->setWordWrap(true);

        m_bar = new QProgressBar(body);
        m_bar->setRange(0, 100);
        m_bar->setValue(0);
        m_bar->setTextVisible(true);
        m_bar->setFixedHeight(16);

        m_detail = new QLabel(QStringLiteral("请稍候…"), body);
        m_detail->setObjectName(QStringLiteral("subtitle"));
        m_detail->setWordWrap(true);

        bodyLayout->addWidget(m_stage);
        bodyLayout->addSpacing(2);
        bodyLayout->addWidget(m_bar);
        bodyLayout->addWidget(m_detail);
        cardLayout->addWidget(body);

        auto* root = new QVBoxLayout(this);
        root->setContentsMargins(0, 0, 0, 0);
        root->addWidget(card);
        adjustSize();

        QWidget* p = parentWidget();
        if (p) {
            const QPoint center = p->mapToGlobal(p->rect().center());
            move(center.x() - width() / 2, center.y() - height() / 2);
        }
    }

    void setStage(const QString& text) { m_stage->setText(text); }
    void setDetail(const QString& text) { m_detail->setText(text); }
    void setPercent(int percent) { m_bar->setValue(qBound(0, percent, 100)); }

protected:
    /// 下载 / 安装期间禁止 Esc 关闭 —— 流程自己决定何时结束。
    void reject() override {}

private:
    QLabel* m_stage = nullptr;
    QLabel* m_detail = nullptr;
    QProgressBar* m_bar = nullptr;
};

void startDownload(QWidget* parent, const kc::update::UpdateCheckResult& info)
{
    auto* service = makeService();

    const QString ver = info.latestVersion.isEmpty()
                            ? QStringLiteral("新版本")
                            : QStringLiteral("v") + info.latestVersion;

    // 进度窗：下载百分比 + MB + 阶段文字，下载/校验/安装/重启四个阶段始终可见，
    // 用户不会遇到「窗口没了、不知道有没有成功」。
    auto* progressDialog = new UpdateProgressDialog(parent, ver);
    progressDialog->show();

    // 🔴 更新自动重启状态机（2026-11-18）：Pending → DownloadOk → InstallOk →
    //    退出本进程 →（替换/安装脚本）→ 新进程 consumeUpdatePending。所有状态位只在
    //    done 回调（UI 线程）里推进，关键节点都有日志，出问题可从 session log 复盘。
    UpdatePhase phase = UpdatePhase::Pending;

    service->downloadAndVerify(
        info,
        [progressDialog, ver, phase](qint64 received, qint64 total) mutable {
            if (received < 0) {
                // downloadChunked 的结束哨兵：下载收完，进入校验阶段。
                phase = UpdatePhase::DownloadOk;
                logUpdateNode(UpdatePhase::DownloadOk, QStringLiteral("下载完成，进入校验"), ver);
                progressDialog->setStage(QStringLiteral("下载完成，正在校验安装包…"));
                progressDialog->setPercent(100);
                progressDialog->setDetail(QStringLiteral("SHA-256 完整性 + ECDSA 签名校验"));
                return;
            }
            if (total > 0) {
                const int percent = static_cast<int>((received * 100) / total);
                const double recvMB = received / (1024.0 * 1024.0);
                const double totalMB = total / (1024.0 * 1024.0);
                progressDialog->setStage(QStringLiteral("正在下载 %1 …").arg(ver));
                progressDialog->setPercent(percent);
                progressDialog->setDetail(QStringLiteral("%1 / %2 MB · %3%")
                                              .arg(recvMB, 0, 'f', 1)
                                              .arg(totalMB, 0, 'f', 1)
                                              .arg(percent));
            } else {
                const double recvMB = received / (1024.0 * 1024.0);
                progressDialog->setStage(QStringLiteral("正在下载 %1 …").arg(ver));
                progressDialog->setDetail(
                    QStringLiteral("已接收 %1 MB").arg(recvMB, 0, 'f', 1));
            }
        },
        [parent, info, service, progressDialog, ver, phase](bool ok, const QString& savedPath,
                                                     const QString& error) mutable {
            if (!ok) {
                phase = UpdatePhase::Failed;
                logUpdateNode(UpdatePhase::Failed, QStringLiteral("下载/校验失败"), error);
                kc::update::UpdateService::clearUpdatePending();
                progressDialog->hide();
                progressDialog->deleteLater();
                service->deleteLater();
                ThemedMessageBox::critical(
                    parent, QStringLiteral("升级失败"),
                    error.isEmpty() ? QStringLiteral("下载或校验失败，请稍后重试。") : error);
                return;
            }

            phase = UpdatePhase::DownloadOk;
            logUpdateNode(UpdatePhase::DownloadOk, QStringLiteral("下载校验通过"), QStringLiteral("目标版本 v%1").arg(info.latestVersion));

            progressDialog->setStage(QStringLiteral("校验通过，正在安装 %1 …").arg(ver));
            progressDialog->setPercent(100);
            progressDialog->setDetail(info.isInstallerEdition
                                          ? QStringLiteral("安装完成后程序会自动重新启动。")
                                          : QStringLiteral("替换程序文件后会自动重新启动。"));

            // 目标版本标记：新进程启动时据此确认「更新成功 / 更新未完成」。
            kc::update::UpdateService::markUpdatePending(info.latestVersion);

            QString applyError;
            // 安装版：跑静默安装包（含资源/卸载项一起更），装完由等待脚本拉起新版本；
            // 便携版：exe 替换后由替换脚本重启。
            const bool applied = info.isInstallerEdition
                ? kc::update::UpdateService::applyUpdateViaSetup(savedPath, &applyError)
                : kc::update::UpdateService::applyUpdate(savedPath, &applyError);
            if (!applied) {
                phase = UpdatePhase::Failed;
                logUpdateNode(UpdatePhase::Failed, QStringLiteral("安装失败"), applyError);
                kc::update::UpdateService::clearUpdatePending();
                progressDialog->hide();
                progressDialog->deleteLater();
                service->deleteLater();
                ThemedMessageBox::critical(
                    parent, QStringLiteral("升级失败"),
                    applyError.isEmpty()
                        ? QStringLiteral("无法启动安装程序，请到官网手动下载安装包。")
                        : applyError);
                return;
            }

            phase = UpdatePhase::InstallOk;
            logUpdateNode(UpdatePhase::InstallOk, QStringLiteral("更新脚本已启动"),
                          info.isInstallerEdition
                              ? QStringLiteral("安装包静默升级中：%1").arg(savedPath)
                              : QStringLiteral("便携版 exe 替换中：%1").arg(savedPath));

            progressDialog->setStage(QStringLiteral("更新已就绪，正在重启…"));
            progressDialog->setDetail(
                QStringLiteral("如果没有自动重启，请手动打开 KunClient。"));
            service->deleteLater();
            // 🔴 收起进度窗再退出：退出前先把模态进度窗收掉（hide+deleteLater），
            //     保证「退出 → 替换/安装脚本接管进程退出 → 启新版本」这条链路
            //     没有残留窗口/定时器参与。quit 仍由 1400ms 定时器派发（安装/替换
            //     脚本自己会等进程真正退出后再动文件，本进程提前退出不会打断脚本顺序）。
            progressDialog->hide();
            progressDialog->deleteLater();
            // 🔴 自动重启状态机走到 InstallOk：退出本进程 → 替换/安装脚本（等 PID 退出 →
            //     换/装 → start 新版本）→ 新进程启动时 consumeUpdatePending 对版本庆祝/警告。
            //     1400ms 只给 cmd 脚本 fork 留时间；脚本内部已有「等本进程退出」的循环，
            //     进程退出后任务自动补跑，比盲目继续硬等更稳。
            logUpdateNode(UpdatePhase::InstallOk, QStringLiteral("退出本进程，等待替换/安装脚本重启新版本"));
            QTimer::singleShot(1400, qApp, [] { QCoreApplication::quit(); });
        });
}

} // namespace

void runUpdateCheck(QWidget* parent, UpdateCheckMode mode)
{
    auto* service = makeService();
    service->check([parent, mode, service](const kc::update::UpdateCheckResult& info) {
        service->deleteLater();
        if (!info.ok) {
            if (mode == UpdateCheckMode::Interactive) {
                ThemedMessageBox::warning(
                    parent, QStringLiteral("检查更新"),
                    QStringLiteral("无法完成检查（网络或服务器异常）。\n稍后可再试，或直接到官网下载最新版本。"));
            }
            return;
        }
        if (!info.hasUpdate) {
            if (mode == UpdateCheckMode::SilentForceOnly) return;
            if (!info.updateEnabled) {
                ThemedMessageBox::information(
                    parent, QStringLiteral("检查更新"),
                    QStringLiteral("当前为正式版 %1。\n更新通道暂时关闭，恢复后会提示升级。").arg(info.currentVersion));
                return;
            }
            ThemedMessageBox::information(
                parent, QStringLiteral("检查更新"),
                QStringLiteral("当前已是最新版本（%1）。").arg(info.currentVersion));
            return;
        }
        // 非 forceUpdate（或主动交互之外的静默模式）：弹出一条软提示（不阻断操作）。
        if (mode == UpdateCheckMode::SilentForceOnly && !info.forceUpdate) {
            // 有 parent 且 parent 上挂了 NotificationBar（MainShell::m_softUpdateBar）时，
            // 弹出一条轻量提示条代替完全静默 —— 用户第一时间看到「有新版了」。
            if (parent) {
                auto* bar = parent->findChild<kc::ui::NotificationBar*>(QString(),
                                                                        Qt::FindDirectChildrenOnly);
                if (bar) {
                    const QString ver = info.latestVersion.isEmpty()
                                            ? QStringLiteral("新版本")
                                            : QStringLiteral("v") + info.latestVersion;
                    bar->notify(QStringLiteral("发现新版本 %1 · 前往「关于」页更新").arg(ver),
                                kc::ui::NotifyLevel::Info, 8000);
                    return;
                }
            }
            return;
        }

        const QString ver = info.latestVersion.isEmpty()
            ? QStringLiteral("新版本")
            : QStringLiteral("v") + info.latestVersion;
        QString text;
        text += info.forceUpdate
            ? QStringLiteral("发现新版本 %1。当前版本必须升级后才能继续使用。\n\n").arg(ver)
            : QStringLiteral("发现新版本 %1。\n\n").arg(ver);
        if (!info.changelog.trimmed().isEmpty()) {
            text += QStringLiteral("更新内容：\n%1\n\n").arg(info.changelog.trimmed());
        }
        text += info.forceUpdate ? QStringLiteral("请选择。") : QStringLiteral("立即下载并升级，或稍后提醒？");

        const QStringList buttons = info.forceUpdate
            ? QStringList{QStringLiteral("立即下载并升级"), QStringLiteral("退出")}
            : QStringList{QStringLiteral("立即下载并升级"), QStringLiteral("稍后提醒")};
        const int picked = ThemedMessageBox::custom(
            parent,
            info.forceUpdate ? QStringLiteral("必须升级") : QStringLiteral("发现新版本"),
            text.trimmed(), buttons, 0,
            info.forceUpdate ? ThemedMessageBox::Severity::Critical
                             : ThemedMessageBox::Severity::Info);
        if (picked == 1) {
            logUpdateNode(UpdatePhase::Pending, QStringLiteral("开始下载"),
                          QStringLiteral("目标版本 v%1").arg(info.latestVersion));
            startDownload(parent, info);
        } else if (info.forceUpdate) {
            // 强制闸门：不退出就等于没开闸。
            QCoreApplication::quit();
        }
    });
}

} // namespace kc::ui
