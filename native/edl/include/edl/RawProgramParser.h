// swt::edl 可移植版 RawProgramParser（Qt-free）
#pragma once

#include "types.h"
#include "qtcompat.h"

#include <vector>
#include <cstdint>
#include <string>

namespace swt::edl {

struct RawProgramEntry {
    QString xmlPath;
    QString filename;
    QString sourcePath;
    QString label;
    QString startSectorExpression;
    uint32_t lun = 0;
    uint32_t sectorSize = 0;
    uint64_t startSector = 0;
    uint64_t sectorCount = 0;
    uint64_t fileSectorOffset = 0;
    bool sparse = false;
    bool startSectorResolved = true;
    bool dynamicSuper = false;
};

struct RawProgramPlan {
    QStringList xmlPaths;
    std::vector<RawProgramEntry> entries;
    QStringList warnings;
    uint64_t totalSourceBytes = 0;
    int superEntryCount = 0;
    int dynamicSuperCount = 0;

    [[nodiscard]] bool hasSplitSuper() const
    {
        return superEntryCount > 1 || dynamicSuperCount > 0;
    }
};

class RawProgramParser final {
public:
    static bool parse(const QStringList& xmlPaths, RawProgramPlan* plan, std::string* error);
};

} // namespace swt::edl
