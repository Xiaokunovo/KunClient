#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  Y700DownloadPage — Y700 固件下载 / 解压（移植 Y700Remote「下载与解压」页）
//
//  原页（Y700Remote v3.2.3，A/D.cs 的 page key "downloads"：
//  标题「下载与解压」/ 副标题「官方包与移植包，按版本选择」）只有 3 个分组：
//    ① 下载刷机包：分类 + 版本下拉、下载 / 打开 NDM / 取消等待；
//    ② 解压刷机包：解压 / 安装 7-Zip（内置安装包，用户点安装）；
//    ③ 下载目录：默认目录 + 打开下载目录。
//  本移植在这些能力上补齐了「KunClient 风格」的列表/详情/进度：
//    · 分类下拉 + 固件表（标题 / 文件名 / 大小）+ 选中项详情（URL、大小）；
//    · 下载走内置 NDM（kc::y700::NdmEngine，阻塞调用放后台线程），
//      完成后把压缩包路径自动填进「解压」卡片，一键解压；
//    · 解压走随包 7-Zip（kc::y700::SevenZip），7z -bsp1 的百分比回填进度条；
//    · 下载/解压都可「取消等待」（只停 UI 等待，NDM 会继续下载；解压会保留未完成目录）。
//
//  线程模型（与原页 Task.Run + CancellationToken 等价）：
//    · 所有阻塞调用（NDM 等待 / 7z / 7-Zip 安装）都起 QThread::create 后台线程；
//    · 回调里用 QMetaObject::invokeMethod(QueuedConnection) 回 UI 线程；
//    · 取消用 shared_ptr<std::atomic_bool>（引擎只看这个标志）；
//    · 线程不挂在页面上：页面析构只置 m_alive=false + 取消标志，线程自然结束，
//      回调经由 QPointer 守卫，不会摸到已销毁的控件。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/y700/DownloadTypes.h"
#include "ui/pages/BasePage.h"

#include <QString>
#include <QPointer>
#include <QVector>

#include <atomic>
#include <memory>

class QComboBox;
class QLabel;
class QLineEdit;
class QProgressBar;
class QPushButton;
class QResizeEvent;
class QStackedWidget;
class QTableWidget;

namespace kc::y700 {
struct DownloadProgress;   ///< 定义在 NdmEngine.h；头文件只取引用，避免拉进引擎实现。
} // namespace kc::y700

namespace kc::ui {

class NotificationBar;
class EmptyState;

class Y700DownloadPage : public BasePage {
    Q_OBJECT

public:
    explicit Y700DownloadPage(QWidget* parent = nullptr);
    ~Y700DownloadPage() override;

    void onActivated() override;
    void onDeactivated() override;

    /// 页头已按用户反馈整体删除（MainShell::refreshPageHeader 为空实现），
    /// 主操作「下载（NDM）」归位回固件列表卡按钮行（buildUi）。此处保留空实现维持
    /// BasePage 契约，勿复生页头挂点 —— 再开一个创建「下载（NDM）」的地方就会两处并存。
    void contributeHeaderActions(QHBoxLayout* actions) override;

protected:
    void resizeEvent(QResizeEvent* event) override;

private:
    /// 当前后台任务（同一时刻只允许一个下载/解压/安装任务）。
    enum class Task { None, Download, Extract, Install7Zip };

    void buildUi();

    // ── 资源 / 目录 ───────────────────────────────────────────────────────
    void reloadCatalogAsync(bool userInitiated);
    void applyCatalogResult(bool ok, const QVector<kc::y700::DownloadCatalogItem>& items,
                            const QString& root, const QString& catalogPath,
                            const QString& error, bool userInitiated);
    void refreshCategories();
    void refreshTable();
    /// 「本地已下载」分段：扫描下载目录里的压缩包 / 镜像（按修改时间倒序）。
    void refreshLocalFiles();
    void refreshDetail();
    /// 详情行按当前宽度做省略（长 URL 不撑破布局；完整内容在 tooltip）。
    void updateDetailElide();
    void refreshControls();
    void setTask(Task task);
    [[nodiscard]] bool busy() const { return m_task != Task::None; }

    void browseDownloadDir();
    void openDownloadDir();
    void browseArchive();
    void browseExtractDir();
    void openExtractDir();

    // ── 执行 ──────────────────────────────────────────────────────────────
    void startDownload();
    void openNdm();
    void cancelWait();
    void startExtract();
    void installSevenZip();

    void applyDownloadProgress(const kc::y700::DownloadProgress& progress);
    void applyExtractProgress(int percent);
    void finishDownload(bool ok, const QString& outPath, const QString& error, bool wasCancelled);
    void finishExtract(bool ok, const QString& outDir, const QString& error, bool wasCancelled);
    void finishInstall(bool ok, const QString& error);

    void resetProgress();
    void setProgressValue(int percent);
    void setPhase(const QString& text);
    void setLabelState(QLabel* label, const char* state);
    void showError(const QString& message);
    [[nodiscard]] kc::y700::DownloadCatalogItem selectedItem() const;
    [[nodiscard]] QString archivePath() const;

    NotificationBar* m_notify = nullptr;

    // 资源 / 目录状态
    QString m_resourceRoot;
    QString m_catalogPath;
    QString m_downloadDir;
    QString m_extractParent;
    QString m_archivePath;
    QString m_lastExtractDir;
    QVector<kc::y700::DownloadCatalogItem> m_items;
    bool m_catalogLoaded = false;
    bool m_catalogLoading = false;

    // 控件：下载目录
    QLabel* m_downloadDirLabel = nullptr;
    QPushButton* m_browseDownloadDirButton = nullptr;
    QPushButton* m_openDownloadDirButton = nullptr;
    QPushButton* m_reloadResourcesButton = nullptr;
    QLabel* m_catalogStatusLabel = nullptr;

    // 控件：固件列表
    QComboBox* m_categoryCombo = nullptr;
    QTableWidget* m_table = nullptr;
    QTableWidget* m_localTable = nullptr;
    QStackedWidget* m_localStack = nullptr;
    EmptyState* m_localEmpty = nullptr;
    QLabel* m_detailLabel = nullptr;
    QString m_detailText;   ///< 详情完整文本（显示用省略版，tooltip 用全文）
    /// 下载（NDM）按钮（主操作，固件列表卡按钮行 · Primary）。页头删除后归位于此。
    QPointer<QPushButton> m_downloadButton;
    QPushButton* m_openNdmButton = nullptr;
    QPushButton* m_cancelButton = nullptr;

    // 控件：解压
    QLineEdit* m_archiveEdit = nullptr;
    QPushButton* m_browseArchiveButton = nullptr;
    QLabel* m_extractDirLabel = nullptr;
    QPushButton* m_browseExtractDirButton = nullptr;
    QPushButton* m_extractButton = nullptr;
    QPushButton* m_openExtractDirButton = nullptr;
    QPushButton* m_installSevenZipButton = nullptr;

    // 控件：进度
    QLabel* m_phaseLabel = nullptr;
    QProgressBar* m_progressBar = nullptr;
    QLabel* m_percentLabel = nullptr;

    // 任务状态
    Task m_task = Task::None;
    std::shared_ptr<std::atomic_bool> m_cancel;
    /// 页面存活标志：析构先置 false，后台线程回调据此避免摸已释放控件。
    std::shared_ptr<std::atomic_bool> m_alive;
};

} // namespace kc::ui
