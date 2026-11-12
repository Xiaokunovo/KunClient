#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  Y700RootPage — Y700 一键免解 Root（移植自 Y700Remote cold v3.2.3）
//
//  页面结构（对齐 docs/root/SPEC-UI.md §1.3 的可移植子集）：
//    · 顶部：标题 + 一句说明 + 风险提示（改引导分区 / 保持电量 / 勿断 USB / 保留日志）；
//    · 卡片① 设备与方案：9008 端口（刷新）、机型、管理器、槽位、「用 root 权限重启」；
//    · 卡片② 内置资源：资源目录、就绪/缺失计数、「校验资源」「打开目录」；
//    · 卡片③ 执行：一键免解 Root（恢复原版时文案切换）/ 安装管理器（本版本仅提示）/
//      取消；阶段文案 + 进度条 + 结果四行（状态 / 写入槽位 / 镜像回读 / 管理器）；
//    · 底部：LogView 详细日志（线程安全，worker 回调直接写）。
//
//  线程模型（RootWorker.h 的约定）：
//    · QThread + RootWorker：点主按钮校验 + ThemedMessageBox 确认（默认按钮 No）后，
//      通过 startRequested() 队列投递 RootRequest；worker 在独立线程阻塞执行；
//    · RootCallbacks 的 log/status/progress 直接绑本页（内部 runOnUi 切回 UI 线程）；
//      confirm 用 QMetaObject::invokeMethod(BlockingQueuedConnection) 阻塞回 UI 线程弹窗；
//    · 切页（onDeactivated）**不**停 worker：刷写/等待启动是不可中断的；
//      页面析构前 quit + wait，取消按钮只置 worker 的取消位（写入开始后无效）。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/root/RootTypes.h"
#include "ui/pages/BasePage.h"

#include <QAtomicInt>
#include <QString>
#include <QStringList>
#include <QVector>

#include <atomic>
#include <memory>

class QCheckBox;
class QComboBox;
class QLabel;
class QProgressBar;
class QPushButton;
class QThread;

namespace kc::root {
class RootWorker;
} // namespace kc::root

namespace kc::ui {

class NotificationBar;
class StatusPill;

class Y700RootPage : public BasePage {
    Q_OBJECT

public:
    explicit Y700RootPage(QWidget* parent = nullptr);
    ~Y700RootPage() override;

    void onActivated() override;
    void onDeactivated() override;

signals:
    /// 投递给 worker 线程（RootWorker::run 的队列连接）。
    void startRequested(const kc::root::RootRequest& request);

private:
    void buildUi();
    /// 分段进度：5 步药丸随 worker 的百分比推进（0=准备，>85=写入校验）。
    void updateStepProgress(int percent);
    void resetStepProgress();

    // ── 控件状态 ──────────────────────────────────────────────────────────
    /// 枚举 Qualcomm 9008 串口（QSerialPortInfo；VID 05C6 + PID 9008 优先）。
    void refreshPorts(bool userInitiated);
    /// 按当前机型重建管理器下拉（五代/无极无 APatch；恢复原版仅四代）。
    void rebuildManagerItems();
    /// 刷新所有控件的启用态与动态文案（唯一权威入口）。
    void refreshPlanUi();
    /// 资源校验（后台线程，结果回 UI 线程）。
    void verifyResourcesAsync(bool userInitiated);
    void applyResourceResult(bool loaded, int entryCount, const QStringList& failures,
                             const QString& root, const QString& error, bool userInitiated);
    void openResourceDir();

    // ── 执行 ──────────────────────────────────────────────────────────────
    void startRoot();
    /// 单独安装/补装管理器：设备已开机 + ADB 授权，不进 9008、不写分区。
    void startInstallManager();
    void cancelRun();
    void ensureWorker();
    void stopWorker();
    void setBusy(bool busy);
    void onWorkerFinished(bool ok, const QString& message, const kc::root::RootResult& result);
    void updateResultCard(bool ok, const QString& message, const kc::root::RootResult& result);
    void setLabelState(QLabel* label, const char* state);

    /// worker 线程调用的阻塞确认（BlockingQueuedConnection → UI 线程弹窗）。
    bool requestConfirm(const QString& detail);

    // ── 当前选择 ──────────────────────────────────────────────────────────
    kc::root::Y700Model currentModel() const;
    kc::root::RootManagerKind currentManager() const;
    kc::root::SlotTarget currentSlot() const;
    bool restoreSelected() const;
    QString confirmText() const;

    NotificationBar* m_notify = nullptr;

    // 卡片① 设备与方案
    QComboBox* m_portCombo = nullptr;
    QPushButton* m_refreshPortsButton = nullptr;
    QComboBox* m_modelCombo = nullptr;
    QComboBox* m_managerCombo = nullptr;
    QComboBox* m_slotCombo = nullptr;
    QCheckBox* m_preferRootCheck = nullptr;
    QLabel* m_planHint = nullptr;

    // 卡片② 内置资源
    QLabel* m_resourcePathLabel = nullptr;
    QLabel* m_resourceStatusLabel = nullptr;
    QPushButton* m_verifyResourcesButton = nullptr;
    QPushButton* m_openResourceDirButton = nullptr;
    QString m_resourceRoot;
    QStringList m_resourceFailures;
    int m_resourceTotal = 0;
    int m_resourceMissing = 0;
    bool m_resourcesChecked = false;
    bool m_resourcesChecking = false;

    // 卡片③ 执行
    QPushButton* m_startButton = nullptr;
    QPushButton* m_installManagerButton = nullptr;
    QPushButton* m_cancelButton = nullptr;
    QLabel* m_phaseLabel = nullptr;
    QProgressBar* m_progressBar = nullptr;
    QLabel* m_percentLabel = nullptr;
    QLabel* m_resultStatus = nullptr;
    QLabel* m_resultSlots = nullptr;
    QLabel* m_resultReadback = nullptr;
    QLabel* m_resultManager = nullptr;
    StatusPill* m_resourcePill = nullptr;
    QVector<StatusPill*> m_stepPills;

    // worker / 线程
    QThread* m_thread = nullptr;
    kc::root::RootWorker* m_worker = nullptr;
    bool m_busy = false;
    bool m_lastRunRestore = false;
    /// 回调里判断「页面还在」——析构先置 false，避免 worker 回调摸已释放的 this。
    std::shared_ptr<std::atomic_bool> m_alive;
};

} // namespace kc::ui
