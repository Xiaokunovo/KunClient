#include "edl/GptParser.h"

#include <algorithm>
#include <cstring>

namespace swt::edl {
namespace {

uint32_t u32(const std::vector<uint8_t>& data, size_t offset)
{
    return static_cast<uint32_t>(data[offset])
        | (static_cast<uint32_t>(data[offset + 1]) << 8)
        | (static_cast<uint32_t>(data[offset + 2]) << 16)
        | (static_cast<uint32_t>(data[offset + 3]) << 24);
}

uint64_t u64(const std::vector<uint8_t>& data, size_t offset)
{
    return static_cast<uint64_t>(data[offset])
        | (static_cast<uint64_t>(data[offset + 1]) << 8)
        | (static_cast<uint64_t>(data[offset + 2]) << 16)
        | (static_cast<uint64_t>(data[offset + 3]) << 24)
        | (static_cast<uint64_t>(data[offset + 4]) << 32)
        | (static_cast<uint64_t>(data[offset + 5]) << 40)
        | (static_cast<uint64_t>(data[offset + 6]) << 48)
        | (static_cast<uint64_t>(data[offset + 7]) << 56);
}

bool allZero(const std::vector<uint8_t>& data, size_t offset, size_t size)
{
    for (size_t i = 0; i < size; ++i)
        if (data[offset + i] != 0) return false;
    return true;
}

void gptGuid(const std::vector<uint8_t>& data, size_t offset, std::string& out)
{
    if (out.size() < 36) out.resize(36);
    auto hex = [](uint8_t b) -> char { return b < 10 ? char('0' + b) : char('A' + b - 10); };
    // RFC 4122 字节序：前 4/2/2 字节反转；与 Qt QUuid::fromRfc4122 一致（大写、无花括号）
    uint8_t b[16];
    std::memcpy(b, data.data() + offset, 16);
    std::swap(b[0], b[3]); std::swap(b[1], b[2]);
    std::swap(b[4], b[5]);
    std::swap(b[6], b[7]);
    std::string s;
    s.reserve(36);
    for (size_t i = 0; i < 16; ++i) {
        if (i == 4 || i == 6 || i == 8 || i == 10) s += '-';
        s += hex(b[i] >> 4);
        s += hex(b[i] & 0x0F);
    }
    out = s;
}

std::string utf16Name(const std::vector<uint8_t>& data, size_t offset, size_t size)
{
    std::string name;
    name.reserve(size / 2);
    for (size_t i = 0; i + 1 < size; i += 2) {
        uint16_t value = static_cast<uint16_t>(data[offset + i])
                       | (static_cast<uint16_t>(data[offset + i + 1]) << 8);
        if (value == 0) break;
        if (value < 0x80) name += static_cast<char>(value);
        else if (value < 0x800) {
            name += static_cast<char>(0xC0 | (value >> 6));
            name += static_cast<char>(0x80 | (value & 0x3F));
        } else {
            name += static_cast<char>(0xE0 | (value >> 12));
            name += static_cast<char>(0x80 | ((value >> 6) & 0x3F));
            name += static_cast<char>(0x80 | (value & 0x3F));
        }
    }
    // trim
    size_t b = name.find_first_not_of(" \t\r\n");
    if (b == std::string::npos) return {};
    size_t e = name.find_last_not_of(" \t\r\n");
    return name.substr(b, e - b + 1);
}

} // namespace

bool GptParser::parse(const std::vector<uint8_t>& data, uint32_t sectorSize, uint32_t lun,
                      std::vector<PartitionInfo>* partitions, std::string* error)
{
    if (!partitions || sectorSize < 512 || data.size() < static_cast<size_t>(sectorSize) * 2) {
        if (error) *error = "GPT 数据过小或不完整";
        return false;
    }

    const size_t header = sectorSize;
    static const char marker[8] = {'E','F','I',' ','P','A','R','T'};
    if (std::memcmp(data.data() + header, marker, 8) != 0) {
        if (error) *error = "未找到 GPT 头签名";
        return false;
    }

    const uint32_t headerSize = u32(data, header + 12);
    const uint64_t entryLba = u64(data, header + 72);
    const uint32_t entryCount = u32(data, header + 80);
    const uint32_t entrySize = u32(data, header + 84);
    if (headerSize < 92 || headerSize > sectorSize || entrySize < 128 || entrySize > 4096 ||
        entryCount == 0 || entryCount > 4096) {
        if (error) *error = "GPT 头字段异常";
        return false;
    }

    const uint64_t tableOffset = entryLba * sectorSize;
    const uint64_t tableBytes = static_cast<uint64_t>(entryCount) * entrySize;
    if (tableOffset > data.size() || tableBytes > static_cast<uint64_t>(data.size()) - tableOffset) {
        if (error) *error = "GPT 分区表超出可读取范围";
        return false;
    }

    partitions->clear();
    for (uint32_t index = 0; index < entryCount; ++index) {
        const size_t offset = static_cast<size_t>(tableOffset + static_cast<uint64_t>(index) * entrySize);
        if (allZero(data, offset, 16)) continue;   // typeGuid 全 0 = 空 项

        PartitionInfo partition;
        gptGuid(data, offset, partition.typeGuid);
        gptGuid(data, offset + 16, partition.uniqueGuid);
        partition.firstLba = u64(data, offset + 32);
        partition.lastLba = u64(data, offset + 40);
        partition.attributes = u64(data, offset + 48);
        partition.name = utf16Name(data, offset + 56, std::min<size_t>(72, entrySize - 56));
        partition.lun = lun;
        if (partition.lastLba >= partition.firstLba) partitions->push_back(std::move(partition));
    }

    if (partitions->empty()) {
        if (error) *error = "GPT 里没有有效分区";
        return false;
    }
    return true;
}

} // namespace swt::edl
