// swt::edl 可移植版 DynamicSuper（Qt-free）
#pragma once

#include "types.h"
#include "qtcompat.h"

#include <vector>
#include <cstdint>
#include <string>

namespace swt::edl {

struct DynamicSuperExtent {
    uint64_t logicalOffset = 0;
    uint64_t physicalOffset = 0;
    uint64_t byteCount = 0;
};

struct DynamicSuperImage {
    QString partitionName;
    QString sourcePath;
    uint64_t expandedSize = 0;
    uint64_t allocatedSize = 0;
    bool sparse = false;
    std::vector<DynamicSuperExtent> extents;
};

struct DynamicSuperPlan {
    QString definitionPath;
    QString metadataPath;
    QString metadataFilename;
    std::vector<uint8_t> metadataImage;
    uint64_t blockDeviceSize = 0;
    uint32_t metadataSlotCount = 0;
    uint16_t metadataMajorVersion = 0;
    uint16_t metadataMinorVersion = 0;
    std::vector<DynamicSuperImage> images;

    [[nodiscard]] uint64_t totalWriteBytes() const;
};

class DynamicSuperPlanner final {
public:
    static bool discover(const QString& programXmlPath, QString* definitionPath,
                         std::string* error);
    static bool create(const QString& programXmlPath, const QString& definitionPath,
                       DynamicSuperPlan* plan, std::string* error);
};

} // namespace swt::edl
