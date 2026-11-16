#include "ui/widgets/AchievementBadge.h"

#include "kc/diag/Achievements.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/AppIcons.h"

#include <QLinearGradient>
#include <QPainter>
#include <QRadialGradient>

namespace kc::ui {

AchievementBadge::AchievementBadge(QWidget* parent)
    : QWidget(parent)
{
    setFixedSize(104, 96);
}

void AchievementBadge::setStatus(const kc::diag::AchievementStatus& status)
{
    m_status = status;
    m_hasStatus = true;

    if (status.def) {
        setToolTip(QStringLiteral("%1\n%2")
                       .arg(QString::fromUtf8(status.def->title),
                            QString::fromUtf8(status.def->desc))
                   + (status.unlocked ? QStringLiteral("\n已解锁")
                                      : QStringLiteral("\n进度 %1 / %2")
                            .arg(qMin(status.progress, status.def->threshold))
                            .arg(status.def->threshold)));
    }
    update();
}

QSize AchievementBadge::sizeHint() const
{
    return QSize(104, 96);
}

void AchievementBadge::paintEvent(QPaintEvent*)
{
    if (!m_hasStatus || !m_status.def) return;
    const bool unlocked = m_status.unlocked;

    QPainter p(this);
    p.setRenderHint(QPainter::Antialiasing, true);

    const qreal w = width();
    const qreal badgeD = 46.0;
    const qreal cx = w / 2.0;
    const qreal cy = 25.0;

    // ── 徽章圆 ──────────────────────────────────────────────────────
    if (unlocked) {
        const QColor accent = ThemeManager::instance().color(ColorToken::Accent);
        const QColor accent2 = ThemeManager::instance().color(ColorToken::Accent2);
        QRadialGradient glow(QPointF(cx, cy), badgeD);
        glow.setColorAt(0.55, accent2);
        glow.setColorAt(1.0, accent);
        p.setPen(QPen(accent.darker(120), 1.2));
        p.setBrush(glow);
        p.drawEllipse(QPointF(cx, cy), badgeD / 2.0, badgeD / 2.0);
        // 高光点
        p.setPen(Qt::NoPen);
        p.setBrush(QColor(255, 255, 255, 90));
        p.drawEllipse(QPointF(cx - badgeD * 0.18, cy - badgeD * 0.20),
                      badgeD * 0.16, badgeD * 0.10);
    } else {
        p.setPen(QPen(ThemeManager::instance().color(ColorToken::Border), 1.2));
        p.setBrush(ThemeManager::instance().color(ColorToken::Surface3));
        p.drawEllipse(QPointF(cx, cy), badgeD / 2.0, badgeD / 2.0);
    }

    // ── 字形 ────────────────────────────────────────────────────────
    const QColor glyphColor = unlocked ? QColor(0xFFFFFF)
                                       : ThemeManager::instance().color(ColorToken::TextDisabled);
    const AppIcon icon = appIconForKey(QString::fromLatin1(m_status.def->iconKey));
    drawAppIcon(p, QRectF(cx - 12, cy - 12, 24, 24), icon, glyphColor);

    // ── 未解锁画一个小锁 ─────────────────────────────────────────────
    if (!unlocked) {
        const QColor lockCol = ThemeManager::instance().color(ColorToken::TextMuted);
        p.setPen(QPen(lockCol, 1.3));
        p.setBrush(ThemeManager::instance().color(ColorToken::Surface2));
        const QRectF shackle(cx + badgeD * 0.18, cy + badgeD * 0.02, 10, 12);
        p.drawArc(QRectF(shackle.x(), shackle.y() - 5, shackle.width(), 10), 0, 180 * 16);
        p.drawRoundedRect(shackle, 2.0, 2.0);
    }

    // ── 徽章名（最多两行，超出 elide）────────────────────────────────
    QFont nameFont = p.font();
    nameFont.setPixelSize(10);
    nameFont.setBold(unlocked);
    p.setFont(nameFont);
    p.setPen(unlocked ? ThemeManager::instance().color(ColorToken::Text)
                      : ThemeManager::instance().color(ColorToken::TextMuted));
    const QRectF nameRect(2, 50, w - 4, 22);
    p.drawText(nameRect, Qt::AlignHCenter | Qt::TextWordWrap,
               QString::fromUtf8(m_status.def->title));

    // ── 进度 / 状态行 ───────────────────────────────────────────────
    QFont small = p.font();
    small.setPixelSize(9);
    small.setBold(false);
    p.setFont(small);
    if (unlocked) {
        p.setPen(ThemeManager::instance().color(ColorToken::Accent));
        p.drawText(QRectF(2, 72, w - 4, 16), Qt::AlignHCenter | Qt::AlignVCenter,
                   QStringLiteral("已解锁"));
    } else {
        p.setPen(ThemeManager::instance().color(ColorToken::TextFaint));
        const int shown = qMin(m_status.progress, m_status.def->threshold);
        p.drawText(QRectF(2, 72, w - 4, 16), Qt::AlignHCenter | Qt::AlignVCenter,
                   QStringLiteral("%1 / %2").arg(shown).arg(m_status.def->threshold));
    }
}

} // namespace kc::ui
