#include "kc/tools/ZipReader.h"
#include "kc/tools/ZipWriter.h"

#include <zlib.h>

#include <QByteArray>
#include <QDir>
#include <QFile>
#include <QString>
#include <QTemporaryDir>

#include <iostream>

namespace {

int failures = 0;

void check(bool ok, const char* what)
{
    if (!ok) {
        std::cerr << "FAIL: " << what << '\n';
        ++failures;
    }
}

void appendU16(QByteArray& out, quint16 value)
{
    out.append(static_cast<char>(value & 0xFF));
    out.append(static_cast<char>((value >> 8) & 0xFF));
}

void appendU32(QByteArray& out, quint32 value)
{
    out.append(static_cast<char>(value & 0xFF));
    out.append(static_cast<char>((value >> 8) & 0xFF));
    out.append(static_cast<char>((value >> 16) & 0xFF));
    out.append(static_cast<char>((value >> 24) & 0xFF));
}

/// 手工拼一个「单条目、deflate 压缩」的 zip。
///
/// 为什么不用现成工具：本仓库没有 zip 库，而测试必须覆盖 method 8（deflate）——
/// 这正是服务器 tools.zip 用的形态。这里用 zlib 现压一段，再按 APPNOTE 拼结构，
/// 等于把「压缩器」和「解压器」分开实现，避免自写自验的假通过。
QByteArray makeDeflateZip(const QByteArray& rawName, const QByteArray& payload)
{
    // 用 zlib 的 raw deflate（windowBits = -15），与 zip 内部格式一致。
    QByteArray compressed = qCompress(payload, 9);
    // qCompress 产出的是「4 字节长度 + zlib 流」，这里不能用；改用 zlib 裸流。
    compressed.clear();

    z_stream stream{};
    if (::deflateInit2(&stream, 9, Z_DEFLATED, -15, 8, Z_DEFAULT_STRATEGY) != Z_OK) {
        return QByteArray();
    }
    compressed.resize(static_cast<int>(::deflateBound(&stream, payload.size())));
    stream.next_in = reinterpret_cast<Bytef*>(const_cast<char*>(payload.constData()));
    stream.avail_in = static_cast<uInt>(payload.size());
    stream.next_out = reinterpret_cast<Bytef*>(compressed.data());
    stream.avail_out = static_cast<uInt>(compressed.size());
    const int ret = ::deflate(&stream, Z_FINISH);
    const int produced = static_cast<int>(compressed.size() - stream.avail_out);
    ::deflateEnd(&stream);
    if (ret != Z_STREAM_END) return QByteArray();
    compressed.resize(produced);

    const quint32 crc = kc::tools::ZipReader::crc32(payload);

    QByteArray zip;
    // ── 本地文件头 ──
    appendU32(zip, 0x04034b50);
    appendU16(zip, 20);                 // version needed
    appendU16(zip, 0x0800);             // UTF-8 名
    appendU16(zip, 8);                  // method = deflate
    appendU16(zip, 0);                  // dos time
    appendU16(zip, 0x0021);             // dos date
    appendU32(zip, crc);
    appendU32(zip, static_cast<quint32>(compressed.size()));
    appendU32(zip, static_cast<quint32>(payload.size()));
    appendU16(zip, static_cast<quint16>(rawName.size()));
    appendU16(zip, 0);                  // extra len
    zip.append(rawName);
    zip.append(compressed);

    const quint32 centralOffset = static_cast<quint32>(zip.size());

    // ── 中央目录 ──
    appendU32(zip, 0x02014b50);
    appendU16(zip, 0x0014);             // version made by
    appendU16(zip, 20);                 // version needed
    appendU16(zip, 0x0800);
    appendU16(zip, 8);
    appendU16(zip, 0);
    appendU16(zip, 0x0021);
    appendU32(zip, crc);
    appendU32(zip, static_cast<quint32>(compressed.size()));
    appendU32(zip, static_cast<quint32>(payload.size()));
    appendU16(zip, static_cast<quint16>(rawName.size()));
    appendU16(zip, 0);                  // extra
    appendU16(zip, 0);                  // comment
    appendU16(zip, 0);                  // disk start
    appendU16(zip, 0);                  // internal attrs
    appendU32(zip, 0);                  // external attrs
    appendU32(zip, 0);                  // local header offset
    zip.append(rawName);

    const quint32 centralSize = static_cast<quint32>(zip.size()) - centralOffset;

    // ── 中央目录结束记录 ──
    appendU32(zip, 0x06054b50);
    appendU16(zip, 0);
    appendU16(zip, 0);
    appendU16(zip, 1);
    appendU16(zip, 1);
    appendU32(zip, centralSize);
    appendU32(zip, centralOffset);
    appendU16(zip, 0);

    return zip;
}

} // namespace

// ZipReader 结构回归：store / deflate 两种 method、CRC 校验、路径安全、截断检测。
// 判据全部按 PKWARE APPNOTE 手算，不复用 ZipReader 的内部常量。
int main()
{
    using kc::tools::ZipReader;
    using kc::tools::ZipWriter;

    // ── CRC-32 口径必须与 ZipWriter 一致（同一套多项式）──────────────────
    check(ZipReader::crc32(QByteArray()) == 0x00000000u, "CRC-32 of empty input");
    check(ZipReader::crc32(QByteArray("123456789")) == 0xCBF43926u,
          "CRC-32 check value 0xCBF43926");
    check(ZipReader::crc32(QByteArray("a")) == 0xE8B7BE43u, "CRC-32 of \"a\"");

    // ── ① stored 往返：用 ZipWriter 产包，ZipReader 读回 ───────────────────
    {
        const QByteArray payload = QByteArray("adb-binary-\x00\x01\xFF-content", 24);
        ZipWriter writer;
        writer.addFile(QStringLiteral("adb.exe"), payload);
        writer.addFile(QStringLiteral("fastboot.exe"), QByteArray("fb"));

        QTemporaryDir packDir;
        check(packDir.isValid(), "pack dir created");
        const QString packPath = QDir(packDir.path()).filePath(QStringLiteral("pack.zip"));
        QString packError;
        check(writer.writeTo(packPath, &packError), "ZipWriter writes to disk");

        QByteArray zip;
        {
            QFile f(packPath);
            check(f.open(QIODevice::ReadOnly), "written zip opens");
            zip = f.readAll();
        }
        check(!zip.isEmpty(), "ZipWriter produced bytes");

        ZipReader reader;
        QString error;
        check(reader.open(zip, &error), "ZipReader opens a stored zip");
        check(reader.entries().size() == 2, "stored zip has two entries");

        QByteArray back;
        check(reader.readFile(QStringLiteral("adb.exe"), &back, &error),
              "reads adb.exe from stored zip");
        check(back == payload, "stored payload round-trips byte-for-byte");

        check(reader.readFile(QStringLiteral("fastboot.exe"), &back, &error),
              "reads fastboot.exe from stored zip");
        check(back == QByteArray("fb"), "second entry round-trips");

        QByteArray missing;
        check(!reader.readFile(QStringLiteral("nope.exe"), &missing, &error),
              "missing entry is rejected");
    }

    // ── ② deflate 往返：手拼 method 8 的包 ────────────────────────────────
    {
        const QByteArray payload =
            QByteArray("deflate-me-").repeated(500) + QByteArray("\x00\x7F\x80\xFF", 4);
        const QByteArray zip = makeDeflateZip(QByteArray("fastboot.exe"), payload);
        check(!zip.isEmpty(), "hand-built deflate zip is non-empty");

        ZipReader reader;
        QString error;
        check(reader.open(zip, &error), "ZipReader opens a deflate zip");
        check(reader.entries().size() == 1, "deflate zip has one entry");
        if (reader.entries().size() == 1) {
            check(reader.entries().at(0).method == 8, "entry method is deflate (8)");
            check(reader.entries().at(0).uncompressedSize == payload.size(),
                  "entry declares the right uncompressed size");
        }

        QByteArray back;
        check(reader.readFile(QStringLiteral("fastboot.exe"), &back, &error),
              "reads entry from deflate zip");
        check(back == payload, "deflate payload round-trips byte-for-byte");
    }

    // ── ③ CRC 损坏必须被拒（不是「解出来就算成功」）──────────────────────
    {
        const QByteArray payload = QByteArray("integrity").repeated(50);
        QByteArray zip = makeDeflateZip(QByteArray("adb.exe"), payload);
        check(!zip.isEmpty(), "corruption fixture built");

        // 中央目录里的 CRC 字段在 EOCD 之前，这里直接改本地头与中央目录两处 CRC
        // 之外的**数据**，确保内容变了但声明没变 → 必须报 CRC 失败。
        const qsizetype dataStart = 30 + 7;   // local header + "adb.exe"
        if (zip.size() > dataStart + 4) {
            zip[dataStart + 2] = static_cast<char>(zip.at(dataStart + 2) ^ 0x01);
        }

        ZipReader reader;
        QString error;
        const bool opened = reader.open(zip, &error);
        check(opened, "corrupted zip still parses structurally");
        if (opened) {
            QByteArray back;
            const bool readOk = reader.readFile(QStringLiteral("adb.exe"), &back, &error);
            check(!readOk, "corrupted payload is rejected (CRC or inflate failure)");
            check(!error.isEmpty(), "rejection carries a readable reason");
        }
    }

    // ── ④ 截断必须被拒 ───────────────────────────────────────────────────
    {
        const QByteArray zip = makeDeflateZip(QByteArray("adb.exe"), QByteArray("x").repeated(100));
        ZipReader reader;
        QString error;
        check(!reader.open(zip.left(zip.size() / 2), &error), "truncated zip is rejected");
        check(!error.isEmpty(), "truncation carries a readable reason");
    }

    // ── ⑤ 路径安全：绝对路径 / 盘符 / .. 一律拒绝 ─────────────────────────
    {
        QString error;
        check(!ZipReader::isSafeName(QStringLiteral("/etc/passwd"), &error),
              "absolute path rejected");
        check(!ZipReader::isSafeName(QStringLiteral("C:/Windows/system32"), &error),
              "drive letter rejected");
        check(!ZipReader::isSafeName(QStringLiteral("../escape.exe"), &error),
              "leading .. rejected");
        check(!ZipReader::isSafeName(QStringLiteral("a/../../b"), &error),
              "embedded .. rejected");
        check(!ZipReader::isSafeName(QString(), &error), "empty name rejected");
        check(ZipReader::isSafeName(QStringLiteral("adb.exe"), &error),
              "plain file name accepted");
        check(ZipReader::isSafeName(QStringLiteral("sub/dir/adb.exe"), &error),
              "nested relative path accepted");
    }

    // ── ⑥ extractTo：只解指定条目，父目录自动创建 ────────────────────────
    {
        QTemporaryDir dir;
        check(dir.isValid(), "temporary directory created");
        if (dir.isValid()) {
            ZipWriter writer;
            writer.addFile(QStringLiteral("adb.exe"), QByteArray("A"));
            writer.addFile(QStringLiteral("sub/fastboot.exe"), QByteArray("F"));
            writer.addFile(QStringLiteral("sub/extra.dll"), QByteArray("D"));

            const QString packPath = QDir(dir.path()).filePath(QStringLiteral("extract.zip"));
            QString packError;
            check(writer.writeTo(packPath, &packError), "extract fixture written");
            QFile packFile(packPath);
            check(packFile.open(QIODevice::ReadOnly), "extract fixture opens");
            const QByteArray packBytes = packFile.readAll();
            packFile.close();

            ZipReader reader;
            QString error;
            check(reader.open(packBytes, &error), "extract fixture opens");

            const QString dest = QDir(dir.path()).filePath(QStringLiteral("out"));
            const int written = reader.extractTo(dest,
                                                 { QStringLiteral("adb.exe"),
                                                   QStringLiteral("sub/fastboot.exe") },
                                                 &error);
            check(written == 2, "extractTo writes exactly the requested entries");
            check(QFile::exists(QDir(dest).filePath(QStringLiteral("adb.exe"))),
                  "adb.exe landed");
            check(QFile::exists(QDir(dest).filePath(QStringLiteral("sub/fastboot.exe"))),
                  "nested entry landed with its parent directory");
            check(!QFile::exists(QDir(dest).filePath(QStringLiteral("sub/extra.dll"))),
                  "unrequested entry is not extracted");

            QFile f(QDir(dest).filePath(QStringLiteral("sub/fastboot.exe")));
            check(f.open(QIODevice::ReadOnly) && f.readAll() == QByteArray("F"),
                  "extracted content matches");
        }
    }

    // ── ⑦ 空输入 / 垃圾输入不崩 ──────────────────────────────────────────
    {
        ZipReader reader;
        QString error;
        check(!reader.open(QByteArray(), &error), "empty input rejected");
        check(!reader.open(QByteArray("not a zip at all"), &error), "garbage input rejected");
        check(!error.isEmpty(), "garbage input carries a readable reason");
    }

    if (failures == 0) {
        std::cout << "ZipReader: all checks passed\n";
        return 0;
    }
    std::cerr << "ZipReader: " << failures << " check(s) failed\n";
    return 1;
}
