#include "kc/root/flow/FourthKernel.h"

#include "kc/root/Y700Resources.h"
#include "kc/root/img/BootImage.h"
#include "kc/root/img/Compression.h"
#include "kc/root/img/LkmPatcher.h"
#include "kc/root/img/RamdiskCpio.h"
#include "kc/security/Sha256.h"

#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QProcess>
#include <QStringList>

#include <algorithm>
#include <cstring>

namespace kc::root {

namespace {

constexpr qsizetype kBootPageSize = 4096;
constexpr int kKptoolsTimeoutMs = 120 * 1000;

/// 原版内核（root_system358.json 的 stock_kernel_sha256 / SPEC-AVB §0.3）。
const char* const kStockKernelSha256 =
    "55d1056dd3d11e8cb5ab069a6ccb041731a5d03daadcca6d611fe1f8b3952b05";
/// ksuinit / sukiinit（manifest.json 固定值，用于判断已有 LKM 补丁归属）。
const char* const kKsuInitSha256 =
    "365c66e5435a9ecdb3dbb23ceda2d9253568defeee3682af95220087094eff5d";
const char* const kSukiInitSha256 =
    "b49fff3252cdcd14bf80472becbd96c4f17028a632b364e8d455d335b94f1345";
/// dynamic_legacy_init.json 唯一一条历史补丁白名单（四条摘要全等才允许回滚）。
const char* const kLegacyImageSha256 =
    "d3cb6a5e3c35958570ec0a162ec3ef37382f7438980af90c60d2da4381390269";
const char* const kLegacyInitSha256 =
    "e015304bde4725e64c0c5f74ab97a957cef58436fb5b7b64fc032216898fc1ff";
const char* const kLegacyOriginalInitSha256 =
    "76ed01a22c2710bbeb7c7476845928b7e91e0137ff2307994e886d469dd854fd";
const char* const kLegacyModuleSha256 =
    "5933eca4ec82dacff4209745dd7228cf95352aef7423ba7434f8542bc848aa8c";
/// KernelPatch 在 arm64 内核里的标记（ASCII）。
constexpr char kKernelPatchMarker[] = "KP1158";

bool fail(QString* error, const QString& message)
{
    if (error) *error = message;
    return false;
}

QString sha256Hex(const QByteArray& data)
{
    return QString::fromLatin1(kc::crypto::sha256(data).toHex());
}

bool readWholeFile(const QString& path, QByteArray* out, QString* error)
{
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        return fail(error, QStringLiteral("读取修补文件失败：%1").arg(path));
    }
    *out = file.readAll();
    if (file.error() != QFileDevice::NoError) {
        return fail(error, QStringLiteral("读取修补文件失败：%1").arg(path));
    }
    return true;
}

bool writeWholeFile(const QString& path, const QByteArray& data, QString* error)
{
    QFile file(path);
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        return fail(error, QStringLiteral("写入会话文件失败：%1").arg(path));
    }
    if (file.write(data) != data.size()) {
        return fail(error, QStringLiteral("写入会话文件不完整：%1").arg(path));
    }
    return true;
}

void writeLe32(char* data, quint32 value)
{
    auto* p = reinterpret_cast<quint8*>(data);
    p[0] = static_cast<quint8>(value & 0xFFu);
    p[1] = static_cast<quint8>((value >> 8) & 0xFFu);
    p[2] = static_cast<quint8>((value >> 16) & 0xFFu);
    p[3] = static_cast<quint8>((value >> 24) & 0xFFu);
}

qint64 indexOfBytes(const QByteArray& haystack, const char* needle, qsizetype needleLength)
{
    if (needleLength <= 0 || haystack.size() < needleLength) return -1;
    const char* begin = haystack.constData();
    const char* found = std::search(begin, begin + haystack.size(), needle, needle + needleLength);
    if (found == begin + haystack.size()) return -1;
    return static_cast<qint64>(found - begin);
}

bool runKptools(const QString& kptoolsPath, const QStringList& arguments, int timeoutMs,
                const std::function<void(const QString&)>& log, QByteArray* output,
                QString* error)
{
    if (kptoolsPath.isEmpty() || !QFileInfo::exists(kptoolsPath)) {
        return fail(error, QStringLiteral("内置动态 Root 工具缺失或损坏：kptools.exe"));
    }

    QProcess process;
    process.setProgram(kptoolsPath);
    process.setArguments(arguments);
    // MSYS2 运行时 DLL 与 kptools.exe 同目录：工作目录固定为工具目录（与原工具一致）。
    process.setWorkingDirectory(QFileInfo(kptoolsPath).absolutePath());
    process.setProcessChannelMode(QProcess::MergedChannels);
    process.start();
    if (!process.waitForStarted(15000)) {
        return fail(error, QStringLiteral("kptools 无法启动：%1").arg(process.errorString()));
    }
    if (!process.waitForFinished(timeoutMs)) {
        process.kill();
        process.waitForFinished(5000);
        return fail(error, QStringLiteral(
                               "kptools 执行超时（%1 秒），已停止流程。刷写若已开始，保持 9008 "
                               "连接，不要直接重启。")
                               .arg(timeoutMs / 1000));
    }
    const QByteArray processOutput = process.readAll();
    if (log) {
        const QString text = QString::fromLocal8Bit(processOutput);
        for (const QString& line : text.split(QRegularExpression(QStringLiteral("[\\r\\n]+")),
                                              Qt::SkipEmptyParts)) {
            log(QStringLiteral("kptools: %1").arg(line.trimmed()));
        }
    }
    if (process.exitStatus() != QProcess::NormalExit || process.exitCode() != 0) {
        return fail(error, QStringLiteral("kptools 执行失败（退出码 %1）：%2")
                               .arg(process.exitCode())
                               .arg(QString::fromLocal8Bit(processOutput).trimmed().left(400)));
    }
    if (output) *output = processOutput;
    return true;
}

/// 用 dynamic_restore.json 的 44 条逐字节补丁把 kptools 还原结果补成原版内核。
bool applyDynamicRestore(const QByteArray& kernel, Y700Resources& resources,
                         const std::function<void(const QString&)>& log, QByteArray* out,
                         QString* error)
{
    QString resolveError;
    const QString path = resources.resolve(QStringLiteral("dynamic-root/dynamic_restore.json"),
                                           &resolveError);
    if (path.isEmpty()) {
        return fail(error, QStringLiteral("APatch 还原后的原始内核未匹配，停止操作"
                                         "（缺少 dynamic_restore.json：%1）")
                               .arg(resolveError));
    }
    QByteArray jsonBytes;
    if (!readWholeFile(path, &jsonBytes, error)) return false;
    QJsonParseError parseError{};
    const QJsonDocument document = QJsonDocument::fromJson(jsonBytes, &parseError);
    if (parseError.error != QJsonParseError::NoError || !document.isObject()) {
        return fail(error, QStringLiteral("dynamic_restore.json 格式无效。"));
    }
    const QJsonObject object = document.object();
    const qint64 length = static_cast<qint64>(object.value(QStringLiteral("length")).toDouble());
    const QString inputSha = object.value(QStringLiteral("input_sha256")).toString();
    const QString outputSha = object.value(QStringLiteral("output_sha256")).toString();
    const QJsonArray patches = object.value(QStringLiteral("patches")).toArray();

    QByteArray restored = kernel;
    if (length != restored.size() || inputSha != sha256Hex(restored)
        || outputSha != QString::fromLatin1(kStockKernelSha256) || patches.size() != 44) {
        return fail(error, QStringLiteral("APatch 还原后的原始内核未匹配，停止操作"));
    }
    for (const QJsonValue& value : patches) {
        const QJsonObject patch = value.toObject();
        const qint64 offset =
            static_cast<qint64>(patch.value(QStringLiteral("offset")).toDouble());
        const int before = patch.value(QStringLiteral("before")).toInt(-1);
        const int after = patch.value(QStringLiteral("after")).toInt(-1);
        if (offset < 0 || offset >= restored.size() || before < 0 || after < 0 || after > 255
            || static_cast<quint8>(restored.at(static_cast<qsizetype>(offset)))
                   != static_cast<quint8>(before)) {
            return fail(error, QStringLiteral("内核精确还原记录不一致"));
        }
        restored[static_cast<qsizetype>(offset)] = static_cast<char>(after);
    }
    if (sha256Hex(restored) != QString::fromLatin1(kStockKernelSha256)) {
        return fail(error, QStringLiteral("原始内核精确还原 SHA256 未通过，停止操作"));
    }
    if (log) {
        log(QStringLiteral("kptools 还原结果与官方原版内核仍有差异，已应用 dynamic_restore.json "
                           "的 44 条字节补丁并重新核对 SHA256。"));
    }
    if (out) *out = restored;
    return true;
}

/// 校验 APatch 补丁后的 KP1158 认证字段（BJ.cs:147-152）。
bool validateApatchKernel(const QByteArray& kernel, QString* error)
{
    const qint64 position =
        indexOfBytes(kernel, kKernelPatchMarker, static_cast<qsizetype>(sizeof(kKernelPatchMarker) - 1));
    if (position < 0) return fail(error, QStringLiteral("APatch 官方补丁认证字段不符"));
    const qsizetype base = static_cast<qsizetype>(position);
    if (base + 332 > kernel.size()) {
        return fail(error, QStringLiteral("APatch 官方补丁认证字段不符"));
    }
    static const quint8 kExpectedVersion[4] = { 0, 3, 13, 0 };
    for (int index = 0; index < 4; ++index) {
        if (static_cast<quint8>(kernel.at(base + 8 + index)) != kExpectedVersion[index]) {
            return fail(error, QStringLiteral("APatch 官方补丁认证字段不符"));
        }
    }
    for (qsizetype index = base + 232; index < base + 328; ++index) {
        if (kernel.at(index) != '\0') {
            return fail(error, QStringLiteral("APatch 官方补丁认证字段不符"));
        }
    }
    return true;
}

/// 判断 ramdisk 里是否已有历史 LKM 补丁；返回 true 表示「可以回滚」。
bool verifyLegacyLkmPatch(const QVector<CpioEntry>& entries, const QByteArray& originalInitBoot,
                          QString* error)
{
    const auto find = [&entries](const QString& name) -> const CpioEntry* {
        for (const CpioEntry& entry : entries) {
            if (entry.name == name) return &entry;
        }
        return nullptr;
    };
    const CpioEntry* init = find(QStringLiteral("init"));
    const CpioEntry* initReal = find(QStringLiteral("init.real"));
    const CpioEntry* module = find(QStringLiteral("kernelsu.ko"));
    if (!init || !initReal) {
        return fail(error, QStringLiteral("已有未知 init 修补，停止叠加修改"));
    }
    const QString initSha = sha256Hex(init->data);
    if (initSha == QString::fromLatin1(kKsuInitSha256)
        || initSha == QString::fromLatin1(kSukiInitSha256)) {
        return true; // 本工具自己的 LKM 补丁，可直接回滚
    }
    if (!module) return fail(error, QStringLiteral("已有未知 init 修补，停止叠加修改"));
    if (sha256Hex(originalInitBoot) != QString::fromLatin1(kLegacyImageSha256)
        || initSha != QString::fromLatin1(kLegacyInitSha256)
        || sha256Hex(initReal->data) != QString::fromLatin1(kLegacyOriginalInitSha256)
        || sha256Hex(module->data) != QString::fromLatin1(kLegacyModuleSha256)) {
        return fail(error, QStringLiteral("已有未知 init 修补，停止叠加修改"));
    }
    return true;
}

bool decompressCpioFromImage(const QByteArray& image, QVector<CpioEntry>* entries,
                             QString* error)
{
    BootImageInfo info;
    if (!parseBootImageHeader(image, &info, error)) return false;
    if (!info.isInitBoot()) {
        return fail(error, QStringLiteral("暂不支持此 init_boot 格式"));
    }
    const QByteArray compressed = bootImageRamdiskCompressed(image, info);
    if (compressed.isEmpty()) {
        return fail(error, QStringLiteral("暂不支持此 init_boot 格式"));
    }
    QByteArray cpio;
    if (!decompressRamdisk(compressed, &cpio, error)) return false;
    return parseNewcCpio(cpio, entries, error);
}

/// LKM 修补结果复核：init.real / init / kernelsu.ko 与其它条目都必须符合预期。
bool verifyLkmRawContent(const QByteArray& rawContent, const QByteArray& originalInitBoot,
                         const LkmPatchOutput& patch, QString* error)
{
    QVector<CpioEntry> patchedEntries;
    if (!decompressCpioFromImage(rawContent, &patchedEntries, error)) return false;
    QVector<CpioEntry> originalEntries;
    if (!decompressCpioFromImage(originalInitBoot, &originalEntries, error)) return false;

    const auto find = [](const QVector<CpioEntry>& entries, const QString& name) -> const CpioEntry* {
        for (const CpioEntry& entry : entries) {
            if (entry.name == name) return &entry;
        }
        return nullptr;
    };
    const CpioEntry* init = find(patchedEntries, QStringLiteral("init"));
    const CpioEntry* initReal = find(patchedEntries, QStringLiteral("init.real"));
    const CpioEntry* module = find(patchedEntries, QStringLiteral("kernelsu.ko"));
    if (!init || !initReal || !module || initReal->data != patch.originalInit
        || init->data != patch.loaderInit || module->data != patch.module) {
        return fail(error, QStringLiteral("生成镜像中的原始 init 或管理器模块不匹配。"));
    }

    // 除 init / init.real / kernelsu.ko 外的条目必须与原文一致（数量/顺序/名字/数据/13 字段）。
    QVector<CpioEntry> patchedOthers;
    for (const CpioEntry& entry : patchedEntries) {
        if (entry.name == QStringLiteral("init") || entry.name == QStringLiteral("init.real")
            || entry.name == QStringLiteral("kernelsu.ko")) {
            continue;
        }
        patchedOthers.append(entry);
    }
    QVector<CpioEntry> originalOthers;
    for (const CpioEntry& entry : originalEntries) {
        if (entry.name == QStringLiteral("init") || entry.name == QStringLiteral("init.real")
            || entry.name == QStringLiteral("kernelsu.ko")) {
            continue;
        }
        originalOthers.append(entry);
    }
    if (patchedOthers.size() != originalOthers.size()) {
        return fail(error, QStringLiteral("修补意外改变其他 ramdisk 条目。"));
    }
    for (qsizetype index = 0; index < patchedOthers.size(); ++index) {
        const CpioEntry& left = patchedOthers.at(index);
        const CpioEntry& right = originalOthers.at(index);
        if (left.name != right.name || left.data != right.data || left.fields != right.fields) {
            return fail(error, QStringLiteral("修补意外改变其他 ramdisk 条目。"));
        }
    }
    return true;
}

} // namespace

bool prepareFourthKernel(const QByteArray& bootImage, const RootManagerProfile& profile,
                         Y700Resources& resources, const QString& stageDir,
                         const std::function<void(const QString&)>& log,
                         FourthKernelOutput* out, QString* error)
{
    if (error) error->clear();
    if (out) *out = FourthKernelOutput{};

    BootImageInfo info;
    if (!parseBootImageHeader(bootImage, &info, error)) return false;
    // BH.cs B()：boot v4、无 ramdisk、无 boot 签名。
    if (info.headerVersion != 4 || info.kernelSize == 0 || info.ramdiskSize != 0
        || info.signatureSize != 0) {
        return fail(error, QStringLiteral("暂不支持此 boot 格式"));
    }
    QByteArray kernel = bootImageKernel(bootImage, info);
    if (kernel.isEmpty()) return fail(error, QStringLiteral("暂不支持此 boot 格式"));

    const QString originalSha = sha256Hex(kernel);
    const bool kernelWasPatched = originalSha != QString::fromLatin1(kStockKernelSha256);
    if (log) {
        log(QStringLiteral("boot 内核 SHA256：%1（原版内核 %2）")
                .arg(originalSha, kernelWasPatched ? QStringLiteral("不匹配，需要还原")
                                                   : QStringLiteral("匹配")));
    }

    if (kernelWasPatched) {
        const qint64 marker =
            indexOfBytes(kernel, kKernelPatchMarker,
                         static_cast<qsizetype>(sizeof(kKernelPatchMarker) - 1));
        if (marker < 0) {
            return fail(error, QStringLiteral(
                                   "实际内核二进制与内置驱动未验证匹配，停止修补；没有按版本名称猜测。"));
        }
        const QString kernelPath = QDir(stageDir).filePath(QStringLiteral("dynamic-kernel.bin"));
        const QString unpatchedPath =
            QDir(stageDir).filePath(QStringLiteral("dynamic-unpatched.bin"));
        if (!writeWholeFile(kernelPath, kernel, error)) return false;
        if (log) log(QStringLiteral("检测到 KernelPatch（KP1158），调用 kptools -u 还原原版内核…"));
        QStringList arguments;
        arguments << QStringLiteral("-u") << QStringLiteral("-i") << kernelPath
                  << QStringLiteral("-o") << unpatchedPath;
        if (profile.kptoolsPath.isEmpty()) {
            return fail(error, QStringLiteral("内置动态 Root 工具缺失或损坏：kptools.exe"));
        }
        if (!runKptools(profile.kptoolsPath, arguments, kKptoolsTimeoutMs, log, nullptr, error)) {
            return false;
        }
        QByteArray unpatched;
        if (!readWholeFile(unpatchedPath, &unpatched, error)) return false;
        if (sha256Hex(unpatched) != QString::fromLatin1(kStockKernelSha256)) {
            QByteArray restored;
            if (!applyDynamicRestore(unpatched, resources, log, &restored, error)) return false;
            unpatched = restored;
            writeWholeFile(unpatchedPath, unpatched, nullptr);
        } else if (log) {
            log(QStringLiteral("kptools -u 还原结果与官方原版内核 SHA256 一致。"));
        }
        kernel = unpatched;
    }

    bool bootChanged = kernelWasPatched;
    bool apatchPatched = false;
    if (profile.kind == RootManagerKind::APatch) {
        if (profile.kptoolsPath.isEmpty() || profile.kpimgPath.isEmpty()) {
            return fail(error, QStringLiteral("内置动态 Root 工具缺失或损坏：kptools.exe / kpimg"));
        }
        const QString kernelPath = QDir(stageDir).filePath(QStringLiteral("dynamic-kernel.bin"));
        const QString patchedPath = QDir(stageDir).filePath(QStringLiteral("dynamic-patched.bin"));
        if (!writeWholeFile(kernelPath, kernel, error)) return false;
        if (log) log(QStringLiteral("APatch：调用 kptools -p 给原版内核打 KP1158 补丁…"));
        QStringList arguments;
        arguments << QStringLiteral("-p") << QStringLiteral("-i") << kernelPath
                  << QStringLiteral("-k") << profile.kpimgPath << QStringLiteral("-o")
                  << patchedPath;
        if (!runKptools(profile.kptoolsPath, arguments, kKptoolsTimeoutMs, log, nullptr, error)) {
            return false;
        }
        QByteArray patched;
        if (!readWholeFile(patchedPath, &patched, error)) return false;
        if (!validateApatchKernel(patched, error)) return false;
        kernel = patched;
        bootChanged = true;
        apatchPatched = true;
        if (log) log(QStringLiteral("APatch 内核补丁认证字段核对通过。"));
    }

    if (out) {
        out->kernel = kernel;
        out->bootChanged = bootChanged;
        out->apatchPatched = apatchPatched;
    }
    return true;
}

bool buildFourthInitBootContent(const QByteArray& originalInitBoot,
                                const RootManagerProfile& profile,
                                const std::function<void(const QString&)>& log,
                                QByteArray* rawContent, QString* error)
{
    if (error) error->clear();
    if (rawContent) rawContent->clear();

    BootImageInfo info;
    if (!parseBootImageHeader(originalInitBoot, &info, error)) return false;
    if (!info.isInitBoot()) return fail(error, QStringLiteral("暂不支持此 init_boot 格式"));

    if (profile.kind == RootManagerKind::KernelSU || profile.kind == RootManagerKind::SukiSU) {
        LkmPatchOutput patch;
        if (!LkmPatcher::patchInitBoot(originalInitBoot, profile.initLoaderPath,
                                       profile.modulePath, &patch, error)) {
            return false;
        }
        if (!verifyLkmRawContent(patch.rawImage, originalInitBoot, patch, error)) return false;
        if (log) {
            log(QStringLiteral("已注入 LKM：init.real + %1 + kernelsu.ko（新 ramdisk %2 字节）。")
                    .arg(QFileInfo(profile.initLoaderPath).fileName())
                    .arg(patch.patchedRamdiskCompressed.size()));
        }
        if (rawContent) *rawContent = patch.rawImage;
        return true;
    }

    // APatch / 其它模式：只还原历史 LKM 补丁，不注入。
    QVector<CpioEntry> entries;
    if (!decompressCpioFromImage(originalInitBoot, &entries, error)) return false;

    bool hasInitReal = false;
    bool hasKernelModule = false;
    for (const CpioEntry& entry : entries) {
        if (entry.name == QStringLiteral("init.real")) hasInitReal = true;
        if (entry.name == QStringLiteral("kernelsu.ko")) hasKernelModule = true;
    }

    if (!hasInitReal) {
        if (hasKernelModule) {
            return fail(error, QStringLiteral("未知内核模块注入，停止修改"));
        }
        // 没有历史补丁：内容保持原样（header + 原压缩 ramdisk，逐字节不变）。
        const QByteArray compressed = bootImageRamdiskCompressed(originalInitBoot, info);
        if (rawContent) *rawContent = originalInitBoot.left(kBootPageSize) + compressed;
        return true;
    }

    if (!verifyLegacyLkmPatch(entries, originalInitBoot, error)) return false;
    if (log) log(QStringLiteral("检测到历史 LKM 补丁：还原 init.real → init，去掉 kernelsu.ko。"));

    QVector<CpioEntry> restored;
    bool renamed = false;
    for (CpioEntry entry : entries) {
        if (entry.name == QStringLiteral("init")) continue;
        if (entry.name == QStringLiteral("kernelsu.ko")) continue;
        if (entry.name == QStringLiteral("init.real")) {
            entry.name = QStringLiteral("init");
            renamed = true;
        }
        restored.append(entry);
    }
    if (!renamed) return fail(error, QStringLiteral("已有未知 init 修补，停止叠加修改"));

    const QByteArray cpio = buildNewcCpio(restored);
    const QByteArray originalCompressed = bootImageRamdiskCompressed(originalInitBoot, info);
    QByteArray compressed;
    switch (detectRamdiskCompression(originalCompressed)) {
    case RamdiskCompression::Gzip: compressed = compressGzip(cpio); break;
    case RamdiskCompression::Lz4Legacy: compressed = compressLz4Legacy(cpio); break;
    case RamdiskCompression::Unknown:
    default: return fail(error, QStringLiteral("暂不支持此 ramdisk 压缩格式"));
    }
    if (compressed.isEmpty()) return fail(error, QStringLiteral("ramdisk 压缩失败。"));

    QByteArray header = originalInitBoot.left(kBootPageSize);
    writeLe32(header.data() + 12, static_cast<quint32>(compressed.size()));
    if (rawContent) *rawContent = header + compressed;
    return true;
}

} // namespace kc::root
