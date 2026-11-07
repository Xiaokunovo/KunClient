#include "ui/pages/CloudDriverPage.h"

#include "kc/config/AppStatePaths.h"
#include "kc/config/ClientConfig.h"
#include "kc/net/ApiClient.h"
#include "kc/tools/ZipReader.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/NotificationBar.h"

#include <QDateTime>
#include <QDesktopServices>
#include <QDir>
#include <QFile>
#include <QFileDialog>
#include <QFileInfo>
#include <QFrame>
#include <QHBoxLayout>
#include <QHeaderView>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QLabel>
#include <QPointer>
#include <QProgressBar>
#include <QPushButton>
#include <QRunnable>
#include <QSettings>
#include <QSignalBlocker>
#include <QStyledItemDelegate>
#include <QTableWidget>
#include <QTableWidgetItem>
#include <QThreadPool>
#include <QUrl>
#include <QVBoxLayout>

#include <functional>
#include <utility>

namespace kc::ui {
namespace {

/// 把一段函数体丢进全局线程池（等价 C# 的 Task.Run；与本工程其它页同款）。
/// 🔴 只用来跑**阻塞**工作（这里只有 zip 解压）。ApiClient 是异步模型，
///    丢进线程池会因为 worker 线程没有事件循环而永远收不到回调。
class LambdaTask : public QRunnable {
public:
    explicit LambdaTask(std::function<void()> fn) : m_fn(std::move(fn)) { setAutoDelete(true); }
    void run() override
    {
        if (m_fn) m_fn();
    }

private:
    std::function<void()> m_fn;
};

constexpr int kColName = 0;
constexpr int kColSize = 1;
constexpr int kColUpdated = 2;
constexpr int kColAction = 3;

/// 行高定死 34。项目踩过的坑：QSS 的 min-height 只是下限，压不动 QTableWidget
/// 按内容算出来的行高 —— 行里塞了「下载」按钮之后，行高会跟着按钮 sizeHint 一起长，
/// 整张表变成一行 40+ 的胖表。用 delegate 的 sizeHint 定死才可靠
/// （与 MainWindow 的 CompactRowDelegate 同一套路）。
class FixedRowDelegate final : public QStyledItemDelegate {
public:
    explicit FixedRowDelegate(int rowHeight, QObject* parent = nullptr)
        : QStyledItemDelegate(parent), m_rowHeight(rowHeight)
    {
    }

    QSize sizeHint(const QStyleOptionViewItem& option, const QModelIndex& index) const override
    {
        QSize size = QStyledItemDelegate::sizeHint(option, index);
        size.setHeight(m_rowHeight);
        return size;
    }

private:
    int m_rowHeight = 34;
};

/// 服务端下发的文件名直接当本地文件名用之前，先摘掉路径成分。
/// 为什么：清单来自服务器，一个带 `../` 或绝对路径的 name 会把文件写到下载目录
/// 之外（服务端今天不会这么发，不代表以后不会 —— 客户端不该把这种假设带进来）。
QString safeFileName(const QString& raw)
{
    QString name = raw;
    name.replace(QLatin1Char('\\'), QLatin1Char('/'));
    name = name.section(QLatin1Char('/'), -1).trimmed();
    if (name.isEmpty() || name == QLatin1String(".") || name == QLatin1String(".."))
        return QStringLiteral("driver-download");
    // Windows 文件名非法字符：留着会让 open() 直接失败，报错还很难懂。
    static const QString kIllegal = QStringLiteral("<>:\"|?*");
    for (const QChar ch : kIllegal) name.remove(ch);
    return name;
}

/// 进度回调节流（C# D12 同款，150ms）：高速链路上每个数据块都刷一次 UI，
/// 每秒几十次布局/重绘纯属浪费，还会和下载本身抢 CPU。
constexpr qint64 kProgressThrottleMs = 150;

} // namespace

CloudDriverPage::CloudDriverPage(QWidget* parent)
    : BasePage(parent)
{
    setTitle(QStringLiteral("云端驱动"));
    m_downloadDir = defaultDownloadDir();
    buildUi();
    updateDirLabel();

    // 构造函数只建对象、不发请求（单测会建窗但不 show()，发请求 = 让测试去联网）。
    // ApiClient 本身是 QNetworkAccessManager 的壳，构造不联网。
    m_api = new kc::net::ApiClient(this);
    m_api->setBaseUrl(kc::ClientConfig::ServerUrl());
}

CloudDriverPage::~CloudDriverPage() = default;

// ─────────────────────────────────────────────────────────────────────────────
//  界面
// ─────────────────────────────────────────────────────────────────────────────

void CloudDriverPage::buildUi()
{
    auto* root = new QVBoxLayout(this);
    root->setContentsMargins(16, 14, 16, 14);
    root->setSpacing(10);

    m_notify = new NotificationBar(this);
    m_notify->hide();
    registerNotifyBar(m_notify);
    root->addWidget(m_notify);

    // 本页有 #card，**不能**开 setGlassSheet（玻璃叠玻璃，见 BasePage 的注释）。
    auto addCard = [this, root](const QString& title) -> QVBoxLayout* {
        auto* card = new QFrame(this);
        card->setObjectName(QStringLiteral("card"));
        card->setFrameShape(QFrame::StyledPanel);
        auto* cardLayout = new QVBoxLayout(card);
        cardLayout->setContentsMargins(14, 12, 14, 12);
        cardLayout->setSpacing(8);

        auto* header = new QLabel(title, card);
        header->setObjectName(QStringLiteral("groupHeader"));
        cardLayout->addWidget(header);

        auto* body = new QVBoxLayout;
        body->setSpacing(8);
        cardLayout->addLayout(body);
        root->addWidget(card);
        return body;
    };

    // ── 卡 1：云端驱动列表 ────────────────────────────────────────────────
    QVBoxLayout* listBody = addCard(QStringLiteral("云端驱动列表"));

    {
        auto* toolRow = new QHBoxLayout;
        toolRow->setSpacing(8);
        toolRow->addStretch(1);
        m_refreshButton = new QPushButton(QStringLiteral("刷新列表"), this);
        m_refreshButton->setCursor(Qt::PointingHandCursor);
        connect(m_refreshButton, &QPushButton::clicked, this, [this] { loadList(); });
        toolRow->addWidget(m_refreshButton);
        listBody->addLayout(toolRow);
    }

    // 空态 / 加载中 / 失败提示：与表格**互斥显隐**（C# 的 SetEmpty 同语义）。
    // 🔴 本页私有实现，不依赖 BasePage 的任何新能力 —— 公共基类不因一个页面而改。
    m_empty = new QLabel(this);
    m_empty->setObjectName(QStringLiteral("emptyState"));
    m_empty->setAlignment(Qt::AlignCenter);
    m_empty->setWordWrap(true);
    m_empty->hide();
    listBody->addWidget(m_empty, 1);

    m_table = new QTableWidget(this);
    m_table->setColumnCount(4);
    m_table->setHorizontalHeaderLabels({ QStringLiteral("名称"), QStringLiteral("大小"),
                                         QStringLiteral("更新时间"), QStringLiteral("操作") });
    m_table->verticalHeader()->setVisible(false);
    m_table->setSelectionBehavior(QAbstractItemView::SelectRows);
    m_table->setSelectionMode(QAbstractItemView::SingleSelection);
    m_table->setEditTriggers(QAbstractItemView::NoEditTriggers);
    m_table->setWordWrap(false);
    m_table->setAlternatingRowColors(true);
    m_table->setShowGrid(false);
    m_table->horizontalHeader()->setSectionResizeMode(kColName, QHeaderView::Stretch);
    m_table->horizontalHeader()->setSectionResizeMode(kColSize, QHeaderView::Fixed);
    m_table->horizontalHeader()->setSectionResizeMode(kColUpdated, QHeaderView::Fixed);
    m_table->horizontalHeader()->setSectionResizeMode(kColAction, QHeaderView::Fixed);
    m_table->setColumnWidth(kColSize, 96);
    m_table->setColumnWidth(kColUpdated, 140);
    m_table->setColumnWidth(kColAction, 96);
    m_table->setItemDelegate(new FixedRowDelegate(34, m_table));
    m_table->verticalHeader()->setDefaultSectionSize(34);
    listBody->addWidget(m_table, 1);

    // ── 卡 2：下载 ────────────────────────────────────────────────────────
    QVBoxLayout* downloadBody = addCard(QStringLiteral("下载"));

    {
        // 下载目录：一行「键 + 路径 + 更改… + 打开文件夹」。
        auto* dirRow = new QHBoxLayout;
        dirRow->setSpacing(8);
        auto* dirKey = new QLabel(QStringLiteral("保存到:"), this);
        dirKey->setObjectName(QStringLiteral("statusLabel"));
        dirRow->addWidget(dirKey);

        m_dirLabel = new QLabel(this);
        m_dirLabel->setObjectName(QStringLiteral("statusValue"));
        m_dirLabel->setTextInteractionFlags(Qt::TextSelectableByMouse);
        // 路径可能很长：让它吃掉剩余宽度，超长时由布局压缩而不是撑破卡片。
        m_dirLabel->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Preferred);
        dirRow->addWidget(m_dirLabel, 1);

        auto* change = new QPushButton(QStringLiteral("更改…"), this);
        change->setCursor(Qt::PointingHandCursor);
        connect(change, &QPushButton::clicked, this, [this] { chooseDownloadDir(); });
        dirRow->addWidget(change);

        auto* open = new QPushButton(QStringLiteral("打开文件夹"), this);
        open->setCursor(Qt::PointingHandCursor);
        connect(open, &QPushButton::clicked, this, [this] { openDownloadDir(); });
        dirRow->addWidget(open);

        downloadBody->addLayout(dirRow);
    }

    m_progress = new QProgressBar(this);
    m_progress->setRange(0, 100);
    m_progress->setValue(0);
    m_progress->setTextVisible(false);
    downloadBody->addWidget(m_progress);

    m_progressText = new QLabel(QStringLiteral("等待下载"), this);
    m_progressText->setObjectName(QStringLiteral("statusValue"));
    m_progressText->setWordWrap(true);
    downloadBody->addWidget(m_progressText);

    auto* hint = new QLabel(
        QStringLiteral("驱动包由服务器统一提供，zip 会自动解压到同名文件夹。"
                       "安装驱动会改动系统驱动库，本工具不代为执行 —— 请确认来源后再装。"),
        this);
    hint->setObjectName(QStringLiteral("settingsHint"));
    hint->setWordWrap(true);
    downloadBody->addWidget(hint);
}

// ─────────────────────────────────────────────────────────────────────────────
//  列表
// ─────────────────────────────────────────────────────────────────────────────

void CloudDriverPage::onActivated()
{
    // 首次进页才自动拉一次：外壳切页会把页面缓存常驻，每次切回都打服务器
    // 既慢又白烧握手额度（服务端握手限 30 次/小时/IP）。
    if (m_loadedOnce) return;
    m_loadedOnce = true;
    loadList();
}

void CloudDriverPage::loadList()
{
    if (m_busy) return;
    setBusy(true);
    showEmptyState(QStringLiteral("正在从服务器获取驱动列表…"));
    ++m_generation;
    const int generation = m_generation;

    // 先握手再取清单（与 ApiClient 头文件的口径一致）。清单端点本身是公开的，
    // 握手失败不该把页面卡死 —— 照 UpdateService 的做法：记一笔，继续请求。
    if (m_api->signedIn()) {
        requestList(generation);
        return;
    }
    // QPointer 守卫：页面可能在握手返回前被销毁（窗口关闭 / 外壳析构）。
    QPointer<CloudDriverPage> guard(this);
    m_api->handshake([guard, generation](bool ok, const QString& handshakeError) {
        if (guard.isNull() || generation != guard->m_generation) return;
        if (!ok) {
            // 不弹窗、不红字：公开端点仍能拉到清单，只是这次没签名。
            // 真正的失败会在下面的 GET 里以更准确的原因暴露。
            qWarning("[cloud] 握手失败（仍尝试获取驱动列表）：%s", qUtf8Printable(handshakeError));
        }
        guard->requestList(generation);
    });
}

void CloudDriverPage::requestList(int generation)
{
    // QPointer 守卫：GET 回来时页面可能已经没了（窗口关闭 / 外壳析构）。
    QPointer<CloudDriverPage> guard(this);
    m_api->get(QStringLiteral("/api/v2/packages/drivers"),
               [guard, generation](const kc::net::ApiResult& result) {
        if (guard.isNull() || generation != guard->m_generation) return;   // 过期响应直接丢

        if (!result.ok) {
            // 签名会话过期时重来一轮：ApiClient::signedIn() 只看「有没有」，
            // 看不出过期，服务端会在签名校验这一步回 401。
            if (result.errorCode == QLatin1String("SIG_SESSION_EXPIRED")
                || result.errorCode == QLatin1String("SIG_REQUIRED")
                || result.errorCode == QLatin1String("SIG_INVALID")) {
                guard->m_api->handshake([guard, generation](bool, const QString&) {
                    if (guard.isNull() || generation != guard->m_generation) return;
                    guard->requestList(generation);
                });
                return;
            }
            const QString why = result.error.isEmpty()
                                    ? QStringLiteral("获取驱动列表失败")
                                    : QStringLiteral("获取驱动列表失败：%1").arg(result.error);
            guard->showEmptyState(why);
            guard->error(why);
            guard->setBusy(false);
            return;
        }

        const QJsonDocument doc = QJsonDocument::fromJson(result.body);
        if (!doc.isObject()) {
            const QString why = QStringLiteral("服务器返回格式异常");
            guard->showEmptyState(why);
            guard->error(why);
            guard->setBusy(false);
            return;
        }

        const QJsonObject root = doc.object();
        if (!root.value(QStringLiteral("success")).toBool()) {
            const QString why = root.value(QStringLiteral("message"))
                                    .toString(QStringLiteral("服务器返回失败"));
            guard->showEmptyState(why);
            guard->error(why);
            guard->setBusy(false);
            return;
        }

        QVector<DriverItem> items;
        const QJsonArray data = root.value(QStringLiteral("data")).toArray();
        items.reserve(data.size());
        for (const QJsonValue& value : data) {
            const QJsonObject object = value.toObject();
            DriverItem item;
            item.name = object.value(QStringLiteral("name")).toString();
            if (item.name.isEmpty()) continue;   // 无名条目没法落盘，直接跳过
            item.size = static_cast<qint64>(object.value(QStringLiteral("size")).toDouble());
            item.url = object.value(QStringLiteral("url")).toString();
            item.updatedAt = object.value(QStringLiteral("updatedAt")).toString();
            items.push_back(item);
        }

        guard->applyItems(items);
        guard->setBusy(false);
    });
}

void CloudDriverPage::applyItems(const QVector<DriverItem>& items)
{
    m_items = items;

    // 灌表期间挡住选中信号（清表会触发 itemSelectionChanged）。
    const QSignalBlocker blocker(m_table);
    m_table->clearContents();
    m_table->setRowCount(m_items.size());

    const QColor textColor = ThemeManager::instance().color(ColorToken::Text);
    const QColor mutedColor = ThemeManager::instance().color(ColorToken::TextMuted);

    for (int row = 0; row < m_items.size(); ++row) {
        const DriverItem& item = m_items.at(row);

        auto* nameItem = new QTableWidgetItem(item.name);
        nameItem->setToolTip(item.name);
        nameItem->setForeground(textColor);
        m_table->setItem(row, kColName, nameItem);

        auto* sizeItem = new QTableWidgetItem(formatSize(item.size));
        sizeItem->setForeground(mutedColor);
        sizeItem->setTextAlignment(Qt::AlignRight | Qt::AlignVCenter);
        m_table->setItem(row, kColSize, sizeItem);

        auto* updatedItem = new QTableWidgetItem(formatUpdated(item.updatedAt));
        updatedItem->setForeground(mutedColor);
        m_table->setItem(row, kColUpdated, updatedItem);

        auto* download = new QPushButton(QStringLiteral("下载"), m_table);
        download->setObjectName(QStringLiteral("primaryButton"));
        download->setCursor(Qt::PointingHandCursor);
        // 行号在回调里**现查**没用：刷新会整表重建，闭包里的 row 会指向新表的同一行。
        // 但按钮本身就是那一行的，用 indexOf 反查最稳（表行数不大，O(n) 可接受）。
        connect(download, &QPushButton::clicked, this, [this, download] {
            for (int r = 0; r < m_table->rowCount(); ++r) {
                if (m_table->cellWidget(r, kColAction) == download) {
                    startDownload(r);
                    return;
                }
            }
        });
        m_table->setCellWidget(row, kColAction, download);
    }

    showEmptyState(m_items.isEmpty()
                       ? QStringLiteral("暂无云端驱动 —— 服务器上还没有可下载的驱动包。")
                       : QString());
}

void CloudDriverPage::showEmptyState(const QString& message)
{
    const bool empty = !message.isEmpty();
    if (empty) m_empty->setText(message);
    m_empty->setVisible(empty);
    m_table->setVisible(!empty);
}

// ─────────────────────────────────────────────────────────────────────────────
//  下载
// ─────────────────────────────────────────────────────────────────────────────

void CloudDriverPage::startDownload(int row)
{
    if (m_busy) return;
    if (row < 0 || row >= m_items.size()) return;

    const DriverItem item = m_items.at(row);
    if (item.url.isEmpty()) {
        error(QStringLiteral("这条驱动没有下载地址，请刷新列表后重试"));
        return;
    }

    QDir().mkpath(m_downloadDir);
    QString target = QDir(m_downloadDir).filePath(safeFileName(item.name));

    // 同名文件已存在就换一个名字，别静默覆盖（用户可能改过里面的东西）。
    if (QFileInfo::exists(target)) {
        const QFileInfo info(target);
        const QString stamp = QDateTime::currentDateTime().toString(QStringLiteral("yyyyMMdd-HHmmss"));
        target = QDir(m_downloadDir)
                     .filePath(info.completeBaseName() + QLatin1Char('-') + stamp
                               + (info.suffix().isEmpty() ? QString()
                                                          : QLatin1Char('.') + info.suffix()));
    }

    m_progress->setValue(0);
    m_progressText->setText(QStringLiteral("连接中…"));
    m_progressClock.start();
    m_lastProgressMs = 0;
    setBusy(true);

    // 🔴 ApiClient::download 是**异步**的：在 UI 线程调用，进度与完成回调都在
    //    UI 线程回来，所以这里不需要 runOnUi，也绝不能塞进 QThreadPool。
    //    url 给相对路径即可 —— ApiClient 内部会拼 baseUrl。
    //
    // 🔴 回调必须用 QPointer 守卫，不能直接捕 this：页面是按页签缓存常驻的，
    //    但窗口关闭 / 外壳析构时页面会比下载先没 —— 裸 this 的回调回来就是野指针。
    //    （ApiClient 自己的 lambda 只捕 reply，不认页面生命周期。）
    QPointer<CloudDriverPage> guard(this);
    // 2026-11-05 加速：驱动包十几 MB，改用 downloadChunked（HTTP/1.1 + 4 段并发
    // Range，阻塞部分在 worker 线程跑，progress/done 仍回 UI 线程）。
    m_api->downloadChunked(
        item.url, target,
        [guard](qint64 received, qint64 total) {
            if (guard.isNull()) return;
            guard->applyDownloadProgress(received, total);
        },
        [guard, item, target](const kc::net::ApiResult& result) {
            if (guard.isNull()) return;
            if (!result.ok) {
                guard->finishDownload(item, target, false,
                                      result.error.isEmpty() ? QStringLiteral("下载失败")
                                                             : result.error);
                return;
            }
            // 落到磁盘上的可能是个 zip：解压是阻塞活，交给线程池。
            if (target.endsWith(QLatin1String(".zip"), Qt::CaseInsensitive)) {
                guard->extractZipAsync(target, item);
                return;
            }
            guard->finishDownload(item, target, true, QString());
        });
}

void CloudDriverPage::applyDownloadProgress(qint64 received, qint64 total)
{
    // 节流：见 kProgressThrottleMs 的注释。
    const qint64 now = m_progressClock.isValid() ? m_progressClock.elapsed() : 0;
    if (now - m_lastProgressMs < kProgressThrottleMs) return;
    m_lastProgressMs = now;

    if (total > 0) {
        m_progress->setValue(static_cast<int>(received * 100 / total));
        m_progressText->setText(QStringLiteral("%1 / %2")
                                    .arg(formatSize(received), formatSize(total)));
    } else {
        // 服务端没给 Content-Length（chunked）时只能报已收字节。
        m_progressText->setText(QStringLiteral("已下载 %1").arg(formatSize(received)));
    }
}

void CloudDriverPage::finishDownload(const DriverItem& item, const QString& localPath,
                                     bool ok, const QString& failure)
{
    setBusy(false);
    if (ok) {
        m_progress->setValue(100);
        m_progressText->setText(QStringLiteral("完成：%1").arg(QFileInfo(localPath).fileName()));
        success(QStringLiteral("已下载：%1").arg(item.name));
        return;
    }
    m_progress->setValue(0);
    m_progressText->setText(QStringLiteral("失败：%1").arg(failure));
    error(QStringLiteral("下载失败：%1").arg(failure));
    // 半截文件留着只会让用户以为下载成功了 —— 失败即清。
    if (QFileInfo::exists(localPath)) QFile::remove(localPath);
}

void CloudDriverPage::extractZipAsync(const QString& zipPath, const DriverItem& item)
{
    m_progressText->setText(QStringLiteral("下载完成，正在解压…"));

    // 🔴 解压是阻塞活（整包读进内存 + 逐条目展开），必须离开 UI 线程。
    //    guard 是 QPointer：页面在解压期间被销毁时，回调直接丢弃，不会摸空指针。
    QPointer<CloudDriverPage> guard(this);
    const QString dir = m_downloadDir;
    QThreadPool::globalInstance()->start(new LambdaTask([guard, zipPath, item, dir] {
        QString extractError;
        int files = 0;
        bool extracted = false;

        QFile file(zipPath);
        if (file.open(QIODevice::ReadOnly)) {
            const QByteArray bytes = file.readAll();
            file.close();

            kc::tools::ZipReader reader;
            if (reader.open(bytes, &extractError)) {
                const QString folder = QDir(dir).filePath(QFileInfo(zipPath).completeBaseName());
                files = reader.extractTo(folder, QStringList(), &extractError);
                extracted = files > 0;
            }
            // 解不开不算下载失败：文件本身是好的，只是不是合法 zip（保留原包）。
        } else {
            extractError = QStringLiteral("无法读取下载的文件");
        }

        if (guard.isNull()) return;
        guard->runOnUi([guard, extracted, files, extractError, zipPath, item] {
            if (guard.isNull()) return;
            if (extracted) {
                guard->m_progress->setValue(100);
                guard->m_progressText->setText(
                    QStringLiteral("完成：已解压 %1 个文件").arg(files));
                guard->success(QStringLiteral("已下载并解压：%1").arg(item.name));
                guard->setBusy(false);
                return;
            }
            // 解压失败但下载成功：保留原包，提示用户自己解开。
            guard->finishDownload(item, zipPath, true, QString());
            if (!extractError.isEmpty())
                guard->m_progressText->setText(QStringLiteral("完成（解压失败：%1）").arg(extractError));
        });
    }));
}

// ─────────────────────────────────────────────────────────────────────────────
//  目录 / 杂项
// ─────────────────────────────────────────────────────────────────────────────

void CloudDriverPage::chooseDownloadDir()
{
    const QString dir = QFileDialog::getExistingDirectory(
        this, QStringLiteral("选择驱动下载目录"), m_downloadDir);
    if (dir.isEmpty()) return;
    m_downloadDir = dir;
    QSettings().setValue(QStringLiteral("cloudDriver/downloadDir"), dir);
    updateDirLabel();
}

void CloudDriverPage::openDownloadDir()
{
    QDir().mkpath(m_downloadDir);
    if (!QDesktopServices::openUrl(QUrl::fromLocalFile(m_downloadDir)))
        error(QStringLiteral("打开文件夹失败：%1").arg(QDir::toNativeSeparators(m_downloadDir)));
}

void CloudDriverPage::updateDirLabel()
{
    if (m_dirLabel) m_dirLabel->setText(QDir::toNativeSeparators(m_downloadDir));
}

void CloudDriverPage::setBusy(bool busy)
{
    m_busy = busy;
    if (m_refreshButton) m_refreshButton->setEnabled(!busy);
    setRowButtonsEnabled(!busy);
}

void CloudDriverPage::setRowButtonsEnabled(bool enabled)
{
    if (!m_table) return;
    for (int row = 0; row < m_table->rowCount(); ++row) {
        if (auto* button = qobject_cast<QPushButton*>(m_table->cellWidget(row, kColAction)))
            button->setEnabled(enabled);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  格式化
// ─────────────────────────────────────────────────────────────────────────────

QString CloudDriverPage::formatSize(qint64 bytes)
{
    if (bytes <= 0) return QStringLiteral("-");
    // 单位是纯 ASCII 常量，fromLatin1 就够；中文文案一律走 QStringLiteral。
    static const char* const kUnits[] = { "B", "KB", "MB", "GB", "TB" };
    double value = static_cast<double>(bytes);
    int unit = 0;
    while (value >= 1024.0 && unit < 4) {
        value /= 1024.0;
        ++unit;
    }
    // 大数不带小数位（13716164 → "13.08 MB"），小单位保留两位，读数不糊。
    const int decimals = value >= 100.0 ? 0 : (value >= 10.0 ? 1 : 2);
    return QStringLiteral("%1 %2")
        .arg(QString::number(value, 'f', decimals), QString::fromLatin1(kUnits[unit]));
}

QString CloudDriverPage::formatUpdated(const QString& iso)
{
    if (iso.isEmpty()) return QStringLiteral("-");
    // 服务端给的是 ISO8601（带毫秒与 Z）。两种格式都试，都失败就原样显示 ——
    // 显示原始时间戳，也比显示 "-" 让人误以为「没有更新时间」强。
    QDateTime dt = QDateTime::fromString(iso, Qt::ISODateWithMs);
    if (!dt.isValid()) dt = QDateTime::fromString(iso, Qt::ISODate);
    if (!dt.isValid()) return iso;
    return dt.toLocalTime().toString(QStringLiteral("yyyy-MM-dd HH:mm"));
}

QString CloudDriverPage::defaultDownloadDir()
{
    // 用户上次选过的目录优先；否则落到状态目录的 cache 下。
    const QString saved =
        QSettings().value(QStringLiteral("cloudDriver/downloadDir")).toString().trimmed();
    if (!saved.isEmpty()) return saved;
    // 🔴 不能用 %LOCALAPPDATA%\KunClient：那个目录**退出即被清理**，
    //    下好的驱动下次启动就没了（见 kc/config/AppStatePaths.h 头注释）。
    return kc::AppStatePaths::Cache(QStringLiteral("drivers"));
}

} // namespace kc::ui
