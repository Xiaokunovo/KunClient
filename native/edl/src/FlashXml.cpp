// swt::edl FlashXml —— rawprogram XML 刷写实现（从 EdlWorker::flashXml 移植，Qt-free）
#include "edl/FlashXml.h"

#include "edl/FirehoseClient.h"
#include "edl/RawProgramParser.h"
#include "edl/SparseImage.h"
#include "edl/DynamicSuper.h"
#include "edl/GptParser.h"
#include "edl/PartitionProtection.h"
#include "edl/compatfs.h"
#include "edl/xmlreader.h"

#include <algorithm>
#include <limits>
#include <cstring>
#include <vector>
#include <string>
#include <regex>

namespace swt::edl {
namespace {

constexpr uint64_t XmlSliceBytes = 64ULL * 1024 * 1024;

uint64_t saturatingAdd(uint64_t left, uint64_t right)
{
    return right > std::numeric_limits<uint64_t>::max() - left
        ? std::numeric_limits<uint64_t>::max() : left + right;
}

uint64_t rangeEnd(uint64_t start, uint64_t count)
{
    if (count == 0) return start;
    return count - 1 > std::numeric_limits<uint64_t>::max() - start
        ? std::numeric_limits<uint64_t>::max() : start + count - 1;
}

bool parseUnsignedText(const QString& text, uint64_t* value)
{
    if (!value) return false;
    const std::string s = text.trimmed().toStdString();
    if (s.empty()) return false;
    try {
        size_t pos = 0;
        unsigned long long v = std::stoull(s, &pos, 0);
        if (pos != s.size()) return false;
        *value = static_cast<uint64_t>(v);
        return true;
    } catch (...) {
        return false;
    }
}

bool resolveSectorExpression(QString expression, uint64_t diskSectors, uint64_t* value)
{
    expression = expression.trimmed();
    while (expression.endsWith(".")) expression.chop(1);
    const QString token = QString("NUM_DISK_SECTORS");
    if (!expression.startsWith(token, Qt::CaseInsensitive) || diskSectors == 0) {
        return false;
    }
    const std::string remainder = expression.mid(token.size()).trimmed().toStdString();
    if (remainder.empty()) {
        *value = diskSectors;
        return true;
    }
    const char operation = remainder.front();
    std::string operandText = remainder.substr(1);
    while (!operandText.empty() && operandText.back() == '.') operandText.pop_back();
    const size_t begin = operandText.find_first_not_of(" \t");
    const size_t end = operandText.find_last_not_of(" \t");
    if (begin == std::string::npos) return false;
    operandText = operandText.substr(begin, end - begin + 1);
    uint64_t operand = 0;
    try {
        size_t pos = 0;
        operand = std::stoull(operandText, &pos, 10);
        if (pos != operandText.size()) return false;
    } catch (...) {
        return false;
    }
    if (operation == '-' && operand <= diskSectors) {
        *value = diskSectors - operand;
        return true;
    }
    if (operation == '+' &&
        operand <= std::numeric_limits<uint64_t>::max() - diskSectors) {
        *value = diskSectors + operand;
        return true;
    }
    return false;
}

bool resolvePatchExpression(QString expression, uint64_t diskSectors, QString* resolved)
{
    static const std::regex token(
        R"(NUM_DISK_SECTORS(?:\s*([+-])\s*([0-9]+)\.?)?)",
        std::regex::icase | std::regex::ECMAScript);
    const std::string source = expression.toStdString();
    std::string out;
    size_t last = 0;
    for (std::sregex_iterator it(source.begin(), source.end(), token), end; it != end; ++it) {
        out += source.substr(last, it->position() - last);
        const std::string sign = (*it)[1].str();
        const std::string operand = (*it)[2].str();
        uint64_t value = diskSectors;
        if (value == 0) return false;
        if (!sign.empty()) {
            uint64_t operandValue = 0;
            try { operandValue = std::stoull(operand); } catch (...) { return false; }
            if (sign == "-") {
                if (operandValue > value) return false;
                value -= operandValue;
            } else {
                if (operandValue > std::numeric_limits<uint64_t>::max() - value) return false;
                value += operandValue;
            }
        }
        out += std::to_string(value);
        last = it->position() + it->length();
    }
    out += source.substr(last);
    *resolved = QString(out);
    return true;
}

QString attribute(const QXmlStreamAttributes& attributes, const char* name)
{
    return attributes.value(QString(name)).trimmed();
}

// ─── 填充设备（fill 值按 4 字节小端循环）────────────────────────────────
class FillDevice final : public QIODevice
{
public:
    FillDevice(uint32_t value, uint64_t bytes) : m_value(value), m_remaining(bytes) {}
    QByteArray read(qint64 maxSize) override
    {
        if (maxSize <= 0 || m_remaining == 0) return {};
        const qint64 n = std::min<qint64>(maxSize, static_cast<qint64>(m_remaining));
        std::string buf;
        buf.reserve(static_cast<size_t>(n));
        for (qint64 i = 0; i < n; ++i) {
            const unsigned shift = static_cast<unsigned>((i & 3) * 8);
            buf.push_back(static_cast<char>((m_value >> shift) & 0xFF));
        }
        m_remaining -= static_cast<uint64_t>(n);
        return QByteArray(buf.data(), buf.size());
    }
private:
    uint32_t m_value = 0;
    uint64_t m_remaining = 0;
};

// ─── 文件区间设备（file_sector_offset 子读取）────────────────────────────
class FileRangeDevice final : public QIODevice
{
public:
    FileRangeDevice(const QString& path, uint64_t fileOffset)
        : m_file(path), m_offset(fileOffset) {}
    bool open() { return m_file.open(QIODevice::ReadOnly) && m_file.seek(static_cast<qint64>(m_offset)); }
    QByteArray read(qint64 maxSize) override { return m_file.read(maxSize); }
private:
    QFile m_file;
    uint64_t m_offset = 0;
};

// ─── 动态 super 镜像设备（sparse 展开 + 尾零填充）────────────────────────
// 不可读的 std::vector 内存缓冲 → QIODevice（metadata 写入用）
class VectorBufferDevice final : public QIODevice
{
public:
    explicit VectorBufferDevice(const std::vector<uint8_t>& data)
        : m_data(data.data()), m_size(data.size()) {}
    QByteArray read(qint64 maxSize) override
    {
        if (m_offset >= m_size || maxSize <= 0) return {};
        size_t take = std::min<size_t>(static_cast<size_t>(maxSize), m_size - m_offset);
        QByteArray out(reinterpret_cast<const char*>(m_data + m_offset), static_cast<qint64>(take));
        m_offset += take;
        return out;
    }
private:
    const uint8_t* m_data = nullptr;
    size_t m_size = 0;
    size_t m_offset = 0;
};

class DynamicImageDevice final : public QIODevice
{
public:
    explicit DynamicImageDevice(const DynamicSuperImage& image)
        : m_file(image.sourcePath), m_totalLength(image.allocatedSize),
          m_sourceLength(image.expandedSize), m_sparse(image.sparse) {}

    bool initialize(std::string* error)
    {
        if (!m_file.open(QIODevice::ReadOnly)) {
            if (error) *error = m_file.errorString().toStdString();
            return false;
        }
        if (m_sparse && !SparseImage::inspect(m_file, &m_sparseInfo, error)) return false;
        return true;
    }

    QByteArray read(qint64 maxSize) override
    {
        if (maxSize <= 0 || m_position >= m_totalLength) return {};
        const uint64_t requested = std::min<uint64_t>(static_cast<uint64_t>(maxSize),
                                                      m_totalLength - m_position);
        std::string out;
        out.reserve(static_cast<size_t>(requested));
        uint64_t produced = 0;
        while (produced < requested) {
            if (m_position >= m_sourceLength) {
                const uint64_t zeros = requested - produced;
                out.append(zeros, '\0');
                produced += zeros;
                m_position += zeros;
                continue;
            }
            if (!m_sparse) {
                const uint64_t count = std::min<uint64_t>(requested - produced,
                                                         m_sourceLength - m_position);
                if (!m_file.seek(static_cast<qint64>(m_position))) return {};
                const QByteArray chunk = m_file.read(static_cast<qint64>(count));
                if (static_cast<uint64_t>(chunk.size()) != count) return {};
                out.append(chunk.str());
                produced += count;
                m_position += count;
                continue;
            }
            while (m_extentIndex < m_sparseInfo.extents.size()) {
                const SparseExtent& extent = m_sparseInfo.extents.at(m_extentIndex);
                const uint64_t start = extent.outputBlock * m_sparseInfo.blockSize;
                const uint64_t end = start + extent.blockCount * m_sparseInfo.blockSize;
                if (m_position < end) break;
                ++m_extentIndex;
            }
            if (m_extentIndex >= m_sparseInfo.extents.size()) return {};
            const SparseExtent& extent = m_sparseInfo.extents.at(m_extentIndex);
            const uint64_t extentStart = extent.outputBlock * m_sparseInfo.blockSize;
            const uint64_t extentBytes = extent.blockCount * m_sparseInfo.blockSize;
            if (m_position < extentStart) return {};
            const uint64_t within = m_position - extentStart;
            const uint64_t count = std::min<uint64_t>(requested - produced, extentBytes - within);
            if (extent.type == SparseExtentType::Raw) {
                if (!m_file.seek(static_cast<qint64>(extent.fileOffset + within))) return {};
                const QByteArray chunk = m_file.read(static_cast<qint64>(count));
                if (static_cast<uint64_t>(chunk.size()) != count) return {};
                out.append(chunk.str());
            } else if (extent.type == SparseExtentType::Fill) {
                for (uint64_t index = 0; index < count; ++index) {
                    const unsigned shift = static_cast<unsigned>(((within + index) & 3ULL) * 8ULL);
                    out.push_back(static_cast<char>((extent.fillValue >> shift) & 0xFF));
                }
            } else {
                out.append(count, '\0');
            }
            produced += count;
            m_position += count;
        }
        return QByteArray(out.data(), out.size());
    }

private:
    QFile m_file;
    uint64_t m_totalLength = 0;
    uint64_t m_sourceLength = 0;
    uint64_t m_position = 0;
    bool m_sparse = false;
    SparseImageInfo m_sparseInfo;
    size_t m_extentIndex = 0;
};

struct LunInfo
{
    uint64_t diskSectors = 0;
    std::vector<PartitionInfo> parts;
    bool available = false;
};

bool readLunInfo(FirehoseClient& firehose, uint32_t lun, uint32_t sectorSize,
                 LunInfo* out, std::string* error)
{
    QByteArray full;
    if (!firehose.readToByteArray(&full, 0, 34, lun, sectorSize, error)) {
        return false;
    }
    if (full.size() < static_cast<int64_t>(sectorSize) + 40) {
        if (error) *error = "GPT 读取不完整";
        return false;
    }
    const uint8_t* data = reinterpret_cast<const uint8_t*>(full.data());
    uint64_t backupLba = 0;
    std::memcpy(&backupLba, data + sectorSize + 32, sizeof(backupLba));   // x86/ARM 小端
    out->diskSectors = backupLba + 1;

    std::vector<uint8_t> vec(data, data + full.size());
    std::vector<PartitionInfo> parts;
    std::string parseError;
    GptParser::parse(vec, sectorSize, lun, &parts, &parseError);   // 解析失败不致命：保留 diskSectors
    out->parts = std::move(parts);
    out->available = true;
    return true;
}

struct EntrySector
{
    bool ok = false;
    uint64_t start = 0;
};

EntrySector entryStartSector(const RawProgramEntry& entry, const std::vector<LunInfo>& luns)
{
    if (entry.startSectorResolved) return { true, entry.startSector };
    EntrySector out;
    uint64_t sectors = 0;
    if (entry.lun < luns.size()) sectors = luns[entry.lun].diskSectors;
    out.ok = resolveSectorExpression(entry.startSectorExpression, sectors, &out.start);
    return out;
}

bool protectedConflict(const RawProgramEntry& entry, uint64_t start,
                       const std::vector<RawProgramEntry>& protectedRanges,
                       const std::vector<LunInfo>& luns, QString* protectedName)
{
    const uint64_t end = rangeEnd(start, entry.sectorCount);
    for (const RawProgramEntry& protectedEntry : protectedRanges) {
        if (entry.lun != protectedEntry.lun) continue;
        EntrySector protectedStart = entryStartSector(protectedEntry, luns);
        if (!protectedStart.ok) continue;
        const uint64_t protEnd = rangeEnd(protectedStart.start, protectedEntry.sectorCount);
        if (start <= protEnd && protectedStart.start <= end) {
            if (protectedName) *protectedName = protectedEntry.label;
            return true;
        }
    }
    return false;
}

bool programDeviceRange(FirehoseClient& firehose, QIODevice& input, uint64_t byteCount,
                        uint64_t targetStartSector, uint32_t lun, uint32_t xmlSectorSize,
                        const QString& label, const QString& filename,
                        uint64_t* completed, uint64_t total,
                        const std::function<void(uint64_t, uint64_t)>& progress,
                        const std::function<bool()>& cancelled, std::string* error)
{
    uint64_t rangeCompleted = 0;
    while (rangeCompleted < byteCount) {
        if (cancelled && cancelled()) {
            if (error) *error = "操作已取消";
            return false;
        }
        const uint64_t chunkBytes = std::min<uint64_t>(XmlSliceBytes, byteCount - rangeCompleted);
        const uint64_t chunkSectors = (chunkBytes + xmlSectorSize - 1) / xmlSectorSize;
        const uint64_t overallBase = *completed;
        const uint64_t taskBase = rangeCompleted;
        firehose.setProgressCallback(
            [overallBase, taskBase, byteCount, total, &progress](uint64_t current, uint64_t) {
                if (progress) {
                    progress(saturatingAdd(overallBase, current), total);
                }
            });
        if (!firehose.program(input, chunkBytes,
                              targetStartSector + rangeCompleted / xmlSectorSize,
                              chunkSectors, lun, xmlSectorSize, error, label, filename)) {
            return false;
        }
        rangeCompleted += chunkBytes;
        *completed = saturatingAdd(*completed, chunkBytes);
        if (progress) progress(*completed, total);
    }
    return true;
}

} // namespace

bool flashXml(FirehoseClient& firehose, const QStringList& xmlPaths,
              const FlashXmlOptions& options, FlashXmlSummary* summary,
              std::string* error)
{
    auto logLine = [&options](const QString& s) { if (options.log) options.log(s); };
    auto cancelRequested = [&options]() { return options.cancelled && options.cancelled(); };

    RawProgramPlan plan;
    std::string parseError;
    if (!RawProgramParser::parse(xmlPaths, &plan, &parseError)) {
        if (error) *error = parseError;
        return false;
    }
    for (const QString& warning : plan.warnings) logLine(warning);
    if (plan.hasSplitSuper()) {
        logLine(QString("检测到 %1 个 super 条目，将按动态分区分步刷写").arg(plan.superEntryCount));
    }
    logLine(QString("XML 解析完成：%1 个 program 条目").arg(static_cast<int>(plan.entries.size())));

    const uint32_t lunCount = options.ufs ? 6U : 1U;

    // ─── 读 LUN 几何（NUM_DISK_SECTORS 解析 + GPT 保护范围）─────────────
    std::vector<LunInfo> luns(lunCount);
    for (uint32_t lun = 0; lun < lunCount; ++lun) {
        std::string lunError;
        if (!readLunInfo(firehose, lun, options.sectorSize, &luns[lun], &lunError)) {
            logLine(QString("LUN %1 GPT 读取失败，将跳过该 LUN：%2").arg(lun).arg(QString(lunError.c_str())));
        }
    }

    // ─── 保护分区策略 ─────────────────────────────────────────────────
    std::vector<RawProgramEntry> protectedRanges;
    if (!options.allowProtected) {
        // (a) XML 中映射到受保护分区名的条目：直接剔除并记录
        int removedByName = 0;
        for (size_t index = plan.entries.size(); index > 0; --index) {
            const RawProgramEntry& entry = plan.entries.at(index - 1);
            if (isProtectedPartitionMapping(entry.label, entry.filename)) {
                protectedRanges.push_back(entry);
                plan.entries.erase(plan.entries.begin() + (index - 1));
                ++removedByName;
            }
        }
        if (removedByName > 0) {
            logLine(QString("已跳过 %1 个受保护分区（按名称）").arg(removedByName));
        }
        // (b) GPT 中受保护分区的 LUN 范围：剔除与之冲突的条目
        for (uint32_t lun = 0; lun < lunCount; ++lun) {
            for (const PartitionInfo& part : luns[lun].parts) {
                if (!isProtectedPartitionName(QString(part.name.c_str()))) continue;
                RawProgramEntry range;
                range.label = QString(part.name.c_str());
                range.lun = part.lun;
                range.startSector = part.firstLba;
                range.startSectorResolved = true;
                range.sectorCount = part.sectorCount();
                range.sectorSize = options.sectorSize;
                protectedRanges.push_back(range);
            }
        }
        int removedByRange = 0;
        for (size_t index = plan.entries.size(); index > 0; --index) {
            const RawProgramEntry& entry = plan.entries.at(index - 1);
            EntrySector start = entryStartSector(entry, luns);
            if (!start.ok) continue;
            QString protectedName;
            if (protectedConflict(entry, start.start, protectedRanges, luns, &protectedName)) {
                logLine(QString("已跳过 XML 条目 %1（与受保护分区 %2 范围冲突）")
                            .arg(entry.label.isEmpty() ? entry.filename : entry.label).arg(protectedName));
                plan.entries.erase(plan.entries.begin() + (index - 1));
                ++removedByRange;
            }
        }
        if (removedByRange > 0) {
            logLine(QString("已跳过 %1 个受保护分区（按范围）").arg(removedByRange));
        }
    }

    // ─── 预检：解析动态扇区 / 稀疏展开 / 动态 super，算出 totalBytes ─────
    uint64_t totalBytes = 0;
    for (const RawProgramEntry& entry : plan.entries) {
        EntrySector start = entryStartSector(entry, luns);
        if (!start.ok) {
            if (error) *error = QString("LUN %1 的动态扇区表达式无法解析：%2")
                .arg(entry.lun).arg(entry.startSectorExpression).toStdString();
            return false;
        }
        QString protectedName;
        if (!options.allowProtected &&
            protectedConflict(entry, start.start, protectedRanges, luns, &protectedName)) {
            if (error) *error = QString("XML 条目 %1 与受保护分区 %2 范围冲突，已中止")
                .arg(entry.label.isEmpty() ? entry.filename : entry.label).arg(protectedName).toStdString();
            return false;
        }
        if (entry.sectorSize != 0 && entry.sectorSize != options.sectorSize) {
            if (error) *error = QString("%1 扇区大小为 %2，当前存储扇区大小为 %3")
                .arg(entry.filename).arg(entry.sectorSize).arg(options.sectorSize).toStdString();
            return false;
        }
        if (entry.sectorCount > std::numeric_limits<uint64_t>::max() / std::max<uint64_t>(entry.sectorSize, 1)) {
            if (error) *error = QString("XML 写入范围过大：%1").arg(entry.filename).toStdString();
            return false;
        }

        if (entry.dynamicSuper) {
            DynamicSuperPlan dynamicPlan;
            std::string dynamicError;
            if (!DynamicSuperPlanner::create(entry.xmlPath, entry.sourcePath, &dynamicPlan, &dynamicError)) {
                if (error) *error = QString("super META 解析失败：%1").arg(QString(dynamicError.c_str())).toStdString();
                return false;
            }
            if (dynamicPlan.blockDeviceSize > entry.sectorCount * entry.sectorSize) {
                if (error) *error = "super_def 超出 XML 中的 super 分区大小";
                return false;
            }
            totalBytes = saturatingAdd(totalBytes, dynamicPlan.totalWriteBytes());
            continue;
        }

        QFile file(entry.sourcePath);
        if (!file.open(QIODevice::ReadOnly)) {
            if (error) *error = QString("无法打开文件：%1").arg(entry.sourcePath).toStdString();
            return false;
        }
        const bool sparse = entry.sparse || SparseImage::hasSparseMagic(file);
        if (sparse) {
            if (entry.fileSectorOffset != 0) {
                if (error) *error = QString("sparse 镜像要求 file_sector_offset 为 0：%1").arg(entry.filename).toStdString();
                return false;
            }
            SparseImageInfo sparseInfo;
            std::string sparseError;
            if (!SparseImage::inspect(file, &sparseInfo, &sparseError)) {
                if (error) *error = QString("%1：%2").arg(entry.filename).arg(QString(sparseError.c_str())).toStdString();
                return false;
            }
            if (sparseInfo.blockSize % entry.sectorSize != 0 ||
                sparseInfo.expandedSize() > entry.sectorCount * entry.sectorSize) {
                if (error) *error = QString("sparse 展开范围超过 XML 条目：%1").arg(entry.filename).toStdString();
                return false;
            }
            uint64_t sparseTransferBytes = 0;
            for (const SparseExtent& extent : sparseInfo.extents) {
                if (extent.type == SparseExtentType::Skip) continue;
                sparseTransferBytes = saturatingAdd(
                    sparseTransferBytes, extent.blockCount * sparseInfo.blockSize);
            }
            totalBytes = saturatingAdd(totalBytes, sparseTransferBytes);
        } else {
            const uint64_t offset = entry.fileSectorOffset * entry.sectorSize;
            const uint64_t fileSize = static_cast<uint64_t>(file.size());
            const uint64_t available = fileSize > offset ? fileSize - offset : 0;
            totalBytes = saturatingAdd(totalBytes,
                                       std::min<uint64_t>(available, entry.sectorCount * entry.sectorSize));
        }
    }
    if (totalBytes == 0) {
        if (error) *error = "XML 中没有可写入的数据";
        return false;
    }

    if (cancelRequested()) {
        if (error) *error = "操作已取消";
        return false;
    }

    // ─── 刷写 ─────────────────────────────────────────────────────────
    uint64_t completed = 0;
    const int activeCount = static_cast<int>(plan.entries.size());
    int activeIndex = 0;
    logLine(QString("开始刷写：%1 个 program 条目，共 %2 字节")
                .arg(activeCount).arg(totalBytes));

    for (const RawProgramEntry& entry : plan.entries) {
        EntrySector start = entryStartSector(entry, luns);
        if (!start.ok) {
            if (error) *error = QString("动态扇区解析失败：%1").arg(entry.startSectorExpression).toStdString();
            return false;
        }
        const uint64_t targetStartSector = start.start;
        ++activeIndex;

        const QString resolvedFileName = QFileInfo(entry.sourcePath).fileName();
        QString sourceName = entry.filename;
        if (!entry.dynamicSuper && !resolvedFileName.isEmpty() &&
            resolvedFileName.compare(entry.filename, Qt::CaseInsensitive) != 0) {
            sourceName += QStringLiteral(" [%1]").arg(resolvedFileName);
        }
        logLine(QString("XML %1/%2：%3 → %4（LUN %5，起始扇区 %6）")
                    .arg(activeIndex).arg(activeCount)
                    .arg(sourceName)
                    .arg(entry.label.isEmpty() ? QStringLiteral("(未标注)") : entry.label)
                    .arg(entry.lun).arg(targetStartSector));

        if (entry.dynamicSuper) {
            DynamicSuperPlan dynamicPlan;
            std::string dynamicError;
            if (!DynamicSuperPlanner::create(entry.xmlPath, entry.sourcePath, &dynamicPlan, &dynamicError)) {
                if (error) *error = QString("super META 解析失败：%1").arg(QString(dynamicError.c_str())).toStdString();
                return false;
            }
            logLine(QString("super.img 为空，按动态分区写入：LP %1.%2，%3 个 slot，%4 张镜像")
                        .arg(dynamicPlan.metadataMajorVersion).arg(dynamicPlan.metadataMinorVersion)
                        .arg(dynamicPlan.metadataSlotCount).arg(static_cast<int>(dynamicPlan.images.size())));
            VectorBufferDevice metadataDev(dynamicPlan.metadataImage);
            if (!programDeviceRange(firehose, metadataDev, dynamicPlan.metadataImage.size(),
                                    targetStartSector, entry.lun, entry.sectorSize,
                                    QStringLiteral("super"), dynamicPlan.metadataFilename,
                                    &completed, totalBytes, options.progress,
                                    cancelRequested, error)) {
                return false;
            }

            for (size_t imageIndex = 0; imageIndex < dynamicPlan.images.size(); ++imageIndex) {
                const DynamicSuperImage& image = dynamicPlan.images.at(imageIndex);
                logLine(QString("super %1/%2：%3 → %4，%5 字节")
                            .arg(imageIndex + 1).arg(static_cast<int>(dynamicPlan.images.size()))
                            .arg(image.partitionName).arg(QFileInfo(image.sourcePath).fileName())
                            .arg(image.allocatedSize));
                DynamicImageDevice source(image);
                std::string initError;
                if (!source.initialize(&initError)) {
                    if (error) *error = QString("动态镜像初始化失败：%1").arg(QString(initError.c_str())).toStdString();
                    return false;
                }
                for (const DynamicSuperExtent& extent : image.extents) {
                    if (extent.physicalOffset % entry.sectorSize != 0 ||
                        extent.byteCount % entry.sectorSize != 0) {
                        if (error) *error = QString("动态分区 extent 未对齐 Firehose 扇区：%1").arg(image.partitionName).toStdString();
                        return false;
                    }
                    const uint64_t targetSector = targetStartSector + extent.physicalOffset / entry.sectorSize;
                    if (!programDeviceRange(firehose, source, extent.byteCount,
                                            targetSector, entry.lun, entry.sectorSize,
                                            QStringLiteral("super"), dynamicPlan.metadataFilename,
                                            &completed, totalBytes, options.progress,
                                            cancelRequested, error)) {
                        return false;
                    }
                }
            }
            continue;
        }

        QFile file(entry.sourcePath);
        if (!file.open(QIODevice::ReadOnly)) {
            if (error) *error = QString("无法打开文件：%1").arg(entry.sourcePath).toStdString();
            return false;
        }
        const bool sparse = entry.sparse || SparseImage::hasSparseMagic(file);
        if (sparse) {
            SparseImageInfo sparseInfo;
            std::string sparseError;
            if (!SparseImage::inspect(file, &sparseInfo, &sparseError)) {
                if (error) *error = QString("%1：%2").arg(entry.filename).arg(QString(sparseError.c_str())).toStdString();
                return false;
            }
            logLine(QString("Android sparse：%1 个块，展开 %2 字节")
                        .arg(sparseInfo.totalBlocks).arg(sparseInfo.expandedSize()));
            for (const SparseExtent& extent : sparseInfo.extents) {
                if (extent.type == SparseExtentType::Skip) continue;
                const uint64_t extentBytes = extent.blockCount * sparseInfo.blockSize;
                const uint64_t targetSector = targetStartSector +
                    extent.outputBlock * sparseInfo.blockSize / entry.sectorSize;
                bool ok;
                if (extent.type == SparseExtentType::Raw) {
                    FileRangeDevice range(entry.sourcePath, extent.fileOffset);
                    if (!range.open()) {
                        if (error) *error = QString("无法打开稀疏镜像：%1").arg(entry.sourcePath).toStdString();
                        return false;
                    }
                    ok = programDeviceRange(firehose, range, extentBytes, targetSector,
                                            entry.lun, entry.sectorSize, entry.label,
                                            entry.filename, &completed, totalBytes,
                                            options.progress, cancelRequested, error);
                } else {
                    FillDevice fill(extent.fillValue, extentBytes);
                    ok = programDeviceRange(firehose, fill, extentBytes, targetSector,
                                            entry.lun, entry.sectorSize, entry.label,
                                            entry.filename, &completed, totalBytes,
                                            options.progress, cancelRequested, error);
                }
                if (!ok) return false;
            }
        } else {
            const uint64_t offset = entry.fileSectorOffset * entry.sectorSize;
            const uint64_t fileSize = static_cast<uint64_t>(file.size());
            const uint64_t bytes = std::min<uint64_t>(
                fileSize > offset ? fileSize - offset : 0,
                entry.sectorCount * entry.sectorSize);
            FileRangeDevice range(entry.sourcePath, offset);
            if (!range.open()) {
                if (error) *error = QString("无法打开文件：%1").arg(entry.sourcePath).toStdString();
                return false;
            }
            if (!programDeviceRange(firehose, range, bytes, targetStartSector,
                                    entry.lun, entry.sectorSize, entry.label,
                                    entry.filename, &completed, totalBytes,
                                    options.progress, cancelRequested, error)) {
                return false;
            }
        }
    }

    // ─── Patch XML（与 rawprogramN.xml 配对的 patchN.xml，仅 DISK 补丁）───
    QStringList patchPaths;
    for (const QString& xmlPath : plan.xmlPaths) {
        const QString xmlName = QFileInfo(xmlPath).fileName();
        static const std::regex rawprogramName(
            R"(^rawprogram([0-9]+)\.xml$)", std::regex::icase | std::regex::ECMAScript);
        const std::string nameStd = xmlName.toStdString();
        std::smatch match;
        if (!std::regex_match(nameStd, match, rawprogramName)) continue;
        QString patchName = QString("patch%1.xml").arg(QString(match[1].str().c_str()));
        QString patchPath = QDir(QFileInfo(xmlPath).absolutePath()).filePath(patchName);
        if (QFileInfo::exists(patchPath)) {
            bool seen = false;
            for (const QString& p : patchPaths)
                if (p.compare(patchPath, Qt::CaseInsensitive) == 0) { seen = true; break; }
            if (!seen) patchPaths.push_back(patchPath);
        }
    }

    int appliedPatches = 0;
    for (const QString& patchPath : patchPaths) {
        logLine(QString("应用 Patch：%1").arg(QFileInfo(patchPath).fileName()));
        QFile patchFile(patchPath);
        if (!patchFile.open(QIODevice::ReadOnly)) {
            if (error) *error = QString("无法打开 Patch XML：%1").arg(patchPath).toStdString();
            return false;
        }
        QXmlStreamReader reader(QString(patchFile.readAll().str().c_str()));
        while (!reader.atEnd()) {
            reader.readNext();
            if (!reader.isStartElement() ||
                reader.name().compare(QString("patch"), Qt::CaseInsensitive) != 0) {
                continue;
            }
            const QXmlStreamAttributes attrs = reader.attributes();
            if (attrs.value(QString("filename")).trimmed().compare(QString("DISK"), Qt::CaseInsensitive) != 0) {
                continue;
            }
            uint64_t patchSectorSize = 0, byteOffset = 0, lun = 0, sizeInBytes = 0;
            if (!parseUnsignedText(attrs.value(QString("SECTOR_SIZE_IN_BYTES")).trimmed(), &patchSectorSize) ||
                !parseUnsignedText(attrs.value(QString("byte_offset")).trimmed(), &byteOffset) ||
                !parseUnsignedText(attrs.value(QString("physical_partition_number")).trimmed(), &lun) ||
                !parseUnsignedText(attrs.value(QString("size_in_bytes")).trimmed(), &sizeInBytes) ||
                lun > std::numeric_limits<uint32_t>::max()) {
                if (error) *error = QString("Patch XML 参数错误：%1").arg(QFileInfo(patchPath).fileName()).toStdString();
                return false;
            }
            const uint64_t diskSectors = lun < luns.size() ? luns[static_cast<uint32_t>(lun)].diskSectors : 0;
            QString startSector, value;
            if (!resolvePatchExpression(attrs.value(QString("start_sector")).trimmed(), diskSectors, &startSector) ||
                !resolvePatchExpression(attrs.value(QString("value")).trimmed(), diskSectors, &value)) {
                if (error) *error = QString("Patch 表达式解析失败：LUN %1").arg(lun).toStdString();
                return false;
            }
            std::string patchError;
            if (!firehose.patch(static_cast<uint32_t>(patchSectorSize), byteOffset,
                                static_cast<uint32_t>(lun), sizeInBytes,
                                startSector, value, &patchError)) {
                if (error) *error = QString("Patch %1 应用失败：%2")
                    .arg(QFileInfo(patchPath).fileName()).arg(QString(patchError.c_str())).toStdString();
                return false;
            }
            ++appliedPatches;
        }
        if (reader.hasError()) {
            if (error) *error = QString("Patch XML 解析失败：%1").arg(patchPath).toStdString();
            return false;
        }
    }
    if (appliedPatches > 0) {
        logLine(QString("GPT Patch 应用完成：%1 条 DISK patch").arg(appliedPatches));
    }

    // ─── 切换可启动 LUN ───────────────────────────────────────────────
    const uint32_t bootableValue = options.ufs ? 1U : 0U;
    std::string bootableError;
    if (!firehose.setBootableStorageDrive(bootableValue, &bootableError)) {
        logLine(QString("设置可启动 LUN 未确认，闪写结果保持不变：%1").arg(QString(bootableError.c_str())));
    } else {
        logLine(QString("已设置可启动 LUN：value=%1").arg(bootableValue));
    }

    if (summary) {
        summary->entries = activeCount;
        summary->totalBytes = totalBytes;
        summary->patchesApplied = appliedPatches;
        summary->superEntries = plan.superEntryCount;
    }
    logLine("XML 刷写完成");
    return true;
}

} // namespace swt::edl
