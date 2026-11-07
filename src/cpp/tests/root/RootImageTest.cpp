#include "kc/root/img/BootImage.h"
#include "kc/root/img/Compression.h"
#include "kc/root/img/LkmPatcher.h"
#include "kc/root/img/RamdiskCpio.h"

#include <QByteArray>
#include <QFile>
#include <QFileInfo>
#include <QString>
#include <QTemporaryDir>
#include <QVector>

#include <cstring>
#include <iostream>

// ─────────────────────────────────────────────────────────────────────────────
//  Y700 Root 镜像层单测（tests/root/*.cpp 自动进 kc-root-tests，自带 main()）。
//
//  覆盖：gzip/LZ4-legacy 编解码（含手工构造匹配块）、newc cpio 往返与非法输入、
//        boot header / AVB footer、五代 unsigned init_boot 组装、LKM 修补
//        （用随包真实 ksuinit + 五代 ko）、复验与篡改拒绝、重复修补识别。
// ─────────────────────────────────────────────────────────────────────────────

using namespace kc::root;

namespace {

constexpr int kPage = 4096;
constexpr int kInitBootSize = 8 * 1024 * 1024; ///< 与设备 init_boot 分区同量级
constexpr int kRamdiskBudget = 32 * 1024 * 1024;

const qint32 kDirMode = 0x41ED;      // 0o40755
const qint32 kFileMode = 0x81A4;     // 0o100644
const qint32 kInitMode = 33256;      // 0o100750，BH.cs 给 LKM init 的固定 mode
constexpr quint32 kSignatureSizeOffset = 1580;
constexpr quint32 kRamdiskSizeOffset = 12;
constexpr quint32 kKernelSizeOffset = 8;
constexpr quint32 kHeaderVersionOffset = 40;

int failures = 0;

void check(bool ok, const char* what)
{
    if (!ok) {
        std::cerr << "FAIL: " << what << '\n';
        ++failures;
    }
}

void checkEq(qint64 actual, qint64 expected, const char* what)
{
    if (actual != expected) {
        std::cerr << "FAIL: " << what << " (expected " << expected << ", got " << actual
                  << ")\n";
        ++failures;
    }
}

void checkContains(const QString& haystack, const char* needle, const char* what)
{
    if (!haystack.contains(QString::fromUtf8(needle))) {
        std::cerr << "FAIL: " << what << " (error text: " << haystack.toStdString() << ")\n";
        ++failures;
    }
}

quint32 readLe32(const QByteArray& data, int offset)
{
    const auto* b = reinterpret_cast<const quint8*>(data.constData() + offset);
    return static_cast<quint32>(b[0])
        | (static_cast<quint32>(b[1]) << 8)
        | (static_cast<quint32>(b[2]) << 16)
        | (static_cast<quint32>(b[3]) << 24);
}

/// AVB footer 字段是**大端**（avbtool footer_format ">4sIIQQQ28s"）。
quint64 readBe64(const QByteArray& data, int offset)
{
    const auto* b = reinterpret_cast<const quint8*>(data.constData() + offset);
    quint64 value = 0;
    for (int i = 0; i < 8; ++i) value = (value << 8) | static_cast<quint64>(b[i]);
    return value;
}

void writeLe16(QByteArray& data, int offset, quint16 value)
{
    data[offset] = static_cast<char>(value & 0xFFu);
    data[offset + 1] = static_cast<char>((value >> 8) & 0xFFu);
}

void writeLe32(QByteArray& data, int offset, quint32 value)
{
    data[offset] = static_cast<char>(value & 0xFFu);
    data[offset + 1] = static_cast<char>((value >> 8) & 0xFFu);
    data[offset + 2] = static_cast<char>((value >> 16) & 0xFFu);
    data[offset + 3] = static_cast<char>((value >> 24) & 0xFFu);
}

QByteArray patternBytes(int size, int seed)
{
    QByteArray data(size, '\0');
    for (int i = 0; i < size; ++i) data[i] = static_cast<char>((i * 31 + seed * 17) % 251);
    return data;
}

QByteArray fakeAarch64Elf(int size = 256, int seed = 1)
{
    QByteArray elf = patternBytes(size, seed);
    elf[0] = static_cast<char>(0x7F);
    elf[1] = 'E';
    elf[2] = 'L';
    elf[3] = 'F';
    elf[4] = 2; // ELFCLASS64
    elf[5] = 1; // ELFDATA2LSB
    elf[6] = 1; // EV_CURRENT
    writeLe16(elf, 16, 2);  // e_type = ET_EXEC
    writeLe16(elf, 18, 183); // e_machine = EM_AARCH64
    return elf;
}

CpioEntry makeEntry(const QString& name, const QByteArray& data, qint32 mode, qint32 ino)
{
    CpioEntry entry;
    entry.fields = QVector<qint32>(13, 0);
    entry.fields[0] = ino;
    entry.fields[1] = mode;
    entry.fields[4] = (mode & 0xF000) == 0x4000 ? 2 : 1; // nlink
    entry.fields[5] = 1700000000;                       // mtime（必须原样保留）
    entry.name = name;
    entry.data = data;
    return entry;
}

CpioEntry makeTrailer()
{
    CpioEntry entry;
    entry.fields = QVector<qint32>(13, 0);
    entry.name = QStringLiteral("TRAILER!!!");
    return entry;
}

/// 设备 init_boot 的模拟镜像：header v4 + 压缩 ramdisk + 零填充到分区长度。
QByteArray makeInitBootFromCompressed(const QByteArray& compressed, int totalSize,
                                      quint32 headerVersion = 4, quint32 kernelSize = 0,
                                      quint32 signatureSize = 0)
{
    QByteArray image(totalSize, '\0');
    std::memcpy(image.data(), "ANDROID!", 8);
    writeLe32(image, static_cast<int>(kKernelSizeOffset), kernelSize);
    writeLe32(image, static_cast<int>(kRamdiskSizeOffset),
              static_cast<quint32>(compressed.size()));
    writeLe32(image, 20, 4096); // header_size
    writeLe32(image, static_cast<int>(kHeaderVersionOffset), headerVersion);
    writeLe32(image, static_cast<int>(kSignatureSizeOffset), signatureSize);
    std::memcpy(image.data() + kPage, compressed.constData(),
                static_cast<size_t>(compressed.size()));
    return image;
}

QByteArray makeInitBoot(const QByteArray& cpio, bool gzip, int totalSize = kInitBootSize)
{
    const QByteArray compressed = gzip ? compressGzip(cpio) : compressLz4Legacy(cpio);
    return makeInitBootFromCompressed(compressed, totalSize);
}

/// 在已有 header 上换一份压缩 ramdisk，并补零到 totalSize（模拟重新组装）。
QByteArray wrapInitBoot(const QByteArray& header, const QByteArray& compressed, int totalSize)
{
    QByteArray image(totalSize, '\0');
    std::memcpy(image.data(), header.constData(), static_cast<size_t>(kPage));
    writeLe32(image, static_cast<int>(kRamdiskSizeOffset),
              static_cast<quint32>(compressed.size()));
    writeLe32(image, static_cast<int>(kSignatureSizeOffset), 0);
    std::memcpy(image.data() + kPage, compressed.constData(),
                static_cast<size_t>(compressed.size()));
    return image;
}

/// 从 init_boot 镜像里解出 cpio 条目（测试侧观察用）。
bool cpioEntriesOf(const QByteArray& image, QVector<CpioEntry>* entries, QString* error)
{
    BootImageInfo info;
    if (!parseBootImageHeader(image, &info, error)) return false;
    QByteArray cpio;
    if (!decompressRamdisk(bootImageRamdiskCompressed(image, info), &cpio, error)) return false;
    return parseNewcCpio(cpio, entries, error);
}

QByteArray makeAvbImage(const QByteArray& content, const QByteArray& vbmeta, int totalSize)
{
    QByteArray image(totalSize, '\0');
    std::memcpy(image.data(), content.constData(), static_cast<size_t>(content.size()));
    std::memcpy(image.data() + content.size(), vbmeta.constData(),
                static_cast<size_t>(vbmeta.size()));
    const QByteArray footer =
        buildAvbFooter(static_cast<quint64>(content.size()),
                       static_cast<quint64>(content.size()),
                       static_cast<quint64>(vbmeta.size()));
    std::memcpy(image.data() + totalSize - 64, footer.constData(), 64);
    return image;
}

QString resourcePath(const QString& relative)
{
    return QStringLiteral(KC_Y700_RESOURCE_DIR) + QLatin1Char('/') + relative;
}

QByteArray readResource(const QString& relative)
{
    QFile file(resourcePath(relative));
    if (!file.open(QIODevice::ReadOnly)) return {};
    return file.readAll();
}

QVector<CpioEntry> baseRamdiskEntries()
{
    QVector<CpioEntry> entries;
    entries.append(makeEntry(QStringLiteral("etc"), {}, kDirMode, 1));
    entries.append(makeEntry(QStringLiteral("etc/init.d"), {}, kDirMode, 2));
    entries.append(makeEntry(QStringLiteral("etc/init.d/fstab.qcom"),
                             QByteArray("fstab-fixture-7", 15), kFileMode, 3));
    entries.append(makeEntry(QStringLiteral("init"), fakeAarch64Elf(256, 7), kInitMode, 4));
    entries.append(makeTrailer());
    return entries;
}

// ── 测试 1：压缩层（gzip / LZ4 legacy）─────────────────────────────────────
void testCompression()
{
    const QByteArray payload = patternBytes(100000, 3);

    check(detectRamdiskCompression(compressGzip(payload)) == RamdiskCompression::Gzip,
          "detect gzip");
    check(detectRamdiskCompression(compressLz4Legacy(payload)) == RamdiskCompression::Lz4Legacy,
          "detect lz4 legacy");
    check(detectRamdiskCompression(QByteArray()) == RamdiskCompression::Unknown,
          "detect empty -> unknown");
    check(detectRamdiskCompression(QByteArray("plain-bytes")) == RamdiskCompression::Unknown,
          "detect plain -> unknown");

    {
        QByteArray decoded;
        QString error;
        check(decompressRamdisk(compressGzip(payload), &decoded, &error),
              "gzip roundtrip decodes");
        check(decoded == payload, "gzip roundtrip data equal");
        check(error.isEmpty(), "gzip roundtrip leaves no error");
    }
    {
        const QByteArray emptyGzip = compressGzip(QByteArray());
        QByteArray decoded;
        QString error;
        check(!emptyGzip.isEmpty(), "gzip of empty input is a valid gzip stream");
        check(decompressRamdisk(emptyGzip, &decoded, &error), "gzip empty decodes");
        check(decoded.isEmpty(), "gzip empty decodes to empty");
    }
    {
        QByteArray decoded;
        QString error;
        const QByteArray lz4 = compressLz4Legacy(payload);
        check(readLe32(lz4, 0) == 0x184C2102u, "lz4 legacy magic emitted");
        check(decompressRamdisk(lz4, &decoded, &error), "lz4 roundtrip decodes");
        check(decoded == payload, "lz4 roundtrip data equal");
    }
    {
        QByteArray decoded;
        QString error;
        const QByteArray lz4 = compressLz4Legacy(QByteArray());
        check(decompressRamdisk(lz4, &decoded, &error), "lz4 empty decodes");
        check(decoded.isEmpty(), "lz4 empty decodes to empty");
    }
    {
        // 手工构造带回溯匹配的 LZ4 块：literal "abcd" + offset=4, len=4 → "abcdabcd"。
        QByteArray frame;
        frame.append(static_cast<char>(0x02));
        frame.append(static_cast<char>(0x21));
        frame.append(static_cast<char>(0x4C));
        frame.append(static_cast<char>(0x18));
        const QByteArray block = QByteArray::fromHex("40616263 640400"); // token,4 literal,offset
        QByteArray blockLength(4, '\0');
        writeLe32(blockLength, 0, static_cast<quint32>(block.size()));
        frame.append(blockLength);
        frame.append(block);
        QByteArray decoded;
        QString error;
        check(decompressRamdisk(frame, &decoded, &error),
              "lz4 manual match block decodes");
        check(decoded == QByteArray("abcdabcd"), "lz4 manual match block output");
    }
    {
        QByteArray decoded;
        QString error;
        check(!decompressRamdisk(QByteArray("plain-bytes"), &decoded, &error),
              "unsupported ramdisk format rejected");
        checkContains(error, "暂不支持此 ramdisk 压缩格式", "unsupported format message");
    }
    {
        // magic + 块长 100，但实际只剩 3 字节 → 块越界。
        QByteArray frame;
        frame.append(static_cast<char>(0x02));
        frame.append(static_cast<char>(0x21));
        frame.append(static_cast<char>(0x4C));
        frame.append(static_cast<char>(0x18));
        frame.append(static_cast<char>(100));
        frame.append(static_cast<char>(0));
        frame.append(static_cast<char>(0));
        frame.append(static_cast<char>(0));
        frame.append("abc");
        QByteArray decoded;
        QString error;
        check(!decompressRamdisk(frame, &decoded, &error), "lz4 block overrun rejected");
        checkContains(error, "LZ4 块越界", "lz4 block overrun message");
    }
    {
        const QByteArray big = QByteArray(kRamdiskBudget + 1, '\0');
        const QByteArray gzip = compressGzip(big);
        QByteArray decoded;
        QString error;
        check(!decompressRamdisk(gzip, &decoded, &error), "gzip over budget rejected");
        checkContains(error, "gzip ramdisk 超出预算", "gzip budget message");
    }
    {
        QByteArray gzip = compressGzip(patternBytes(4096, 9));
        gzip[2] = 0; // CM 非法，必然解码失败
        QByteArray decoded;
        QString error;
        check(!decompressRamdisk(gzip, &decoded, &error), "corrupt gzip rejected");
        check(!error.isEmpty(), "corrupt gzip writes an error");
    }
}

// ── 测试 2：CPIO newc 解析/重建 ────────────────────────────────────────────
void testCpio()
{
    const QVector<CpioEntry> entries = baseRamdiskEntries();
    const QByteArray cpio = buildNewcCpio(entries);
    check(cpio.size() % 512 == 0, "cpio padded to 512");
    check(cpio.startsWith(QByteArray("070701")), "cpio magic 070701");

    QVector<CpioEntry> parsed;
    QString error;
    check(parseNewcCpio(cpio, &parsed, &error), "cpio roundtrip parses");
    checkEq(parsed.size(), entries.size(), "cpio roundtrip entry count");
    check(parsed.last().isTrailer(), "cpio roundtrip trailer last");
    if (parsed.size() == entries.size()) {
        bool namesOk = true;
        bool dataOk = true;
        bool fieldsOk = true;
        bool computedOk = true;
        for (int i = 0; i < parsed.size(); ++i) {
            namesOk = namesOk && parsed.at(i).name == entries.at(i).name;
            dataOk = dataOk && parsed.at(i).data == entries.at(i).data;
            fieldsOk = fieldsOk && parsed.at(i).fields.size() == 13
                && parsed.at(i).fields.at(0) == entries.at(i).fields.at(0)
                && parsed.at(i).fields.at(1) == entries.at(i).fields.at(1)
                && parsed.at(i).fields.at(4) == entries.at(i).fields.at(4)
                && parsed.at(i).fields.at(5) == entries.at(i).fields.at(5);
            computedOk = computedOk
                && parsed.at(i).fields.at(6) == parsed.at(i).data.size()
                && parsed.at(i).fields.at(11)
                    == parsed.at(i).name.toUtf8().size() + 1;
        }
        check(namesOk, "cpio roundtrip names");
        check(dataOk, "cpio roundtrip data (odd length included)");
        check(fieldsOk, "cpio roundtrip preserves original 13 fields");
        check(computedOk, "cpio roundtrip rewrites filesize/namesize");
    }

    // 非法路径 / 重复条目。
    {
        QVector<CpioEntry> bad;
        bad.append(makeEntry(QStringLiteral("/init"), {}, kFileMode, 1));
        bad.append(makeTrailer());
        QVector<CpioEntry> out;
        QString err;
        check(!parseNewcCpio(buildNewcCpio(bad), &out, &err),
              "absolute cpio path rejected");
        checkContains(err, "CPIO 路径或重复条目无效", "absolute path message");
    }
    {
        QVector<CpioEntry> bad;
        bad.append(makeEntry(QStringLiteral("etc/../init"), {}, kFileMode, 1));
        bad.append(makeTrailer());
        QVector<CpioEntry> out;
        QString err;
        check(!parseNewcCpio(buildNewcCpio(bad), &out, &err), "dotdot cpio path rejected");
    }
    {
        QVector<CpioEntry> dup;
        dup.append(makeEntry(QStringLiteral("dup"), {}, kFileMode, 1));
        dup.append(makeEntry(QStringLiteral("dup"), {}, kFileMode, 2));
        dup.append(makeTrailer());
        QVector<CpioEntry> out;
        QString err;
        check(!parseNewcCpio(buildNewcCpio(dup), &out, &err), "duplicate file entry rejected");
        checkContains(err, "CPIO 路径或重复条目无效", "duplicate file message");
    }
    {
        QVector<CpioEntry> dupDirs;
        dupDirs.append(makeEntry(QStringLiteral("etc"), {}, kDirMode, 1));
        dupDirs.append(makeEntry(QStringLiteral("etc"), {}, kDirMode, 2));
        dupDirs.append(makeTrailer());
        QVector<CpioEntry> out;
        QString err;
        check(parseNewcCpio(buildNewcCpio(dupDirs), &out, &err),
              "duplicate *directory* entries allowed");
    }
    {
        QVector<CpioEntry> noTrailer;
        noTrailer.append(makeEntry(QStringLiteral("init"), fakeAarch64Elf(64), kInitMode, 1));
        QVector<CpioEntry> out;
        QString err;
        check(!parseNewcCpio(buildNewcCpio(noTrailer), &out, &err),
              "missing TRAILER!!! rejected");
        checkContains(err, "CPIO 缺少结束条目", "missing trailer message");
    }
    {
        QVector<CpioEntry> out;
        QString err;
        check(!parseNewcCpio(QByteArray(), &out, &err), "empty cpio rejected");
    }
    {
        QVector<CpioEntry> out;
        QString err;
        check(!parseNewcCpio(cpio.left(50), &out, &err), "truncated cpio header rejected");
        checkContains(err, "CPIO 格式不支持", "truncated header message");
    }
    {
        QByteArray badMagic = cpio;
        std::memcpy(badMagic.data(), "070702", 6);
        QVector<CpioEntry> out;
        QString err;
        check(!parseNewcCpio(badMagic, &out, &err), "bad cpio magic rejected");
        checkContains(err, "CPIO 格式不支持", "bad magic message");
    }
    {
        QByteArray badHex = cpio;
        badHex[6 + 8 * 1 + 3] = 'z'; // mode 字段里塞非十六进制
        QVector<CpioEntry> out;
        QString err;
        check(!parseNewcCpio(badHex, &out, &err), "non-hex cpio field rejected");
    }
    {
        QByteArray badNamesize = cpio;
        std::memcpy(badNamesize.data() + 6 + 8 * 11, "00001001", 8); // 4097 > 4096
        QVector<CpioEntry> out;
        QString err;
        check(!parseNewcCpio(badNamesize, &out, &err), "namesize > 4096 rejected");
        checkContains(err, "CPIO 条目无效", "bad namesize message");
    }
    {
        // 把 init 条目的 filesize 改成远超实际数据长度 → 数据越界。
        QByteArray badSize = cpio;
        std::memcpy(badSize.data() + 6 + 8 * 6, "00001000", 8);
        QVector<CpioEntry> out;
        QString err;
        check(!parseNewcCpio(badSize, &out, &err), "oversized filesize rejected");
    }
}

// ── 测试 3：boot header / AVB footer / 组装 ────────────────────────────────
void testBootImage()
{
    const QVector<CpioEntry> entries = baseRamdiskEntries();
    const QByteArray cpio = buildNewcCpio(entries);
    const QByteArray compressed = compressLz4Legacy(cpio);
    const QByteArray initBoot = makeInitBootFromCompressed(compressed, kInitBootSize);

    BootImageInfo info;
    QString error;
    check(parseBootImageHeader(initBoot, &info, &error), "init_boot header parses");
    check(info.valid, "init_boot header valid");
    check(info.isInitBoot(), "header v4 + kernel_size 0 -> init_boot");
    checkEq(info.headerVersion, 4, "init_boot header version");
    checkEq(info.kernelSize, 0, "init_boot kernel size");
    checkEq(info.ramdiskSize, compressed.size(), "init_boot ramdisk size");
    checkEq(info.signatureSize, 0, "init_boot signature size");
    check(bootImageKernel(initBoot, info).isEmpty(), "init_boot has no kernel payload");
    check(bootImageRamdiskCompressed(initBoot, info) == compressed,
          "init_boot ramdisk payload matches");

    {
        BootImageInfo out;
        QString err;
        check(!parseBootImageHeader(QByteArray(100, '\0'), &out, &err),
              "short boot image rejected");
        checkContains(err, "暂不支持此 boot 格式", "short image message");
    }
    {
        QByteArray badMagic = initBoot;
        badMagic[0] = 'X';
        BootImageInfo out;
        QString err;
        check(!parseBootImageHeader(badMagic, &out, &err), "bad boot magic rejected");
    }
    {
        QByteArray badVersion = initBoot;
        writeLe32(badVersion, static_cast<int>(kHeaderVersionOffset), 2);
        BootImageInfo out;
        QString err;
        check(!parseBootImageHeader(badVersion, &out, &err), "header version 2 rejected");
    }
    {
        QByteArray badRamdisk = initBoot;
        writeLe32(badRamdisk, static_cast<int>(kRamdiskSizeOffset),
                  static_cast<quint32>(kInitBootSize));
        BootImageInfo out;
        QString err;
        check(!parseBootImageHeader(badRamdisk, &out, &err), "oversized ramdisk rejected");
        checkContains(err, "boot 头部尺寸越界", "oversized ramdisk message");
    }
    {
        // header v3 可以解析，但不是 init_boot。
        const QByteArray v3 = makeInitBootFromCompressed(compressed, kInitBootSize, 3);
        BootImageInfo infoV3;
        QString err;
        check(parseBootImageHeader(v3, &infoV3, &err), "header v3 parses");
        check(!infoV3.isInitBoot(), "header v3 is not init_boot");
    }
    {
        // kernel-only boot：kernel 在 4096，ramdisk_size 必须为 0 才算 BH.B 口径。
        QByteArray kernelBoot = makeInitBootFromCompressed(QByteArray(), 8192, 4, 512);
        const QByteArray kernelPayload = patternBytes(512, 11);
        std::memcpy(kernelBoot.data() + kPage, kernelPayload.constData(), 512);
        BootImageInfo kernelInfo;
        QString err;
        check(parseBootImageHeader(kernelBoot, &kernelInfo, &err), "kernel boot parses");
        checkEq(kernelInfo.kernelSize, 512, "kernel boot kernel size");
        check(!kernelInfo.isInitBoot(), "kernel boot is not init_boot");
        check(bootImageKernel(kernelBoot, kernelInfo) == kernelPayload,
              "boot kernel payload matches");
        check(bootImageRamdiskCompressed(kernelBoot, kernelInfo).isEmpty(),
              "kernel boot has no ramdisk");
    }

    // AVB footer。
    {
        const QByteArray plain(8192, '\x5A');
        check(!hasAvbFooter(plain), "plain image has no AVB footer");
        AvbFooter footer;
        QString err;
        check(!readAvbFooter(plain, &footer, &err), "missing AVB footer rejected");
        checkContains(err, "启动镜像缺少 AVB footer", "missing footer message");
        check(extractVbmeta(plain, &err).isEmpty(), "missing footer -> no vbmeta");
    }
    {
        const QByteArray content = patternBytes(4096, 5);
        const QByteArray vbmeta = patternBytes(256, 6);
        const QByteArray avbImage = makeAvbImage(content, vbmeta, 8192);
        check(hasAvbFooter(avbImage), "AVB footer detected");
        // footer 字段必须是大端：直接看原始字节（0x0102030405060708 → 01 02 .. 08）。
        {
            const QByteArray probe = buildAvbFooter(0x0102030405060708ull, 0x1112131415161718ull,
                                                    0x2122232425262728ull);
            check(probe.size() == 64, "AVB footer size is 64");
            checkEq(static_cast<qint64>(static_cast<quint8>(probe.at(12))), 0x01,
                    "AVB footer original_image_size is big-endian");
            checkEq(static_cast<qint64>(static_cast<quint8>(probe.at(19))), 0x08,
                    "AVB footer original_image_size last byte");
            checkEq(static_cast<qint64>(static_cast<quint8>(probe.at(20))), 0x11,
                    "AVB footer vbmeta_offset is big-endian");
            checkEq(static_cast<qint64>(static_cast<quint8>(probe.at(28))), 0x21,
                    "AVB footer vbmeta_size is big-endian");
        }
        AvbFooter footer;
        QString err;
        check(readAvbFooter(avbImage, &footer, &err), "AVB footer parses");
        check(footer.present, "AVB footer present flag");
        checkEq(footer.versionMajor, 1, "AVB footer major version");
        checkEq(static_cast<qint64>(footer.originalImageSize), content.size(),
                "AVB footer original_image_size");
        checkEq(static_cast<qint64>(footer.vbmetaOffset), content.size(),
                "AVB footer vbmeta_offset");
        checkEq(static_cast<qint64>(footer.vbmetaSize), vbmeta.size(),
                "AVB footer vbmeta_size");
        check(extractVbmeta(avbImage, &err) == vbmeta, "embedded vbmeta extracted");
        QByteArray original;
        check(stripAvbFooter(avbImage, &original, &err), "AVB footer stripped");
        check(original == content, "stripped image equals content");
    }

    // 五代 unsigned init_boot 组装。
    {
        const QByteArray replacement = compressLz4Legacy(buildNewcCpio(baseRamdiskEntries()));
        const QByteArray header = initBoot.left(kPage);
        QByteArray raw = header;
        writeLe32(raw, static_cast<int>(kRamdiskSizeOffset),
                  static_cast<quint32>(replacement.size())); // patchInitBoot 会写，这里也写
        raw += replacement;
        QByteArray assembled;
        QString err;
        check(assembleUnsignedInitBoot(initBoot, raw, &assembled, &err),
              "unsigned init_boot assembles");
        checkEq(assembled.size(), initBoot.size(), "unsigned init_boot keeps length");
        checkEq(readLe32(assembled, static_cast<int>(kRamdiskSizeOffset)),
                replacement.size(), "unsigned init_boot rewrites ramdisk_size");
        check(assembled.mid(kPage, replacement.size()) == replacement,
              "unsigned init_boot payload placed at 4096");
        bool tailZero = true;
        for (int i = kPage + replacement.size(); i < assembled.size(); ++i) {
            if (assembled.at(i) != '\0') {
                tailZero = false;
                break;
            }
        }
        check(tailZero, "unsigned init_boot zero-fills tail");
    }
    {
        // budget：rawImage 必须 <= original - 8192。
        const int rawSize = kInitBootSize - 8192 + 1;
        QByteArray raw(kPage, '\0');
        std::memcpy(raw.data(), "ANDROID!", 8);
        raw += QByteArray(rawSize - kPage, '\x7F');
        QByteArray assembled;
        QString err;
        check(!assembleUnsignedInitBoot(initBoot, raw, &assembled, &err),
              "unsigned init_boot over budget rejected");
        checkContains(err, "五代 init_boot 修补容量或模式无效。", "capacity message");
    }
    {
        QByteArray raw = initBoot.left(kPage) + compressLz4Legacy(QByteArray("abc"));
        QByteArray assembled;
        QString err;
        check(!assembleUnsignedInitBoot(QByteArray(4096, '\0'), raw, &assembled, &err),
              "too small original init_boot rejected");
    }

    // 四代 AVB 组装。
    {
        const QByteArray content = patternBytes(4096, 12);
        const QByteArray vbmeta = patternBytes(256, 13);
        const QByteArray original = makeAvbImage(content, vbmeta, 65536);
        const QByteArray padded = padToPage(patternBytes(5000, 14), 4096);
        checkEq(padded.size(), 8192, "padToPage rounds up");
        check(padded.left(5000) == patternBytes(5000, 14), "padToPage keeps payload");
        checkEq(padToPage(QByteArray(4096, '\0'), 4096).size(), 4096,
                "padToPage keeps aligned length");
        checkEq(padToPage(QByteArray(), 4096).size(), 0, "padToPage empty");
        checkEq(padToPage(QByteArray(), 4096).size(), 0, "padToPage empty");

        QByteArray assembled;
        QString err;
        check(assembleAvbImage(original, padded, vbmeta, 4096, &assembled, &err),
              "AVB image assembles");
        checkEq(assembled.size(), original.size(), "AVB image keeps partition length");
        check(assembled.left(8192) == padded, "AVB image padded content placed first");
        check(assembled.mid(8192, vbmeta.size()) == vbmeta, "AVB image vbmeta placed");
        checkEq(static_cast<qint64>(readBe64(assembled, assembled.size() - 64 + 12)), 8192,
                "AVB footer updated original_image_size");
        checkEq(static_cast<qint64>(readBe64(assembled, assembled.size() - 64 + 20)), 8192,
                "AVB footer updated vbmeta_offset");
        checkEq(static_cast<qint64>(readBe64(assembled, assembled.size() - 64 + 28)),
                vbmeta.size(), "AVB footer updated vbmeta_size");

        QByteArray bigVbmeta(65536, '\x11');
        QByteArray rejected;
        QString err2;
        check(!assembleAvbImage(original, padded, bigVbmeta, 4096, &rejected, &err2),
              "AVB image over capacity rejected");
        checkContains(err2, "修补后镜像超过实际分区容量", "AVB capacity message");

        QByteArray unaligned;
        QString err3;
        check(!assembleAvbImage(original, QByteArray(5001, '\0'), vbmeta, 4096, &unaligned,
                                &err3),
              "unaligned padded image rejected");
        check(!assembleAvbImage(content, padded, vbmeta, 4096, &unaligned, &err3),
              "AVB image without footer rejected");
    }
}

// ── 测试 4：LKM 修补（真实 ksuinit + 五代 ko）──────────────────────────────
void testLkmPatcher()
{
    const QString initLoaderPath = resourcePath(QStringLiteral("dynamic-root/ksuinit"));
    const QString modulePath = resourcePath(QStringLiteral("gen5-root/ksu-android16-6.12.ko"));
    const QByteArray loaderBytes = readResource(QStringLiteral("dynamic-root/ksuinit"));
    const QByteArray moduleBytes =
        readResource(QStringLiteral("gen5-root/ksu-android16-6.12.ko"));
    check(!loaderBytes.isEmpty(), "resource ksuinit readable");
    check(!moduleBytes.isEmpty(), "resource gen5 ksu ko readable");

    const QVector<CpioEntry> entries = baseRamdiskEntries();
    const QByteArray cpio = buildNewcCpio(entries);
    const QByteArray initBoot = makeInitBoot(cpio, false);

    // 未修补状态识别。
    {
        QString err;
        const bool patched = LkmPatcher::isAlreadyPatched(initBoot, {modulePath}, &err);
        check(!patched, "fresh init_boot is not patched");
        check(err.isEmpty(), "fresh init_boot check leaves no error");
    }

    // 修补 + 复验。
    QByteArray patched;
    QString error;
    check(LkmPatcher::patchUnsignedInitBoot(initBoot, initLoaderPath, modulePath, &patched,
                                            &error),
          "LKM patch of unsigned init_boot succeeds");
    if (!patched.isEmpty()) {
        checkEq(patched.size(), initBoot.size(), "patched image keeps init_boot length");
        check(patched.left(8) == QByteArray("ANDROID!"), "patched image keeps header magic");
        // 尾部必须是零填充（无 AVB footer），见下。
        check(!hasAvbFooter(patched), "patched image has no AVB footer");
        checkEq(readLe32(patched, static_cast<int>(kSignatureSizeOffset)), 0,
                "patched image clears v4 signature_size");
        check(readLe32(patched, static_cast<int>(kRamdiskSizeOffset)) > 0,
              "patched image rewrites ramdisk_size");

        QVector<CpioEntry> patchedEntries;
        QString parseError;
        check(cpioEntriesOf(patched, &patchedEntries, &parseError),
              "patched image ramdisk parses");
        if (!patchedEntries.isEmpty()) {
            QStringList names;
            for (const CpioEntry& entry : patchedEntries) names.append(entry.name);
            const QStringList expected{
                QStringLiteral("etc"), QStringLiteral("etc/init.d"),
                QStringLiteral("etc/init.d/fstab.qcom"), QStringLiteral("init.real"),
                QStringLiteral("init"), QStringLiteral("kernelsu.ko"),
                QStringLiteral("TRAILER!!!")};
            check(names == expected, "patched ramdisk entry order");

            const int realIndex = names.indexOf(QStringLiteral("init.real"));
            const int initIndex = names.indexOf(QStringLiteral("init"));
            const int koIndex = names.indexOf(QStringLiteral("kernelsu.ko"));
            check(realIndex >= 0 && patchedEntries.at(realIndex).data
                      == entries.at(3).data,
                  "init.real equals original init");
            check(initIndex >= 0 && patchedEntries.at(initIndex).data == loaderBytes,
                  "new init equals ksuinit");
            check(koIndex >= 0 && patchedEntries.at(koIndex).data == moduleBytes,
                  "kernelsu.ko equals selected module");
            check(realIndex >= 0 && patchedEntries.at(realIndex).fields.at(1) == kInitMode,
                  "init.real keeps original mode field");
        }

        QString verifyError;
        check(LkmPatcher::verifyUnsignedInitBoot(patched, initBoot, initLoaderPath, modulePath,
                                                 &verifyError),
              "patched image verifies");
        QString alreadyError;
        check(LkmPatcher::isAlreadyPatched(patched, {modulePath}, &alreadyError),
              "patched image detected as already patched");

        // 重复修补（识别已有补丁后回滚再打）。
        QByteArray repatched;
        QString repatchError;
        check(LkmPatcher::patchUnsignedInitBoot(patched, initLoaderPath, modulePath,
                                                &repatched, &repatchError),
              "re-patch over a recognized patch succeeds");
        QString repatchVerifyError;
        check(LkmPatcher::verifyUnsignedInitBoot(repatched, patched, initLoaderPath,
                                                 modulePath, &repatchVerifyError),
              "re-patched image verifies against patched source");

        // 换管理器重新 Root（KernelSU → SukiSU → 再回 KernelSU）：
        // BH 的 d() 认识本机型两个 ko，允许回滚旧补丁后换管理器重打。
        {
            const QString sukiInitPath = resourcePath(QStringLiteral("dynamic-root/sukiinit"));
            const QString sukiKoPath =
                resourcePath(QStringLiteral("gen5-root/suki-android16-6.12.ko"));
            QByteArray sukiPatched;
            QString sukiError;
            check(LkmPatcher::patchUnsignedInitBoot(initBoot, sukiInitPath, sukiKoPath,
                                                    &sukiPatched, &sukiError),
                  "patch with SukiSU loader+module succeeds");
            QByteArray switched;
            QString switchedError;
            check(LkmPatcher::patchUnsignedInitBoot(sukiPatched, initLoaderPath, modulePath,
                                                    &switched, &switchedError),
                  "cross-manager re-patch (SukiSU -> KernelSU) succeeds");
            if (!switched.isEmpty()) {
                QString switchedVerifyError;
                check(LkmPatcher::verifyUnsignedInitBoot(switched, sukiPatched, initLoaderPath,
                                                         modulePath, &switchedVerifyError),
                      "cross-manager re-patch verifies");
            }
            QString bothError;
            check(LkmPatcher::isAlreadyPatched(sukiPatched, {modulePath, sukiKoPath},
                                               &bothError),
                  "known module list with both models detects patch");
        }

        // patchInitBoot 的原始输出口径。
        LkmPatchOutput output;
        QString outputError;
        check(LkmPatcher::patchInitBoot(initBoot, initLoaderPath, modulePath, &output,
                                        &outputError),
              "patchInitBoot returns raw output");
        checkEq(output.rawImage.size(),
                output.patchedRamdiskCompressed.size() + kPage,
                "patchInitBoot rawImage = header + ramdisk");
        checkEq(readLe32(output.rawImage, static_cast<int>(kRamdiskSizeOffset)),
                output.patchedRamdiskCompressed.size(),
                "patchInitBoot rewrites header ramdisk_size");
        check(detectRamdiskCompression(output.patchedRamdiskCompressed)
                  == RamdiskCompression::Lz4Legacy,
              "patchInitBoot follows original LZ4 format");
        check(output.originalInit == entries.at(3).data,
              "patchInitBoot reports original init");
        check(output.loaderInit == loaderBytes, "patchInitBoot reports loader bytes");
        check(output.module == moduleBytes, "patchInitBoot reports module bytes");

        // 篡改：改一个「其它条目」的 data → 复验必须失败。
        {
            QVector<CpioEntry> tamperedEntries;
            QString tamperParseError;
            check(cpioEntriesOf(patched, &tamperedEntries, &tamperParseError),
                  "tamper fixture parses");
            bool changed = false;
            for (CpioEntry& entry : tamperedEntries) {
                if (entry.name == QStringLiteral("etc/init.d/fstab.qcom")) {
                    entry.data += QByteArray("!");
                    changed = true;
                }
            }
            check(changed, "tamper target entry found");
            const QByteArray tamperedCompressed = compressLz4Legacy(
                buildNewcCpio(tamperedEntries));
            const QByteArray tampered =
                wrapInitBoot(patched.left(kPage), tamperedCompressed, patched.size());
            QString tamperError;
            check(!LkmPatcher::verifyUnsignedInitBoot(tampered, initBoot, initLoaderPath,
                                                      modulePath, &tamperError),
                  "verify rejects altered other entries");
            checkContains(tamperError, "修补意外改变其他 ramdisk 条目", "altered entries message");
        }
        // 篡改：改写 init.real 数据 → 复验必须失败。
        {
            QVector<CpioEntry> tamperedEntries;
            QString tamperParseError;
            check(cpioEntriesOf(patched, &tamperedEntries, &tamperParseError),
                  "init.real tamper fixture parses");
            for (CpioEntry& entry : tamperedEntries) {
                if (entry.name == QStringLiteral("init.real")) {
                    entry.data = fakeAarch64Elf(256, 99);
                }
            }
            const QByteArray tamperedCompressed = compressLz4Legacy(
                buildNewcCpio(tamperedEntries));
            const QByteArray tampered =
                wrapInitBoot(patched.left(kPage), tamperedCompressed, patched.size());
            QString tamperError;
            check(!LkmPatcher::verifyUnsignedInitBoot(tampered, initBoot, initLoaderPath,
                                                      modulePath, &tamperError),
                  "verify rejects altered init.real");
            checkContains(tamperError, "生成镜像中的原始 init 或管理器模块不匹配",
                          "altered init.real message");
        }
        // 篡改：换掉 kernelsu.ko → 已有补丁识别失败（版本未知），verify 必须失败。
        {
            QVector<CpioEntry> tamperedEntries;
            QString tamperParseError;
            check(cpioEntriesOf(patched, &tamperedEntries, &tamperParseError),
                  "ko tamper fixture parses");
            for (CpioEntry& entry : tamperedEntries) {
                if (entry.name == QStringLiteral("kernelsu.ko")) {
                    entry.data = patternBytes(330664, 21);
                }
            }
            const QByteArray tamperedCompressed = compressLz4Legacy(
                buildNewcCpio(tamperedEntries));
            const QByteArray tampered =
                wrapInitBoot(patched.left(kPage), tamperedCompressed, patched.size());
            QString tamperError;
            check(!LkmPatcher::verifyUnsignedInitBoot(tampered, initBoot, initLoaderPath,
                                                      modulePath, &tamperError),
                  "verify rejects swapped kernelsu.ko");
            checkContains(tamperError, "五代已有 LKM 版本未知", "swapped ko message");
        }
        // 长度被改 → 必失败。
        {
            QByteArray shorter = patched;
            shorter.chop(1);
            QString lengthError;
            check(!LkmPatcher::verifyUnsignedInitBoot(shorter, initBoot, initLoaderPath,
                                                      modulePath, &lengthError),
                  "verify rejects changed image length");
            checkContains(lengthError, "生成镜像中的原始 init 或管理器模块不匹配",
                          "changed length message");
        }
        // 对未修补的原始镜像做复验 → 必失败。
        {
            QString rawVerifyError;
            check(!LkmPatcher::verifyUnsignedInitBoot(initBoot, initBoot, initLoaderPath,
                                                      modulePath, &rawVerifyError),
                  "verify rejects unpatched image");
        }
        // 已修补镜像 + 另一个已知但内容不同的 ko → 拒绝叠加。
        {
            QString unknownError;
            check(!LkmPatcher::isAlreadyPatched(
                      patched, {resourcePath(QStringLiteral("dynamic-root/ksu.ko"))},
                      &unknownError),
                  "unknown module list rejects patch detection");
            checkContains(unknownError, "五代已有 LKM 版本未知", "unknown module message");
        }
    }

    // gzip 格式的 init_boot：压缩必须跟随原格式。
    {
        const QByteArray gzipInitBoot = makeInitBoot(cpio, true);
        QByteArray gzipPatched;
        QString err;
        check(LkmPatcher::patchUnsignedInitBoot(gzipInitBoot, initLoaderPath, modulePath,
                                                &gzipPatched, &err),
              "LKM patch of gzip init_boot succeeds");
        if (!gzipPatched.isEmpty()) {
            const BootImageInfo gzipInfo = [&]() {
                BootImageInfo parsed;
                QString parseErr;
                check(parseBootImageHeader(gzipPatched, &parsed, &parseErr),
                      "gzip patched image header parses");
                return parsed;
            }();
            check(detectRamdiskCompression(bootImageRamdiskCompressed(gzipPatched, gzipInfo))
                      == RamdiskCompression::Gzip,
                  "gzip init_boot stays gzip");
            QString verifyErr;
            check(LkmPatcher::verifyUnsignedInitBoot(gzipPatched, gzipInitBoot, initLoaderPath,
                                                     modulePath, &verifyErr),
                  "gzip patched image verifies");
        }
    }

    // 真机形态：init_boot 是「header v4(带 signature_size) + ramdisk + vbmeta + footer」的整分区镜像。
    {
        QByteArray signedBoot = makeInitBoot(cpio, false);
        const quint32 ramdiskSize =
            readLe32(signedBoot, static_cast<int>(kRamdiskSizeOffset));
        const quint64 contentSize = static_cast<quint64>(
            ((kPage + static_cast<int>(ramdiskSize) + 4095) / 4096) * 4096);
        const QByteArray vbmeta = patternBytes(256, 41);
        std::memcpy(signedBoot.data() + contentSize, vbmeta.constData(),
                    static_cast<size_t>(vbmeta.size()));
        const QByteArray footer = buildAvbFooter(contentSize, contentSize,
                                                 static_cast<quint64>(vbmeta.size()));
        std::memcpy(signedBoot.data() + signedBoot.size() - 64, footer.constData(), 64);
        writeLe32(signedBoot, static_cast<int>(kSignatureSizeOffset), 4096); // v4 boot signature
        check(hasAvbFooter(signedBoot), "real-device init_boot fixture has AVB footer");
        AvbFooter parsedFooter;
        QString footerErr;
        check(readAvbFooter(signedBoot, &parsedFooter, &footerErr),
              "real-device init_boot footer parses");
        check(extractVbmeta(signedBoot, &footerErr) == vbmeta,
              "real-device init_boot vbmeta extracted");

        QByteArray out;
        QString err;
        check(LkmPatcher::patchUnsignedInitBoot(signedBoot, initLoaderPath, modulePath, &out,
                                                &err),
              "patch of AVB-signed init_boot succeeds");
        if (!out.isEmpty()) {
            checkEq(out.size(), signedBoot.size(), "patched signed init_boot keeps length");
            check(!hasAvbFooter(out), "patched signed init_boot drops AVB footer");
            checkEq(readLe32(out, static_cast<int>(kSignatureSizeOffset)), 0,
                    "patched signed init_boot clears signature_size");
            QString verifyErr;
            check(LkmPatcher::verifyUnsignedInitBoot(out, signedBoot, initLoaderPath,
                                                     modulePath, &verifyErr),
                  "patched signed init_boot verifies");
        }
    }

    // 失败路径。
    {
        // header 不是 v4（kernel_size != 0）。
        QByteArray badHeader = makeInitBootFromCompressed(compressLz4Legacy(cpio),
                                                          kInitBootSize, 4, 1);
        QByteArray out;
        QString err;
        check(!LkmPatcher::patchUnsignedInitBoot(badHeader, initLoaderPath, modulePath, &out,
                                                 &err),
              "kernel_size != 0 init_boot rejected");
        checkContains(err, "暂不支持此 init_boot 格式", "bad init_boot header message");
    }
    {
        // init 不是 AArch64 ELF。
        QVector<CpioEntry> badElfEntries = entries;
        badElfEntries[3].data = QByteArray("not-an-elf");
        const QByteArray badElfBoot = makeInitBoot(buildNewcCpio(badElfEntries), false);
        QByteArray out;
        QString err;
        check(!LkmPatcher::patchUnsignedInitBoot(badElfBoot, initLoaderPath, modulePath, &out,
                                                 &err),
              "non-ELF init rejected");
        checkContains(err, "AArch64 ELF", "non-ELF init message");
    }
    {
        // 已有未知内核模块但没有 init.real → 拒绝修改。
        QVector<CpioEntry> injected = entries;
        injected.insert(injected.size() - 1,
                        makeEntry(QStringLiteral("kernelsu.ko"), patternBytes(64, 3),
                                  kFileMode, 9));
        const QByteArray injectedBoot = makeInitBoot(buildNewcCpio(injected), false);
        QByteArray out;
        QString err;
        check(!LkmPatcher::patchUnsignedInitBoot(injectedBoot, initLoaderPath, modulePath,
                                                 &out, &err),
              "unknown kernelsu.ko injection rejected");
        checkContains(err, "未知内核模块注入，停止修改", "unknown injection message");
    }
    {
        // 已有未知 init.real（init 不是 ksuinit/sukiinit）→ 拒绝叠加。
        QVector<CpioEntry> unknown = entries;
        unknown[3].name = QStringLiteral("init.real");
        unknown.insert(unknown.size() - 1,
                       makeEntry(QStringLiteral("init"), fakeAarch64Elf(128, 33), kInitMode, 9));
        unknown.insert(unknown.size() - 1,
                       makeEntry(QStringLiteral("kernelsu.ko"), moduleBytes, kFileMode, 10));
        const QByteArray unknownBoot = makeInitBoot(buildNewcCpio(unknown), false);
        QByteArray out;
        QString err;
        check(!LkmPatcher::patchUnsignedInitBoot(unknownBoot, initLoaderPath, modulePath, &out,
                                                 &err),
              "unknown existing LKM patch rejected");
        checkContains(err, "五代已有 LKM 版本未知", "unknown existing patch message");
    }
    {
        // init.real 不是 ELF → 结构不匹配。
        QVector<CpioEntry> badReal = entries;
        badReal[3].name = QStringLiteral("init.real");
        badReal[3].data = QByteArray("garbage");
        badReal.insert(badReal.size() - 1,
                       makeEntry(QStringLiteral("init"), loaderBytes, kInitMode, 9));
        badReal.insert(badReal.size() - 1,
                       makeEntry(QStringLiteral("kernelsu.ko"), moduleBytes, kFileMode, 10));
        const QByteArray badRealBoot = makeInitBoot(buildNewcCpio(badReal), false);
        QString err;
        check(!LkmPatcher::isAlreadyPatched(badRealBoot, {modulePath}, &err),
              "non-ELF init.real rejected");
        checkContains(err, "五代已有 init 修补不属于可识别的配套 LKM",
                      "non-ELF init.real message");
    }
    {
        // 路径不存在。
        QByteArray out;
        QString err;
        check(!LkmPatcher::patchUnsignedInitBoot(initBoot,
                                                 QStringLiteral("/nonexistent/ksuinit"),
                                                 modulePath, &out, &err),
              "missing loader path rejected");
        checkContains(err, "读取修补文件失败", "missing loader message");
    }
    {
        // 容量：超大的 ko → 修补后 ramdisk 超预算。
        QTemporaryDir tempDir;
        check(tempDir.isValid(), "temp dir for oversized module");
        const QString bigModulePath = tempDir.filePath(QStringLiteral("big.ko"));
        {
            QFile bigModule(bigModulePath);
            check(bigModule.open(QIODevice::WriteOnly), "oversized module writable");
            const QByteArray chunk = patternBytes(1024 * 1024, 5);
            for (int i = 0; i < 9; ++i) bigModule.write(chunk);
        }
        QByteArray out;
        QString err;
        check(!LkmPatcher::patchUnsignedInitBoot(initBoot, initLoaderPath, bigModulePath, &out,
                                                 &err),
              "oversized module rejected by capacity budget");
        checkContains(err, "五代 init_boot 修补容量或模式无效。", "capacity budget message");
    }
    {
        // 太短的 init_boot。
        QByteArray out;
        QString err;
        check(!LkmPatcher::patchUnsignedInitBoot(QByteArray(4096, '\0'), initLoaderPath,
                                                 modulePath, &out, &err),
              "too short init_boot rejected");
        checkContains(err, "init_boot 长度或配套修补方案无效。", "short length message");
    }

    // entryNames 调试接口。
    {
        QString err;
        const QStringList names = LkmPatcher::entryNames(initBoot, &err);
        const QStringList expected{QStringLiteral("etc"), QStringLiteral("etc/init.d"),
                                   QStringLiteral("etc/init.d/fstab.qcom"),
                                   QStringLiteral("init"), QStringLiteral("TRAILER!!!")};
        check(names == expected, "entryNames lists ramdisk entries");
    }
}

} // namespace

int main()
{
    testCompression();
    testCpio();
    testBootImage();
    testLkmPatcher();

    if (failures == 0) {
        std::cout << "root-image-tests: all checks passed\n";
        return 0;
    }
    std::cerr << "root-image-tests: " << failures << " check(s) failed\n";
    return 1;
}
