// swt::edl 可移植版 DeviceIdentity（Qt-free）
#pragma once

#include <string>
#include <vector>
#include <cstdint>

namespace swt::edl {

std::string normalizeQualcommChipName(const std::string& text);
std::string qualcommChipFromMsmId(const std::string& msmId);
std::string qualcommChipDisplayName(const std::string& chipName);
std::string detectProgrammerChip(const std::string& programmerPath,
                                 const std::vector<std::string>& pathHints = {});

} // namespace swt::edl
