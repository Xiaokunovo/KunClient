#include "edl/RawProgramWriter.h"

#include "edl/compatfs.h"

#include <fstream>
#include <sstream>

namespace swt::edl {
namespace {

QString xmlEscape(const QString& value)
{
    std::string s = value.toStdString();
    std::string out;
    out.reserve(s.size() + 16);
    for (char c : s) {
        switch (c) {
        case '&': out += "&amp;"; break;
        case '<': out += "&lt;"; break;
        case '>': out += "&gt;"; break;
        case '"': out += "&quot;"; break;
        case '\'': out += "&apos;"; break;
        default: out += c; break;
        }
    }
    return QString(out);
}

} // namespace

bool RawProgramWriter::writeBackup(const QString& outputDirectory,
                                   const std::vector<PartitionInfo>& partitions,
                                   const QStringList& imageNames,
                                   uint32_t sectorSize,
                                   QStringList* generatedPaths,
                                   std::string* error)
{
    if (generatedPaths) generatedPaths->clear();
    if (partitions.empty() || partitions.size() != imageNames.size() || sectorSize == 0) {
        if (error) *error = "生成 rawprogram XML 的参数错误";
        return false;
    }

    namespace fs = std::filesystem;
    if (!fs::exists(outputDirectory.toStdString())) {
        if (error) *error = "XML 输出目录不存在：" + outputDirectory.toStdString();
        return false;
    }

    std::unordered_map<uint32_t, std::vector<size_t>> entriesByLun;
    for (size_t index = 0; index < partitions.size(); ++index) {
        entriesByLun[partitions[index].lun].push_back(index);
    }

    for (const auto& [lun, indexes] : entriesByLun) {
        QString path;
        {
            std::ostringstream oss;
            oss << outputDirectory.toStdString() << "/rawprogram" << lun << ".xml";
            path = QString(oss.str());
        }

        std::ofstream output;
        output.open(path.toStdString(), std::ios::trunc);
        if (!output) {
            if (error) *error = "创建 XML 文件失败：" + path.toStdString();
            return false;
        }

        std::ostringstream xml;
        xml << "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n";
        xml << "<data>\n";

        for (size_t index : indexes) {
            const PartitionInfo& partition = partitions[index];
            const uint64_t byteCount = partition.sectorCount() * static_cast<uint64_t>(sectorSize);
            const uint64_t startByte = partition.firstLba * static_cast<uint64_t>(sectorSize);
            char startHex[32];
            std::snprintf(startHex, sizeof(startHex), "0x%llx", (unsigned long long)startByte);

            xml << "<program "
                << "SECTOR_SIZE_IN_BYTES=\"" << sectorSize << "\" "
                << "file_sector_offset=\"0\" "
                << "filename=\"" << xmlEscape(imageNames[index]).toStdString() << "\" "
                << "label=\"" << xmlEscape(partition.name).toStdString() << "\" "
                << "num_partition_sectors=\"" << partition.sectorCount() << "\" "
                << "physical_partition_number=\"" << partition.lun << "\" "
                << "size_in_KB=\"" << (byteCount / 1024ULL) << "\" "
                << "sparse=\"false\" "
                << "start_byte_hex=\"" << startHex << "\" "
                << "start_sector=\"" << partition.firstLba << "\" />\n";
        }
        xml << "</data>\n";

        output << xml.str();
        output.close();
        if (!output) {
            if (error) *error = "写入 XML 文件失败：" + path.toStdString();
            return false;
        }
        if (generatedPaths) generatedPaths->push_back(path);
    }
    return true;
}

} // namespace swt::edl
