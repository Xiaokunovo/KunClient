// MTK 深度功能单测：sparse 展开 / GPT 备份重建 / 深度备份清单 /
// 原生 lpunpack / 固件包发现与计划（scatter 目录 + ZIP）。
// 全部离线合成样本，不碰设备、不依赖外部 exe。
#include "kc/mtk/MtkBackup.h"
#include "kc/mtk/MtkFirmware.h"
#include "kc/mtk/MtkGpt.h"
#include "kc/mtk/MtkSuperUnpacker.h"
#include "kc/security/Digest.h"
#include "storage/SparseImage.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QTemporaryDir>
#include <QTextStream>
#include <QtEndian>

#include <zlib.h>

#include <cstdio>
#include <cstring>

namespace {

int g_failures = 0;

void check(bool ok, const QString& what)
{
    std::printf("  [%s] %s\n", ok ? "OK  " : "FAIL", what.toUtf8().constData());
    if (!ok) ++g_failures;
}

void checkEq(const QString& actual, const QString& expected, const QString& what)
{
    const bool ok = actual == expected;
    if (!ok) {
        std::printf("       actual=%s expected=%s\n",
                    actual.toUtf8().constData(), expected.toUtf8().constData());
    }
    check(ok, what);
}

void writeBytes(const QString& path, const QByteArray& bytes)
{
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)
        || file.write(bytes) != bytes.size()) {
        std::printf("  [FAIL] writeBytes %s: %s\n", qPrintable(path), qPrintable(file.errorString()));
        ++g_failures;
    }
}

void writeText(const QString& path, const QString& text)
{
    writeBytes(path, text.toUtf8());
}

QTemporaryDir makeDir()
{
    // 与现有测试一致：夹具落在 exe 目录，绕开安全软件对系统 Temp 的拦截。
    return QTemporaryDir(QCoreApplication::applicationDirPath()
                         + QStringLiteral("/mtk-feature-test-XXXXXX"));
}

// ── 1. sparse 展开 ───────────────────────────────────────────────────────────
void appendLe16(QByteArray* out, quint16 value)
{
    const QByteArray raw(reinterpret_cast<const char*>(&value), 2);
    out->append(raw);
}

void appendLe32(QByteArray* out, quint32 value)
{
    const QByteArray raw(reinterpret_cast<const char*>(&value), 4);
    out->append(raw);
}

QByteArray makeSparseImage()
{
    constexpr quint32 blockSize = 4096;
    QByteArray data;
    data.reserve(4180);
    appendLe32(&data, swt::edl::SparseImage::Magic);
    appendLe16(&data, 1);              // major
    appendLe16(&data, 0);              // minor
    appendLe16(&data, 28);             // file header size
    appendLe16(&data, 12);             // chunk header size
    appendLe32(&data, blockSize);
    appendLe32(&data, 4);              // total blocks
    appendLe32(&data, 4);              // chunks: RAW + FILL + SKIP + CRC
    appendLe32(&data, 0);              // image checksum

    QByteArray pattern(blockSize, '\0');
    for (quint32 i = 0; i < blockSize; ++i) {
        pattern[static_cast<qsizetype>(i)] = static_cast<char>(i & 0xFF);
    }
    appendLe16(&data, 0xCAC1);         // RAW
    appendLe16(&data, 0);
    appendLe32(&data, 1);
    appendLe32(&data, 12 + blockSize);
    data.append(pattern);

    appendLe16(&data, 0xCAC2);         // FILL
    appendLe16(&data, 0);
    appendLe32(&data, 1);
    appendLe32(&data, 16);
    appendLe32(&data, 0x11223344U);

    appendLe16(&data, 0xCAC3);         // DONT_CARE
    appendLe16(&data, 0);
    appendLe32(&data, 2);
    appendLe32(&data, 12);

    appendLe16(&data, 0xCAC4);         // CRC chunk（不占输出）
    appendLe16(&data, 0);
    appendLe32(&data, 0);
    appendLe32(&data, 16);
    appendLe32(&data, 0);
    return data;
}

void testSparse()
{
    std::printf("== sparse expand ==\n");
    QTemporaryDir dir = makeDir();
    const QString source = dir.filePath(QStringLiteral("system.img.sparse"));
    const QString output = dir.filePath(QStringLiteral("system.raw"));
    writeBytes(source, makeSparseImage());

    QFile file(source);
    check(file.open(QIODevice::ReadOnly), "打开 sparse 样本");
    QString error;
    const bool expanded = swt::edl::SparseImage::expandToFile(file, output, &error);
    if (!expanded) {
        std::printf("       error: %s\n", error.toUtf8().constData());
    }
    check(expanded, QStringLiteral("展开 sparse"));
    file.close();

    QFile raw(output);
    check(raw.open(QIODevice::ReadOnly), "打开展开结果");
    const QByteArray bytes = raw.readAll();
    checkEq(QString::number(bytes.size()), QString::number(4 * 4096), "展开长度");
    if (bytes.size() == 4 * 4096) {
        bool patternOk = true;
        for (int i = 0; i < 4096; ++i) {
            if (static_cast<uchar>(bytes.at(i)) != static_cast<uchar>(i & 0xFF)) {
                patternOk = false;
                break;
            }
        }
        check(patternOk, "RAW chunk 内容");
        bool fillOk = true;
        for (int i = 4096; i < 8192; i += 4) {
            if (static_cast<uchar>(bytes.at(i)) != 0x44
                || static_cast<uchar>(bytes.at(i + 1)) != 0x33
                || static_cast<uchar>(bytes.at(i + 2)) != 0x22
                || static_cast<uchar>(bytes.at(i + 3)) != 0x11) {
                fillOk = false;
                break;
            }
        }
        check(fillOk, "FILL chunk 内容");
        check(QByteArray(bytes.constData() + 8192, 2 * 4096) == QByteArray(2 * 4096, '\0'),
              "DONT_CARE chunk 补零");
    }

    const QString cancelled = dir.filePath(QStringLiteral("cancelled.raw"));
    QFile again(source);
    check(again.open(QIODevice::ReadOnly), "再次打开 sparse 样本");
    check(!swt::edl::SparseImage::expandToFile(again, cancelled, &error, {},
                                               [] { return true; }),
          "取消展开返回失败");
    check(!QFileInfo::exists(cancelled), "取消后删除半成品");
}

// ── 2. GPT 重建 / 备份目录 ────────────────────────────────────────────────────
void testGpt()
{
    std::printf("== gpt build / backup ==\n");
    checkEq(QString::number(kc::mtk::MtkGpt::crc32(QByteArray("123456789")), 16),
            QStringLiteral("cbf43926"), "GPT CRC32 向量");

    const QString guidText = QStringLiteral("00112233-4455-6677-8899-aabbccddeeff");
    const QByteArray guid = kc::mtk::MtkGpt::guidFromString(guidText);
    check(guid.size() == 16, "GUID 解析长度");
    check(kc::mtk::MtkGpt::guidToString(guid).compare(guidText, Qt::CaseInsensitive) == 0,
          "GUID 往返");

    QVector<kc::mtk::GptPartitionInput> layout;
    layout.append({ QStringLiteral("boot"), 0x100000, 0x2000000, QStringLiteral("EMMC_USER") });
    layout.append({ QStringLiteral("system"), 0x2100000, 0x4000000, QStringLiteral("EMMC_USER") });

    kc::mtk::MtkGptImage image;
    QString error;
    check(kc::mtk::MtkGpt::buildFromLayout(layout, 0, 512, {}, &image, &error),
          error.isEmpty() ? QStringLiteral("由 scatter 生成 GPT") : error);
    if (image.entries.size() != 2) {
        check(false, "GPT 分区数量");
    } else {
        checkEq(image.entries.at(0).name, QStringLiteral("boot"), "GPT 首个分区");
        checkEq(QString::number(image.entries.at(0).sectorCount() * 512),
                QString::number(0x2000000), "GPT 分区大小");
        check(image.validate().isEmpty(), "GPT 自校验");
        check(image.primary.currentLba == 1
              && image.backup.currentLba == image.totalSectors - 1,
              "GPT 主备 LBA");
    }

    kc::mtk::MtkGptImage fromPrimary;
    check(kc::mtk::MtkGpt::fromPrimaryBlock(image.primaryRaw, 512, &fromPrimary, &error,
                                            image.totalSectors),
          error.isEmpty() ? QStringLiteral("从主 GPT 重建备份 GPT") : error);
    if (image.entries.size() == 2 && fromPrimary.entries.size() == 2) {
        check(image.entries.at(0).uniqueGuid == fromPrimary.entries.at(0).uniqueGuid,
              "重建后分区 GUID 一致");
        check(image.backupRaw == fromPrimary.backupRaw, "重建后备份 GPT 字节一致");
    }

    QTemporaryDir dir = makeDir();
    const QString backupDir = dir.filePath(QStringLiteral("gpt"));
    check(kc::mtk::MtkGpt::saveDirectory(image, backupDir, &error),
          error.isEmpty() ? QStringLiteral("保存 GPT 备份目录") : error);
    kc::mtk::MtkGptImage loaded;
    check(kc::mtk::MtkGpt::loadDirectory(backupDir, &loaded, &error),
          error.isEmpty() ? QStringLiteral("加载 GPT 备份目录") : error);
    check(loaded.totalSectors == image.totalSectors, "备份目录容量一致");
    check(loaded.backupRaw == image.backupRaw, "备份目录 sgpt 一致");

    // 破坏 sgpt.bin 后必须被 SHA256 拒绝。
    QFile sgpt(QDir(backupDir).filePath(QStringLiteral("sgpt.bin")));
    if (sgpt.open(QIODevice::ReadWrite)) {
        sgpt.seek(0);
        sgpt.write("\x00\x00\x00\x00", 4);
        sgpt.close();
    }
    kc::mtk::MtkGptImage broken;
    check(!kc::mtk::MtkGpt::loadDirectory(backupDir, &broken, &error),
          "损坏的 gpt.json 备份被拒绝");
}

// ── 3. 深度备份清单 ───────────────────────────────────────────────────────────
void testBackup()
{
    std::printf("== deep backup manifest ==\n");
    checkEq(kc::mtk::MtkBackup::groupOf(QStringLiteral("nvram_a")),
            QStringLiteral("critical"), "槽位分区分组");
    checkEq(kc::mtk::MtkBackup::groupOf(QStringLiteral("vendor_boot")),
            QStringLiteral("boot"), "boot 分区分组");
    check(kc::mtk::MtkBackup::defaultSelected(QStringLiteral("nvram")), "关键分区默认选中");
    check(!kc::mtk::MtkBackup::defaultSelected(QStringLiteral("userdata")),
          "userdata 默认不选");

    QTemporaryDir dir = makeDir();
    const QByteArray payloadA(4096, 'A');
    const QByteArray payloadB(2048, 'B');
    writeBytes(dir.filePath(QStringLiteral("nvram.bin")), payloadA);
    writeBytes(dir.filePath(QStringLiteral("boot.bin")), payloadB);

    kc::mtk::BackupTarget target;
    target.sectorSize = 512;
    target.totalSectors = 0x400000;
    target.diskGuid = QStringLiteral("11223344-5566-7788-9900-aabbccddeeff");
    target.model = QStringLiteral("MTK_TEST");

    QVector<kc::mtk::BackupPartitionInput> partitions;
    partitions.append({ QStringLiteral("nvram"), 0x1000, 4096 });
    partitions.append({ QStringLiteral("boot"), 0x2000, 2048 });

    kc::mtk::BackupManifest manifest;
    QString error;
    check(kc::mtk::MtkBackup::makeManifest(target, partitions, dir.path(), {}, {}, {},
                                           &manifest, &error),
          error.isEmpty() ? QStringLiteral("生成备份清单") : error);
    check(manifest.items.size() == 2, "清单条目数");
    check(kc::mtk::MtkBackup::saveManifest(manifest, dir.path(), &error),
          error.isEmpty() ? QStringLiteral("保存备份清单") : error);

    kc::mtk::BackupManifest loaded;
    check(kc::mtk::MtkBackup::loadManifest(dir.path(), &loaded, &error),
          error.isEmpty() ? QStringLiteral("加载备份清单") : error);
    check(kc::mtk::MtkBackup::verifyBackup(loaded, dir.path()).isEmpty(), "备份校验通过");
    check(kc::mtk::MtkBackup::matchTarget(loaded, target).isEmpty(), "目标设备匹配");

    kc::mtk::BackupTarget other = target;
    other.totalSectors += 1;
    check(!kc::mtk::MtkBackup::matchTarget(loaded, other).isEmpty(), "容量不一致被拒绝");
    check(kc::mtk::MtkBackup::matchTarget(loaded, other, false, true).isEmpty(),
          "显式放行容量不一致");

    check(kc::mtk::MtkBackup::selectItems(loaded, { QStringLiteral("critical") }).size() == 1,
          "按分组筛选备份项");
    QVector<kc::mtk::MtkBackup::RestoreItem> plan;
    check(kc::mtk::MtkBackup::restorePlan(loaded, dir.path(), { QStringLiteral("boot") },
                                          {}, target, false, false, &plan, &error),
          error.isEmpty() ? QStringLiteral("生成恢复计划") : error);
    check(plan.size() == 1 && plan.first().name == QStringLiteral("boot"), "恢复计划内容");
}

// ── 4. 合成 super 镜像 + 原生 lpunpack ───────────────────────────────────────
void put16(QByteArray* out, qsizetype offset, quint16 value)
{
    qToLittleEndian<quint16>(value, reinterpret_cast<uchar*>(out->data() + offset));
}

void put32(QByteArray* out, qsizetype offset, quint32 value)
{
    qToLittleEndian<quint32>(value, reinterpret_cast<uchar*>(out->data() + offset));
}

void put64(QByteArray* out, qsizetype offset, quint64 value)
{
    qToLittleEndian<quint64>(value, reinterpret_cast<uchar*>(out->data() + offset));
}

void putName(QByteArray* out, qsizetype offset, const QString& name)
{
    const QByteArray utf16(reinterpret_cast<const char*>(name.utf16()), name.size() * 2);
    out->replace(offset, utf16.size(), utf16);
}

QByteArray makeSuperImage()
{
    constexpr quint32 metadataSize = 0x2000;
    constexpr quint64 dataOffset = 0x8000;
    QByteArray image(0x10000, '\0');

    // geometry @ 0x1000（校验和留零 = 跳过校验，AOSP 也允许）
    put32(&image, 0x1000, 0x616C4467U);
    put32(&image, 0x1004, 52);
    put32(&image, 0x1000 + 40, metadataSize);
    put32(&image, 0x1000 + 44, 1);
    put32(&image, 0x1000 + 48, 4096);

    // tables
    QByteArray tables(212, '\0');
    putName(&tables, 0, QStringLiteral("system"));
    put32(&tables, 36, 0);   // attributes
    put32(&tables, 40, 0);   // first extent
    put32(&tables, 44, 2);   // num extents
    put32(&tables, 48, 0);   // group
    // extent 0：linear 8 扇区，目标 0x8000
    put64(&tables, 52, 8);
    put32(&tables, 60, 0);
    put64(&tables, 64, dataOffset / 512);
    put32(&tables, 72, 0);
    // extent 1：zero 8 扇区
    put64(&tables, 76, 8);
    put32(&tables, 84, 1);
    // group @ 100
    putName(&tables, 100, QStringLiteral("qti"));
    // block device @ 148
    put64(&tables, 148, 0);
    put32(&tables, 156, 4096);
    put64(&tables, 164, 0x10000);
    putName(&tables, 172, QStringLiteral("super"));

    // metadata header @ 0x3000（AOSP：保留区 + 主/备 geometry 之后）
    const qsizetype base = 0x3000;
    put32(&image, base, 0x414C5030U);
    put16(&image, base + 4, 1);
    put16(&image, base + 6, 2);
    put32(&image, base + 8, 128);
    put32(&image, base + 44, static_cast<quint32>(tables.size()));
    put32(&image, base + 80, 0);    // partitions offset
    put32(&image, base + 84, 1);    // count
    put32(&image, base + 88, 52);   // entry size
    put32(&image, base + 92, 52);   // extents offset
    put32(&image, base + 96, 2);
    put32(&image, base + 100, 24);
    put32(&image, base + 104, 100); // groups
    put32(&image, base + 108, 1);
    put32(&image, base + 112, 48);
    put32(&image, base + 116, 148); // block devices
    put32(&image, base + 120, 1);
    put32(&image, base + 124, 64);

    image.replace(base + 128, tables.size(), tables);
    const QByteArray tablesHash = kc::crypto::hashBytes(
        tables, kc::crypto::HashAlgo::Sha256);
    image.replace(base + 48, 32, tablesHash);
    QByteArray header = image.mid(base, 128);
    header.replace(12, 32, QByteArray(32, '\0'));
    const QByteArray headerHash = kc::crypto::hashBytes(
        header, kc::crypto::HashAlgo::Sha256);
    image.replace(base + 12, 32, headerHash);

    for (int i = 0; i < 4096; ++i) {
        image[static_cast<qsizetype>(dataOffset + i)] = static_cast<char>(i & 0xFF);
    }
    return image;
}

void testSuper()
{
    std::printf("== lpunpack (native) ==\n");
    checkEq(kc::mtk::MtkSuperUnpacker::safeName(QStringLiteral("../boot")),
            QStringLiteral(".._boot"), "分区名安全化");
    checkEq(kc::mtk::MtkSuperUnpacker::safeName(QStringLiteral("..")),
            QStringLiteral("partition"), "拒绝纯路径穿越名");

    QTemporaryDir dir = makeDir();
    const QString superPath = dir.filePath(QStringLiteral("super.img"));
    writeBytes(superPath, makeSuperImage());
    check(!kc::mtk::MtkSuperUnpacker::isSparse(superPath), "super 不是 sparse");

    kc::mtk::LpMetadataInfo info;
    QString error;
    const bool inspected = kc::mtk::MtkSuperUnpacker::inspect(superPath, &info, &error);
    if (!inspected) {
        std::printf("       error: %s\n", error.toUtf8().constData());
    }
    check(inspected, QStringLiteral("解析 LP metadata"));
    if (info.partitions.size() == 1) {
        checkEq(info.partitions.first().name, QStringLiteral("system"), "逻辑分区名");
        checkEq(QString::number(info.partitions.first().sizeBytes),
                QString::number(8192), "逻辑分区大小");
    } else {
        check(false, "逻辑分区数量");
    }

    const QString outDir = dir.filePath(QStringLiteral("unpacked"));
    QStringList extracted;
    error.clear();
    const bool unpackOk = kc::mtk::MtkSuperUnpacker::unpack(superPath, outDir, &extracted, &error);
    if (!unpackOk) {
        std::printf("       error: %s\n", error.toUtf8().constData());
    }
    check(unpackOk, QStringLiteral("解包 super"));
    check(extracted == QStringList({ QStringLiteral("system") }), "解包分区清单");
    const QString systemImg = QDir(outDir).filePath(QStringLiteral("system.img"));
    QFile unpacked(systemImg);
    check(unpacked.open(QIODevice::ReadOnly), "打开解包结果");
    if (unpacked.isOpen()) {
        const QByteArray bytes = unpacked.readAll();
        checkEq(QString::number(bytes.size()), QString::number(8192), "解包长度");
        if (bytes.size() == 8192) {
            bool linearOk = true;
            for (int i = 0; i < 4096; ++i) {
                if (static_cast<uchar>(bytes.at(i)) != static_cast<uchar>(i & 0xFF)) {
                    linearOk = false;
                    break;
                }
            }
            check(linearOk, "linear extent 内容");
            check(QByteArray(bytes.constData() + 4096, 4096) == QByteArray(4096, '\0'),
                  "zero extent 内容");
        }
    }
}

// ── 5. 固件包（scatter 目录 / ZIP）────────────────────────────────────────────
const QString kScatterText = QStringLiteral(
    "- platform: MT6768\n"
    "- storage: EMMC\n"
    "- partition_index: 0x0\n"
    "  partition_name: preloader\n"
    "  file_name: preloader.bin\n"
    "  is_download: true\n"
    "  physical_start_addr: 0x0\n"
    "  partition_size: 0x80000\n"
    "  region: EMMC_BOOT_1\n"
    "  operation_type: BOOTLOADERS\n"
    "- partition_index: 0x1\n"
    "  partition_name: boot\n"
    "  file_name: boot.img\n"
    "  is_download: true\n"
    "  physical_start_addr: 0x100000\n"
    "  partition_size: 0x200000\n"
    "  region: EMMC_USER\n"
    "  operation_type: UPDATE\n");

QByteArray deflateRaw(const QByteArray& input)
{
    z_stream stream{};
    if (deflateInit2(&stream, Z_DEFAULT_COMPRESSION, Z_DEFLATED, -MAX_WBITS, 8,
                     Z_DEFAULT_STRATEGY) != Z_OK) {
        return {};
    }
    QByteArray output(static_cast<qsizetype>(compressBound(
                          static_cast<uLong>(input.size()))) + 64, '\0');
    stream.next_in = reinterpret_cast<Bytef*>(const_cast<char*>(input.constData()));
    stream.avail_in = static_cast<uInt>(input.size());
    stream.next_out = reinterpret_cast<Bytef*>(output.data());
    stream.avail_out = static_cast<uInt>(output.size());
    const int result = deflate(&stream, Z_FINISH);
    const uLong written = stream.total_out;
    deflateEnd(&stream);
    if (result != Z_STREAM_END) return {};
    output.resize(static_cast<qsizetype>(written));
    return output;
}

struct ZipSpec {
    QString name;
    QByteArray data;
    bool deflate;
};

void putZip16(QByteArray* out, qsizetype offset, quint16 value)
{
    qToLittleEndian<quint16>(value, reinterpret_cast<uchar*>(out->data() + offset));
}

void putZip32(QByteArray* out, qsizetype offset, quint32 value)
{
    qToLittleEndian<quint32>(value, reinterpret_cast<uchar*>(out->data() + offset));
}

QByteArray zipLocalHeader(const QByteArray& name, quint32 crc, quint32 compressed,
                          quint32 uncompressed, quint16 method, quint32 offset)
{
    QByteArray header(30, '\0');
    putZip32(&header, 0, 0x04034b50U);
    putZip16(&header, 4, 20);
    putZip16(&header, 6, 0x0800);      // UTF-8 名字
    putZip16(&header, 8, method);
    putZip32(&header, 14, crc);
    putZip32(&header, 18, compressed);
    putZip32(&header, 22, uncompressed);
    putZip16(&header, 26, static_cast<quint16>(name.size()));
    putZip16(&header, 28, 0);
    Q_UNUSED(offset);
    header.append(name);
    return header;
}

QByteArray zipCentralHeader(const QByteArray& name, quint32 crc, quint32 compressed,
                            quint32 uncompressed, quint16 method, quint32 offset)
{
    QByteArray header(46, '\0');
    putZip32(&header, 0, 0x02014b50U);
    putZip16(&header, 4, 20);
    putZip16(&header, 6, 20);
    putZip16(&header, 8, 0x0800);
    putZip16(&header, 10, method);
    putZip32(&header, 16, crc);
    putZip32(&header, 20, compressed);
    putZip32(&header, 24, uncompressed);
    putZip16(&header, 28, static_cast<quint16>(name.size()));
    putZip32(&header, 42, offset);
    header.append(name);
    return header;
}

void writeZip(const QString& path, const QVector<ZipSpec>& specs)
{
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        check(false, QStringLiteral("创建 ZIP 失败：%1").arg(file.errorString()));
        return;
    }
    struct Record {
        quint32 crc = 0;
        quint32 compressed = 0;
        quint32 uncompressed = 0;
        quint16 method = 0;
        quint32 offset = 0;
        QByteArray name;
    };
    QVector<Record> records;
    for (const ZipSpec& spec : specs) {
        Record record;
        record.name = spec.name.toUtf8();
        record.uncompressed = static_cast<quint32>(spec.data.size());
        record.crc = crc32(0L, Z_NULL, 0);
        record.crc = crc32(record.crc, reinterpret_cast<const Bytef*>(spec.data.constData()),
                           static_cast<uInt>(spec.data.size()));
        const QByteArray compressed = spec.deflate ? deflateRaw(spec.data) : spec.data;
        record.method = spec.deflate ? 8 : 0;
        record.compressed = static_cast<quint32>(compressed.size());
        record.offset = static_cast<quint32>(file.pos());
        const QByteArray local = zipLocalHeader(record.name, record.crc, record.compressed,
                                                record.uncompressed, record.method,
                                                record.offset);
        file.write(local);
        file.write(compressed);
        records.append(record);
    }
    const quint32 cdOffset = static_cast<quint32>(file.pos());
    for (const Record& record : records) {
        const QByteArray central = zipCentralHeader(record.name, record.crc, record.compressed,
                                                    record.uncompressed, record.method,
                                                    record.offset);
        file.write(central);
    }
    const quint32 cdSize = static_cast<quint32>(file.pos()) - cdOffset;
    QByteArray eocd(22, '\0');
    putZip32(&eocd, 0, 0x06054b50U);
    putZip16(&eocd, 8, static_cast<quint16>(records.size()));
    putZip16(&eocd, 10, static_cast<quint16>(records.size()));
    putZip32(&eocd, 12, cdSize);
    putZip32(&eocd, 16, cdOffset);
    file.write(eocd);
    file.close();
}

void checkPackage(const kc::mtk::FirmwarePackage& package, const QString& label)
{
    check(package.hasScatter, label + QStringLiteral("：识别 scatter"));
    check(package.items.size() == 2, label + QStringLiteral("：两个分区"));
    if (package.items.size() != 2) return;
    bool sawBoot = false;
    bool sawPreloader = false;
    for (const kc::mtk::FirmwareItem& item : package.items) {
        if (item.name == QStringLiteral("boot")) {
            sawBoot = true;
            checkEq(item.group, QStringLiteral("boot"), label + QStringLiteral("：boot 分组"));
            check(item.selected, label + QStringLiteral("：boot 默认选中"));
        }
        if (item.name == QStringLiteral("preloader")) {
            sawPreloader = true;
            checkEq(item.group, QStringLiteral("preloader"),
                    label + QStringLiteral("：preloader 分组"));
            check(!item.selected, label + QStringLiteral("：preloader 默认不选"));
        }
    }
    check(sawBoot && sawPreloader, label + QStringLiteral("：分区名"));

    QStringList errors;
    QStringList warnings;
    check(package.preflight(&errors, &warnings), label + QStringLiteral("：预检通过"));
    if (!errors.isEmpty()) {
        std::printf("       errors: %s\n", errors.join(QStringLiteral("；")).toUtf8().constData());
    }
    const auto plan = package.plan(QStringLiteral("repair"));
    check(plan.size() == 1 && plan.first().name == QStringLiteral("boot"),
          label + QStringLiteral("：repair 只写 boot"));
    const auto all = package.plan(QStringLiteral("all"), true);
    check(all.size() >= 3, label + QStringLiteral("：all 包含 bootloader 与擦除"));
    bool hasErase = false;
    for (const kc::mtk::FirmwareCommand& command : all) {
        if (command.action == QStringLiteral("erase")) hasErase = true;
    }
    check(hasErase, label + QStringLiteral("：all 追加 userdata 擦除"));
}

void testFirmware()
{
    std::printf("== firmware package ==\n");
    QTemporaryDir dir = makeDir();
    writeText(dir.filePath(QStringLiteral("scatter.txt")), kScatterText);
    writeBytes(dir.filePath(QStringLiteral("preloader.bin")), QByteArray(0x800, 'p'));
    writeBytes(dir.filePath(QStringLiteral("boot.img")), QByteArray(0x2000, 'b'));

    kc::mtk::FirmwarePackage package;
    QString error;
    check(kc::mtk::FirmwarePackage::load(dir.path(), &package, &error),
          error.isEmpty() ? QStringLiteral("加载 scatter 目录") : error);
    checkPackage(package, QStringLiteral("目录"));
    package.cleanup();

    QTemporaryDir zipDir = makeDir();
    const QString zipPath = zipDir.filePath(QStringLiteral("firmware.zip"));
    writeZip(zipPath, {
        { QStringLiteral("scatter.txt"), kScatterText.toUtf8(), false },
        { QStringLiteral("boot.img"), QByteArray(0x2000, 'b'), true },
        { QStringLiteral("preloader.bin"), QByteArray(0x800, 'p'), false },
    });
    kc::mtk::FirmwarePackage zipPackage;
    check(kc::mtk::FirmwarePackage::load(zipPath, &zipPackage, &error),
          error.isEmpty() ? QStringLiteral("加载 ZIP（stored + deflate）") : error);
    checkEq(zipPackage.sourceKind, QStringLiteral("zip"), "ZIP 来源标识");
    checkPackage(zipPackage, QStringLiteral("ZIP"));
    zipPackage.cleanup();

    const QString badBin = zipDir.filePath(QStringLiteral("not-payload.bin"));
    writeBytes(badBin, QByteArray("NOPE"));
    kc::mtk::FirmwarePackage bad;
    check(!kc::mtk::FirmwarePackage::load(badBin, &bad, &error), "非 payload bin 被拒绝");
}

} // namespace

int main(int argc, char** argv)
{
    QCoreApplication app(argc, argv);
    std::printf("== MTK feature tests ==\n");
    testSparse();
    testGpt();
    testBackup();
    testSuper();
    testFirmware();
    if (g_failures != 0) {
        std::printf("\nFAILED: %d check(s)\n", g_failures);
        return 1;
    }
    std::printf("\nALL OK\n");
    return 0;
}
