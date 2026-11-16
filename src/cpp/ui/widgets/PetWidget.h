#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  PetWidget — 状态栏宠物「阿鲲」（2026-11-14，趣味六件套之一）
//
//  一只画在状态栏最右端的小团子：每次刷写/写入成功它会长一口经验（+3），
//  每 25 点经验升一级，颜色随等级流转（灰蓝 → 青 → 金 → 彩虹）。
//  占位宽度固定 64px，与订阅胶囊同款高度节奏（margins 见 MainShell::buildStatusBar）。
//
//  开关：AppSettings::petEnabled（设置页「彩蛋」卡）。MainShell 构造时按设置
//  决定显隐；设置页持久化后走 PetWidget::applyEnabledFromSettings() 当场生效。
//
//  数据口径：经验存 QSettings("KunAwa", "KunClient") / pet/xp（见 ConfettiOverlay.cpp
//  的 petFeed）。宠物只读这个值，1 秒一轮询 —— QSettings 读内存缓存，开销可忽略，
//  且比穿信号解耦更稳（celebrate 调用点横跨 6 个文件，零额外接线）。
// ─────────────────────────────────────────────────────────────────────────────

#include <QWidget>

namespace kc::ui {

class PetWidget : public QWidget {
    Q_OBJECT
public:
    explicit PetWidget(QWidget* parent = nullptr);
    ~PetWidget() override;

    QSize sizeHint() const override;
    QSize minimumSizeHint() const override { return sizeHint(); }

    /// 当前存活的实例（可能为 nullptr）。MainShell 用来按设置显隐。
    static PetWidget* instance();
    /// 设置页持久化 petEnabled 后调用：当场显隐。
    static void applyEnabledFromSettings();

protected:
    void paintEvent(QPaintEvent* event) override;
    void mousePressEvent(QMouseEvent* event) override;

private:
    void tick();
    void refreshTooltip();
    QColor bodyColor() const;

    qint64 m_pokeUntilMs = 0;    ///< 戳一下后的蹦跳截止时刻
    qint64 m_pokeStartMs = 0;
    qint64 m_heartStartMs = 0;   ///< 喂食/被戳后的爱心浮出起点
    qreal m_phase = 0.0;         ///< 呼吸相位
    int m_lastKnownXp = -1;

    QTimer* m_tick = nullptr;
};

} // namespace kc::ui
