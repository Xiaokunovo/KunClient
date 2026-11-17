#include "ui/widgets/UpdateCheck.h"

#include "kc/config/ClientConfig.h"
#include "kc/update/UpdateService.h"
#include "kc/version.h"
#include "ui/dialogs/ThemedMessageBox.h"
#include "ui/widgets/NotificationBar.h"

#include <QApplication>
#include <QDebug>
#include <QMessageBox>
#include <QProgressDialog>

namespace kc::ui {
namespace {

kc::update::UpdateService* makeService()
{
    auto* service = new kc::update::UpdateService(qApp);
    service->setBaseUrl(kc::ClientConfig::ServerUrl());
    service->setCurrentVersion(QString::fromLatin1(kc::kVersionString));
    return service;
}

void startDownload(QWidget* parent, const kc::update::UpdateCheckResult& info)
{
    auto* service = makeService();

    // ── 进度窗（2026-11-17 用户要求：点击升级后要弹进度框）─────────────────
    // 强制更新流里再加一道 UI 反馈：下了多少、剩多少、百分之多少一目了然。
    // 便携版 / 安装版共用这个框，完成后自动消失，不挡"自动退出"。
    const QString ver = info.latestVersion.isEmpty()
                            ? QStringLiteral("新版本")
                            : QStringLiteral("v") + info.latestVersion;
    auto* progressDialog = new QProgressDialog(
        QStringLiteral("正在下载 %1 …").arg(ver),
        QString(), 0, 100, parent);
    progressDialog->setWindowTitle(QStringLiteral("正在升级"));
    progressDialog->setCancelButton(nullptr);
    progressDialog->setMinimumDuration(0);
    progressDialog->setAutoClose(false);
    progressDialog->setAutoReset(false);
    progressDialog->setModal(true);
    progressDialog->setValue(0);
    progressDialog->show();

    service->downloadAndVerify(
        info,
        [progressDialog, ver](qint64 received, qint64 total) {
            if (total > 0) {
                const int percent = static_cast<int>((received * 100) / total);
                progressDialog->setValue(percent);
                const double recvMB = received / (1024.0 * 1024.0);
                const double totalMB = total / (1024.0 * 1024.0);
                progressDialog->setLabelText(
                    QStringLiteral("正在下载 %1 …\n%2 / %3 MB（%4%）")
                        .arg(ver)
                        .arg(recvMB, 0, 'f', 1)
                        .arg(totalMB, 0, 'f', 1)
                        .arg(percent));
            } else {
                const double recvMB = received / (1024.0 * 1024.0);
                progressDialog->setLabelText(
                    QStringLiteral("正在下载 %1 …\n已接收 %2 MB").arg(ver).arg(recvMB, 0, 'f', 1));
            }
        },
        [parent, info, service, progressDialog](bool ok, const QString& savedPath, const QString& error) {
            progressDialog->close();
            progressDialog->deleteLater();
            service->deleteLater();
            if (!ok) {
                ThemedMessageBox::critical(
                    parent, QStringLiteral("升级失败"),
                    error.isEmpty() ? QStringLiteral("下载或校验失败，请稍后重试。") : error);
                return;
            }
            QString applyError;
            // 安装版：跑静默安装包（含资源/卸载项一起更）；便携版：exe 替换后重启。
            const bool applied = info.isInstallerEdition
                ? kc::update::UpdateService::applyUpdateViaSetup(savedPath, &applyError)
                : kc::update::UpdateService::applyUpdate(savedPath, &applyError);
            if (!applied) {
                ThemedMessageBox::critical(
                    parent, QStringLiteral("升级失败"),
                    applyError.isEmpty()
                        ? QStringLiteral("无法启动安装程序，请到官网手动下载安装包。")
                        : applyError);
                return;
            }
            // 便携版：替换脚本接手替换；安装版：安装器等本进程退出后覆盖文件。
            QCoreApplication::quit();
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
            startDownload(parent, info);
        } else if (info.forceUpdate) {
            // 强制闸门：不退出就等于没开闸。
            QCoreApplication::quit();
        }
    });
}

} // namespace kc::ui
