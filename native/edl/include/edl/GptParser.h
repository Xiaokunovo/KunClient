// swt::edl 可移植版 GptParser（Qt-free）
#pragma once

#include "types.h"

#include <vector>
#include <cstdint>
#include <string>

namespace swt::edl {

class GptParser final {
public:
    static bool parse(const std::vector<uint8_t>& data, uint32_t sectorSize, uint32_t lun,
                      std::vector<PartitionInfo>* partitions, std::string* error);
};

} // namespace swt::edl
