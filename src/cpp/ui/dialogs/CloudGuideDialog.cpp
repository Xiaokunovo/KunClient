#include "ui/dialogs/CloudGuideDialog.h"

#include "kc/config/ClientConfig.h"
#include "kc/cloud/FirmwareCatalog.h"
#include "kc/net/ApiClient.h"
#include "oplus/OplusVipSession.h"
#include "ui/widgets/UiKit.h"

#include <QDir>
#include <QDirIterator>
#include <QFileDialog>
#include <QFileInfo>
#include <QDesktopServices>
#include <QAbstractItemView>
#include <QFrame>
#include <QHBoxLayout>
#include <QLabel>
#include <QListWidget>
#include <QListWidgetItem>
#include <QPointer>
#include <QPushButton>
#include <QScrollArea>
#include <QShowEvent>
#include <QThreadPool>
#include <QUrl>
#include <QVBoxLayout>
#include <algorithm>

namespace kc::ui {
namespace {

/// 扫描结果（后台线程 → 主线程）。
struct ScanOutcome {
    QStringList candidates;          ///< 完整路径，按文件名排序（最多 200 个）
    QVector<qint64> sizes;           ///< 与 candidates 一一对应
    bool vipFound = false;
    swt::edl::OplusVipPackage vip;
    QString vipError;                ///< VIP 发现的失败原因（非 OPPO 机型正常为空）
};

/// 后台扫描固件目录：firehose 候选 + 欧加 VIP 包。放 QThreadPool 里跑，
/// 一个官方固件解压目录动辄几千个文件，GUI 线程扫会把界面卡死。
class ScanRunnable final : public QRunnable {
public:
    ScanRunnable(QPointer<CloudGuideDialog> guard, QString directory,
                 swt::edl::StorageType storage)
        : m_guard(std::move(guard)), m_directory(std::move(directory)), m_storage(storage)
    {
        setAutoDelete(true);
    }

    void run() override
    {
        ScanOutcome out;

        // ── ① firehose 候选：*.melf / *.elf / *.mbn，深度 ≤ 4，最多收集 2000 个先
        //     排序再截到 200（VIP 包里的 DevprgProgrammer1/2.melf 也会出现在这里，
        //     与 VIP 识别结果互不影响：VIP 识别要「三件套齐全」，这里只看扩展名）。
        QStringList found;
        QVector<qint64> foundSizes;
        const QDir root(m_directory);
        QDirIterator iterator(m_directory,
                              { QStringLiteral("*.melf"), QStringLiteral("*.elf"),
                                QStringLiteral("*.mbn") },
                              QDir::Files, QDirIterator::Subdirectories);
        while (iterator.hasNext()) {
            const QString path = iterator.next();
            const QString relative = QDir::fromNativeSeparators(root.relativeFilePath(path));
            if (relative.isEmpty()) continue;
            if (relative.count(QLatin1Char('/')) >= 4) continue;   // 深度 ≤ 4
            found.append(path);
            foundSizes.append(QFileInfo(path).size());
            if (found.size() >= 2000) break;
        }
        QVector<int> order(found.size());
        for (int i = 0; i < order.size(); ++i) order[i] = i;
        std::sort(order.begin(), order.end(), [&found](int a, int b) {
            return QFileInfo(found.at(a)).fileName().compare(
                       QFileInfo(found.at(b)).fileName(), Qt::CaseInsensitive) < 0;
        });
        const int keep = qMin(order.size(), 200);
        for (int i = 0; i < keep; ++i) {
            out.candidates.append(found.at(order.at(i)));
            out.sizes.append(foundSizes.at(order.at(i)));
        }

        // ── ② 欧加 VIP 包：programmer + Digest_DDR.bin + Sign_DDR.bin 三件套。
        //     与「选择 VIP 包目录」同一条发现链路，跨平台一致。
        swt::edl::OplusVipPackage package;
        QString vipError;
        if (swt::edl::OplusVipSession::discoverPackage(m_directory, m_storage, &package,
                                                       &vipError, /*recursive=*/true)
            && package.enabled) {
            out.vipFound = true;
            out.vip = package;
        } else {
            out.vipError = vipError;
        }

        if (m_guard.isNull()) return;   // 对话框已在扫描期间被关闭：直接丢弃结果
        QPointer<CloudGuideDialog> guard = m_guard;
        const QString directory = m_directory;
        QMetaObject::invokeMethod(guard.data(),
            [guard, directory, outcome = std::move(out)]() {
                if (!guard) return;   // 对话框已关闭：结果直接丢弃
                guard->showScanResults(directory, outcome.candidates, outcome.sizes,
                                       outcome.vipFound, outcome.vip, outcome.vipError);
            },
            Qt::QueuedConnection);
    }

private:
    QPointer<CloudGuideDialog> m_guard;
    QString m_directory;
    swt::edl::StorageType m_storage;
};

QString formatSize(qint64 bytes)
{
    if (bytes >= 1024 * 1024)
        return QStringLiteral("%1 MB").arg(bytes / (1024.0 * 1024.0), 0, 'f', 1);
    if (bytes >= 1024)
        return QStringLiteral("%1 KB").arg(bytes / 1024.0, 0, 'f', 1);
    return QStringLiteral("%1 B").arg(bytes);
}

} // namespace

CloudGuideDialog::CloudGuideDialog(swt::edl::StorageType storage,
                                   std::function<void(const QString& programmerPath)> onApplyProgrammer,
                                   QWidget* parent)
    : AnimatedDialog(parent), m_storage(storage), m_onApplyProgrammer(std::move(onApplyProgrammer))
{
    setWindowTitle(QStringLiteral("云端引导 · 官方固件提取向导"));
    setObjectName(QStringLiteral("cloudGuideDialog"));
    // 与 FDL 流程窗同一套无边框玻璃框体：WA_TranslucentBackground + msgRoot 卡片，
    // 圆角由 #msgRoot 的 QSS 画。
    setWindowFlags(Qt::Dialog | Qt::FramelessWindowHint);
    setAttribute(Qt::WA_TranslucentBackground, true);
    setModal(true);
    setMinimumSize(640, 540);
    resize(800, 660);

    auto* card = new QFrame(this);
    card->setObjectName(QStringLiteral("msgRoot"));
    auto* cardLayout = new QVBoxLayout(card);
    cardLayout->setContentsMargins(0, 0, 0, 0);
    cardLayout->setSpacing(0);

    auto* root = new QVBoxLayout(this);
    root->setContentsMargins(0, 0, 0, 0);
    root->setSpacing(0);
    root->addWidget(card);

    // ── 标题栏 ─────────────────────────────────────────────────────────────
    auto* titleBar = new QFrame(card);
    titleBar->setObjectName(QStringLiteral("msgTitleBar"));
    auto* titleLayout = new QHBoxLayout(titleBar);
    titleLayout->setContentsMargins(18, 10, 12, 10);
    titleLayout->setSpacing(8);
    auto* title = new QLabel(QStringLiteral("云端引导"), titleBar);
    title->setObjectName(QStringLiteral("msgTitle"));
    title->setToolTip(QStringLiteral(
        "引导文件的正道来源是手机对应机型对应版本的官方固件包；"
        "本窗口只指引到官方页面、并帮你从本地固件里提取 —— 不分发、不托管引导文件"));
    titleLayout->addWidget(title, 1);
    auto* closeButton = new QPushButton(QStringLiteral("✕"), titleBar);
    closeButton->setObjectName(QStringLiteral("msgClose"));
    closeButton->setToolTip(QStringLiteral("关闭"));
    closeButton->setCursor(Qt::ArrowCursor);
    titleLayout->addWidget(closeButton);
    connect(closeButton, &QPushButton::clicked, this, &QDialog::reject);
    cardLayout->addWidget(titleBar);

    // ── 正文 ───────────────────────────────────────────────────────────────
    auto* body = new QFrame(card);
    body->setObjectName(QStringLiteral("msgBody"));
    auto* bodyLayout = new QVBoxLayout(body);
    bodyLayout->setContentsMargins(16, 12, 16, 12);
    bodyLayout->setSpacing(10);

    // 合理使用提示条：一句话讲清「引导来自哪里 / 不提供什么 / 怎么用」。
    auto* noticeRow = new QHBoxLayout;
    noticeRow->setSpacing(10);
    auto* noticeIcon = new QLabel(QStringLiteral("!"), body);
    noticeIcon->setObjectName(QStringLiteral("msgIcon"));
    noticeIcon->setProperty("variant", QStringLiteral("warning"));
    noticeIcon->setFixedSize(30, 30);
    noticeIcon->setAlignment(Qt::AlignCenter);
    noticeRow->addWidget(noticeIcon, 0, Qt::AlignTop);
    auto* noticeText = new QLabel(body);
    noticeText->setObjectName(QStringLiteral("msgText"));
    noticeText->setWordWrap(true);
    noticeText->setTextFormat(Qt::RichText);
    noticeText->setTextInteractionFlags(Qt::TextSelectableByMouse);
    noticeText->setText(QStringLiteral(
        "<b>合理使用</b>：引导文件（Firehose / 欧加 VIP 包）的正道来源是你本人"
        "<b>合法拥有的官方固件包</b>。请只在自己的设备上提取、只用于维护自己的设备；"
        "不要使用来源不明的引导文件 —— KunClient 不提供、不分发任何厂商引导文件或固件本体。"
        "合理使用，尊重厂商知识产权。"));
    noticeRow->addWidget(noticeText, 1);
    bodyLayout->addLayout(noticeRow);

    buildCatalogCard(bodyLayout);
    buildExtractCard(bodyLayout);
    cardLayout->addWidget(body, 1);

    // ── 底部按钮条 ─────────────────────────────────────────────────────────
    auto* buttonRow = new QHBoxLayout;
    buttonRow->setContentsMargins(16, 4, 16, 14);
    buttonRow->setSpacing(10);
    auto* footerHint = new QLabel(QStringLiteral(
        "「应用」后自动回填到上方引导程序框；欧加 VIP 包自动勾选「VIP」模式。"), card);
    footerHint->setObjectName(QStringLiteral("dialogHint"));
    footerHint->setWordWrap(true);
    buttonRow->addWidget(footerHint, 1);
    auto* closeAction = new QPushButton(QStringLiteral("关闭"), card);
    closeAction->setObjectName(QStringLiteral("msgButton"));
    closeAction->setCursor(Qt::PointingHandCursor);
    connect(closeAction, &QPushButton::clicked, this, &QDialog::reject);
    buttonRow->addWidget(closeAction);
    cardLayout->addLayout(buttonRow);

    m_api = new kc::net::ApiClient(this);
    m_api->setBaseUrl(kc::ClientConfig::ServerUrl());
}

CloudGuideDialog::~CloudGuideDialog() = default;

void CloudGuideDialog::showEvent(QShowEvent* event)
{
    AnimatedDialog::showEvent(event);
    // 首次显示才拉一次目录；重复 show 不重发（服务器握手限流 30 次/小时/IP，
    // 白烧配额没意义）。
    if (m_catalogRequested) return;
    m_catalogRequested = true;
    startCatalogFetch();
}

// ─────────────────────────────────────────────────────────────────────────────
//  云端目录卡
// ─────────────────────────────────────────────────────────────────────────────

void CloudGuideDialog::buildCatalogCard(QVBoxLayout* root)
{
    auto* card = new Card(QStringLiteral("官方固件获取途径（云端目录）"), this);
    card->setSubtitle(QStringLiteral(
        "目录由服务器下发 · 仅含官方渠道链接，不含固件 / 引导文件本体"));
    m_refreshButton = new QPushButton(QStringLiteral("刷新目录"), card);
    setButtonRole(m_refreshButton, ButtonRole::Ghost, /*small=*/true);
    m_refreshButton->setCursor(Qt::PointingHandCursor);
    connect(m_refreshButton, &QPushButton::clicked, this, &CloudGuideDialog::refreshCatalog);
    card->actionLayout()->addWidget(m_refreshButton);

    auto* body = card->bodyLayout();
    m_catalogStatus = new QLabel(QStringLiteral("正在获取云端目录…"), card->body());
    m_catalogStatus->setObjectName(QStringLiteral("cardHint"));
    m_catalogStatus->setWordWrap(true);
    body->addWidget(m_catalogStatus);

    auto* scroll = new QScrollArea(card->body());
    scroll->setFrameShape(QFrame::NoFrame);
    scroll->setWidgetResizable(true);
    scroll->setFixedHeight(168);
    scroll->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    m_catalogHost = new QWidget(scroll);
    m_catalogLayout = new QVBoxLayout(m_catalogHost);
    m_catalogLayout->setContentsMargins(0, 0, 2, 0);
    m_catalogLayout->setSpacing(4);
    m_catalogLayout->addStretch(1);   // 条目少时顶齐上沿，不竖着摊大
    scroll->setWidget(m_catalogHost);
    body->addWidget(scroll);

    root->addWidget(card);
}

void CloudGuideDialog::setCatalogStatus(const QString& text)
{
    if (m_catalogStatus) m_catalogStatus->setText(text);
}

void CloudGuideDialog::clearCatalogEntries()
{
    if (!m_catalogLayout) return;
    // 保留垫底的 stretch（最后一个 item 是 addStretch，widget 都在它前面）。
    // 🔴 同步 delete：这里没有任何从行内按钮发射到 clearCatalogEntries 的路径，
    //    deleteLater 会让已移除的行一直挂到下一轮事件循环才真正删除 —— findChildren
    //    会把它们连同新行一起数进来（云端目录刷新后行数翻倍）。
    while (m_catalogLayout->count() > 1) {
        QLayoutItem* item = m_catalogLayout->takeAt(0);
        if (QWidget* widget = item->widget()) delete widget;
        delete item;
    }
    m_entryCount = 0;
}

void CloudGuideDialog::addCatalogEntryRow(const kc::cloud::FirmwareCatalogEntry& entry)
{
    auto* row = new QFrame(m_catalogHost);
    row->setObjectName(QStringLiteral("catalogRow"));
    auto* layout = new QHBoxLayout(row);
    layout->setContentsMargins(2, 2, 2, 2);
    layout->setSpacing(8);

    auto* pill = new StatusPill(entry.brand, Tone::Accent, row);
    pill->setToolTip(QStringLiteral("品牌"));
    layout->addWidget(pill, 0, Qt::AlignVCenter);

    auto* textColumn = new QVBoxLayout;
    textColumn->setSpacing(1);
    auto* name = new QLabel(entry.name, row);
    name->setObjectName(QStringLiteral("strongLabel"));
    name->setWordWrap(true);
    textColumn->addWidget(name);
    if (!entry.note.isEmpty()) {
        auto* note = new QLabel(entry.note, row);
        note->setObjectName(QStringLiteral("cardHint"));
        note->setWordWrap(true);
        textColumn->addWidget(note);
    }
    layout->addLayout(textColumn, 1);

    auto* open = new QPushButton(QStringLiteral("打开官方渠道 ›"), row);
    setButtonRole(open, ButtonRole::Secondary, /*small=*/true);
    open->setCursor(Qt::PointingHandCursor);
    open->setToolTip(entry.url);
    connect(open, &QPushButton::clicked, this, [url = entry.url] {
        QDesktopServices::openUrl(QUrl(url));
    });
    layout->addWidget(open, 0, Qt::AlignVCenter);

    m_catalogLayout->insertWidget(m_entryCount, row);
    ++m_entryCount;
}

void CloudGuideDialog::refreshCatalog()
{
    ++m_generation;   // 作废在途的旧响应
    m_refreshButton->setEnabled(false);
    setCatalogStatus(QStringLiteral("正在获取云端目录…"));
    startCatalogFetch();
}

void CloudGuideDialog::startCatalogFetch()
{
    const quint64 generation = m_generation;
    if (m_api->signedIn()) {
        // 已握手过：直接取（公开端点，签名只是顺带）。
        requestCatalog(generation);
        return;
    }
    // 先尽力握手，无论成败都继续 GET —— 公开端点即使握手失败仍可能拉到目录；
    // 拉不到也有内置清单兜底。🔴 握手失败时**不允许**回头重进 startCatalogFetch，
    // 否则就是无退避的无限重试（本地复盘过：网络持续故障时请求打满服务器握手限流）。
    QPointer<CloudGuideDialog> guard(this);
    m_api->handshake([guard, generation](bool handshakeOk, const QString& handshakeError) {
        if (guard.isNull() || generation != guard->m_generation) return;
        if (!handshakeOk) {
            qWarning("[cloud-guide] 握手失败（仍尝试获取云端目录）：%s",
                     qUtf8Printable(handshakeError));
        }
        guard->requestCatalog(generation);
    });
}

void CloudGuideDialog::requestCatalog(quint64 generation)
{
    QPointer<CloudGuideDialog> guard(this);
    m_api->get(QStringLiteral("/api/v2/firmware/catalog"),
               [guard, generation](const kc::net::ApiResult& result) {
        if (guard.isNull() || generation != guard->m_generation) return;
        guard->m_refreshButton->setEnabled(true);
        if (result.ok) {
            kc::cloud::ParsedCatalog parsed;
            if (kc::cloud::parseFirmwareCatalog(result.body, &parsed)
                && !parsed.entries.isEmpty()) {
                guard->applyCatalog(/*ok=*/true, {}, parsed.entries, parsed.updatedAt);
                return;
            }
        }
        guard->applyCatalog(/*ok=*/false,
                            result.ok ? QStringLiteral("云端目录为空或格式异常")
                                      : result.error,
                            {}, QString());
    });
}

void CloudGuideDialog::applyCatalog(bool ok, const QString& error,
                                    const QVector<kc::cloud::FirmwareCatalogEntry>& entries,
                                    const QString& updatedAt)
{
    clearCatalogEntries();
    if (!ok || entries.isEmpty()) {
        const kc::cloud::ParsedCatalog builtin = kc::cloud::builtinFirmwareCatalog();
        for (const kc::cloud::FirmwareCatalogEntry& entry : builtin.entries) {
            addCatalogEntryRow(entry);
        }
        const QString why = error.isEmpty() ? QStringLiteral("云端目录暂不可用")
                                            : QStringLiteral("云端目录暂不可用（%1）").arg(error);
        setCatalogStatus(QStringLiteral("%1，已显示内置清单（更新于 %2 · %3 条）。"
                                        "链接可能随官网改版失效，请以官网实际页面为准。")
                             .arg(why, builtin.updatedAt, QString::number(builtin.entries.size())));
        return;
    }
    for (const kc::cloud::FirmwareCatalogEntry& entry : entries) {
        addCatalogEntryRow(entry);
    }
    setCatalogStatus(QStringLiteral("更新于 %1 · 共 %2 条。链接可能随官网改版失效，请以官网实际页面为准。")
                         .arg(updatedAt.isEmpty() ? QStringLiteral("未知") : updatedAt,
                              QString::number(entries.size())));
}

// ─────────────────────────────────────────────────────────────────────────────
//  提取向导卡
// ─────────────────────────────────────────────────────────────────────────────

void CloudGuideDialog::buildExtractCard(QVBoxLayout* root)
{
    auto* card = new Card(QStringLiteral("从官方固件一键提取"), this);
    card->setSubtitle(QStringLiteral(
        "选择你自己官方固件包所在的目录 · 全程本地，不经过服务器"));

    auto* body = card->bodyLayout();

    auto* actionRow = new QHBoxLayout;
    actionRow->setSpacing(10);
    m_chooseButton = new QPushButton(QStringLiteral("选择官方固件目录…"), card->body());
    m_chooseButton->setObjectName(QStringLiteral("msgButton"));
    m_chooseButton->setProperty("variant", QStringLiteral("primary"));
    m_chooseButton->setCursor(Qt::PointingHandCursor);
    m_chooseButton->setToolTip(QStringLiteral(
        "选择解压后的官方固件包目录。会扫描 firehose 候选（*.melf / *.elf / *.mbn，深度 ≤ 4），"
        "并自动识别欧加 OPPO VIP 包（DevprgProgrammer*.melf + Digest_DDR.bin + Sign_DDR.bin）"));
    connect(m_chooseButton, &QPushButton::clicked, this,
            &CloudGuideDialog::chooseFirmwareDirectory);
    actionRow->addWidget(m_chooseButton);
    m_scanHint = new QLabel(QStringLiteral("尚未选择目录"), card->body());
    m_scanHint->setObjectName(QStringLiteral("cardHint"));
    m_scanHint->setWordWrap(true);
    actionRow->addWidget(m_scanHint, 1);
    body->addLayout(actionRow);

    m_resultHost = new QWidget(card->body());
    m_resultLayout = new QVBoxLayout(m_resultHost);
    m_resultLayout->setContentsMargins(0, 0, 0, 0);
    m_resultLayout->setSpacing(6);

    // 欧加 VIP 包结果块（默认隐藏，识别到才显示）。
    m_vipInfo = new QLabel(m_resultHost);
    m_vipInfo->setObjectName(QStringLiteral("statusValue"));
    m_vipInfo->setWordWrap(true);
    m_vipInfo->setTextInteractionFlags(Qt::TextSelectableByMouse);
    m_vipInfo->hide();
    m_resultLayout->addWidget(m_vipInfo);
    m_vipApplyButton = new QPushButton(QStringLiteral("应用并勾选 OPPO VIP"), m_resultHost);
    m_vipApplyButton->setObjectName(QStringLiteral("msgButton"));
    m_vipApplyButton->setProperty("variant", QStringLiteral("primary"));
    m_vipApplyButton->setCursor(Qt::PointingHandCursor);
    m_vipApplyButton->hide();
    connect(m_vipApplyButton, &QPushButton::clicked, this, &CloudGuideDialog::applyVipPackage);
    m_resultLayout->addWidget(m_vipApplyButton);

    // firehose 候选列表（默认隐藏）。
    m_candidates = new QListWidget(m_resultHost);
    m_candidates->setSelectionMode(QAbstractItemView::SingleSelection);
    m_candidates->setMaximumHeight(132);
    m_candidates->setHorizontalScrollBarPolicy(Qt::ScrollBarAlwaysOff);
    m_candidates->hide();
    connect(m_candidates, &QListWidget::currentItemChanged, this,
            [this](QListWidgetItem* current, QListWidgetItem*) {
                m_applySelectedButton->setEnabled(current != nullptr);
            });
    connect(m_candidates, &QListWidget::itemDoubleClicked, this,
            [this](QListWidgetItem*) { applySelectedCandidate(); });
    m_resultLayout->addWidget(m_candidates);

    m_applySelectedButton = new QPushButton(QStringLiteral("应用所选引导"), m_resultHost);
    m_applySelectedButton->setObjectName(QStringLiteral("msgButton"));
    m_applySelectedButton->setCursor(Qt::PointingHandCursor);
    m_applySelectedButton->setEnabled(false);
    m_applySelectedButton->hide();
    connect(m_applySelectedButton, &QPushButton::clicked, this,
            &CloudGuideDialog::applySelectedCandidate);
    m_resultLayout->addWidget(m_applySelectedButton);

    // 空态提示（默认隐藏）。
    m_emptyHint = new QLabel(m_resultHost);
    m_emptyHint->setObjectName(QStringLiteral("cardHint"));
    m_emptyHint->setWordWrap(true);
    m_emptyHint->hide();
    m_resultLayout->addWidget(m_emptyHint);

    m_resultHost->hide();
    body->addWidget(m_resultHost);
    root->addWidget(card);
}

void CloudGuideDialog::chooseFirmwareDirectory()
{
    if (m_scanning) return;
    const QString directory = QFileDialog::getExistingDirectory(
        this, QStringLiteral("选择官方固件包所在目录（解压后的完整包）"), {},
        QFileDialog::ShowDirsOnly | QFileDialog::DontResolveSymlinks);
    if (directory.isEmpty()) return;

    // 复位结果区。
    m_vipInfo->hide();
    m_vipApplyButton->hide();
    m_candidates->clear();
    m_candidatePaths.clear();
    m_candidates->hide();
    m_applySelectedButton->setEnabled(false);
    m_applySelectedButton->hide();
    m_emptyHint->hide();
    m_resultHost->show();

    m_scanning = true;
    m_chooseButton->setEnabled(false);
    m_scanHint->setText(QStringLiteral("正在扫描，请稍候…"));

    QPointer<CloudGuideDialog> guard(this);
    QThreadPool::globalInstance()->start(
        new ScanRunnable(guard, directory, m_storage));
}

void CloudGuideDialog::showScanResults(const QString& directory,
                                       const QStringList& candidates,
                                       const QVector<qint64>& sizes,
                                       bool vipFound,
                                       const swt::edl::OplusVipPackage& vipPackage,
                                       const QString& vipError)
{
    m_scanning = false;
    m_chooseButton->setEnabled(true);
    m_resultHost->show();

    const QDir root(directory);

    // ── 欧加 VIP 包 ────────────────────────────────────────────────────────
    if (vipFound) {
        m_vipPackage = vipPackage;
        m_vipInfo->setText(QStringLiteral(
            "识别到欧加 OPPO VIP 引导包：\nProgrammer: %1\nDigest:     %2\nSign:       %3\n"
            "兼容候选：%4 个（Sahara 验证失败时自动依次尝试）")
            .arg(QFileInfo(vipPackage.programmerPath).fileName(),
                 QFileInfo(vipPackage.digestPath).fileName(),
                 QFileInfo(vipPackage.signaturePath).fileName())
            .arg(vipPackage.programmerCandidates.size()));
        m_vipInfo->setToolTip(vipPackage.programmerPath);
        m_vipInfo->show();
        m_vipApplyButton->show();
    } else {
        m_vipPackage = {};
        m_vipInfo->hide();
        m_vipApplyButton->hide();
    }

    // ── firehose 候选列表 ───────────────────────────────────────────────────
    m_candidates->clear();
    m_candidatePaths = candidates;
    if (!candidates.isEmpty()) {
        for (int i = 0; i < candidates.size(); ++i) {
            const QString& path = candidates.at(i);
            const qint64 size = i < sizes.size() ? sizes.at(i) : 0;
            auto* item = new QListWidgetItem(
                QStringLiteral("%1  ·  %2").arg(root.relativeFilePath(path), formatSize(size)));
            item->setToolTip(path);
            item->setData(Qt::UserRole, path);
            m_candidates->addItem(item);
        }
        m_candidates->show();
        m_applySelectedButton->show();
        m_applySelectedButton->setEnabled(false);
    } else {
        m_candidates->hide();
        m_applySelectedButton->hide();
    }

    // ── 汇总 / 空态 ─────────────────────────────────────────────────────────
    if (candidates.isEmpty() && !vipFound) {
        m_emptyHint->setText(QStringLiteral(
            "没有在目录中找到引导文件。\n· 欧加 OPPO 机型：VIP 包需要"
            " DevprgProgrammer*.melf + Digest_DDR.bin + Sign_DDR.bin 三件套齐全；\n"
            "· 其他机型：一般是 *.elf / *.mbn / *.melf（文件名常含 prog\nfirehose 字样）；\n"
            "请确认你选择的是「完整官方固件包解压后的目录」，而不是单个镜像所在的文件夹。"
            "%1").arg(vipError.isEmpty() ? QString()
                                         : QStringLiteral("\nVIP 识别：%1").arg(vipError)));
        m_emptyHint->show();
        m_scanHint->setText(QStringLiteral("未找到引导文件"));
        return;
    }
    m_emptyHint->hide();
    QString summary;
    if (vipFound) summary = QStringLiteral("识别到欧加 VIP 包");
    if (!candidates.isEmpty()) {
        if (!summary.isEmpty()) summary += QStringLiteral("；");
        summary += QStringLiteral("%1 个 firehose 候选").arg(candidates.size());
    }
    m_scanHint->setText(summary);
}

void CloudGuideDialog::applySelectedCandidate()
{
    QListWidgetItem* item = m_candidates ? m_candidates->currentItem() : nullptr;
    if (!item) return;
    const QString path = item->data(Qt::UserRole).toString();
    if (path.isEmpty() || !m_onApplyProgrammer) return;
    m_onApplyProgrammer(path);
    accept();
}

void CloudGuideDialog::applyVipPackage()
{
    if (!m_vipPackage.enabled || !m_onApplyProgrammer) return;
    m_onApplyProgrammer(m_vipPackage.programmerPath);
    accept();
}

} // namespace kc::ui
