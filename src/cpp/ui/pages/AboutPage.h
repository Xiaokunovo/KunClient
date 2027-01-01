#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  AboutPage — 关于页
//
//  移植自 v1.x C# 客户端 AboutPage.{xaml,xaml.cs}。
//  C# 原页是纯静态信息页（版本 / 合规承诺 / 功能范围 / 联系方式 / 鸣谢 /
//  反馈人员 / 收费 / 免责声明 / 许可证），这里保留核心部分：
//   · logo + KunClient 名称与版本（kc::kVersionString）；
//   · EDL 引擎版本（kc::kEdlEngineVersion）；
//   · 官网链接（https://kunawa.cn）与版权行；
//   · 鸣谢（kCreditList）与反馈人员（kFeedbackList）两张名片 —— 与 C# 参照页
//     同名单，两块刻意分开（贡献形式不同：代码/资源 vs 缺陷上报）；
//   · 免责声明摘要；
//   · 检查更新卡（「更新」）—— 调 kc::ui::runUpdateCheck(this, Interactive)：
//     下载 → SHA-256/ECDSA 校验 → 安装版静默升级 / 便携版替换重启。
// ─────────────────────────────────────────────────────────────────────────────

#include "ui/pages/BasePage.h"

#include <QPointer>
#include <QVector>

class QFrame;
class QCheckBox;
class QGridLayout;
class QLabel;
class QPushButton;
class QTimer;

namespace kc::ui {

class NotificationBar;
class AchievementBadge;

class AboutPage : public BasePage {
    Q_OBJECT

public:
    explicit AboutPage(QWidget* parent = nullptr);

    void onActivated() override;

protected:
    /// 彩蛋：监听「版本:」那一行 / About 页 logo 的 QLabel 左键点击（见 eventFilter）。
    bool eventFilter(QObject* watched, QEvent* event) override;

private:
    void buildUi();
    QFrame* makeCard(const QString& title);

    /// 彩蛋：版本号连点 7 次（相邻间隔 < 800ms）→ 切换隐藏主题 + 版本号样式脉冲。
    void triggerVersionEgg();
    /// 重新计算「刷机成就」卡（打开页面时调用；数据源 FlashHistory 常驻内存）。
    void refreshAchievements();

    NotificationBar* m_notify = nullptr;
    QLabel* m_versionLabel = nullptr;
    QCheckBox* m_betaUpdateCheck = nullptr;   ///< 与设置页「云端更新」共用 receiveBetaUpdates
    /// 关于页 logo（2026-11-17 起可连点 5 次触发彩带彩蛋）。
    QLabel* m_logoLabel = nullptr;

    // ── 刷机成就卡（2026-11-14）─────────────────────────────────────────
    QLabel* m_achievementSummary = nullptr;            ///< 「累计 N 次 · 已解锁 Y/15」
    QVector<AchievementBadge*> m_achievementBadges;    ///< 与 achievementTable() 顺序一致

    // ── 彩蛋：关于页 logo 连点 5 次（2026-11-17）──────────────────────────
    int m_logoClickCount = 0;             ///< 已连点次数（超时 / 触发后清零）
    qint64 m_logoLastClickMs = 0;         ///< 上一次点击的毫秒时间戳

    // ── 彩蛋：连点版本号 7 次 ────────────────────────────────────────────
    //  刻意做成「有意的」而不是「疑似 bug」：维护者看到这几个成员就知道
    //  版本号能点是有设计的（触发方式见 AboutPage.cpp 的 eventFilter）。
    int m_versionClickCount = 0;             ///< 已连点次数（超时 / 触发后清零）
    qint64 m_versionLastClickMs = 0;         ///< 上一次点击的毫秒时间戳
    QTimer* m_versionPulseTimer = nullptr;   ///< 样式脉冲的阶段推进（不碰 geometry）
    int m_versionPulseStage = 0;             ///< 0 = 未在脉冲；1/2 = 脉冲的两个阶段
};

} // namespace kc::ui
