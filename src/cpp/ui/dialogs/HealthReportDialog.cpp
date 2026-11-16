#include "ui/dialogs/HealthReportDialog.h"

#include "kc/version.h"
#include "ui/widgets/NotificationBar.h"

#include <QDateTime>
#include <QFileDialog>
#include <QImage>
#include <QLabel>
#include <QLinearGradient>
#include <QPainter>
#include <QPainterPath>
#include <QPixmap>
#include <QRadialGradient>
#include <QtMath>

#include <cmath>
#include <vector>

// MinGW 默认有 M_PI；MSVC 默认没有。两个都兜底，避免跨工具链炸。
#ifndef M_PI
constexpr double kPi = 3.14159265358979323846;
#else
constexpr double kPi = M_PI;
#endif
constexpr double kHalfPi = kPi / 2.0;

namespace {

constexpr int kPosterW = 900;
constexpr int kPosterH = 1150;

// ── 六个维度的趣味评分（拍脑袋模型，仅供娱乐）───────────────────────────
struct Axis {
    QString name;
    int score = 70;   // 0-100
    bool known = true;
};

std::vector<Axis> buildAxes(const kc::ui::HealthReportInput& in)
{
    std::vector<Axis> axes;
    axes.reserve(6);

    { // 电量
        Axis a{QStringLiteral("电量"), 70, in.batteryLevel >= 0};
        if (in.batteryLevel >= 0) {
            const int b = in.batteryLevel;
            a.score = b >= 80 ? 100 : b >= 50 ? 80 : b >= 20 ? 55 : 25;
        }
        axes.push_back(a);
    }
    { // 补丁时鲜
        Axis a{QStringLiteral("补丁时鲜"), 70, in.securityPatchYear > 0};
        if (in.securityPatchYear > 0) {
            const int y = in.securityPatchYear;
            a.score = y >= 2026 ? 100 : y == 2025 ? 78 : y == 2024 ? 55 : y == 2023 ? 35 : 45;
        }
        axes.push_back(a);
    }
    { // Root 安稳度（不 Root = 更稳）
        Axis a{QStringLiteral("Root 安稳度"), 75, in.rootKnown >= 0};
        if (in.rootKnown == 0) a.score = 100;
        else if (in.rootKnown == 1) a.score = 60;
        axes.push_back(a);
    }
    { // 存储余量
        Axis a{QStringLiteral("存储余量"), 70, in.storageFreePercent >= 0};
        if (in.storageFreePercent >= 0) {
            const int s = in.storageFreePercent;
            a.score = s >= 40 ? 100 : s >= 25 ? 80 : s >= 10 ? 60 : 35;
        }
        axes.push_back(a);
    }
    { // 引导风险（锁 = 稳）
        Axis a{QStringLiteral("引导风险"), 75, in.bootloaderLocked >= 0};
        if (in.bootloaderLocked == 1) a.score = 100;
        else if (in.bootloaderLocked == 0) a.score = 70;
        axes.push_back(a);
    }
    { // 手气指数：跟机型名绑定，同一台设备每次都一样，比每次随机更讲武德
        const uint h = qHash(in.model);
        Axis a{QStringLiteral("手气指数"), int(55 + (h % 45)), true};
        axes.push_back(a);
    }
    return axes;
}

QString verdictFor(int score)
{
    if (score >= 88) return QStringLiteral("老司机认证：这台机器状态绝了");
    if (score >= 75) return QStringLiteral("态势良好，放心刷");
    if (score >= 60) return QStringLiteral("小有疲态，注意保养");
    return QStringLiteral("需要你多看两眼，别硬上");
}

QImage renderReport(const kc::ui::HealthReportInput& in,
                    const std::vector<Axis>& axes,
                    int overall)
{
    QImage img(kPosterW, kPosterH, QImage::Format_ARGB32_Premultiplied);
    img.fill(Qt::transparent);
    QPainter p(&img);
    p.setRenderHint(QPainter::Antialiasing, true);
    p.setRenderHint(QPainter::TextAntialiasing, true);

    // ── 背景：深青 → 近黑 + 两团霓虹辉光 ─────────────────────────────
    QLinearGradient bg(0, 0, 0, kPosterH);
    bg.setColorAt(0.0, QColor(0x0F2A2E));
    bg.setColorAt(0.5, QColor(0x101B26));
    bg.setColorAt(1.0, QColor(0x0B0F16));
    p.fillRect(0, 0, kPosterW, kPosterH, bg);

    QRadialGradient glow1(QPointF(kPosterW * 0.15, kPosterH * 0.15), 380);
    glow1.setColorAt(0.0, QColor(61, 255, 178, 130));
    glow1.setColorAt(1.0, QColor(61, 255, 178, 0));
    p.fillRect(0, 0, kPosterW, kPosterH, glow1);

    QRadialGradient glow2(QPointF(kPosterW * 0.9, kPosterH * 0.45), 360);
    glow2.setColorAt(0.0, QColor(77, 215, 255, 110));
    glow2.setColorAt(1.0, QColor(77, 215, 255, 0));
    p.fillRect(0, 0, kPosterW, kPosterH, glow2);

    const QColor teal(0x3DFFB2);
    const QColor cyan(0x4DD7FF);

    // ── 标题 ─────────────────────────────────────────────────────────
    p.setPen(QColor(255, 255, 255, 235));
    QFont title = p.font();
    title.setPixelSize(72);
    title.setBold(true);
    p.setFont(title);
    p.drawText(QRectF(0, 40, kPosterW, 96), Qt::AlignHCenter | Qt::AlignVCenter,
               QStringLiteral("设备体检报告"));

    p.setPen(cyan);
    QFont sub = p.font();
    sub.setPixelSize(20);
    sub.setBold(false);
    p.setFont(sub);
    p.drawText(QRectF(0, 132, kPosterW, 34), Qt::AlignHCenter | Qt::AlignVCenter, in.model);

    // ── 雷达图 ───────────────────────────────────────────────────────
    const int n = int(axes.size());
    const QPointF center(kPosterW / 2.0, 490.0);
    const qreal R = 190.0;

    // 三圈参考多边形
    for (int ring = 1; ring <= 3; ++ring) {
        const qreal rr = R * ring / 3.0;
        QPainterPath path;
        for (int i = 0; i < n; ++i) {
            const qreal ang = -kHalfPi + i * (2.0 * kPi / n);
            const QPointF pt(center.x() + rr * std::cos(ang), center.y() + rr * std::sin(ang));
            if (i == 0) path.moveTo(pt); else path.lineTo(pt);
        }
        path.closeSubpath();
        p.setPen(QPen(QColor(255, 255, 255, 28 + ring * 14), 1.1));
        p.setBrush(Qt::NoBrush);
        p.drawPath(path);
    }

    // 轴线 + 轴标签
    QFont axisFont = p.font();
    axisFont.setPixelSize(17);
    axisFont.setBold(true);
    p.setFont(axisFont);
    for (int i = 0; i < n; ++i) {
        const qreal ang = -kHalfPi + i * (2.0 * kPi / n);
        const QPointF edge(center.x() + R * std::cos(ang), center.y() + R * std::sin(ang));
        p.setPen(QPen(QColor(255, 255, 255, 45), 1.1));
        p.drawLine(center, edge);

        const QPointF labelPt(center.x() + (R + 46) * std::cos(ang),
                              center.y() + (R + 30) * std::sin(ang));
        const QString axisName = axes[i].known
            ? axes[i].name
            : axes[i].name + QStringLiteral(" (未知)");
        p.setPen(QColor(255, 255, 255, 200));
        p.drawText(QRectF(labelPt.x() - 80, labelPt.y() - 14, 160, 28),
                   Qt::AlignHCenter | Qt::AlignVCenter, axisName);
    }

    // 数值多边形
    QPainterPath valuePath;
    for (int i = 0; i < n; ++i) {
        const qreal ang = -kHalfPi + i * (2.0 * kPi / n);
        const qreal rr = R * qBound(0, axes[i].score, 100) / 100.0;
        const QPointF pt(center.x() + rr * std::cos(ang), center.y() + rr * std::sin(ang));
        if (i == 0) valuePath.moveTo(pt); else valuePath.lineTo(pt);
    }
    valuePath.closeSubpath();
    p.setPen(QPen(teal, 2.4));
    p.setBrush(QColor(61, 255, 178, 60));
    p.drawPath(valuePath);

    // 顶点
    p.setPen(Qt::NoPen);
    p.setBrush(teal);
    for (int i = 0; i < n; ++i) {
        const qreal ang = -kHalfPi + i * (2.0 * kPi / n);
        const qreal rr = R * qBound(0, axes[i].score, 100) / 100.0;
        p.drawEllipse(QPointF(center.x() + rr * std::cos(ang), center.y() + rr * std::sin(ang)), 4.5, 4.5);
    }

    // ── 综合评分 ─────────────────────────────────────────────────────
    p.setPen(QColor(255, 255, 255, 235));
    QFont scoreFont = p.font();
    scoreFont.setPixelSize(120);
    scoreFont.setBold(true);
    p.setFont(scoreFont);
    p.drawText(QRectF(0, 700, kPosterW, 150), Qt::AlignHCenter | Qt::AlignVCenter,
               QString::number(overall));

    p.setPen(teal);
    QFont verdictFont = p.font();
    verdictFont.setPixelSize(25);
    verdictFont.setBold(true);
    p.setFont(verdictFont);
    p.drawText(QRectF(0, 838, kPosterW, 40), Qt::AlignHCenter | Qt::AlignVCenter,
               verdictFor(overall));

    // ── 分隔线 + 页脚 ────────────────────────────────────────────────
    const qreal fy = 940;
    p.setPen(QPen(QColor(255, 255, 255, 40), 1));
    p.drawLine(QPointF(90, fy), QPointF(kPosterW - 90, fy));

    p.setPen(QColor(255, 255, 255, 135));
    QFont foot = p.font();
    foot.setPixelSize(14);
    foot.setBold(false);
    p.setFont(foot);
    p.drawText(QRectF(0, fy + 18, kPosterW, 26), Qt::AlignHCenter | Qt::AlignVCenter,
               QDateTime::currentDateTime().toString(QStringLiteral("yyyy-MM-dd hh:mm")) +
                   QStringLiteral("  ·  KunClient v") + QString::fromLatin1(kc::kVersionString));
    p.drawText(QRectF(0, fy + 46, kPosterW, 24), Qt::AlignHCenter | Qt::AlignVCenter,
               QStringLiteral("趣味模型，不是安全审计 —— 刷机风险请自行评估"));

    p.end();
    return img;
}

} // namespace

namespace kc::ui {

HealthReportDialog::HealthReportDialog(const HealthReportInput& input, QWidget* parent)
    : GlassDialog(parent)
    , m_model(input.model)
{
    setTitle(QStringLiteral("设备体检报告"));
    setMinimumWidth(500);

    const auto axes = buildAxes(input);
    int overall = 0;
    for (const Axis& a : axes) overall += a.score;
    overall = overall / int(axes.size());

    m_poster = renderReport(input, axes, overall);

    m_preview = new QLabel(this);
    m_preview->setAlignment(Qt::AlignCenter);
    m_preview->setPixmap(QPixmap::fromImage(m_poster)
                             .scaled(330, 420, Qt::KeepAspectRatio, Qt::SmoothTransformation));
    bodyLayout()->addWidget(m_preview);

    addButton(QStringLiteral("保存 PNG…"), ButtonKind::Primary, [this] { savePng(); });
    addButton(QStringLiteral("关闭"), ButtonKind::Ghost, [this] { accept(); });
}

void HealthReportDialog::savePng()
{
    if (m_poster.isNull()) return;
    const QString suggested = QStringLiteral("KunClient-体检报告-%1.png")
                                  .arg(QDateTime::currentDateTime().toString(
                                      QStringLiteral("yyyyMMdd-HHmmss")));
    const QString path = QFileDialog::getSaveFileName(this, QStringLiteral("保存体检报告"),
                                                      suggested,
                                                      QStringLiteral("PNG 图片 (*.png)"));
    if (path.isEmpty()) return;
    if (!m_poster.save(path, "PNG")) {
        NotificationBar::show(this, QStringLiteral("保存失败：%1").arg(path),
                              NotifyLevel::Error, 4000);
        return;
    }
    NotificationBar::show(this, QStringLiteral("已保存到 %1").arg(path),
                          NotifyLevel::Success, 3000);
}

} // namespace kc::ui
