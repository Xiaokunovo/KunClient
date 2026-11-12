#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  LoginDialog —— 登录窗口（2026-11-08 起改为「设置页里的可选入口」）
//
//  2.0.6「停更离线版」把登录整块删掉了（当时服务器要关停）。2.2.0 服务器恢复后
//  登录曾作为**启动必经**闸门恢复；2026-11-08 按用户要求改为：
//    · 启动不再强制登录（main.cpp 不弹本窗，刷机/工具等离线功能直接用）；
//    · 需要在设置页里用云端功能（云端更新 / 云端驱动等）时，点「登录」再弹本窗；
//    · 「注册」页签已彻底移除（服务端注册通道关闭，留着只会让人点了报错）；
//    · 保留的三页签：密码登录 / 密钥登录 / 邮箱验证码登录，全部真实可用。
//
//  ── 界面来源 ──────────────────────────────────────────────────────────────
//  结构与文案逐条对齐 C# 原版 tests/src/KunClient.App/Dialogs/LoginDialog.xaml：
//  品牌头 → 标题/副标题 → 下划线页签（密码 / 密钥 / 邮箱）→ 状态横幅 →
//  表单 → 记住登录状态 → 主按钮 → 页脚（版本 · 署名 · 时钟）。
//  与 C# 版的两处差异，都是为本项目现状做的取舍：
//    · 服务器地址设置从 C# 的托盘菜单挪到卡片底部一行（本版没有托盘菜单）；
//    · 「下次自动登录」是本项目新加的复选（C# 只有「记住登录状态」）。
//
//  ── 🔴 本类**不发任何网络请求** ────────────────────────────────────────────
//  AuthSession / 各 API 客户端由别的模块负责（并行开发，头文件可能还没生成）。
//  这里只做三件事：
//    1. 校验输入（空值 / 用户名规则 / 两次密码 / 法务勾选）——即时反馈，不是门槛；
//    2. 用信号把「用户想干什么」抛给宿主：loginRequested / keyLoginRequested / …；
//    3. 进入「登录中」状态并等宿主回话：reportLoginSuccess() / reportLoginFailure()。
//  这样单测可以只建窗、只点按钮，不需要任何服务端。
//
//  ── 🔴 复用复位 ────────────────────────────────────────────────────────────
//  AnimatedDialog::showEvent 里做了「停旧动画 / m_inPlayed=false / m_closing=false /
//  windowOpacity=1」。**重写 showEvent 必须先调基类**，否则第二次打开整窗全透明
//  （项目踩过的坑，见 AnimatedDialog.cpp 的注释）。本类的 showEvent 还会顺手把
//  状态横幅、忙碌态、倒计时复位，避免上次的残留带到下一次。
// ─────────────────────────────────────────────────────────────────────────────

#include "ui/dialogs/AnimatedDialog.h"

#include <QString>

class QButtonGroup;
class QCheckBox;
class QFrame;
class QKeyEvent;
class QLabel;
class QLineEdit;
class QMouseEvent;
class QPushButton;
class QScrollArea;
class QTimer;
class QVBoxLayout;
class QWidget;

namespace kc::ui {

class LoginDialog : public AnimatedDialog
{
    Q_OBJECT

public:
    /// 三个页签。数值就是 QButtonGroup 的 id，别随便改顺序。
    enum class Mode { Password = 0, Key = 1, Email = 2 };
    Q_ENUM(Mode)

    explicit LoginDialog(QWidget* parent = nullptr);
    ~LoginDialog() override;

    Mode mode() const { return m_mode; }
    /// 切页签（与用户点页签同一条路径，含标题 / 按钮 / 高度联动）。
    void setMode(Mode mode);

    /// 当前用户名输入框的内容（去掉首尾空白）。
    QString username() const;
    /// 「记住登录状态」是否勾选 —— 宿主据此决定要不要把 token 落盘。
    bool rememberChecked() const;
    /// 「下次自动登录」是否勾选（仅在记住登录状态勾选时才有意义）。
    bool autoLoginChecked() const;

    /// 法务条款版本（与 DisclaimerDialog::LegalVersion 同源）。注册页已移除，
    /// 这个访问器保留给「客户端版本 / 法务口径需要同一真源」的旧调用点。
    static int legalVersion();

    // ── 宿主回话（AuthSession 的登录结果从这里灌回来）──────────────────────
    /// 登录成功：退出忙碌态 → 落 UI 偏好 → 发 loggedIn → accept()。
    /// 设置页用 exec() == Accepted 判断是否刷新账号行。
    void reportLoginSuccess(const QString& username);
    /// 登录失败：退出忙碌态 + 内联红字（**不弹 QMessageBox**，见类注释）。
    void reportLoginFailure(const QString& message);
    /// 账号被封（服务端 code = BANNED）：红字说明 + 发 appealRequested，
    /// 由宿主决定要不要弹申诉窗（本类不依赖 AppealDialog，避免循环依赖）。
    void reportAccountBanned(const QString& message);
    /// 「发送验证码」失败：撤掉倒计时、恢复按钮、显示原因。
    /// （成功不必回报 —— 点按钮的那一刻倒计时就起来了，省一次无谓的往返。）
    void reportCodeSendFailed(const QString& message);

public slots:
    /// 内联错误 / 提示。state 属性驱动配色（QSS #loginStatus[state="error"|"ok"]）。
    void showError(const QString& message);
    void showInfo(const QString& message);
    void clearStatus();
    /// 忙碌态：所有输入 + 页签 + 主按钮禁用，主按钮文案变「正在登录…」。
    /// 🔴 关闭按钮**不禁用** —— 请求卡住时用户必须能退出。
    void setBusy(bool busy);

signals:
    /// 密码登录提交。remember = 「记住登录状态」勾选态（宿主据此决定是否落盘 token）。
    void loginRequested(const QString& username, const QString& password, bool remember);
    /// 登录成功（宿主调 reportLoginSuccess 之后发）。
    void loggedIn(const QString& username);
    void keyLoginRequested(const QString& key, bool remember);
    void emailLoginRequested(const QString& email, const QString& code, bool remember);
    /// 「发送验证码」（邮箱登录页）。本客户端只发登录验证码（type=login）。
    void sendCodeRequested(const QString& email);
    /// 「忘记密码？」—— 本版只给内联提示，信号留给宿主接浏览器 / 网页。
    void forgotPasswordRequested(const QString& username);
    /// 账号被封，宿主可弹申诉窗。
    void appealRequested(const QString& username);
    /// 服务器地址被用户改掉并已写入用户级软配置。
    void serverUrlChanged(const QString& url);

protected:
    void showEvent(QShowEvent* event) override;
    void hideEvent(QHideEvent* event) override;
    void keyPressEvent(QKeyEvent* event) override;
    void mousePressEvent(QMouseEvent* event) override;

private:
    // ── 构建 ──────────────────────────────────────────────────────────────
    void buildUi();
    void buildTitleBar(QVBoxLayout* cardLayout);
    QWidget* buildPasswordPage();
    QWidget* buildKeyPage();
    QWidget* buildEmailPage();
    void buildStatusBanner(QVBoxLayout* cardLayout);
    void buildRememberRow(QVBoxLayout* cardLayout);
    void buildActionAndFooter(QVBoxLayout* cardLayout);
    void buildServerRow(QVBoxLayout* cardLayout);

    // ── 状态机 ────────────────────────────────────────────────────────────
    void applyMode(Mode mode, bool animate);
    void updateActionButton();
    void syncRememberEnabled();
    void submit();
    void focusFirstEmpty();
    QString actionText() const;
    QLineEdit* firstEmptyField() const;

    // ── 布局 / 外观 ───────────────────────────────────────────────────────
    void relayout();
    int formCapHeight() const;
    /// 当前屏幕的可用高度（决定表单区上限与整窗上限）。
    int availableHeight() const;

    // ── 软配置 ────────────────────────────────────────────────────────────
    void refreshServerLabel();
    bool writeServerUrl(const QString& url);

    // ── 偏好 / 时钟 ───────────────────────────────────────────────────────
    void loadUiState();
    void saveUiState();
    void startFooterClock();
    void stopFooterClock();
    void updateFooter();

    // ── 验证码倒计时 ──────────────────────────────────────────────────────
    void startSendCodeCountdown(QPushButton* button, int seconds);
    void stopSendCodeCountdown();
    void tickSendCodeCountdown();

    // ── 控件 ──────────────────────────────────────────────────────────────
    QFrame* m_card = nullptr;
    QLabel* m_title = nullptr;
    QLabel* m_subtitle = nullptr;
    QButtonGroup* m_tabGroup = nullptr;

    /// 状态横幅的「带下边距的壳」：横幅隐藏时连壳一起隐藏，
    /// 那 14px 下边距才不会留下变成一道空缝。
    QWidget* m_statusWrap = nullptr;
    QWidget* m_status = nullptr;
    QLabel* m_statusIcon = nullptr;
    QLabel* m_statusText = nullptr;

    QScrollArea* m_formScroll = nullptr;
    QWidget* m_formHost = nullptr;

    QWidget* m_passwordPage = nullptr;
    QWidget* m_keyPage = nullptr;
    QWidget* m_emailPage = nullptr;

    QLineEdit* m_username = nullptr;
    QLineEdit* m_password = nullptr;
    QPushButton* m_forgot = nullptr;

    QLineEdit* m_key = nullptr;

    QLineEdit* m_email = nullptr;
    QLineEdit* m_code = nullptr;
    QPushButton* m_sendCode = nullptr;

    QWidget* m_rememberRow = nullptr;
    QCheckBox* m_remember = nullptr;
    QCheckBox* m_autoLogin = nullptr;

    QPushButton* m_action = nullptr;
    QLabel* m_footer = nullptr;

    QLabel* m_serverLabel = nullptr;
    QPushButton* m_serverToggle = nullptr;
    QWidget* m_serverEditor = nullptr;
    QLineEdit* m_serverEdit = nullptr;
    QPushButton* m_serverSave = nullptr;
    QPushButton* m_serverReset = nullptr;

    QTimer* m_clock = nullptr;
    /// 忙碌态看门狗：宿主（AuthSession）迟迟不回话时不能把用户锁死在「正在登录…」。
    QTimer* m_busyWatchdog = nullptr;

    /// 验证码倒计时。同一时刻只有一个在跑（两个按钮分属不同页签，同一时间只有一个可见）。
    QTimer* m_codeTimer = nullptr;
    /// 正在倒计时的那个按钮；空 = 没有倒计时。
    QPushButton* m_codeButton = nullptr;
    /// 倒计时的原始文案（结束后还原，别写死「发送验证码」—— 注册页那个也是同款）。
    QString m_codeButtonText;
    int m_codeRemaining = 0;

    Mode m_mode = Mode::Password;
    bool m_busy = false;
    QString m_lastUsername;
};

} // namespace kc::ui
