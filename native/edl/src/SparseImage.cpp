#include "edl/SparseImage.h"

#include "edl/compatfs.h"
#include "edl/qtcompat.h"

#include <cstring>
#include <limits>

namespace swt::edl {
namespace {

template <typename T>
bool readLe(const std::vector<uint8_t>& bytes, size_t offset, T* value)
{
    if (!value || offset + sizeof(T) > bytes.size()) return false;
    T raw{};
    std::memcpy(&raw, bytes.data() + offset, sizeof(T));
    *value = qFromLittleEndian(raw);
    return true;
}

bool readExact(QFile& file, qint64 offset, qint64 length, std::vector<uint8_t>* bytes)
{
    if (!file.seek(offset)) return false;
    std::string blob = file.read(length).str();
    bytes->assign(blob.begin(), blob.end());
    return bytes->size() == static_cast<size_t>(length);
}

} // namespace

bool SparseImage::hasSparseMagic(QFile& file)
{
    const qint64 original = file.pos();
    std::vector<uint8_t> bytes;
    uint32_t magic = 0;
    const bool result = readExact(file, 0, 4, &bytes) && readLe(bytes, 0, &magic) && magic == Magic;
    file.seek(original);
    return result;
}

bool SparseImage::inspect(QFile& file, SparseImageInfo* info, std::string* error)
{
    if (!info || !file.isOpen()) {
        if (error) *error = "文件未打开或参数错误";
        return false;
    }
    *info = {};

    std::vector<uint8_t> header;
    if (!readExact(file, 0, 28, &header)) {
        if (error) *error = "读取 Android sparse 文件头失败";
        return false;
    }
    uint32_t magic = 0;
    uint16_t major = 0;
    uint16_t fileHeaderSize = 0;
    uint16_t chunkHeaderSize = 0;
    uint32_t blockSize = 0;
    uint32_t totalBlocks = 0;
    uint32_t totalChunks = 0;
    readLe(header, 0, &magic);
    readLe(header, 4, &major);
    readLe(header, 8, &fileHeaderSize);
    readLe(header, 10, &chunkHeaderSize);
    readLe(header, 12, &blockSize);
    readLe(header, 16, &totalBlocks);
    readLe(header, 20, &totalChunks);

    if (magic != Magic || major != 1 || fileHeaderSize < 28 || chunkHeaderSize < 12 ||
        blockSize == 0 || totalBlocks == 0) {
        if (error) *error = "Android sparse 文件头无效";
        return false;
    }

    constexpr uint16_t rawChunk = 0xCAC1;
    constexpr uint16_t fillChunk = 0xCAC2;
    constexpr uint16_t skipChunk = 0xCAC3;
    constexpr uint16_t crcChunk = 0xCAC4;
    qint64 cursor = fileHeaderSize;
    uint64_t outputBlock = 0;

    for (uint32_t index = 0; index < totalChunks; ++index) {
        std::vector<uint8_t> chunk;
        if (!readExact(file, cursor, chunkHeaderSize, &chunk)) {
            if (error) *error = "读取 sparse chunk " + std::to_string(index) + " 失败";
            return false;
        }
        uint16_t type = 0;
        uint32_t chunkBlocks = 0;
        uint32_t totalSize = 0;
        readLe(chunk, 0, &type);
        readLe(chunk, 4, &chunkBlocks);
        readLe(chunk, 8, &totalSize);
        if (totalSize < chunkHeaderSize || cursor + totalSize > static_cast<qint64>(file.size())) {
            if (error) *error = "sparse chunk " + std::to_string(index) + " 尺寸越界";
            return false;
        }

        if (type == crcChunk) {
            if (totalSize != static_cast<uint32_t>(chunkHeaderSize) + 4U) {
                if (error) *error = "sparse CRC chunk " + std::to_string(index) + " 尺寸异常";
                return false;
            }
            cursor += totalSize;
            continue;
        }
        if (chunkBlocks == 0 || outputBlock + chunkBlocks > totalBlocks) {
            if (error) *error = "sparse chunk " + std::to_string(index) + " 块数范围越界";
            return false;
        }

        SparseExtent extent;
        extent.outputBlock = outputBlock;
        extent.blockCount = chunkBlocks;
        if (type == rawChunk) {
            if (chunkBlocks > std::numeric_limits<uint64_t>::max() / blockSize ||
                totalSize != static_cast<uint64_t>(chunkHeaderSize) +
                                 static_cast<uint64_t>(chunkBlocks) * blockSize) {
                if (error) *error = "sparse RAW chunk " + std::to_string(index) + " 尺寸异常";
                return false;
            }
            extent.type = SparseExtentType::Raw;
            extent.fileOffset = static_cast<uint64_t>(cursor + chunkHeaderSize);
        } else if (type == fillChunk) {
            if (totalSize != static_cast<uint32_t>(chunkHeaderSize) + 4U) {
                if (error) *error = "sparse FILL chunk " + std::to_string(index) + " 尺寸异常";
                return false;
            }
            std::vector<uint8_t> fill;
            if (!readExact(file, cursor + chunkHeaderSize, 4, &fill) ||
                !readLe(fill, 0, &extent.fillValue)) {
                if (error) *error = "读取 sparse FILL chunk " + std::to_string(index) + " 失败";
                return false;
            }
            extent.type = SparseExtentType::Fill;
        } else if (type == skipChunk) {
            if (totalSize != chunkHeaderSize) {
                if (error) *error = "sparse DONT_CARE chunk " + std::to_string(index) + " 尺寸异常";
                return false;
            }
            extent.type = SparseExtentType::Skip;
        } else {
            if (error) *error = "未知 sparse chunk 类型：0x" + std::to_string(type);
            return false;
        }
        info->extents.push_back(extent);
        outputBlock += chunkBlocks;
        cursor += totalSize;
    }

    if (outputBlock != totalBlocks) {
        if (error) {
            *error = "sparse 块数量不匹配：" + std::to_string(outputBlock) + " / " + std::to_string(totalBlocks);
        }
        return false;
    }
    info->blockSize = blockSize;
    info->totalBlocks = totalBlocks;
    file.seek(0);
    return true;
}

} // namespace swt::edl
