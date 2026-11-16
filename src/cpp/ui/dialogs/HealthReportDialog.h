#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  HealthReportDialog — 「设备体检报告」海报（2026-11-14，趣味六件套之一）
//
//  给当前设备画一张六维雷达图 + 综合评分。纯展示层、纯本地：
//  输入全部来自设备主页已经采集到的 21 项读数（电量 / 补丁 / Root / 存储 / 引导），
//  不新发任何命令、不联网、不碰设备。
//
//  🔴 定位是**娱乐**：分数是拍脑袋的趣味模型，不是安全结论。
//     海报底部和对话框里都写明了这一点。
// ─────────────────────────────────────────────────────────────────────────────

#include "ui/dialogs/GlassDialog.h"

#include <QString>

class QImage;
class QLabel;

namespace kc::ui {

/// 报告输入。任意一项未知就传 -1 / 0，对应维度按「中性」计分并标注"未知"。
struct HealthReportInput {
    QString model = QStringLiteral("未知设备");
    int batteryLevel = -1;        ///< 电量 0-100，-1 未知
    int securityPatchYear = 0;    ///< 安全补丁年份，0 未知
    int rootKnown = -1;           ///< 0 = 未 Root（稳），1 = 已 Root（险），-1 未知
    int storageFreePercent = -1;  ///< /data 可用空间占比 0-100，-1 未知
    int bootloaderLocked = -1;    ///< 1 = 已锁定，0 = 已解锁，-1 未知
};

class HealthReportDialog : public GlassDialog {
    Q_OBJECT
public:
    explicit HealthReportDialog(const HealthReportInput& input, QWidget* parent = nullptr);

private:
    void savePng();

    QLabel* m_preview = nullptr;
    QImage m_poster;
    QString m_model;
};

} // namespace kc::ui
