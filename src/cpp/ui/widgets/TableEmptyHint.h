#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  TableEmptyHint —— 空表格的占位提示（2026-11-02）
//
//  为什么要有这个：项目里 9 个页面、41 个 QTableWidget，绝大多数是「没数据时
//  只剩表头 + 一大块空白」。在浅色主题下那块空白是一整片刺眼的白（页底已经不
//  透明了，空白无处可藏），用户看不出是「还没加载」还是「加载失败」。
//
//  用法（由 BasePage 自动完成，页面不用管）：
//      TableEmptyHint::attach(table, QStringLiteral("还没有固件包 · 点「更改…」选目录"));
//
//  实现要点：
//   · 提示是表格 viewport 的**子控件**，不参与布局 —— 不挤表格、不加滚动条；
//   · 用事件过滤器盯 viewport 的 resize 与 model 的 rowsInserted/rowsRemoved/
//     modelReset，自动显隐；
//   · 只依赖 QtWidgets，零图片资源。
// ─────────────────────────────────────────────────────────────────────────────

#include <QObject>
#include <QPointer>
#include <QString>

class QAbstractItemModel;
class QLabel;
class QTableView;

namespace kc::ui {

class TableEmptyHint : public QObject {
    Q_OBJECT

public:
    /// 给 table 挂一条空态提示。table 为空 / 已经有提示时静默返回。
    /// @param text 提示文案；为空则用默认文案。
    static TableEmptyHint* attach(QTableView* table, const QString& text = QString());

    /// 改文案（页面可以按当前状态换一句，例如「还没有分区表」→「未检测到设备」）。
    void setText(const QString& text);

    /// 手动刷新显隐（模型换了 / 批量填充后调用；通常不必，事件过滤器已覆盖）。
    void refresh();

protected:
    bool eventFilter(QObject* watched, QEvent* event) override;

private:
    TableEmptyHint(QTableView* table, const QString& text);

    /// 🔴 析构必须主动解绑（2026-11-02 修「带表格的页面退出必崩」）。
    ///    hint 的父是 **table**，但 m_label 的父是 **table->viewport()** ——
    ///    销毁顺序是「table 先析构子对象」→ viewport 先没，m_label 随之悬空，
    ///    而事件过滤器还挂在 viewport 上，viewport 析构过程中的事件会回调到
    ///    这个半销毁的 hint 里 → SIGSEGV（截图能成功，崩在退出阶段，极难定位）。
    ///    这里在析构时先摘过滤器再清指针，顺序不能反。
    ~TableEmptyHint() override;

    /// 换绑模型信号（先 new 表格后 setModel 的页面靠延迟一拍补挂）。
    void watchModel(QAbstractItemModel* model);

    QTableView* m_table = nullptr;
    /// 记下 viewport 指针（QPointer：viewport 被销毁时自动置空）。
    /// 事件过滤器里只能比这个指针，**不能**再走 m_table->viewport() —— 见 .cpp 注释。
    QPointer<QWidget> m_viewport;
    QLabel* m_label = nullptr;
    QString m_text;
    QAbstractItemModel* m_watchedModel = nullptr;
};

} // namespace kc::ui
