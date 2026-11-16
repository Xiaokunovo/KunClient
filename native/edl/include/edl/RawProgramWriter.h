// swt::edl 可移植版 RawProgramWriter（Qt-free）
#pragma once

#include "types.h"
#include "qtcompat.h"

#include <vector>
#include <string>

namespace swt::edl {

class RawProgramWriter final {
public:
    static bool writeBackup(const QString& outputDirectory,
                            const std::vector<PartitionInfo>& partitions,
                            const QStringList& imageNames,
                            uint32_t sectorSize,
                            QStringList* generatedPaths,
                            std::string* error);
};

} // namespace swt::edl
