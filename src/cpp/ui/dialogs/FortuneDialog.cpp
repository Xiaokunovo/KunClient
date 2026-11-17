#include "ui/dialogs/FortuneDialog.h"

#include "kc/diag/Fortune.h"
#include "ui/theme/ThemeManager.h"
#include "ui/widgets/UiKit.h"

#include <QFrame>
#include <QHBoxLayout>
#include <QLabel>
#include <QVBoxLayout>

namespace kc::ui {
namespace {

kc::ui::Tone ratingTone(const QString& rating)
{
    if (rating == QStringLiteral("大吉") || rating == QStringLiteral("吉")) return kc::ui::Tone::Ok;
    if (rating == QStringLiteral("平")) return kc::ui::Tone::Idle;
    if (rating == QStringLiteral("小凶")) return kc::ui::Tone::Warn;
    return kc::ui::Tone::Danger;
}

} // namespace

FortuneDialog::FortuneDialog(QWidget* parent)
    : GlassDialog(parent)
{
    const kc::diag::DailyFortune f = kc::diag::fortuneForDate(QDate::currentDate());

    setTitle(QStringLiteral("今日刷机黄历 · %1月%2日 %3")
                 .arg(f.date.month())
                 .arg(f.date.day())
                 .arg([] {
                     // 周一到周日（中文短名）
                     const char* names[] = {
                         "周一", "周二", "周三", "周四", "周五", "周六", "周日" };
                     const int dow = QDate::currentDate().dayOfWeek();
                     return names[(dow - 1 + 7) % 7];
                 }()));
    setMinimumWidth(430);

    auto* body = bodyLayout();

    // ── 运势指数大字行 ─────────────────────────────────────────────────────
    auto* indexRow = new QHBoxLayout;
    indexRow->setSpacing(14);
    auto* indexLabel = new QLabel(QString::number(f.index), this);
    indexLabel->setObjectName(QStringLiteral("fortuneIndex"));
    indexLabel->setAlignment(Qt::AlignCenter);
    indexLabel->setMinimumWidth(88);
    QFont big;
    big.setPointSizeF(38);
    big.setBold(true);
    indexLabel->setFont(big);
    indexRow->addWidget(indexLabel);

    auto* verdictCol = new QVBoxLayout;
    verdictCol->setSpacing(4);
    auto* ratingPill = new kc::ui::StatusPill(f.ratingText, ratingTone(f.ratingText), this);
    verdictCol->addWidget(ratingPill, 0, Qt::AlignLeft);
    auto* verdict = new QLabel(f.verdict, this);
    verdict->setObjectName(QStringLiteral("subtitle"));
    verdict->setWordWrap(true);
    verdictCol->addWidget(verdict);
    indexRow->addLayout(verdictCol, 1);
    body->addLayout(indexRow);

    // ── 宜 / 忌两列 ────────────────────────────────────────────────────────
    const auto& tm = kc::ui::ThemeManager::instance();
    auto* columns = new QHBoxLayout;
    columns->setSpacing(12);
    const auto buildColumn = [this, &tm](const QString& title, const QStringList& items,
                                         const QColor& accent, bool okColumn) {
        auto* card = new QFrame(this);
        card->setObjectName(QStringLiteral("fortuneColumn"));
        card->setProperty("variant", okColumn ? QStringLiteral("ok") : QStringLiteral("dont"));
        card->setStyleSheet(QStringLiteral(
            "QFrame { background: %1; border: 1px solid %2; border-radius: 12px; }")
            .arg(tm.color(kc::ui::ColorToken::Surface2).name(),
                 tm.color(kc::ui::ColorToken::LineSoft).name()));
        auto* col = new QVBoxLayout(card);
        col->setContentsMargins(12, 10, 12, 10);
        col->setSpacing(6);
        auto* head = new QLabel(title, card);
        head->setObjectName(QStringLiteral("strongLabel"));
        head->setStyleSheet(QStringLiteral("color: %1; font-weight: 700;")
                                .arg(accent.name()));
        col->addWidget(head);
        for (const QString& item : items) {
            auto* line = new QLabel(QStringLiteral("·  %1").arg(item), card);
            line->setObjectName(QStringLiteral("subtitle"));
            line->setWordWrap(true);
            col->addWidget(line);
        }
        col->addStretch(1);
        return card;
    };
    columns->addWidget(buildColumn(QStringLiteral("宜"), f.doList,
                                   tm.color(kc::ui::ColorToken::LogSuccess), true),
                       1);
    columns->addWidget(buildColumn(QStringLiteral("忌"), f.dontList,
                                   tm.color(kc::ui::ColorToken::LogError), false),
                       1);
    body->addLayout(columns);

    // ── 幸运项 + 免责底注 ──────────────────────────────────────────────────
    auto* lucky = new QLabel(
        QStringLiteral("本命分区  <b>%1</b>      幸运数字  <b>%2</b>")
            .arg(f.luckyPartition, QString::number(f.luckyNumber)),
        this);
    lucky->setObjectName(QStringLiteral("subtitle"));
    lucky->setTextFormat(Qt::RichText);
    body->addWidget(lucky);

    auto* disclaimer = new QLabel(
        QStringLiteral("本签只做娱乐——刷机风险你自己扛。官方 MD5 和线刷包，才是正道。"),
        this);
    disclaimer->setObjectName(QStringLiteral("dialogHint"));
    disclaimer->setWordWrap(true);
    body->addWidget(disclaimer);

    addButton(QStringLiteral("关闭"), kc::ui::GlassDialog::ButtonKind::Ghost,
              [this] { accept(); });
    addButton(QStringLiteral("收下这签"), kc::ui::GlassDialog::ButtonKind::Primary,
              [this] { accept(); });
}

} // namespace kc::ui
