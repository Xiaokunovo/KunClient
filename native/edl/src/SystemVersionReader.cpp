#include "edl/SystemVersionReader.h"

#include "edl/compatfs.h"
#include "edl/qtcompat.h"

#include <algorithm>
#include <cstring>
#include <limits>

namespace swt::edl {
namespace {

// ─── 小工具 ────────────────────────────────────────────────────────────────

template <typename T>
bool le(const std::vector<uint8_t>& data, size_t at, T* value)
{
    if (!value || at + sizeof(T) > data.size()) return false;
    T raw{};
    std::memcpy(&raw, data.data() + at, sizeof(T));
    *value = qFromLittleEndian(raw);
    return true;
}

QString fixedText(const std::vector<uint8_t>& data, size_t at, size_t count)
{
    if (at >= data.size() || count == 0 || at + count > data.size()) return {};
    size_t end = at + count, zero = end;
    for (size_t i = at; i < end; ++i) { if (data[i] == 0) { zero = i; break; } }
    std::string text(data.begin() + at, data.begin() + zero);
    for (char& c : text) {
        if ((unsigned char)c < 0x20 || (unsigned char)c > 0x7e) c = '?';
    }
    // trim
    size_t b = text.find_first_not_of(" \t\r\n");
    if (b == std::string::npos) return {};
    size_t e = text.find_last_not_of(" \t\r\n");
    return QString(text.substr(b, e - b + 1));
}

bool utf8Compare(const std::vector<uint8_t>& data, size_t at, size_t size, const char* s)
{
    if (at >= data.size() || at + size > data.size()) return false;
    size_t n = std::strlen(s);
    if (n != size) return false;
    for (size_t i = 0; i < n; ++i)
        if ((unsigned char)data[at + i] != (unsigned char)s[i]) return false;
    return true;
}

void appendBytes(std::vector<uint8_t>& out, const std::vector<uint8_t>& data, size_t offset, size_t size)
{
    out.insert(out.end(), data.begin() + offset, data.begin() + offset + size);
}

// ─── Reader ────────────────────────────────────────────────────────────────

class Reader {
public:
    Reader(PartitionByteReader callback, uint64_t size)
        : m_callback(std::move(callback)), m_size(size) {}

    std::vector<uint8_t> read(uint64_t offset, uint32_t length)
    {
        if (!m_callback || length == 0 || offset > m_size || length > m_size - offset) return {};
        std::string error;
        std::vector<uint8_t> bytes = m_callback(offset, length, &error);
        if (bytes.size() != length) {
            if (!error.empty()) m_error = QString(error);
            return {};
        }
        return bytes;
    }
    uint64_t size() const { return m_size; }
    QString error() const { return m_error; }
private:
    PartitionByteReader m_callback;
    uint64_t m_size = 0;
    QString m_error;
};

// ─── Ext4 读取器 ───────────────────────────────────────────────────────────

class Ext4Reader {
public:
    explicit Ext4Reader(Reader& reader) : m_reader(reader)
    {
        const std::vector<uint8_t> sb = m_reader.read(1024, 256);
        uint16_t magic = 0; uint32_t logBlock = 0, incompat = 0; uint16_t inodeSize = 0;
        if (!le(sb, 56, &magic) || magic != 0xef53 || !le(sb, 24, &logBlock) || logBlock > 6 ||
            !le(sb, 40, &m_inodesPerGroup) || !le(sb, 88, &inodeSize) ||
            !le(sb, 96, &incompat)) return;
        m_blockSize = 1024U << logBlock;
        m_inodeSize = inodeSize ? inodeSize : 128;
        m_extents = (incompat & 0x40U) != 0;
        m_64bit = (incompat & 0x80U) != 0;
        uint16_t descSize = 0;
        if (m_64bit) le(sb, 254, &descSize);
        m_descSize = qMax<uint32_t>(32, descSize);
        m_valid = m_inodesPerGroup > 0 && m_inodeSize >= 128;
    }
    bool valid() const { return m_valid; }
    std::vector<uint8_t> file(const QString& path)
    {
        uint32_t inode = 2;
        for (const QString& part : path.split('/')) {
            const std::vector<uint8_t> directory = inodeData(inode);
            if (directory.empty()) return {};
            inode = findEntry(directory, part);
            if (!inode) return {};
        }
        return inodeData(inode);
    }
private:
    std::vector<uint8_t> inodeBytes(uint32_t number)
    {
        if (!number) return {};
        const uint32_t group = (number - 1) / m_inodesPerGroup;
        const uint32_t index = (number - 1) % m_inodesPerGroup;
        const uint64_t descAt = (m_blockSize == 1024 ? 2ULL * m_blockSize : m_blockSize) +
                                static_cast<uint64_t>(group) * m_descSize;
        const std::vector<uint8_t> desc = m_reader.read(descAt, m_descSize);
        uint32_t tableLo = 0, tableHi = 0;
        if (!le(desc, 8, &tableLo)) return {};
        if (m_64bit && m_descSize >= 64) le(desc, 40, &tableHi);
        const uint64_t table = tableLo | (static_cast<uint64_t>(tableHi) << 32);
        return m_reader.read(table * m_blockSize + static_cast<uint64_t>(index) * m_inodeSize,
                             m_inodeSize);
    }
    std::vector<uint8_t> inodeData(uint32_t number)
    {
        const std::vector<uint8_t> inode = inodeBytes(number);
        uint32_t lo = 0, hi = 0, flags = 0;
        if (!le(inode, 4, &lo) || !le(inode, 108, &hi) || !le(inode, 32, &flags)) return {};
        const uint64_t size = lo | (static_cast<uint64_t>(hi) << 32);
        if (size > 64ULL * 1024ULL * 1024ULL) return {};
        if (size == 0) return {0};
        // direct blocks: 12 × 4B at offset 40
        std::vector<uint8_t> out;
        out.reserve(static_cast<size_t>(size));
        if (m_extents && (flags & 0x80000U)) {
            // inline extent tree
            std::vector<uint8_t> ext;
            ext.reserve(60);
            appendBytes(ext, inode, 40, 60);
            return extentData(ext, size);
        }
        for (int index = 0; index < 12 && out.size() < size; ++index) {
            uint32_t block = 0;
            if (!le(inode, 40 + index * 4, &block) || !block) break;
            const uint32_t count = static_cast<uint32_t>(std::min<uint64_t>(m_blockSize, size - out.size()));
            const std::vector<uint8_t> data = m_reader.read(static_cast<uint64_t>(block) * m_blockSize, count);
            if (data.size() != count) return {};
            out.insert(out.end(), data.begin(), data.end());
        }
        return out.size() == size ? out : std::vector<uint8_t>{};
    }
    bool appendExtentNode(const std::vector<uint8_t>& node, uint64_t maximum, std::vector<uint8_t>* out);
    std::vector<uint8_t> extentData(const std::vector<uint8_t>& root, uint64_t size);
    uint32_t findEntry(const std::vector<uint8_t>& data, const QString& name);

    Reader& m_reader;
    uint32_t m_blockSize = 0, m_inodeSize = 0, m_inodesPerGroup = 0, m_descSize = 0;
    bool m_extents = false, m_64bit = false, m_valid = false;
};

bool Ext4Reader::appendExtentNode(const std::vector<uint8_t>& node, uint64_t maximum, std::vector<uint8_t>* out)
{
    uint16_t magic = 0, entries = 0, depth = 0;
    if (!le(node, 0, &magic) || magic != 0xf30a || !le(node, 2, &entries) ||
        !le(node, 6, &depth)) return false;
    for (uint16_t index = 0; index < entries && out->size() < maximum; ++index) {
        const size_t at = 12 + index * 12;
        if (depth == 0) {
            uint16_t length = 0, startHi = 0; uint32_t startLo = 0;
            if (!le(node, at + 4, &length) || !le(node, at + 6, &startHi) ||
                !le(node, at + 8, &startLo)) return false;
            const uint64_t block = startLo | (static_cast<uint64_t>(startHi) << 32);
            const uint32_t blocks = length > 0x8000 ? length - 0x8000 : length;
            for (uint32_t b = 0; b < blocks && out->size() < maximum; ++b) {
                const uint32_t count = static_cast<uint32_t>(std::min<uint64_t>(m_blockSize, maximum - out->size()));
                const std::vector<uint8_t> data = m_reader.read((block + b) * m_blockSize, count);
                if (data.size() != count) return false;
                out->insert(out->end(), data.begin(), data.end());
            }
        } else {
            uint32_t leafLo = 0; uint16_t leafHi = 0;
            if (!le(node, at + 4, &leafLo) || !le(node, at + 8, &leafHi)) return false;
            const uint64_t leaf = leafLo | (static_cast<uint64_t>(leafHi) << 32);
            if (!appendExtentNode(m_reader.read(leaf * m_blockSize, m_blockSize), maximum, out)) return false;
        }
    }
    return true;
}

std::vector<uint8_t> Ext4Reader::extentData(const std::vector<uint8_t>& root, uint64_t size)
{
    std::vector<uint8_t> result;
    result.reserve(static_cast<size_t>(size));
    if (!appendExtentNode(root, size, &result) || result.size() != size) return {};
    return result;
}

uint32_t Ext4Reader::findEntry(const std::vector<uint8_t>& data, const QString& name)
{
    size_t pos = 0;
    while (pos + 8 <= data.size()) {
        uint32_t inode = 0; uint16_t rec = 0;
        if (!le(data, pos, &inode) || !le(data, pos + 4, &rec) || rec < 8 || pos + rec > data.size()) break;
        const uint8_t len = data[pos + 6];
        if (inode && len && pos + 8 + len <= data.size() &&
            utf8Compare(data, pos + 8, len, name.c_str())) return inode;
        pos += rec;
    }
    return 0;
}

// ─── EROFS 读取器 ──────────────────────────────────────────────────────────

class ErofsReader {
public:
    explicit ErofsReader(Reader& reader) : m_reader(reader)
    {
        const std::vector<uint8_t> sb = m_reader.read(1024, 128);
        uint32_t magic = 0;
        if (!le(sb, 0, &magic) || magic != 0xe0f5e1e2U || sb.size() < 81) return;
        m_bits = sb[12];
        if (m_bits < 9 || m_bits > 16) return;
        m_blockSize = 1U << m_bits;
        le(sb, 14, &m_root); le(sb, 40, &m_meta);
        uint32_t incompat = 0; le(sb, 80, &incompat); m_zeroPadding = (incompat & 1U) != 0;
        m_valid = true;
    }
    bool valid() const { return m_valid; }
    std::vector<uint8_t> file(const QString& path)
    {
        uint64_t nid = m_root;
        for (const QString& part : path.split('/')) {
            const std::vector<uint8_t> directory = nidData(nid);
            if (directory.empty()) return {};
            nid = findEntry(directory, part);
            if (nid == std::numeric_limits<uint64_t>::max()) return {};
        }
        return nidData(nid);
    }
private:
    struct CompactEntry {
        int type = -1;
        int clusterOffset = 0;
        int64_t physicalBlock = -1;
        uint64_t nextPackOffset = 0;
    };

    static std::pair<int, int> decodeCompactBits(int lowBits, const std::vector<uint8_t>& data,
                                                 int bitPosition)
    {
        const int byteOffset = bitPosition / 8;
        const int bitOffset = bitPosition & 7;
        uint32_t value = 0;
        for (int index = 0; index < 4 && byteOffset + index < (int)data.size(); ++index)
            value |= static_cast<uint32_t>(data[byteOffset + index]) << (index * 8);
        value >>= bitOffset;
        const uint32_t mask = lowBits == 32 ? std::numeric_limits<uint32_t>::max()
                                            : ((1U << lowBits) - 1U);
        return {static_cast<int>(value & mask),
                static_cast<int>((value >> lowBits) & 3U)};
    }

    CompactEntry compactEntry(uint64_t base, int logicalCluster, int total,
                              int clusterBits, bool compacted2Byte, bool bigCluster)
    {
        const int initial4Byte = static_cast<int>(((32ULL - base % 32ULL) / 4ULL) & 7ULL);
        int compacted2ByteCount = 0;
        if (compacted2Byte && initial4Byte < total)
            compacted2ByteCount = (total - initial4Byte) / 16 * 16;
        uint64_t position = base;
        int shift = 2;
        int adjusted = logicalCluster;
        if (adjusted >= initial4Byte) {
            position += static_cast<uint64_t>(initial4Byte) * 4ULL;
            adjusted -= initial4Byte;
            if (adjusted < compacted2ByteCount) shift = 1;
            else {
                position += static_cast<uint64_t>(compacted2ByteCount) * 2ULL;
                adjusted -= compacted2ByteCount;
            }
        }
        position += static_cast<uint64_t>(adjusted) * (1ULL << shift);
        const int count = ((1 << shift) == 4 && clusterBits <= 14) ? 2
            : ((1 << shift) == 2 && clusterBits <= 12) ? 16 : 0;
        if (!count) return {};
        const int packSize = count << shift;
        const int bytesInPack = static_cast<int>(position & (packSize - 1));
        const uint64_t packStart = position - bytesInPack;
        const int item = bytesInPack >> shift;
        const std::vector<uint8_t> pack = m_reader.read(packStart, packSize);
        if (pack.size() != (size_t)packSize) return {};
        const int lowBits = qMax(clusterBits, 12);
        const int encodedBits = (packSize - 4) * 8 / count;
        const auto [low, type] = decodeCompactBits(lowBits, pack, encodedBits * item);
        if (type == 2) return {type, 1 << clusterBits, -1, packStart + static_cast<uint64_t>(packSize)};
        int blocks = bigCluster ? 0 : 1;
        int cursor = item;
        while (cursor > 0) {
            --cursor;
            const auto [previousLow, previousType] =
                decodeCompactBits(lowBits, pack, encodedBits * cursor);
            if (previousType == 2) {
                if (bigCluster && (previousLow & 2048)) {
                    --cursor;
                    blocks += previousLow & ~2048;
                } else if (bigCluster) {
                    if (previousLow <= 1) break;
                    cursor -= previousLow - 2;
                } else {
                    cursor -= previousLow;
                }
            }
            if (!bigCluster && cursor >= 0) ++blocks;
            else if (bigCluster && previousType != 2) ++blocks;
        }
        uint32_t firstBlock = 0;
        if (!le(pack, packSize - 4, &firstBlock)) return {};
        return {type, low, static_cast<int64_t>(firstBlock) + blocks,
                packStart + static_cast<uint64_t>(packSize)};
    }

    static int lz4(const std::vector<uint8_t>& source, int sourceAt, int sourceLength,
                   std::vector<uint8_t>* target, int targetAt, int targetLength)
    {
        int s = sourceAt, d = targetAt, sEnd = sourceAt + sourceLength,
            dEnd = targetAt + targetLength;
        while (s < sEnd && d < dEnd) {
            const uint8_t token = source[s++];
            int literal = token >> 4, match = token & 15;
            if (literal == 15) while (s < sEnd) { const uint8_t v = source[s++]; literal += v; if (v != 255) break; }
            if (s + literal > sEnd || d + literal > dEnd) return d - targetAt;
            std::copy_n(source.begin() + s, literal, target->begin() + d);
            s += literal; d += literal;
            if (s + 2 > sEnd) break;
            const int distance = static_cast<uint8_t>(source[s]) |
                                 (static_cast<uint8_t>(source[s + 1]) << 8);
            s += 2;
            if (!distance || d - distance < targetAt) return -1;
            match += 4; if (match == 19) while (s < sEnd) { const uint8_t v = source[s++]; match += v; if (v != 255) break; }
            const int count = std::min(match, dEnd - d);
            for (int i = 0; i < count; ++i) (*target)[d + i] = (*target)[d - distance + i];
            d += count;
        }
        return d - targetAt;
    }

    uint64_t inodeAt(uint64_t nid) const { return static_cast<uint64_t>(m_meta) * m_blockSize + nid * 32ULL; }

    std::vector<uint8_t> nidData(uint64_t nid)
    {
        const uint64_t at = inodeAt(nid); const std::vector<uint8_t> hdr = m_reader.read(at, 64);
        uint16_t format = 0, xattrs = 0; uint32_t rawBlock = 0;
        if (!le(hdr, 0, &format) || !le(hdr, 2, &xattrs) || !le(hdr, 16, &rawBlock)) return {};
        const bool extended = (format & 1U) != 0; const int layout = (format >> 1) & 7;
        uint64_t size = 0;
        if (extended) le(hdr, 8, &size); else { uint32_t s = 0; le(hdr, 8, &s); size = s; }
        if (size > 64ULL * 1024ULL * 1024ULL) return {};
        if (!size) return {0};
        const uint32_t inodeSize = extended ? 64 : 32;
        const uint32_t xattrSize = xattrs ? 12 + (xattrs - 1) * 4 : 0;
        const uint64_t inlineAt = at + inodeSize + xattrSize;
        if (layout == 0 || layout == 4) {
            const uint32_t blockBytes = static_cast<uint32_t>(size);
            return m_reader.read(static_cast<uint64_t>(rawBlock) * m_blockSize, blockBytes);
        }
        if (layout == 2) {
            const uint32_t tail = static_cast<uint32_t>(size % m_blockSize);
            const uint64_t blockBytes = size - tail;
            std::vector<uint8_t> result;
            if (blockBytes) result = m_reader.read(static_cast<uint64_t>(rawBlock) * m_blockSize, static_cast<uint32_t>(blockBytes));
            if (tail) { auto tailData = m_reader.read(inlineAt, tail); result.insert(result.end(), tailData.begin(), tailData.end()); }
            return result.size() == size ? result : std::vector<uint8_t>{};
        }
        if (layout != 1 && layout != 3) return {};
        // Small build.prop files commonly use EROFS inline tail packing.
        const std::vector<uint8_t> map = m_reader.read(inlineAt, 8);
        uint16_t inlineSize = 0, advise = 0;
        if (!le(map, 2, &inlineSize) || !le(map, 4, &advise) || map.size() < 8 || !inlineSize) return {};
        const int clusterBits = m_bits + static_cast<uint8_t>(map[7] & 15);
        const uint64_t indexes = (inlineAt + 15ULL) & ~7ULL;
        const int totalIndexes = static_cast<int>((size + (1ULL << clusterBits) - 1) >> clusterBits);
        uint64_t inlineData = indexes + static_cast<uint64_t>(totalIndexes) * 8ULL;
        int tailType = 1;
        if (layout == 3) {
            const CompactEntry tail = compactEntry(indexes, qMax(0, totalIndexes - 1),
                                                   totalIndexes, clusterBits,
                                                   (advise & 1U) != 0,
                                                   (advise & 10U) != 0);
            if (tail.type < 0 || !tail.nextPackOffset) return {};
            inlineData = tail.nextPackOffset;
            tailType = tail.type;
        }
        const std::vector<uint8_t> compressed = m_reader.read(inlineData, inlineSize);
        std::vector<uint8_t> output(static_cast<size_t>(size), 0);
        if (tailType == 0 && compressed.size() >= output.size()) {
            return std::vector<uint8_t>(compressed.begin(), compressed.begin() + output.size());
        }
        int sourceOffset = 0;
        if (m_zeroPadding) {
            while (sourceOffset < (int)compressed.size() && compressed[sourceOffset] == 0)
                ++sourceOffset;
        }
        if (sourceOffset < (int)compressed.size() &&
            lz4(compressed, sourceOffset, (int)compressed.size() - sourceOffset,
                &output, 0, (int)output.size()) >= (int)output.size()) return output;
        if (compressed.size() >= output.size())
            return std::vector<uint8_t>(compressed.begin(), compressed.begin() + output.size());
        return {};
    }

    uint64_t findEntry(const std::vector<uint8_t>& data, const QString& name)
    {
        size_t pos = 0;
        while (pos < data.size()) {
            const size_t start = pos / m_blockSize * m_blockSize;
            const size_t end = std::min(start + static_cast<size_t>(m_blockSize), data.size());
            if (start + 12 > end) break;
            uint16_t firstName = 0;
            if (!le(data, start + 8, &firstName) || firstName < 12 || start + firstName > end) { pos = end; continue; }
            const int count = firstName / 12;
            for (int i = 0; i < count; ++i) {
                const size_t d = start + i * 12;
                uint64_t nid = 0; uint16_t nameAt = 0, nextAt = 0;
                if (!le(data, d, &nid) || !le(data, d + 8, &nameAt)) continue;
                if (i + 1 < count) { le(data, start + (i + 1) * 12 + 8, &nextAt); } else { nextAt = static_cast<uint16_t>(end - start); }
                std::vector<uint8_t> nBytes;
                nBytes.reserve(nextAt > nameAt ? nextAt - nameAt : 0);
                for (size_t k = start + nameAt; k < start + nextAt; ++k) nBytes.push_back(data[k]);
                while (!nBytes.empty() && nBytes.back() == 0) nBytes.pop_back();
                std::string nStr(nBytes.begin(), nBytes.end());
                if (name == QString(nStr)) return nid;
            }
            pos = end;
        }
        return std::numeric_limits<uint64_t>::max();
    }

    Reader& m_reader;
    uint32_t m_blockSize = 0, m_meta = 0;
    uint16_t m_root = 0;
    uint8_t m_bits = 0;
    bool m_zeroPadding = false, m_valid = false;
};

// ─── 属性解析 ──────────────────────────────────────────────────────────────

std::unordered_map<std::string, QString> parseProps(const std::vector<uint8_t>& bytes)
{
    std::unordered_map<std::string, QString> props;
    size_t pos = 0;
    while (pos <= bytes.size()) {
        size_t nl = pos;
        while (nl < bytes.size() && bytes[nl] != '\n') ++nl;
        size_t lineStart = pos, lineEnd = nl;
        // trim
        while (lineEnd > lineStart && (bytes[lineEnd - 1] == '\r' || bytes[lineEnd - 1] == ' ' || bytes[lineEnd - 1] == '\t')) --lineEnd;
        while (lineStart < lineEnd && (bytes[lineStart] == ' ' || bytes[lineStart] == '\t')) ++lineStart;
        if (lineEnd > lineStart && bytes[lineStart] != '#') {
            size_t eq = std::string::npos;
            for (size_t i = lineStart; i < lineEnd; ++i) if (bytes[i] == '=') { eq = i; break; }
            if (eq != std::string::npos && eq > lineStart) {
                std::string key(bytes.begin() + lineStart, bytes.begin() + eq);
                std::string value(bytes.begin() + eq + 1, bytes.begin() + lineEnd);
                for (char& c : key) c = (char)std::tolower((unsigned char)c);
                props.emplace(std::move(key), QString(std::string(value)));
            }
        }
        if (nl >= bytes.size()) break;
        pos = nl + 1;
    }
    return props;
}

bool dataContains(const std::vector<uint8_t>& data, const char* needle)
{
    const size_t n = std::strlen(needle);
    if (n > data.size()) return false;
    for (size_t i = 0; i + n <= data.size(); ++i) {
        bool match = true;
        for (size_t j = 0; j < n; ++j) if (data[i + j] != (uint8_t)needle[j]) { match = false; break; }
        if (match) return true;
    }
    return false;
}

std::unordered_map<std::string, QString> readProperties(Reader& reader, QString* fileSystem)
{
    const QStringList paths{"build.prop", "etc/build.prop", "system/build.prop", "system/etc/build.prop"};
    const std::vector<uint8_t> extMagic = reader.read(1080, 2);
    uint16_t em = 0;
    le(extMagic, 0, &em);
    if (em == 0xef53) {
        Ext4Reader ext4(reader);
        if (ext4.valid()) for (const QString& path : paths) {
            const std::vector<uint8_t> data = ext4.file(path);
            if (!data.empty()) { if (fileSystem) *fileSystem = "EXT4"; return parseProps(data); }
        }
    }
    const std::vector<uint8_t> eroMagic = reader.read(1024, 4);
    uint32_t erm = 0;
    le(eroMagic, 0, &erm);
    if (erm == 0xe0f5e1e2U) {
        ErofsReader erofs(reader);
        if (erofs.valid()) for (const QString& path : paths) {
            const std::vector<uint8_t> data = erofs.file(path);
            if (!data.empty()) { if (fileSystem) *fileSystem = "EROFS"; return parseProps(data); }
        }
    }
    // Vendor images sometimes store a plain property block outside a mounted FS.
    const uint64_t scanBytes = std::min<uint64_t>(reader.size(), 4ULL * 1024ULL * 1024ULL);
    for (uint64_t at = 0; at < scanBytes; at += 1024 * 1024) {
        const uint32_t len = static_cast<uint32_t>(std::min<uint64_t>(1024 * 1024, scanBytes - at));
        const std::vector<uint8_t> data = reader.read(at, len);
        if (dataContains(data, "ro.build.version.release=") || dataContains(data, "ro.product.brand=")) {
            if (fileSystem) *fileSystem = "RAW";
            return parseProps(data);
        }
    }
    return {};
}

}

QString prop(const std::unordered_map<std::string, QString>& props, std::initializer_list<const char*> keys)
{
    for (const char* key : keys) {
        auto it = props.find(QString(key).toStdString());
        if (it != props.end() && !it->second.trimmed().isEmpty()) return it->second.trimmed();
    }
    return {};
}

void fill(SystemVersionInfo* out)
{
    const auto& p = out->properties;
    out->brand = prop(p, {"ro.product.brand", "ro.product.odm.brand", "ro.product.vendor.brand"});
    out->marketName = prop(p, {"ro.vendor.oplus.market.enname", "ro.vendor.oplus.market.name", "ro.config.marketing_name"});
    out->model = prop(p, {"ro.product.model", "ro.product.odm.model", "ro.product.vendor.model"});
    out->device = prop(p, {"ro.product.device", "ro.product.odm.device", "ro.vendor.product.device.oem"});
    out->project = prop(p, {"ro.separate.soft", "ro.vendor.product.oem"});
    out->platform = prop(p, {"ro.board.platform", "ro.product.oplus.cpuinfo"});
    out->androidVersion = prop(p, {"ro.build.version.release", "ro.product.build.version.release", "ro.build.version.release_or_codename"});
    out->systemVersion = prop(p, {"ro.build.display.id.show", "ro.build.display.id", "ro.build.version.oplusrom", "ro.build.version.oplusrom.display"});
    out->otaVersion = prop(p, {"ro.build.version.ota", "ro.build.display.ota"});
    out->securityPatch = prop(p, {"ro.build.version.security_patch", "ro.vendor.build.security_patch"});
    out->region = prop(p, {"ro.vendor.oplus.regionmark", "ro.oplus.image.system_ext.area"});
    out->buildDate = prop(p, {"ro.build.date", "ro.product.build.date", "ro.system.build.date"});
    out->fingerprint = prop(p, {"ro.build.fingerprint", "ro.product.build.fingerprint", "ro.system.build.fingerprint", "ro.vendor.build.fingerprint"});
}

struct LpExtent { uint64_t sectors = 0, physicalSector = 0; uint32_t type = 0; };
struct LpPart { QString name; std::vector<LpExtent> extents; uint64_t sectors = 0; };

std::vector<LpPart> parseLp(Reader& super)
{
    const std::vector<uint8_t> geometry = super.read(4096, 4096);
    uint32_t gm = 0, maxMeta = 0;
    if (!le(geometry, 0, &gm) || gm != 0x616c4467U || !le(geometry, 40, &maxMeta) ||
        maxMeta < 128 || maxMeta > 4 * 1024 * 1024) return {};
    const std::vector<uint8_t> meta = super.read(12288, maxMeta);
    uint32_t mm = 0, header = 0;
    if (!le(meta, 0, &mm) || mm != 0x414c5030U || !le(meta, 8, &header) ||
        header < 128 || header > (uint32_t)meta.size()) return {};
    uint32_t po=0,pn=0,ps=0,eo=0,en=0,es=0;
    if (!le(meta,80,&po)||!le(meta,84,&pn)||!le(meta,88,&ps)||!le(meta,92,&eo)||!le(meta,96,&en)||!le(meta,100,&es)||ps<52||es<24) return {};
    std::vector<LpExtent> all; all.reserve(en);
    for (uint32_t i = 0; i < en; ++i) {
        const size_t at = header + eo + static_cast<size_t>(i) * es;
        LpExtent e; uint32_t source = 0;
        if (!le(meta, at, &e.sectors) || !le(meta, at + 8, &e.type) || !le(meta, at + 12, &e.physicalSector) || !le(meta, at + 20, &source)) return {};
        all.push_back(e);
    }
    std::vector<LpPart> parts;
    for (uint32_t i = 0; i < pn; ++i) {
        const size_t at = header + po + static_cast<size_t>(i) * ps;
        uint32_t first = 0, count = 0;
        if (at + 52 > meta.size() || !le(meta, at + 40, &first) || !le(meta, at + 44, &count) || first + count > (uint32_t)all.size()) return {};
        LpPart part;
        part.name = fixedText(meta, at, 36);
        for (uint32_t x = 0; x < count; ++x) {
            part.extents.push_back(all[first + x]);
            part.sectors += all[first + x].sectors;
        }
        if (part.sectors) parts.push_back(part);
    }
    return parts;
}

QString baseName(QString name)
{
    name = name.toLower();
    if (name.endsWith("_a") || name.endsWith("_b")) name = name.chop(2);
    return name;
}

} // namespace

namespace swt::edl {

bool SystemVersionReader::readPhysical(const PartitionByteReader& callback, uint64_t bytes,
                                       SystemVersionInfo* result, std::string* error)
{
    if (!result) return false;
    Reader reader(callback, bytes); QString fs;
    const auto props = readProperties(reader, &fs);
    if (props.empty()) {
        if (error) {
            std::string msg;
            if (!reader.error().isEmpty()) msg = reader.error().toStdString(); else msg = "分区数据中未识别出 build.prop";
            *error = msg;
        }
        return false;
    }
    for (const auto& [k, v] : props) if (result->properties.find(k) == result->properties.end()) result->properties.emplace(k, v);
    if (!fs.isEmpty() && std::find(result->fileSystems.begin(), result->fileSystems.end(), fs) == result->fileSystems.end())
        result->fileSystems.push_back(fs);
    fill(result); return true;
}

bool SystemVersionReader::readSuper(const PartitionByteReader& callback, uint64_t bytes,
                                    SystemVersionInfo* result, std::string* error,
                                    const std::function<void(const QString&)>& status)
{
    if (!result) return false;
    Reader super(callback, bytes);
    const auto parts = parseLp(super);
    if (parts.empty()) {
        if (error) *error = "super 动态分区元数据解析失败";
        return false;
    }
    const QStringList priority{"my_manifest", "odm", "my_product", "vendor", "product", "system_ext", "system"};
    for (const QString& wanted : priority) {
        for (const LpPart& part : parts) {
            if (baseName(part.name) != wanted) continue;
            if (status) status(QString("读取 %1 版本信息…").arg(part.name));
            const uint64_t logicalSize = part.sectors * 512ULL;
            PartitionByteReader logical = [callback, part](uint64_t offset, uint32_t length, std::string* readError) -> std::vector<uint8_t> {
                std::vector<uint8_t> out;
                out.reserve(length);
                uint64_t logicalOffset = 0, current = offset;
                uint32_t remaining = length;
                for (const LpExtent& extent : part.extents) {
                    const uint64_t extentBytes = extent.sectors * 512ULL;
                    if (current >= logicalOffset + extentBytes) { logicalOffset += extentBytes; continue; }
                    const uint64_t within = current - logicalOffset;
                    const uint32_t take = static_cast<uint32_t>(std::min<uint64_t>(remaining, extentBytes - within));
                    if (extent.type == 1) {
                        for (uint32_t i = 0; i < take; ++i) out.push_back(0);
                    } else if (extent.type == 0) {
                        std::vector<uint8_t> data = callback(extent.physicalSector * 512ULL + within, take, readError);
                        if (data.size() != take) return {};
                        out.insert(out.end(), data.begin(), data.end());
                    } else {
                        return {};
                    }
                    current += take;
                    remaining -= take;
                    logicalOffset += extentBytes;
                    if (!remaining) break;
                }
                return remaining ? std::vector<uint8_t>{} : out;
            };
            SystemVersionInfo one; std::string localError;
            if (readPhysical(logical, logicalSize, &one, &localError)) {
                for (const auto& [k, v] : one.properties) if (result->properties.find(k) == result->properties.end()) result->properties.emplace(k, v);
                for (const QString& fs : one.fileSystems) if (std::find(result->fileSystems.begin(), result->fileSystems.end(), fs) == result->fileSystems.end()) result->fileSystems.push_back(fs);
            }
        }
    }
    if (result->properties.empty()) {
        if (error) *error = "动态分区没有识别出 build.prop";
        return false;
    }
    fill(result); return true;
}

} // namespace swt::edl
