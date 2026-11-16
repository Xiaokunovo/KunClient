#include "ui/widgets/PetWidget.h"

#include "kc/config/AppSettings.h"
#include "ui/widgets/ConfettiOverlay.h"

#include <QDateTime>
#include <QMouseEvent>
#include <QPainter>
#include <QPainterPath>
#include <QRandomGenerator>
#include <QSettings>
#include <QTimer>
#include <QtMath>

#include <cmath>

namespace kc::ui {
namespace {
PetWidget* s_instance = nullptr;

constexpr int kXpPerLevel = 25;

const QStringList kQuips = {
    QStringLiteral("别戳！还在刷！"),
    QStringLiteral("记得先备份再刷"),
    QStringLiteral("9008 是我第二故乡"),
    QStringLiteral("成功率这么高，奖你个鱼罐头"),
    QStringLiteral("GPT 分区表也要好好待我"),
};
} // namespace

PetWidget::PetWidget(QWidget* parent)
    : QWidget(parent)
{
    s_instance = this;
    setAttribute(Qt::WA_TranslucentBackground, true);
    setFixedSize(64, 22);
    setCursor(Qt::PointingHandCursor);

    m_tick = new QTimer(this);
    connect(m_tick, &QTimer::timeout, this, &PetWidget::tick);
    m_tick->start(120);          // 8 fps 呼吸 + 1s 一轮 xp 轮询（分频在里面做）

    refreshTooltip();
    setVisible(kc::AppSettings::current().petEnabled);
}

PetWidget::~PetWidget()
{
    if (s_instance == this) s_instance = nullptr;
}

QSize PetWidget::sizeHint() const
{
    return QSize(64, 22);
}

PetWidget* PetWidget::instance()
{
    return s_instance;
}

void PetWidget::applyEnabledFromSettings()
{
    if (s_instance) s_instance->setVisible(kc::AppSettings::current().petEnabled);
}

QColor PetWidget::bodyColor() const
{
    // 随等级在色环上流转：灰蓝(215°, 低饱和) → 每级转 37° 且饱和度/亮度抬升。
    const int level = petLevel();
    const int hue = (215 + (level - 1) * 37) % 360;
    const int sat = qMin(150 + (level - 1) * 18, 235);
    const int val = qMin(185 + (level - 1) * 14, 245);
    return QColor::fromHsv(hue, sat, val);
}

void PetWidget::refreshTooltip()
{
    const int xp = petXp();
    const int level = petLevel();
    setToolTip(QStringLiteral("阿鲲 · Lv.%1\n经验 %2/%3 · 再喂 %4 次刷机升到下一级\n"
                              "每次刷写成功它就会开心一口")
                   .arg(level)
                   .arg(xp % kXpPerLevel)
                   .arg(kXpPerLevel)
                   .arg(petXpToNextLevel() / 3 + (petXpToNextLevel() % 3 ? 1 : 0)));
}

void PetWidget::tick()
{
    m_phase += 0.22;
    // xp 轮询：每 ~1s（120ms * 8）读一次 QSettings 便宜货
    static int counter = 0;
    if (++counter >= 8) {
        counter = 0;
        const int xp = petXp();
        if (xp != m_lastKnownXp) {
            if (m_lastKnownXp >= 0 && xp > m_lastKnownXp) m_heartStartMs = QDateTime::currentMSecsSinceEpoch();
            m_lastKnownXp = xp;
            refreshTooltip();
        }
    }
    update();
}

void PetWidget::mousePressEvent(QMouseEvent* event)
{
    if (event->button() == Qt::LeftButton) {
        const qint64 now = QDateTime::currentMSecsSinceEpoch();
        m_pokeStartMs = now;
        m_pokeUntilMs = now + 650;
        m_heartStartMs = now;
        setToolTip(kQuips.at(QRandomGenerator::global()->bounded(kQuips.size())));
        // 2 秒后恢复正常状态文案
        QTimer::singleShot(2000, this, [this] { refreshTooltip(); });
        update();
        event->accept();
        return;
    }
    QWidget::mousePressEvent(event);
}

void PetWidget::paintEvent(QPaintEvent*)
{
    const qint64 now = QDateTime::currentMSecsSinceEpoch();
    QPainter p(this);
    p.setRenderHint(QPainter::Antialiasing, true);

    // ── 蹦跳：被戳 / 被喂后的抛物线 ────────────────────────────────
    qreal bounce = 0.0;
    qint64 bounceStart = -1;
    qint64 bounceDur = 650;
    if (now < m_pokeUntilMs) { bounceStart = m_pokeStartMs; bounceDur = 650; }
    if (now >= m_pokeUntilMs && now - m_heartStartMs < 900 && m_heartStartMs > 0) {
        bounceStart = m_heartStartMs; bounceDur = 900;   // 喂食蹦得更久一点
    }
    if (bounceStart >= 0) {
        const qreal t = qBound<qreal>(0.0, qreal(now - bounceStart) / bounceDur, 1.0);
        bounce = -5.0 * qSin(t * 3.14159265 * 2.0) * (1.0 - t * 0.4);
    }
    // ── 呼吸：body 半径 ±1px 慢起伏 ─────────────────────────────────
    const qreal breath = qSin(m_phase) * 0.9;

    const qreal cx = 15.0;
    const qreal cy = 14.0 + bounce;
    const qreal r = 7.6 + breath * 0.6;

    const QColor body = bodyColor();
    const QColor darkEdge = body.darker(135);

    // ── 耳朵（圆角三角）─────────────────────────────────────────────
    p.setPen(QPen(darkEdge, 1.1));
    p.setBrush(body);
    QPainterPath earL;
    earL.moveTo(cx - r * 0.75, cy - r * 0.55);
    earL.lineTo(cx - r * 0.28, cy - r * 1.65);
    earL.lineTo(cx + r * 0.02, cy - r * 0.62);
    earL.closeSubpath();
    QPainterPath earR;
    earR.moveTo(cx + r * 0.75, cy - r * 0.55);
    earR.lineTo(cx + r * 0.28, cy - r * 1.65);
    earR.lineTo(cx - r * 0.02, cy - r * 0.62);
    earR.closeSubpath();
    p.drawPath(earL);
    p.drawPath(earR);

    // 耳内粉色
    p.setPen(Qt::NoPen);
    p.setBrush(QColor(0xFF9FB8));
    QPainterPath innerL;
    innerL.moveTo(cx - r * 0.55, cy - r * 0.68);
    innerL.lineTo(cx - r * 0.31, cy - r * 1.28);
    innerL.lineTo(cx - r * 0.10, cy - r * 0.66);
    innerL.closeSubpath();
    p.drawPath(innerL);
    QPainterPath innerR;
    innerR.moveTo(cx + r * 0.55, cy - r * 0.68);
    innerR.lineTo(cx + r * 0.31, cy - r * 1.28);
    innerR.lineTo(cx + r * 0.10, cy - r * 0.66);
    innerR.closeSubpath();
    p.drawPath(innerR);

    // ── 身体团子 ─────────────────────────────────────────────────────
    p.setPen(QPen(darkEdge, 1.1));
    p.setBrush(body);
    p.drawEllipse(QPointF(cx, cy), r * 1.02, r * 0.92);

    // ── 眼睛（眨眼：相位轮到点时画成弧线）──────────────────────────
    const bool blink = (qFloor(m_phase / 3.4) % 7) == 0 && std::fmod(m_phase, 3.4) < 0.45;
    p.setPen(QPen(QColor(0x241F2E), 1.3, Qt::SolidLine, Qt::RoundCap));
    p.setBrush(Qt::NoBrush);
    if (blink) {
        p.drawArc(QRectF(cx - r * 0.62, cy - r * 0.25, r * 0.42, r * 0.30), 200 * 16, 140 * 16);
        p.drawArc(QRectF(cx + r * 0.20, cy - r * 0.25, r * 0.42, r * 0.30), 200 * 16, 140 * 16);
    } else {
        p.setBrush(QColor(0x241F2E));
        p.setPen(Qt::NoPen);
        p.drawEllipse(QPointF(cx - r * 0.40, cy - r * 0.05), 1.35, 1.6);
        p.drawEllipse(QPointF(cx + r * 0.40, cy - r * 0.05), 1.35, 1.6);
        // 高光
        p.setBrush(QColor(255, 255, 255, 220));
        p.drawEllipse(QPointF(cx - r * 0.43, cy - r * 0.14), 0.45, 0.5);
        p.drawEllipse(QPointF(cx + r * 0.37, cy - r * 0.14), 0.45, 0.5);
    }

    // ── 腮红 ─────────────────────────────────────────────────────────
    p.setPen(Qt::NoPen);
    p.setBrush(QColor(0xFF, 0x8F, 0xA6, 130));
    p.drawEllipse(QPointF(cx - r * 0.62, cy + r * 0.32), 1.5, 1.0);
    p.drawEllipse(QPointF(cx + r * 0.62, cy + r * 0.32), 1.5, 1.0);

    // ── 嘴（w 形）────────────────────────────────────────────────────
    p.setPen(QPen(QColor(0x241F2E), 1.1, Qt::SolidLine, Qt::RoundCap));
    QPainterPath mouth;
    mouth.moveTo(cx - 2.6, cy + r * 0.42);
    mouth.quadTo(cx - 1.3, cy + r * 0.58, cx, cy + r * 0.42);
    mouth.quadTo(cx + 1.3, cy + r * 0.58, cx + 2.6, cy + r * 0.42);
    p.drawPath(mouth);

    // ── 爱心粒子（被戳 / 被喂后浮 0.9s）──────────────────────────────
    const qint64 heartAge = now - m_heartStartMs;
    if (m_heartStartMs > 0 && heartAge < 900) {
        const qreal t = qreal(heartAge) / 900.0;
        const qreal alpha = 1.0 - t;
        const qreal rise = t * 9.0;
        for (int i = 0; i < 3; ++i) {
            const qreal hx = cx + (i - 1) * 6.5 + qSin((t + i * 0.33) * 6.28) * 1.5;
            const qreal hy = cy - r - 2.0 - rise - i * 1.6;
            const qreal s = 2.2 - i * 0.45;
            QPainterPath heart;
            heart.moveTo(hx, hy + s * 0.9);
            heart.cubicTo(hx - s * 1.6, hy - s * 0.5, hx - s * 0.55, hy - s * 1.5, hx, hy - s * 0.55);
            heart.cubicTo(hx + s * 0.55, hy - s * 1.5, hx + s * 1.6, hy - s * 0.5, hx, hy + s * 0.9);
            p.setPen(Qt::NoPen);
            p.setBrush(QColor(0xFF, 0x5C, 0x8A, int(220 * alpha)));
            p.drawPath(heart);
        }
    }

    // ── 等级文字 ─────────────────────────────────────────────────────
    QFont f = p.font();
    f.setPixelSize(9);
    f.setBold(true);
    p.setFont(f);
    p.setPen(QColor(0x5E6A78));   // 浅深两色底都够用的中性灰（对比度见 app.qss #statusValue 同款）
    p.drawText(QRectF(28, 0, 36, 22), Qt::AlignLeft | Qt::AlignVCenter,
               QStringLiteral("Lv.%1").arg(petLevel()));
}

} // namespace kc::ui
