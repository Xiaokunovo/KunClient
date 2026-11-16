#include "edl/DeviceIdentity.h"

#include <regex>
#include <unordered_map>
#include <algorithm>
#include <cctype>
#include <fstream>
#include <iterator>
#include <cstring>

namespace swt::edl {
namespace {

std::string chipCodeFromText(const std::string& text)
{
    static const std::regex pattern(
        R"((?:^|[^A-Za-z0-9])((?:SM|MSM|SDM|APQ)[\s_-]?[0-9]{4,5})(?=$|[^0-9]))",
        std::regex::icase);
    std::smatch match;
    if (!std::regex_search(text, match, pattern)) return {};
    std::string result = match[1].str();
    for (char& c : result) {
        if (c == '-' || c == '_' || c == ' ') c = '\0';
        else c = static_cast<char>(std::toupper(static_cast<unsigned char>(c)));
    }
    std::string out;
    out.reserve(result.size());
    for (char c : result) if (c != '\0') out += c;
    return out;
}

uint32_t normalizedMsmId(const std::string& text, bool* ok)
{
    std::string value = text;
    // trim
    const size_t first = value.find_first_not_of(" \t\r\n");
    if (first != std::string::npos) value.erase(0, first);
    const size_t last = value.find_last_not_of(" \t\r\n");
    if (last != std::string::npos) value.erase(last + 1);

    auto startsWithCi = [&](const char* prefix) {
        if (value.size() < std::strlen(prefix)) return false;
        for (size_t i = 0; prefix[i]; ++i)
            if (std::tolower(static_cast<unsigned char>(value[i])) != static_cast<unsigned char>(prefix[i]))
                return false;
        return true;
    };
    if (startsWithCi("0x")) value.erase(0, 2);

    uint64_t parsed = 0;
    try {
        parsed = std::stoull(value, nullptr, 16);
    } catch (const std::exception&) {
        if (ok) *ok = false;
        return 0;
    }
    if (ok) *ok = true;
    return static_cast<uint32_t>(parsed & 0x00ffffffULL);
}

} // namespace

std::string normalizeQualcommChipName(const std::string& text)
{
    return chipCodeFromText(text);
}

std::string qualcommChipFromMsmId(const std::string& msmId)
{
    bool ok = false;
    const uint32_t id = normalizedMsmId(msmId, &ok);
    if (!ok) return {};

    static const std::unordered_map<uint32_t, const char*> names = {
        {0x08b0e1, "SDM845"},
        {0x0a50e1, "SM8150"},
        {0x0a60e1, "SM8150"},
        {0x0c30e1, "SM8250"},
        {0x0ce0e1, "SM8250"},
        {0x1560e1, "SM8250"},
        {0x11e0e1, "SM7250"},
        {0x1430e1, "SM7250"},
        {0x12a0e1, "SM7125"},
        {0x12b0e1, "SM7125"},
        {0x1350e1, "SM8350"},
        {0x1420e1, "SM8350"},
        {0x1520e1, "SM8350"},
        {0x19e0e1, "SM8350"},
        {0x28c0e1, "SM8550"},
    };
    auto it = names.find(id);
    return it != names.end() ? std::string(it->second) : std::string{};
}

std::string qualcommChipDisplayName(const std::string& chipName)
{
    const std::string chip = normalizeQualcommChipName(chipName);
    if (chip.empty()) {
        // trim and return as-is
        size_t b = chipName.find_first_not_of(" \t\r\n");
        if (b == std::string::npos) return {};
        size_t e = chipName.find_last_not_of(" \t\r\n");
        return chipName.substr(b, e - b + 1);
    }
    static const std::unordered_map<std::string, const char*> names = {
        {"SDM845", "SDM845 (Snapdragon 845)"},
        {"SM7125", "SM7125 (Snapdragon 720G)"},
        {"SM7250", "SM7250 (Snapdragon 765G)"},
        {"SM8150", "SM8150 (Snapdragon 855)"},
        {"SM8250", "SM8250 (Snapdragon 865)"},
        {"SM8350", "SM8350 (Snapdragon 888)"},
        {"SM8450", "SM8450 (Snapdragon 8 Gen 1)"},
        {"SM8475", "SM8475 (Snapdragon 8+ Gen 1)"},
        {"SM8550", "SM8550 (Snapdragon 8 Gen 2)"},
        {"SM8650", "SM8650 (Snapdragon 8 Gen 3)"},
        {"SM8750", "SM8750 (Snapdragon 8 Elite)"},
    };
    auto it = names.find(chip);
    return it != names.end() ? std::string(it->second) : chip;
}

std::string detectProgrammerChip(const std::string& programmerPath,
                                 const std::vector<std::string>& pathHints)
{
    for (const std::string& hint : pathHints) {
        const std::string chip = chipCodeFromText(hint);
        if (!chip.empty()) return chip;
    }
    const std::string pathChip = chipCodeFromText(programmerPath);
    if (!pathChip.empty()) return pathChip;

    // 读取 ELF 前 8 MiB 做元数据扫描
    std::ifstream file(programmerPath, std::ios::binary);
    if (!file) return {};
    std::string binaryText;
    binaryText.resize(8 * 1024 * 1024);
    file.read(binaryText.data(), static_cast<std::streamsize>(binaryText.size()));
    binaryText.resize(static_cast<size_t>(file.gcount()));

    static const std::regex pattern(
        R"((?:^|[^A-Za-z0-9])((?:SM|MSM|SDM|APQ)[\s_-]?[0-9]{4,5})(?=$|[^0-9]))",
        std::regex::icase);

    std::unordered_map<std::string, int> counts;
    std::string first;
    auto it = std::sregex_iterator(binaryText.begin(), binaryText.end(), pattern);
    auto end = std::sregex_iterator();
    for (; it != end; ++it) {
        std::string chip = (*it)[1].str();
        for (char& c : chip) {
            if (c == '-' || c == '_' || c == ' ') c = '\0';
            else c = static_cast<char>(std::toupper(static_cast<unsigned char>(c)));
        }
        std::string normalized;
        normalized.reserve(chip.size());
        for (char c : chip) if (c != '\0') normalized += c;
        if (normalized.empty()) continue;
        if (first.empty()) first = normalized;
        ++counts[normalized];
    }
    std::string best = first;
    int bestCount = counts.empty() ? 0 : counts[best];
    for (const auto& kv : counts) {
        if (kv.second > bestCount) { best = kv.first; bestCount = kv.second; }
    }
    return best;
}

} // namespace swt::edl
