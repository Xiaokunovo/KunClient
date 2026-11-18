#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  DeviceHomePage — 设备主页（设备总览）
//
//  移植自 v1.x C# 客户端 DeviceHomePage.{xaml,xaml.cs}（2026-10-11
//  补齐 P2 缺口：21 项设备读数 + 快捷操作区）。
//   · 模式检测（ADB / Fastboot / EDL9008 / 未连接）并显示；
//   · 设备信息读数（ADB：版本/品牌/产品/代号/平台/内核/补丁/基带/内存/密度/
//     槽位/A-B/电池温度/存储/Root/引导/USB调试；型号 / Android 版本 / 电量 /
//     分辨率由顶部四块读数砖展示）—— 2026-10-16 由 QTableWidget 改为**键值网格**，
//     2026-11-18 起只显示有值的项、空值不占位（未连接时整块隐藏），卡内滚动；
//   · 快捷操作：**模式自适配**的一组按钮（2026-10-12 用户口径「做成几个按钮
//     支持 adb fastboot，现在有的太杂了」）—— 原来 ADB 快捷 ×5 / Fastboot 快捷 ×5
//     / 系统快捷 ×4 三行，重启系统 / 重启Recovery / 重启Bootloader 各写两遍，
//     用户还得自己判断该点哪一行。现在一份按钮按当前模式自动下发 adb 或 fastboot
//     （DeviceOp → runDeviceOp）；仅 Fastboot 存在的解锁 BL / 引导状态会明确挡回。
//   · 免BL进EDL（adb reboot edl / fastboot oem edl + reboot edl，对齐 C#
//     BtnEnterEdl_Click：不实现读 token 免解 BL）；设备管理器（devmgmt.msc）；
//     命令行跳转（navigationRequested("CommandConsole")）；
//   · 自动刷新常驻（5s 一轮，进页即开、退页即停，无开关按钮）；UsbDeviceNotifier 插拔去抖重探。
//
//  版式（2026-11-16 重做：左设备面板 + 右操作栈，一屏优先）：
//   · 左列「本机设备」大面板（Stretch 5）：大圆形手机字形随模式着色 + 模式大字 +
//     连接药丸 + 提示行；型号 / Android 版本 / 电量 / 分辨率四块读数砖（2×2）；
//     下方只读读数（17 项 / 有值才显示，未连接时整块隐藏，三列网格，卡内滚动）；
//   · 右列（Stretch 7）自上而下：快捷操作（6 瓦片 + Fastboot 专用一行）→
//     就绪检查（横向双轨，单行高度）→ 最近刷机（表）→ 执行日志（默认折叠，
//     点「展开」再看；输出仍在，只是不占一屏）；
//   · 次要入口收进左面板标题行的「更多」菜单：命令行 › / 体检报告 / 设备管理器；
//     解锁 BL / 查看引导状态下移到快捷操作卡底部「Fastboot 专用」行。
//
//  检测与快捷操作在线程池上执行（adb/fastboot 同步阻塞），结果通过 runOnUi 回
//  UI 线程。日志区与其它页一致（LogView 线程安全 append*）。
// ─────────────────────────────────────────────────────────────────────────────

#include "ui/pages/BasePage.h"

#include "kc/devices/UsbStateStickiness.h"

#include <QHash>
#include <QPointer>
#include <QStringList>

class QBoxLayout;
class QLabel;
class QPushButton;
class QStackedWidget;
class QTableWidget;
class QTimer;

namespace kc {
class DeviceWatcher;
}

namespace kc::ui {

class NotificationBar;
class StatusPill;
class StatTile;
class EmptyState;

class DeviceHomePage : public BasePage {
    Q_OBJECT

public:
signals:
    /// 请求外壳跳转 —— 「命令行 ›」发 navigationRequested("CommandConsole")。
    void navigationRequested(const QString& key);

public:
    explicit DeviceHomePage(QWidget* parent = nullptr);
    ~DeviceHomePage() override;

    void onActivated() override;
    void onDeactivated() override;

    /// 页头已按用户反馈整体删除（MainShell::refreshPageHeader 为空实现），
    /// 「命令行 ›」归位回 Hero 卡动作区（buildUi）。此处保留空实现维持契约。
    void contributeHeaderActions(QHBoxLayout* actions) override;

private:
    enum class Mode { None, Adb, Recovery, Fastboot, Edl };

    /// 模式无关的设备动作：同一个按钮，ADB 走 adb、Fastboot 走 fastboot。
    enum class DeviceOp {
        Reboot,
        RebootRecovery,
        RebootBootloader,
        RebootEdl,
        RebootFastbootD,
        UnlockBl,      // 仅 Fastboot
        BootState,     // 仅 Fastboot
        EnterEdl,      // 复用 enterEdl()，含 fastboot oem edl 两段式
    };

    void buildUi();
    /// 设备读数区（2026-10-16：QTableWidget → 键值网格；2026-11-16：铺进左面板
    /// 下半部分，不再单独成卡；2026-11-18：只显示有值的项）。返回读数容器控件。
    QWidget* buildInfoSection();
    /// 把「有值」的读数重新排进三列网格；全空时连同分隔线一起隐藏。
    void relayoutInfo();
    /// 就绪检查：平台工具 / scrcpy（后台线程探测，回 UI 线程着色）。
    void refreshReadinessAsync();
    void applyReadiness(bool toolsOk, bool scrcpyOk, const QString& toolsHint);
    /// 下载资源包：platform-tools + scrcpy 缺什么下什么（worker 线程，
    /// kc::tools::ensureResourcePack），完成后自动复查就绪。
    void downloadResourcePackAsync();
    /// 最近刷机：FlashHistory 前 5 条（空表显示 EmptyState）。
    void refreshHistory();
    void refreshAsync();                      // 触发一轮检测（带去抖闸门）
    void detect();                            // 线程池执行体
    void applyInfo(const QHash<QString, QString>& values);   // UI 线程：回填读数
    void applyMode(Mode mode);                // UI 线程：更新模式显示
    void clearInfo();
    void setModeLabel(Mode mode);

    // 快捷操作（线程池执行 adb/fastboot；UI 线程只做日志三明治的起头）
    void runAdbReboot(const QString& args);
    void runFastbootOp(const QString& args);
    /// 单一入口：按当前模式把设备动作分派给 adb 或 fastboot。
    void runDeviceOp(DeviceOp op);
    /// fastboot getvar unlocked → 日志里给出「已解锁 / 已锁定」结论。
    void queryBootState();
    void enterEdl();
    void openDeviceManager();
    void runShellAsync(const QString& program, const QStringList& args,
                       const QString& section, const QString& doneHint);

    Mode m_mode = Mode::None;
    bool m_detectRunning = false;
    bool m_detectPending = false;
    /// 连接状态粘滞：探测抖动时不让标签来回闪（模式切换立即采纳）。
    kc::UsbStateStickiness m_stickiness;
    /// 最近一次「抢 adb 服务（5037）」的结论。未连接时顶到提示行 ——
    /// 「5037 被别的 adb 占着」和「线没插好」在界面上长得一模一样，必须区分开。
    /// 设备一连上就清空，避免过时信息一直挂着。
    QString m_adbHint;

    NotificationBar* m_notify = nullptr;
    QLabel* m_modeLabel = nullptr;
    QLabel* m_hintLabel = nullptr;
    /// 大圆形手机字形（设备面板视觉锚点；tone 跟随模式，setModeLabel/applyMode 着色）。
    QLabel* m_glyph = nullptr;
    /// 连接态药丸（已连接 / 未连接 / 检测中）。
    StatusPill* m_connPill = nullptr;
    /// hero 横幅：Bootloader 解锁状态药丸（仅已知才显示）。
    StatusPill* m_unlockPill = nullptr;
    /// 读数砖：型号 / Android 版本 / 电量 / 分辨率（2×2）。
    StatTile* m_modelTile = nullptr;
    StatTile* m_androidTile = nullptr;
    StatTile* m_batteryTile = nullptr;
    StatTile* m_resolutionTile = nullptr;
    /// 快捷操作卡头部动作区里的通道提示（applyMode 里刷新）。
    QLabel* m_modeNote = nullptr;
    QBoxLayout* m_infoGrid = nullptr;
    /// 读数区容器（QScrollArea）：没设备 / 无值时整块隐藏。
    QWidget* m_infoSection = nullptr;
    /// 读数区隐藏时显示的「连接设备后显示详细读数」占位。
    QLabel* m_infoEmptyHint = nullptr;
    /// key → 读数单元格（隐藏空值、重排网格时要挪动它，不只藏 value 标签）。
    QHash<QString, QWidget*> m_infoCells;

    // ── 就绪检查 ──────────────────────────────────────────────────────────
    QPushButton* m_readinessButton = nullptr;
    QPushButton* m_downloadPackButton = nullptr;
    StatusPill* m_toolsPill = nullptr;
    StatusPill* m_scrcpyPill = nullptr;
    QLabel* m_toolsHint = nullptr;
    QLabel* m_scrcpyHint = nullptr;
    bool m_readinessRunning = false;
    bool m_packRunning = false;

    // ── 最近刷机 ──────────────────────────────────────────────────────────
    QStackedWidget* m_historyStack = nullptr;
    QTableWidget* m_historyTable = nullptr;
    EmptyState* m_historyEmpty = nullptr;

    QTimer* m_usbDebounce = nullptr;
    QTimer* m_autoRefresh = nullptr;

    DeviceWatcher* m_watcher = nullptr;

    // 读数区：key → 值标签（applyInfo / clearInfo 统一走这张表）。
    QStringList m_infoKeys;                   // 固定 17 项，决定网格填充顺序
    QHash<QString, QLabel*> m_infoValues;
    /// 最近一轮原始读数（未省略号截断），「体检报告」直接用它。
    QHash<QString, QString> m_lastInfo;
};

} // namespace kc::ui
