#include "kc/tools/XmlAutoBind.h"

#include <QFile>

namespace kc::tools {

XmlAutoBindResult matchXmlEntriesToGptRows(
    const QVector<XmlAutoBindEntry>& entries,
    const QStringList& gptNames,
    const QVector<bool>& alreadyBound,
    const std::function<bool(const QString&)>& fileExists)
{
    XmlAutoBindResult result;
    if (gptNames.isEmpty() || entries.isEmpty()) return result;

    // label → 首个匹配行（GPT 表里理论上唯一；真重复则后者覆盖前者，与 setInsert 一致）。
    QHash<QString, int> rowByLabel;
    rowByLabel.reserve(gptNames.size());
    for (int row = 0; row < gptNames.size(); ++row) {
        rowByLabel.insert(gptNames.at(row).trimmed().toLower(), row);
    }

    const std::function<bool(const QString&)> exists =
        fileExists ? fileExists
                   : [](const QString& p) { return QFile::exists(p); };
    const auto boundAt = [&alreadyBound](int row) {
        return row >= 0 && row < alreadyBound.size() && alreadyBound.at(row);
    };

    for (int i = 0; i < entries.size(); ++i) {
        const XmlAutoBindEntry& entry = entries.at(i);
        const QString label = entry.label.trimmed();
        if (label.isEmpty()) continue;
        // META 免合并的 super：普通「写入分区」不做 META 展开，硬绑会写坏 super。
        if (entry.dynamicSuper) { result.skippedSuper++; continue; }
        // 源文件缺失 —— 绑了也刷不了（preflight 会再拦一次，这里只是别污染绑定状态）。
        if (entry.sourcePath.trimmed().isEmpty() || !exists(entry.sourcePath)) {
            result.skippedMissing++;
            continue;
        }
        const auto it = rowByLabel.constFind(label.toLower());
        if (it == rowByLabel.constEnd()) {
            result.unmatched.push_back(label);
            continue;
        }
        const int row = it.value();
        // 表快照或上一轮已绑（包含多套方案同 label 的情况）——先绑的先用。
        if (boundAt(row) || result.rowToEntryIndex.contains(row)) {
            result.skippedDup++;
            continue;
        }
        result.rowToEntryIndex.insert(row, i);
        result.boundLabels.push_back(label);
    }
    return result;
}

} // namespace kc::tools
