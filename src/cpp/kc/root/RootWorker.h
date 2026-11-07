#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::RootWorker —— 在独立线程里跑一条完整 Root 流程的 worker
//
//  用法（Y700RootPage）：
//    auto* thread = new QThread(this);
//    auto* worker = new RootWorker;
//    worker->moveToThread(thread);
//    worker->setCallbacks({log, status, progress, confirm, androidWait});
//    connect(this, &Y700RootPage::startRequested, worker, &RootWorker::run);
//    connect(worker, &RootWorker::finished, this, &Y700RootPage::onFinished);
//    thread->start();
//
//  🔴 回调（log/status/progress/confirm）由页面提供、内部必须切回 UI 线程；
//     confirm 是**阻塞**等待 UI 回答（worker 线程卡住等，和原工具一致）。
//     cancel() 只置取消位，写盘步骤不可中断（与原工具一致：刷写开始后取消无效）。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/root/RootTypes.h"

#include <QObject>

#include <atomic>

namespace kc::root {

class RootWorker : public QObject {
    Q_OBJECT

public:
    explicit RootWorker(QObject* parent = nullptr);
    ~RootWorker() override;

    /// 设置 UI 回调（必须在 run() 之前、在 worker 线程启动前调用）。
    void setCallbacks(const RootCallbacks& callbacks) { m_callbacks = callbacks; }

public slots:
    /// 执行一次 Root/恢复（阻塞当前线程直到结束）。跑完发 finished()。
    void run(const kc::root::RootRequest& request);
    /// 请求停止（只在资源准备/读分区阶段生效；已开始的写入不可取消）。
    void cancel();

signals:
    /// 任务结束（true = 全流程成功）。message 为给用户看的总结。
    void finished(bool success, const QString& message, const kc::root::RootResult& result);
    /// Stage 工作目录创建完成（UI/日志用）。
    void stageReady(const QString& directory);

private:
    RootCallbacks m_callbacks;
    std::atomic_bool m_cancelled{false};
    bool m_running = false;
};

} // namespace kc::root
