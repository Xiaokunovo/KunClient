#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  XiaomiFastbootPage — 小米线刷（类 MiFlash）
//
//  移植自 v1.x C# 客户端 XiaomiFastbootPage.{xaml,xaml.cs}。
//  C# 原页核心流程：
//   · 选 ROM：解压后的线刷包目录（根目录含 flash_all.bat + images），或直接选
//     官方 .tgz（自动 extractTarGz 解压到同目录，解压后处理「带一层根目录」的包）；
//   · DetectRom：按目录里**实际存在**的 flash_all*.bat 动态发现可选脚本
//     （全部清除 / 保留用户数据 / 保留所有数据 / 全部清除并回锁 ...），
//     页面用勾选项「回锁」「保数据」挑对应脚本（pickXiaomiFlashScript），
//     没勾就用全刷；包里没有的档位不摆出来、勾不上；同时统计 images 镜像数；
//   · 「清除检测代码」勾选项（默认勾选）：开始刷写 → 确认 → 确保平台工具 →
//     fastboot devices 在位 → 读取所选官方脚本并**自动清除检测 / 校验代码**
//     （机型 getvar、防回滚、crclist / sparsecrclist 校验写、`|| ... exit /B 1`
//     失败中止全部去掉），只保留刷写命令（flash / erase）+ set_active 切换槽位
//     + reboot 自动重启（回锁脚本的 flashing lock / oem lock 也保留）→
//     生成临时净化脚本流式执行；取消勾选则按官方脚本原样执行，不做清洗。
//     输出逐行进日志；行内出现 FAILED 判失败；"Finished. Total time" 计一步推进进度；
//     Sending/Writing 'xxx' 更新当前阶段读数。
//   · 停止：原子取消标志 → executeScriptStreaming 终止子进程。
//  WPF 的 MembershipService 扣额度 / DeviceStateHub 广播不移植。
//
//  脚本执行走 QThreadPool（同步阻塞实现），日志经 LogView 线程安全 append* 直写，
//  控件更新过 runOnUi。忙碌闸门 + 停止。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/tools/XiaomiFlashScript.h"
#include "ui/pages/BasePage.h"

#include <QAtomicInt>
#include <QPointer>
#include <QString>
#include <QStringList>
#include <QVector>

class QCheckBox;
class QLabel;
class QLineEdit;
class QProgressBar;
class QPushButton;

namespace kc::ui {

class NotificationBar;

class XiaomiFastbootPage : public BasePage {
    Q_OBJECT

public:
    explicit XiaomiFastbootPage(QWidget* parent = nullptr);

    void onActivated() override;

    /// 页头已按用户反馈整体删除（MainShell::refreshPageHeader 为空实现），
    /// 主操作「开始刷写」归位回刷写卡动作行（buildUi）。此处保留空实现维持
    /// BasePage 契约，勿复生页头挂点 —— 再开一个创建「开始刷写」的地方就会两处并存。
    void contributeHeaderActions(QHBoxLayout* actions) override;

private:
    void buildUi();
    void detectRom();
    void refreshScriptOptions();
    void updateScriptHint();
    const kc::tools::XiaomiFlashScriptInfo* currentScript() const;
    void browseFolder();
    void browseTgz();
    void detectDevice();
    void startFlash();
    void stopFlash();
    void setBusy(bool busy);
    void setProgress(int percent);
    void setStage(const QString& text);

    // ── 线程池执行体（阻塞实现，禁止在 UI 线程调用）────────────────────────
    void detectDeviceCore(qint64 startedMs);
    void flashCore(const QString& scriptPath, const QString& scriptTitle,
                   const QString& romDir, bool sanitizeScript);

    NotificationBar* m_notify = nullptr;
    QLineEdit* m_romPathEdit = nullptr;
    QLabel* m_romInfoLabel = nullptr;
    QLabel* m_deviceInfoLabel = nullptr;
    QCheckBox* m_relockCheck = nullptr;     // 回锁：用 flash_all_lock*.bat
    QCheckBox* m_keepDataCheck = nullptr;   // 保数据：用 flash_all_except_data_storage.bat
    QCheckBox* m_sanitizeCheck = nullptr;   // 清除检测代码（取消则原样执行官方脚本）
    QLabel* m_scriptDescLabel = nullptr;    // 当前勾选项实际会用到的脚本与说明
    QProgressBar* m_progress = nullptr;
    QLabel* m_pctLabel = nullptr;
    QLabel* m_stageLabel = nullptr;

    /// 开始刷写（主操作，刷写卡动作行 · Primary）。页头删除后归位于此；
    /// 由 setBusy 直接管 m_startButton，不进 m_busyButtons。
    QPointer<QPushButton> m_startButton;
    QPushButton* m_stopButton = nullptr;
    QPushButton* m_browseFolderButton = nullptr;
    QPushButton* m_browseTgzButton = nullptr;
    QPushButton* m_rescanButton = nullptr;
    QPushButton* m_detectButton = nullptr;
    /// 忙碌时要禁用的按钮。
    QVector<QPushButton*> m_busyButtons;

    QVector<kc::tools::XiaomiFlashScriptInfo> m_scripts;  // detectRom 扫到的可选脚本
    QString m_romDir;
    QAtomicInt m_busy{0};
    QAtomicInt m_cancel{0};
};

} // namespace kc::ui
