#include "ui/widgets/TableEmptyHint.h"

#include <QAbstractItemModel>
#include <QEvent>
#include <QLabel>
#include <QTableView>
#include <QVBoxLayout>

namespace kc::ui {

namespace {
constexpr const char* kDefaultText = "暂无数据";
}

TableEmptyHint* TableEmptyHint::attach(QTableView* table, const QString& text)
{
    if (!table) return nullptr;
    // 幂等：同一张表只挂一条（页面重建时可能重复调用）。
    if (auto* existing = table->findChild<TableEmptyHint*>(QStringLiteral("tableEmptyHint")))
        return existing;

    auto* hint = new TableEmptyHint(table, text);
    hint->setObjectName(QStringLiteral("tableEmptyHint"));
    return hint;
}

TableEmptyHint::TableEmptyHint(QTableView* table, const QString& text)
    : QObject(table)
    , m_table(table)
    , m_text(text.isEmpty() ? QString::fromUtf8(kDefaultText) : text)
{
    // 🔴 父对象是 viewport 而不是表格本身：要盖在**内容区**上，
    //    盖在表格上会被表头挡住一半，还会跟着表头一起被点击。
    m_label = new QLabel(m_text, table->viewport());
    m_label->setObjectName(QStringLiteral("tableEmptyHintLabel"));
    m_label->setAlignment(Qt::AlignCenter);
    m_label->setWordWrap(true);
    // 不接鼠标：表格要能正常点选（空表也要能接右键菜单 / 双击）。
    m_label->setAttribute(Qt::WA_TransparentForMouseEvents, true);
    m_label->hide();

    // 盯 viewport 的尺寸变化（提示要居中且随窗口缩放）。
    m_viewport = table->viewport();
    table->viewport()->installEventFilter(this);

    // 模型变化走信号（eventFilter 收不到 rowsInserted —— 那是信号不是事件）。
    // 有些页面「先 new 表格、后 setModel」，所以延迟一拍再挂一次。
    watchModel(table->model());
    QMetaObject::invokeMethod(this, [this] {
        if (m_table) watchModel(m_table->model());
        refresh();
    }, Qt::QueuedConnection);
}

void TableEmptyHint::watchModel(QAbstractItemModel* model)
{
    if (model == m_watchedModel) return;
    if (m_watchedModel) m_watchedModel->disconnect(this);
    m_watchedModel = model;
    if (!m_watchedModel) return;
    connect(m_watchedModel, &QAbstractItemModel::rowsInserted, this, [this] { refresh(); });
    connect(m_watchedModel, &QAbstractItemModel::rowsRemoved, this, [this] { refresh(); });
    connect(m_watchedModel, &QAbstractItemModel::modelReset, this, [this] { refresh(); });
    connect(m_watchedModel, &QAbstractItemModel::layoutChanged, this, [this] { refresh(); });
}

// 🔴 析构顺序是这个类唯一真正危险的地方（2026-11-02「带表格页面退出必崩」的根因）：
//    hint 父 = table，label 父 = table->viewport()。
//    table 析构时先拆子对象 → viewport 先没 → m_label 悬空；而 eventFilter 还挂在
//    viewport 上，viewport 销毁过程中仍可能投递事件到本对象 → 摸悬空指针 → SIGSEGV。
//    所以：① 先摘掉 viewport 的事件过滤器；② 再断开模型信号；③ 最后才清指针。
//    三步顺序不能反（先清指针就再也摘不掉过滤器了）。
TableEmptyHint::~TableEmptyHint()
{
    // QPointer 在 viewport 被销毁后自动置空 —— 这里只碰它，不碰 m_table。
    if (m_viewport)
        m_viewport->removeEventFilter(this);
    if (m_watchedModel) {
        m_watchedModel->disconnect(this);
        m_watchedModel = nullptr;
    }
    m_label = nullptr;   // 子对象，由 Qt 父对象机制负责 delete
    m_table = nullptr;
}

void TableEmptyHint::setText(const QString& text)
{
    m_text = text.isEmpty() ? QString::fromUtf8(kDefaultText) : text;
    if (m_label) {
        m_label->setText(m_text);
        refresh();
    }
}

void TableEmptyHint::refresh()
{
    if (!m_table || !m_label) return;
    // 🔴 m_viewport 是 QPointer：viewport 一旦销毁就为空，说明 table 正在析构，
    //    此时**任何**对 m_label / m_table 的操作都可能踩到已释放对象。
    if (!m_viewport) return;

    auto* model = m_table->model();
    // 有模型但 0 行 → 显示；没有模型 → 也显示（页面还没接数据源）。
    const int rows = model ? model->rowCount() : 0;
    const bool empty = rows == 0;

    m_label->setVisible(empty);
    if (!empty) return;

    // 居中到 viewport。高度按内容给（多行文案不截断）。
    const QRect vp = m_table->viewport()->rect();
    const int maxW = qMax(120, vp.width() - 48);
    m_label->setFixedWidth(maxW);
    int h = m_label->heightForWidth(maxW);
    if (h <= 0) h = m_label->sizeHint().height();
    m_label->setGeometry(vp.left(), vp.top() + qMax(0, (vp.height() - h) / 2),
                         vp.width(), h);
    m_label->raise();
}

bool TableEmptyHint::eventFilter(QObject* watched, QEvent* event)
{
    // 🔴 这里**绝不能**再调 m_table->viewport()（2026-11-02「带表格页面退出必崩」真因）。
    //    table 析构时 QAbstractScrollArea 会先销毁 viewport，而本过滤器此时**仍挂在
    //    viewport 上**，viewport 析构过程中投递的事件会走进来；一调 viewport() 就是
    //    访问已销毁的成员（QAbstractScrollAreaPrivate::viewport 已失效）→ SIGSEGV。
    //    正确做法：只用 QPointer 判断 table 是否还活着，watched 本身已经是 viewport。
    if (!m_table) return QObject::eventFilter(watched, event);
    if (watched == m_viewport && event->type() == QEvent::Resize)
        refresh();
    return QObject::eventFilter(watched, event);
}

} // namespace kc::ui
