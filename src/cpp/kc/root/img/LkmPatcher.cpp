#include "kc/root/img/LkmPatcher.h"

#include "kc/root/img/BootImage.h"
#include "kc/root/img/Compression.h"
#include "kc/root/img/RamdiskCpio.h"
#include "kc/security/Sha256.h"

#include <QFile>

#include <algorithm>
#include <cstring>
#include <limits>

// ─────────────────────────────────────────────────────────────────────────────
//  BH.cs 的 LKM 修补系列移植：
//    · A(P_0, aW, P_2, signOnly=true)      → patchInitBoot()
//    · 6 参 A(P_0, aW, P_2, ...)            → patchUnsignedInitBoot()
//    · A(P_0, string[] knownModulePaths)    → isAlreadyPatched()（五代 d()）
//    · 4 参 A() 的复验段                    → verifyUnsignedInitBoot()
//
//  与 C# 原实现的差异：C# 从**内嵌资源**里取 ksuinit/sukiinit/配套 ko/历史白名单
//  的 SHA256；这里没有资源层句柄，所以把资源清单（manifest.json）里固定的摘要
//  写成常量：dynamic-root/{ksuinit,sukiinit}、五代/无极配套两份 *-android16-6.12.ko，
//  以及 dynamic_legacy_init.json 唯一一条记录。资源换版时必须同步更新这些常量
//  （flows 侧会先过 manifest 校验，正常发布不会出现不一致）。
//  另外 patchUnsignedInitBoot 的预检认识「本机型两个 ko」，因此支持换管理器
//  （KernelSU↔SukiSU）重新 Root 时回滚旧补丁再打 —— 与 BH.cs d() 的口径一致。
// ─────────────────────────────────────────────────────────────────────────────

namespace kc::root {

namespace {

constexpr qint64 kMinInitBootSize = 8192;       ///< BH.cs：P_0.Length < 8192 无效
constexpr qint64 kMaxInitBootSize = 268435456;  ///< BH.cs：P_0.Length > 268435456 无效
constexpr int kBootHeaderSize = 4096;           ///< boot header v4 页大小
constexpr int kFieldCount = 13;

/// LKM 条目 mode：33256 = 0o100750（init），33188 = 0o100644（kernelsu.ko）。
constexpr qint32 kModeInitLoader = 33256;
constexpr qint32 kModeKernelModule = 33188;

const QString kEntryInit = QStringLiteral("init");
const QString kEntryInitReal = QStringLiteral("init.real");
const QString kEntryKernelModule = QStringLiteral("kernelsu.ko");

/// resources/y700root/dynamic-root/ksuinit（manifest.json 固定值）。
const QByteArray& ksuInitSha256()
{
    static const QByteArray digest =
        QByteArray::fromHex("365c66e5435a9ecdb3dbb23ceda2d9253568defeee3682af95220087094eff5d");
    return digest;
}

/// resources/y700root/dynamic-root/sukiinit（manifest.json 固定值）。
const QByteArray& sukiInitSha256()
{
    static const QByteArray digest =
        QByteArray::fromHex("b49fff3252cdcd14bf80472becbd96c4f17028a632b364e8d455d335b94f1345");
    return digest;
}

/// 五代/无极配套的两份 LKM 模块（gen5-root|wuji-root/*-android16-6.12.ko，
/// manifest.json 里两个目录的 ko 摘要相同）。BH.cs 的 d() 用「本机型两个 ko」
/// 识别已有补丁，所以换管理器（KernelSU↔SukiSU）重新 Root 时要同时认它们。
const QVector<QByteArray>& knownModelModuleDigests()
{
    static const QVector<QByteArray> digests{
        QByteArray::fromHex("7e25d68419d08535d35e3630d9f0ff1a08e97a7026d36e878991eecb13554d9f"),
        QByteArray::fromHex("0410c3b9112e9930f6434cdc4a6c354af1636e6fa0a948b063fd42706609046f")};
    return digests;
}

// dynamic_legacy_init.json 唯一一条历史补丁白名单（README/SPEC-FLOWS §5.5.7）。
// 命中这四条摘要才允许把旧 LKM 补丁回滚成原厂布局；否则拒绝叠加修改。
const QByteArray& legacyImageSha256()
{
    static const QByteArray digest =
        QByteArray::fromHex("d3cb6a5e3c35958570ec0a162ec3ef37382f7438980af90c60d2da4381390269");
    return digest;
}

const QByteArray& legacyInitSha256()
{
    static const QByteArray digest =
        QByteArray::fromHex("e015304bde4725e64c0c5f74ab97a957cef58436fb5b7b64fc032216898fc1ff");
    return digest;
}

const QByteArray& legacyOriginalInitSha256()
{
    static const QByteArray digest =
        QByteArray::fromHex("76ed01a22c2710bbeb7c7476845928b7e91e0137ff2307994e886d469dd854fd");
    return digest;
}

const QByteArray& legacyModuleSha256()
{
    static const QByteArray digest =
        QByteArray::fromHex("5933eca4ec82dacff4209745dd7228cf95352aef7423ba7434f8542bc848aa8c");
    return digest;
}

void fail(QString* error, const QString& text)
{
    if (error) *error = text;
}

quint16 readLe16(const char* p)
{
    const auto* b = reinterpret_cast<const quint8*>(p);
    return static_cast<quint16>(static_cast<quint16>(b[0])
                                | (static_cast<quint16>(b[1]) << 8));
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

QByteArray digestOf(const QByteArray& data)
{
    return kc::crypto::sha256(data);
}

int indexOfName(const QVector<CpioEntry>& entries, const QString& name)
{
    for (int i = 0; i < entries.size(); ++i) {
        if (entries.at(i).name == name) return i;
    }
    return -1;
}

bool isAarch64Elf(const QByteArray& data)
{
    if (data.size() < 64) return false;
    if (static_cast<quint8>(data.at(0)) != 0x7F) return false;
    if (std::memcmp(data.constData() + 1, "ELF", 3) != 0) return false;
    return readLe16(data.constData() + 18) == 183; // EM_AARCH64
}

bool readWholeFile(const QString& path, QByteArray* out, QString* error)
{
    if (!out) {
        fail(error, QStringLiteral("读取修补文件失败：输出参数为空"));
        return false;
    }
    out->clear();
    if (path.isEmpty()) {
        fail(error, QStringLiteral("读取修补文件失败：路径为空"));
        return false;
    }
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        fail(error, QStringLiteral("读取修补文件失败：") + path);
        return false;
    }
    *out = file.readAll();
    if (file.error() != QFileDevice::NoError) {
        fail(error, QStringLiteral("读取修补文件失败：") + path);
        return false;
    }
    return true;
}

/// BH.D(init_boot)：header v4 + kernel_size == 0，取压缩态 ramdisk 大小。
bool parseInitBootHeader(const QByteArray& image, quint32* ramdiskSize, QString* error)
{
    if (image.size() < kBootHeaderSize
        || std::memcmp(image.constData(), "ANDROID!", 8) != 0
        || readLe32(image.constData() + 40) != 4
        || readLe32(image.constData() + 8) != 0) {
        fail(error, QStringLiteral("暂不支持此 init_boot 格式"));
        return false;
    }
    const quint32 size = readLe32(image.constData() + 12);
    if (static_cast<quint64>(kBootHeaderSize) + static_cast<quint64>(size)
        > static_cast<quint64>(image.size())) {
        fail(error, QStringLiteral("init_boot ramdisk 越界"));
        return false;
    }
    if (ramdiskSize) *ramdiskSize = size;
    return true;
}

bool decompressInitBootRamdisk(const QByteArray& image, QByteArray* cpio, QString* error)
{
    quint32 ramdiskSize = 0;
    if (!parseInitBootHeader(image, &ramdiskSize, error)) return false;
    return decompressRamdisk(image.mid(kBootHeaderSize, static_cast<int>(ramdiskSize)), cpio,
                             error);
}

bool parseInitBootCpio(const QByteArray& image, QVector<CpioEntry>* entries, QString* error)
{
    QByteArray cpio;
    if (!decompressInitBootRamdisk(image, &cpio, error)) return false;
    return parseNewcCpio(cpio, entries, error);
}

/// 已有补丁识别的公共核心（BH.cs 的 d() / 4 参 A() 的 old != null 分支）：
///   · 没有 init.real → 返回 true 且 *patched = false（允许修补）；
///   · 有 init.real 但结构/版本不认识 → 返回 false，error 为 BH 原文案。
/// knownModulePaths 仅在确认「有 init.real + init 是 ksuinit/sukiinit」后才读取；
/// extraModuleDigests 是机型配套模块的内嵌摘要（BH 的 d() 认识本机型两个 ko）。
bool inspectExistingPatch(const QByteArray& initBoot, const QStringList& knownModulePaths,
                          const QVector<QByteArray>& extraModuleDigests, bool* patched,
                          QString* error)
{
    if (patched) *patched = false;

    QVector<CpioEntry> entries;
    if (!parseInitBootCpio(initBoot, &entries, error)) return false;

    const int initRealIndex = indexOfName(entries, kEntryInitReal);
    if (initRealIndex < 0) return true; // 没有 init.real → 未被本工具修补过

    const int initIndex = indexOfName(entries, kEntryInit);
    const int moduleIndex = indexOfName(entries, kEntryKernelModule);
    if (initIndex < 0 || moduleIndex < 0 || !isAarch64Elf(entries.at(initRealIndex).data)) {
        fail(error, QStringLiteral("五代已有 init 修补不属于可识别的配套 LKM。"));
        return false;
    }

    const QByteArray initDigest = digestOf(entries.at(initIndex).data);
    if (initDigest != ksuInitSha256() && initDigest != sukiInitSha256()) {
        fail(error, QStringLiteral("五代已有 LKM 版本未知，停止叠加修补。"));
        return false;
    }

    const QByteArray moduleDigest = digestOf(entries.at(moduleIndex).data);
    for (const QByteArray& known : extraModuleDigests) {
        if (known == moduleDigest) {
            if (patched) *patched = true;
            return true;
        }
    }
    for (const QString& path : knownModulePaths) {
        QByteArray knownBytes;
        if (!readWholeFile(path, &knownBytes, error)) return false;
        if (digestOf(knownBytes) == moduleDigest) {
            if (patched) *patched = true;
            return true;
        }
    }
    fail(error, QStringLiteral("五代已有 LKM 版本未知，停止叠加修补。"));
    return false;
}

} // namespace

bool LkmPatcher::patchUnsignedInitBoot(const QByteArray& originalInitBoot,
                                       const QString& initLoaderPath,
                                       const QString& modulePath, QByteArray* outImage,
                                       QString* error)
{
    if (error) error->clear();
    if (outImage) outImage->clear();

    // BH.cs 6 参 A() 入参校验（前缀在 C# 里按机型拼「五代」/「无极」，这里没有机型参数）。
    if (originalInitBoot.size() < kMinInitBootSize
        || originalInitBoot.size() > kMaxInitBootSize
        || initLoaderPath.isEmpty() || modulePath.isEmpty()) {
        fail(error, QStringLiteral("init_boot 长度或配套修补方案无效。"));
        return false;
    }

    // 已有补丁状态检查（BH.cs d()）：没有 init.real 时允许打；有未知补丁时写 error。
    // 额外带上五代/无极配套的两份 ko 摘要 —— BH 的 d() 认识「本机型两个 ko」，
    // 因此换管理器（KernelSU↔SukiSU）重新 Root 时可以先回滚旧补丁再打。
    QString stateError;
    bool alreadyPatched = false;
    if (!inspectExistingPatch(originalInitBoot, QStringList{modulePath},
                              knownModelModuleDigests(), &alreadyPatched, &stateError)) {
        fail(error, stateError);
        return false;
    }
    // alreadyPatched 为 true/false 都允许继续：patchInitBoot 内部会按 BH 规则回滚已知补丁。

    LkmPatchOutput patch;
    if (!patchInitBoot(originalInitBoot, initLoaderPath, modulePath, &patch, error)) {
        return false;
    }
    // BH.cs 5.2.3 第 9 步：压缩后的 ramdisk 必须留出 8192 字节余量。
    if (patch.patchedRamdiskCompressed.size() > originalInitBoot.size() - 8192) {
        fail(error, QStringLiteral("五代 init_boot 修补容量或模式无效。"));
        return false;
    }

    QByteArray assembled;
    if (!assembleUnsignedInitBoot(originalInitBoot, patch.rawImage, &assembled, error)) {
        return false;
    }
    if (!verifyUnsignedInitBoot(assembled, originalInitBoot, initLoaderPath, modulePath,
                               error)) {
        return false;
    }
    if (outImage) *outImage = assembled;
    return true;
}

bool LkmPatcher::patchInitBoot(const QByteArray& originalInitBoot,
                               const QString& initLoaderPath, const QString& modulePath,
                               LkmPatchOutput* out, QString* error)
{
    if (error) error->clear();
    if (!out) {
        fail(error, QStringLiteral("LKM 修补输出参数为空。"));
        return false;
    }
    *out = LkmPatchOutput{};

    QByteArray loaderBytes;
    QByteArray moduleBytes;
    if (!readWholeFile(initLoaderPath, &loaderBytes, error)) return false;
    if (!readWholeFile(modulePath, &moduleBytes, error)) return false;

    QVector<CpioEntry> entries;
    if (!parseInitBootCpio(originalInitBoot, &entries, error)) return false;

    const int initRealIndex = indexOfName(entries, kEntryInitReal);
    const int initIndex = indexOfName(entries, kEntryInit);
    const int effectiveInitIndex = initRealIndex >= 0 ? initRealIndex : initIndex;
    if (effectiveInitIndex < 0) {
        fail(error, QStringLiteral("原始 init 不是可核验的 AArch64 ELF，停止修补。"));
        return false;
    }
    const QByteArray originalInit = entries.at(effectiveInitIndex).data;
    if (!isAarch64Elf(originalInit)) {
        fail(error, QStringLiteral("原始 init 不是可核验的 AArch64 ELF，停止修补。"));
        return false;
    }

    if (initRealIndex >= 0) {
        // 已经打过补丁：只接受当前 ksuinit/sukiinit，或历史白名单里的组合。
        if (initIndex < 0) {
            fail(error, QStringLiteral("init_boot ramdisk 缺少 init 条目。"));
            return false;
        }
        const QByteArray currentInitDigest = digestOf(entries.at(initIndex).data);
        if (currentInitDigest != ksuInitSha256() && currentInitDigest != sukiInitSha256()) {
            const int moduleIndex = indexOfName(entries, kEntryKernelModule);
            const bool legacyMatched = moduleIndex >= 0
                && digestOf(originalInitBoot) == legacyImageSha256()
                && currentInitDigest == legacyInitSha256()
                && digestOf(originalInit) == legacyOriginalInitSha256()
                && digestOf(entries.at(moduleIndex).data) == legacyModuleSha256();
            if (!legacyMatched) {
                fail(error, QStringLiteral("已有未知 init 修补，停止叠加修改"));
                return false;
            }
        }
        // 还原成原厂布局：删掉新 init 与所有 kernelsu.ko，init.real 改回 init。
        entries.removeAt(initIndex);
        for (int i = entries.size() - 1; i >= 0; --i) {
            if (entries.at(i).name == kEntryKernelModule) entries.removeAt(i);
        }
        const int restoredIndex = indexOfName(entries, kEntryInitReal);
        if (restoredIndex < 0) {
            fail(error, QStringLiteral("已有未知 init 修补，停止叠加修改"));
            return false;
        }
        entries[restoredIndex].name = kEntryInit;
    } else if (indexOfName(entries, kEntryKernelModule) >= 0) {
        fail(error, QStringLiteral("未知内核模块注入，停止修改"));
        return false;
    }

    // LKM：原 init 改名为 init.real，在 TRAILER!!! 前依次插入 init（loader）与 kernelsu.ko。
    const int stockInitIndex = indexOfName(entries, kEntryInit);
    if (stockInitIndex < 0) {
        fail(error, QStringLiteral("原始 init 不是可核验的 AArch64 ELF，停止修补。"));
        return false;
    }
    entries[stockInitIndex].name = kEntryInitReal;

    qint64 maxIno = 0;
    for (const CpioEntry& entry : entries) {
        if (!entry.fields.isEmpty()) {
            maxIno = std::max<qint64>(maxIno, static_cast<qint64>(entry.fields.at(0)));
        }
    }
    qint64 nextIno = maxIno + 1;
    if (nextIno > std::numeric_limits<qint32>::max()) {
        fail(error, QStringLiteral("init_boot ramdisk ino 越界。"));
        return false;
    }

    CpioEntry loaderEntry;
    loaderEntry.fields = QVector<qint32>(kFieldCount, 0);
    loaderEntry.fields[0] = static_cast<qint32>(nextIno++);
    loaderEntry.fields[1] = kModeInitLoader;
    loaderEntry.fields[4] = 1; // nlink
    loaderEntry.name = kEntryInit;
    loaderEntry.data = loaderBytes;

    CpioEntry moduleEntry;
    moduleEntry.fields = QVector<qint32>(kFieldCount, 0);
    moduleEntry.fields[0] = static_cast<qint32>(nextIno++);
    moduleEntry.fields[1] = kModeKernelModule;
    moduleEntry.fields[4] = 1; // nlink
    moduleEntry.name = kEntryKernelModule;
    moduleEntry.data = moduleBytes;

    entries.insert(entries.size() - 1, loaderEntry);
    entries.insert(entries.size() - 1, moduleEntry);

    // 压缩格式跟随原镜像（BH.cs：看 init_boot[4096..4098] 是否 gzip 头）。
    const bool originalGzip = originalInitBoot.size() > 4098
        && static_cast<quint8>(originalInitBoot.at(4096)) == 0x1F
        && static_cast<quint8>(originalInitBoot.at(4097)) == 0x8B;
    const QByteArray cpio = buildNewcCpio(entries);
    const QByteArray compressed = originalGzip ? compressGzip(cpio) : compressLz4Legacy(cpio);
    if (compressed.isEmpty()) {
        fail(error, QStringLiteral("ramdisk 压缩失败。"));
        return false;
    }

    // header 保留原字节，只重写 ramdisk_size（signature_size 由上游清）。
    QByteArray header = originalInitBoot.left(kBootHeaderSize);
    writeLe32(header.data() + 12, static_cast<quint32>(compressed.size()));

    out->patchedRamdiskCompressed = compressed;
    out->rawImage = header + compressed;
    out->originalInit = originalInit;
    out->loaderInit = loaderBytes;
    out->module = moduleBytes;
    return true;
}

bool LkmPatcher::verifyUnsignedInitBoot(const QByteArray& patchedImage,
                                        const QByteArray& originalInitBoot,
                                        const QString& initLoaderPath,
                                        const QString& modulePath, QString* error)
{
    if (error) error->clear();

    // BH.cs 6 参 A() 的复验条件（顺序同 C# 的短路求值）。
    if (patchedImage.size() != originalInitBoot.size()) {
        fail(error, QStringLiteral("生成镜像中的原始 init 或管理器模块不匹配。"));
        return false;
    }
    // BH.cs 6 参 A() 的复验条件（顺序同 C# 的短路求值）：
    //   先把修补后镜像按 d() 口径识别一遍（认识本机型两个 ko 与两个 loader）。
    QString stateError;
    bool alreadyPatched = false;
    if (!inspectExistingPatch(patchedImage, QStringList{modulePath},
                              knownModelModuleDigests(), &alreadyPatched, &stateError)) {
        fail(error, stateError);
        return false;
    }
    if (!alreadyPatched) {
        fail(error, QStringLiteral("生成镜像中的原始 init 或管理器模块不匹配。"));
        return false;
    }

    QByteArray loaderBytes;
    QByteArray moduleBytes;
    if (!readWholeFile(initLoaderPath, &loaderBytes, error)) return false;
    if (!readWholeFile(modulePath, &moduleBytes, error)) return false;

    QVector<CpioEntry> originalEntries;
    QVector<CpioEntry> patchedEntries;
    if (!parseInitBootCpio(originalInitBoot, &originalEntries, error)) return false;
    if (!parseInitBootCpio(patchedImage, &patchedEntries, error)) return false;

    const int originalRealIndex = indexOfName(originalEntries, kEntryInitReal);
    const int originalInitIndex = indexOfName(originalEntries, kEntryInit);
    const int originalEffective =
        originalRealIndex >= 0 ? originalRealIndex : originalInitIndex;
    const int realIndex = indexOfName(patchedEntries, kEntryInitReal);
    const int initIndex = indexOfName(patchedEntries, kEntryInit);
    const int moduleIndex = indexOfName(patchedEntries, kEntryKernelModule);
    if (originalEffective < 0 || realIndex < 0 || initIndex < 0 || moduleIndex < 0) {
        fail(error, QStringLiteral("生成镜像中的原始 init 或管理器模块不匹配。"));
        return false;
    }

    if (patchedEntries.at(realIndex).data != originalEntries.at(originalEffective).data
        || digestOf(patchedEntries.at(initIndex).data) != digestOf(loaderBytes)
        || digestOf(patchedEntries.at(moduleIndex).data) != digestOf(moduleBytes)) {
        fail(error, QStringLiteral("生成镜像中的原始 init 或管理器模块不匹配。"));
        return false;
    }

    // 除 init / init.real / kernelsu.ko 外的条目：数量/顺序/名字/数据/13 字段都不许变。
    const auto isReplacedEntry = [](const QString& name) {
        return name == kEntryInit || name == kEntryInitReal || name == kEntryKernelModule;
    };
    QVector<const CpioEntry*> originalOthers;
    QVector<const CpioEntry*> patchedOthers;
    for (const CpioEntry& entry : originalEntries) {
        if (!isReplacedEntry(entry.name)) originalOthers.append(&entry);
    }
    for (const CpioEntry& entry : patchedEntries) {
        if (!isReplacedEntry(entry.name)) patchedOthers.append(&entry);
    }
    if (originalOthers.size() != patchedOthers.size()) {
        fail(error, QStringLiteral("修补意外改变其他 ramdisk 条目。"));
        return false;
    }
    for (int i = 0; i < originalOthers.size(); ++i) {
        if (originalOthers.at(i)->name != patchedOthers.at(i)->name
            || originalOthers.at(i)->data != patchedOthers.at(i)->data
            || originalOthers.at(i)->fields != patchedOthers.at(i)->fields) {
            fail(error, QStringLiteral("修补意外改变其他 ramdisk 条目。"));
            return false;
        }
    }
    return true;
}

bool LkmPatcher::isAlreadyPatched(const QByteArray& initBoot,
                                  const QStringList& knownModulePaths, QString* error)
{
    if (error) error->clear();
    bool patched = false;
    if (!inspectExistingPatch(initBoot, knownModulePaths, QVector<QByteArray>(), &patched,
                              error)) {
        return false;
    }
    return patched;
}

QStringList LkmPatcher::entryNames(const QByteArray& initBoot, QString* error)
{
    if (error) error->clear();
    QVector<CpioEntry> entries;
    if (!parseInitBootCpio(initBoot, &entries, error)) return {};
    QStringList names;
    names.reserve(static_cast<int>(entries.size()));
    for (const CpioEntry& entry : entries) names.append(entry.name);
    return names;
}

} // namespace kc::root
