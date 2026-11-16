#include "ui/dialogs/FlashWrappedDialog.h"

#include "kc/diag/FlashStats.h"
#include "kc/diag/FlashHistory.h"
#include "kc/version.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/NotificationBar.h"

#include <QClipboard>
#include <QDateTime>
#include <QFileDialog>
#include <QGuiApplication>
#include <QImage>
#include <QLabel>
#include <QLinearGradient>
#include <QPainter>
#include <QPainterPath>
#include <QPixmap>
#include <QPushButton>
#include <QRadialGradient>
#include <QRegularExpression>
#include <QVBoxLayout>

namespace {

// 海报画布：900×1200（3:4），微信里不糊、不超宽。
constexpr int kPosterW = 900;
constexpr int kPosterH = 1200;

QString hoursText(qint64 ms)
{
    const double h = ms / 3600000.0;
    return h >= 10 ? QStringLiteral("%1 小时").arg(h, 0, 'f', 0)
                   : QStringLiteral("%1 小时").arg(h, 0, 'f', 1);
}

void drawStatCard(QPainter& p, const QRectF& rect, const QString& value,
                  const QString& label, const QColor& accent)
{
    p.setPen(QPen(QColor(255, 255, 255, 34), 1.2));
    p.setBrush(QColor(255, 255, 255, 18));
    p.drawRoundedRect(rect, 18, 18);

    p.setPen(accent);
    QFont vf = p.font();
    vf.setPixelSize(46);
    vf.setBold(true);
    p.setFont(vf);
    p.drawText(QRectF(rect.left(), rect.top() + 16, rect.width(), rect.height() - 66),
               Qt::AlignHCenter | Qt::AlignVCenter, value);

    p.setPen(QColor(255, 255, 255, 190));
    QFont lf = p.font();
    lf.setPixelSize(15);
    lf.setBold(false);
    p.setFont(lf);
    p.drawText(QRectF(rect.left(), rect.bottom() - 40, rect.width(), 30),
               Qt::AlignHCenter | Qt::AlignVCenter, label);
}

QImage renderPoster(const kc::diag::FlashStats& st, const QString& version)
{
    QImage img(kPosterW, kPosterH, QImage::Format_ARGB32_Premultiplied);
    img.fill(Qt::transparent);
    QPainter p(&img);
    p.setRenderHint(QPainter::Antialiasing, true);
    p.setRenderHint(QPainter::TextAntialiasing, true);

    // ── 背景：深空紫 → 近黑，右上角一团霓虹辉光 ──────────────────────
    QLinearGradient bg(0, 0, 0, kPosterH);
    bg.setColorAt(0.0, QColor(0x241636));
    bg.setColorAt(0.45, QColor(0x171029));
    bg.setColorAt(1.0, QColor(0x0B0713));
    p.fillRect(0, 0, kPosterW, kPosterH, bg);

    QRadialGradient glow(QPointF(kPosterW * 0.82, kPosterH * 0.16), 420);
    glow.setColorAt(0.0, QColor(255, 77, 141, 150));
    glow.setColorAt(0.55, QColor(179, 107, 255, 60));
    glow.setColorAt(1.0, QColor(179, 107, 255, 0));
    p.fillRect(0, 0, kPosterW, kPosterH, glow);

    QRadialGradient glow2(QPointF(kPosterW * 0.12, kPosterH * 0.78), 380);
    glow2.setColorAt(0.0, QColor(77, 215, 255, 120));
    glow2.setColorAt(1.0, QColor(77, 215, 255, 0));
    p.fillRect(0, 0, kPosterW, kPosterH, glow2);

    const QColor accentPink(0xFF4D8D);
    const QColor accentCyan(0x4DD7FF);
    const QColor accentGold(0xFFD84D);
    const QColor accentGreen(0x3DFFB2);
    const QColor accentViolet(0xB36BFF);

    // ── 年份巨字 ─────────────────────────────────────────────────────
    p.setPen(QColor(255, 255, 255, 235));
    QFont yearFont = p.font();
    yearFont.setPixelSize(150);
    yearFont.setBold(true);
    p.setFont(yearFont);
    p.drawText(QRectF(0, 96, kPosterW, 170), Qt::AlignHCenter | Qt::AlignVCenter,
               QString::number(st.year > 0 ? st.year : QDate::currentDate().year()));

    p.setPen(accentGold);
    QFont titleFont = p.font();
    titleFont.setPixelSize(74);
    titleFont.setBold(true);
    p.setFont(titleFont);
    p.drawText(QRectF(0, 240, kPosterW, 100), Qt::AlignHCenter | Qt::AlignVCenter,
               QStringLiteral("刷机年度报告"));

    p.setPen(QColor(255, 255, 255, 150));
    QFont subFont = p.font();
    subFont.setPixelSize(19);
    subFont.setBold(false);
    p.setFont(subFont);
    p.drawText(QRectF(0, 330, kPosterW, 34), Qt::AlignHCenter | Qt::AlignVCenter,
               QStringLiteral("KunClient · 我的刷机生涯 · 数据来自本机刷机记录"));

    // ── 六宫格数据卡 ─────────────────────────────────────────────────
    const qreal gridW = kPosterW - 120;
    const qreal cardW = (gridW - 36) / 2;
    const qreal cardH = 150;
    const qreal left = 60;
    const qreal top = 400;
    const qreal gapX = 36;
    const qreal gapY = 30;

    drawStatCard(p, QRectF(left, top, cardW, cardH),
                 QString::number(st.total), QStringLiteral("总操作"), accentCyan);
    drawStatCard(p, QRectF(left + cardW + gapX, top, cardW, cardH),
                 QStringLiteral("%1%").arg(st.successRate(), 0, 'f', 1),
                 QStringLiteral("成功率"), accentGreen);
    drawStatCard(p, QRectF(left, top + (cardH + gapY), cardW, cardH),
                 QString::number(st.writeOps), QStringLiteral("写入 / 刷机"), accentPink);
    drawStatCard(p, QRectF(left + cardW + gapX, top + (cardH + gapY), cardW, cardH),
                 QString::number(st.bestStreak), QStringLiteral("最长连胜"), accentGold);
    drawStatCard(p, QRectF(left, top + 2 * (cardH + gapY), cardW, cardH),
                 QString::number(st.nightOps), QStringLiteral("凌晨刷机 (0-5 点)"), accentViolet);
    drawStatCard(p, QRectF(left + cardW + gapX, top + 2 * (cardH + gapY), cardW, cardH),
                 hoursText(st.totalDurationMs), QStringLiteral("累计刷机耗时"), accentCyan);

    // ── 最爱刷 / 最忙的一天 ──────────────────────────────────────────
    p.setPen(QColor(255, 255, 255, 210));
    QFont lineFont = p.font();
    lineFont.setPixelSize(20);
    lineFont.setBold(false);
    p.setFont(lineFont);
    const QString topLine = st.topOperation.isEmpty()
        ? QStringLiteral("// 今年还没留下刷机记录")
        : QStringLiteral("// 你最爱的操作：%1（%2 次）")
              .arg(st.topOperation).arg(st.topOperationCount);
    p.drawText(QRectF(60, top + 3 * (cardH + gapY) + 6, kPosterW - 120, 34),
               Qt::AlignHCenter | Qt::AlignVCenter, topLine);

    QFont dimFont = p.font();
    dimFont.setPixelSize(15);
    p.setFont(dimFont);
    p.setPen(QColor(255, 255, 255, 130));
    const QString busiest = st.busiestDay.isValid()
        ? QStringLiteral("最忙的一天：%1 · %2 次")
              .arg(st.busiestDay.toString(QStringLiteral("M月d日")))
              .arg(st.busiestDayCount)
        : QStringLiteral("最忙的一天：—");
    p.drawText(QRectF(60, top + 3 * (cardH + gapY) + 40, kPosterW - 120, 28),
               Qt::AlignHCenter | Qt::AlignVCenter,
               busiest + QStringLiteral("    ·    机型足迹：%1 台").arg(st.distinctDevices));

    // ── 底部：分隔线 + 口号 + 版本 ───────────────────────────────────
    const qreal footerY = kPosterH - 118;
    p.setPen(QPen(QColor(255, 255, 255, 40), 1));
    p.drawLine(QPointF(90, footerY), QPointF(kPosterW - 90, footerY));

    p.setPen(accentGold);
    QFont slogan = p.font();
    slogan.setPixelSize(23);
    slogan.setBold(true);
    p.setFont(slogan);
    p.drawText(QRectF(0, footerY + 14, kPosterW, 36), Qt::AlignHCenter | Qt::AlignVCenter,
               QStringLiteral("刷之前，记得先备份。"));

    p.setPen(QColor(255, 255, 255, 110));
    QFont foot = p.font();
    foot.setPixelSize(13);
    foot.setBold(false);
    p.setFont(foot);
    p.drawText(QRectF(0, footerY + 52, kPosterW, 24), Qt::AlignHCenter | Qt::AlignVCenter,
               QStringLiteral("KunClient v%1  ·  刷机愉快  ·  仅供娱乐，刷坏了别找我").arg(version));

    p.end();
    return img;
}

QString statsText(const kc::diag::FlashStats& st, const QString& version)
{
    return QStringLiteral(
        "我的 %1 刷机年度报告（KunClient v%2）\n"
        "总操作 %3 次 · 成功率 %4%\n"
        "写入/刷机 %5 次 · 擦除 %6 次 · XML 刷机 %7 次\n"
        "最长连胜 %8 次 · 凌晨刷机 %9 次 · 累计耗时 %10\n"
        "机型足迹 %11 台 · 最忙的一天 %12")
        .arg(st.year > 0 ? QString::number(st.year) : QStringLiteral("全部"))
        .arg(version)
        .arg(st.total)
        .arg(st.successRate(), 0, 'f', 1)
        .arg(st.writeOps)
        .arg(st.eraseOps)
        .arg(st.xmlOps)
        .arg(st.bestStreak)
        .arg(st.nightOps)
        .arg(hoursText(st.totalDurationMs))
        .arg(st.distinctDevices)
        .arg(st.busiestDay.isValid()
                 ? st.busiestDay.toString(QStringLiteral("yyyy-MM-dd")) + QStringLiteral("（%1 次）").arg(st.busiestDayCount)
                 : QStringLiteral("—"));
}

} // namespace

namespace kc::ui {

FlashWrappedDialog::FlashWrappedDialog(QWidget* parent)
    : GlassDialog(parent)
{
    setTitle(QStringLiteral("刷机年度报告"));
    setMinimumWidth(520);

    m_year = QDate::currentDate().year();
    const auto records = kc::diag::FlashHistory::instance().records();
    const auto st = kc::diag::analyzeFlashHistory(records, m_year);

    m_preview = new QLabel(this);
    m_preview->setAlignment(Qt::AlignCenter);
    bodyLayout()->addWidget(m_preview);

    if (st.total == 0) {
        // 空态：不画海报，直接引导
        m_preview->setText(QStringLiteral(
            "今年（%1）还没有刷机记录。\n"
            "先去刷几个试试？EDL 页的每一次写入 / 擦除都会记一条。\n"
            "（刷机记录只覆盖 EDL 内嵌窗的操作）")
                               .arg(m_year));
        m_preview->setWordWrap(true);
        m_preview->setStyleSheet(QStringLiteral("padding: 32px 24px; color: palette(mid);"));
    } else {
        m_poster = renderPoster(st, QString::fromLatin1(kc::kVersionString));
        m_preview->setPixmap(QPixmap::fromImage(m_poster)
                                 .scaled(360, 480, Qt::KeepAspectRatio, Qt::SmoothTransformation));
    }

    addButton(QStringLiteral("复制成绩单"), ButtonKind::Ghost, [this] { copyText(); });
    addButton(QStringLiteral("保存 PNG…"), ButtonKind::Primary, [this] { savePng(); });
    addButton(QStringLiteral("关闭"), ButtonKind::Ghost, [this] { accept(); });

    if (st.total == 0) {
        // 没有记录就别让用户保存一张空海报
        for (auto* btn : findChildren<QPushButton*>()) {
            if (btn->text().contains(QStringLiteral("保存"))) btn->setEnabled(false);
        }
    }
}

void FlashWrappedDialog::savePng()
{
    if (m_poster.isNull()) return;
    const QString suggested = QStringLiteral("KunClient-年度报告-%1.png").arg(m_year);
    const QString path = QFileDialog::getSaveFileName(this, QStringLiteral("保存年度报告"),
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

void FlashWrappedDialog::copyText()
{
    // 保留入口（按钮已直接连 lambda；这里留给单测/探针）
    const auto records = kc::diag::FlashHistory::instance().records();
    QGuiApplication::clipboard()->setText(
        statsText(kc::diag::analyzeFlashHistory(records, m_year),
                  QString::fromLatin1(kc::kVersionString)));
}

} // namespace kc::ui
