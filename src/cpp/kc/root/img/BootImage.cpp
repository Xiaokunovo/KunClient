#include "kc/root/img/BootImage.h"

#include <algorithm>
#include <cstring>

// ─────────────────────────────────────────────────────────────────────────────
//  BH.cs 的 A(byte[]) / a(byte[]) / B() / D() / A(P_0,P_1,P_2,out) 移植。
//
//  ⚠️ 字节序：boot header（"ANDROID!"）字段是**小端**；AVB footer（"AVBf"）字段是
//     **大端**（avbtool footer_format ">4sIIQQQ28s"，BG.cs 用 (num<<8)|b 手工拼 BE）。
//  ⚠️ page size 固定 4096（Y700 各代都是 4 KiB 页；五代流程另有属性复核）。
//  ⚠️ v3/v4 的 payload 段按页对齐：kernel 在 4096、ramdisk 在
//     align(4096 + kernel_size, 4096)。init_boot 的 kernel_size == 0，所以
//     ramdisk 固定从 4096 起（与 BH.D 完全一致）。
// ─────────────────────────────────────────────────────────────────────────────

namespace kc::root {

namespace {

constexpr int kPageSize = 4096;
constexpr int kAvbFooterSize = 64;
constexpr int kBootHeaderMinimum = 4096;

void fail(QString* error, const QString& text)
{
    if (error) *error = text;
}

quint32 readLe32(const char* p)
{
    const auto* b = reinterpret_cast<const quint8*>(p);
    return static_cast<quint32>(b[0])
        | (static_cast<quint32>(b[1]) << 8)
        | (static_cast<quint32>(b[2]) << 16)
        | (static_cast<quint32>(b[3]) << 24);
}

void writeLe32(char* p, quint32 value)
{
    auto* b = reinterpret_cast<quint8*>(p);
    b[0] = static_cast<quint8>(value & 0xFFu);
    b[1] = static_cast<quint8>((value >> 8) & 0xFFu);
    b[2] = static_cast<quint8>((value >> 16) & 0xFFu);
    b[3] = static_cast<quint8>((value >> 24) & 0xFFu);
}

qint64 alignUp(qint64 value, qint64 alignment)
{
    return ((value + alignment - 1) / alignment) * alignment;
}

// AVB 多字节字段一律大端（network byte order），与 boot header 的小端相反。
quint32 readBe32(const char* p)
{
    const auto* b = reinterpret_cast<const quint8*>(p);
    return (static_cast<quint32>(b[0]) << 24)
        | (static_cast<quint32>(b[1]) << 16)
        | (static_cast<quint32>(b[2]) << 8)
        | static_cast<quint32>(b[3]);
}

quint64 readBe64(const char* p)
{
    const auto* b = reinterpret_cast<const quint8*>(p);
    quint64 value = 0;
    for (int i = 0; i < 8; ++i) value = (value << 8) | static_cast<quint64>(b[i]);
    return value;
}

void writeBe32(char* p, quint32 value)
{
    auto* b = reinterpret_cast<quint8*>(p);
    b[0] = static_cast<quint8>((value >> 24) & 0xFFu);
    b[1] = static_cast<quint8>((value >> 16) & 0xFFu);
    b[2] = static_cast<quint8>((value >> 8) & 0xFFu);
    b[3] = static_cast<quint8>(value & 0xFFu);
}

void writeBe64(char* p, quint64 value)
{
    auto* b = reinterpret_cast<quint8*>(p);
    for (int i = 7; i >= 0; --i) {
        b[i] = static_cast<quint8>(value & 0xFFu);
        value >>= 8;
    }
}

} // namespace

bool hasAvbFooter(const QByteArray& image)
{
    return image.size() >= kAvbFooterSize
        && std::memcmp(image.constData() + image.size() - kAvbFooterSize, "AVBf", 4) == 0;
}

bool readAvbFooter(const QByteArray& image, AvbFooter* out, QString* error)
{
    if (error) error->clear();
    if (out) *out = AvbFooter{};
    if (!hasAvbFooter(image)) {
        fail(error, QStringLiteral("启动镜像缺少 AVB footer"));
        return false;
    }

    const char* base = image.constData() + image.size() - kAvbFooterSize;
    AvbFooter footer;
    footer.present = true;
    footer.versionMajor = readBe32(base + 4);
    footer.versionMinor = readBe32(base + 8);
    footer.originalImageSize = readBe64(base + 12);
    footer.vbmetaOffset = readBe64(base + 20);
    footer.vbmetaSize = readBe64(base + 28);

    const quint64 imageSize = static_cast<quint64>(image.size());
    if (footer.originalImageSize > imageSize || footer.vbmetaOffset > imageSize
        || footer.vbmetaSize > imageSize - footer.vbmetaOffset) {
        fail(error, QStringLiteral("AVB footer 范围错误"));
        return false;
    }
    if (out) *out = footer;
    return true;
}

QByteArray extractVbmeta(const QByteArray& image, QString* error)
{
    AvbFooter footer;
    if (!readAvbFooter(image, &footer, error)) return {};
    return image.mid(static_cast<int>(footer.vbmetaOffset),
                     static_cast<int>(footer.vbmetaSize));
}

bool stripAvbFooter(const QByteArray& image, QByteArray* original, QString* error)
{
    if (original) original->clear();
    AvbFooter footer;
    if (!readAvbFooter(image, &footer, error)) return false;
    if (original) *original = image.left(static_cast<int>(footer.originalImageSize));
    return true;
}

QByteArray buildAvbFooter(quint64 originalImageSize, quint64 vbmetaOffset, quint64 vbmetaSize)
{
    QByteArray footer(kAvbFooterSize, '\0');
    std::memcpy(footer.data(), "AVBf", 4);
    writeBe32(footer.data() + 4, 1); // version_major
    writeBe32(footer.data() + 8, 0); // version_minor
    writeBe64(footer.data() + 12, originalImageSize);
    writeBe64(footer.data() + 20, vbmetaOffset);
    writeBe64(footer.data() + 28, vbmetaSize);
    return footer;
}

bool parseBootImageHeader(const QByteArray& image, BootImageInfo* out, QString* error)
{
    if (error) error->clear();
    if (out) *out = BootImageInfo{};
    if (image.size() < kBootHeaderMinimum
        || std::memcmp(image.constData(), "ANDROID!", 8) != 0) {
        fail(error, QStringLiteral("暂不支持此 boot 格式"));
        return false;
    }

    const quint32 headerVersion = readLe32(image.constData() + 40);
    if (headerVersion != 3 && headerVersion != 4) {
        fail(error, QStringLiteral("暂不支持此 boot 格式"));
        return false;
    }

    BootImageInfo info;
    info.headerVersion = headerVersion;
    info.kernelSize = readLe32(image.constData() + 8);
    info.ramdiskSize = readLe32(image.constData() + 12);
    info.signatureSize = headerVersion >= 4 ? readLe32(image.constData() + 1580) : 0;
    info.pageSize = static_cast<quint32>(kPageSize);

    // payload 越界直接拒绝：有效 image 的 kernel/ramdisk 必须完整落在镜像内。
    const qint64 kernelEnd = kPageSize
        + alignUp(static_cast<qint64>(info.kernelSize), kPageSize);
    const qint64 payloadEnd = kernelEnd + static_cast<qint64>(info.ramdiskSize);
    if (payloadEnd > static_cast<qint64>(image.size())) {
        fail(error, QStringLiteral("boot 头部尺寸越界"));
        return false;
    }

    info.valid = true;
    if (out) *out = info;
    return true;
}

QByteArray bootImageKernel(const QByteArray& image, const BootImageInfo& info)
{
    if (!info.valid || info.kernelSize == 0) return {};
    const qint64 offset = kPageSize;
    if (offset + static_cast<qint64>(info.kernelSize) > static_cast<qint64>(image.size())) {
        return {};
    }
    return image.mid(static_cast<int>(offset), static_cast<int>(info.kernelSize));
}

QByteArray bootImageRamdiskCompressed(const QByteArray& image, const BootImageInfo& info)
{
    if (!info.valid || info.ramdiskSize == 0) return {};
    const qint64 offset = kPageSize
        + alignUp(static_cast<qint64>(info.kernelSize),
                  static_cast<qint64>(info.pageSize > 0 ? info.pageSize : kPageSize));
    if (offset + static_cast<qint64>(info.ramdiskSize) > static_cast<qint64>(image.size())) {
        return {};
    }
    return image.mid(static_cast<int>(offset), static_cast<int>(info.ramdiskSize));
}

bool assembleUnsignedInitBoot(const QByteArray& originalImage, const QByteArray& rawImage,
                              QByteArray* out, QString* error)
{
    if (error) error->clear();
    if (out) out->clear();

    // BH.cs 五代路径的容量口径：rawImage（header + 压缩 ramdisk）留出 8192 余量。
    const qint64 originalSize = originalImage.size();
    const qint64 rawSize = rawImage.size();
    if (originalSize < 8192 || rawSize < kBootHeaderMinimum
        || rawSize > originalSize - 8192) {
        fail(error, QStringLiteral("五代 init_boot 修补容量或模式无效。"));
        return false;
    }
    if (std::memcmp(rawImage.constData(), "ANDROID!", 8) != 0) {
        fail(error, QStringLiteral("五代 init_boot 修补容量或模式无效。"));
        return false;
    }

    QByteArray result(static_cast<int>(originalSize), '\0');
    std::memcpy(result.data(), rawImage.constData(), static_cast<size_t>(rawSize));
    // 重写 ramdisk_size；v4 的 signature_size（1580）必须清零（BH.cs 6 参 A() 的 Array.Clear）。
    writeLe32(result.data() + 12, static_cast<quint32>(rawSize - kBootHeaderMinimum));
    if (readLe32(result.constData() + 40) >= 4) writeLe32(result.data() + 1580, 0);

    if (out) *out = result;
    return true;
}

QByteArray padToPage(const QByteArray& image, quint32 pageSize)
{
    const qint64 alignment = pageSize > 0 ? static_cast<qint64>(pageSize) : kPageSize;
    const qint64 paddedSize = alignUp(static_cast<qint64>(image.size()), alignment);
    QByteArray padded(static_cast<int>(paddedSize), '\0');
    if (!image.isEmpty()) {
        std::memcpy(padded.data(), image.constData(), static_cast<size_t>(image.size()));
    }
    return padded;
}

bool assembleAvbImage(const QByteArray& originalImage, const QByteArray& paddedImage,
                      const QByteArray& vbmeta, int pageSize, QByteArray* out,
                      QString* error)
{
    if (error) error->clear();
    if (out) out->clear();

    // 需要原镜像尾部的 footer 来继承版本字段并更新 original_image_size / vbmeta 指针。
    AvbFooter footer;
    if (!readAvbFooter(originalImage, &footer, error)) return false;

    const qint64 totalSize = originalImage.size();
    const qint64 alignment = pageSize > 0 ? pageSize : kPageSize;
    if (paddedImage.size() % alignment != 0) {
        fail(error, QStringLiteral("四代镜像页对齐无效。"));
        return false;
    }

    const qint64 capacity = totalSize - 4096;
    if (capacity < 0 || static_cast<qint64>(paddedImage.size()) + vbmeta.size() > capacity) {
        fail(error, QStringLiteral("修补后镜像超过实际分区容量"));
        return false;
    }

    QByteArray result(static_cast<int>(totalSize), '\0');
    if (!paddedImage.isEmpty()) {
        std::memcpy(result.data(), paddedImage.constData(),
                    static_cast<size_t>(paddedImage.size()));
    }
    if (!vbmeta.isEmpty()) {
        std::memcpy(result.data() + paddedImage.size(), vbmeta.constData(),
                    static_cast<size_t>(vbmeta.size()));
    }

    QByteArray footerBytes = originalImage.right(kAvbFooterSize);
    writeBe64(footerBytes.data() + 12, static_cast<quint64>(paddedImage.size()));
    writeBe64(footerBytes.data() + 20, static_cast<quint64>(paddedImage.size()));
    writeBe64(footerBytes.data() + 28, static_cast<quint64>(vbmeta.size()));
    std::memcpy(result.data() + totalSize - kAvbFooterSize, footerBytes.constData(),
                static_cast<size_t>(kAvbFooterSize));

    if (out) *out = result;
    return true;
}

} // namespace kc::root
