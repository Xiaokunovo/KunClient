#include "edl/RawProgramParser.h"

#include "edl/DynamicSuper.h"
#include "edl/SparseImage.h"
#include "edl/xmlreader.h"
#include "edl/compatfs.h"

#include <limits>
#include <cctype>

namespace swt::edl {
namespace {

std::string trimCopy(std::string s)
{
    size_t b = s.find_first_not_of(" \t\r\n");
    if (b == std::string::npos) return {};
    size_t e = s.find_last_not_of(" \t\r\n");
    return s.substr(b, e - b + 1);
}

bool parseUnsigned(QString value, uint64_t* result)
{
    std::string s = trimCopy(value.toStdString());
    while (!s.empty() && s.back() == '.') s.pop_back();
    bool ok = false;
    const int base = (s.size() > 2 && s[0] == '0' && (s[1] == 'x' || s[1] == 'X')) ? 16 : 10;
    try {
        size_t pos = 0;
        uint64_t parsed = std::stoull(s, &pos, base);
        if (pos != s.size()) return false;
        if (result) *result = parsed;
        return true;
    } catch (...) { return false; }
}

bool parseU32(const QString& value, uint32_t* result)
{
    uint64_t parsed = 0;
    if (!parseUnsigned(value, &parsed) || parsed > std::numeric_limits<uint32_t>::max()) return false;
    *result = static_cast<uint32_t>(parsed);
    return true;
}

bool parseBoolean(const QString& value)
{
    std::string s = trimCopy(value.toStdString());
    for (char& c : s) c = (char)std::tolower((unsigned char)c);
    return s == "true" || s == "1" || s == "yes";
}

QString resolveImage(const QString& xmlPath, const QString& filename)
{
    QString normalized = QDir::fromNativeSeparators(filename.trimmed());
    if (normalized.isEmpty()) return {};

    QFileInfo sourceInfo(normalized);
    if (sourceInfo.isAbsolute() && sourceInfo.isFile()) return sourceInfo.canonicalFilePath();

    // Strict rawprogram semantics: only the exact path written in filename is
    // accepted. Decorated, prefixed and project-specific lookalikes are left
    // untouched and reported as missing by the caller.
    const QDir xmlDirectory(QFileInfo(xmlPath).absolutePath());
    const QString direct = QDir::cleanPath(xmlDirectory.filePath(normalized));
    if (QFileInfo::exists(direct) && QFileInfo(direct).isFile()) {
        return QFileInfo(direct).canonicalFilePath();
    }
    return direct;
}

QString attribute(const QXmlStreamAttributes& attributes, const char* name)
{
    return attributes.value(QString(name)).trimmed();
}

} // namespace

bool RawProgramParser::parse(const QStringList& xmlPaths, RawProgramPlan* plan, std::string* error)
{
    if (!plan) {
        if (error) *error = "XML 计划指针为空";
        return false;
    }
    *plan = {};
    if (xmlPaths.empty()) {
        if (error) *error = "未选择 rawprogram XML";
        return false;
    }

    std::unordered_set<std::string> seenXml;
    for (const QString& requestedPath : xmlPaths) {
        const QFileInfo xmlInfo(requestedPath);
        const QString xmlPath = xmlInfo.canonicalFilePath();
        if (xmlPath.isEmpty() || !xmlInfo.isFile()) {
            if (error) *error = "XML 文件不存在：" + requestedPath.toStdString();
            return false;
        }
        std::string seenKey = xmlPath.trimmed().toLower().toStdString();
        if (seenXml.count(seenKey)) continue;
        seenXml.insert(seenKey);
        plan->xmlPaths.push_back(xmlPath);

        QFile xmlFile(xmlPath);
        if (!xmlFile.open(QIODevice::ReadOnly)) {
            if (error) *error = "打开 XML 失败";
            return false;
        }

        QXmlStreamReader reader(QString(xmlFile.readAll().str()));
        while (!reader.atEnd()) {
            reader.readNext();
            if (!reader.isStartElement() ||
                reader.name().compare("program", Qt::CaseInsensitive) != 0) {
                continue;
            }

            const QXmlStreamAttributes attrs = reader.attributes();
            RawProgramEntry entry;
            entry.xmlPath = xmlPath;
            entry.filename = attribute(attrs, "filename");
            entry.label = attribute(attrs, "label");
            entry.startSectorExpression = attribute(attrs, "start_sector");
            entry.sparse = parseBoolean(attribute(attrs, "sparse"));
            if (entry.filename.isEmpty()) continue;

            if (!parseU32(attribute(attrs, "SECTOR_SIZE_IN_BYTES"), &entry.sectorSize) ||
                entry.sectorSize == 0) {
                if (error) *error = xmlInfo.fileName().toStdString() + " 中 program 的 SECTOR_SIZE_IN_BYTES 无效";
                return false;
            }
            if (!parseU32(attribute(attrs, "physical_partition_number"), &entry.lun)) {
                if (error) *error = xmlInfo.fileName().toStdString() + " 中 program 的 physical_partition_number 无效";
                return false;
            }
            if (!parseUnsigned(attribute(attrs, "num_partition_sectors"), &entry.sectorCount)) {
                if (error) *error = xmlInfo.fileName().toStdString() + " 中 program 的 num_partition_sectors 无效";
                return false;
            }
            entry.sourcePath = resolveImage(xmlPath, entry.filename);
            if (entry.sectorCount == 0 && QFileInfo(entry.sourcePath).isFile()) {
                QFile source(entry.sourcePath);
                if (source.open(QIODevice::ReadOnly) && (entry.sparse || SparseImage::hasSparseMagic(source))) {
                    SparseImageInfo sparseInfo;
                    std::string sparseError;
                    if (!SparseImage::inspect(source, &sparseInfo, &sparseError)) {
                        if (error) {
                            *error = entry.filename.toStdString() + " 为 sparse 镜像但解析失败：" + sparseError;
                        }
                        return false;
                    }
                    const uint64_t expandedBytes = sparseInfo.expandedSize();
                    entry.sectorCount = expandedBytes / entry.sectorSize +
                                        (expandedBytes % entry.sectorSize == 0 ? 0ULL : 1ULL);
                    entry.sparse = true;
                    plan->warnings.push_back(QString("sparse 条目 %1 已从头解析：原始 %2 字节，展开 %3 字节 %4 扇区")
                        .arg(entry.label.isEmpty() ? entry.filename : entry.label)
                        .arg(expandedBytes).arg(entry.sectorCount));
                }
            }
            if (entry.sectorCount == 0) {
                plan->warnings.push_back(QString("条目没有任何扇区：%1")
                                             .arg(entry.label.isEmpty() ? entry.filename : entry.label));
                continue;
            }
            const QString fileOffset = attribute(attrs, "file_sector_offset");
            if (!fileOffset.isEmpty() && !parseUnsigned(fileOffset, &entry.fileSectorOffset)) {
                if (error) *error = xmlInfo.fileName().toStdString() + " 中 program 的 file_sector_offset 无效";
                return false;
            }
            if (!parseUnsigned(entry.startSectorExpression, &entry.startSector)) {
                entry.startSectorResolved = false;
                plan->warnings.push_back(
                    QString("起始扇区未知（设备端解析）：%1 (%2)")
                        .arg(entry.label.isEmpty() ? entry.filename : entry.label)
                        .arg(entry.startSectorExpression));
            }

            const QFileInfo sourceInfo(entry.sourcePath);
            if (!sourceInfo.isFile()) {
                const bool superEntry = entry.label.compare("super", Qt::CaseInsensitive) == 0 ||
                    QFileInfo(entry.filename).fileName().compare("super.img", Qt::CaseInsensitive) == 0;
                QString definitionPath;
                std::string dynamicError;
                DynamicSuperPlan dynamicPlan;
                if (superEntry &&
                    DynamicSuperPlanner::discover(xmlPath, &definitionPath, &dynamicError) &&
                    DynamicSuperPlanner::create(xmlPath, definitionPath, &dynamicPlan,
                                                &dynamicError)) {
                    entry.dynamicSuper = true;
                    entry.sourcePath = definitionPath;
                    const uint64_t dynamicBytes = dynamicPlan.totalWriteBytes();
                    plan->totalSourceBytes = dynamicBytes >
                            std::numeric_limits<uint64_t>::max() - plan->totalSourceBytes
                        ? std::numeric_limits<uint64_t>::max()
                        : plan->totalSourceBytes + dynamicBytes;
                    ++plan->superEntryCount;
                    ++plan->dynamicSuperCount;
                    plan->warnings.push_back(QString("super.img 为散列，按 META 定义组合烧写：%1 个动态分区")
                        .arg(dynamicPlan.images.size()));
                    plan->entries.push_back(std::move(entry));
                    continue;
                }
                plan->warnings.push_back(
                    QString("镜像缺失：%1（来源：%2）")
                        .arg(entry.label.isEmpty() ? entry.filename : entry.label)
                        .arg(entry.filename));
                continue;
            }

            if (entry.label.compare("ocdt", Qt::CaseInsensitive) == 0) {
                QFile ocdt(entry.sourcePath);
                const std::string magic = ocdt.open(QIODevice::ReadOnly) ? ocdt.read(4).str() : std::string{};
                if (sourceInfo.size() < 68 || magic != "TDCO") {
                    plan->warnings.push_back(QString(
                        "疑似无效 OCDT 镜像：%1（应包含 TDCO 文件头，块大小至少 68 字节）")
                        .arg(sourceInfo.fileName()));
                    continue;
                }
            }

            if (entry.fileSectorOffset >
                std::numeric_limits<uint64_t>::max() / entry.sectorSize) {
                if (error) *error = "文件扇区偏移过大：" + entry.filename.toStdString();
                return false;
            }
            const uint64_t offsetBytes = entry.fileSectorOffset * entry.sectorSize;
            const uint64_t fileBytes = static_cast<uint64_t>(sourceInfo.size());
            if (offsetBytes >= fileBytes) {
                if (error) *error = "文件扇区偏移超出文件大小：" + entry.filename.toStdString();
                return false;
            }
            const uint64_t capacity = entry.sectorCount >
                    std::numeric_limits<uint64_t>::max() / entry.sectorSize
                ? std::numeric_limits<uint64_t>::max()
                : entry.sectorCount * entry.sectorSize;
            const uint64_t sourceBytes = qMin(fileBytes - offsetBytes, capacity);
            plan->totalSourceBytes = sourceBytes >
                    std::numeric_limits<uint64_t>::max() - plan->totalSourceBytes
                ? std::numeric_limits<uint64_t>::max()
                : plan->totalSourceBytes + sourceBytes;

            const std::string superProbe = entry.label.toStdString() + " " + entry.filename.toStdString();
            {
                std::string lower = superProbe;
                for (char& c : lower) c = (char)std::tolower((unsigned char)c);
                if (lower.find("super") != std::string::npos) ++plan->superEntryCount;
            }
            plan->entries.push_back(std::move(entry));
        }

        if (reader.hasError()) {
            if (error) {
                *error = "XML 解析失败：" + reader.errorString().toStdString() +
                         "（行 " + std::to_string(reader.lineNumber()) +
                         "，列 " + std::to_string(reader.columnNumber()) + "）";
            }
            return false;
        }
    }

    if (plan->entries.empty()) {
        if (error) *error = "所选 XML 未找到任何在 rawprogram 中需要烧写的条目";
        return false;
    }
    return true;
}

} // namespace swt::edl
