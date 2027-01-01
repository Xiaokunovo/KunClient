#include "ui/widgets/LogView.h"

#include "kc/diag/SessionLog.h"
#include "ui/theme/ThemeManager.h"

#include <QApplication>
#include <QFont>
#include <QLabel>
#include <QResizeEvent>
#include <QMetaObject>
#include <QMutexLocker>
#include <QScrollBar>
#include <QSet>
#include <QSettings>
#include <QTextBlock>
#include <QTextBlockFormat>
#include <QTextCharFormat>
#include <QTextCursor>
#include <QTextDocument>
#include <QTextEdit>
#include <QThread>
#include <QTimer>
#include <QVBoxLayout>

namespace kc::ui {
namespace {

/// 所有活着的 LogView。控制中心的「日志详细」磁贴靠它一次性切全部实例 ——
/// 日志视图分散在 EDL / 安卓工具 / 应用管理等多个页面，逐个找控件既脆弱又漏。
QSet<LogView*>& liveViews() {
    static QSet<LogView*> s_views;
    return s_views;
}

const char* kKeyDebugVisible = "log/debugVisible";

/// 日志配色全部取主题令牌：浅色主题=雾白面板 + 深色正文，深色主题=深色面板
/// —— 日志永远和全应用同一个世界，不再出现「浅色玻璃里塞一块黑板」的割裂感。
/// 字形层级按重要度拉开：正文 Text / 时间戳·间隔 TextFaint / 状态字带级别色。
/// 行级底纹直接用主题级 WarningBg / DangerBg（两套主题各自调好，对比度已过 AA）。
struct LogPalette {
    QColor body;
    QColor dim;
    QColor info;
    QColor ok;
    QColor warn;
    QColor err;
    QColor trace;
    QColor sectionBand;   ///< 区段标题条：AccentSoft（各主题自带的柔光强调）
    QColor warnBand;
    QColor errBand;
};

LogPalette logPalette() {
    const ThemeManager& tm = ThemeManager::instance();
    LogPalette palette;
    palette.body = tm.color(ColorToken::Text);
    palette.dim = tm.color(ColorToken::TextFaint);
    palette.trace = tm.color(ColorToken::TextFaint);
    palette.info = tm.color(ColorToken::LogInfo);
    palette.ok = tm.color(ColorToken::LogSuccess);
    palette.warn = tm.color(ColorToken::LogWarning);
    palette.err = tm.color(ColorToken::LogError);
    palette.sectionBand = tm.color(ColorToken::AccentSoft);
    palette.warnBand = tm.color(ColorToken::WarningBg);
    palette.errBand = tm.color(ColorToken::DangerBg);
    return palette;
}

QColor levelColor(const LogPalette& palette, LogLevel level) {
    switch (level) {
        case LogLevel::Ok:      return palette.ok;
        case LogLevel::Warning: return palette.warn;
        case LogLevel::Error:   return palette.err;
        case LogLevel::Trace:   return palette.trace;
        case LogLevel::Section:
        case LogLevel::Footer:  return palette.info;
        case LogLevel::Info:
        default:                return palette.info;
    }
}

QString levelBadge(LogLevel level) {
    switch (level) {
        case LogLevel::Ok:      return QStringLiteral("OK");
        case LogLevel::Warning: return QStringLiteral("WARN");
        case LogLevel::Error:   return QStringLiteral("ERROR");
        case LogLevel::Trace:   return QStringLiteral("TRACE");
        case LogLevel::Info:
        default:                return QStringLiteral("INFO");
    }
}

const char* kEdlPrefix = "[EDL] ";

QString stripEdlPrefix(const QString& body) {
    return body.startsWith(QLatin1String(kEdlPrefix))
               ? body.mid(static_cast<int>(qstrlen(kEdlPrefix)))
               : body;
}

/// 行间隔列的宽度（字符数）。`+12.4s` / `+3m12s` 正好 6 格，
/// 等宽字体下「有间隔」与「无间隔」两种行的左边界才能对齐。
constexpr int kGapWidth = 6;
/// 间隔小于这个值就不显示：满屏 `+0.1s` 只是噪音，用户要看的是「哪一步卡住了」。
constexpr qint64 kGapThresholdMs = 800;

/// 真正决定「这一行长什么样」的级别。
/// 操作行（beginOperation→appendOperation）的 level 恒为 Info —— 级别留给筛选和
/// 落盘用，界面上的符号/颜色另按 OK/Error 走，这样筛选口径与视觉呈现互不干扰。
LogLevel displayLevel(LogLevel level, bool hasStatus, bool statusOk) {
    if (hasStatus) return statusOk ? LogLevel::Ok : LogLevel::Error;
    return level;
}

/// 级别符号：一列 1 个字符，充当整篇日志的「脊椎」。
/// Info/Trace 用圆点——硬 `·` 在小字号下几乎看不见，`●` 饱满但不抢戏。
QString levelGlyph(LogLevel level) {
    switch (level) {
        case LogLevel::Ok:      return QStringLiteral("✓");
        case LogLevel::Warning: return QStringLiteral("!");
        case LogLevel::Error:   return QStringLiteral("✕");
        case LogLevel::Section: return QStringLiteral("▍");
        case LogLevel::Footer:  return QStringLiteral("▪");
        case LogLevel::Trace:   return QStringLiteral("·");
        case LogLevel::Info:
        default:                return QStringLiteral("●");
    }
}

/// 毫秒 → 人类可读耗时：`0.92s` / `12.4s` / `3m12s`。
QString formatDuration(qint64 ms) {
    if (ms < 0) return QString();
    if (ms < 10000) return QStringLiteral("%1s").arg(ms / 1000.0, 0, 'f', 2);
    if (ms < 60000) return QStringLiteral("%1s").arg(ms / 1000.0, 0, 'f', 1);
    const qint64 totalSec = ms / 1000;
    return QStringLiteral("%1m%2s")
        .arg(totalSec / 60)
        .arg(totalSec % 60, 2, 10, QLatin1Char('0'));
}

} // namespace

LogView::LogView(QWidget* parent) : QWidget(parent) {
    buildUi();
    m_flushTimer = new QTimer(this);
    m_flushTimer->setInterval(FlushIntervalMs);
    connect(m_flushTimer, &QTimer::timeout, this, [this]() { flush(); });

    connect(&ThemeManager::instance(), &ThemeManager::themeChanged, this,
            [this](bool) { recolor(); });

    // 构造时按上次的「详细」档位初始化：控制中心里拨过之后，新开的页面要跟着走。
    m_debugVisible = QSettings().value(QLatin1String(kKeyDebugVisible), false).toBool();
    liveViews().insert(this);
}

LogView::~LogView() { liveViews().remove(this); }

void LogView::setGlobalDebugVisible(bool visible) {
    QSettings().setValue(QLatin1String(kKeyDebugVisible), visible);
    const auto views = liveViews();
    for (LogView* view : views) view->setDebugVisible(visible);
}

bool LogView::globalDebugVisible() {
    return QSettings().value(QLatin1String(kKeyDebugVisible), false).toBool();
}

void LogView::buildUi() {
    setObjectName(QStringLiteral("logView"));

    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(0);

    m_edit = new QTextEdit(this);
    m_edit->setObjectName(QStringLiteral("logTextEdit"));
    m_edit->setReadOnly(true);
    m_edit->setUndoRedoEnabled(false);
    m_edit->setAcceptRichText(false);
    m_edit->setFrameShape(QFrame::NoFrame);
    m_edit->setLineWrapMode(QTextEdit::WidgetWidth);

    QFont mono;
    mono.setFamilies({QStringLiteral("Cascadia Mono"), QStringLiteral("Consolas"),
                      QStringLiteral("monospace")});
    mono.setStyleHint(QFont::Monospace);
    mono.setPointSizeF(9.0);
    m_edit->setFont(mono);

    // 空态提示：日志面板在多数页面里是 flex:1 撑满的，没有日志时是一整块空白
    // （浅色主题下就是一块刺眼的白板）。这里垫一句"做什么才会出日志"。
    // 🔴 必须是**浮在编辑框上**的兄弟控件，不能排进布局 ——
    //    排进布局会把 QTextEdit 挤小，有日志时布局还会跳一下。
    m_emptyHint = new QLabel(m_edit);
    m_emptyHint->setObjectName(QStringLiteral("logEmptyHint"));
    m_emptyHint->setAlignment(Qt::AlignCenter);
    m_emptyHint->setWordWrap(true);
    m_emptyHint->setAttribute(Qt::WA_TransparentForMouseEvents, true);
    m_emptyHint->setText(QStringLiteral("暂无日志 · 开始操作后这里会逐行记录"));
    m_emptyHint->hide();
    m_edit->viewport()->installEventFilter(this);

    layout->addWidget(m_edit);
    m_edit->document()->setMaximumBlockCount(MaxLines + m_trimSlack);

    // 构造完立刻按当前文档状态摆一次（页面初始化时 flush/clear 都不会跑）。
    QTimer::singleShot(0, this, [this] { updateEmptyHint(); });
}

// ── 追加接口 ──────────────────────────────────────────────────────────────

void LogView::appendLine(LogLevel level, const QString& text) {
    Line line;
    line.time = QDateTime::currentDateTime();
    line.level = level;
    line.body = stripEdlPrefix(text);
    switch (level) {
        case LogLevel::Ok:
            line.operationStyle = false; // OK 保留徽章
            break;
        case LogLevel::Warning:
        case LogLevel::Error:
            line.colorizeBody = true; // 异常行整行醒目
            break;
        case LogLevel::Trace:
            line.operationStyle = true;
            line.dim = true;
            break;
        case LogLevel::Section:
        case LogLevel::Footer:
            line.operationStyle = true;
            break;
        case LogLevel::Info:
        default:
            // 常态行不带级别徽章（满屏 INFO 是噪音）。
            line.operationStyle = true;
            break;
    }
    enqueue(line);
}

void LogView::beginOperation(const QString& body) {
    // 记起始时刻：appendOperation 收尾时用它算这一步实际跑了多久。
    m_opStartedMs.storeRelease(QDateTime::currentMSecsSinceEpoch());

    Line line;
    line.time = QDateTime::currentDateTime();
    line.level = LogLevel::Info;
    line.body = stripEdlPrefix(body);
    line.operationStyle = true;
    line.awaitingStatus = true;
    enqueue(line);
}

void LogView::appendOperation(const QString& body, bool ok) {
    const qint64 nowMs = QDateTime::currentMSecsSinceEpoch();
    const qint64 startedMs = m_opStartedMs.fetchAndStoreRelease(0);
    // 只有真的配过 beginOperation 才算耗时；单独调 appendOperation 时 startedMs=0。
    const qint64 durationMs =
        (startedMs > 0 && nowMs > startedMs) ? (nowMs - startedMs) : -1;
    const QString status = ok ? QStringLiteral("OK") : QStringLiteral("Error");

    // 一次操作在日志里只占**一行**（2026-10-18「日志有点杂」）：
    // 收尾不再新增一行，而是把 begin 行尾的 `....` 就地换成 `OK (0.8s)`。
    // 12 个分区的刷写因此从 24 行降到 12 行。
    {
        QMutexLocker lock(&m_mutex);
        for (int i = m_history.size() - 1; i >= 0; --i) {
            Line& l = m_history[i];
            if (!l.operationStyle || !l.awaitingStatus) break;   // 没有配对，走退化分支
            l.awaitingStatus = false;
            l.hasStatus = true;
            l.statusText = status;
            l.statusOk = ok;
            l.durationMs = durationMs;

            // 还没画到文档上：直接把它改成完成行，flush 时就是一行收尾态。
            for (int p = m_pending.size() - 1; p >= 0; --p) {
                Line& queued = m_pending[p];
                if (!queued.operationStyle || !queued.awaitingStatus) continue;
                queued.awaitingStatus = false;
                queued.hasStatus = true;
                queued.statusText = status;
                queued.statusOk = ok;
                queued.durationMs = durationMs;
                scheduleFlush();
                return;
            }

            m_pendingOpStatus.append(PendingOpStatus{ body, ok, durationMs });
            scheduleFlush();
            return;
        }
    }

    // 没有配对的 beginOperation（单独调用）：退化成一行独立的完成行。
    Line line;
    line.time = QDateTime::currentDateTime();
    line.level = LogLevel::Info;
    line.body = stripEdlPrefix(body);
    line.operationStyle = true;
    line.hasStatus = true;
    line.statusText = status;
    line.statusOk = ok;
    line.durationMs = durationMs;
    enqueue(line);
}

bool LogView::patchOpenOperation(const PendingOpStatus& op) {
    if (m_openOpBlockPos < 0) return false;
    QTextDocument* doc = m_edit->document();
    QTextBlock block = doc->findBlock(m_openOpBlockPos);
    if (!block.isValid() || !block.text().endsWith(QStringLiteral("...."))) {
        m_openOpBlockPos = -1;
        return false;
    }

    const LogPalette palette = logPalette();
    const QColor dim = palette.dim;
    const QColor accent = levelColor(palette, op.ok ? LogLevel::Ok : LogLevel::Error);

    QTextCursor cur(block);
    cur.movePosition(QTextCursor::EndOfBlock);
    cur.movePosition(QTextCursor::Left, QTextCursor::KeepAnchor, 4);   // 选中 `....`
    cur.removeSelectedText();

    QTextCharFormat plain;
    plain.setForeground(dim);
    cur.insertText(QStringLiteral("  "), plain);

    QTextCharFormat strong;
    strong.setForeground(accent);
    strong.setFontWeight(QFont::DemiBold);
    cur.insertText(op.ok ? QStringLiteral("OK") : QStringLiteral("Error"), strong);

    if (op.durationMs >= 0) {
        QTextCharFormat weak;
        weak.setForeground(dim);
        cur.insertText(QStringLiteral("   (%1)").arg(formatDuration(op.durationMs)), weak);
    }

    m_openOpBlockPos = -1;
    return true;
}

void LogView::appendVersionBlock(const QVector<VersionRow>& rows, const QString& summary) {
    // 块头（强调色加粗标题）。
    {
        Line head;
        head.time = QDateTime::currentDateTime();
        head.level = LogLevel::Ok;
        head.body = QStringLiteral("设备版本信息");
        head.operationStyle = true;
        head.colorizeBody = true;
        enqueue(head);
    }
    if (!summary.trimmed().isEmpty()) {
        Line s;
        s.time = QDateTime::currentDateTime();
        s.level = LogLevel::Info;
        s.body = summary;
        s.operationStyle = true;
        enqueue(s);
    }
    for (const VersionRow& row : rows) {
        Line line;
        line.time = QDateTime::currentDateTime();
        line.level = LogLevel::Info;
        line.body = row.first;                                     // 名称加粗
        line.nameValue = true;
        line.colorizeBody = true;
        line.operationStyle = true;
        if (!row.second.isEmpty()) {
            line.bodySuffix = QStringLiteral("：") + row.second;    // 值正文色
        }
        enqueue(line);
    }
}

void LogView::clear() {
    {
        QMutexLocker lock(&m_mutex);
        m_history.clear();
        m_pending.clear();
        m_pendingOpStatus.clear();
    }
    m_edit->clear();
    m_lastRenderedMs = 0;
    m_opStartedMs.storeRelease(0);
    m_openOpBlockPos = -1;
    updateEmptyHint();
}

// 空态提示：文档为空才显示，有内容立刻收起。
// 放在 flush() 末尾与 clear() 里各调一次 —— 这两个是文档内容变化的唯一入口。
// 🔴 提示是 m_edit 的子控件，位置要手动摆到编辑框的**视口**中央：
//    它是浮层，不参与布局，不摆位置就停在 (0,0)。
void LogView::updateEmptyHint()
{
    if (!m_emptyHint) return;
    const bool empty = m_edit->document()->isEmpty();
    if (empty == !m_emptyHint->isHidden()) return;   // 状态没变
    m_emptyHint->setVisible(empty);
    if (empty) {
        const QRect vp = m_edit->viewport()->geometry();
        m_emptyHint->setGeometry(vp);
        m_emptyHint->raise();
    }
}

// 窗口尺寸变了也要重摆浮层（日志面板经常跟着布局伸缩）。
void LogView::resizeEvent(QResizeEvent* event)
{
    QWidget::resizeEvent(event);
    if (m_emptyHint && !m_emptyHint->isHidden())
        m_emptyHint->setGeometry(m_edit->viewport()->geometry());
}

bool LogView::eventFilter(QObject* watched, QEvent* event)
{
    if (watched == m_edit->viewport() && event->type() == QEvent::Resize &&
        m_emptyHint && !m_emptyHint->isHidden()) {
        m_emptyHint->setGeometry(m_edit->viewport()->geometry());
    }
    return QWidget::eventFilter(watched, event);
}

// ── 筛选 ──────────────────────────────────────────────────────────────────

void LogView::setFilter(LogLevel level) {
    m_filter = static_cast<int>(level);
    m_debugVisible = (level == LogLevel::Trace);
    {
        QMutexLocker lock(&m_mutex);
        m_pending.clear(); // 旧档位下排进去的行丢掉，否则重建后会漏出来
    }
    rebuild();
}

void LogView::clearFilter() {
    m_filter = -1;
    m_debugVisible = true;
    {
        QMutexLocker lock(&m_mutex);
        m_pending.clear();
    }
    rebuild();
}

void LogView::setNormalFilter() {
    m_filter = -1;
    m_debugVisible = false; // 常规 = 除 TRACE 之外的一切
    {
        QMutexLocker lock(&m_mutex);
        m_pending.clear();
    }
    rebuild();
}

void LogView::setDebugVisible(bool visible) {
    m_debugVisible = visible;
    {
        QMutexLocker lock(&m_mutex);
        m_pending.clear();
    }
    rebuild();
}

bool LogView::matches(const Line& line) const {
    // TRACE 详细行：由 debugVisible 控制。
    if (line.level == LogLevel::Trace && !m_debugVisible) return false;
    if (m_filter < 0) return true;
    return static_cast<int>(line.level) == m_filter;
}

// ── 入队 / 批量渲染 ────────────────────────────────────────────────────────

void LogView::enqueue(const Line& line) {
    // 先汇到 UI 线程再入队：内部结构与 QTimer 都不是线程安全的。
    // 线程池线程直接入队会与 UI 线程的 flush 竞争。转 UI 线程后所有内部结构
    // 都由 m_mutex 保护，且 flush 只在 UI 线程跑。
    if (QThread::currentThread() != this->thread()) {
        Line copy = line;
        QMetaObject::invokeMethod(
            this, [this, copy]() { enqueue(copy); }, Qt::QueuedConnection);
        return;
    }

    // 落盘（「上传日志给开发者」的数据源，见 kc/diag/SessionLog）。
    // 🔴 必须在筛选判定**之前**写：文件里保留完整流水，不被界面上的
    //    「常规 / 详细」档位裁掉 —— 开发者排查时要的正是被裁掉的 TRACE。
    QString fileText = line.body;
    if (!line.bodySuffix.isEmpty()) fileText += line.bodySuffix;
    if (line.hasStatus && !line.statusText.isEmpty())
        fileText += QStringLiteral(" → ") + line.statusText;
    kc::diag::SessionLog::instance().append(line.time, levelBadge(line.level), fileText);

    {
        QMutexLocker lock(&m_mutex);
        // 历史**全量**留存：常规档期间被裁掉的 TRACE 也要能进历史，否则用户中途
        // 开「详细」档时重放不出这段时间的 Firehose 原始帧（与 SessionLog 落盘
        // 不裁的口径一致 —— 落盘注释里说的「开发者要的正是被裁掉的 TRACE」）。
        m_history.append(line);
        if (m_history.size() > MaxLines + m_trimSlack) {
            m_history.remove(0, m_history.size() - MaxLines);
        }
        if (!matches(line)) return;
        m_pending.append(line);
    }
    scheduleFlush();
}

void LogView::scheduleFlush() {
    if (!m_flushTimer->isActive()) {
        m_flushTimer->start();
    }
}

void LogView::flush() {
    QVector<Line> batch;
    QVector<PendingOpStatus> ops;
    {
        QMutexLocker lock(&m_mutex);
        if (m_pending.isEmpty() && m_pendingOpStatus.isEmpty()) {
            m_flushTimer->stop();
            return;
        }
        batch.swap(m_pending);
        ops.swap(m_pendingOpStatus);
    }

    for (const Line& line : batch) {
        renderLine(line);
    }

    // 收尾请求必须在**本批渲染之后**处理：begin 行可能就在这一批里，
    // 先补后缀会找不到块（m_openOpBlockPos 还是 -1）。
    int rendered = batch.size();
    for (const PendingOpStatus& op : ops) {
        if (patchOpenOperation(op)) continue;
        // 那行没画到文档上（被筛掉 / 已被裁掉 / 从没渲染过）→ 补一条独立完成行，
        // 否则用户看到的是「有开始没结果」。
        Line line;
        line.time = QDateTime::currentDateTime();
        line.level = LogLevel::Info;
        line.body = stripEdlPrefix(op.body);
        line.operationStyle = true;
        line.hasStatus = true;
        line.statusText = op.ok ? QStringLiteral("OK") : QStringLiteral("Error");
        line.statusOk = op.ok;
        line.durationMs = op.durationMs;
        renderLine(line);
        ++rendered;
    }

    trimDocument();

    // 滚底整批只做一次（原实现一行一次）。
    if (autoScroll()) {
        auto* bar = m_edit->verticalScrollBar();
        bar->setValue(bar->maximum());
    }

    // 有内容了就把空态提示收起来（文档内容变化的第二个入口）。
    updateEmptyHint();

    if (m_onAppended) m_onAppended(rendered);
}

void LogView::renderLine(const Line& line) {
    QTextCursor cur(m_edit->document());
    cur.movePosition(QTextCursor::End);

    const LogPalette palette = logPalette();
    const QColor bodyColor0 = palette.body;
    const QColor dim = palette.dim;
    const LogLevel shown = displayLevel(line.level, line.hasStatus, line.statusOk);
    const QColor accent = levelColor(palette, shown);

    auto insert = [&cur](const QString& text, const QColor& color, bool bold) {
        if (text.isEmpty()) return;
        QTextCharFormat fmt;
        fmt.setForeground(color);
        if (bold) fmt.setFontWeight(QFont::DemiBold);
        cur.insertText(text, fmt);
    };
    // 段落格式（行距 / 底色）作用在「光标所在块」。当前块已有内容时先换块，
    // 否则直接套用 —— 否则文档开头会多出一条空行。
    auto startBlock = [&cur](const QTextBlockFormat& bf) {
        if (cur.block().text().isEmpty() && cur.block().blockNumber() == 0) {
            cur.setBlockFormat(bf);
        } else {
            cur.insertBlock(bf);
        }
    };

    // ── 时间列 ───────────────────────────────────────────────────────────
    // 两段信息：① 绝对时刻 HH:mm:ss（跟外部日志/截图对时间用）；
    //             ② 距上一行的间隔 +12.4s（一眼看出「哪一步卡住了」）。
    // 间隔小于阈值留空，但**宽度恒定**，否则有间隔的行会整体右移、左边界参差。
    const qint64 lineMs = line.time.toMSecsSinceEpoch();
    QString gapText;
    if (m_lastRenderedMs > 0 && lineMs > m_lastRenderedMs) {
        const qint64 delta = lineMs - m_lastRenderedMs;
        if (delta >= kGapThresholdMs) {
            gapText = QStringLiteral("+") + formatDuration(delta);
        }
    }
    m_lastRenderedMs = lineMs;
    const QString gap = gapText.rightJustified(kGapWidth, QLatin1Char(' '));
    const QString stamp = line.time.toString(QStringLiteral("HH:mm:ss"));

    // ── 段头：整行柔光底 + 加粗强调色标题 + 上下留白 ─────────────────────
    if (line.level == LogLevel::Section) {
        QTextBlockFormat bf;
        bf.setTopMargin(14);
        bf.setBottomMargin(5);
        bf.setBackground(palette.sectionBand);
        startBlock(bf);
        insert(stamp, dim, false);
        insert(QStringLiteral("  "), dim, false);
        insert(gap, dim, false);
        insert(QStringLiteral("  "), dim, false);
        insert(levelGlyph(line.level), accent, true);
        insert(QStringLiteral("  "), accent, true);
        insert(line.body, accent, true);
        return;
    }

    // ── 收尾统计：`▪ 完成，耗时 12.34s` ──────────────────────────────────
    if (line.level == LogLevel::Footer) {
        QTextBlockFormat bf;
        bf.setTopMargin(3);
        bf.setBottomMargin(2);
        startBlock(bf);
        insert(stamp, dim, false);
        insert(QStringLiteral("  "), dim, false);
        insert(gap, dim, false);
        insert(QStringLiteral("  "), dim, false);
        insert(levelGlyph(line.level), accent, true);
        insert(QStringLiteral("  "), accent, true);
        insert(line.body, accent, true);
        return;
    }

    // ── 普通行 ───────────────────────────────────────────────────────────
    QTextBlockFormat bf;
    if (line.level == LogLevel::Error) {
        // 失败行整行主题级 DangerBg：扫读定位，颜色由各主题自己配
        bf.setBackground(palette.errBand);
        bf.setTopMargin(1);
        bf.setBottomMargin(1);
    } else if (line.level == LogLevel::Warning) {
        bf.setBackground(palette.warnBand);
    } else {
        bf.setTopMargin(2);
        bf.setBottomMargin(2);
    }
    startBlock(bf);

    insert(stamp, dim, false);
    insert(QStringLiteral("  "), dim, false);
    insert(gap, dim, false);
    insert(QStringLiteral("  "), dim, false);
    insert(levelGlyph(shown), shown == LogLevel::Info ? dim : accent, shown != LogLevel::Info);

    // 详细行缩进 4 格：Firehose 原始帧、寄存器读数这类「支撑证据」沉到下一层，
    // 主流程行始终贴着左边界，扫读时不会被细节打断。
    if (line.level == LogLevel::Trace) insert(QStringLiteral("    "), dim, false);

    const QColor textColor = line.dim ? dim : (line.colorizeBody ? accent : bodyColor0);
    insert(QStringLiteral(" ") + line.body, textColor, line.nameValue);

    if (!line.bodySuffix.isEmpty()) insert(line.bodySuffix, bodyColor0, false);

    // ── 操作行状态（TMF 风格 `Start Write boot.... → OK`）─────────────────
    // 🔴 这里此前是空的：statusText 只在 toPlainText() 导出时被拼进纯文本，
    //    界面上**根本不显示** —— Fastboot / 应用管理页那套
    //    beginOperation → appendOperation 一直是「两行一模一样的文本」，
    //    既没有 OK 也没有失败标记，看不出这一步到底成没成。
    if (line.awaitingStatus && !line.hasStatus) {
        insert(QStringLiteral("...."), dim, false);   // 等待中
        // 记下块起点：收尾时用它把 `....` 原地换成 `OK`，一次操作只占一行。
        m_openOpBlockPos = cur.block().position();
    }
    if (line.hasStatus && !line.statusText.isEmpty()) {
        insert(QStringLiteral("  "), dim, false);
        insert(line.statusText, accent, true);        // OK 绿 / Error 红
    }

    // 操作耗时：`(1.24s)` 压在收尾行末尾，与左边的间隔列互补 ——
    // 间隔列回答「这一步离上一步隔了多久」，这里回答「这一步本身跑了多久」。
    if (line.durationMs >= 0) {
        insert(QStringLiteral("   "), dim, false);
        insert(QStringLiteral("(%1)").arg(formatDuration(line.durationMs)), dim, false);
    }
}

void LogView::trimDocument() {
    QTextDocument* doc = m_edit->document();
    if (doc->blockCount() <= MaxLines + m_trimSlack) return;
    // 攒一批再裁：攒到多出 TrimSlack 行才统一裁，把「逐行裁」摊成「每 64 行裁一次」。
    QTextCursor cur(doc);
    cur.movePosition(QTextCursor::Start);
    while (doc->blockCount() > MaxLines) {
        cur.select(QTextCursor::BlockUnderCursor);
        cur.removeSelectedText();
        if (!cur.movePosition(QTextCursor::NextBlock)) break;
        cur.deleteChar();
    }
}

void LogView::rebuild() {
    m_edit->clear();
    m_lastRenderedMs = 0; // 重放要重算行间隔，否则首行会跟上一屏的最后一行比
    // 文档被清空 → 之前记的块位置全部作废（重放时遇到未完结行会重新记）。
    m_openOpBlockPos = -1;
    QVector<Line> snapshot;
    {
        QMutexLocker lock(&m_mutex);
        snapshot = m_history;
    }
    for (const Line& line : snapshot) {
        if (matches(line)) renderLine(line);
    }
    if (autoScroll()) {
        auto* bar = m_edit->verticalScrollBar();
        bar->setValue(bar->maximum());
    }
}

QString LogView::toPlainText() {
    return m_edit->toPlainText();
}

void LogView::recolor() {
    // 段落里的画刷是渲染时定格的 —— 主题切换只换令牌，画在文档上的旧颜色
    // 不会跟着变：浅色下的黑字留在深色主题里 = 整片日志看不见。
    {
        QMutexLocker lock(&m_mutex);
        m_pending.clear();
    }
    rebuild();
}

void LogView::attachStatus(int /*pos*/, const Line& /*line*/) {
    // 状态后缀在 renderLine/rebuild 时直接画入（与 C# 的 AttachStatusRun 对应）；
    // 本函数预留给"行已渲染后再补后缀"的高频路径，当前统一走 rebuild。
}

} // namespace kc::ui
