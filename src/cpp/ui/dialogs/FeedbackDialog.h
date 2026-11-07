#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  FeedbackDialog —— Bug 反馈（2026-11-02 恢复）
//
//  2.0.6 离线化时删掉了反馈入口。本窗把它接回来，契约见
//  _archive/server/server.js:5026-5065（**已实测**）。
//
//  ── 接口 ─────────────────────────────────────────────────────────────────
//    POST /api/v2/feedback   🔴 **需要登录**（authMiddleware）+ 需要签名（sigGuard）
//    body { category, title, content, contact }
//      category ∈ bug | suggestion | account | other   （非法值服务端**静默**改成 bug）
//      title    ≤ 60 字，不能为空
//      content  5 ~ 2000 字
//      contact  ≤ 120 字（服务端会自己 slice 到 120，客户端先挡一道）
//    成功 → { success:true, message:"反馈已提交（编号 #N）…", data:{ id, mailed } }
//    失败 → 400 逐条中文校验 / 429 提交太频繁（60 秒）/ 401 未登录
//
//  🔴 两道守卫都要过（server.js:630 把它列进 SIG_REQUIRED_PATHS）：
//      · sigGuard  —— 先 handshake 拿 sid+secret，ApiClient 自动加 X-Sig-*
//      · authMiddleware —— 必须带 Authorization: Bearer <token>
//    少任何一道都不是「反馈没发出去」而是 401，且两种 401 的 code 不同
//    （SIG_REQUIRED vs NO_TOKEN），本窗要分开提示，否则用户只会看到「版本过旧」。
//
//  ── 交互口径 ─────────────────────────────────────────────────────────────
//    · 错误一律走**内联红字**，不用 QMessageBox —— 后者会把用户从「填了半天的
//      表单」上顶开，关掉之后内容还在，但人会以为白填了（AppealDialog 同口径）。
//    · 提交成功后换成「已提交」页，不再留着可编辑的表单（否则会重复提交，
//      而服务端 60 秒内只收一条）。
//    · 字数计数器在**超限时立刻变红**，比等到点提交才报错更早给出信号。
//    · 构造函数**零网络请求**（项目红线）；握手推迟到用户点「提交」那一刻。
// ─────────────────────────────────────────────────────────────────────────────

#include "ui/dialogs/AnimatedDialog.h"

#include <QString>

class QComboBox;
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

class FeedbackDialog : public AnimatedDialog {
    Q_OBJECT

public:
    explicit FeedbackDialog(QWidget* parent = nullptr);
    ~FeedbackDialog() override;

    /// 是否已成功提交（调用方据此决定要不要提示「感谢反馈」）。
    bool isSubmitted() const { return m_submitted; }

    // ── 长度口径（与 server.js:5034-5037 逐字一致）──────────────────────
    static constexpr int MaxTitleLength = 60;
    static constexpr int MinContentLength = 5;
    static constexpr int MaxContentLength = 2000;
    static constexpr int MaxContactLength = 120;

private:
    void buildUi();

    /// 分类下拉的 index ↔ 服务端 category 值。**不能靠下标硬编码**：
    /// 下拉项的顺序是给人看的，服务端认的是字符串，两者随时会各自调整。
    static QString categoryKey(int index);

    void updateCounters();
    void submit();
    void showStatus(const QString& message, bool isError);
    void hideStatus();
    void setBusy(bool busy);
    void showSubmittedState(const QString& message);

    QStackedWidget* m_bodyStack = nullptr;   ///< 0 = 表单，1 = 已提交

    QComboBox* m_category = nullptr;
    QLineEdit* m_titleEdit = nullptr;
    QPlainTextEdit* m_contentEdit = nullptr;
    QLineEdit* m_contactEdit = nullptr;
    QLabel* m_titleCounter = nullptr;
    QLabel* m_contentCounter = nullptr;

    QPushButton* m_submitButton = nullptr;
    QPushButton* m_cancelButton = nullptr;

    QFrame* m_statusBox = nullptr;
    QLabel* m_statusText = nullptr;
    QLabel* m_doneText = nullptr;

    kc::net::ApiClient* m_api = nullptr;
    bool m_submitted = false;
    bool m_submitting = false;
};

} // namespace kc::ui
