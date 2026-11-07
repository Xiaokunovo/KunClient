#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  LoginDialog —— 启动登录闸门（2026-11-02 恢复云端功能）
//
//  2.0.6「停更离线版」把登录整块删掉了（当时服务器要关停）。现在服务器回来了，
//  账号态是会员 / 云驱动 / 云端更新 / 反馈的前提，所以登录重新成为**启动必经**：
//  main.cpp 里 `LoginDialog login; if (login.exec() != QDialog::Accepted) return 0;`。
//
//  ── 界面来源 ──────────────────────────────────────────────────────────────
//  结构与文案逐条对齐 C# 原版 tests/src/KunClient.App/Dialogs/LoginDialog.xaml：
//  品牌头 → 标题/副标题 → 下划线页签（密码 / 密钥 / 邮箱 / 注册）→ 状态横幅 →
//  表单 → 记住登录状态 → 主按钮 → 页脚（版本 · 署名 · 时钟）。
//  与 C# 版的两处差异，都是为本项目现状做的取舍：
//    · 服务器地址设置从 C# 的托盘菜单挪到卡片底部一行（本版没有托盘菜单）；
//    · 「下次自动登录」是本项目新加的复选（C# 只有「记住登录状态」）。
//
//  ── 🔴 本类**不发任何网络请求** ────────────────────────────────────────────
//  AuthSession / 各 API 客户端由别的模块负责（并行开发，头文件可能还没生成）。
//  这里只做三件事：
//    1. 校验输入（空值 / 用户名规则 / 两次密码 / 法务勾选）——即时反馈，不是门槛；
//    2. 用信号把「用户想干什么」抛给宿主：loginRequested / registerSubmitted / …；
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
    /// 四个页签。数值就是 QButtonGroup 的 id，别随便改顺序。
    enum class Mode { Password = 0, Key = 1, Email = 2, Register = 3 };
    Q_ENUM(Mode)

    explicit LoginDialog(QWidget* parent = nullptr);
    ~LoginDialog() override;

    Mode mode() const { return m_mode; }
    /// 切页签（与用户点页签同一条路径，含标题 / 按钮 / 高度联动）。
    /// 程序化切换**不**发 registerRequested（那个只在用户真的点了注册页签时发）。
    void setMode(Mode mode);

    /// 当前用户名输入框的内容（去掉首尾空白）。注册页返回注册用户名。
    QString username() const;
    /// 「记住登录状态」是否勾选 —— 宿主据此决定要不要把 token 落盘。
    bool rememberChecked() const;
    /// 「下次自动登录」是否勾选（仅在记住登录状态勾选时才有意义）。
    bool autoLoginChecked() const;

    /// 注册时随请求上报的条款版本（同意凭证）。与 DisclaimerDialog::LegalVersion 同源 ——
    /// 服务端写进 users.legal_version，四个拷贝（本类 / DisclaimerDialog / server.js /
    /// 控制台）条款有实质变更必须一起 +1。
    static int legalVersion();

    // ── 宿主回话（AuthSession 的登录结果从这里灌回来）──────────────────────
    /// 登录成功：退出忙碌态 → 落 UI 偏好 → 发 loggedIn → accept()。
    /// accept() 会让 main.cpp 的 `exec() == Accepted` 成立，从而进主界面。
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
    /// 用户主动切到「注册」页签（宿主可据此做埋点 / 打开网页注册）。
    void registerRequested();
    /// 注册表单提交。
    /// 🔴 条款版本**不进参数**：它是常量（DisclaimerDialog::LegalVersion），
    ///    不是每次提交的变量。宿主用 legalVersion() 取，接的是同一条真源。
    void registerSubmitted(const QString& email, const QString& code, const QString& username,
                           const QString& password);
    void keyLoginRequested(const QString& key, bool remember);
    void emailLoginRequested(const QString& email, const QString& code, bool remember);
    /// 「发送验证码」。forRegister = true 表示注册页那一个按钮。
    void sendCodeRequested(const QString& email, bool forRegister);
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
    QWidget* buildRegisterPage();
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
    QWidget* m_registerPage = nullptr;

    QLineEdit* m_username = nullptr;
    QLineEdit* m_password = nullptr;
    QPushButton* m_forgot = nullptr;

    QLineEdit* m_key = nullptr;

    QLineEdit* m_email = nullptr;
    QLineEdit* m_code = nullptr;
    QPushButton* m_sendCode = nullptr;

    QLineEdit* m_regEmail = nullptr;
    QLineEdit* m_regCode = nullptr;
    QPushButton* m_regSendCode = nullptr;
    QLineEdit* m_regUsername = nullptr;
    QLineEdit* m_regPassword = nullptr;
    QLineEdit* m_regConfirm = nullptr;
    QCheckBox* m_regAgree = nullptr;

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
