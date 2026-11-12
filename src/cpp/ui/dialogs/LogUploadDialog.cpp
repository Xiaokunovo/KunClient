#include "ui/dialogs/LogUploadDialog.h"

#include "kc/auth/AuthSession.h"
#include "kc/config/ClientConfig.h"
#include "kc/diag/LogUploadService.h"
#include "kc/net/ApiClient.h"
#include "ui/dialogs/DialogAsync.h"
#include "ui/theme/ThemeManager.h"

#include <QApplication>
#include <QFrame>
#include <QHBoxLayout>
#include <QKeyEvent>
#include <QLabel>
#include <QPlainTextEdit>
#include <QPointer>
#include <QProgressBar>
#include <QPushButton>
#include <QScreen>
#include <QShowEvent>
#include <QVBoxLayout>

namespace kc::ui {
namespace {

constexpr int kCardWidth = 560;
constexpr int kDialogHeight = 620;
/// 文件清单最多显示几行。planLogUpload 已经裁到 ≤5，这里只是兜底：
/// 万一常量将来变了，不至于把弹窗撑出屏幕。
constexpr int kMaxRows = kc::diag::kLogUploadMaxFiles;

/// 把弹窗移到 parent（或屏幕）正中（与 AppealDialog 同一套，项目内已重复 3 次，
/// 但抽公共头文件不在本次改动范围内）。
void centerOn(QWidget* w, QWidget* parent)
{
    if (!w) return;
    QScreen* screen = nullptr;
    if (parent) {
        screen = QApplication::screenAt(parent->mapToGlobal(parent->rect().center()));
    }
    if (!screen) screen = QApplication::primaryScreen();
    const QRect avail = screen ? screen->availableGeometry() : QRect(0, 0, 1280, 800);
    const QSize sz = w->size();
    w->move(avail.center().x() - sz.width() / 2, avail.center().y() - sz.height() / 2);
}

/// Qt QSS 的颜色坑：`#aarrggbb` 不认（会静默回退黑）；不透明色一律 `#rrggbb`，
/// 半透明才用 rgba()。（与 AppealDialog 的同名助手同一口径。）
QString cssColor(const QColor& c)
{
    if (c.alpha() >= 255) return c.name(QColor::HexRgb);
    return QStringLiteral("rgba(%1,%2,%3,%4)")
        .arg(c.red()).arg(c.green()).arg(c.blue()).arg(c.alpha());
}

} // namespace

// ─────────────────────────────────────────────────────────────────────────────
//  构造
// ─────────────────────────────────────────────────────────────────────────────

LogUploadDialog::LogUploadDialog(QWidget* parent)
    : AnimatedDialog(parent)
{
    setObjectName(QStringLiteral("logUploadDialog"));
    setWindowTitle(QStringLiteral("上传日志"));
    // 与 AppealDialog / ThemedMessageBox 同款：无边框 + 透明窗口，
    // 卡片背景由内层 #msgRoot 提供（顶层 widget 上 QSS 背景不生效）。
    setWindowFlags(Qt::Dialog | Qt::FramelessWindowHint);
    setAttribute(Qt::WA_TranslucentBackground, true);
    setModal(true);
    setRiseEnabled(false);   // 居中大窗只淡入不上浮（与登录框 / 申诉窗同口径）
    resize(kCardWidth, kDialogHeight);

    buildUi();

    // 🔴 构造函数里**只构造**，不联网、不读日志：
    //    · 单测会 new 出这个窗口但从不 show()，构造期发请求会让测试去联网；
    //    · 读日志要扫 %LOCALAPPDATA% 下几个 MB 的文件，构造期做会让
    //      「点开设置页」卡一下 —— 而用户根本还没决定要不要传。
    //    真正的采集在 showEvent() 里触发（见下）。
    m_api = new kc::net::ApiClient(this);
    m_api->setBaseUrl(kc::ClientConfig::ServerUrl());
    m_service = new kc::diag::LogUploadService(m_api, this);

    updateCounter();
    hideStatus();
    centerOn(this, parentWidget());
}

LogUploadDialog::~LogUploadDialog() = default;

// ─────────────────────────────────────────────────────────────────────────────
//  显示：复用弹窗的状态复位
// ─────────────────────────────────────────────────────────────────────────────

void LogUploadDialog::showEvent(QShowEvent* event)
{
    AnimatedDialog::showEvent(event);   // 基类已复位 m_inPlayed / m_closing / windowOpacity
    // 🔴 弹窗是**复用**的（设置页持有一个成员，反复 exec）。
    //    上一次可能是「上传成功」或「上传失败」关掉的，这里必须把本轮状态清干净，
    //    否则第二次打开会带着上次的结果提示，用户以为刚点就出结果了。
    m_uploaded = false;
    hideStatus();
    setBusy(false);
    updateCounter();

    // 上一次成功时按钮变成了「完成」、取消键被 hide() 掉了（见 finishUpload）。
    // setBusy(false) 只会复位文字（因为它看 m_uploaded），**不会 show() 回来** ——
    // 不加这句，第二次打开就只剩一个按钮，用户没有「取消」可点。
    if (m_cancelButton) m_cancelButton->setVisible(true);

    // 清单只在**第一次**打开时采集：同一次会话里日志不会变多少，
    // 每次 show 都重扫一遍磁盘纯属浪费（而且会让开窗慢一拍）。
    if (!m_planLoaded && !m_loading) loadPlanAsync();
}

void LogUploadDialog::keyPressEvent(QKeyEvent* event)
{
    // Esc 统一走 reject()（见下面重载）：上传中 reject() 会被挡住，不关窗；
    // 非上传中等价于点了取消（同一条 reject 路径）。
    // 这里显式拦截是为了把两条路径的语义集中到 reject() 一处，
    // 避免与基类 QDialog 的内建 Esc→reject() 两处口径漂移。
    if (event && event->key() == Qt::Key_Escape) {
        reject();
        return;
    }
    AnimatedDialog::keyPressEvent(event);
}

void LogUploadDialog::reject()
{
    // 🔴 兜底守卫：关闭按钮的 lambda 只看自己那一条路径，Esc / 系统关闭 / 外部
    //    调 reject() 都会走到这里。上传中一律忽略 —— 请求已经发出去了。
    if (m_busy) return;
    AnimatedDialog::reject();
}

// ─────────────────────────────────────────────────────────────────────────────
//  界面
// ─────────────────────────────────────────────────────────────────────────────
void LogUploadDialog::buildUi()
{
    auto* root = new QVBoxLayout(this);
    root->setContentsMargins(0, 0, 0, 0);
    root->setSpacing(0);

    // ── 卡片（无边框 + 半透明，背景必须由内层 QFrame 提供）────────────────
    auto* card = new QFrame(this);
    card->setObjectName(QStringLiteral("msgRoot"));
    auto* cardLayout = new QVBoxLayout(card);
    cardLayout->setContentsMargins(0, 0, 0, 0);
    cardLayout->setSpacing(0);

    // ── 标题栏：复用 ThemedMessageBox 的 #msg* 皮肤（深浅两套主题都有规则）──
    auto* titleBar = new QFrame(card);
    titleBar->setObjectName(QStringLiteral("msgTitleBar"));
    auto* titleLayout = new QHBoxLayout(titleBar);
    titleLayout->setContentsMargins(18, 10, 12, 10);
    titleLayout->setSpacing(8);
    auto* titleLabel = new QLabel(QStringLiteral("上传日志给开发者"), titleBar);
    titleLabel->setObjectName(QStringLiteral("msgTitle"));
    titleLayout->addWidget(titleLabel, 1);
    auto* closeButton = new QPushButton(QStringLiteral("✕"), titleBar);
    closeButton->setObjectName(QStringLiteral("msgClose"));
    closeButton->setToolTip(QStringLiteral("关闭"));
    closeButton->setCursor(Qt::PointingHandCursor);
    titleLayout->addWidget(closeButton);
    // 上传中不允许关窗：请求已经发出去了，关掉只会让人以为「点了没反应」，
    // 而服务端那份其实已经存下了。与「点了取消但传上去了」相比，不让关更诚实。
    connect(closeButton, &QPushButton::clicked, this, [this] {
        if (m_busy) return;
        reject();
    });

    cardLayout->addWidget(titleBar);

    // ── 正文 ────────────────────────────────────────────────────────────
    auto* body = new QWidget(card);
    auto* bodyLayout = new QVBoxLayout(body);
    bodyLayout->setContentsMargins(20, 16, 20, 12);
    bodyLayout->setSpacing(8);

    // 说明：传什么、给谁看、为什么。用户点「上传」之前必须知道这三件事 ——
    // 这是隐私层面的最低要求，不是可选的客套话。
    auto* explain = new QLabel(
        QStringLiteral("遇到刷机失败、工具报错时，把最近几天的运行日志发给开发者，"
                       "能大幅提高定位问题的速度。<br>"
                       "上传内容：<b>最近的会话日志</b>（只记录本机操作过程，"
                       "<b>不含账号密码</b>）与版本、系统环境信息。"
                       "日志只有开发者能查看。"),
        body);
    explain->setObjectName(QStringLiteral("dialogHint"));
    explain->setWordWrap(true);
    explain->setTextFormat(Qt::RichText);
    bodyLayout->addWidget(explain);

    // ① 文件清单
    m_summary = new QLabel(QStringLiteral("正在收集日志…"), body);
    m_summary->setObjectName(QStringLiteral("msgText"));
    bodyLayout->addWidget(m_summary);

    // 清单容器：动态塞行。普通 QWidget 必须开 WA_StyledBackground 才画 QSS 背景；
    // 这里容器本身不设背景（透明即可），但仍显式声明 —— 以后若加底色不会静默失效。
    m_fileList = new QWidget(body);
    m_fileList->setAttribute(Qt::WA_StyledBackground, true);
    auto* listLayout = new QVBoxLayout(m_fileList);
    listLayout->setContentsMargins(0, 0, 0, 0);
    listLayout->setSpacing(3);
    bodyLayout->addWidget(m_fileList);

    // 裁剪提示：日志过大时明示「只传了最近部分」，否则用户以为传了全量。
    m_warning = new QLabel(body);
    m_warning->setObjectName(QStringLiteral("dialogHint"));
    m_warning->setWordWrap(true);
    m_warning->setVisible(false);
    bodyLayout->addWidget(m_warning);

    // ② 备注
    auto* noteLabel = new QLabel(
        QStringLiteral("补充说明（选填，%1 字以内：什么设备、刷的什么包、哪一步出的错）")
            .arg(MaxNoteLength),
        body);
    noteLabel->setObjectName(QStringLiteral("settingsHint"));
    noteLabel->setWordWrap(true);
    bodyLayout->addWidget(noteLabel);

    m_noteEdit = new QPlainTextEdit(body);
    m_noteEdit->setPlaceholderText(
        QStringLiteral("例如：红米 K60 刷官方线刷包，走到 super 分区时报错，试了两次都一样"));
    // 只给下限（不是 setFixedHeight）：窗口变高时它跟着长。
    m_noteEdit->setMinimumHeight(84);
    // 多行框里 Tab 用于切换焦点，不要插制表符 —— 这是表单不是编辑器。
    m_noteEdit->setTabChangesFocus(true);
    connect(m_noteEdit, &QPlainTextEdit::textChanged, this, [this] { updateCounter(); });
    bodyLayout->addWidget(m_noteEdit);

    m_counter = new QLabel(body);
    m_counter->setObjectName(QStringLiteral("dialogHint"));
    m_counter->setAlignment(Qt::AlignRight);
    bodyLayout->addWidget(m_counter);

    // ③ 进度条（只在忙时可见 —— 常驻一条空槽会让人以为「传了一点点」）
    m_progress = new QProgressBar(body);
    m_progress->setRange(0, 0);   // 不确定进度：服务端没有上传进度回调
    m_progress->setTextVisible(false);
    m_progress->setVisible(false);
    bodyLayout->addWidget(m_progress);

    cardLayout->addWidget(body, 1);

    // ── 内联状态条：结果提示，**不用 QMessageBox**（会把用户从窗口上顶开）──
    auto* statusHost = new QWidget(card);
    auto* statusHostLayout = new QHBoxLayout(statusHost);
    statusHostLayout->setContentsMargins(20, 0, 20, 8);
    statusHostLayout->setSpacing(0);
    m_statusText = new QLabel(statusHost);
    m_statusText->setWordWrap(true);
    m_statusText->setVisible(false);
    statusHostLayout->addWidget(m_statusText, 1);
    cardLayout->addWidget(statusHost);

    // ── 按钮行 ──────────────────────────────────────────────────────────
    auto* buttonRow = new QFrame(card);
    buttonRow->setObjectName(QStringLiteral("msgButtonRow"));
    auto* buttonLayout = new QHBoxLayout(buttonRow);
    buttonLayout->setContentsMargins(16, 0, 16, 14);
    buttonLayout->setSpacing(10);
    buttonLayout->addStretch(1);

    m_cancelButton = new QPushButton(QStringLiteral("取消"), buttonRow);
    m_cancelButton->setObjectName(QStringLiteral("msgButton"));
    m_cancelButton->setCursor(Qt::PointingHandCursor);
    connect(m_cancelButton, &QPushButton::clicked, this, [this] {
        if (m_busy) return;
        reject();
    });
    buttonLayout->addWidget(m_cancelButton);

    m_uploadButton = new QPushButton(QStringLiteral("上传"), buttonRow);
    m_uploadButton->setObjectName(QStringLiteral("msgButton"));
    m_uploadButton->setProperty("variant", QStringLiteral("primary"));
    m_uploadButton->setCursor(Qt::PointingHandCursor);
    // 🔴 一个按钮两段语义（上传 / 完成）必须在这里分流。
    //    只改按钮文字、不在点击处判断，就是「传成功后按钮写着『完成』，点下去又传一份」——
    //    而服务端同账号 1 小时只收 5 份，重复点会直接撞 429，用户还以为是工具坏了。
    //    （AppealDialog / FeedbackDialog 同款分流，这里原先漏了。）
    connect(m_uploadButton, &QPushButton::clicked, this, [this] {
        if (m_uploaded) {
            accept();
            return;
        }
        submit();
    });
    buttonLayout->addWidget(m_uploadButton);

    cardLayout->addWidget(buttonRow);

    root->addWidget(card);
}

// ─────────────────────────────────────────────────────────────────────────────
//  采集（阻塞 → 线程池）
// ─────────────────────────────────────────────────────────────────────────────

void LogUploadDialog::loadPlanAsync()
{
    if (m_loading) return;
    m_loading = true;
    m_summary->setText(QStringLiteral("正在收集日志…"));

    // runAsync：worker 线程读磁盘 + 裁剪，回投到本窗口（QPointer 守卫，窗口关了就不投）。
    runAsync(this,
             [] { return kc::diag::collectAndPlan(); },
             [this](const kc::diag::LogUploadPlan& plan) {
                 m_loading = false;
                 applyPlan(plan);
             });
}

void LogUploadDialog::applyPlan(const kc::diag::LogUploadPlan& plan)
{
    m_plan = plan;
    m_planLoaded = true;

    // 清掉旧行（复用弹窗时可能已经填过一次）。
    if (QLayout* old = m_fileList->layout()) {
        while (QLayoutItem* item = old->takeAt(0)) {
            if (QWidget* w = item->widget()) w->deleteLater();
            delete item;
        }
    }
    auto* listLayout = static_cast<QVBoxLayout*>(m_fileList->layout());

    if (plan.files.isEmpty()) {
        m_summary->setText(QStringLiteral("本机还没有日志文件"));
        auto* empty = new QLabel(
            QStringLiteral("运行一段时间、产生日志后再来上传；"
                           "也可以到「诊断与日志」里直接导出诊断包。"),
            m_fileList);
        empty->setObjectName(QStringLiteral("dialogHint"));
        empty->setWordWrap(true);
        listLayout->addWidget(empty);
        m_warning->setVisible(false);
        m_uploadButton->setEnabled(false);
        return;
    }

    m_summary->setText(QStringLiteral("将上传 %1 个文件，共 %2")
                           .arg(plan.files.size())
                           .arg(formatBytes(plan.totalBytes)));

    int shown = 0;
    for (const kc::diag::LogUploadFile& f : plan.files) {
        if (shown++ >= kMaxRows) break;

        auto* row = new QWidget(m_fileList);
        auto* rowLayout = new QHBoxLayout(row);
        rowLayout->setContentsMargins(0, 0, 0, 0);
        rowLayout->setSpacing(8);

        auto* name = new QLabel(f.name, row);
        name->setObjectName(QStringLiteral("msgText"));
        // 文件名可能很长（虽然当前命名不会），省略中间而不是右边 ——
        // 右边是日期，恰好是最能区分两个文件的部分。
        name->setTextInteractionFlags(Qt::TextSelectableByMouse);
        rowLayout->addWidget(name, 1);

        // 被裁剪过的文件在大小后面标一句：用户有权知道传上去的不是全量。
        const QString sizeText = f.trimmed()
                                     ? QStringLiteral("%1（已截取最近部分，原 %2）")
                                           .arg(formatBytes(f.bytes), formatBytes(f.originalBytes))
                                     : formatBytes(f.bytes);
        auto* size = new QLabel(sizeText, row);
        size->setObjectName(QStringLiteral("dialogHint"));
        rowLayout->addWidget(size, 0, Qt::AlignRight);

        listLayout->addWidget(row);
    }

    if (!plan.warning.isEmpty()) {
        m_warning->setText(plan.warning);
        m_warning->setVisible(true);
    } else {
        m_warning->setVisible(false);
    }

    m_uploadButton->setEnabled(!m_busy);
}

// ─────────────────────────────────────────────────────────────────────────────
//  上传
// ─────────────────────────────────────────────────────────────────────────────

void LogUploadDialog::updateCounter()
{
    if (!m_counter || !m_noteEdit) return;
    const int length = static_cast<int>(m_noteEdit->toPlainText().size());
    m_counter->setText(QStringLiteral("%1 / %2").arg(length).arg(MaxNoteLength));
    // 超长时把读数染成危险色 —— 比等到点上传才报错更早给出信号。
    // 走控件级样式只覆盖一条 color，不碰全局 QSS。
    if (length > MaxNoteLength) {
        m_counter->setStyleSheet(
            QStringLiteral("color: %1;")
                .arg(cssColor(ThemeManager::instance().color(ColorToken::Danger))));
    } else {
        m_counter->setStyleSheet(QString());
    }
}

void LogUploadDialog::submit()
{
    if (m_busy) return;
    if (m_loading) {
        showStatus(QStringLiteral("还在收集日志，请稍候"), true);
        return;
    }

    // 本地先挡一道（与服务端 slice(0,500) 同口径）：少一次往返，
    // 也少一条「点了没反应」的疑惑。
    const QString note = m_noteEdit->toPlainText();
    if (note.size() > MaxNoteLength) {
        showStatus(QStringLiteral("补充说明最多 %1 字，请精简后再上传").arg(MaxNoteLength), true);
        m_noteEdit->setFocus();
        return;
    }

    if (m_plan.files.isEmpty()) {
        showStatus(QStringLiteral("本机还没有可上传的日志"), true);
        return;
    }

    // 🔴 未登录就别白跑一趟：服务端一定 401，用户还得等一次往返才知道。
    //    （Service 里也会挡一道，这里挡是为了让提示出现在点按钮的瞬间。）
    if (!kc::auth::AuthSession::instance().hasToken()) {
        showStatus(QStringLiteral("请先登录后再上传日志"), true);
        return;
    }

    hideStatus();
    startUpload();
}

void LogUploadDialog::startUpload()
{
    setBusy(true);
    showStatus(QStringLiteral("正在上传…"), false);

    const QString note = m_noteEdit->toPlainText().trimmed();

    // 🔴 QPointer 守卫：回调回来时窗口可能已经关了（虽然上传中禁用了关闭按钮，
    //    但 Esc / 外部销毁仍可能发生）。
    QPointer<LogUploadDialog> guard(this);
    m_service->upload(m_plan, note, [guard](const kc::diag::LogUploadResult& result) {
        if (guard.isNull()) return;
        guard->finishUpload(result);
    });
}
void LogUploadDialog::finishUpload(const kc::diag::LogUploadResult& result)
{
    setBusy(false);

    if (result.ok()) {
        m_uploaded = true;
        showStatus(result.message.isEmpty()
                       ? QStringLiteral("日志已上传，谢谢！")
                       : result.message,
                   false);
        // 成功后按钮变成「关闭」：留着「上传」会让人以为可以再传一份
        // （而服务端同账号 1 小时只有 5 份，重复点会很快撞上 429）。
        m_uploadButton->setText(QStringLiteral("完成"));
        m_cancelButton->hide();
        // 已经传完了，输入不该再可编辑 —— 改了也不会重新提交，只会让人困惑。
        m_noteEdit->setEnabled(false);
        return;
    }

    showStatus(result.message, true);

    // 失败时按分类给不同的下一步，而不是笼统「请重试」：
    //   · 可重试（限流 / 网络 / 5xx）→ 按钮留着「重试」；
    //   · 不可重试（未登录 / 被封 / 超限）→ 提示里已经说了该去做什么。
    if (result.retryable()) {
        m_uploadButton->setText(QStringLiteral("重试"));
    } else {
        m_uploadButton->setText(QStringLiteral("上传"));
    }
}

void LogUploadDialog::setBusy(bool busy)
{
    m_busy = busy;
    if (m_uploadButton) {
        m_uploadButton->setEnabled(!busy);
        if (busy) {
            m_uploadButton->setText(QStringLiteral("上传中…"));
        } else if (!m_uploaded) {
            m_uploadButton->setText(QStringLiteral("上传"));
        }
    }
    // 上传中锁住输入：改完再提交会让人分不清「交上去的是哪一版」。
    if (m_noteEdit) m_noteEdit->setEnabled(!busy && !m_uploaded);
    if (m_cancelButton) m_cancelButton->setEnabled(!busy);
    if (m_progress) m_progress->setVisible(busy);
}

void LogUploadDialog::showStatus(const QString& message, bool isError)
{
    if (!m_statusText) return;

    // 语义色取主题令牌（Danger / Success），不写死 #DC2626：
    // 浅色主题下那个红压在白底上偏刺眼，深色下又偏暗。
    const QColor accent = ThemeManager::instance().color(
        isError ? ColorToken::Danger : ColorToken::Success);
    m_statusText->setText((isError ? QStringLiteral("✕ ") : QStringLiteral("✓ ")) + message);
    m_statusText->setStyleSheet(
        QStringLiteral("color: %1; font-size: 12px;").arg(cssColor(accent)));
    m_statusText->setVisible(true);
}

void LogUploadDialog::hideStatus()
{
    if (m_statusText) {
        m_statusText->setVisible(false);
        m_statusText->clear();
    }
}

// ─────────────────────────────────────────────────────────────────────────────
//  工具
// ─────────────────────────────────────────────────────────────────────────────

QString LogUploadDialog::formatBytes(qint64 bytes)
{
    if (bytes < 0) return QStringLiteral("—");
    if (bytes < 1024) return QStringLiteral("%1 B").arg(bytes);
    const double kb = static_cast<double>(bytes) / 1024.0;
    if (kb < 1024.0) {
        return QStringLiteral("%1 KB").arg(QString::number(kb, 'f', kb < 10.0 ? 1 : 0));
    }
    const double mb = kb / 1024.0;
    return QStringLiteral("%1 MB").arg(QString::number(mb, 'f', 2));
}

} // namespace kc::ui
