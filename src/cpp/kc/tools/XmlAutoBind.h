#pragma once

//  XmlAutoBind —— rawprogram XML 条目 → GPT 分区行的「自动绑定」匹配器。
//
//  背景：用户习惯勾 GPT 分区点「写入」，而包内镜像映射关系之前没人做 ——
//  勾选后全量报「还没有指定镜像」（3.0.0 弹窗天天见）。纯逻辑抽在这一层，
//  与 UI / 表格 / 文件系统解耦，便于单测（kc-autobind-tests）。

#include <QHash>
#include <QString>
#include <QStringList>
#include <QVector>
#include <functional>

namespace kc::tools {

// rawprogram 条目的「最小绑定视图」。从 storage::RawProgramEntry 提炼，
// 只保留绑定决策需要的字段。
struct XmlAutoBindEntry {
    QString label;       // GPT 分区名（包内通常直接写着）
    QString sourcePath;  // 镜像绝对路径（缺失的条目不绑定）
    QString xmlName;     // 来源 XML 文件名（仅用于日志 / 提示，不参与判定）
    bool dynamicSuper = false;   // META 免合并 super：普通「写入分区」不做 META 展开 → 不绑
};

struct XmlAutoBindResult {
    // GPT 行号 → XmlAutoBindEntry 下标（绑定集合；entries 中下标）
    QHash<int, int> rowToEntryIndex;
    // 实际绑上的 label 列表（与 entries 顺序一致，供日志）
    QStringList boundLabels;
    // 包内有、GPT 里没有的分区 —— 整刷时参与，分区点写不会涉及
    QStringList unmatched;
    int skippedSuper = 0;    // META 免合并条目（不绑定的原因计数）
    int skippedMissing = 0;  // 镜像源路径为空 / 文件不存在
    int skippedDup = 0;      // 目标行已有绑定（多套方案同 label）——先绑的先用
};

/// 按 label（trim + 大小写不敏感 + 精确匹配）把 rawprogram 条目绑定到 GPT 行。
///
/// @param entries      包内条目（RAW program 列表）
/// @param gptNames     GPT 分区名列表，与表格行同序；空表 → 空结果
/// @param alreadyBound 各行当前是否已有镜像；为空视为全未绑定。
///                     先绑的先用：已有绑定的行不被覆盖。
/// @param fileExists   镜像文件存在性判断；默认 QFile::exists。
///                     传入自定义判断可以绕开真实文件系统（单测友好）。
[[nodiscard]] XmlAutoBindResult matchXmlEntriesToGptRows(
    const QVector<XmlAutoBindEntry>& entries,
    const QStringList& gptNames,
    const QVector<bool>& alreadyBound,
    const std::function<bool(const QString&)>& fileExists);

} // namespace kc::tools
