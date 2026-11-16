// swt::edl 可移植版 DynamicSuper（Qt-free）
#include "edl/DynamicSuper.h"

#include "edl/SparseImage.h"
#include "edl/jsonreader.h"
#include "edl/compatfs.h"
#include "edl/qtcompat.h"

#include <cstring>
#include <algorithm>
#include <limits>
#include <utility>

namespace swt::edl {
namespace {

constexpr uint32_t GeometryMagic = 0x616c4467;
constexpr uint32_t MetadataMagic = 0x414c5030;
constexpr uint64_t LpSectorSize = 512;

template <typename T>
bool readLe(const std::vector<uint8_t>& bytes, size_t offset, T* value)
{
    if (!value || offset + sizeof(T) > bytes.size()) return false;
    T raw{};
    std::memcpy(&raw, bytes.data() + offset, sizeof(T));
    *value = qFromLittleEndian(raw);
    return true;
}

QString fixedString(const std::vector<uint8_t>& bytes, size_t offset, size_t length)
{
    if (offset + length > bytes.size()) return {};
    size_t end = offset + length;
    size_t zero = offset + length;
    for (size_t i = offset; i < end; ++i) { if (bytes[i] == 0) { zero = i; break; } }
    if (zero > offset + length) zero = offset + length;
    std::string s(bytes.begin() + offset, bytes.begin() + zero);
    for (char& c : s) {
        if ((unsigned char)c < 0x20 || (unsigned char)c > 0x7e) c = '?';
    }
    // trim
    size_t b = s.find_first_not_of(" \t\r\n");
    if (b == std::string::npos) return {};
    size_t e = s.find_last_not_of(" \t\r\n");
    return QString(s.substr(b, e - b + 1));
}

bool jsonUnsigned(const QJsonValue& value, uint64_t* result)
{
    bool ok = false;
    uint64_t parsed = 0;
    if (value.isString()) {
        const std::string text = value.toString().toStdString();
        QString q(text);
        uint64_t v = q.toULongLong(&ok, text.compare(0, 2, "0x") == 0 || text.compare(0, 2, "0X") == 0 ? 16 : 10);
        parsed = v;
    } else if (value.isDouble() && value.toDouble() >= 0.0) {
        parsed = static_cast<uint64_t>(value.toDouble());
        ok = static_cast<double>(parsed) == value.toDouble();
    }
    if (ok && result) *result = parsed;
    return ok;
}

QString packageRootFor(const QString& programXmlPath, const QString& definitionPath)
{
    if (!definitionPath.isEmpty()) {
        QFileInfo definition(definitionPath);
        if (definition.dir().dirName().compare("META", Qt::CaseInsensitive) == 0) {
            QDir root = definition.dir();
            root.cdUp();
            return root.absolutePath();
        }
    }
    QDir directory(QFileInfo(programXmlPath).absolutePath());
    if (directory.dirName().compare("IMAGES", Qt::CaseInsensitive) == 0 ||
        directory.dirName().compare("META", Qt::CaseInsensitive) == 0) {
        directory.cdUp();
    }
    return directory.absolutePath();
}

QString resolvePackageFile(const QString& root, const QString& definitionPath,
                           const QString& relativePath)
{
    const QString normalized = QDir::fromNativeSeparators(relativePath.trimmed());
    const QStringList candidates{
        normalized,
        QDir(root).filePath(normalized),
        QFileInfo(definitionPath).dir().filePath(normalized),
        QDir(root).filePath("IMAGES/" + QFileInfo(normalized).fileName()),
        QFileInfo(definitionPath).dir().filePath(QFileInfo(normalized).fileName())
    };
    for (const QString& candidate : candidates) {
        const QFileInfo info(candidate);
        if (info.isFile()) return info.canonicalFilePath();
    }
    return {};
}

struct LpExtent {
    uint64_t sectors = 0;
    uint32_t type = 0;
    uint64_t targetData = 0;
    uint32_t targetSource = 0;
};

struct LpPartition {
    QString name;
    uint32_t firstExtent = 0;
    uint32_t extentCount = 0;
};

struct VendorMetadata {
    uint32_t metadataMaxSize = 0;
    uint32_t metadataSlotCount = 0;
    uint32_t logicalBlockSize = 0;
    uint16_t majorVersion = 0;
    uint16_t minorVersion = 0;
    uint64_t blockDeviceSize = 0;
    std::vector<uint8_t> geometry;
    std::vector<uint8_t> metadataBlob;
    std::vector<LpExtent> extents;
    std::unordered_map<std::string, LpPartition> partitions;
};

std::vector<uint8_t> bytesMid(const std::vector<uint8_t>& bytes, size_t from, size_t len)
{
    if (from >= bytes.size()) return {};
    if (from + len > bytes.size()) len = bytes.size() - from;
    return std::vector<uint8_t>(bytes.begin() + from, bytes.begin() + from + len);
}

bool verifySha256Field(const std::vector<uint8_t>& bytes, size_t dataOffset, size_t dataSize,
                       size_t checksumOffset)
{
    if (dataOffset + dataSize > bytes.size() ||
        checksumOffset < dataOffset || checksumOffset + 32 > dataOffset + dataSize) {
        return false;
    }
    std::vector<uint8_t> checked(bytes.begin() + dataOffset, bytes.begin() + dataOffset + dataSize);
    const std::vector<uint8_t> expected(checked.begin() + (checksumOffset - dataOffset),
                                        checked.begin() + (checksumOffset - dataOffset) + 32);
    std::fill(checked.begin() + (checksumOffset - dataOffset),
              checked.begin() + (checksumOffset - dataOffset) + 32, 0);
    const std::vector<uint8_t> computed = sha256Bytes(checked.data(), checked.size());
    return computed == expected;
}

bool parseVendorMetadata(const QString& path, VendorMetadata* metadata, std::string* error)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        if (error) *error = "打开 super_meta 失败";
        return false;
    }
    const std::string blob = file.readAll().str();
    const std::vector<uint8_t> bytes(blob.begin(), blob.end());
    if (bytes.size() < 4096 + 128) {
        if (error) *error = "super_meta 文件过小";
        return false;
    }

    uint32_t geometryMagic = 0, geometrySize = 0;
    readLe(bytes, 0, &geometryMagic);
    readLe(bytes, 4, &geometrySize);
    if (geometryMagic != GeometryMagic || geometrySize < 52 || geometrySize > 4096 ||
        !verifySha256Field(bytes, 0, geometrySize, 8)) {
        if (error) *error = "super_meta geometry 校验失败";
        return false;
    }
    readLe(bytes, 40, &metadata->metadataMaxSize);
    readLe(bytes, 44, &metadata->metadataSlotCount);
    readLe(bytes, 48, &metadata->logicalBlockSize);
    if (metadata->metadataMaxSize < 128 || metadata->metadataMaxSize % 512 != 0 ||
        metadata->metadataSlotCount == 0 || metadata->metadataSlotCount > 16 ||
        metadata->logicalBlockSize == 0) {
        if (error) *error = "super_meta geometry 字段异常";
        return false;
    }

    constexpr size_t headerOffset = 4096;
    uint32_t magic = 0, headerSize = 0, tablesSize = 0;
    readLe(bytes, headerOffset, &magic);
    readLe(bytes, headerOffset + 4, &metadata->majorVersion);
    readLe(bytes, headerOffset + 6, &metadata->minorVersion);
    readLe(bytes, headerOffset + 8, &headerSize);
    readLe(bytes, headerOffset + 44, &tablesSize);
    if (magic != MetadataMagic || metadata->majorVersion != 10 ||
        (headerSize != 128 && headerSize != 256) ||
        headerOffset + headerSize + tablesSize > bytes.size() ||
        !verifySha256Field(bytes, headerOffset, headerSize, headerOffset + 12)) {
        if (error) *error = "super_meta metadata header 校验失败";
        return false;
    }
    const std::vector<uint8_t> expectedTablesHash(bytes.begin() + headerOffset + 48,
                                                  bytes.begin() + headerOffset + 80);
    const std::vector<uint8_t> tables(bytes.begin() + headerOffset + headerSize,
                                      bytes.begin() + headerOffset + headerSize + tablesSize);
    const std::vector<uint8_t> tablesHash = sha256Bytes(tables.data(), tables.size());
    if (tablesHash != expectedTablesHash) {
        if (error) *error = "super_meta tables 校验失败";
        return false;
    }

    uint32_t partitionsOffset = 0, partitionsCount = 0, partitionEntrySize = 0;
    uint32_t extentsOffset = 0, extentsCount = 0, extentEntrySize = 0;
    uint32_t blockDevicesOffset = 0, blockDevicesCount = 0, blockDeviceEntrySize = 0;
    readLe(bytes, headerOffset + 80, &partitionsOffset);
    readLe(bytes, headerOffset + 84, &partitionsCount);
    readLe(bytes, headerOffset + 88, &partitionEntrySize);
    readLe(bytes, headerOffset + 92, &extentsOffset);
    readLe(bytes, headerOffset + 96, &extentsCount);
    readLe(bytes, headerOffset + 100, &extentEntrySize);
    readLe(bytes, headerOffset + 116, &blockDevicesOffset);
    readLe(bytes, headerOffset + 120, &blockDevicesCount);
    readLe(bytes, headerOffset + 124, &blockDeviceEntrySize);
    if (partitionEntrySize < 52 || extentEntrySize < 24 || blockDeviceEntrySize < 64 ||
        blockDevicesCount != 1 ||
        static_cast<uint64_t>(partitionsOffset) + static_cast<uint64_t>(partitionsCount) * partitionEntrySize > tablesSize ||
        static_cast<uint64_t>(extentsOffset) + static_cast<uint64_t>(extentsCount) * extentEntrySize > tablesSize ||
        static_cast<uint64_t>(blockDevicesOffset) + blockDeviceEntrySize > tablesSize) {
        if (error) *error = "super_meta 表格越界";
        return false;
    }

    const size_t tablesBase = headerOffset + headerSize;
    for (uint32_t index = 0; index < partitionsCount; ++index) {
        const size_t offset = tablesBase + partitionsOffset +
                              static_cast<size_t>(index) * partitionEntrySize;
        LpPartition partition;
        partition.name = fixedString(bytes, offset, 36);
        readLe(bytes, offset + 40, &partition.firstExtent);
        readLe(bytes, offset + 44, &partition.extentCount);
        if (partition.name.isEmpty() ||
            static_cast<uint64_t>(partition.firstExtent) + partition.extentCount > extentsCount) {
            if (error) *error = "super_meta 分区条目异常";
            return false;
        }
        metadata->partitions.emplace(partition.name.toLower().toStdString(), std::move(partition));
    }
    for (uint32_t index = 0; index < extentsCount; ++index) {
        const size_t offset = tablesBase + extentsOffset +
                              static_cast<size_t>(index) * extentEntrySize;
        LpExtent extent;
        readLe(bytes, offset, &extent.sectors);
        readLe(bytes, offset + 8, &extent.type);
        readLe(bytes, offset + 12, &extent.targetData);
        readLe(bytes, offset + 20, &extent.targetSource);
        metadata->extents.push_back(extent);
    }
    const size_t blockOffset = tablesBase + blockDevicesOffset;
    readLe(bytes, blockOffset + 16, &metadata->blockDeviceSize);

    metadata->geometry = bytesMid(bytes, 0, 4096);
    metadata->metadataBlob = bytesMid(bytes, headerOffset, headerSize + tablesSize);
    return true;
}

std::vector<uint8_t> buildMetadataImage(const VendorMetadata& metadata)
{
    std::vector<uint8_t> result;
    result.reserve(4096 + metadata.geometry.size() * 2 +
                   static_cast<size_t>(metadata.metadataSlotCount) * 2 * metadata.metadataMaxSize);
    result.insert(result.end(), 4096, 0);
    result.insert(result.end(), metadata.geometry.begin(), metadata.geometry.end());
    result.insert(result.end(), metadata.geometry.begin(), metadata.geometry.end());

    std::vector<uint8_t> padded(static_cast<size_t>(metadata.metadataMaxSize), 0);
    std::memcpy(padded.data(), metadata.metadataBlob.data(),
                std::min(padded.size(), metadata.metadataBlob.size()));
    for (uint32_t index = 0; index < metadata.metadataSlotCount * 2U; ++index) {
        result.insert(result.end(), padded.begin(), padded.end());
    }
    return result;
}

} // namespace

uint64_t DynamicSuperPlan::totalWriteBytes() const
{
    uint64_t total = static_cast<uint64_t>(metadataImage.size());
    for (const DynamicSuperImage& image : images) {
        if (image.allocatedSize > std::numeric_limits<uint64_t>::max() - total) {
            return std::numeric_limits<uint64_t>::max();
        }
        total += image.allocatedSize;
    }
    return total;
}

bool DynamicSuperPlanner::discover(const QString& programXmlPath, QString* definitionPath,
                                   std::string* error)
{
    const QString root = packageRootFor(programXmlPath, {});
    QString nvId;
    {
        QFile pointer(QDir(root).filePath("IMAGES/super_meta.raw"));
        if (pointer.open(QIODevice::ReadOnly)) {
            const QString name = QString(pointer.readAll().str()).trimmed();
            const QString prefix = "super_meta.";
            const QString suffix = ".raw";
            if (name.startsWith(prefix, Qt::CaseInsensitive) &&
                name.endsWith(suffix, Qt::CaseInsensitive)) {
                nvId = name.mid(prefix.size(), name.size() - prefix.size() - suffix.size());
            }
        }
    }

    QDir metaDirectory(QDir(root).filePath("META"));
    if (!nvId.isEmpty()) {
        const QFileInfo exact(metaDirectory.filePath(QString("super_def.%1.json").arg(nvId)));
        if (exact.isFile()) {
            if (definitionPath) *definitionPath = exact.canonicalFilePath();
            return true;
        }
    }
    const QStringList definitions = metaDirectory.entryInfoList(
        QStringList{"super_def*.json"}, 0x0001, 0x01);
    if (!definitions.empty()) {
        if (definitionPath) *definitionPath = QFileInfo(definitions.front()).canonicalFilePath();
        return true;
    }
    if (error) *error = "未找到 META/super_def*.json";
    return false;
}

bool DynamicSuperPlanner::create(const QString& programXmlPath, const QString& definitionPath,
                                 DynamicSuperPlan* plan, std::string* error)
{
    if (!plan) {
        if (error) *error = "super 计划指针为空";
        return false;
    }
    *plan = {};
    QFile definition(definitionPath);
    if (!definition.open(QIODevice::ReadOnly)) {
        if (error) *error = "打开 super_def 失败";
        return false;
    }
    const QByteArray jsonBytes = definition.readAll();
    QJsonParseError jsonError;
    const QJsonDocument document = QJsonDocument::fromJson(jsonBytes, &jsonError);
    if (jsonError.error != 0 || !document.isObject()) {
        if (error) *error = "解析 super_def 失败：" + jsonError.errorString().toStdString();
        return false;
    }
    const QJsonObject rootObject = document.object();
    const QString packageRoot = packageRootFor(programXmlPath, definitionPath);
    const QJsonObject superMeta = rootObject.value("super_meta").toObject();
    const QString metadataPath = resolvePackageFile(
        packageRoot, definitionPath, superMeta.value("path").toString());
    if (metadataPath.isEmpty()) {
        if (error) *error = "super_def 指向的 super_meta 文件不存在";
        return false;
    }

    VendorMetadata vendor;
    if (!parseVendorMetadata(metadataPath, &vendor, error)) return false;

    const QJsonArray blockDevices = rootObject.value("block_devices").toArray();
    uint64_t definedBlockSize = 0;
    if (blockDevices.size() != 1 ||
        !jsonUnsigned(blockDevices.first().toObject().value("size"),
                      &definedBlockSize) || definedBlockSize == 0 ||
        vendor.blockDeviceSize != definedBlockSize) {
        if (error) *error = "super_def 与 super_meta 的块设备大小不一致";
        return false;
    }

    plan->definitionPath = QFileInfo(definitionPath).canonicalFilePath();
    plan->metadataPath = metadataPath;
    plan->metadataFilename = QFileInfo(metadataPath).fileName();
    plan->metadataImage = buildMetadataImage(vendor);
    plan->blockDeviceSize = definedBlockSize;
    plan->metadataSlotCount = vendor.metadataSlotCount;
    plan->metadataMajorVersion = vendor.majorVersion;
    plan->metadataMinorVersion = vendor.minorVersion;

    const QJsonArray partitions = rootObject.value("partitions").toArray();
    for (size_t pi = 0; pi < partitions.size(); ++pi) {
        const QJsonObject object = partitions[pi].toObject();
        if (!object.value("is_dynamic").toBool() ||
            object.value("path").toString().trimmed().isEmpty()) {
            continue;
        }
        DynamicSuperImage image;
        image.partitionName = object.value("name").toString().trimmed();
        image.sourcePath = resolvePackageFile(packageRoot, definitionPath,
                                              object.value("path").toString());
        if (image.partitionName.isEmpty() || image.sourcePath.isEmpty()) {
            if (error) *error = "动态分区信息不完整：" + image.partitionName.toStdString();
            return false;
        }

        QFile source(image.sourcePath);
        if (!source.open(QIODevice::ReadOnly)) {
            if (error) *error = "打开动态分区镜像失败：" + source.errorString().toStdString();
            return false;
        }
        image.sparse = SparseImage::hasSparseMagic(source);
        if (image.sparse) {
            SparseImageInfo sparseInfo;
            std::string sparseError;
            if (!SparseImage::inspect(source, &sparseInfo, &sparseError))
                return false;
            image.expandedSize = sparseInfo.expandedSize();
        } else {
            image.expandedSize = static_cast<uint64_t>(source.size());
        }

        const auto partitionIt = vendor.partitions.find(image.partitionName.toLower().toStdString());
        if (partitionIt == vendor.partitions.end()) {
            if (error) *error = "super_meta 缺少动态分区：" + image.partitionName.toStdString();
            return false;
        }
        const LpPartition& partition = partitionIt->second;
        uint64_t logicalOffset = 0;
        for (uint32_t index = 0; index < partition.extentCount; ++index) {
            const LpExtent& extent = vendor.extents.at(
                static_cast<size_t>(partition.firstExtent + index));
            if (extent.type != 0 || extent.targetSource != 0 ||
                extent.sectors > std::numeric_limits<uint64_t>::max() / LpSectorSize ||
                extent.targetData > std::numeric_limits<uint64_t>::max() / LpSectorSize) {
                if (error) *error = "动态分区 extent 类型异常：" + image.partitionName.toStdString();
                return false;
            }
            DynamicSuperExtent mapped;
            mapped.logicalOffset = logicalOffset;
            mapped.physicalOffset = extent.targetData * LpSectorSize;
            mapped.byteCount = extent.sectors * LpSectorSize;
            if (mapped.byteCount > plan->blockDeviceSize ||
                mapped.physicalOffset > plan->blockDeviceSize - mapped.byteCount) {
                if (error) *error = "动态分区 extent 超出 super：" + image.partitionName.toStdString();
                return false;
            }
            logicalOffset += mapped.byteCount;
            image.extents.push_back(mapped);
        }
        image.allocatedSize = logicalOffset;
        if (image.expandedSize > image.allocatedSize || image.allocatedSize == 0) {
            if (error) {
                *error = "动态分区镜像超出 extent：" + image.partitionName.toStdString() +
                         "（" + std::to_string(image.expandedSize) + " > " + std::to_string(image.allocatedSize) + "）";
            }
            return false;
        }
        plan->images.push_back(std::move(image));
    }
    if (plan->images.empty()) {
        if (error) *error = "super_def 没有可写的动态分区";
        return false;
    }
    return true;
}

} // namespace swt::edl
