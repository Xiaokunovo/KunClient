#pragma once

#include "ui/pages/BasePage.h"

#include <QVector>

class QHBoxLayout;
class QCheckBox;
class QColor;
class QComboBox;
class QFrame;
class QLabel;
class QPushButton;
class QResizeEvent;
class QSpinBox;
class QTimer;

namespace kc::ui {
class NotificationBar;

class SettingsPage : public BasePage {
    Q_OBJECT

public:
    explicit SettingsPage(QWidget* parent = nullptr);
    void onActivated() override;

    /// 打开登录窗（可选入口）。启动不再强制登录，云端功能需要账号时从这里登录。
    /// public：订阅页 / 订阅引导弹窗点「登录」时由 MainShell 转调，复用同一套
    /// LoginDialog 接线（密码 / 密钥 / 邮箱 + 申诉 + 验证码倒计时），不再复制一份。
    void openLoginDialog();

private:
    void buildUi();
    QFrame* makeCard(const QString& title);
    void loadFromSettings();
    void persist();
    void applyAndSave();
    void applyAccentColor(const QColor& c);
    void syncAccentChips();
    /// 「界面字体」：从本地选一个字体文件（.ttf/.otf/.ttc）并立即全应用生效。
    void pickFontFile();
    /// 「恢复默认」：清空已选字体，回到系统默认并立即生效。
    void clearFontFile();
    /// 回显已存字体（启动时 + 选择/恢复后刷新标签与 tooltip）。
    void syncFontValueLabel();
    void refreshAccountRow();
    /// 账号卡里的「订阅状态」行：状态文案 + 配色全部来自 SubscriptionService。
    void refreshSubscriptionRow();
    /// 「诊断与日志」：环境检测上报开关（显式同意）。默认关。
    QCheckBox* m_envCheck = nullptr;

private:
    NotificationBar* m_notify = nullptr;
    QTimer* m_liveTimer = nullptr;
    bool m_loading = false;

    // 第二轮版式：设置卡的两列容器（宽窗左右两列 / 窄窗上下堆叠，见 resizeEvent）。
    QHBoxLayout* m_cols = nullptr;

    QVector<QPushButton*> m_accentChips;
    /// 界面字体当前值的显示标签（设置页「界面字体」行，跟随设置读写）。
    QLabel* m_fontValueLabel = nullptr;

    // 刷机引擎
    QComboBox* m_engineBaud = nullptr;
    QSpinBox* m_engineThreads = nullptr;
    QCheckBox* m_engineCompat = nullptr;
    QCheckBox* m_preFlashBackup = nullptr;
    // 彩蛋（2026-11-14）
    QCheckBox* m_flashCelebration = nullptr;
    QCheckBox* m_petEnabled = nullptr;
    // EDL 通信/校验（2026-11-08 接线：此前只能改 settings.json）
    QComboBox* m_edlPostVerify = nullptr;
    QSpinBox* m_edlEraseWait = nullptr;

    // 账号
    QLabel* m_accountName = nullptr;
    QLabel* m_subState = nullptr;      ///< 订阅状态（订阅中 / 试用中 / 已过期 / 未订阅 / 未登录）
    QPushButton* m_manageSub = nullptr; ///< 「管理订阅」→ MainShell::openSubscriptionDialog()
    QPushButton* m_loginButton = nullptr;
    QPushButton* m_logoutButton = nullptr;
    // 法务
    QLabel* m_legalState = nullptr;

protected:
    /// 第二轮版式：设置卡两列网格的窄窗自适应（窄于 kStackWidth 翻成单列堆叠）。
    void resizeEvent(QResizeEvent* event) override;
};

} // namespace kc::ui
