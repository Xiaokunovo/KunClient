#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  CloudDriverPage — 云端驱动（列表 + 下载）
//
//  移植自 tests/src/KunClient.App/Pages/CloudDriverPage.{xaml,xaml.cs}（279 行）。
//
//  服务端契约（_archive/server/server.js:6341，已实测）：
//      GET /api/v2/packages/drivers
//      → { success: true, data: [{ name, size, updatedAt, url }], count: N }
//      url 是**站内相对路径**（/assets/drivers/xxx.exe），下载时由
//      ApiClient::download 自动补全 base，页面这边不要自己拼。
//      该端点**不在** SIG_REQUIRED_PATHS 里 —— 匿名也能拉清单，不需要登录态。
//
//  与 C# 版的三处差异（都是「为什么」层面的取舍，不是漏做）：
//   1. 下载目录默认落在 %LOCALAPPDATA%\KunClientState\cache\drivers，不是 C# 的
//      %LOCALAPPDATA%\KunClient\drivers —— 本客户端**退出时会把 KunClient 整个
//      目录删掉**（见 kc/config/AppStatePaths.h 的文件头注释），驱动下到那里
//      等于下次启动就没了。用户可以「更改…」到任意目录，选择存 QSettings。
//   2. C# 是「选中行 + 下载所选」，这里改成**每行一个「下载」按钮**：少一次
//      「先选中、再跑去下面点按钮」的往返。选中态读数因此不再需要。
//   3. C# 的 ShellStatus 外壳进度上报本页不做 —— 外壳底部状态栏只服务刷机主流程，
//      驱动下载塞进去只会把「设备 / 模式」那两格挤掉。
//
//  🔴 线程模型（最容易写错的一处）：
//     ApiClient 是 **Qt 异步**模型（QNetworkAccessManager），必须在 **UI 线程**
//     构造与调用，回调也在 UI 线程回来 —— 它没有阻塞调用，所以**不能**丢进线程池：
//     QThreadPool 的 worker 线程默认没有事件循环，丢进去 = 回调永远不触发。
//     真正阻塞的是**下载完成后的 zip 解压**（ZipReader 要把整包读进内存再展开），
//     那一步走 QThreadPool::globalInstance()->start(new LambdaTask(...))。
//
//  🔴 构造函数里**不发任何网络请求**：单测会建窗但从不 show()，构造期发请求会让
//     测试去联网。列表在 onActivated() 首次进入时拉一次。
// ─────────────────────────────────────────────────────────────────────────────

#include "ui/pages/BasePage.h"

#include <QElapsedTimer>
#include <QHash>
#include <QString>
#include <QVector>

class QGridLayout;
class QLabel;
class QProgressBar;
class QPushButton;
class QScrollArea;
class QTableWidget;

namespace kc::net {
class ApiClient;
}

namespace kc::ui {

class NotificationBar;
class EmptyState;
class StatusPill;

class CloudDriverPage : public BasePage {
    Q_OBJECT

public:
    explicit CloudDriverPage(QWidget* parent = nullptr);
    ~CloudDriverPage() override;

    /// 外壳显示本页时调用：首次进入才自动拉列表（切回来不重复打服务器）。
    void onActivated() override;

private:
    /// 一条云端驱动。字段与 /api/v2/packages/drivers 的 data[] 一一对应。
    struct DriverItem {
        QString name;
        qint64 size = 0;
        QString url;         ///< 相对路径（/assets/drivers/xxx），交给 ApiClient 补 base
        QString updatedAt;   ///< 服务端 ISO 时间，展示前本地化
    };

    void buildUi();

    // ── 列表 ──────────────────────────────────────────────────────────────
    void loadList();                      ///< UI 线程：起闸门 → （必要时）握手 → GET
    void requestList(int generation);     ///< 真正发 GET
    void applyItems(const QVector<DriverItem>& items);
    /// 空态提示；message 为空 = 隐藏提示、显示表格。
    /// 与 C# 的 SetEmpty 同语义：两者互斥显隐（不是叠层），
    /// 这样即使外壳给表格挂了别的空态控件，表格隐藏时它也不会露出来。
    void showEmptyState(const QString& message);

    // ── 下载 ──────────────────────────────────────────────────────────────
    void startDownload(int row);
    void applyDownloadProgress(qint64 received, qint64 total);
    void finishDownload(const DriverItem& item, const QString& localPath,
                        bool ok, const QString& failure);
    /// zip 解压（阻塞）→ 线程池；完成后回 UI 线程收尾。
    void extractZipAsync(const QString& zipPath, const DriverItem& item);
    void chooseDownloadDir();
    void openDownloadDir();
    void updateDirLabel();
    void setBusy(bool busy);
    void setRowButtonsEnabled(bool enabled);

    static QString formatSize(qint64 bytes);
    static QString formatUpdated(const QString& iso);
    static QString defaultDownloadDir();

    NotificationBar* m_notify = nullptr;
    // 驱动卡网格（2026-11 重排：表格 → 卡片网格 + 状态徽标）
    QScrollArea* m_listScroll = nullptr;
    QWidget* m_gridHost = nullptr;
    QGridLayout* m_gridLayout = nullptr;
    QVector<QPushButton*> m_rowButtons;
    QHash<QString, StatusPill*> m_itemPills;
    EmptyState* m_empty = nullptr;    ///< 空态 / 加载中 / 失败提示（本页私有，不依赖基类）
    QLabel* m_dirLabel = nullptr;
    QLabel* m_progressText = nullptr;
    QProgressBar* m_progress = nullptr;
    QPushButton* m_refreshButton = nullptr;

    kc::net::ApiClient* m_api = nullptr;
    QVector<DriverItem> m_items;
    QString m_downloadDir;

    QElapsedTimer m_progressClock;   ///< 进度回调 150ms 节流用（见 .cpp）
    qint64 m_lastProgressMs = 0;

    int m_generation = 0;        ///< 列表请求代次：刷新期间回来的旧响应直接丢掉
    bool m_busy = false;         ///< 列表请求 / 下载 任一进行中
    bool m_loadedOnce = false;   ///< 首次进页才自动拉一次
};

} // namespace kc::ui
