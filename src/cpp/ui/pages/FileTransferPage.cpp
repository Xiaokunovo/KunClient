#include "ui/pages/FileTransferPage.h"

#include "kc/auth/MembershipService.h"
#include "kc/tools/PlatformToolsManager.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/LogView.h"
#include "ui/widgets/NotificationBar.h"
#include "ui/widgets/UiKit.h"

#include <QComboBox>
#include <QDateTime>
#include <QDir>
#include <QDragEnterEvent>
#include <QDropEvent>
#include <QFileDialog>
#include <QFile>
#include <QFileInfo>
#include <QFrame>
#include <QHBoxLayout>
#include <QLabel>
#include <QLineEdit>
#include <QListWidget>
#include <QPointer>
#include <QMimeData>
#include <QProgressBar>
#include <QPushButton>
#include <QStackedWidget>
#include <QRegularExpression>
#include <QRunnable>
#include <QThreadPool>
#include <QTimer>
#include <QUrl>
#include <QVBoxLayout>

#include <functional>

namespace kc::ui {
namespace {

/// 把一段函数体丢进全局线程池（等价 C# 的 Task.Run）。
class LambdaTask : public QRunnable {
public:
    explicit LambdaTask(std::function<void()> fn) : m_fn(std::move(fn)) { setAutoDelete(true); }
    void run() override { m_fn(); }

private:
    std::function<void()> m_fn;
};

/// 设备路径的上级目录（等价 C# Path.GetDirectoryName，统一 '/' 分隔）。
QString deviceParentDir(const QString& path)
{
    QString p = path.trimmed();
    while (p.endsWith(QLatin1Char('/')) && p.size() > 1) p.chop(1);
    const int slash = p.lastIndexOf(QLatin1Char('/'));
    if (slash <= 0) return QStringLiteral("/");
    return p.left(slash + 1);
}

} // namespace

FileTransferPage::FileTransferPage(QWidget* parent)
    : BasePage(parent)
{
    setTitle(QStringLiteral("文件传输"));
    buildUi();
}

void FileTransferPage::buildUi()
{
    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(16, 12, 16, 10);
    layout->setSpacing(16);

    m_notify = new NotificationBar(this);
    m_notify->hide();
    registerNotifyBar(m_notify);
    layout->addWidget(m_notify);

    // ─────────────────────────────────────────────────────────────────────
    //  2026-11 产品风重排：上「设备与刷新」条 → 大文件列表 → 粘底操作行。
    //  空列表用 EmptyState 引导，不再是一块白；所有原有入口（推送 / 拉取 /
    //  批量安装 / 选择文件 / 选择目录 / 上级目录 / 刷新 / 拖放）一个不删。
    // ─────────────────────────────────────────────────────────────────────
    auto makeKeyLabel = [this](const QString& text, QWidget* parent) {
        auto* label = new QLabel(text, parent);
        label->setObjectName(QStringLiteral("fieldLabel"));
        return label;
    };

    // ── 顶部：设备与刷新（路径 + 存储余量 + 传输进度）─────────────────────
    auto* topCard = new Card(QStringLiteral("设备与刷新"), this);
    topCard->setSubtitle(QStringLiteral("/sdcard 文件浏览 · 存储余量与推送进度"));
    auto* topBody = topCard->bodyLayout();

    auto* pathRow = new QHBoxLayout;
    pathRow->setSpacing(8);
    pathRow->addWidget(makeKeyLabel(QStringLiteral("设备路径"), topCard->body()));
    m_devicePath = new QLineEdit(topCard->body());
    m_devicePath->setText(QStringLiteral("/sdcard/"));
    pathRow->addWidget(m_devicePath, 1);

    auto* refresh = new QPushButton(QStringLiteral("刷新"), topCard->body());
    setButtonRole(refresh, ButtonRole::Secondary, /*small=*/true);
    m_busyButtons.append(refresh);
    connect(refresh, &QPushButton::clicked, this, [this] { browseDevice(); });
    pathRow->addWidget(refresh);

    auto* parent = new QPushButton(QStringLiteral("上级目录"), topCard->body());
    setButtonRole(parent, ButtonRole::Ghost, /*small=*/true);
    m_busyButtons.append(parent);
    connect(parent, &QPushButton::clicked, this, [this] {
        m_devicePath->setText(deviceParentDir(m_devicePath->text()));
        browseDevice();
    });
    pathRow->addWidget(parent);

    pathRow->addSpacing(12);
    pathRow->addWidget(makeKeyLabel(QStringLiteral("存储剩余"), topCard->body()));
    m_storageValue = new QLabel(QStringLiteral("-"), topCard->body());
    m_storageValue->setObjectName(QStringLiteral("statusValue"));
    pathRow->addWidget(m_storageValue);
    topBody->addLayout(pathRow);

    auto* progressRow = new QHBoxLayout;
    progressRow->setSpacing(10);
    m_progressBar = new QProgressBar(topCard->body());
    m_progressBar->setRange(0, 100);
    m_progressBar->setValue(0);
    m_progressBar->setTextVisible(false);
    m_progressBar->setMaximumHeight(6);
    progressRow->addWidget(m_progressBar, 1);
    m_progressText = new QLabel(QStringLiteral("等待中"), topCard->body());
    m_progressText->setObjectName(QStringLiteral("statusValue"));
    progressRow->addWidget(m_progressText);
    topBody->addLayout(progressRow);
    layout->addWidget(topCard, 0);

    // ── 中部：设备文件（大列表 + 空态）───────────────────────────────────
    auto* filesCard = new Card(QStringLiteral("设备文件"), this);
    auto* filesBody = filesCard->bodyLayout();

    m_filesStack = new QStackedWidget(filesCard->body());
    m_deviceFiles = new QListWidget(m_filesStack);
    m_deviceFiles->setObjectName(QStringLiteral("deviceFileList"));
    m_deviceFiles->setEditTriggers(QAbstractItemView::NoEditTriggers);
    m_deviceFiles->setUniformItemSizes(true);
    m_deviceFiles->setWordWrap(false);
    m_deviceFiles->setMinimumHeight(88);

    m_filesEmpty = new EmptyState(
        QStringLiteral("还没有列出文件"),
        QStringLiteral("确认设备已连接并允许 USB 调试，点「刷新」读取当前目录；"
                       "也可以直接改上方路径后回车刷新。"), m_filesStack);
    auto* emptyRefresh = new QPushButton(QStringLiteral("刷新"), m_filesEmpty);
    setButtonRole(emptyRefresh, ButtonRole::Secondary, /*small=*/true);
    connect(emptyRefresh, &QPushButton::clicked, this, [this] { browseDevice(); });
    m_filesEmpty->setAction(emptyRefresh);

    m_filesStack->addWidget(m_deviceFiles);
    m_filesStack->addWidget(m_filesEmpty);
    m_filesStack->setCurrentWidget(m_filesEmpty);
    filesBody->addWidget(m_filesStack, 1);

    // 列表内容变化 → 空态 / 列表互斥显隐。
    //
    // 🔴 2026-11 修复（退出必崩 0xC0000005，gdb 定位到
    //    QStackedLayout::currentWidget ← modelReset ← QListModel::~QListModel）：
    //
    //    QListWidget 析构时，它的内部 model 会发一次 modelReset。原来的实现直接
    //    把 syncFilesEmpty 连到 modelReset 上，于是**页面销毁过程中**回调又会去
    //    调 m_filesStack->setCurrentWidget(...) —— 此时 QStackedWidget 及其
    //    QStackedLayout 已经进入析构，再摸 currentWidget() 就是 use-after-free。
    //    表现为「关闭窗口必崩」，崩溃偏移每次不同。
    //
    //    QPointer 在这里救不了：QStackedWidget 的子对象还没删到它自己，
    //    QPointer 仍然非空，但它的 layout 已经处于半销毁状态。
    //    唯一可靠的做法是**在页面析构时先断开这些连接**（见 ~FileTransferPage）。
    //    这里把连接存进成员，供析构统一断开。
    m_syncFilesEmpty = [this] {
        if (!m_deviceFiles || !m_filesStack || !m_filesEmpty) return;
        const bool empty = m_deviceFiles->count() == 0;
        QWidget* target = empty ? static_cast<QWidget*>(m_filesEmpty)
                                : static_cast<QWidget*>(m_deviceFiles);
        if (!target) return;
        if (m_filesStack->currentWidget() == target) return;
        m_filesStack->setCurrentWidget(target);
    };
    connect(m_deviceFiles->model(), &QAbstractItemModel::rowsInserted, this,
            [this](const QModelIndex&, int, int) { if (m_syncFilesEmpty) m_syncFilesEmpty(); });
    connect(m_deviceFiles->model(), &QAbstractItemModel::rowsRemoved, this,
            [this](const QModelIndex&, int, int) { if (m_syncFilesEmpty) m_syncFilesEmpty(); });
    connect(m_deviceFiles->model(), &QAbstractItemModel::modelReset, this,
            [this] { if (m_syncFilesEmpty) m_syncFilesEmpty(); });
    layout->addWidget(filesCard, 1);

    // ── 日志：矮条（保留原有运行日志，不抢列表高度）──────────────────────
    auto* logCard = new Card(QStringLiteral("运行日志"), this);
    logCard->setMaximumHeight(124);
    auto* log = new LogView(logCard->body());
    log->setMinimumHeight(36);
    registerLogView(log);
    logCard->bodyLayout()->addWidget(log, 1);
    // 第二轮版式：矮日志条也可收起，把高度还给文件列表。
    logCard->setCollapsible();
    layout->addWidget(logCard, 0);

    // ── 粘底：传输操作行 ──────────────────────────────────────────────────
    auto* actionCard = new Card(QStringLiteral("传输操作"), this);
    auto* actionBody = actionCard->bodyLayout();
    auto* grid = new QGridLayout;
    grid->setHorizontalSpacing(16);
    grid->setVerticalSpacing(8);

    // 左列：推送到设备（本地文件 + 目标路径）
    auto* pushLocalRow = new QHBoxLayout;
    pushLocalRow->setSpacing(6);
    m_pushLocal = new QLineEdit(actionCard->body());
    m_pushLocal->setPlaceholderText(QStringLiteral("本地文件路径"));
    pushLocalRow->addWidget(m_pushLocal, 1);
    auto* browse = new QPushButton(QStringLiteral("选择文件"), actionCard->body());
    setButtonRole(browse, ButtonRole::Ghost, /*small=*/true);
    m_busyButtons.append(browse);
    connect(browse, &QPushButton::clicked, this, [this] {
        const QString path = QFileDialog::getOpenFileName(
            this, QStringLiteral("选择要推送的文件"), QString());
        if (!path.isEmpty()) m_pushLocal->setText(path);
    });
    pushLocalRow->addWidget(browse);

    auto* pushRemoteRow = new QHBoxLayout;
    pushRemoteRow->setSpacing(6);
    m_pushRemote = new QComboBox(actionCard->body());
    m_pushRemote->setEditable(true);
    m_pushRemote->setInsertPolicy(QComboBox::NoInsert);
    m_pushRemote->setCurrentText(QStringLiteral("/sdcard/"));
    m_pushRemote->setMinimumContentsLength(18);
    pushRemoteRow->addWidget(m_pushRemote, 1);
    auto* push = new QPushButton(QStringLiteral("推送"), actionCard->body());
    setButtonRole(push, ButtonRole::Primary, /*small=*/true);
    m_busyButtons.append(push);
    connect(push, &QPushButton::clicked, this, [this] {
        const QString local = m_pushLocal->text().trimmed();
        const QString remote = m_pushRemote->currentText().trimmed();
        if (local.isEmpty() || remote.isEmpty()) {
            error(QStringLiteral("请选择文件和目标路径"));
            return;
        }
        if (!QFileInfo::exists(local)) {
            error(QStringLiteral("本地文件不存在"));
            return;
        }
        pushFiles({ local });
    });
    pushRemoteRow->addWidget(push);

    auto* pushCol = new QVBoxLayout;
    pushCol->setSpacing(6);
    auto* pushCaption = new QLabel(QStringLiteral("推送到设备"), actionCard->body());
    pushCaption->setObjectName(QStringLiteral("sectionEyebrow"));
    pushCol->addWidget(pushCaption);
    pushCol->addLayout(pushLocalRow);
    pushCol->addLayout(pushRemoteRow);
    grid->addLayout(pushCol, 0, 0);

    // 右列：从设备拉取 / 批量安装 APK
    auto* pullCol = new QVBoxLayout;
    pullCol->setSpacing(6);
    auto* pullCaption = new QLabel(QStringLiteral("从设备拉取"), actionCard->body());
    pullCaption->setObjectName(QStringLiteral("sectionEyebrow"));
    pullCol->addWidget(pullCaption);

    auto* pullRow = new QHBoxLayout;
    pullRow->setSpacing(6);
    m_pullRemote = new QComboBox(actionCard->body());
    m_pullRemote->setEditable(true);
    m_pullRemote->setInsertPolicy(QComboBox::NoInsert);
    m_pullRemote->setCurrentText(QStringLiteral("/sdcard/"));
    m_pullRemote->setMinimumContentsLength(18);
    pullRow->addWidget(m_pullRemote, 1);
    auto* pull = new QPushButton(QStringLiteral("拉取"), actionCard->body());
    setButtonRole(pull, ButtonRole::Secondary, /*small=*/true);
    m_busyButtons.append(pull);
    connect(pull, &QPushButton::clicked, this, [this] { pullFile(); });
    pullRow->addWidget(pull);
    pullCol->addLayout(pullRow);

    auto* batchRow = new QHBoxLayout;
    batchRow->setSpacing(6);
    m_batchDir = new QLineEdit(actionCard->body());
    m_batchDir->setPlaceholderText(QStringLiteral("包含 *.apk 的本地目录"));
    batchRow->addWidget(m_batchDir, 1);
    auto* batchBrowse = new QPushButton(QStringLiteral("选择目录"), actionCard->body());
    setButtonRole(batchBrowse, ButtonRole::Ghost, /*small=*/true);
    m_busyButtons.append(batchBrowse);
    connect(batchBrowse, &QPushButton::clicked, this, [this] {
        const QString dir = QFileDialog::getExistingDirectory(
            this, QStringLiteral("选择 APK 目录"));
        if (!dir.isEmpty()) m_batchDir->setText(dir);
    });
    batchRow->addWidget(batchBrowse);
    auto* install = new QPushButton(QStringLiteral("批量安装"), actionCard->body());
    setButtonRole(install, ButtonRole::Primary, /*small=*/true);
    m_busyButtons.append(install);
    connect(install, &QPushButton::clicked, this, [this] { batchInstall(); });
    batchRow->addWidget(install);
    pullCol->addLayout(batchRow);
    grid->addLayout(pullCol, 0, 1);
    grid->setColumnStretch(0, 1);
    grid->setColumnStretch(1, 1);
    actionBody->addLayout(grid);

    // 拖放区：占满一行，保留批量 push 入口。
    m_dropZone = new QLabel(QStringLiteral("拖放文件到此处推送"), actionCard->body());
    m_dropZone->setObjectName(QStringLiteral("dropZone"));
    m_dropZone->setAlignment(Qt::AlignCenter);
    m_dropZone->setMinimumHeight(44);
    m_dropZone->setAcceptDrops(true);
    m_dropZone->installEventFilter(this);
    actionBody->addWidget(m_dropZone);
    layout->addWidget(actionCard, 0);
}

FileTransferPage::~FileTransferPage()
{
    // 🔴 2026-11 修复（退出必崩）：必须在成员析构之前把这个回调置空。
    //
    //    QListWidget 在 QStackedWidget 之后（或其间）析构时，内部 QListModel
    //    会发一次 modelReset。如果回调还活着，它会去摸已经进入析构的
    //    QStackedWidget / QStackedLayout（currentWidget()），即 use-after-free。
    //    gdb 回溯正是：QStackedLayout::currentWidget ← modelReset ← ~QListModel
    //                   ← deleteChildren ← ~QStackedWidget ← ~FileTransferPage。
    //    置空后回调变成 no-op，析构顺序不再重要。
    m_syncFilesEmpty = nullptr;
}

void FileTransferPage::onActivated()
{
    refreshStorage();
}

// ─────────────────────────────────────────────────────────────────────────────
//  拖放
// ─────────────────────────────────────────────────────────────────────────────

bool FileTransferPage::eventFilter(QObject* watched, QEvent* event)
{
    if (watched == m_dropZone) {
        if (event->type() == QEvent::DragEnter) {
            auto* drag = static_cast<QDragEnterEvent*>(event);
            if (drag->mimeData()->hasUrls()) {
                drag->acceptProposedAction();
                return true;
            }
        } else if (event->type() == QEvent::Drop) {
            auto* drop = static_cast<QDropEvent*>(event);
            QStringList files;
            for (const QUrl& url : drop->mimeData()->urls()) {
                const QString local = url.toLocalFile();
                if (!local.isEmpty()) files.append(local);
            }
            if (!files.isEmpty()) pushFiles(files);
            return true;
        }
    }
    return BasePage::eventFilter(watched, event);
}

// ─────────────────────────────────────────────────────────────────────────────
//  操作触发（UI 线程）
// ─────────────────────────────────────────────────────────────────────────────

void FileTransferPage::pushFiles(const QStringList& files)
{
    if (m_busy.loadAcquire() != 0) return;
    const QString remote = m_pushRemote->currentText().trimmed();
    if (remote.isEmpty()) {
        error(QStringLiteral("请输入目标路径"));
        return;
    }
    // 按钮推送与拖放推送统一在此扣额度（拖放走本函数，两条口径一处收口，对齐 C#）。
    if (!kc::MembershipService::guardAndConsume(QStringLiteral("文件传输"),
                                                QStringLiteral("file.transfer")))
        return;
    setBusy(true);
    QThreadPool::globalInstance()->start(
        new LambdaTask([this, files, remote] { pushFilesCore(files, remote); }));
}

void FileTransferPage::pullFile()
{
    if (m_busy.loadAcquire() != 0) return;
    const QString remote = m_pullRemote->currentText().trimmed();
    if (remote.isEmpty()) {
        error(QStringLiteral("请输入设备文件路径"));
        return;
    }
    const QString local = QFileDialog::getSaveFileName(
        this, QStringLiteral("保存到"), QFileInfo(remote).fileName());
    if (local.isEmpty()) return;

    if (!kc::MembershipService::guardAndConsume(QStringLiteral("文件传输"),
                                                QStringLiteral("file.transfer")))
        return;
    setBusy(true);
    QThreadPool::globalInstance()->start(
        new LambdaTask([this, remote, local] { pullCore(remote, local); }));
}

void FileTransferPage::batchInstall()
{
    if (m_busy.loadAcquire() != 0) return;
    const QString dir = m_batchDir->text().trimmed();
    if (dir.isEmpty() || !QFileInfo::exists(dir)) {
        error(QStringLiteral("请选择有效的APK目录"));
        return;
    }
    if (!kc::MembershipService::guardAndConsume(QStringLiteral("文件传输"),
                                                QStringLiteral("file.transfer")))
        return;
    setBusy(true);
    QThreadPool::globalInstance()->start(
        new LambdaTask([this, dir] { batchInstallCore(dir); }));
}

void FileTransferPage::browseDevice()
{
    if (m_busy.loadAcquire() != 0) return;
    QString path = m_devicePath->text().trimmed();
    if (path.isEmpty()) path = QStringLiteral("/sdcard/");
    setBusy(true);
    QThreadPool::globalInstance()->start(
        new LambdaTask([this, path] { browseCore(path); }));
}

void FileTransferPage::refreshStorage()
{
    if (m_busy.loadAcquire() != 0) return;
    QThreadPool::globalInstance()->start(new LambdaTask([this] { storageCore(); }));
}

// ─────────────────────────────────────────────────────────────────────────────
//  线程池执行体
// ─────────────────────────────────────────────────────────────────────────────

void FileTransferPage::runAdbCore(const QString& adbArgs, const QString& desc, int timeoutMs)
{
    const qint64 started = QDateTime::currentMSecsSinceEpoch();

    logView()->beginOperation(QStringLiteral("adb %1").arg(adbArgs));
    PlatformToolsManager tools;
    if (!tools.ensureToolsExist()) {
        logView()->appendOperation(QStringLiteral("adb %1").arg(adbArgs), false);
        logError(QStringLiteral("[ADB] adb 不可用，请检查网络后重试"));
        runOnUi([this, desc] {
            error(QStringLiteral("adb 不可用，请检查网络后重试"));
            setProgress(false, QStringLiteral("adb 不可用"));
        });
    } else {
        runOnUi([this, desc] { setProgress(true, desc); });
        const auto r = tools.executeAdb(adbArgs, timeoutMs);
        logView()->appendOperation(QStringLiteral("adb %1").arg(adbArgs), r.success);
        if (!r.output.trimmed().isEmpty()) logInfo(r.output.trimmed());
        if (!r.error.trimmed().isEmpty()) logWarning(r.error.trimmed());
        if (!r.success) {
            logError(QStringLiteral("[ADB错误] %1 失败").arg(desc));
            runOnUi([this, desc] { error(QStringLiteral("%1 失败").arg(desc)); });
        }
    }

    const double seconds = (QDateTime::currentMSecsSinceEpoch() - started) / 1000.0;
    logView()->appendFooter(QStringLiteral("完成, 耗时: %1秒").arg(seconds, 0, 'f', 2));
    runOnUi([this, desc] {
        setProgress(false, QStringLiteral("%1 完成").arg(desc));
        setBusy(false);
    });
}

void FileTransferPage::pushFilesCore(const QStringList& files, const QString& remote)
{
    // C# DropZone：一批文件逐个 push，每个一条区段；进度行夹在中间。
    int succeeded = 0;
    for (int i = 0; i < files.size(); ++i) {
        const QString name = QFileInfo(files.at(i)).fileName();
        const QString desc = QStringLiteral("推送: %1 -> %2").arg(name, remote);
        logView()->appendSection(desc);

        const qint64 started = QDateTime::currentMSecsSinceEpoch();
        const QString args = QStringLiteral("push \"%1\" \"%2\"").arg(files.at(i), remote);
        logView()->beginOperation(QStringLiteral("adb %1").arg(args));

        PlatformToolsManager tools;
        bool ok = false;
        if (!tools.ensureToolsExist()) {
            logView()->appendOperation(QStringLiteral("adb %1").arg(args), false);
            logError(QStringLiteral("[ADB] adb 不可用，请检查网络后重试"));
        } else {
            runOnUi([this, i, total = files.size(), name] {
                setProgress(true, QStringLiteral("推送中 (%1/%2): %3").arg(i + 1).arg(total).arg(name));
            });
            const auto r = tools.executeAdb(args, 600000);
            logView()->appendOperation(QStringLiteral("adb %1").arg(args), r.success);
            if (!r.output.trimmed().isEmpty()) logInfo(r.output.trimmed());
            if (!r.error.trimmed().isEmpty()) logWarning(r.error.trimmed());
            ok = r.success;
        }
        if (ok) ++succeeded;

        const double seconds = (QDateTime::currentMSecsSinceEpoch() - started) / 1000.0;
        logView()->appendFooter(QStringLiteral("完成, 耗时: %1秒").arg(seconds, 0, 'f', 2));
    }

    const bool allOk = succeeded == files.size();
    runOnUi([this, succeeded, total = files.size(), remote, allOk] {
        setProgress(false, QStringLiteral("已推送 %1/%2 个文件到 %3").arg(succeeded).arg(total).arg(remote));
        if (allOk) success(QStringLiteral("已推送 %1 个文件到 %2").arg(total).arg(remote));
        else error(QStringLiteral("推送结束：成功 %1 / %2").arg(succeeded).arg(total));
        rememberHistory(m_pushRemote, remote);
        refreshStorage();
        setBusy(false);
    });
}

void FileTransferPage::pullCore(const QString& remote, const QString& local)
{
    runAdbCore(QStringLiteral("pull \"%1\" \"%2\"").arg(remote, local),
               QStringLiteral("拉取: %1 -> %2").arg(remote, local), 600000);
    // 历史记录要摸控件，过 runOnUi（runAdbCore 的收尾已在队列里，此处排队在其后）。
    runOnUi([this, remote] { rememberHistory(m_pullRemote, remote); });
}

void FileTransferPage::batchInstallCore(const QString& dir)
{
    // C#：Directory.GetFiles(dir, "*.apk")，逐个 install -r，按输出含 Success 计数。
    QDir apkDir(dir);
    const QFileInfoList apkFiles =
        apkDir.entryInfoList({ QStringLiteral("*.apk") }, QDir::Files, QDir::Name);
    if (apkFiles.isEmpty()) {
        runOnUi([this] {
            error(QStringLiteral("目录下没有 APK 文件"));
            setProgress(false, QStringLiteral("目录下没有 APK 文件"));
            setBusy(false);
        });
        return;
    }

    logInfo(QStringLiteral("[传输] 找到 %1 个APK文件").arg(apkFiles.size()));
    PlatformToolsManager tools;
    const bool haveTools = tools.ensureToolsExist();
    int succeeded = 0;

    for (int i = 0; i < apkFiles.size(); ++i) {
        const QString name = apkFiles.at(i).fileName();
        runOnUi([this, i, total = apkFiles.size(), name] {
            setProgress(true, QStringLiteral("安装中 (%1/%2): %3").arg(i + 1).arg(total).arg(name));
        });

        const QString desc = QStringLiteral("安装: %1").arg(name);
        logView()->appendSection(desc);
        const qint64 started = QDateTime::currentMSecsSinceEpoch();
        const QString args = QStringLiteral("install -r \"%1\"").arg(apkFiles.at(i).absoluteFilePath());
        logView()->beginOperation(QStringLiteral("adb %1").arg(args));

        bool ok = false;
        if (!haveTools) {
            logView()->appendOperation(QStringLiteral("adb %1").arg(args), false);
            logError(QStringLiteral("[ADB] adb 不可用，请检查网络后重试"));
        } else {
            const auto r = tools.executeAdb(args, 600000);
            logView()->appendOperation(QStringLiteral("adb %1").arg(args), r.success);
            if (!r.output.trimmed().isEmpty()) logInfo(r.output.trimmed());
            if (!r.error.trimmed().isEmpty()) logWarning(r.error.trimmed());
            ok = r.success && r.output.contains(QStringLiteral("Success"), Qt::CaseInsensitive);
            if (!ok) logWarning(QStringLiteral("[传输] %1 安装可能失败").arg(name));
        }
        if (ok) ++succeeded;

        const double seconds = (QDateTime::currentMSecsSinceEpoch() - started) / 1000.0;
        logView()->appendFooter(QStringLiteral("完成, 耗时: %1秒").arg(seconds, 0, 'f', 2));
    }

    runOnUi([this, succeeded, total = apkFiles.size()] {
        setProgress(false, QStringLiteral("安装结束：成功 %1 / %2").arg(succeeded).arg(total));
        if (succeeded == total) success(QStringLiteral("全部 %1 个 APK 安装完成").arg(total));
        else error(QStringLiteral("安装结束：成功 %1 / %2").arg(succeeded).arg(total));
        setBusy(false);
    });
}

void FileTransferPage::browseCore(const QString& path)
{
    const qint64 started = QDateTime::currentMSecsSinceEpoch();

    logView()->appendSection(QStringLiteral("浏览目录: %1").arg(path));
    logView()->beginOperation(QStringLiteral("adb shell ls -la \"%1\"").arg(path));

    PlatformToolsManager tools;
    QStringList lines;
    if (!tools.ensureToolsExist()) {
        logView()->appendOperation(QStringLiteral("adb shell ls -la \"%1\"").arg(path), false);
        logError(QStringLiteral("[ADB] adb 不可用，请检查网络后重试"));
    } else {
        const auto r = tools.executeAdb(
            QStringLiteral("shell ls -la \"%1\"").arg(path), 600000);
        logView()->appendOperation(QStringLiteral("adb shell ls -la \"%1\"").arg(path), r.success);
        if (r.success && !r.output.trimmed().isEmpty()) {
            for (const QString& raw : r.output.split(QLatin1Char('\n'))) {
                const QString line = raw.trimmed();
                if (!line.isEmpty()) lines.append(line);
            }
        } else if (!r.error.trimmed().isEmpty()) {
            logWarning(r.error.trimmed());
        }
    }

    const double seconds = (QDateTime::currentMSecsSinceEpoch() - started) / 1000.0;
    logView()->appendFooter(QStringLiteral("完成, 耗时: %1秒").arg(seconds, 0, 'f', 2));
    runOnUi([this, lines] {
        m_deviceFiles->clear();
        const QColor fg = ThemeManager::instance().color(ColorToken::Text);
        for (const QString& line : lines) {
            auto* item = new QListWidgetItem(line);
            item->setForeground(fg);
            m_deviceFiles->addItem(item);
        }
        setBusy(false);
    });
}

void FileTransferPage::storageCore()
{
    PlatformToolsManager tools;
    QString freeText;
    if (tools.ensureToolsExist()) {
        // df 默认 1K 块：Filesystem 1K-blocks Used Available Use% Mounted on。
        const auto r = tools.executeAdb(
            QStringLiteral("shell df /storage/emulated/0"), 15000);
        if (r.success) {
            for (const QString& raw : r.output.split(QLatin1Char('\n'))) {
                if (!raw.contains(QStringLiteral("/storage/emulated"))) continue;
                const QStringList cols =
                    raw.trimmed().split(QRegularExpression(QStringLiteral("\\s+")));
                if (cols.size() < 4) continue;
                bool ok = false;
                const qint64 availKb = cols.at(3).toLongLong(&ok);
                if (!ok || availKb < 0) continue;
                const double gb = availKb / 1024.0 / 1024.0;
                freeText = QStringLiteral("%1 GB 可用").arg(gb, 0, 'f', 2);
                break;
            }
        }
    }
    if (freeText.isEmpty()) freeText = QStringLiteral("未知");
    runOnUi([this, freeText] { m_storageValue->setText(freeText); });
}

// ─────────────────────────────────────────────────────────────────────────────
//  忙碌闸门 / 进度 / 历史记录
// ─────────────────────────────────────────────────────────────────────────────

void FileTransferPage::setBusy(bool busy)
{
    m_busy.storeRelease(busy ? 1 : 0);
    for (QPushButton* b : m_busyButtons) {
        if (b) b->setEnabled(!busy);
    }
}

void FileTransferPage::setProgress(bool busy, const QString& text)
{
    if (busy) {
        m_progressBar->setRange(0, 0);   // 不确定模式（C# IsIndeterminate）
    } else {
        m_progressBar->setRange(0, 100);
        m_progressBar->setValue(100);
    }
    m_progressText->setText(text);
}

void FileTransferPage::rememberHistory(QComboBox* combo, const QString& text)
{
    if (!combo || text.isEmpty()) return;
    const int existing = combo->findText(text);
    if (existing >= 0) combo->removeItem(existing);
    combo->insertItem(0, text);
    while (combo->count() > 10) combo->removeItem(combo->count() - 1);
    combo->setCurrentText(text);
}

} // namespace kc::ui
