// 7-Zip 解压层单测：`7z l -slt` 输出解析、包内路径安全、真实 7z 往返解压。
//
// 覆盖点（对应 Y700Remote B\BI.cs 的移植）：
//   · 列表解析：块之间空行、Path/Size/Folder 字段、归档头块要跳过；
//   · 路径安全：绝对路径 / 盘符 / `..` 穿越 / 非法字符必须拒绝，正常 UTF-8 路径放行；
//   · 真实解压：用随包 7z.exe 造一个含子目录与中文文件名的 .7z，解压后逐文件核对内容；
//   · 资源解析：SevenZip::resolve 必须命中随包便携版（不依赖本机装没装 7-Zip）。

#include "kc/y700/SevenZip.h"

#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QProcess>
#include <QString>
#include <QTemporaryDir>

#include <atomic>
#include <iostream>
#include <string>

namespace {

int g_failures = 0;

void expect(bool ok, const char* what, const std::string& detail = {})
{
    if (ok) {
        std::cout << "PASS " << what << '\n';
    } else {
        ++g_failures;
        std::cerr << "FAIL " << what << (detail.empty() ? "" : ": " + detail) << '\n';
    }
}

QString resourceRoot()
{
#ifdef KC_Y700_RESOURCE_DIR
    return QString::fromUtf8(KC_Y700_RESOURCE_DIR);
#else
    return QString();
#endif
}

bool writeFile(const QString& path, const QByteArray& data)
{
    QDir().mkpath(QFileInfo(path).absolutePath());
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) return false;
    return file.write(data) == data.size();
}

} // namespace

int main()
{
    using namespace kc::y700;

    // ── ① 列表解析：归档头块（无 Folder 字段）要跳过，只留真实条目 ────────────
    {
        const QString text = QStringLiteral(
            "\r\n"
            "Path = C:\\downloads\\test.7z\r\n"
            "Type = 7z\r\n"
            "Physical Size = 1024\r\n"
            "Headers Size = 128\r\n"
            "\r\n"
            "----------\r\n"
            "Path = boot.img\r\n"
            "Size = 1048576\r\n"
            "Packed Size = 1048576\r\n"
            "Attributes = A\r\n"
            "Folder = -\r\n"
            "\r\n"
            "Path = images\\\r\n"
            "Size = 0\r\n"
            "Attributes = D\r\n"
            "Folder = +\r\n"
            "\r\n"
            "Path = images\\super.img\r\n"
            "Size = 4096\r\n"
            "Folder = -\r\n"
            "\r\n");
        QVector<SevenZipEntry> entries;
        QString error;
        expect(SevenZip::parseListing(text, &entries, &error), "parseListing 成功", error.toStdString());
        expect(entries.size() == 3, "条目数 = 3（头块被跳过）",
               std::to_string(entries.size()));
        bool foundBoot = false;
        bool foundSuper = false;
        bool foundFolder = false;
        for (const SevenZipEntry& entry : entries) {
            if (entry.path == QStringLiteral("boot.img") && entry.size == 1048576
                && !entry.folder) {
                foundBoot = true;
            }
            if (entry.path == QStringLiteral("images\\super.img") && entry.size == 4096) {
                foundSuper = true;
            }
            if (entry.path == QStringLiteral("images\\") && entry.folder) foundFolder = true;
        }
        expect(foundBoot && foundSuper && foundFolder, "Path/Size/Folder 字段解析正确");

        QVector<SevenZipEntry> empty;
        QString emptyError;
        expect(!SevenZip::parseListing(QString(), &empty, &emptyError),
               "空输出解析失败");
    }

    // ── ② 包内路径安全 ──────────────────────────────────────────────────────
    {
        QString error;
        const QStringList ok = {
            QStringLiteral("boot.img"),
            QStringLiteral("images/super.img"),
            QStringLiteral("images\\super.img"),
            QStringLiteral("ZUXOS 1.5.10.259/rawprogram0.xml"),
            QStringLiteral("中文目录/文件.img"),
        };
        bool allOk = true;
        for (const QString& path : ok) {
            error.clear();
            if (!SevenZip::isSafeArchivePath(path, &error)) allOk = false;
        }
        expect(allOk, "正常相对路径放行");

        const QStringList bad = {
            QStringLiteral("../evil.img"),
            QStringLiteral("a/../../b.img"),
            QStringLiteral("/abs.img"),
            QStringLiteral("C:/windows/x.img"),
            QStringLiteral("C:\\windows\\x.img"),
            QStringLiteral("bad?name.img"),
            QStringLiteral("bad*name.img"),
        };
        bool allRejected = true;
        for (const QString& path : bad) {
            if (SevenZip::isSafeArchivePath(path, &error)) allRejected = false;
        }
        expect(allRejected, "穿越/绝对/盘符/非法字符全部拒绝");
    }

    // ── ③ 随包 7-Zip 解析 ───────────────────────────────────────────────────
    QString sevenZip;
    {
        QString error;
        sevenZip = SevenZip::resolve(resourceRoot(), &error);
        expect(!sevenZip.isEmpty(), "resolve 命中随包 7z.exe", error.toStdString());
        expect(QFileInfo::exists(sevenZip), "7z.exe 存在");
        expect(QFileInfo::exists(QFileInfo(sevenZip).absolutePath()
                                 + QStringLiteral("/7z.dll")),
               "7z.dll 与 7z.exe 同目录");
        expect(QDir::cleanPath(sevenZip).contains(QStringLiteral("download/7zip")),
               "命中便携版而不是系统安装版", sevenZip.toStdString());
    }

    // ── ④ 真实往返解压（用随包 7z 造包 → SevenZip::extract → 核对内容）────────
    if (!sevenZip.isEmpty()) {
        QTemporaryDir temp;
        expect(temp.isValid(), "临时目录可用");
        if (temp.isValid()) {
            const QString srcDir = temp.filePath(QStringLiteral("src"));
            const QByteArray payloadA("boot image payload 0123456789", 29);
            const QByteArray payloadB("super payload \xE4\xB8\xAD\xE6\x96\x87", 24);
            expect(writeFile(srcDir + QStringLiteral("/boot.img"), payloadA),
                   "写入测试文件 boot.img");
            expect(writeFile(srcDir + QStringLiteral("/images/super.img"), payloadB),
                   "写入测试文件 images/super.img");
            const QString archive = temp.filePath(QStringLiteral("test.7z"));
            QProcess pack;
            pack.setProgram(sevenZip);
            pack.setArguments({QStringLiteral("a"), QStringLiteral("-t7z"),
                               QStringLiteral("-sccUTF-8"), QStringLiteral("-y"),
                               archive, QStringLiteral(".")});
            pack.setWorkingDirectory(srcDir);
            pack.start();
            const bool packed = pack.waitForFinished(120000) && pack.exitCode() == 0;
            expect(packed, "随包 7-Zip 成功打包测试压缩包",
                   QString::fromLocal8Bit(pack.readAllStandardError()).toStdString());
            if (packed && QFileInfo::exists(archive)) {
                std::atomic_bool cancelled{false};
                int lastPercent = -1;
                QString outDir;
                QString error;
                const bool extracted = SevenZip::extract(
                    resourceRoot(), archive, temp.filePath(QStringLiteral("out")), &cancelled,
                    [&lastPercent](int p) { lastPercent = p; }, {}, &outDir, &error);
                expect(extracted, "SevenZip::extract 成功", error.toStdString());
                expect(lastPercent == 100, "进度最终到 100", std::to_string(lastPercent));
                if (extracted) {
                    QFile boot(outDir + QStringLiteral("/boot.img"));
                    expect(boot.open(QIODevice::ReadOnly), "解压出 boot.img");
                    expect(boot.readAll() == payloadA, "boot.img 内容一致");
                    boot.close();
                    QFile super(outDir + QStringLiteral("/images/super.img"));
                    expect(super.open(QIODevice::ReadOnly), "解压出 images/super.img");
                    expect(super.readAll() == payloadB, "super.img 内容一致");
                    QFileInfo outInfo(outDir);
                    expect(outInfo.fileName().startsWith(QStringLiteral("解压_")),
                           "输出目录命名为 解压_<时间>_<guid>", outInfo.fileName().toStdString());
                }
            }
        }
    }

    if (g_failures == 0) {
        std::cout << "root-sevenzip-tests: all checks passed\n";
        return 0;
    }
    std::cerr << "root-sevenzip-tests: " << g_failures << " check(s) failed\n";
    return 1;
}
