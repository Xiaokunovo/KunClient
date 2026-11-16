#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  FlashWrappedDialog — 「刷机年度报告」海报（2026-11-14，趣味六件套之一）
//
//  读本机 FlashHistory（仅 EDL 内嵌窗会落记录）生成一张 Wrapped 式竖版海报：
//  总次数 / 成功率 / 写入次数 / 最长连胜 / 凌晨刷机 / 累计时长，可保存 PNG、
//  可复制成绩单文本（微信群友专用）。
//
//  纯展示层：不碰设备、不联网；数据源是 kc::diag::analyzeFlashHistory()。
//  记录为空时退化成引导文案，不画海报。
// ─────────────────────────────────────────────────────────────────────────────

#include "ui/dialogs/GlassDialog.h"

class QLabel;

namespace kc::ui {

class FlashWrappedDialog : public GlassDialog {
    Q_OBJECT
public:
    explicit FlashWrappedDialog(QWidget* parent = nullptr);

private slots:
    void savePng();
    void copyText();

private:
    void buildPoster();

    QLabel* m_preview = nullptr;
    QImage m_poster;
    int m_year = 0;
};

} // namespace kc::ui
