#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  LogUploadDialog —— 「上传日志给开发者」（2026-11-02 恢复）
//
//  2.0.6 离线化删掉了这个入口（服务器关停，没有接收端）。现在恢复：
//  用户在「设置 → 诊断与日志」点「上传日志给开发者」，确认要传什么、写一句备注、
//  点上传，就把最近几天的会话日志发到 POST /api/v2/client/logs。
//
//  ── 界面分三段 ──────────────────────────────────────────────────────────
//    ① 文件清单：将要上传哪些文件、各自多大（被裁剪过的会标出来）
//    ② 备注输入：≤500 字，带字数统计
//    ③ 上传按钮 + 进度 + 结果提示（**内联**，不弹 QMessageBox）
//
//  ── 三条红线（项目硬规矩，都踩过）───────────────────────────────────────
//    1. 🔴 **构造函数里零网络请求**：单测会建窗但从不 show()，构造期发请求
//       会让测试去联网。日志采集（读磁盘）也不在构造函数里做 ——
//       它在 showEvent 里做，且走线程池（见下）。
//    2. 继承 AnimatedDialog，showEvent **必须**复位 m_inPlayed / m_closing /
//       windowOpacity（AnimatedDialog 已经在基类做了；这里额外复位
//       「上次上传的残留状态」—— 弹窗是复用的，第二次打开不能还显示着
//       「上传失败」或卡在「上传中…」）。
//    3. 尺寸一律写 QSS（min-height / padding），**不写** setFixedHeight/Width ——
//       有 min-height 时 setFixedHeight 会被静默忽略。
//
//  ── 线程模型 ────────────────────────────────────────────────────────────
//    读日志 + 裁剪 + base64 是阻塞的（几 MB 文本），走 QThreadPool（runAsync）；
//    ApiClient 是 Qt 异步模型，必须在 UI 线程调，回调也在 UI 线程回来。
//    两者混用是这一块最容易写错的地方：把 ApiClient 丢进线程池 =
//    worker 没有事件循环 = 回调永远不触发。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/diag/LogUploadService.h"
#include "ui/dialogs/AnimatedDialog.h"

#include <QString>

class QLabel;
class QPlainTextEdit;
class QProgressBar;
class QPushButton;
class QShowEvent;
class QKeyEvent;

namespace kc::net {
class ApiClient;
}

namespace kc::ui {

class LogUploadDialog : public AnimatedDialog {
    Q_OBJECT

public:
    explicit LogUploadDialog(QWidget* parent = nullptr);
    ~LogUploadDialog() override;

    /// 备注字数上限（与服务端 slice(0, 500) 同源，见 LogUploadService.h）。
    static constexpr int MaxNoteLength = kc::diag::kLogUploadMaxNoteLength;

    /// 本次是否已成功上传（调用方据此决定要不要提示「已收到」）。
    bool isUploaded() const { return m_uploaded; }

protected:
    void showEvent(QShowEvent* event) override;

    /// 上传中挡住 Esc / 关闭按钮。关窗按钮的 lambda 只能拦自己那一条路径，
    /// **拦不住 QDialog 内建的 Esc→reject()**（基类 keyPressEvent 直接调 reject）。
    /// 不挡的话，用户一按 Esc 窗口就没了，而请求还在路上、回调回来时对话框
    /// 正在销毁 —— 正是 QPointer 想防的那种时序。
    void keyPressEvent(QKeyEvent* event) override;
    void reject() override;

private:
    void buildUi();

    /// 采集本机日志（**阻塞**，走线程池）→ 回来后填清单。
    void loadPlanAsync();
    void applyPlan(const kc::diag::LogUploadPlan& plan);

    void updateCounter();
    void setBusy(bool busy);
    void showStatus(const QString& message, bool isError);
    void hideStatus();

    void submit();
    void startUpload();
    void finishUpload(const kc::diag::LogUploadResult& result);

    static QString formatBytes(qint64 bytes);

    // ── 控件 ──────────────────────────────────────────────────────────────
    QLabel* m_summary = nullptr;      ///< 「将上传 3 个文件，共 512 KB」
    QWidget* m_fileList = nullptr;    ///< 文件清单容器（动态生成行）
    QLabel* m_warning = nullptr;      ///< 裁剪提示（日志过大时出现）
    QPlainTextEdit* m_noteEdit = nullptr;
    QLabel* m_counter = nullptr;      ///< 字数读数（n / 500）
    QProgressBar* m_progress = nullptr;
    QPushButton* m_uploadButton = nullptr;
    QPushButton* m_cancelButton = nullptr;
    QLabel* m_statusText = nullptr;   ///< 内联结果提示

    kc::net::ApiClient* m_api = nullptr;
    kc::diag::LogUploadService* m_service = nullptr;

    kc::diag::LogUploadPlan m_plan;
    bool m_planLoaded = false;   ///< 清单是否已经采集过（复用时只在首次采）
    bool m_uploaded = false;
    bool m_busy = false;
    bool m_loading = false;      ///< 采集进行中（防重复触发）
};

} // namespace kc::ui
