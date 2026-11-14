#include "ui/pages/BatchFlashPage.h"

#include "kc/auth/MembershipService.h"
#include "ui/widgets/LogView.h"
#include "ui/widgets/NotificationBar.h"
#include "ui/widgets/TableEmptyHint.h"
#include "ui/widgets/UiKit.h"

#include <QComboBox>
#include <QFileDialog>
#include <QFrame>
#include <QHBoxLayout>
#include <QHeaderView>
#include <QLabel>
#include <QPushButton>
#include <QTableWidget>
#include <QVBoxLayout>

namespace kc::ui {

namespace {

/// 列定义（界面显示用）。
const char* const kHeaders[] = {"序列号", "机型", "固件包", "状态", "说明"};

QString stateToText(kc::tools::QueueState s)
{
    return kc::tools::queueStateName(s);
}

} // namespace

BatchFlashPage::BatchFlashPage(QWidget* parent) : BasePage(parent)
{
    setTitle(QStringLiteral("批量刷机"));

    // 2026-11 产品风重排：
    //   旧版是「一段说明长文 → 当前设备行 → 队列表格 → 汇总行 → 日志卡」的裸行
    //   平铺，说明文字占了第一屏最上方；汇总只是一句灰字，整批刷机时最该被
    //   扫到的「成功 / 失败 / 跳过」反而不显眼。现在：
    //   · 当前设备收进一张卡；说明降为卡片副标题，不再单独占一行；
    //   · 队列是主内容卡，汇总改成 4 个 StatTile 读数砖；
    //   · 执行日志粘底，队列空时给 EmptyState 式引导（TableEmptyHint 文案）。
    auto* root = new QVBoxLayout(this);
    root->setContentsMargins(16, 12, 16, 10);
    root->setSpacing(16);

    m_notify = new NotificationBar(this);
    m_notify->hide();
    registerNotifyBar(m_notify);
    root->addWidget(m_notify);

    // ── 卡 1：当前设备 + 入队动作 ───────────────────────────────────────
    auto* deviceCard = new Card(QStringLiteral("当前设备"), this);
    deviceCard->setSubtitle(QStringLiteral("把要刷的设备排进队列，程序逐个提示你换设备"));
    auto* deviceBody = deviceCard->bodyLayout();
    auto* deviceRow = new QHBoxLayout;
    deviceRow->setSpacing(8);
    m_deviceLabel = new QLabel(QStringLiteral("当前设备：未连接"), deviceCard);
    m_deviceLabel->setObjectName(QStringLiteral("fieldValue"));
    deviceRow->addWidget(m_deviceLabel, 1);

    m_addButton = new QPushButton(QStringLiteral("加入当前设备"), deviceCard);
    setButtonRole(m_addButton, ButtonRole::Secondary);
    m_addButton->setToolTip(QStringLiteral("把当前连着的设备加进队列"));
    m_packageButton = new QPushButton(QStringLiteral("设置固件包…"), deviceCard);
    setButtonRole(m_packageButton, ButtonRole::Secondary);
    m_packageButton->setToolTip(QStringLiteral("给所有待处理的项设同一个包"));
    deviceRow->addWidget(m_addButton);
    deviceRow->addWidget(m_packageButton);
    deviceBody->addLayout(deviceRow);
    root->addWidget(deviceCard);

    // ── 卡 2：队列（主内容）────────────────────────────────────────────
    auto* queueCard = new Card(QStringLiteral("队列"), this);
    queueCard->setSubtitle(QStringLiteral("串行执行：换成下一台设备后点「开始 / 继续」"));
    auto* queueActions = queueCard->actionLayout();
    m_resetButton = new QPushButton(QStringLiteral("重置全部"), queueCard);
    setButtonRole(m_resetButton, ButtonRole::Ghost, true);
    m_resetButton->setToolTip(QStringLiteral("把所有项拉回待处理（整批重刷）"));
    m_clearButton = new QPushButton(QStringLiteral("清空队列"), queueCard);
    // 清空是不可撤销的 → 红描边危险动作。
    setButtonRole(m_clearButton, ButtonRole::Danger, true);
    queueActions->addWidget(m_resetButton);
    queueActions->addWidget(m_clearButton);
    // 2.3.6：页头（标题 + 主操作）按用户反馈整体删除后，「开始 / 继续」随页头消失 ——
    // 主操作归位回队列卡动作区最右（Primary，与 EDL / MTK 页同一节奏）。
    m_startButton = new QPushButton(QStringLiteral("开始 / 继续"), queueCard);
    setButtonRole(m_startButton.data(), ButtonRole::Primary);
    m_startButton->setToolTip(QStringLiteral("取下一个待处理项开刷（同一包多台机器排队刷）"));
    m_startButton->setEnabled(m_queue.hasPending());
    queueActions->addWidget(m_startButton.data());
    connect(m_startButton, &QPushButton::clicked, this, &BatchFlashPage::startOrContinue);

    auto* queueBody = queueCard->bodyLayout();

    // 汇总读数砖：整批刷机时用户盯的就是这四个数。
    auto* statsRow = new QHBoxLayout;
    statsRow->setSpacing(28);
    m_statTotal = new StatTile(QStringLiteral("合计"), queueCard);
    m_statDone = new StatTile(QStringLiteral("成功"), queueCard);
    m_statDone->setTone(Tone::Ok);
    m_statFailed = new StatTile(QStringLiteral("失败"), queueCard);
    m_statFailed->setTone(Tone::Danger);
    m_statSkipped = new StatTile(QStringLiteral("跳过"), queueCard);
    for (StatTile* tile : { m_statTotal, m_statDone, m_statFailed, m_statSkipped })
        statsRow->addWidget(tile);
    statsRow->addStretch(1);
    queueBody->addLayout(statsRow);

    m_table = new QTableWidget(queueCard);
    m_table->setObjectName(QStringLiteral("batchFlashTable"));
    m_table->setColumnCount(5);
    QStringList headers;
    for (const char* h : kHeaders) headers << QString::fromUtf8(h);
    m_table->setHorizontalHeaderLabels(headers);
    m_table->verticalHeader()->setVisible(false);
    m_table->setSelectionBehavior(QAbstractItemView::SelectRows);
    m_table->setEditTriggers(QAbstractItemView::NoEditTriggers);
    // 列宽自适应：固件包 / 说明两列吃余量，其余按内容宽度 —— 1152 下不出横向条
    // （旧版固定 150/160/240 + stretchLastSection，说明列在窄窗口里被压成一条缝）。
    m_table->horizontalHeader()->setStretchLastSection(false);
    m_table->horizontalHeader()->setMinimumSectionSize(60);
    m_table->horizontalHeader()->setSectionResizeMode(0, QHeaderView::Interactive);
    m_table->setColumnWidth(0, 140);
    m_table->horizontalHeader()->setSectionResizeMode(1, QHeaderView::Interactive);
    m_table->setColumnWidth(1, 110);
    m_table->horizontalHeader()->setSectionResizeMode(2, QHeaderView::Stretch);
    m_table->horizontalHeader()->setSectionResizeMode(3, QHeaderView::Interactive);
    m_table->setColumnWidth(3, 76);
    m_table->horizontalHeader()->setSectionResizeMode(4, QHeaderView::Stretch);
    m_table->setMinimumHeight(160);
    queueBody->addWidget(m_table, 1);
    // 空队列不留白：给「下一步怎么做」。
    TableEmptyHint::attach(m_table,
        QStringLiteral("队列还是空的 · 连上设备后点「加入当前设备」"));
    root->addWidget(queueCard, 1);

    // ── 卡 3：执行日志（粘底）──────────────────────────────────────────
    auto* logCard = new Card(QStringLiteral("执行日志"), this);
    m_log = new LogView(logCard);
    m_log->setMinimumHeight(96);
    logCard->bodyLayout()->addWidget(m_log, 1);
    registerLogView(m_log);
    // 第二轮版式：长队列刷机时日志可收起，只留标题行（进度与队列在上面）。
    logCard->setCollapsible();
    root->addWidget(logCard);

    // ── 接线 ──────────────────────────────────────────────────────────────
    connect(m_addButton, &QPushButton::clicked, this, &BatchFlashPage::addCurrentDevice);
    connect(m_packageButton, &QPushButton::clicked, this, &BatchFlashPage::setPackageForPending);

    connect(m_clearButton, &QPushButton::clicked, this, [this] {
        m_queue.clear();
        m_currentSerial.clear();
        rebuildTable();
        refreshSummary();
        m_log->appendInfo(QStringLiteral("队列已清空。"));
    });

    connect(m_resetButton, &QPushButton::clicked, this, [this] {
        m_queue.reset();
        m_currentSerial.clear();
        rebuildTable();
        refreshSummary();
        m_log->appendInfo(QStringLiteral("全部重置为待处理。"));
    });

    rebuildTable();
    refreshSummary();
}

void BatchFlashPage::setCurrentDevice(const QString& summary)
{
    m_currentDevice = summary;
    m_deviceLabel->setText(summary.trimmed().isEmpty()
                               ? QStringLiteral("当前设备：未连接")
                               : QStringLiteral("当前设备：%1").arg(summary));
}

void BatchFlashPage::contributeHeaderActions(QHBoxLayout* actions)
{
    // 页头已按用户反馈整体删除（MainShell::refreshPageHeader 是空实现），
    // 「开始 / 继续」已归位回队列卡动作区（buildUi）。保留空实现维持契约；
    // 不要在这里再创建第二个「开始 / 继续」。
    Q_UNUSED(actions);
}

void BatchFlashPage::rebuildTable()
{
    const auto& items = m_queue.items();
    m_table->setRowCount(items.size());
    for (int i = 0; i < items.size(); ++i) {
        const kc::tools::QueueItem& it = items.at(i);
        m_table->setItem(i, 0, new QTableWidgetItem(it.serial));
        m_table->setItem(i, 1, new QTableWidgetItem(it.model));
        m_table->setItem(i, 2, new QTableWidgetItem(it.packagePath));
        m_table->setItem(i, 3, new QTableWidgetItem(stateToText(it.state)));
        m_table->setItem(i, 4, new QTableWidgetItem(it.message));
    }
}

void BatchFlashPage::refreshSummary()
{
    const kc::tools::QueueSummary s = m_queue.summary();
    // 读数砖各自更新：只有非零的失败数染红（0 个失败不用红着吓人）。
    if (m_statTotal) m_statTotal->setValue(QString::number(s.total));
    if (m_statDone) m_statDone->setValue(QString::number(s.done));
    if (m_statFailed) m_statFailed->setValue(QString::number(s.failed));
    if (m_statSkipped) m_statSkipped->setValue(QString::number(s.skipped));
    // 「开始」按钮只在还有待处理项时可用 —— 否则点了什么都不会发生，像坏了。
    if (m_startButton) m_startButton->setEnabled(m_queue.hasPending());
}

void BatchFlashPage::addCurrentDevice()
{
    const QString summary = m_currentDevice.trimmed();
    if (summary.isEmpty()) {
        notify(QStringLiteral("还没有连上设备。先到「Qualcomm」页连接设备再回来。"),
               /*level=*/2);
        return;
    }

    // 序列号从设备摘要里取（格式 "COM7 · 机型 · 序列号"，最后一段）。
    QString serial = summary;
    const QStringList parts = summary.split(QStringLiteral(" · "));
    if (parts.size() >= 2) serial = parts.last().trimmed();

    kc::tools::QueueItem item;
    item.serial = serial;
    item.model = parts.size() >= 2 ? parts.at(parts.size() - 2).trimmed() : QString();
    item.packagePath = QString();

    if (!m_queue.add(item)) {
        notify(QStringLiteral("加不进去：序列号为空，或者这台设备已经在队列里了。"),
               /*level=*/2);
        return;
    }
    m_log->appendInfo(QStringLiteral("已加入队列：%1").arg(summary));
    rebuildTable();
    refreshSummary();
}

void BatchFlashPage::setPackageForPending()
{
    if (!m_queue.hasPending()) {
        notify(QStringLiteral("队列里没有待处理的项。"), /*level=*/1);
        return;
    }

    const QString path = QFileDialog::getOpenFileName(
        this, QStringLiteral("选择要刷的固件包"), QString(),
        QStringLiteral("刷机 XML (*.xml);;镜像文件 (*.img);;所有文件 (*)"));
    if (path.isEmpty()) return;

    // 逐个设包（FlashQueue 没有批量设包的接口 —— 保持模型层最小）。
    for (const kc::tools::QueueItem& it : m_queue.items()) {
        if (it.state != kc::tools::QueueState::Pending) continue;
        kc::tools::QueueItem copy = it;
        copy.packagePath = path;
        m_queue.remove(it.serial);
        m_queue.add(copy);
    }
    m_log->appendInfo(QStringLiteral("已给待处理项设置固件包：%1")
                          .arg(QDir::toNativeSeparators(path)));
    rebuildTable();
    refreshSummary();
}

void BatchFlashPage::startOrContinue()
{
    if (!kc::MembershipService::ensureAllowed(QStringLiteral("批量刷机"), QStringLiteral("batch.flash"))) return;
    kc::tools::QueueItem next;
    if (!m_queue.next(&next)) {
        notify(QStringLiteral("没有待处理的项了。"), /*level=*/1);
        return;
    }
    if (next.packagePath.trimmed().isEmpty()) {
        // 没设包就开刷是没意义的，把它退回 Pending 并提示。
        m_queue.resetOne(next.serial);
        rebuildTable();
        refreshSummary();
        notify(QStringLiteral("这一项还没有固件包。先点「设置固件包…」。"), /*level=*/2);
        return;
    }

    m_currentSerial = next.serial;
    m_log->appendInfo(QStringLiteral("开始处理：%1（%2）")
                          .arg(next.serial, QDir::toNativeSeparators(next.packagePath)));
    rebuildTable();
    refreshSummary();

    // 转交外壳。**不在这里假装成功** —— 真正的刷机结果由 onFlashFinished 写回。
    emit requestDeviceAction(QStringLiteral("flash"),
                             QStringLiteral("%1|%2").arg(next.serial, next.packagePath));
}

void BatchFlashPage::markItem(bool success, const QString& message)
{
    if (m_currentSerial.isEmpty()) return;
    if (success) {
        m_queue.markDone(m_currentSerial, message);
    } else {
        m_queue.markFailed(m_currentSerial, message);
    }
    m_currentSerial.clear();
    rebuildTable();
    refreshSummary();
}

void BatchFlashPage::onFlashFinished(bool success, const QString& message)
{
    markItem(success, message);
    if (!m_currentSerial.isEmpty()) return;

    if (m_queue.hasPending()) {
        m_log->appendInfo(QStringLiteral("这一项结束（%1）。还有待处理项，"
                                         "换好设备后点「开始 / 继续」。")
                              .arg(success ? QStringLiteral("成功") : QStringLiteral("失败")));
    } else {
        const kc::tools::QueueSummary s = m_queue.summary();
        m_log->appendSuccess(QStringLiteral("整批结束：成功 %1 / 失败 %2 / 跳过 %3")
                                 .arg(s.done).arg(s.failed).arg(s.skipped));
    }
}

} // namespace kc::ui
