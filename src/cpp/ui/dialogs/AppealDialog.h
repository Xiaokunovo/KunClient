#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  AppealDialog — 被封禁账号的**免登录**申诉入口
//
//  移植自 tests/src/KunClient.App/Dialogs/AppealDialog.{xaml,xaml.cs}（87 行）。
//
//  🔴 为什么必须免登录：被封的人根本登不进去，要求先登录的申诉入口等于不存在。
//     代价是要自己防刷 —— 服务端已经做了（pending 限 1 条 / 7 天限 1 次 /
//     同 IP 1 小时 5 条，见 _archive/server/server.js:5667），客户端不重复实现，
//     只把服务端返回的 400 / 404 / 409 / 429 文案原样显示出来。
//  🔴 绝不自动解封：这里只把「我不服」+ 证据送到管理员面前，由**人**来定。
//
//  端点：POST /api/v2/appeal（公开，**不在** SIG_REQUIRED_PATHS 里，匿名可调）
//        body { username, content, contact }
//        成功 → { success: true, message: "申诉已提交，我们会人工复核…" }
//
//  与 C# 的两处差异：
//   1. 封禁信息（原因 / 到期时间 / 是否永久）由调用方通过 setBanInfo() 喂进来，
//      本窗只负责展示 —— 登录失败响应里的 until / permanent 只有调用方拿得到，
//      而「不直接决定登录流程」是任务划的边界。
//   2. 提交是**异步**的（ApiClient 走 QNetworkAccessManager），所以按钮在请求
//      期间禁用、回调回来再恢复；C# 是 async/await，等价。
//
//  🔴 错误一律走内联红字（QMessageBox 会把用户从「填了半天的表单」上顶开，
//     关掉之后输入框内容还在，但人会以为白填了）。
// ─────────────────────────────────────────────────────────────────────────────

#include "ui/dialogs/AnimatedDialog.h"

#include <QDateTime>
#include <QString>

class QFrame;
class QLabel;
class QLineEdit;
class QPlainTextEdit;
class QPushButton;
class QStackedWidget;

namespace kc::net {
class ApiClient;
}

namespace kc::ui {

class AppealDialog : public AnimatedDialog {
    Q_OBJECT

public:
    /// username 会预填到「账号名」框（登录失败时调用方手里就有）。
    explicit AppealDialog(const QString& username = QString(), QWidget* parent = nullptr);
    ~AppealDialog() override;

    /// 封禁信息（登录失败响应的 message / until / permanent）。
    /// @param permanent 是否永久封禁（true 时忽略 until）
    /// @param until     解封时间（服务端 ISO 时间；无效则显示「未知」）
    void setBanInfo(const QString& reason, const QDateTime& until, bool permanent);

    /// 是否已成功提交（调用方据此决定要不要提示「等待人工复核」）。
    bool isSubmitted() const { return m_submitted; }

    // ── 申诉内容长度口径（与 server.js:5664 逐字一致）────────────────────
    static constexpr int MinContentLength = 10;
    static constexpr int MaxContentLength = 1000;

private:
    void buildUi();

    void updateBanSummary();
    void updateCounter();

    void submit();
    void showStatus(const QString& message, bool isError);
    void hideStatus();
    void setSubmitting(bool submitting);
    /// 提交成功后把表单换成「已提交」页（不可再编辑，避免重复提交）。
    void showSubmittedState(const QString& message);

    QLabel* m_banSummary = nullptr;          ///< 封禁原因 + 到期时间（富文本，自动换行）
    QStackedWidget* m_bodyStack = nullptr;   ///< 0 = 表单，1 = 已提交

    QLineEdit* m_usernameEdit = nullptr;
    QPlainTextEdit* m_contentEdit = nullptr;
    QLabel* m_counter = nullptr;             ///< 字数读数（n / 1000）
    QLineEdit* m_contactEdit = nullptr;

    QPushButton* m_submitButton = nullptr;
    QPushButton* m_cancelButton = nullptr;

    QFrame* m_statusBox = nullptr;
    QLabel* m_statusText = nullptr;
    QLabel* m_doneText = nullptr;            ///< 已提交页的说明（用服务端返回的 message 覆盖）

    kc::net::ApiClient* m_api = nullptr;
    QString m_banReason;
    QDateTime m_banUntil;
    bool m_permanent = false;
    bool m_submitted = false;
    bool m_submitting = false;
};

} // namespace kc::ui
