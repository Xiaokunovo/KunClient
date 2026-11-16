// swt::edl 可移植版 SparseImage（Qt-free）
#pragma once

#include "types.h"

#include <vector>
#include <string>
#include <cstdint>

namespace swt::edl {

class QFile;

enum class SparseExtentType {
    Raw,
    Fill,
    Skip
};

struct SparseExtent {
    SparseExtentType type = SparseExtentType::Skip;
    uint64_t outputBlock = 0;
    uint64_t blockCount = 0;
    uint64_t fileOffset = 0;
    uint32_t fillValue = 0;
};

struct SparseImageInfo {
    uint32_t blockSize = 0;
    uint64_t totalBlocks = 0;
    std::vector<SparseExtent> extents;

    [[nodiscard]] uint64_t expandedSize() const { return totalBlocks * blockSize; }
};

class SparseImage final {
public:
    static constexpr uint32_t Magic = 0xED26FF3A;

    static bool hasSparseMagic(QFile& file);
    static bool inspect(QFile& file, SparseImageInfo* info, std::string* error);
};

} // namespace swt::edl
