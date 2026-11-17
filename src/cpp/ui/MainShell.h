#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  MainShell — KunClient 主外壳（产品风重设计，2026-11）
//
//  布局（自上而下三层）：
//    · 顶栏 52px：品牌 + 页面路径（面包屑）+ 居中设备胶囊 + 主题切换
//    · 主体：左侧 240px 导航（可折叠到 64px）+ 内容区（页面头 + 页面栈）
//    · 状态栏：三组读数（设备 / 任务 / 传输），忙时才出进度行
//
//  对外契约（页面 / 探针 / 测试依赖，一个都不能少）：
//    navigateTo(key), showConsole(), setActiveTab(tab,navigate),
//    registerPages()/addPage() 的全部 page key,
//    ShellStatus 中枢 (ui/ShellStatus.h),
//    BasePage::setShellStatus 链路,
//    MainShell::instance(),
//    Q_INVOKABLE applyTheme(bool)（设置页用 QMetaObject 按名字调用），
//    以及旧 iOS 组件留下的一组兼容桩（签名保留，内部不再驱动已删的 UI）。
// ─────────────────────────────────────────────────────────────────────────────

#include <QHash>
#include <QImage>
#include <QMainWindow>
#include <QPointer>
#include <QVector>

class QButtonGroup;
class QEvent;
class QFrame;
class QHBoxLayout;
class QLabel;
class QPushButton;
class QScrollArea;
class QStackedWidget;
class QTimer;
class QToolButton;
class QVBoxLayout;

namespace kc::ui {

class BasePage;
class NotificationBar;
class SettingsPage;
class StatusPill;
class ToolProgressBar;
class BatchFlashPage;

class MainShell : public QMainWindow {
    Q_OBJECT

public:
    explicit MainShell(QWidget* parent = nullptr);
    ~MainShell() override;

    void navigateTo(const QString& key);
    Q_INVOKABLE void setActiveTab(const QString& tab, bool navigate = true);
    Q_INVOKABLE void showConsole();

    // ── 兼容桩（旧 iOS 组件已移除，签名保留以免外部调用编译失败） ──────────
    Q_INVOKABLE void reloadBackground() {}
    Q_INVOKABLE void openControlCenter() { showConsole(); }
    Q_INVOKABLE void applyIslandSettings() {}
    Q_INVOKABLE void applyIosFeatures() {}
    Q_INVOKABLE void enterStandby() {}
    Q_INVOKABLE void leaveStandby() {}
    Q_INVOKABLE void setFocusFlashMode(bool on);
    bool focusFlashMode() const { return m_focusFlash; }
    Q_INVOKABLE void previewSwipe(qreal /*progress*/) {}
    QImage backdropForWidget(QWidget* /*w*/) const { return {}; }

    static MainShell* instance() { return s_instance; }

private:
    struct PageEntry {
        QString key;
        QString title;
        QString subtitle;   ///< 页面头副标题（一句话说明这页干什么）
        QString group;      ///< overview / flash / device / tools / system
        BasePage* page = nullptr;
        bool hidden = false;
    };

public:
    /// 必须 Q_INVOKABLE：设置页用 QMetaObject::invokeMethod(sh, "applyTheme", ...)
    /// 按名字调用 —— 没有它运行时找不到这个方法（静默失效）。
    /// 语义：用户主动切换（落盘）。
    Q_INVOKABLE void applyTheme(bool dark);

    /// 打开命令面板（Ctrl+K）。供工具栏按钮 / 快捷键共用。
    Q_INVOKABLE void openCommandPalette();

    /// 探针/自动化：以**非模态**方式建窗并返回（exec() 会阻塞事件循环，
    /// 无头 dump 拿不到控制权）。调用方负责 show()/deleteLater()。
    QWidget* createSubscriptionDialogForProbe();

    /// 刷新品牌签名（窗口标题 + 顶栏品牌旁）：KunClient by小坤ovo [· 签名]。
    /// 登录成功 / 退出登录 / 启动恢复后调用 —— 签名来自登录响应（AuthSession）。
    void refreshBrandSignature();

protected:
    /// 顶栏订阅胶囊的点击（QFrame 没有 clicked 信号，走 eventFilter）。
    bool eventFilter(QObject* watched, QEvent* event) override;

private:
    void buildUi();
    /// 真正的套主题实现。persist=false 用于构造期与探针路径（不写 QSettings）。
    void applyThemeInternal(bool dark, bool persist);
    QWidget* buildTopBar();
    QWidget* buildNavPane();
    QWidget* buildStatusBar();
    void registerPages();
    void addPage(const QString& key, const QString& title, const QString& group,
                 BasePage* page, bool hidden = false, const QString& subtitle = QString());
    void showPage(int pageIndex);
    void addNavSection(QVBoxLayout* lay, const QString& label);
    QToolButton* addNavItem(QVBoxLayout* lay, const QString& key,
                            const QString& title, int pageIndex);
    void refreshNavIcons();
    void refreshFocusFilter();
    void syncShellStatus();
    /// 按当前页重建页面头（标题 / 副标题 / 动作区）。
    void refreshPageHeader();
    /// 侧栏折叠（240 ↔ 64）。
    void setNavCollapsed(bool collapsed);
    /// 面包屑：分组名 / 页面名。
    void refreshBreadcrumb();
    QString groupDisplayName(const QString& group) const;

    // ── 订阅中心（2026-11）──────────────────────────────────────────────────
    /// 顶栏订阅胶囊：按 SubscriptionService 的权益快照更新文案与配色。
    void refreshSubChip();
    /// 250ms 轮询 SubscriptionGate::takeBlockedNotice()，把最新一条被拦记录排队。
    void pollBlockedNotices();
    /// 2 秒防抖后弹订阅引导窗（未登录先走登录框）。
    void showUpsell();
    /// 复用设置页那套 LoginDialog 接线（三页签 + 申诉 + 验证码倒计时）。
    void openLoginFlow();
    /// 订阅操作窗：右下角读数点开后的「续费 / 兑换 / 试用 / 订单」。
    /// Q_INVOKABLE：设置页「管理订阅」按名字调用（不引 MainShell 头也能用）。
    Q_INVOKABLE void openSubscriptionDialog();

    QStackedWidget* m_stack = nullptr;
    QWidget* m_navPane = nullptr;
    QFrame* m_statusBar = nullptr;
    QScrollArea* m_navScroll = nullptr;
    QWidget* m_navBody = nullptr;
    QButtonGroup* m_navGroup = nullptr;

    // ── 顶栏 ────────────────────────────────────────────────────────────────
    QFrame* m_topBar = nullptr;
    QLabel* m_breadcrumb = nullptr;
    QLabel* m_brandName = nullptr;
    QLabel* m_brandVersion = nullptr;
    QLabel* m_brandSignature = nullptr;   ///< 控制台个性签名（无签名隐藏；见 refreshBrandSignature）
    QFrame* m_deviceChip = nullptr;
    QLabel* m_chipMode = nullptr;
    QLabel* m_chipId = nullptr;
    StatusPill* m_chipState = nullptr;
    QPushButton* m_themeToggle = nullptr;
    QPushButton* m_paletteButton = nullptr;
    QPushButton* m_navCollapseBtn = nullptr;

    // ── 状态栏右下角「订阅剩余时间」─────────────────────────────────────────
    //  2026-11 用户要求：订阅页删掉，剩余时间常驻右下角并实时更新。
    //  因此这里不再是「点开订阅中心」的入口胶囊，而是一块纯读数（点它仍然可以
    //  打开订阅操作窗，见 eventFilter —— 入口不能真的只读，否则没法续费）。
    QFrame* m_subChip = nullptr;
    QLabel* m_subChipText = nullptr;
    StatusPill* m_subChipState = nullptr;
    /// 每秒刷新剩余时间（天/时/分），跨过到期点自动切成「已过期」。
    QTimer* m_subTick = nullptr;

    // ── 订阅闸门轮询 / 引导弹窗 ─────────────────────────────────────────────
    QTimer* m_blockedPoll = nullptr;
    QTimer* m_upsellDebounce = nullptr;
    bool m_upsellPending = false;   ///< 已排队、等 2 秒防抖
    bool m_upsellActive = false;    ///< 引导窗正在显示（避免叠加弹窗）
    QString m_upsellModule;
    QString m_upsellReason;
    bool m_upsellLoggedOut = false;
    bool m_upsellWantsUpgrade = false;
    bool m_upsellWantsLogin = false;

    // ── 页面头 ──────────────────────────────────────────────────────────────
    // （已按用户要求整体删除；contributeHeaderActions 仍保留为恢复挂点）

    // ── 状态栏 ──────────────────────────────────────────────────────────────
    QLabel* m_statusDevice = nullptr;
    QLabel* m_statusMode = nullptr;
    QLabel* m_statusTask = nullptr;
    QLabel* m_statusPartition = nullptr;
    QLabel* m_statusSpeed = nullptr;
    QLabel* m_statusTotal = nullptr;
    QLabel* m_statusPercent = nullptr;
    QLabel* m_statusProtocol = nullptr;
    QLabel* m_statusLink = nullptr;
    ToolProgressBar* m_barTotal = nullptr;
    ToolProgressBar* m_barPart = nullptr;
    QFrame* m_progressRow = nullptr;

    QVector<PageEntry> m_pages;
    QHash<QString, QPointer<QToolButton>> m_navButtons;
    QHash<QString, QString> m_navGroupLabels;   ///< 导航分组标题（用于折叠时清空）
    class PetWidget* m_pet = nullptr;           ///< 状态栏宠物「阿鲲」（2026-11-14）
    bool m_darkTheme = false;
    bool m_focusFlash = false;
    bool m_navCollapsed = false;

    BatchFlashPage* m_batchFlashPage = nullptr;
    /// 软更新提示条（2026-11-17）：启动时若发现新版本则从状态栏上方滑出，不阻断操作。
    kc::ui::NotificationBar* m_softUpdateBar = nullptr;
    /// 设置页指针：订阅页 / 订阅引导的「登录」按钮复用它那套 LoginDialog 接线。
    SettingsPage* m_settingsPage = nullptr;

    static MainShell* s_instance;
};

} // namespace kc::ui