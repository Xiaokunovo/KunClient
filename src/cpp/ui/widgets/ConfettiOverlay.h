#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  ConfettiOverlay — 刷机成功的庆祝特效（2026-11-14，趣味六件套之一）
//
//  写入/刷写成功时的 UI 层反馈：一屏彩带粒子 + winmm 提示音 + 给宠物「阿鲲」
//  喂一口。全部是**纯展示层**，不进刷机协议、不弹阻塞窗、不拦截操作 ——
//  粒子层 Qt::WA_TransparentForMouseEvents，鼠标穿透。
//
//  开关：AppSettings::flashCelebration（设置页「彩蛋」卡）。关了就是零开销。
//  提示音不过 Qt6::Multimedia：chime.wav（A5→E6 双音，16-bit 22050 Hz mono）
//  随资源编进 exe，winmm PlaySound(SND_MEMORY) 直接从内存播，单文件产物不涨依赖。
//
//  调用点（UI 线程）：
//   · MainWindow::operationFinished（EDL 内嵌窗，写入/XML 完成）
//   · MtkFlashPage / FastbootFlashPage / OnePlusFlashPage / XiaomiFastbootPage /
//     VisualFlashPage 的写入成功分支
// ─────────────────────────────────────────────────────────────────────────────

#include <QWidget>

namespace kc::ui {

/// 一次性庆祝。hostWindow 为页面所在窗口（this->window()）；
/// nullptr / 最小化 / 关闭态 → 只播提示音（开关开着的话）。
/// 内部自建自毁浮层，调用方不需要持有任何指针。
void celebrateFlashSuccess(QWidget* hostWindow);

/// 加一口宠物经验（pet/xp 落盘），返回新经验值。celebrate 内部即用，
/// 单测不覆盖（QSettings 落盘）；不单独暴露给别的调用点。
/// 「阿鲲」等级 = xp / 25 + 1，喂养一次 +3。
int petFeed(int amount);

/// 当前宠物经验（QSettings 读数，未喂养过 = 0）。
int petXp();

/// 「阿鲲」等级（= xp / 25 + 1）。
int petLevel();

/// 升到下一级还差多少经验。
int petXpToNextLevel();

} // namespace kc::ui
