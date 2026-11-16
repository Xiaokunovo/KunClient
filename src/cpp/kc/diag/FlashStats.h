#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  FlashStats — 刷机历史的聚合分析（纯逻辑，不碰 UI / 磁盘）
//
//  「年度报告 / 成就系统 / 体检报告」共用的数据底座：输入 FlashHistory 落盘的
//  FlashRecord 表，输出一份 FlashStats。全部是纯函数，单测直接钉行为，
//  不依赖设备、不依赖文件系统（except 打包年份由调用方给）。
//
//  口径：
//   · records() 是**最新的在前**，这里不假设顺序，统一自己排序；
//   · year = 0 表示「全部记录」；否则只统计 time 落在该自然年的条目；
//   · device 形如 "COM7 · 小米 23127PN0CC · 0x1234abcd"，机器身份取「·」切分后
//     第 2/3 段（型号 + 序列号），串口号会漂，不能拿来当机器身份；
//   · 「写入类」操作 = 写入 / XML 刷机 / GPT 写入 / 整盘擦除；「读取类」= 读取 /
//     GPT 导出；「擦除」单列；「备份类」= 基带备份。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/diag/FlashHistory.h"

#include <QDate>
#include <QString>
#include <QVector>

namespace kc::diag {

struct FlashStats {
    int year = 0;              ///< 统计的自然年；0 = 全部
    int total = 0;             ///< 命中的记录条数
    int successCount = 0;      ///< 成功条数
    int failedCount = 0;       ///< 失败条数
    int writeOps = 0;          ///< 写入类（写入 / XML 刷机 / GPT 写入 / 整盘擦除）
    int eraseOps = 0;          ///< 擦除 / 恢复出厂单列（eraseOps 只含「擦除」，factoryResetOps 见下）
    int readOps = 0;           ///< 读取类（读取 / GPT 导出）
    int xmlOps = 0;            ///< XML 刷机
    int backupOps = 0;         ///< 基带备份 + 「读取」里 device 备份（按 operation 前缀归）
    int factoryResetOps = 0;   ///< 恢复出厂
    int basebandBackupOps = 0; ///< 基带备份（计入 backupOps）
    int bestStreak = 0;        ///< 全表最长连续成功（按时间正序）
    int tailStreak = 0;        ///< 最新一段连续成功数（从最新往前数）
    int nightOps = 0;          ///< 00:00-05:59 发生
    int weekendOps = 0;        ///< 周六 / 周日发生
    int distinctDevices = 0;   ///< 不同"机器"数（按 型号+序列号 指纹）
    qint64 totalDurationMs = 0;///< 累计耗时
    QString topOperation;      ///< 最高频操作（空表时为空）
    int topOperationCount = 0;
    QDate busiestDay;          ///< 记录最多的那天
    int busiestDayCount = 0;

    double successRate() const {
        return total > 0 ? (double(successCount) * 100.0 / double(total)) : 0.0;
    }
};

/// year = 0 → 全部；否则只统计自然年。输入表顺序任意。
FlashStats analyzeFlashHistory(const QVector<FlashRecord>& records, int year);

/// 「机器指纹」：device 字符串里取型号+序列号两段；取不出来就退回整串
/// （兼容自定义格式）。
QString deviceFingerprint(const QString& device);

/// 写入类操作判定（含 XML / GPT / 整盘擦除）。
bool isWriteOperation(const QString& operation);

} // namespace kc::diag
