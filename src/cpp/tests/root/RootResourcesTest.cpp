// ─────────────────────────────────────────────────────────────────────────────
//  kc::root::Y700Resources 单测
//
//  覆盖（SPEC-SUPPORT §1 / §2.2 / §2.3 + SPEC-FLOWS §1.1）：
//    · 真实随包资源目录：manifest schema=1、逐条 size+SHA256 resolve
//      （条数从 manifest.json 读，不硬编码：随包文件会增加）；
//    · 路径安全：.. / 绝对路径 / 盘符 / 空段 / 末尾点等一律拒绝；
//    · 篡改检测：同尺寸改一字节、截断（size 不符）、文件缺失；
//    · 清单结构错误：schema、重复条目、非法路径、坏 sha256/size、缺 files 等；
//    · resolveManagerAssets：四代/五代/无极 × KSU/SukiSU/APatch 的字段与报错；
//    · 原工具兼容回退（%ProgramFiles%\Y700Remote 的 bin\ 布局）映射与内嵌清单一致性；
//    · defaultRoot() / candidateRoots() / loadDefault() 的基本行为。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/root/Y700Resources.h"

#include <QByteArray>
#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QJsonValue>
#include <QString>
#include <QStringList>
#include <QTemporaryDir>
#include <QVector>

#include <iostream>

namespace {

int g_checks = 0;
int g_failures = 0;

void check(bool ok, const QString& what)
{
    ++g_checks;
    if (!ok) {
        ++g_failures;
        std::cerr << "FAIL: " << what.toStdString() << '\n';
    }
}

void section(const char* name)
{
    std::cout << "-- " << name << '\n';
}

QString cleanupPath(const QString& path)
{
    return QDir::cleanPath(QFileInfo(path).absoluteFilePath());
}

bool samePath(const QString& left, const QString& right)
{
    return cleanupPath(left).compare(cleanupPath(right), Qt::CaseInsensitive) == 0;
}

QString realResourceDir()
{
    return QString::fromUtf8(KC_Y700_RESOURCE_DIR);
}

bool writeBytes(const QString& path, const QByteArray& bytes)
{
    const QFileInfo info(path);
    if (!QDir().mkpath(info.absolutePath())) return false;
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) return false;
    const qint64 written = file.write(bytes);
    file.close();
    return written == bytes.size();
}

bool copyFileTo(const QString& source, const QString& destination)
{
    const QFileInfo info(destination);
    if (!QDir().mkpath(info.absolutePath())) return false;
    QFile::remove(destination);
    return QFile::copy(source, destination);
}

/// 同尺寸改一个字节（SHA256 必变，size 不变）。
bool corruptFirstByte(const QString& path)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadWrite)) return false;
    QByteArray bytes = file.readAll();
    if (bytes.isEmpty()) return false;
    bytes[0] = static_cast<char>(bytes.at(0) ^ 0x01);
    if (!file.seek(0)) return false;
    const bool ok = file.write(bytes) == bytes.size();
    file.close();
    return ok;
}

struct ManifestItem {
    QString path;
    qint64 size = 0;
    QString sha256;
};

/// 测试侧独立读 manifest.json；不复用被测实现，避免「自证」。
QVector<ManifestItem> readResourceManifest()
{
    QVector<ManifestItem> items;
    QFile file(realResourceDir() + QStringLiteral("/manifest.json"));
    if (!file.open(QIODevice::ReadOnly)) return items;
    const QJsonDocument document = QJsonDocument::fromJson(file.readAll());
    const QJsonArray files = document.object().value(QStringLiteral("files")).toArray();
    items.reserve(files.size());
    for (const QJsonValue& value : files) {
        const QJsonObject object = value.toObject();
        ManifestItem item;
        item.path = object.value(QStringLiteral("path")).toString();
        item.size = static_cast<qint64>(object.value(QStringLiteral("size")).toDouble());
        item.sha256 = object.value(QStringLiteral("sha256")).toString();
        items.append(item);
    }
    return items;
}

const ManifestItem* findItem(const QVector<ManifestItem>& items, const QString& path)
{
    for (const ManifestItem& item : items) {
        if (item.path == path) return &item;
    }
    return nullptr;
}

QByteArray makeManifestJson(const QVector<ManifestItem>& items, int schema = 1)
{
    QJsonArray files;
    for (const ManifestItem& item : items) {
        QJsonObject object;
        object.insert(QStringLiteral("path"), item.path);
        object.insert(QStringLiteral("size"), static_cast<double>(item.size));
        object.insert(QStringLiteral("sha256"), item.sha256);
        files.append(object);
    }
    QJsonObject root;
    root.insert(QStringLiteral("schema"), schema);
    root.insert(QStringLiteral("files"), files);
    return QJsonDocument(root).toJson(QJsonDocument::Compact);
}

struct LoadOutcome {
    bool ok = false;
    QString error;
    int entries = 0;
};

LoadOutcome loadTextAsManifest(const QByteArray& text)
{
    LoadOutcome outcome;
    QTemporaryDir directory;
    if (!directory.isValid()) {
        outcome.error = QStringLiteral("临时目录创建失败");
        return outcome;
    }
    if (!writeBytes(directory.path() + QStringLiteral("/manifest.json"), text)) {
        outcome.error = QStringLiteral("临时清单写入失败");
        return outcome;
    }
    kc::root::Y700Resources resources;
    outcome.ok = resources.load(directory.path(), &outcome.error);
    outcome.entries = resources.entryCount();
    return outcome;
}

} // namespace

int main(int argc, char** argv)
{
    QCoreApplication application(argc, argv);   // defaultRoot() 依赖 applicationDirPath()
    Q_UNUSED(application);

    using kc::root::RootManagerKind;
    using kc::root::RootManagerProfile;
    using kc::root::Y700Model;
    using kc::root::Y700Resources;

    const QString resourceDir = realResourceDir();
    const QVector<ManifestItem> items = readResourceManifest();
    // 条数以 manifest.json 为唯一权威（后续可能追加内嵌 JSON 等随包文件），只做下限保护。
    const int manifestCount = items.size();
    std::cout << "   manifest.json 条目数：" << manifestCount << '\n';

    // ── 1. 真实资源目录 ──────────────────────────────────────────────────────
    section("真实资源目录：加载 / 条目 / 全量 resolve");
    check(manifestCount >= 51, QStringLiteral("manifest.json 至少 51 条（实际 %1）").arg(manifestCount));
    check(QDir(resourceDir).exists(), QStringLiteral("资源目录存在：%1").arg(resourceDir));

    Y700Resources resources;
    QString error = QStringLiteral("sentinel");
    check(resources.load(resourceDir, &error),
          QStringLiteral("load(真实资源目录) 成功（%1）").arg(error));
    check(error.isEmpty(), QStringLiteral("load 成功时 error 为空（%1）").arg(error));
    check(resources.loaded(), QStringLiteral("loaded()"));
    check(resources.entryCount() == manifestCount,
          QStringLiteral("entryCount()==manifest 条数 %1（实际 %2）")
              .arg(manifestCount)
              .arg(resources.entryCount()));
    check(!resources.rootDir().isEmpty(), QStringLiteral("rootDir() 非空"));
    check(samePath(resources.rootDir(), resourceDir), QStringLiteral("rootDir() 等于请求目录"));

    check(resources.contains(QStringLiteral("gen5-root/efisp.efi")), QStringLiteral("contains(gen5-root/efisp.efi)"));
    check(resources.contains(QStringLiteral("gen5-root\\efisp.efi")),
          QStringLiteral("contains 接受反斜杠写法"));
    check(!resources.contains(QStringLiteral("gen5-root/not-here.ko")),
          QStringLiteral("contains 拒绝清单外路径"));
    check(!resources.contains(QStringLiteral("../loader.melf")),
          QStringLiteral("contains 拒绝路径穿越"));
    check(resources.entry(QStringLiteral("no-such-file")) == nullptr, QStringLiteral("entry(不存在) 返回 nullptr"));

    const kc::root::ResourceEntry* efisp = resources.entry(QStringLiteral("gen5-root/efisp.efi"));
    check(efisp != nullptr, QStringLiteral("entry(gen5-root/efisp.efi) 非空"));
    check(efisp != nullptr && efisp->size == 819200, QStringLiteral("efisp size==819200"));
    check(efisp != nullptr
              && efisp->sha256
                     == QStringLiteral("efaee06c95adb8fbd0539c646847ada01959339851d33cc1acfdb54e617687d4"),
          QStringLiteral("efisp SHA256 与规范一致"));

    QString firstProblem;
    int resolvedCount = 0;
    for (const ManifestItem& item : items) {
        QString resolveError;
        const QString absolute = resources.resolve(item.path, &resolveError);
        if (absolute.isEmpty()) {
            if (firstProblem.isEmpty()) firstProblem = item.path + QStringLiteral("：") + resolveError;
            continue;
        }
        ++resolvedCount;
        if (!QFileInfo::exists(absolute) && firstProblem.isEmpty()) {
            firstProblem = item.path + QStringLiteral("：返回路径不存在（") + absolute + QStringLiteral("）");
        }
        if (!samePath(absolute, resourceDir + QLatin1Char('/') + item.path) && firstProblem.isEmpty()) {
            firstProblem = item.path + QStringLiteral("：返回路径不是资源根下文件（") + absolute + QStringLiteral("）");
        }
    }
    check(firstProblem.isEmpty(), QStringLiteral("清单全部条目 resolve 成功：%1").arg(firstProblem));
    check(resolvedCount == manifestCount,
          QStringLiteral("全部 %1 条 resolve（实际 %2）").arg(manifestCount).arg(resolvedCount));
    std::cout << "   全量 resolve（含 size+SHA256）：" << resolvedCount << '/' << manifestCount << '\n';

    // 缓存：同一路径第二次 resolve 秒回且不报错
    error = QStringLiteral("sentinel");
    const QString cached = resources.resolve(QStringLiteral("gen5-root/efisp.efi"), &error);
    check(error.isEmpty() && samePath(cached, resourceDir + QStringLiteral("/gen5-root/efisp.efi")),
          QStringLiteral("缓存命中返回同一路径（%1）").arg(error));
    resources.clearCache();
    check(!resources.resolve(QStringLiteral("loader.melf"), &error).isEmpty()
              && error.isEmpty(),
          QStringLiteral("clearCache() 后重新校验成功"));

    // ── 2. 路径安全 ─────────────────────────────────────────────────────────
    section("路径安全：穿越 / 绝对路径 / 非法形态一律拒绝");
    const QStringList unsafePaths = {
        QString(),
        QStringLiteral("."),
        QStringLiteral(".."),
        QStringLiteral("../loader.melf"),
        QStringLiteral("gen5-root/../../loader.melf"),
        QStringLiteral("gen5-root/.."),
        QStringLiteral("/etc/passwd"),
        QStringLiteral("C:/Windows/win.ini"),
        QStringLiteral("C:loader.melf"),
        QStringLiteral("gen5-root//efisp.efi"),
        QStringLiteral("gen5-root/./efisp.efi"),
        QStringLiteral("gen5-root/efisp.efi."),
        QStringLiteral("gen5-root/efisp.efi "),
        QStringLiteral("gen5-root/efi:sp.efi"),
        QStringLiteral("gen5-root/<bad>.efi"),
    };
    for (const QString& path : unsafePaths) {
        QString resolveError;
        const QString absolute = resources.resolve(path, &resolveError);
        check(absolute.isEmpty() && resolveError.contains(QStringLiteral("Root 资源路径无效")),
              QStringLiteral("非法路径被拒绝：%1（%2）").arg(path, resolveError));
    }

    QString missingError;
    check(resources.resolve(QStringLiteral("gen5-root/not-in-manifest.bin"), &missingError).isEmpty(),
          QStringLiteral("清单外路径 resolve 失败"));
    check(missingError == QStringLiteral("Root 资源缺失：gen5-root/not-in-manifest.bin"),
          QStringLiteral("清单外路径报「缺失」：%1").arg(missingError));

    // ── 3. verifyAll ────────────────────────────────────────────────────────
    section("verifyAll 全量校验与进度回调");
    Y700Resources verifier;
    check(verifier.load(resourceDir, &error), QStringLiteral("verifyAll 用实例 load 成功（%1）").arg(error));
    QStringList failures;
    int progressCalls = 0;
    int lastDone = -1;
    int seenTotal = -1;
    bool monotonic = true;
    const bool allVerified = verifier.verifyAll(&failures, [&](int done, int total) {
        ++progressCalls;
        if (done <= lastDone) monotonic = false;
        lastDone = done;
        seenTotal = total;
    });
    check(allVerified, QStringLiteral("真实资源 verifyAll 返回 true"));
    check(failures.isEmpty(), QStringLiteral("真实资源 verifyAll 无失败项（%1）").arg(failures.join(QStringLiteral("；"))));
    check(progressCalls == manifestCount, QStringLiteral("进度回调 %1 次（实际 %2）").arg(manifestCount).arg(progressCalls));
    check(lastDone == manifestCount, QStringLiteral("最后一次 done==%1（实际 %2）").arg(manifestCount).arg(lastDone));
    check(seenTotal == manifestCount, QStringLiteral("total==%1（实际 %2）").arg(manifestCount).arg(seenTotal));
    check(monotonic, QStringLiteral("进度单调递增"));

    Y700Resources unloaded;
    QString unloadedError;
    check(unloaded.resolve(QStringLiteral("loader.melf"), &unloadedError).isEmpty()
              && unloadedError.contains(QStringLiteral("尚未加载")),
          QStringLiteral("未加载时 resolve 报「尚未加载」：%1").arg(unloadedError));
    QStringList unloadedFailures;
    check(!unloaded.verifyAll(&unloadedFailures), QStringLiteral("未加载时 verifyAll 返回 false"));
    check(unloadedFailures.size() == 1, QStringLiteral("未加载时 verifyAll 记录 1 条失败"));

    // ── 4. 篡改检测 ─────────────────────────────────────────────────────────
    section("篡改检测：同尺寸改字节 / 截断 / 缺失");
    const ManifestItem* sample = findItem(items, QStringLiteral("dynamic-root/aosp-test-avb.xml"));
    check(sample != nullptr, QStringLiteral("找到篡改样本条目（aosp-test-avb.xml）"));
    if (sample != nullptr) {
        QTemporaryDir tamperDir;
        check(tamperDir.isValid(), QStringLiteral("篡改测试临时目录创建成功"));
        const QString tamperRoot = cleanupPath(tamperDir.path());
        check(writeBytes(tamperRoot + QStringLiteral("/manifest.json"), makeManifestJson({*sample})),
              QStringLiteral("篡改测试 manifest 写入成功"));

        const QString target = tamperRoot + QLatin1Char('/') + sample->path;
        check(copyFileTo(resourceDir + QLatin1Char('/') + sample->path, target),
              QStringLiteral("篡改测试样本文件复制成功"));

        Y700Resources tamper;
        check(tamper.load(tamperRoot, &error) && tamper.entryCount() == 1,
              QStringLiteral("篡改测试目录 load 成功（%1）").arg(error));
        QString cleanError = QStringLiteral("sentinel");
        check(!tamper.resolve(sample->path, &cleanError).isEmpty(), QStringLiteral("篡改前 resolve 成功"));
        check(cleanError.isEmpty(), QStringLiteral("篡改前 resolve 无错误（%1）").arg(cleanError));

        // 同尺寸改一个字节 → SHA256 不符
        check(corruptFirstByte(target), QStringLiteral("同尺寸篡改一个字节"));
        Y700Resources hashTampered;
        check(hashTampered.load(tamperRoot, &error), QStringLiteral("篡改后重新 load 成功（%1）").arg(error));
        QString hashError;
        check(hashTampered.resolve(sample->path, &hashError).isEmpty(),
              QStringLiteral("SHA256 不符时 resolve 失败"));
        check(hashError
                  == QStringLiteral("Root 资源校验失败：%1（size 或 SHA256 不符）").arg(sample->path),
              QStringLiteral("SHA256 不符错误文案：%1").arg(hashError));

        // 截断一个字节 → size 不符
        check(copyFileTo(resourceDir + QLatin1Char('/') + sample->path, target),
              QStringLiteral("恢复样本文件"));
        check(QFile::resize(target, sample->size - 1), QStringLiteral("截断样本文件"));
        Y700Resources sizeTampered;
        check(sizeTampered.load(tamperRoot, &error), QStringLiteral("size 篡改后重新 load 成功（%1）").arg(error));
        QString sizeError;
        check(sizeTampered.resolve(sample->path, &sizeError).isEmpty(),
              QStringLiteral("size 不符时 resolve 失败"));
        check(sizeError == QStringLiteral("Root 资源校验失败：%1（size 或 SHA256 不符）").arg(sample->path),
              QStringLiteral("size 不符错误文案：%1").arg(sizeError));

        // 文件缺失
        check(QFile::remove(target), QStringLiteral("删除样本文件"));
        Y700Resources absent;
        check(absent.load(tamperRoot, &error), QStringLiteral("缺失文件时重新 load 成功（%1）").arg(error));
        QString absentError;
        check(absent.resolve(sample->path, &absentError).isEmpty(),
              QStringLiteral("文件缺失时 resolve 失败"));
        check(absentError == QStringLiteral("Root 资源缺失：%1").arg(sample->path),
              QStringLiteral("文件缺失错误文案：%1").arg(absentError));

        // ── 5. 清单结构错误 ────────────────────────────────────────────────
        section("清单结构错误：schema / 重复 / 非法路径 / 坏字段");
        const auto expectLoadFailure = [&](const QByteArray& text, const QString& keyword,
                                           const QString& label) {
            const LoadOutcome outcome = loadTextAsManifest(text);
            check(!outcome.ok, label + QStringLiteral("：load 返回 false"));
            check(outcome.ok || outcome.error.contains(keyword),
                  label + QStringLiteral("：错误文案含「%1」（实际：%2）").arg(keyword, outcome.error));
        };

        const LoadOutcome good = loadTextAsManifest(makeManifestJson({*sample}));
        check(good.ok && good.entries == 1,
              QStringLiteral("合法最小清单 load 成功（%1）").arg(good.error));

        expectLoadFailure(makeManifestJson({*sample}, 2), QStringLiteral("schema"),
                          QStringLiteral("schema=2 被拒绝"));
        expectLoadFailure(QByteArrayLiteral("{\"schema\":\"1\",\"files\":[]}"),
                          QStringLiteral("schema"), QStringLiteral("schema 非数字被拒绝"));
        expectLoadFailure(makeManifestJson({*sample, *sample}), QStringLiteral("重复"),
                          QStringLiteral("重名条目被拒绝"));

        ManifestItem broken = *sample;
        broken.path = QStringLiteral("dynamic-root/../evil.bin");
        expectLoadFailure(makeManifestJson({broken}), QStringLiteral("路径无效"),
                          QStringLiteral("清单路径含 .. 被拒绝"));
        broken = *sample;
        broken.path = QStringLiteral("C:/evil.bin");
        expectLoadFailure(makeManifestJson({broken}), QStringLiteral("路径无效"),
                          QStringLiteral("清单绝对路径被拒绝"));
        broken = *sample;
        broken.sha256 = QStringLiteral("zz");
        expectLoadFailure(makeManifestJson({broken}), QStringLiteral("sha256"),
                          QStringLiteral("坏 sha256 被拒绝"));
        broken = *sample;
        broken.size = 0;
        expectLoadFailure(makeManifestJson({broken}), QStringLiteral("size"),
                          QStringLiteral("size==0 被拒绝"));

        expectLoadFailure(QByteArrayLiteral("{\"schema\":1}"), QStringLiteral("files"),
                          QStringLiteral("缺 files 数组被拒绝"));
        expectLoadFailure(QByteArrayLiteral("{\"schema\":1,\"files\":[]}"), QStringLiteral("为空"),
                          QStringLiteral("空 files 被拒绝"));
        expectLoadFailure(QByteArrayLiteral("{"), QStringLiteral("格式无效"),
                          QStringLiteral("坏 JSON 被拒绝"));
        expectLoadFailure(QByteArrayLiteral("[]"), QStringLiteral("格式无效"),
                          QStringLiteral("根节点非对象被拒绝"));

        QTemporaryDir noManifestDir;
        check(noManifestDir.isValid(), QStringLiteral("空目录临时目录创建成功"));
        Y700Resources noManifest;
        QString noManifestError;
        check(!noManifest.load(noManifestDir.path(), &noManifestError)
                  && noManifestError.contains(QStringLiteral("未找到")),
              QStringLiteral("无 manifest 的普通目录被拒绝：%1").arg(noManifestError));
        check(!noManifest.loaded() && noManifest.entryCount() == 0,
              QStringLiteral("load 失败后状态清空"));
        check(!noManifest.load(QString(), &noManifestError)
                  && noManifestError.contains(QStringLiteral("为空")),
              QStringLiteral("空目录参数被拒绝：%1").arg(noManifestError));
        check(!noManifest.load(noManifestDir.path() + QStringLiteral("/nope"), &noManifestError)
                  && noManifestError.contains(QStringLiteral("不存在")),
              QStringLiteral("不存在目录被拒绝：%1").arg(noManifestError));
    }

    // ── 6. 原工具兼容回退 ───────────────────────────────────────────────────
    section("原工具兼容回退：bin 布局映射 + 内嵌清单");
    QTemporaryDir compatDir;
    check(compatDir.isValid(), QStringLiteral("兼容根临时目录创建成功"));
    const QString compatRoot = cleanupPath(compatDir.path());
    check(writeBytes(compatRoot + QStringLiteral("/loader.melf"),
                     QByteArrayLiteral("not-the-real-loader")),
          QStringLiteral("兼容根写入 loader.melf（触发原工具布局识别）"));
    const QString compatDynamic = compatRoot + QStringLiteral("/bin/dynamic-root/aosp-test-avb.xml");
    const QString compatGen5 =
        compatRoot + QStringLiteral("/bin/gen5-root/2.0.02.083/qsahara_device_programmer.xml");
    check(copyFileTo(resourceDir + QStringLiteral("/dynamic-root/aosp-test-avb.xml"), compatDynamic),
          QStringLiteral("兼容根复制 dynamic-root 小文件"));
    check(copyFileTo(
              resourceDir + QStringLiteral("/gen5-root/2.0.02.083/qsahara_device_programmer.xml"),
              compatGen5),
          QStringLiteral("兼容根复制 gen5-root 小文件"));

    Y700Resources compat;
    check(compat.load(compatRoot, &error),
          QStringLiteral("兼容根 load 成功（用内嵌清单）：%1").arg(error));
    check(compat.loaded(), QStringLiteral("兼容根 loaded()"));
    const int embeddedCount = compat.entryCount();
    check(embeddedCount >= 51 && embeddedCount <= manifestCount,
          QStringLiteral("兼容根 entryCount() 在 [51, manifest 条数] 内（实际 %1）").arg(embeddedCount));
    check(compat.contains(QStringLiteral("loader.melf"))
              && compat.contains(QStringLiteral("wuji-root/abl.img")),
          QStringLiteral("兼容根清单包含 loader.melf 与 wuji-root 资源"));

    // 内嵌清单只做交叉校验：manifest.json 是唯一权威；manifest 追加的仅随包文件
    // （原工具目录不存在）允许不在内嵌清单里，只打印差异、不阻塞。
    int sharedEntries = 0;
    QString metadataDrift;
    for (const ManifestItem& item : items) {
        const kc::root::ResourceEntry* compiled = compat.entry(item.path);
        if (compiled == nullptr) continue;   // 仅随包、原工具没有的文件
        ++sharedEntries;
        if (compiled->size != item.size || compiled->sha256 != item.sha256) {
            metadataDrift = item.path;
            break;
        }
    }
    check(metadataDrift.isEmpty(),
          QStringLiteral("内嵌兼容清单与 manifest.json 元数据一致（漂移：%1）").arg(metadataDrift));
    check(sharedEntries == embeddedCount,
          QStringLiteral("内嵌兼容清单没有 manifest.json 之外的多余条目（共享 %1 / 内嵌 %2）")
              .arg(sharedEntries)
              .arg(embeddedCount));
    std::cout << "   内嵌兼容清单 " << embeddedCount << " 条；manifest.json 中仅随包 "
              << (manifestCount - sharedEntries) << " 条（兼容回退不要求）\n";

    QString compatError;
    const QString mappedDynamic = compat.resolve(QStringLiteral("dynamic-root/aosp-test-avb.xml"), &compatError);
    check(!mappedDynamic.isEmpty() && compatError.isEmpty(),
          QStringLiteral("兼容根 resolve(dynamic-root/...) 成功：%1").arg(compatError));
    check(samePath(mappedDynamic, compatDynamic),
          QStringLiteral("dynamic-root 映射到 bin/dynamic-root（实际：%1）").arg(mappedDynamic));

    const QString mappedGen5 =
        compat.resolve(QStringLiteral("gen5-root/2.0.02.083/qsahara_device_programmer.xml"), &compatError);
    check(!mappedGen5.isEmpty() && samePath(mappedGen5, compatGen5),
          QStringLiteral("gen5-root 映射到 bin/gen5-root（实际：%1，%2）").arg(mappedGen5, compatError));

    check(compat.resolve(QStringLiteral("loader.melf"), &compatError).isEmpty(),
          QStringLiteral("兼容根 loader.melf 内容不符时 resolve 失败（内嵌清单校验生效）"));
    check(compatError.contains(QStringLiteral("校验失败")),
          QStringLiteral("兼容根 loader.melf 报「校验失败」：%1").arg(compatError));

    check(compat.resolve(QStringLiteral("dynamic-root/apatch.apk"), &compatError).isEmpty(),
          QStringLiteral("兼容根缺失文件 resolve 失败"));
    check(compatError == QStringLiteral("Root 资源缺失：dynamic-root/apatch.apk"),
          QStringLiteral("兼容根缺失文案：%1").arg(compatError));

    Y700Resources compatVerifier;
    check(compatVerifier.load(compatRoot, &error),
          QStringLiteral("兼容根 verifyAll 实例 load 成功（%1）").arg(error));
    QStringList compatFailures;
    int compatCalls = 0;
    int compatLastDone = 0;
    int compatTotal = 0;
    const bool compatAllOk = compatVerifier.verifyAll(&compatFailures, [&](int done, int total) {
        ++compatCalls;
        compatLastDone = done;
        compatTotal = total;
    });
    check(!compatAllOk, QStringLiteral("不完整的兼容根 verifyAll 返回 false"));
    // 兼容根里实际可校验的只有 aosp-test-avb.xml 与 gen5 qsahara 两个小文件；
    // 其余（含内容被换掉的 loader.melf）都会失败。
    const int compatExpectedFailures = compatVerifier.entryCount() - 2;
    check(compatFailures.size() == compatExpectedFailures,
          QStringLiteral("兼容根 verifyAll 失败 %1 项（实际 %2）")
              .arg(compatExpectedFailures)
              .arg(compatFailures.size()));
    check(compatCalls == compatVerifier.entryCount() && compatLastDone == compatVerifier.entryCount()
              && compatTotal == compatVerifier.entryCount(),
          QStringLiteral("兼容根 verifyAll 进度 (done,total) 计数正确"));
    bool hasMissingFailure = false;
    bool hasTamperFailure = false;
    for (const QString& failure : compatFailures) {
        if (failure.contains(QStringLiteral("缺失"))) hasMissingFailure = true;
        if (failure.contains(QStringLiteral("校验失败"))) hasTamperFailure = true;
    }
    check(hasMissingFailure && hasTamperFailure,
          QStringLiteral("兼容根失败项同时包含缺失与校验失败"));

    // 兼容根里已校验通过的真实小文件：同尺寸改一字节后必须被内嵌清单抓出
    check(corruptFirstByte(compatDynamic), QStringLiteral("篡改兼容根样本文件"));
    Y700Resources compatTampered;
    check(compatTampered.load(compatRoot, &error),
          QStringLiteral("篡改后兼容根重新 load 成功（%1）").arg(error));
    QString compatTamperError;
    check(compatTampered.resolve(QStringLiteral("dynamic-root/aosp-test-avb.xml"), &compatTamperError)
              .isEmpty(),
          QStringLiteral("兼容根篡改文件 resolve 失败"));
    check(compatTamperError
              == QStringLiteral("Root 资源校验失败：dynamic-root/aosp-test-avb.xml（size 或 SHA256 不符）"),
          QStringLiteral("兼容根篡改错误文案：%1").arg(compatTamperError));

    // ── 7. defaultRoot / candidateRoots ─────────────────────────────────────
    section("defaultRoot / candidateRoots / loadDefault");
    const QStringList candidates = Y700Resources::candidateRoots();
    bool allAbsolute = true;
    bool allDirectories = true;
    bool noDuplicates = true;
    for (int index = 0; index < candidates.size(); ++index) {
        if (!QDir::isAbsolutePath(candidates.at(index))) allAbsolute = false;
        if (!QFileInfo(candidates.at(index)).isDir()) allDirectories = false;
        for (int previous = 0; previous < index; ++previous) {
            if (samePath(candidates.at(index), candidates.at(previous))) noDuplicates = false;
        }
    }
    check(allAbsolute, QStringLiteral("候选目录全部为绝对路径"));
    check(allDirectories, QStringLiteral("候选目录全部真实存在"));
    check(noDuplicates, QStringLiteral("候选目录已去重"));

    const QString applicationDir = QCoreApplication::applicationDirPath();
    const QString bundledCandidate = applicationDir + QStringLiteral("/y700root");
    if (QFileInfo(bundledCandidate).isDir() && !candidates.isEmpty()) {
        check(samePath(candidates.first(), bundledCandidate),
              QStringLiteral("exe 旁 y700root 是第一个候选"));
    }
    const QString programFiles = qEnvironmentVariable("ProgramFiles");
    const QString originalToolDir = programFiles + QStringLiteral("/Y700Remote");
    if (!programFiles.isEmpty() && QFileInfo(originalToolDir).isDir()) {
        bool foundOriginalTool = false;
        for (const QString& candidate : candidates) {
            if (samePath(candidate, originalToolDir)) foundOriginalTool = true;
        }
        check(foundOriginalTool, QStringLiteral("原工具目录出现在候选里"));
    }

    const QString defaultRoot = Y700Resources::defaultRoot();
    if (defaultRoot.isEmpty()) {
        std::cout << "   （本机没有随包资源也没有原工具，跳过 defaultRoot 可用性检查）\n";
        Y700Resources noRoot;
        QString noRootError;
        check(!noRoot.loadDefault(&noRootError), QStringLiteral("无候选时 loadDefault 返回 false"));
        check(!noRootError.isEmpty(), QStringLiteral("无候选时 loadDefault 给出错误"));
    } else {
        check(QFileInfo(defaultRoot).isDir(), QStringLiteral("defaultRoot() 是已存在目录"));
        bool defaultInCandidates = false;
        for (const QString& candidate : candidates) {
            if (samePath(candidate, defaultRoot)) defaultInCandidates = true;
        }
        check(defaultInCandidates, QStringLiteral("defaultRoot() 在候选列表里"));
        const bool usable =
            QFileInfo(defaultRoot + QStringLiteral("/manifest.json")).isFile()
            || (QFileInfo(defaultRoot + QStringLiteral("/loader.melf")).isFile()
                && QFileInfo(defaultRoot + QStringLiteral("/bin/gen5-root")).isDir());
        check(usable, QStringLiteral("defaultRoot() 含 manifest.json 或原工具布局"));

        Y700Resources defaultResources;
        check(defaultResources.loadDefault(&error),
              QStringLiteral("loadDefault() 成功（%1）").arg(error));
        const bool defaultHasManifest = QFileInfo(defaultRoot + QStringLiteral("/manifest.json")).isFile();
        if (defaultHasManifest) {
            check(defaultResources.loaded() && defaultResources.entryCount() == manifestCount,
                  QStringLiteral("随包目录 loadDefault() 得到与 manifest.json 相同的 %1 条")
                      .arg(manifestCount));
        } else {
            check(defaultResources.loaded() && defaultResources.entryCount() >= 51,
                  QStringLiteral("原工具兼容根 loadDefault() 得到内嵌清单（%1 条）")
                      .arg(defaultResources.entryCount()));
        }
        check(samePath(defaultResources.rootDir(), defaultRoot),
              QStringLiteral("loadDefault() 选中 defaultRoot()"));
    }

    // ── 8. 管理器资产映射 ───────────────────────────────────────────────────
    section("resolveManagerAssets：四代 / 五代 / 无极 × 三种管理器");
    Y700Resources assets;
    check(assets.load(resourceDir, &error), QStringLiteral("管理器资产实例 load 成功（%1）").arg(error));

    const auto checkAsset = [&](const QString& path, const QString& suffix, const QString& label) {
        check(!path.isEmpty(), label + QStringLiteral("：路径非空"));
        check(QFileInfo(path).isFile(), label + QStringLiteral("：文件存在（%1）").arg(path));
        check(path.endsWith(suffix, Qt::CaseInsensitive),
              label + QStringLiteral("：文件名正确（%1）").arg(path));
    };

    RootManagerProfile profile;
    QString managerError;

    // 四代 KernelSU
    check(assets.resolveManagerAssets(Y700Model::Fourth, RootManagerKind::KernelSU, &profile,
                                     &managerError),
          QStringLiteral("四代 KernelSU resolve 成功（%1）").arg(managerError));
    check(profile.kind == RootManagerKind::KernelSU, QStringLiteral("四代 KSU kind"));
    check(profile.id == QStringLiteral("dynamic_ksu"), QStringLiteral("四代 KSU id"));
    check(profile.label == QStringLiteral("KernelSU 3.3.1 · LKM"), QStringLiteral("四代 KSU label"));
    check(profile.packageName == QStringLiteral("me.weishu.kernelsu"), QStringLiteral("四代 KSU 包名"));
    check(profile.mode == QStringLiteral("LKM"), QStringLiteral("四代 KSU mode"));
    check(profile.versionName == QStringLiteral("3.3.1"), QStringLiteral("四代 KSU versionName"));
    check(profile.versionCode == 32680, QStringLiteral("四代 KSU versionCode"));
    checkAsset(profile.initLoaderPath, QStringLiteral("dynamic-root/ksuinit"), QStringLiteral("四代 KSU init"));
    checkAsset(profile.modulePath, QStringLiteral("dynamic-root/ksu.ko"), QStringLiteral("四代 KSU ko"));
    checkAsset(profile.apkPath, QStringLiteral("dynamic-root/ksu.apk"), QStringLiteral("四代 KSU apk"));
    check(profile.kpimgPath.isEmpty() && profile.kptoolsPath.isEmpty(),
          QStringLiteral("四代 KSU 不需要 kpimg/kptools"));

    // 四代 SukiSU
    check(assets.resolveManagerAssets(Y700Model::Fourth, RootManagerKind::SukiSU, &profile,
                                     &managerError),
          QStringLiteral("四代 SukiSU resolve 成功（%1）").arg(managerError));
    check(profile.id == QStringLiteral("dynamic_suki"), QStringLiteral("四代 SukiSU id"));
    check(profile.label == QStringLiteral("SukiSU 4.2.0 · LKM"), QStringLiteral("四代 SukiSU label"));
    check(profile.packageName == QStringLiteral("com.sukisu.ultra"), QStringLiteral("四代 SukiSU 包名"));
    check(profile.versionName == QStringLiteral("4.2.0"), QStringLiteral("四代 SukiSU versionName"));
    check(profile.versionCode == 40900, QStringLiteral("四代 SukiSU versionCode"));
    checkAsset(profile.initLoaderPath, QStringLiteral("dynamic-root/sukiinit"), QStringLiteral("四代 SukiSU init"));
    checkAsset(profile.modulePath, QStringLiteral("dynamic-root/suki.ko"), QStringLiteral("四代 SukiSU ko"));
    checkAsset(profile.apkPath, QStringLiteral("dynamic-root/suki.apk"), QStringLiteral("四代 SukiSU apk"));

    // 四代 APatch
    check(assets.resolveManagerAssets(Y700Model::Fourth, RootManagerKind::APatch, &profile,
                                     &managerError),
          QStringLiteral("四代 APatch resolve 成功（%1）").arg(managerError));
    check(profile.kind == RootManagerKind::APatch, QStringLiteral("四代 APatch kind"));
    check(profile.id == QStringLiteral("dynamic_apatch"), QStringLiteral("四代 APatch id"));
    check(profile.label == QStringLiteral("APatch 11224"), QStringLiteral("四代 APatch label"));
    check(profile.packageName == QStringLiteral("me.bmax.apatch"), QStringLiteral("四代 APatch 包名"));
    check(profile.mode == QStringLiteral("APatch"), QStringLiteral("四代 APatch mode"));
    check(profile.versionName == QStringLiteral("11224"), QStringLiteral("四代 APatch versionName"));
    check(profile.versionCode == 11224, QStringLiteral("四代 APatch versionCode"));
    checkAsset(profile.apkPath, QStringLiteral("dynamic-root/apatch.apk"), QStringLiteral("四代 APatch apk"));
    checkAsset(profile.kpimgPath, QStringLiteral("dynamic-root/kpimg"), QStringLiteral("四代 APatch kpimg"));
    checkAsset(profile.kptoolsPath, QStringLiteral("dynamic-root/kptools.exe"),
               QStringLiteral("四代 APatch kptools"));
    check(profile.initLoaderPath.isEmpty() && profile.modulePath.isEmpty(),
          QStringLiteral("四代 APatch 不需要 init/ko"));

    // 五代 KernelSU / SukiSU
    check(assets.resolveManagerAssets(Y700Model::Gen5, RootManagerKind::KernelSU, &profile,
                                     &managerError),
          QStringLiteral("五代 KernelSU resolve 成功（%1）").arg(managerError));
    check(profile.id == QStringLiteral("gen5_ksu"), QStringLiteral("五代 KSU id"));
    check(profile.label == QStringLiteral("KernelSU 3.3.1 · LKM"), QStringLiteral("五代 KSU label"));
    check(profile.versionCode == 32680, QStringLiteral("五代 KSU versionCode"));
    checkAsset(profile.initLoaderPath, QStringLiteral("dynamic-root/ksuinit"), QStringLiteral("五代 KSU init"));
    checkAsset(profile.modulePath, QStringLiteral("gen5-root/ksu-android16-6.12.ko"),
               QStringLiteral("五代 KSU ko"));
    checkAsset(profile.apkPath, QStringLiteral("dynamic-root/ksu.apk"), QStringLiteral("五代 KSU apk"));

    check(assets.resolveManagerAssets(Y700Model::Gen5, RootManagerKind::SukiSU, &profile,
                                     &managerError),
          QStringLiteral("五代 SukiSU resolve 成功（%1）").arg(managerError));
    check(profile.id == QStringLiteral("gen5_suki"), QStringLiteral("五代 SukiSU id"));
    checkAsset(profile.modulePath, QStringLiteral("gen5-root/suki-android16-6.12.ko"),
               QStringLiteral("五代 SukiSU ko"));

    // 无极 KernelSU / SukiSU
    check(assets.resolveManagerAssets(Y700Model::Wuji, RootManagerKind::KernelSU, &profile,
                                     &managerError),
          QStringLiteral("无极 KernelSU resolve 成功（%1）").arg(managerError));
    check(profile.id == QStringLiteral("wuji_ksu"), QStringLiteral("无极 KSU id"));
    checkAsset(profile.modulePath, QStringLiteral("wuji-root/ksu-android16-6.12.ko"),
               QStringLiteral("无极 KSU ko"));

    check(assets.resolveManagerAssets(Y700Model::Wuji, RootManagerKind::SukiSU, &profile,
                                     &managerError),
          QStringLiteral("无极 SukiSU resolve 成功（%1）").arg(managerError));
    check(profile.id == QStringLiteral("wuji_suki"), QStringLiteral("无极 SukiSU id"));
    checkAsset(profile.modulePath, QStringLiteral("wuji-root/suki-android16-6.12.ko"),
               QStringLiteral("无极 SukiSU ko"));

    // 五代 / 无极 APatch：按规范原文拒绝
    check(!assets.resolveManagerAssets(Y700Model::Gen5, RootManagerKind::APatch, &profile,
                                      &managerError),
          QStringLiteral("五代 APatch 被拒绝"));
    check(managerError
              == QStringLiteral("五代 android16-6.12 先提供 KernelSU 与 SukiSU LKM；"
                                "APatch 当前配套内核修补尚未核验，未进入9008。"),
          QStringLiteral("五代 APatch 错误文案：%1").arg(managerError));
    check(profile.id.isEmpty() && profile.apkPath.isEmpty(),
          QStringLiteral("五代 APatch 失败后 out 被清空"));

    check(!assets.resolveManagerAssets(Y700Model::Wuji, RootManagerKind::APatch, &profile,
                                      &managerError),
          QStringLiteral("无极 APatch 被拒绝"));
    check(managerError
              == QStringLiteral("无极目前支持配套 KernelSU / SukiSU LKM；"
                                "APatch 尚未核验，未请求进入9008。"),
          QStringLiteral("无极 APatch 错误文案：%1").arg(managerError));

    // 未选择管理器 / 未选择机型 / 未加载
    check(!assets.resolveManagerAssets(Y700Model::Fourth, RootManagerKind::None, &profile,
                                      &managerError),
          QStringLiteral("未选择管理器被拒绝"));
    check(managerError == QStringLiteral("未选择支持的管理器。"),
          QStringLiteral("未选择管理器文案：%1").arg(managerError));
    check(!assets.resolveManagerAssets(Y700Model::Unknown, RootManagerKind::KernelSU, &profile,
                                      &managerError),
          QStringLiteral("未选择机型被拒绝"));
    check(managerError == QStringLiteral("未选择支持的机型。"),
          QStringLiteral("未选择机型文案：%1").arg(managerError));

    Y700Resources notLoaded;
    check(!notLoaded.resolveManagerAssets(Y700Model::Fourth, RootManagerKind::KernelSU, &profile,
                                         &managerError),
          QStringLiteral("未加载时管理器解析被拒绝"));
    check(managerError.contains(QStringLiteral("尚未加载")),
          QStringLiteral("未加载文案：%1").arg(managerError));

    // 清单存在但文件缺失：错误必须具体到文件
    QTemporaryDir sparseDir;
    check(sparseDir.isValid(), QStringLiteral("管理器缺失测试临时目录创建成功"));
    QVector<ManifestItem> sparseItems;
    for (const char* path : {"dynamic-root/ksuinit", "dynamic-root/ksu.ko", "dynamic-root/ksu.apk"}) {
        if (const ManifestItem* item = findItem(items, QString::fromUtf8(path))) sparseItems.append(*item);
    }
    check(sparseItems.size() == 3, QStringLiteral("管理器样本清单取到 3 条"));
    check(writeBytes(cleanupPath(sparseDir.path()) + QStringLiteral("/manifest.json"),
                     makeManifestJson(sparseItems)),
          QStringLiteral("管理器缺失测试 manifest 写入成功"));
    Y700Resources sparse;
    check(sparse.load(cleanupPath(sparseDir.path()), &error),
          QStringLiteral("管理器缺失测试目录 load 成功（%1）").arg(error));
    check(!sparse.resolveManagerAssets(Y700Model::Fourth, RootManagerKind::KernelSU, &profile,
                                      &managerError),
          QStringLiteral("管理器资产缺失时解析失败"));
    check(managerError == QStringLiteral("Root 资源缺失：dynamic-root/ksuinit"),
          QStringLiteral("管理器资产缺失文案：%1").arg(managerError));

    // ── 汇总 ────────────────────────────────────────────────────────────────
    std::cout << "== 共 " << g_checks << " 项断言，失败 " << g_failures << " 项\n";
    return g_failures == 0 ? 0 : 1;
}
