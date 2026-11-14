#include "ui/pages/Y700DownloadPage.h"

#include "kc/auth/MembershipService.h"
#include "kc/root/Y700Resources.h"
#include "kc/y700/NdmEngine.h"
#include "kc/y700/SevenZip.h"
#include "ui/dialogs/ThemedMessageBox.h"
#include "ui/widgets/LogView.h"
#include "ui/widgets/NotificationBar.h"
#include "ui/widgets/UiKit.h"

#include <QComboBox>
#include <QDesktopServices>
#include <QDir>
#include <QFileDialog>
#include <QFileInfo>
#include <QFontMetrics>
#include <QFrame>
#include <QHBoxLayout>
#include <QHeaderView>
#include <QLabel>
#include <QLineEdit>
#include <QMetaObject>
#include <QPair>
#include <QPointer>
#include <QProgressBar>
#include <QStackedWidget>
#include <QPushButton>
#include <QRunnable>
#include <QResizeEvent>
#include <QSettings>
#include <QSignalBlocker>
#include <QStyle>
#include <QTableWidget>
#include <QTableWidgetItem>
#include <QThread>
#include <QThreadPool>
#include <QUrl>
#include <QVBoxLayout>

#include <functional>
#include <utility>

namespace kc::ui {
namespace {

/// 把一段函数体丢进全局线程池（等价 C# 的 Task.Run；与本工程其它页同款）。
class LambdaTask : public QRunnable {
public:
    explicit LambdaTask(std::function<void()> fn) : m_fn(std::move(fn)) { setAutoDelete(true); }
    void run() override { m_fn(); }

private:
    std::function<void()> m_fn;
};

QString settingsDownloadDir()
{
    return QSettings().value(QStringLiteral("y700Download/downloadDir")).toString().trimmed();
}

QString settingsExtractDir()
{
    return QSettings().value(QStringLiteral("y700Download/extractDir")).toString().trimmed();
}

} // namespace

Y700DownloadPage::Y700DownloadPage(QWidget* parent)
    : BasePage(parent)
    , m_alive(std::make_shared<std::atomic_bool>(true))
{
    setTitle(QStringLiteral("Y700 固件下载"));

    m_downloadDir = settingsDownloadDir();
    if (m_downloadDir.isEmpty()) m_downloadDir = kc::y700::DownloadCatalog::defaultDownloadDir();
    m_extractParent = settingsExtractDir();
    if (m_extractParent.isEmpty()) m_extractParent = kc::y700::SevenZip::defaultOutputDir();

    buildUi();
    refreshControls();
}

Y700DownloadPage::~Y700DownloadPage()
{
    // 线程是 detached 的（QThread::create + 自 deleteLater）：这里只撤回回调许可 +
    // 置取消位，绝不在析构里 wait（下载/解压可能长达数小时，会把退出卡死）。
    if (m_alive) m_alive->store(false, std::memory_order_relaxed);
    if (m_cancel) m_cancel->store(true, std::memory_order_relaxed);
}

// ─────────────────────────────────────────────────────────────────────────────
//  界面
// ─────────────────────────────────────────────────────────────────────────────
void Y700DownloadPage::buildUi()
{
    auto* root = new QVBoxLayout(this);
    root->setContentsMargins(16, 12, 16, 10);
    root->setSpacing(16);

    m_notify = new NotificationBar(this);
    m_notify->hide();
    registerNotifyBar(m_notify);
    root->addWidget(m_notify);

    auto makeKeyLabel = [](const QString& text, QWidget* parent) {
        auto* label = new QLabel(text, parent);
        label->setObjectName(QStringLiteral("fieldLabel"));
        return label;
    };

    // ── 顶部条：下载目录（标题与路径同一行，省一整行高度）──────────────────
    {
        auto* card = new Card(QString(), this);
        auto* row = new QHBoxLayout;
        row->setSpacing(10);
        auto* header = new QLabel(QStringLiteral("下载目录"), card->body());
        header->setObjectName(QStringLiteral("cardTitle"));
        row->addWidget(header);

        m_downloadDirLabel = new QLabel(QDir::toNativeSeparators(m_downloadDir), card->body());
        m_downloadDirLabel->setObjectName(QStringLiteral("statusValue"));
        m_downloadDirLabel->setTextInteractionFlags(Qt::TextSelectableByMouse);
        m_downloadDirLabel->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Preferred);
        m_downloadDirLabel->setToolTip(QDir::toNativeSeparators(m_downloadDir));
        row->addWidget(m_downloadDirLabel, 1);

        m_browseDownloadDirButton = new QPushButton(QStringLiteral("更改…"), card->body());
        setButtonRole(m_browseDownloadDirButton, ButtonRole::Ghost, /*small=*/true);
        m_openDownloadDirButton = new QPushButton(QStringLiteral("打开目录"), card->body());
        setButtonRole(m_openDownloadDirButton, ButtonRole::Ghost, /*small=*/true);
        m_reloadResourcesButton = new QPushButton(QStringLiteral("校验资源"), card->body());
        setButtonRole(m_reloadResourcesButton, ButtonRole::Secondary, /*small=*/true);
        m_reloadResourcesButton->setToolTip(
            QStringLiteral("重新读取内置 y700root 资源清单，并校验下载目录 / NDM / 7-Zip 资源。"));
        row->addWidget(m_browseDownloadDirButton);
        row->addWidget(m_openDownloadDirButton);
        row->addWidget(m_reloadResourcesButton);
        card->bodyLayout()->addLayout(row);
        root->addWidget(card);
    }

    // ── 主体：左「可用固件」/ 右「本地已下载」（1152 宽下两栏也放得下）────
    auto* bodyRow = new QHBoxLayout;
    bodyRow->setSpacing(16);

    // ① 可用固件（可滚表）
    auto* listCard = new Card(QStringLiteral("可用固件"), this);
    listCard->setSubtitle(QStringLiteral("内置目录里的官方包 / 移植包"));
    auto* listBody = listCard->bodyLayout();

    m_catalogStatusLabel = new QLabel(QStringLiteral("正在读取内置下载目录…"), listCard->body());
    m_catalogStatusLabel->setObjectName(QStringLiteral("statusValue"));
    m_catalogStatusLabel->setWordWrap(true);
    m_catalogStatusLabel->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Preferred);
    listBody->addWidget(m_catalogStatusLabel);

    auto* categoryRow = new QHBoxLayout;
    categoryRow->setSpacing(8);
    categoryRow->addWidget(makeKeyLabel(QStringLiteral("分类"), listCard->body()));
    m_categoryCombo = new QComboBox(listCard->body());
    m_categoryCombo->setMinimumWidth(200);
    m_categoryCombo->setToolTip(QStringLiteral(
        "官方包按四代、五代、无极分别列出；这里只选择下载来源，刷机前仍需核对机型与解压后的文件。"));
    categoryRow->addWidget(m_categoryCombo);
    categoryRow->addStretch();
    listBody->addLayout(categoryRow);

    m_table = new QTableWidget(listCard->body());
    m_table->setObjectName(QStringLiteral("y700DownloadTable"));
    m_table->setColumnCount(4);
    m_table->setHorizontalHeaderLabels(
        { QStringLiteral("标题"), QStringLiteral("文件名"), QStringLiteral("大小"),
          QStringLiteral("状态") });
    m_table->verticalHeader()->setVisible(false);
    m_table->verticalHeader()->setDefaultSectionSize(26);
    m_table->verticalHeader()->setMinimumSectionSize(24);
    m_table->setSelectionBehavior(QAbstractItemView::SelectRows);
    m_table->setSelectionMode(QAbstractItemView::SingleSelection);
    m_table->setEditTriggers(QAbstractItemView::NoEditTriggers);
    m_table->setAlternatingRowColors(true);
    m_table->setWordWrap(false);
    m_table->setTextElideMode(Qt::ElideMiddle);
    m_table->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    m_table->setMinimumHeight(96);
    m_table->horizontalHeader()->setSectionResizeMode(0, QHeaderView::Stretch);
    m_table->horizontalHeader()->setSectionResizeMode(1, QHeaderView::Stretch);
    m_table->horizontalHeader()->setSectionResizeMode(2, QHeaderView::Fixed);
    m_table->horizontalHeader()->setSectionResizeMode(3, QHeaderView::Fixed);
    m_table->setColumnWidth(2, 92);
    m_table->setColumnWidth(3, 78);
    m_table->horizontalHeaderItem(2)->setTextAlignment(Qt::AlignRight | Qt::AlignVCenter);
    m_table->horizontalHeaderItem(3)->setTextAlignment(Qt::AlignCenter);
    listBody->addWidget(m_table, 1);

    m_detailLabel = new QLabel(QStringLiteral("请选择一个固件包查看下载地址与大小。"),
                               listCard->body());
    m_detailLabel->setObjectName(QStringLiteral("cardHint"));
    m_detailLabel->setWordWrap(false);
    m_detailLabel->setTextInteractionFlags(Qt::TextSelectableByMouse);
    m_detailLabel->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Fixed);
    m_detailLabel->setFixedHeight(22);
    listBody->addWidget(m_detailLabel);

    auto* buttonRow = new QHBoxLayout;
    buttonRow->setSpacing(8);
    // 2.3.6：页头（标题 + 主操作）按用户反馈整体删除后，「下载（NDM）」随页头消失 ——
    // 主操作归位回固件列表卡的按钮行最右（Primary，与 EDL / MTK 页同一节奏）；
    // 「打开 NDM」留在左边（次操作）。
    m_openNdmButton = new QPushButton(QStringLiteral("打开 NDM"), listCard->body());
    setButtonRole(m_openNdmButton, ButtonRole::Secondary);
    m_openNdmButton->setToolTip(
        QStringLiteral("下载速度、百分比、暂停和续传都在 NDM 窗口操作。"));
    m_cancelButton = new QPushButton(QStringLiteral("取消等待"), listCard->body());
    setButtonRole(m_cancelButton, ButtonRole::Ghost);
    m_cancelButton->setToolTip(
        QStringLiteral("只停止本页的等待进度：NDM 下载会继续，可在 NDM 窗口暂停/续传。"));
    m_cancelButton->setEnabled(false);
    m_downloadButton = new QPushButton(QStringLiteral("下载（NDM）"), listCard->body());
    setButtonRole(m_downloadButton.data(), ButtonRole::Primary);
    m_downloadButton->setMinimumWidth(140);
    m_downloadButton->setToolTip(
        QStringLiteral("用内置 NDM 下载所选固件包；等待期间可「取消等待」，NDM 会继续下载。"));
    buttonRow->addWidget(m_openNdmButton);
    buttonRow->addStretch();
    buttonRow->addWidget(m_cancelButton);
    buttonRow->addWidget(m_downloadButton.data());
    connect(m_downloadButton, &QPushButton::clicked, this, [this] { startDownload(); });
    listBody->addLayout(buttonRow);

    auto* progressRow = new QHBoxLayout;
    progressRow->setSpacing(10);
    m_phaseLabel = new QLabel(QStringLiteral("就绪"), listCard->body());
    m_phaseLabel->setObjectName(QStringLiteral("statusLabel"));
    m_phaseLabel->setMinimumWidth(150);
    m_phaseLabel->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Preferred);
    m_progressBar = new QProgressBar(listCard->body());
    m_progressBar->setRange(0, 100);
    m_progressBar->setValue(0);
    m_progressBar->setTextVisible(false);
    m_percentLabel = new QLabel(QStringLiteral("0%"), listCard->body());
    m_percentLabel->setObjectName(QStringLiteral("statusValue"));
    m_percentLabel->setAlignment(Qt::AlignRight | Qt::AlignVCenter);
    m_percentLabel->setFixedWidth(46);
    progressRow->addWidget(m_phaseLabel, 2);
    progressRow->addWidget(m_progressBar, 3);
    progressRow->addWidget(m_percentLabel);
    listBody->addLayout(progressRow);

    bodyRow->addWidget(listCard, 3);

    // ② 本地已下载（扫描下载目录）
    auto* localCard = new Card(QStringLiteral("本地已下载"), this);
    localCard->setSubtitle(QStringLiteral("下载目录里的压缩包与镜像"));
    m_localStack = new QStackedWidget(localCard->body());
    localCard->bodyLayout()->addWidget(m_localStack, 1);

    m_localTable = new QTableWidget(0, 2, m_localStack);
    m_localTable->setObjectName(QStringLiteral("y700LocalTable"));
    m_localTable->setHorizontalHeaderLabels({ QStringLiteral("文件名"), QStringLiteral("大小") });
    m_localTable->verticalHeader()->setVisible(false);
    m_localTable->verticalHeader()->setDefaultSectionSize(26);
    m_localTable->setSelectionBehavior(QAbstractItemView::SelectRows);
    m_localTable->setSelectionMode(QAbstractItemView::SingleSelection);
    m_localTable->setEditTriggers(QAbstractItemView::NoEditTriggers);
    m_localTable->setWordWrap(false);
    m_localTable->setTextElideMode(Qt::ElideMiddle);
    m_localTable->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    m_localTable->horizontalHeader()->setSectionResizeMode(0, QHeaderView::Stretch);
    m_localTable->horizontalHeader()->setSectionResizeMode(1, QHeaderView::Fixed);
    m_localTable->setColumnWidth(1, 84);
    m_localTable->horizontalHeaderItem(1)->setTextAlignment(Qt::AlignRight | Qt::AlignVCenter);

    m_localEmpty = new EmptyState(
        QStringLiteral("本地还没有下载包"),
        QStringLiteral("点「下载（NDM）」下载，或把压缩包放进下载目录后回来刷新。"), m_localStack);
    m_localStack->addWidget(m_localTable);
    m_localStack->addWidget(m_localEmpty);
    m_localStack->setCurrentWidget(m_localEmpty);
    bodyRow->addWidget(localCard, 2);

    root->addLayout(bodyRow, 1);

    // ── 底部：解压 ｜ 运行日志 ────────────────────────────────────────────
    auto* bottomRow = new QHBoxLayout;
    bottomRow->setSpacing(16);

    auto* extractCard = new Card(QStringLiteral("解压"), this);
    extractCard->setSubtitle(QStringLiteral("随包 7-Zip，完成后逐条目核对大小"));
    auto* extractBody = extractCard->bodyLayout();

    auto* archiveRow = new QHBoxLayout;
    archiveRow->setSpacing(8);
    archiveRow->addWidget(makeKeyLabel(QStringLiteral("压缩包"), extractCard->body()));
    m_archiveEdit = new QLineEdit(extractCard->body());
    m_archiveEdit->setReadOnly(true);
    m_archiveEdit->setPlaceholderText(
        QStringLiteral("下载完成后自动填入；也可以手动选择 .7z / .zip / .rar"));
    archiveRow->addWidget(m_archiveEdit, 1);
    m_browseArchiveButton = new QPushButton(QStringLiteral("选择压缩包…"), extractCard->body());
    setButtonRole(m_browseArchiveButton, ButtonRole::Ghost, /*small=*/true);
    archiveRow->addWidget(m_browseArchiveButton);

    m_extractButton = new QPushButton(QStringLiteral("解压"), extractCard->body());
    // 每屏最多一个 Primary：下载（NDM）扛本页主操作位，解压退为 Secondary；
    // 两个 Primary 并排看起来不像是「这一页该点哪」。
    setButtonRole(m_extractButton, ButtonRole::Secondary, /*small=*/true);
    m_extractButton->setMinimumWidth(80);
    m_extractButton->setToolTip(
        QStringLiteral("在「解压到」下自动新建 解压_<时间> 目录并解压，完成后逐条目核对大小。"));
    archiveRow->addWidget(m_extractButton);

    m_installSevenZipButton = new QPushButton(QStringLiteral("安装 7-Zip"), extractCard->body());
    setButtonRole(m_installSevenZipButton, ButtonRole::Secondary, /*small=*/true);
    m_installSevenZipButton->setToolTip(
        QStringLiteral("打开内置 7-Zip 26.03 安装窗口，由你点击安装（解压默认用随包便携版，不强制安装）。"));
    archiveRow->addWidget(m_installSevenZipButton);
    extractBody->addLayout(archiveRow);

    auto* dirRow = new QHBoxLayout;
    dirRow->setSpacing(8);
    dirRow->addWidget(makeKeyLabel(QStringLiteral("解压到"), extractCard->body()));
    m_extractDirLabel = new QLabel(QDir::toNativeSeparators(m_extractParent), extractCard->body());
    m_extractDirLabel->setObjectName(QStringLiteral("statusValue"));
    m_extractDirLabel->setTextInteractionFlags(Qt::TextSelectableByMouse);
    m_extractDirLabel->setSizePolicy(QSizePolicy::Ignored, QSizePolicy::Preferred);
    m_extractDirLabel->setToolTip(QDir::toNativeSeparators(m_extractParent));
    dirRow->addWidget(m_extractDirLabel, 1);
    m_browseExtractDirButton = new QPushButton(QStringLiteral("更改…"), extractCard->body());
    setButtonRole(m_browseExtractDirButton, ButtonRole::Ghost, /*small=*/true);
    dirRow->addWidget(m_browseExtractDirButton);
    m_openExtractDirButton = new QPushButton(QStringLiteral("打开解压目录"), extractCard->body());
    setButtonRole(m_openExtractDirButton, ButtonRole::Ghost, /*small=*/true);
    m_openExtractDirButton->setToolTip(
        QStringLiteral("优先打开最近一次的解压结果目录；没有结果时打开默认父目录。"));
    dirRow->addWidget(m_openExtractDirButton);
    extractBody->addLayout(dirRow);
    bottomRow->addWidget(extractCard, 3);

    auto* logCard = new Card(QStringLiteral("运行日志"), this);
    auto* log = new LogView(logCard->body());
    log->setMinimumHeight(56);
    registerLogView(log);
    logCard->bodyLayout()->addWidget(log, 1);
    // 第二轮版式：日志可收起，把底行高度还给下载/解压两张卡。
    logCard->setCollapsible();
    bottomRow->addWidget(logCard, 1);

    root->addLayout(bottomRow);

    // ── 接线 ──────────────────────────────────────────────────────────────
    connect(m_browseDownloadDirButton, &QPushButton::clicked, this,
            [this] { browseDownloadDir(); });
    connect(m_openDownloadDirButton, &QPushButton::clicked, this, [this] { openDownloadDir(); });
    connect(m_reloadResourcesButton, &QPushButton::clicked, this,
            [this] { reloadCatalogAsync(/*userInitiated=*/true); });
    connect(m_categoryCombo, &QComboBox::currentIndexChanged, this,
            [this](int) { refreshTable(); });
    connect(m_table, &QTableWidget::itemSelectionChanged, this, [this] { refreshDetail(); });
    connect(m_table, &QTableWidget::cellDoubleClicked, this,
            [this](int, int) { startDownload(); });
    connect(m_openNdmButton, &QPushButton::clicked, this, [this] { openNdm(); });
    connect(m_cancelButton, &QPushButton::clicked, this, [this] { cancelWait(); });
    connect(m_browseArchiveButton, &QPushButton::clicked, this, [this] { browseArchive(); });
    connect(m_browseExtractDirButton, &QPushButton::clicked, this,
            [this] { browseExtractDir(); });
    connect(m_openExtractDirButton, &QPushButton::clicked, this, [this] { openExtractDir(); });
    connect(m_extractButton, &QPushButton::clicked, this, [this] { startExtract(); });
    connect(m_installSevenZipButton, &QPushButton::clicked, this,
            [this] { installSevenZip(); });
}

// ─────────────────────────────────────────────────────────────────────────────
//  本地已下载（扫描下载目录）
// ─────────────────────────────────────────────────────────────────────────────
namespace {
QString formatLocalSize(qint64 bytes)
{
    if (bytes <= 0) return QStringLiteral("-");
    static const char* const kUnits[] = { "B", "KB", "MB", "GB", "TB" };
    double value = static_cast<double>(bytes);
    int unit = 0;
    while (value >= 1024.0 && unit < 4) {
        value /= 1024.0;
        ++unit;
    }
    const int decimals = value >= 100.0 ? 0 : (value >= 10.0 ? 1 : 2);
    return QStringLiteral("%1 %2")
        .arg(QString::number(value, 'f', decimals), QString::fromLatin1(kUnits[unit]));
}
} // namespace

void Y700DownloadPage::contributeHeaderActions(QHBoxLayout* actions)
{
    // 页头已按用户反馈整体删除（MainShell::refreshPageHeader 是空实现），
    // 「下载（NDM）」已归位回固件列表卡按钮行（buildUi）。保留空实现维持契约；
    // 不要在这里再创建第二个「下载（NDM）」。
    Q_UNUSED(actions);
}

void Y700DownloadPage::refreshLocalFiles()
{
    if (!m_localTable || !m_localStack) return;

    QDir dir(m_downloadDir);
    QFileInfoList entries;
    if (dir.exists()) {
        entries = dir.entryInfoList(QDir::Files | QDir::NoDotAndDotDot, QDir::Time);
    }
    const int count = qMin(static_cast<int>(entries.size()), 40);

    const QSignalBlocker blocker(m_localTable);
    m_localTable->setRowCount(count);
    for (int row = 0; row < count; ++row) {
        const QFileInfo& info = entries.at(row);
        auto* nameItem = new QTableWidgetItem(info.fileName());
        nameItem->setToolTip(QDir::toNativeSeparators(info.absoluteFilePath()));
        m_localTable->setItem(row, 0, nameItem);

        auto* sizeItem = new QTableWidgetItem(formatLocalSize(info.size()));
        sizeItem->setTextAlignment(Qt::AlignRight | Qt::AlignVCenter);
        m_localTable->setItem(row, 1, sizeItem);
    }

    m_localStack->setCurrentWidget(count == 0 ? static_cast<QWidget*>(m_localEmpty)
                                              : static_cast<QWidget*>(m_localTable));
}

// ─────────────────────────────────────────────────────────────────────────────
//  资源 / 目录
// ─────────────────────────────────────────────────────────────────────────────
void Y700DownloadPage::reloadCatalogAsync(bool userInitiated)
{
    if (m_catalogLoading) return;

    m_catalogLoading = true;
    if (m_catalogStatusLabel) {
        m_catalogStatusLabel->setText(QStringLiteral("正在读取内置下载目录…"));
        setLabelState(m_catalogStatusLabel, "");
    }
    refreshControls();

    QPointer<Y700DownloadPage> guard(this);
    QThreadPool::globalInstance()->start(new LambdaTask([guard, userInitiated] {
        kc::root::Y700Resources resources;
        QString error;
        bool ok = resources.loadDefault(&error);
        QString root;
        QString catalogPath;
        QVector<kc::y700::DownloadCatalogItem> items;
        if (ok) {
            root = resources.rootDir();
            catalogPath = resources.resolve(QStringLiteral("download/download_catalog.json"), &error);
            if (catalogPath.isEmpty()) {
                ok = false;
            } else {
                ok = kc::y700::DownloadCatalog::load(catalogPath, &items, &error);
            }
        } else if (error.isEmpty()) {
            error = QStringLiteral("未找到内置 y700root 资源目录");
        }

        if (!guard) return;
        QMetaObject::invokeMethod(
            guard.data(),
            [guard, ok, items, root, catalogPath, error, userInitiated] {
                if (!guard) return;
                guard->applyCatalogResult(ok, items, root, catalogPath, error, userInitiated);
            },
            Qt::QueuedConnection);
    }));
}

void Y700DownloadPage::applyCatalogResult(bool ok,
                                          const QVector<kc::y700::DownloadCatalogItem>& items,
                                          const QString& root, const QString& catalogPath,
                                          const QString& error, bool userInitiated)
{
    m_catalogLoading = false;
    m_catalogLoaded = ok;
    m_items = items;
    m_resourceRoot = root;
    m_catalogPath = catalogPath;

    if (!ok) {
        if (m_catalogStatusLabel) {
            m_catalogStatusLabel->setText(
                QStringLiteral("资源未就绪：%1\n请先校验内置 Root 资源（点上方「校验资源」）。")
                    .arg(error.isEmpty() ? QStringLiteral("未找到 download_catalog.json") : error));
            setLabelState(m_catalogStatusLabel, "failed");
        }
        logWarning(QStringLiteral("内置下载目录未就绪：%1")
                       .arg(error.isEmpty() ? QStringLiteral("未知错误") : error));
        if (userInitiated) {
            ThemedMessageBox::warning(
                this, QStringLiteral("下载目录未就绪"),
                QStringLiteral("未找到内置下载目录或清单：\n%1\n\n"
                               "请确认程序目录下的 y700root\\download\\ 完整（随安装包分发）。")
                    .arg(error.isEmpty() ? QStringLiteral("download_catalog.json 缺失") : error));
        }
        refreshCategories();
        refreshTable();
        refreshControls();
        return;
    }

    const int categoryCount = kc::y700::DownloadCatalog::categories(items).size();
    if (m_catalogStatusLabel) {
        m_catalogStatusLabel->setText(
            QStringLiteral("已加载 %1 个固件包 · %2 个分类 · 目录：%3")
                .arg(items.size())
                .arg(categoryCount)
                .arg(QDir::toNativeSeparators(QFileInfo(catalogPath).absolutePath())));
        setLabelState(m_catalogStatusLabel, "ok");
    }
    logSuccess(QStringLiteral("内置下载目录已就绪：%1 个固件包，%2 个分类。")
                   .arg(items.size())
                   .arg(categoryCount));
    refreshCategories();
    refreshTable();
    refreshControls();
}

void Y700DownloadPage::refreshCategories()
{
    if (!m_categoryCombo) return;
    const QString previous = m_categoryCombo->currentText();
    const QSignalBlocker blocker(m_categoryCombo);
    m_categoryCombo->clear();
    const QStringList categories = kc::y700::DownloadCatalog::categories(m_items);
    if (categories.isEmpty()) {
        m_categoryCombo->addItem(QStringLiteral("（暂无可用固件包）"));
        m_categoryCombo->setEnabled(false);
        return;
    }
    m_categoryCombo->addItems(categories);
    int target = categories.indexOf(previous);
    if (target < 0) target = 0;
    m_categoryCombo->setCurrentIndex(target);
    m_categoryCombo->setEnabled(!busy() && m_catalogLoaded);
}

void Y700DownloadPage::refreshTable()
{
    if (!m_table) return;

    const QString category = m_categoryCombo ? m_categoryCombo->currentText() : QString();
    const QSignalBlocker blocker(m_table);
    m_table->setRowCount(0);

    int row = 0;
    for (int i = 0; i < m_items.size(); ++i) {
        const kc::y700::DownloadCatalogItem& item = m_items.at(i);
        if (!category.isEmpty() && item.category != category) continue;

        m_table->insertRow(row);
        auto* titleItem = new QTableWidgetItem(item.title);
        titleItem->setData(Qt::UserRole, i);
        m_table->setItem(row, 0, titleItem);
        m_table->setItem(row, 1, new QTableWidgetItem(item.filename));
        auto* sizeItem = new QTableWidgetItem(item.lengthText());
        sizeItem->setTextAlignment(Qt::AlignRight | Qt::AlignVCenter);
        m_table->setItem(row, 2, sizeItem);

        // 状态列：下载目录里已有同名文件标「已下载」，一眼区分可用与本地已有。
        const bool downloaded = QFileInfo::exists(QDir(m_downloadDir).filePath(item.filename));
        auto* stateItem = new QTableWidgetItem(downloaded ? QStringLiteral("已下载")
                                                          : QStringLiteral("未下载"));
        stateItem->setTextAlignment(Qt::AlignCenter);
        m_table->setItem(row, 3, stateItem);
        ++row;
    }
    // 不自动选中第一行：「下载（NDM）」保持禁用，直到用户明确点选某个包。
    refreshDetail();
    refreshLocalFiles();
    refreshControls();
}

void Y700DownloadPage::refreshDetail()
{
    if (!m_detailLabel) return;
    const kc::y700::DownloadCatalogItem item = selectedItem();
    if (item.filename.isEmpty()) {
        m_detailText = QStringLiteral("请选择一个固件包查看下载地址与大小。");
        m_detailLabel->setToolTip(QString());
    } else {
        m_detailText = QStringLiteral("文件：%1 · 大小：%2 · 下载地址：%3")
                           .arg(item.filename, item.lengthText(), item.url);
        m_detailLabel->setToolTip(QStringLiteral("文件：%1\n大小：%2\n下载地址：%3")
                                      .arg(item.filename, item.lengthText(), item.url));
    }
    updateDetailElide();
}

void Y700DownloadPage::updateDetailElide()
{
    if (!m_detailLabel) return;
    const int available = qMax(160, m_detailLabel->width());
    m_detailLabel->setText(
        QFontMetrics(m_detailLabel->font()).elidedText(m_detailText, Qt::ElideRight, available));
}

void Y700DownloadPage::resizeEvent(QResizeEvent* event)
{
    BasePage::resizeEvent(event);
    updateDetailElide();
}

void Y700DownloadPage::refreshControls()
{
    const bool busyNow = busy();
    const bool downloading = m_task == Task::Download;
    const bool extracting = m_task == Task::Extract;
    const bool hasSelection = !selectedItem().filename.isEmpty();

    if (m_browseDownloadDirButton) m_browseDownloadDirButton->setEnabled(!busyNow);
    if (m_openDownloadDirButton) m_openDownloadDirButton->setEnabled(!busyNow);
    if (m_reloadResourcesButton) m_reloadResourcesButton->setEnabled(!m_catalogLoading);
    if (m_categoryCombo) {
        m_categoryCombo->setEnabled(!busyNow && m_catalogLoaded && m_categoryCombo->count() > 0);
    }
    if (m_table) m_table->setEnabled(!busyNow && m_catalogLoaded);
    if (m_downloadButton) {
        m_downloadButton->setEnabled(!busyNow && m_catalogLoaded && hasSelection);
    }
    if (m_openNdmButton) m_openNdmButton->setEnabled(!busyNow || downloading);
    if (m_cancelButton) m_cancelButton->setEnabled(downloading || extracting);
    if (m_browseArchiveButton) m_browseArchiveButton->setEnabled(!busyNow);
    if (m_browseExtractDirButton) m_browseExtractDirButton->setEnabled(!busyNow);
    if (m_openExtractDirButton) m_openExtractDirButton->setEnabled(!busyNow);
    if (m_extractButton) m_extractButton->setEnabled(!busyNow && !archivePath().isEmpty());
    if (m_installSevenZipButton) m_installSevenZipButton->setEnabled(!busyNow);
}

void Y700DownloadPage::setTask(Task task)
{
    m_task = task;
    refreshControls();
}

void Y700DownloadPage::resetProgress()
{
    if (m_progressBar) {
        m_progressBar->setRange(0, 100);
        m_progressBar->setValue(0);
    }
    if (m_percentLabel) m_percentLabel->setText(QStringLiteral("0%"));
}

void Y700DownloadPage::setProgressValue(int percent)
{
    if (!m_progressBar) return;
    if (percent < 0) {
        // NDM 尚未给出百分比：不确定态（Qt 的 busy 指示）。
        m_progressBar->setRange(0, 0);
        if (m_percentLabel) m_percentLabel->setText(QStringLiteral("—"));
        return;
    }
    const int value = qBound(0, percent, 100);
    m_progressBar->setRange(0, 100);
    m_progressBar->setValue(value);
    if (m_percentLabel) m_percentLabel->setText(QStringLiteral("%1%").arg(value));
}

void Y700DownloadPage::setPhase(const QString& text)
{
    if (!m_phaseLabel) return;
    m_phaseLabel->setText(text);
    m_phaseLabel->setToolTip(text);
}

void Y700DownloadPage::setLabelState(QLabel* label, const char* state)
{
    if (!label) return;
    label->setProperty("linkState", QString::fromLatin1(state));
    label->style()->unpolish(label);
    label->style()->polish(label);
    label->update();
}

void Y700DownloadPage::showError(const QString& message)
{
    if (!m_alive->load(std::memory_order_relaxed)) return;
    ThemedMessageBox::critical(this, QStringLiteral("操作停止"),
                               message.isEmpty() ? QStringLiteral("操作已停止，请查看日志。")
                                                 : message);
}

kc::y700::DownloadCatalogItem Y700DownloadPage::selectedItem() const
{
    if (!m_table) return {};
    const int row = m_table->currentRow();
    if (row < 0) return {};
    const QTableWidgetItem* item = m_table->item(row, 0);
    if (!item) return {};
    const int index = item->data(Qt::UserRole).toInt();
    if (index < 0 || index >= m_items.size()) return {};
    return m_items.at(index);
}

QString Y700DownloadPage::archivePath() const
{
    if (!m_archiveEdit) return m_archivePath;
    const QString text = m_archiveEdit->text().trimmed();
    return text.isEmpty() ? m_archivePath : text;
}

void Y700DownloadPage::browseDownloadDir()
{
    if (busy()) return;
    const QString dir = QFileDialog::getExistingDirectory(
        this, QStringLiteral("选择下载目录"), m_downloadDir);
    if (dir.isEmpty()) return;
    m_downloadDir = dir;
    QSettings().setValue(QStringLiteral("y700Download/downloadDir"), dir);
    if (m_downloadDirLabel) m_downloadDirLabel->setText(QDir::toNativeSeparators(dir));
    refreshLocalFiles();
    logInfo(QStringLiteral("下载目录已改为：%1").arg(QDir::toNativeSeparators(dir)));
}

void Y700DownloadPage::openDownloadDir()
{
    QString dir = m_downloadDir;
    if (dir.isEmpty()) dir = kc::y700::DownloadCatalog::defaultDownloadDir();
    if (!QDir().mkpath(dir)) {
        error(QStringLiteral("无法创建下载目录：%1").arg(QDir::toNativeSeparators(dir)));
        return;
    }
    if (!QDesktopServices::openUrl(QUrl::fromLocalFile(dir))) {
        error(QStringLiteral("无法打开下载目录：%1").arg(QDir::toNativeSeparators(dir)));
        return;
    }
}

void Y700DownloadPage::browseArchive()
{
    if (busy()) return;
    const QString startDir = [this] {
        const QString archive = archivePath();
        if (!archive.isEmpty()) {
            const QFileInfo info(archive);
            if (info.absoluteDir().exists()) return info.absolutePath();
        }
        return m_downloadDir;
    }();
    const QString file = QFileDialog::getOpenFileName(
        this, QStringLiteral("选择要解压的刷机包"), startDir,
        QStringLiteral("压缩包 (*.7z *.zip *.rar);;所有文件 (*.*)"));
    if (file.isEmpty()) return;
    m_archivePath = file;
    if (m_archiveEdit) m_archiveEdit->setText(QDir::toNativeSeparators(file));
    logInfo(QStringLiteral("已选择压缩包：%1").arg(QDir::toNativeSeparators(file)));
    refreshControls();
}

void Y700DownloadPage::browseExtractDir()
{
    if (busy()) return;
    const QString dir = QFileDialog::getExistingDirectory(
        this, QStringLiteral("选择解压输出父目录"), m_extractParent);
    if (dir.isEmpty()) return;
    m_extractParent = dir;
    QSettings().setValue(QStringLiteral("y700Download/extractDir"), dir);
    if (m_extractDirLabel) m_extractDirLabel->setText(QDir::toNativeSeparators(dir));
    logInfo(QStringLiteral("解压输出目录已改为：%1").arg(QDir::toNativeSeparators(dir)));
}

void Y700DownloadPage::openExtractDir()
{
    QString dir = m_lastExtractDir;
    if (dir.isEmpty()) dir = m_extractParent;
    if (dir.isEmpty()) dir = kc::y700::SevenZip::defaultOutputDir();
    if (!QDir().mkpath(dir)) {
        error(QStringLiteral("无法创建解压目录：%1").arg(QDir::toNativeSeparators(dir)));
        return;
    }
    if (!QDesktopServices::openUrl(QUrl::fromLocalFile(dir))) {
        error(QStringLiteral("无法打开解压目录：%1").arg(QDir::toNativeSeparators(dir)));
        return;
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  下载（内置 NDM）
// ─────────────────────────────────────────────────────────────────────────────
void Y700DownloadPage::startDownload()
{
    if (busy()) return;
    if (!m_alive->load(std::memory_order_relaxed)) return;
    if (!kc::MembershipService::ensureAllowed(QStringLiteral("Y700 固件下载"), QStringLiteral("y700.download")))
        return;
    if (!m_catalogLoaded) {
        ThemedMessageBox::warning(
            this, QStringLiteral("Y700 固件下载"),
            QStringLiteral("内置下载目录尚未就绪。请先点「校验资源」，"
                           "确认程序目录下的 y700root\\download\\ 完整。"));
        return;
    }

    const kc::y700::DownloadCatalogItem item = selectedItem();
    if (item.filename.isEmpty()) {
        notify(QStringLiteral("请先在上表选择一个固件包。"),
               static_cast<int>(NotifyLevel::Warning));
        return;
    }

    QString dir = m_downloadDir;
    if (dir.isEmpty()) dir = kc::y700::DownloadCatalog::defaultDownloadDir();
    if (!QDir().mkpath(dir)) {
        showError(QStringLiteral("无法创建下载目录：%1").arg(QDir::toNativeSeparators(dir)));
        return;
    }

    auto cancelled = std::make_shared<std::atomic_bool>(false);
    m_cancel = cancelled;
    setTask(Task::Download);
    resetProgress();
    setPhase(QStringLiteral("正在准备内置 NDM…"));
    logView()->appendSection(QStringLiteral("下载固件包"));
    logInfo(QStringLiteral("目标：%1（%2）").arg(item.filename, item.lengthText()));
    logInfo(QStringLiteral("下载目录：%1").arg(QDir::toNativeSeparators(dir)));

    const QString resourceRoot = m_resourceRoot;
    QPointer<Y700DownloadPage> guard(this);
    QThread* thread = QThread::create([guard, item, dir, cancelled, resourceRoot] {
        kc::y700::NdmEngine engine(resourceRoot);
        QString outPath;
        QString error;

        const auto progress = [guard](const kc::y700::DownloadProgress& value) {
            if (!guard) return;
            QMetaObject::invokeMethod(
                guard.data(),
                [guard, value] {
                    if (guard) guard->applyDownloadProgress(value);
                },
                Qt::QueuedConnection);
        };
        const auto logLine = [guard](const QString& line) {
            if (!guard) return;
            QMetaObject::invokeMethod(
                guard.data(),
                [guard, line] {
                    if (guard) guard->logInfo(line);
                },
                Qt::QueuedConnection);
        };

        const bool ok = engine.download(item, dir, cancelled.get(), progress, logLine, &outPath,
                                        &error);
        const bool wasCancelled = cancelled->load(std::memory_order_relaxed);
        if (!guard) return;
        QMetaObject::invokeMethod(
            guard.data(),
            [guard, ok, outPath, error, wasCancelled] {
                if (guard) guard->finishDownload(ok, outPath, error, wasCancelled);
            },
            Qt::QueuedConnection);
    });
    thread->setObjectName(QStringLiteral("y700-download"));
    connect(thread, &QThread::finished, thread, &QObject::deleteLater);
    thread->start();
}

void Y700DownloadPage::applyDownloadProgress(const kc::y700::DownloadProgress& progress)
{
    if (!m_alive->load(std::memory_order_relaxed)) return;
    if (!progress.status.isEmpty()) setPhase(progress.status);
    setProgressValue(progress.percent);
}

void Y700DownloadPage::finishDownload(bool ok, const QString& outPath, const QString& error,
                                      bool wasCancelled)
{
    m_cancel.reset();
    setTask(Task::None);
    if (!m_alive->load(std::memory_order_relaxed)) return;

    if (ok && !outPath.isEmpty()) {
        m_archivePath = outPath;
        if (m_archiveEdit) m_archiveEdit->setText(QDir::toNativeSeparators(outPath));
        setProgressValue(100);
        setPhase(QStringLiteral("下载完成，点击「解压」开始解压。"));
        logSuccess(QStringLiteral("下载完成：%1").arg(QDir::toNativeSeparators(outPath)));
        logInfo(QStringLiteral("已把压缩包填入「解压」区，可直接点「解压」。"));
        success(QStringLiteral("下载完成，可一键解压。"));
        refreshDetail();
        refreshControls();
        return;
    }

    resetProgress();
    if (wasCancelled) {
        setPhase(QStringLiteral("下载等待已停止；NDM 下载仍可能继续。"));
        logWarning(QStringLiteral("已停止等待，NDM 会继续下载。暂停/续传请在 NDM 窗口操作。"));
        notify(QStringLiteral("已停止等待；NDM 会继续下载，可在 NDM 窗口暂停/续传。"),
               static_cast<int>(NotifyLevel::Warning));
        return;
    }
    setPhase(QStringLiteral("下载已停止，见日志。"));
    logError(error.isEmpty() ? QStringLiteral("下载失败。") : error);
    showError(error);
}

// ─────────────────────────────────────────────────────────────────────────────
//  NDM 窗口 / 取消等待
// ─────────────────────────────────────────────────────────────────────────────
void Y700DownloadPage::openNdm()
{
    if (m_task != Task::None && m_task != Task::Download) return;
    if (!kc::y700::NdmEngine::portOpen()) {
        logWarning(QStringLiteral("NDM 尚未运行。先点「下载（NDM）」，引擎会自动启动内置 NDM。"));
        notify(QStringLiteral("NDM 尚未运行；请先开始一个下载，或手动启动 NDM。"),
               static_cast<int>(NotifyLevel::Info));
        return;
    }

    logInfo(QStringLiteral("正在把 NDM 窗口调到前台…"));
    QPointer<Y700DownloadPage> guard(this);
    QThread* thread = QThread::create([guard] {
        const bool ok = kc::y700::NdmEngine::openNdmWindow();
        if (!guard) return;
        QMetaObject::invokeMethod(
            guard.data(),
            [guard, ok] {
                if (!guard) return;
                if (ok) {
                    guard->logSuccess(QStringLiteral("已打开 NDM 窗口。"));
                } else {
                    guard->logWarning(
                        QStringLiteral("未找到 NDM 主窗口；可在任务栏/托盘查找 NeatDM。"));
                }
            },
            Qt::QueuedConnection);
    });
    thread->setObjectName(QStringLiteral("y700-open-ndm"));
    connect(thread, &QThread::finished, thread, &QObject::deleteLater);
    thread->start();
}

void Y700DownloadPage::cancelWait()
{
    if (!m_cancel) return;
    m_cancel->store(true, std::memory_order_relaxed);
    if (m_cancelButton) m_cancelButton->setEnabled(false);
    if (m_task == Task::Download) {
        logWarning(QStringLiteral("已停止等待，NDM 会继续下载。暂停/续传请在 NDM 窗口操作。"));
        setPhase(QStringLiteral("下载等待已停止；NDM 下载仍可能继续。"));
    } else if (m_task == Task::Extract) {
        logWarning(QStringLiteral("已请求取消解压；未完成的解压目录会保留。"));
        setPhase(QStringLiteral("正在取消解压…"));
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  解压 / 安装 7-Zip
// ─────────────────────────────────────────────────────────────────────────────
void Y700DownloadPage::startExtract()
{
    if (busy()) return;
    if (!m_alive->load(std::memory_order_relaxed)) return;
    if (!kc::MembershipService::ensureAllowed(QStringLiteral("Y700 固件下载"), QStringLiteral("y700.extract")))
        return;

    const QString archive = archivePath();
    if (archive.isEmpty()) {
        notify(QStringLiteral("请先选择要解压的压缩包。"),
               static_cast<int>(NotifyLevel::Warning));
        return;
    }
    if (!QFileInfo::exists(archive)) {
        showError(QStringLiteral("压缩包不存在：%1\n请重新下载或选择文件。")
                      .arg(QDir::toNativeSeparators(archive)));
        return;
    }

    QString parent = m_extractParent;
    if (parent.isEmpty()) parent = kc::y700::SevenZip::defaultOutputDir();
    if (!QDir().mkpath(parent)) {
        showError(QStringLiteral("无法创建解压输出目录：%1").arg(QDir::toNativeSeparators(parent)));
        return;
    }

    auto cancelled = std::make_shared<std::atomic_bool>(false);
    m_cancel = cancelled;
    setTask(Task::Extract);
    resetProgress();
    setPhase(QStringLiteral("正在核对压缩包条目…"));
    logView()->appendSection(QStringLiteral("解压刷机包"));
    logInfo(QStringLiteral("压缩包：%1").arg(QDir::toNativeSeparators(archive)));
    logInfo(QStringLiteral("输出父目录：%1（会在下面自动新建 解压_<时间> 目录）")
                .arg(QDir::toNativeSeparators(parent)));

    const QString resourceRoot = m_resourceRoot;
    QPointer<Y700DownloadPage> guard(this);
    QThread* thread = QThread::create([guard, archive, parent, cancelled, resourceRoot] {
        QString outDir;
        QString error;
        const auto onProgress = [guard](int percent) {
            if (!guard) return;
            QMetaObject::invokeMethod(
                guard.data(),
                [guard, percent] {
                    if (guard) guard->applyExtractProgress(percent);
                },
                Qt::QueuedConnection);
        };
        const auto logLine = [guard](const QString& line) {
            if (!guard) return;
            QMetaObject::invokeMethod(
                guard.data(),
                [guard, line] {
                    if (guard) guard->logInfo(line);
                },
                Qt::QueuedConnection);
        };

        const bool ok = kc::y700::SevenZip::extract(resourceRoot, archive, parent,
                                                    cancelled.get(), onProgress, logLine, &outDir,
                                                    &error);
        const bool wasCancelled = cancelled->load(std::memory_order_relaxed);
        if (!guard) return;
        QMetaObject::invokeMethod(
            guard.data(),
            [guard, ok, outDir, error, wasCancelled] {
                if (guard) guard->finishExtract(ok, outDir, error, wasCancelled);
            },
            Qt::QueuedConnection);
    });
    thread->setObjectName(QStringLiteral("y700-extract"));
    connect(thread, &QThread::finished, thread, &QObject::deleteLater);
    thread->start();
}

void Y700DownloadPage::applyExtractProgress(int percent)
{
    if (!m_alive->load(std::memory_order_relaxed)) return;
    setProgressValue(percent);
}

void Y700DownloadPage::finishExtract(bool ok, const QString& outDir, const QString& error,
                                     bool wasCancelled)
{
    m_cancel.reset();
    setTask(Task::None);
    if (!m_alive->load(std::memory_order_relaxed)) return;

    if (ok && !outDir.isEmpty()) {
        m_lastExtractDir = outDir;
        setProgressValue(100);
        setPhase(QStringLiteral("解压完成。"));
        logSuccess(QStringLiteral("解压完成：%1").arg(QDir::toNativeSeparators(outDir)));
        logInfo(QStringLiteral("可在「打开解压目录」中查看；刷机前请先核对文件与机型。"));
        success(QStringLiteral("解压完成。"));
        refreshControls();
        return;
    }

    resetProgress();
    if (wasCancelled) {
        setPhase(QStringLiteral("解压已取消。"));
        logWarning(QStringLiteral("解压已取消，未完成的解压目录会保留。"));
        notify(QStringLiteral("解压已取消（未完成目录保留）。"),
               static_cast<int>(NotifyLevel::Warning));
        return;
    }
    setPhase(QStringLiteral("解压已停止，见日志。"));
    logError(error.isEmpty() ? QStringLiteral("解压失败。") : error);
    showError(error);
    refreshControls();
}

void Y700DownloadPage::installSevenZip()
{
    if (busy()) return;
    if (!m_alive->load(std::memory_order_relaxed)) return;

    auto cancelled = std::make_shared<std::atomic_bool>(false);
    m_cancel = cancelled;
    setTask(Task::Install7Zip);
    resetProgress();
    setPhase(QStringLiteral("正在打开 7-Zip 安装窗口…"));
    logView()->appendSection(QStringLiteral("安装 7-Zip"));
    logInfo(QStringLiteral("内置 7-Zip 安装包随程序分发（SHA256 随资源清单核对）；"
                           "请在安装窗口中点击安装。"));

    const QString resourceRoot = m_resourceRoot;
    QPointer<Y700DownloadPage> guard(this);
    QThread* thread = QThread::create([guard, resourceRoot] {
        QString error;
        const bool ok = kc::y700::SevenZip::launchInstaller(resourceRoot, &error);
        if (!guard) return;
        QMetaObject::invokeMethod(
            guard.data(),
            [guard, ok, error] {
                if (guard) guard->finishInstall(ok, error);
            },
            Qt::QueuedConnection);
    });
    thread->setObjectName(QStringLiteral("y700-install-7zip"));
    connect(thread, &QThread::finished, thread, &QObject::deleteLater);
    thread->start();
}

void Y700DownloadPage::finishInstall(bool ok, const QString& error)
{
    m_cancel.reset();
    setTask(Task::None);
    if (!m_alive->load(std::memory_order_relaxed)) return;

    if (ok) {
        setProgressValue(100);
        setPhase(QStringLiteral("7-Zip 已安装并通过文件校验。"));
        logSuccess(QStringLiteral("7-Zip 已安装并通过文件校验。"));
        success(QStringLiteral("7-Zip 安装完成。"));
        refreshControls();
        return;
    }

    resetProgress();
    setPhase(QStringLiteral("安装窗口已关闭；需要时可再次点击安装 7-Zip。"));
    if (!error.isEmpty()) {
        logWarning(error);
        showError(error);
    } else {
        logWarning(QStringLiteral("安装窗口已关闭，未完成安装。"));
    }
    refreshControls();
}

// ─────────────────────────────────────────────────────────────────────────────
//  生命周期
// ─────────────────────────────────────────────────────────────────────────────
void Y700DownloadPage::onActivated()
{
    if (!m_catalogLoaded && !m_catalogLoading) reloadCatalogAsync(/*userInitiated=*/false);
}

void Y700DownloadPage::onDeactivated()
{
    // 下载 / 解压在后台线程继续跑（与 NDM / 7z 进程一致）；切页只隐藏界面。
}

} // namespace kc::ui
