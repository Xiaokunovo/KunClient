#include "kc/root/flow/FourthRestore.h"

#include "kc/root/Y700Resources.h"
#include "kc/root/avb/Avb.h"
#include "kc/root/avb/AvbKey.h"
#include "kc/root/flow/FourthAbl.h"
#include "kc/root/img/BootImage.h"
#include "kc/security/Sha256.h"

#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QStringList>

#include <algorithm>
#include <cstring>

namespace kc::root {

namespace {

const char* const kOemKeySha256 =
    "7b34b55104c8f0f48ae3763b1b20990aa9f8f5f0dffb838d7e31ef506c819281";
const char* const kTestKeySha256 =
    "7728e30f50bfa5cea165f473175a08803f6a8346642b5aa10913e9d9e6defef6";
constexpr int kMaxSearchDepth = 2;
constexpr int kMaxSearchDirs = 200;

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
        return fail(error, QStringLiteral("读取会话文件失败：%1").arg(path));
    }
    *out = file.readAll();
    if (file.error() != QFileDevice::NoError) {
        return fail(error, QStringLiteral("读取会话文件失败：%1").arg(path));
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

quint32 readBe32(const QByteArray& data, qsizetype at)
{
    const auto* p = reinterpret_cast<const quint8*>(data.constData() + at);
    return (static_cast<quint32>(p[0]) << 24) | (static_cast<quint32>(p[1]) << 16)
        | (static_cast<quint32>(p[2]) << 8) | static_cast<quint32>(p[3]);
}

quint64 readBe64(const QByteArray& data, qsizetype at)
{
    quint64 value = 0;
    const auto* p = reinterpret_cast<const quint8*>(data.constData() + at);
    for (int index = 0; index < 8; ++index) value = (value << 8) | p[index];
    return value;
}

struct VbmetaView {
    QByteArray vbmeta;
    qsizetype auxStart = 0;
};

struct DescriptorView {
    quint64 tag = 0;
    QByteArray raw;
    QString name;
};

bool makeVbmetaView(const QByteArray& vbmeta, VbmetaView* out, QString* error)
{
    if (!out || vbmeta.size() < 256 || !vbmeta.startsWith(QByteArrayLiteral("AVB0"))) {
        return fail(error, QStringLiteral("缺少 AVB 头"));
    }
    const quint64 authSize = readBe64(vbmeta, 12);
    const quint64 auxSize = readBe64(vbmeta, 20);
    if (authSize > 4096 || auxSize > 1048576
        || static_cast<quint64>(256) + authSize + auxSize
               > static_cast<quint64>(vbmeta.size())) {
        return fail(error, QStringLiteral("AVB 区域无效"));
    }
    const quint64 descriptorsOffset = readBe64(vbmeta, 96);
    const quint64 descriptorsSize = readBe64(vbmeta, 104);
    if (descriptorsOffset + descriptorsSize > auxSize) {
        return fail(error, QStringLiteral("AVB 描述符越界"));
    }
    out->vbmeta = vbmeta;
    out->auxStart = static_cast<qsizetype>(256 + authSize);
    return true;
}

bool walkDescriptors(const VbmetaView& view, QVector<DescriptorView>* out, QString* error)
{
    if (!out) return fail(error, QStringLiteral("AVB 描述符无效"));
    out->clear();
    const quint64 descriptorsOffset = readBe64(view.vbmeta, 96);
    const quint64 descriptorsSize = readBe64(view.vbmeta, 104);
    qsizetype pos = view.auxStart + static_cast<qsizetype>(descriptorsOffset);
    const qsizetype end =
        view.auxStart + static_cast<qsizetype>(descriptorsOffset + descriptorsSize);
    while (pos < end) {
        if (pos + 16 > end) return fail(error, QStringLiteral("AVB 描述符无效"));
        const quint64 tag = readBe64(view.vbmeta, pos);
        const quint64 following = readBe64(view.vbmeta, pos + 8);
        if (following > static_cast<quint64>(end - pos - 16)) {
            return fail(error, QStringLiteral("AVB 描述符无效"));
        }
        DescriptorView descriptor;
        descriptor.tag = tag;
        descriptor.raw = view.vbmeta.mid(pos, static_cast<qsizetype>(16 + following));
        if (tag == 2 && descriptor.raw.size() >= 132) {
            const quint32 nameLength = readBe32(descriptor.raw, 56);
            if (132 + static_cast<qint64>(nameLength) <= descriptor.raw.size()) {
                descriptor.name = QString::fromUtf8(descriptor.raw.mid(132, nameLength));
            }
        } else if (tag == 4 && descriptor.raw.size() >= 92) {
            const quint32 nameLength = readBe32(descriptor.raw, 20);
            if (92 + static_cast<qint64>(nameLength) <= descriptor.raw.size()) {
                descriptor.name = QString::fromUtf8(descriptor.raw.mid(92, nameLength));
            }
        }
        out->append(descriptor);
        pos += static_cast<qsizetype>(16 + following);
    }
    if (pos != end) return fail(error, QStringLiteral("AVB 描述符长度无效"));
    return true;
}

bool innerVbmetaOf(const QByteArray& image, QByteArray* out, QString* error)
{
    if (image.startsWith(QByteArrayLiteral("AVB0"))) {
        if (out) *out = image;
        return true;
    }
    const QByteArray vbmeta = extractVbmeta(image, error);
    if (vbmeta.isEmpty()) return false;
    if (out) *out = vbmeta;
    return true;
}

bool chainPublicKey(const DescriptorView& descriptor, QByteArray* out, QString* error)
{
    if (descriptor.tag != 4 || descriptor.raw.size() < 28) {
        return fail(error, QStringLiteral("AVB 链公钥长度不同"));
    }
    const quint32 nameLength = readBe32(descriptor.raw, 20);
    const quint32 keyLength = readBe32(descriptor.raw, 24);
    if (static_cast<quint64>(92) + nameLength + keyLength
        > static_cast<quint64>(descriptor.raw.size())) {
        return fail(error, QStringLiteral("AVB 链公钥长度不同"));
    }
    if (out) *out = descriptor.raw.mid(92 + nameLength, keyLength);
    return true;
}

/// root_stock_systems.json 的 inputs[]（boot/init_boot/vbmeta）与所选原包逐项比对。
bool matchStockSystem(Y700Resources& resources, const QHash<QString, QByteArray>& stockFiles,
                      const std::function<void(const QString&)>& log, QString* systemName)
{
    if (systemName) systemName->clear();
    QString resolveError;
    const QString path =
        resources.resolve(QStringLiteral("dynamic-root/root_stock_systems.json"), &resolveError);
    if (path.isEmpty()) {
        if (log) {
            log(QStringLiteral("root_stock_systems.json 不可用（%1），跳过内置原版哈希比对。")
                    .arg(resolveError));
        }
        return true;
    }
    QByteArray bytes;
    if (!readWholeFile(path, &bytes, nullptr)) return true;
    const QJsonDocument document = QJsonDocument::fromJson(bytes);
    if (!document.isArray()) return true;

    for (const QJsonValue& value : document.array()) {
        const QJsonObject entry = value.toObject();
        const QJsonArray inputs = entry.value(QStringLiteral("inputs")).toArray();
        if (inputs.isEmpty()) continue; // .358 等未收录逐文件哈希
        bool matched = true;
        for (const QJsonValue& inputValue : inputs) {
            const QJsonObject input = inputValue.toObject();
            const QString name = input.value(QStringLiteral("name")).toString();
            const qint64 size = static_cast<qint64>(input.value(QStringLiteral("length")).toDouble());
            const QString sha = input.value(QStringLiteral("sha256")).toString();
            const QByteArray data = stockFiles.value(name);
            if (data.isEmpty() || data.size() != size || sha256Hex(data) != sha) {
                matched = false;
                break;
            }
        }
        if (matched) {
            if (systemName) *systemName = entry.value(QStringLiteral("label")).toString();
            return true;
        }
    }
    if (log) {
        log(QStringLiteral("所选原包未命中内置原版哈希记录（该固件可能未收录），按 AVB 启动链"
                           "严格校验放行。"));
    }
    return true;
}

} // namespace

QStringList findFirmwareImages(const QString& directory, const QString& fileName)
{
    QStringList found;
    QDir root(directory);
    if (!root.exists() || fileName.isEmpty()) return found;

    QStringList queue{ root.absolutePath() };
    int depth = 0;
    int visited = 0;
    while (!queue.isEmpty() && depth <= kMaxSearchDepth && visited < kMaxSearchDirs) {
        QStringList next;
        for (const QString& path : queue) {
            if (++visited > kMaxSearchDirs) break;
            QDir dir(path);
            const QFileInfoList files = dir.entryInfoList(QDir::Files | QDir::NoSymLinks);
            for (const QFileInfo& info : files) {
                if (info.fileName().compare(fileName, Qt::CaseInsensitive) == 0) {
                    found.append(info.absoluteFilePath());
                }
            }
            const QStringList subDirs =
                dir.entryList(QDir::Dirs | QDir::NoDotAndDotDot | QDir::NoSymLinks);
            for (const QString& sub : subDirs) next.append(dir.filePath(sub));
        }
        queue = next;
        ++depth;
        if (found.size() > 1) break;
    }
    found.removeDuplicates();
    return found;
}

bool buildFourthRestorePlan(const FourthRestoreInput& input, Y700Resources& resources,
                            const QString& stageDir, FourthRestorePlan* plan, QString* error)
{
    if (error) error->clear();
    if (!plan) return fail(error, QStringLiteral("计划输出为空。"));
    *plan = FourthRestorePlan{};
    plan->slot = input.slot;
    const auto log = [&input](const QString& line) {
        if (input.log) input.log(line);
    };

    if (input.firmwareDir.trimmed().isEmpty()) {
        return fail(error, QStringLiteral(
                               "当前机型尚无已核验的原版恢复资源，不能使用四代镜像。请提供对应版本"
                               "的完整原包。"));
    }

    // ── 1) 原包文件定位 ─────────────────────────────────────────────────────
    const auto locate = [&](const QString& fileName, bool required) -> QString {
        const QStringList candidates = findFirmwareImages(input.firmwareDir, fileName);
        if (candidates.size() > 1) {
            fail(error, QStringLiteral("所选原包目录中存在多个 %1，无法确定使用哪一个。")
                            .arg(fileName));
            return {};
        }
        if (candidates.isEmpty()) {
            if (required) {
                fail(error, QStringLiteral("恢复原版需要选择已解压的原厂完整刷机包目录（缺少 %1）。")
                                .arg(fileName));
            }
            return {};
        }
        return candidates.first();
    };

    const QString bootPath = locate(QStringLiteral("boot.img"), true);
    if (bootPath.isEmpty()) return false;
    const QString initBootPath = locate(QStringLiteral("init_boot.img"), true);
    if (initBootPath.isEmpty()) return false;
    const QString vbmetaPath = locate(QStringLiteral("vbmeta.img"), true);
    if (vbmetaPath.isEmpty()) return false;
    const QString ablPath = locate(QStringLiteral("abl.img"), false);
    if (!ablPath.isEmpty() && error && !error->isEmpty()) return false;

    QByteArray stockBoot;
    QByteArray stockInitBoot;
    QByteArray stockVbmeta;
    QByteArray stockAbl;
    if (!readWholeFile(bootPath, &stockBoot, error)) return false;
    if (!readWholeFile(initBootPath, &stockInitBoot, error)) return false;
    if (!readWholeFile(vbmetaPath, &stockVbmeta, error)) return false;
    if (!ablPath.isEmpty() && !readWholeFile(ablPath, &stockAbl, error)) return false;

    // ── 2) 长度口径 ─────────────────────────────────────────────────────────
    const quint64 bootBytes = input.partitionBytes.value(QStringLiteral("boot"));
    const quint64 initBootBytes = input.partitionBytes.value(QStringLiteral("init_boot"));
    const quint64 vbmetaBytes = input.partitionBytes.value(QStringLiteral("vbmeta"));
    const quint64 ablBytes = input.partitionBytes.value(QStringLiteral("abl"));
    if (bootBytes == 0 || initBootBytes == 0 || vbmetaBytes == 0) {
        return fail(error, QStringLiteral("目标槽分区容量未知，未写入。"));
    }
    if (static_cast<quint64>(stockBoot.size()) != bootBytes) {
        return fail(error, QStringLiteral("所选原包的 boot.img 长度与目标分区不符（%1 / %2），"
                                         "未写入。")
                               .arg(stockBoot.size())
                               .arg(bootBytes));
    }
    if (static_cast<quint64>(stockInitBoot.size()) != initBootBytes) {
        return fail(error, QStringLiteral("所选原包的 init_boot.img 长度与目标分区不符（%1 / "
                                         "%2），未写入。")
                               .arg(stockInitBoot.size())
                               .arg(initBootBytes));
    }
    if (stockVbmeta.size() < 256
        || static_cast<quint64>(stockVbmeta.size()) > vbmetaBytes) {
        return fail(error, QStringLiteral("所选原包的 vbmeta.img 长度与目标分区不符（%1 / %2），"
                                         "未写入。")
                               .arg(stockVbmeta.size())
                               .arg(vbmetaBytes));
    }
    if (!stockAbl.isEmpty() && stockAbl.size() != 1048576) {
        return fail(error, QStringLiteral("所选原包的 abl.img 长度与目标分区不符（%1 / %2），"
                                         "未写入。")
                               .arg(stockAbl.size())
                               .arg(ablBytes));
    }

    // ── 3) 原包 vbmeta：公钥归属 + 自身验签 + 描述符 ────────────────────────
    VbmetaInfo vbmetaInfo;
    QByteArray vbmetaRaw;
    if (!Avb::parse(stockVbmeta, &vbmetaInfo, &vbmetaRaw, error)) return false;
    QByteArray keyBlob;
    if (!Avb::publicKeyBlob(vbmetaRaw, &keyBlob, error)) return false;
    const QString keyHash = Avb::publicKeySha256(keyBlob);
    if (keyHash != QString::fromLatin1(kOemKeySha256)
        && keyHash != QString::fromLatin1(kTestKeySha256)) {
        return fail(error, QStringLiteral("所选原包的 vbmeta 公钥不属于已核验的底层，未写入。"));
    }
    if (!Avb::verifySignature(vbmetaRaw, keyHash, error)) {
        return fail(error, QStringLiteral("所选原包的 vbmeta 签名无效，未写入。%1")
                               .arg(error ? *error : QString()));
    }

    VbmetaView view;
    if (!makeVbmetaView(vbmetaRaw, &view, error)) return false;
    QVector<DescriptorView> descriptors;
    if (!walkDescriptors(view, &descriptors, error)) return false;

    // 3.1 boot：内嵌 vbmeta 自洽 + 与顶层 boot 描述符（chain 或 hash）一致。
    BootImageInfo bootInfo;
    if (!parseBootImageHeader(stockBoot, &bootInfo, error)) {
        return fail(error, QStringLiteral("所选原包的 boot.img 不是受支持的 boot 格式，未写入。"));
    }
    if (bootInfo.headerVersion != 4 || bootInfo.ramdiskSize != 0) {
        return fail(error, QStringLiteral("所选原包的 boot.img 不是受支持的 boot 格式，未写入。"));
    }
    QByteArray stockBootInner;
    if (!innerVbmetaOf(stockBoot, &stockBootInner, error)) {
        return fail(error, QStringLiteral("所选原包的 boot.img 缺少 AVB footer，未写入。"));
    }
    if (!Avb::verifyHashDescriptor(stockBootInner, QStringLiteral("boot"), stockBoot, error)) {
        return fail(error, QStringLiteral("所选原包的 boot.img 与其内嵌 vbmeta 不匹配，未写入。"));
    }
    bool bootDescriptorFound = false;
    for (const DescriptorView& descriptor : descriptors) {
        if (descriptor.name != QStringLiteral("boot")) continue;
        bootDescriptorFound = true;
        if (descriptor.tag == 4) {
            QByteArray chainKey;
            if (!chainPublicKey(descriptor, &chainKey, error)) return false;
            QByteArray bootKey;
            if (!Avb::publicKeyBlob(stockBootInner, &bootKey, error)) return false;
            const QString chainSha = sha256Hex(chainKey);
            if (Avb::publicKeySha256(bootKey) != chainSha) {
                return fail(error, QStringLiteral("启动链公钥不匹配"));
            }
            if (!Avb::verifySignature(stockBootInner, chainSha, error)) {
                return fail(error, QStringLiteral("所选原包的 boot.img 签名与启动链不匹配，未写入。"));
            }
        } else if (descriptor.tag == 2) {
            if (!Avb::verifyHashDescriptor(vbmetaRaw, QStringLiteral("boot"), stockBoot, error)) {
                return fail(error, QStringLiteral("所选原包的 boot.img 与 vbmeta 不匹配，未写入。"));
            }
        }
    }
    if (!bootDescriptorFound) {
        return fail(error, QStringLiteral("所选原包的 vbmeta 缺少 boot 启动链描述符，未写入。"));
    }

    // 3.2 init_boot：必须是顶层 vbmeta 的 hash 描述符目标。
    if (!Avb::verifyHashDescriptor(vbmetaRaw, QStringLiteral("init_boot"), stockInitBoot, error)) {
        return fail(error, QStringLiteral("所选原包的 init_boot.img 与 vbmeta 不匹配，未写入。%1")
                               .arg(error ? *error : QString()));
    }

    // 3.3 其它 hash 描述符：用本机当前分区内容核验（证明这是本机对应版本的原包）。
    for (const DescriptorView& descriptor : descriptors) {
        if (descriptor.tag != 2) continue;
        if (descriptor.name == QStringLiteral("boot")
            || descriptor.name == QStringLiteral("init_boot")) {
            continue;
        }
        const QByteArray deviceData = input.deviceImages.value(descriptor.name);
        if (deviceData.isEmpty()) {
            return fail(error,
                        QStringLiteral("启动链哈希缺少输入分区：%1").arg(descriptor.name));
        }
        if (!Avb::verifyHashDescriptor(vbmetaRaw, descriptor.name, deviceData, error)) {
            return fail(error,
                        QStringLiteral("所选原包与本机启动链不一致（%1），未写入。%2")
                            .arg(descriptor.name, error ? *error : QString()));
        }
    }

    // 3.4 其它 chain 描述符：不写这些分区，能读到就校验，读不到明确记日志。
    for (const DescriptorView& descriptor : descriptors) {
        if (descriptor.tag != 4 || descriptor.name == QStringLiteral("boot")) continue;
        const QByteArray deviceData = input.deviceImages.value(descriptor.name);
        if (deviceData.isEmpty()) {
            if (input.log) {
                input.log(QStringLiteral("恢复流程不写 %1，跳过其链签名校验。").arg(descriptor.name));
            }
            continue;
        }
        QByteArray chainKey;
        if (!chainPublicKey(descriptor, &chainKey, error)) return false;
        QByteArray inner;
        if (!innerVbmetaOf(deviceData, &inner, error)) return false;
        if (!Avb::verifySignature(inner, sha256Hex(chainKey), error)) {
            return fail(error,
                        QStringLiteral("本机 %1 的启动链签名与所选原包 vbmeta 不一致，未写入。")
                            .arg(descriptor.name));
        }
    }
    if (input.log) {
        input.log(QStringLiteral("原包 vbmeta 核验通过（公钥 %1）。").arg(keyHash.left(16)));
    }

    // ── 4) 内置原版哈希记录比对（有则记录 systemName）──────────────────────
    QHash<QString, QByteArray> stockFiles;
    stockFiles.insert(QStringLiteral("boot"), stockBoot);
    stockFiles.insert(QStringLiteral("init_boot"), stockInitBoot);
    stockFiles.insert(QStringLiteral("vbmeta"), stockVbmeta);
    QString systemName;
    if (!matchStockSystem(resources, stockFiles, input.log, &systemName)) return false;
    plan->systemName = systemName;
    if (!systemName.isEmpty()) {
        log(QStringLiteral("原包命中内置原版记录：%1。").arg(systemName));
    }

    // ── 5) 可选 ABL：完整容器校验 + 与本机 ABL 同平台 ───────────────────────
    bool writeAbl = false;
    if (!stockAbl.isEmpty()) {
        if (!parseAblContainer(stockAbl, nullptr, error)) {
            return fail(error, QStringLiteral("所选原包的 abl.img 不是已核验的 ABL 容器，未写入。"
                                             "%1")
                                   .arg(error ? *error : QString()));
        }
        const QByteArray deviceAbl = input.deviceImages.value(QStringLiteral("abl"));
        if (deviceAbl.isEmpty()) {
            writeAbl = true;
            log(QStringLiteral("未读到本机 ABL，无法做平台比对；仍写入所选原包 ABL（已通过容器校验）。"));
        } else if (sha256Hex(deviceAbl) == sha256Hex(stockAbl)) {
            writeAbl = false;
            log(QStringLiteral("所选原包 ABL 与本机一致，跳过 abl 分区写入。"));
        } else {
            if (!proveAblSamePlatform(deviceAbl, stockAbl, error)) {
                return fail(error, QStringLiteral("所选原包的 ABL 与本机平台不匹配，未写入。%1")
                                       .arg(error ? *error : QString()));
            }
            writeAbl = true;
            log(QStringLiteral("所选原包 ABL 与本机同平台，纳入写入。"));
        }
    }

    // ── 6) 产物 ─────────────────────────────────────────────────────────────
    QStringList writtenParts = { QStringLiteral("boot"), QStringLiteral("init_boot"),
                                 QStringLiteral("vbmeta") };
    if (writeAbl) writtenParts.append(QStringLiteral("abl"));

    QHash<QString, QByteArray> outputs;
    outputs.insert(QStringLiteral("boot"), stockBoot);
    outputs.insert(QStringLiteral("init_boot"), stockInitBoot);
    outputs.insert(QStringLiteral("vbmeta"), stockVbmeta);
    outputs.insert(QStringLiteral("abl"), stockAbl);

    for (const QString& name : writtenParts) {
        const QByteArray data = outputs.value(name);
        const QString fileName = QStringLiteral("root_%1_%2.bin").arg(input.slot, name);
        const QString path = QDir(stageDir).filePath(fileName);
        if (!writeWholeFile(path, data, error)) return false;
        plan->filePaths.insert(name, path);
        plan->hashes.insert(name, sha256Hex(data));
        if (input.log) {
            input.log(QStringLiteral("已准备恢复镜像 %1（%2 字节，SHA256 %3）")
                          .arg(fileName)
                          .arg(data.size())
                          .arg(plan->hashes.value(name)));
        }
    }
    plan->writtenParts = writtenParts;
    return true;
}

} // namespace kc::root
