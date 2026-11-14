// ─────────────────────────────────────────────────────────────────────────────
//  UiLayoutSmokeTest —— 全站布局冒烟（产品风重设计的机器验收）
//
//  为什么需要它：这次重设计动了 20 个页面的版式，而「排版坏了」不会让程序
//  报错，只会让用户看到裁切 / 横向滚动条 / 没有标题的页面。人眼看截图能发现，
//  但截图没法进 CI，也没法在每次改样式后重跑 —— 而这一轮改的就是样式。
//
//  断言四条（在「应用最小窗口」与更大两档尺寸下都要成立）：
//    ① 每页都有一条非空的页面头标题与副标题（旧外壳根本没渲染标题）；
//    ② 页面里没有「可用横向滚动范围」的滚动区（内容该自适应而不是溢出）；
//    ③ 没有控件被压到比自己的 minimumSizeHint 还窄（压不住就会画到外面，
//       表现为右侧按钮被裁掉一半 —— MTK 页的历史症状就出在这里）；
//    ④ 没有控件宽于窗口（右侧被裁切）。
//
//  🔴 只跑 QtWidgets + 离屏平台，不依赖设备 / 网络 / 磁盘资源。
// ─────────────────────────────────────────────────────────────────────────────

#include "ui/MainShell.h"
#include "ui/theme/ThemeManager.h"

#include <QAbstractScrollArea>
#include <QApplication>
#include <QLayout>
#include <QScrollArea>
#include <QScrollBar>
#include <QStackedWidget>
#include <QStringList>
#include <QTimer>
#include <QWidget>

#include <iostream>
#include <functional>
#include <string>

namespace {

int failures = 0;
QString currentPage;

struct Problem {
    QString kind;
    QString detail;
};

QString describe(QWidget* w)
{
    const QString cls = QString::fromLatin1(w->metaObject()->className());
    const QString name = w->objectName();
    return name.isEmpty() ? cls : cls + QLatin1Char('/') + name;
}

/// 递归收集控件（跳过 QScrollArea 的 viewport 内部，那里尺寸由内容决定）。
void collectWidgets(QWidget* root, QVector<QWidget*>& out)
{
    for (QObject* child : root->children()) {
        auto* w = qobject_cast<QWidget*>(child);
        if (!w) continue;
        if (w->objectName() == QLatin1String("qt_scrollarea_viewport")) continue;
        out.append(w);
        collectWidgets(w, out);
    }
}

/// 审一页，返回该页的问题清单（空 = 通过）。
QVector<Problem> auditPage(QWidget* page, const QSize& windowSize)
{
    QVector<Problem> problems;

    // 页头已按用户要求整体删除（连带各页主操作按钮）——本测试不再断言页头存在。

    // ② 横向滚动区
    for (QScrollArea* area : page->findChildren<QScrollArea*>()) {
        if (!area->isVisible()) continue;
        if (area->horizontalScrollBarPolicy() == Qt::ScrollBarAlwaysOff) continue;
        auto* bar = area->horizontalScrollBar();
        if (bar && bar->maximum() > 0) {
            problems.append({QStringLiteral("横向滚动条"),
                             QStringLiteral("%1 max=%2").arg(describe(area)).arg(bar->maximum())});
            // 调试钩子：KC_UI_DUMP_WIDE=1 时逐级打印「最小宽超过视口」的控件，
            // 直接定位是哪一个控件把横向滚动顶出来的（CI 默认不输出）。
            if (qEnvironmentVariableIntValue("KC_UI_DUMP_WIDE") == 1) {
                if (QWidget* container = area->widget()) {
                    QVector<QWidget*> wides;
                    collectWidgets(container, wides);
                    const int viewport = area->viewport()->width();
                    std::cerr << "[wide] container W=" << container->width()
                              << " sizeHint=" << container->sizeHint().width()
                              << " minHint=" << container->minimumSizeHint().width()
                              << " viewport=" << viewport << '\n';
                    // 逐行打印主布局（垂直）的各行宽度，定位是哪一行把 minHint 顶到 465。
                    std::function<void(QLayout*, int)> dumpLayout;
                    dumpLayout = [&dumpLayout](QLayout* layout, int depth) {
                        if (!layout) return;
                        for (int i = 0; i < layout->count(); ++i) {
                            QLayoutItem* item = layout->itemAt(i);
                            if (!item) continue;
                            const int minW = item->minimumSize().width();
                            const int hintW = item->sizeHint().width();
                            QString what;
                            if (QWidget* w = item->widget()) what = describe(w);
                            else if (QLayout* sub = item->layout()) what = QStringLiteral("layout#") + sub->objectName();
                            else what = QStringLiteral("<item>");
                            if (minW > 0 || hintW > 0) {
                                std::cerr << "[wide-row] d" << depth << " #" << i
                                          << " min=" << minW << " hint=" << hintW
                                          << " " << what.toUtf8().constData() << '\n';
                            }
                            dumpLayout(item->layout(), depth + 1);
                        }
                    };
                    dumpLayout(container->layout(), 0);
                    for (QWidget* w : wides) {
                        if (!w->isVisible()) continue;
                        const int minW = w->minimumSizeHint().width();
                        if (minW > viewport) {
                            std::cerr << "[wide] " << describe(w).toUtf8().constData()
                                      << "  min=" << minW
                                      << "  viewport=" << viewport << '\n';
                        }
                    }
                }
            }
        }
    }

    // ③④ 被压扁 / 溢出
    QVector<QWidget*> widgets;
    collectWidgets(page, widgets);
    int squeezed = 0;
    QString worstSqueezed;
    int worstDelta = 0;
    for (QWidget* w : widgets) {
        if (!w->isVisible()) continue;
        if (qobject_cast<QAbstractScrollArea*>(w)) continue;

        // 🔴 水平策略为 Ignored 的控件**允许**窄于 minimumSizeHint —— 这是 Qt 的
        //    契约（调用方明确表示「宽度由布局决定，内容自己截断」）。典型场景：
        //    只读路径 / 长 ID 的读数标签，必须能缩，否则它会把整栏宽度顶大、
        //    旁边的按钮被挤出窗口。这类控件不算「被压扁」。
        const bool shrinkable =
            w->sizePolicy().horizontalPolicy() == QSizePolicy::Ignored;

        const QSize minimum = w->minimumSizeHint();
        if (!shrinkable && minimum.width() > 40 && w->width() > 0 &&
            w->width() + 2 < minimum.width()) {
            ++squeezed;
            const int delta = minimum.width() - w->width();
            if (delta > worstDelta) {
                worstDelta = delta;
                worstSqueezed = QStringLiteral("%1 宽 %2 < 最小 %3")
                                    .arg(describe(w))
                                    .arg(w->width())
                                    .arg(minimum.width());
            }
        }
        if (w->width() > windowSize.width()) {
            problems.append({QStringLiteral("控件宽于窗口"),
                             QStringLiteral("%1 宽 %2 > %3")
                                 .arg(describe(w))
                                 .arg(w->width())
                                 .arg(windowSize.width())});
        }
    }
    if (squeezed > 0) {
        problems.append({QStringLiteral("控件被压扁"),
                         QStringLiteral("%1 个，最严重：%2").arg(squeezed).arg(worstSqueezed)});
    }
    return problems;
}

} // namespace

int main(int argc, char* argv[])
{
    if (qEnvironmentVariableIsEmpty("QT_QPA_PLATFORM")) qputenv("QT_QPA_PLATFORM", "offscreen");
    qputenv("KC_NO_ANIM", "1");
    QApplication app(argc, argv);
    app.setQuitOnLastWindowClosed(false);

    kc::ui::ThemeManager::instance().setDark(false);
    kc::ui::ThemeManager::instance().apply(app);

    kc::ui::MainShell shell;
    shell.show();
    app.processEvents();

    // 页面清单与 MainShell::registerPages() 一一对应（key 变了这里要同步）。
    const QStringList pages = {
        QStringLiteral("DeviceHome"),    QStringLiteral("EdlFlash"),
        QStringLiteral("FastbootFlash"), QStringLiteral("Payload"),
        QStringLiteral("OnePlusFlash"),  QStringLiteral("XiaomiFastboot"),
        QStringLiteral("MtkFlash"),      QStringLiteral("VisualFlash"),
        QStringLiteral("BatchFlash"),    QStringLiteral("AndroidTools"),
        QStringLiteral("Y700Root"),      QStringLiteral("Y700Download"),
        QStringLiteral("ScreenMirror"),  QStringLiteral("AppManager"),
        QStringLiteral("FileTransfer"),  QStringLiteral("CommandConsole"),
        QStringLiteral("Shortcuts"),     QStringLiteral("CloudDriver"),
        // 订阅页已删除（2026-11）：入口改为状态栏右下角读数 + SubscriptionDialog
        QStringLiteral("Settings"),      QStringLiteral("About"),
    };

    // 三档尺寸：应用最小窗口 / 默认 / 更大。最小档是最容易露馅的一档。
    const QVector<QSize> sizes = {QSize(1152, 740), QSize(1280, 820), QSize(1440, 900)};

    // 只审指定页面：KC_UI_TEST_PAGES=MtkFlash,EdlFlash
    // 用途是并行改版时各自只跑自己负责的页（否则一人一页没过，全员红）。
    QStringList only;
    const QString filter = qEnvironmentVariable("KC_UI_TEST_PAGES");
    if (!filter.isEmpty()) only = filter.split(QLatin1Char(','), Qt::SkipEmptyParts);

    for (const bool dark : {false, true}) {
        kc::ui::ThemeManager::instance().setDark(dark);
        kc::ui::ThemeManager::instance().apply(app);

        for (const QSize size : sizes) {
            shell.resize(size);
            app.processEvents();
            for (const QString& key : pages) {
                if (!only.isEmpty() && !only.contains(key)) continue;
                currentPage = key;
                shell.navigateTo(key);
                app.processEvents();

                auto* stack = shell.findChild<QStackedWidget*>();
                QWidget* page = stack ? stack->currentWidget() : nullptr;
                if (!page) {
                    std::cerr << "FAIL [" << key.toStdString() << "] 找不到页面控件\n";
                    ++failures;
                    continue;
                }

                const QVector<Problem> problems = auditPage(page, size);
                if (problems.isEmpty()) continue;

                ++failures;
                std::cerr << "FAIL [" << key.toStdString() << "] "
                          << size.width() << 'x' << size.height() << " 主题="
                          << (dark ? "dark" : "light") << '\n';
                for (const Problem& p : problems) {
                    std::cerr << "       " << p.kind.toStdString() << "："
                              << p.detail.toStdString() << '\n';
                }
            }
        }
    }

    std::cout << (failures == 0 ? "PASS" : "FAIL") << " 布局冒烟："
              << (failures == 0 ? "全部页面通过" : std::to_string(failures) + " 组检查失败")
              << '\n';
    return failures == 0 ? 0 : 1;
}