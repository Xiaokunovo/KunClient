#include "kc/root/flow/Y700DeviceCheck.h"

#include <QRegularExpression>

#include <algorithm>
#include <cstring>
#include <limits>

namespace kc::root {

namespace {

quint16 readU16(const QByteArray& data, qsizetype offset)
{
    const auto* p = reinterpret_cast<const uchar*>(data.constData() + offset);
    return static_cast<quint16>(p[0] | (p[1] << 8));
}

qint32 readI32(const QByteArray& data, qsizetype offset)
{
    return static_cast<qint32>(static_cast<quint32>(static_cast<uchar>(data.at(offset)))
                               | (static_cast<quint32>(static_cast<uchar>(data.at(offset + 1))) << 8)
                               | (static_cast<quint32>(static_cast<uchar>(data.at(offset + 2))) << 16)
                               | (static_cast<quint32>(static_cast<uchar>(data.at(offset + 3))) << 24));
}

bool fail(QString* error, const QString& message)
{
    if (error) *error = message;
    return false;
}

/// 每代的错误文案（照原工具逐字保留）。
struct LayoutTexts {
    QString rangeOutOfBounds;
    QString duplicateName;
    QString missingPartition;   ///< 含 %1 = 分区名
    QString overlap;
    QString efispCapacity;
    QString miscLun;
    QString ablCapacity;
    quint64 efispMinBytes = 0;
    quint64 efispMaxSectors = 16384;
    bool hasAbl = false;
};

LayoutTexts textsFor(Y700Model model)
{
    LayoutTexts texts;
    if (model == Y700Model::Wuji) {
        texts.rangeOutOfBounds = QStringLiteral("无极 GPT 分区超出有效范围。");
        texts.duplicateName = QStringLiteral("无极 GPT 存在重名分区。");
        texts.missingPartition = QStringLiteral("无极必需分区缺失：%1");
        texts.overlap = QStringLiteral("无极 GPT 分区越界或重叠。");
        texts.efispCapacity = QStringLiteral("无极 efisp 容量不匹配。");
        texts.miscLun = QStringLiteral("无极 misc 所在 LUN 不支持。");
        texts.ablCapacity = QStringLiteral("无极 ABL 分区大小不匹配。");
        texts.efispMinBytes = 200704;
        texts.hasAbl = true;
    } else {
        texts.rangeOutOfBounds = QStringLiteral("五代 GPT 分区超出有效范围。");
        texts.duplicateName = QStringLiteral("五代 GPT 存在跨 LUN 重名分区。");
        texts.missingPartition = QStringLiteral("五代必需分区缺失或重复：%1");
        texts.overlap = QStringLiteral("五代 GPT 范围越界或重叠。");
        texts.efispCapacity = QStringLiteral("五代 efisp 分区容量不符。");
        texts.miscLun = QStringLiteral("五代 misc 布局不支持，未授权写入。");
        texts.efispMinBytes = 819200;
        texts.hasAbl = false;
    }
    return texts;
}

} // namespace

// ── 必需分区 ────────────────────────────────────────────────────────────────

QStringList Y700DeviceCheck::gen5RequiredPartitions()
{
    return { QStringLiteral("boot_a"),          QStringLiteral("boot_b"),
             QStringLiteral("init_boot_a"),     QStringLiteral("init_boot_b"),
             QStringLiteral("vbmeta_a"),        QStringLiteral("vbmeta_b"),
             QStringLiteral("vbmeta_system_a"), QStringLiteral("vbmeta_system_b"),
             QStringLiteral("misc"),            QStringLiteral("efisp") };
}

QStringList Y700DeviceCheck::wujiRequiredPartitions()
{
    QStringList required = gen5RequiredPartitions();
    required << QStringLiteral("abl_a") << QStringLiteral("abl_b");
    return required;
}

quint64 Y700DeviceCheck::partitionBytes(const swt::edl::PartitionInfo& partition)
{
    return partition.sectorCount() * kGptSectorBytes;
}

const swt::edl::PartitionInfo* Y700DeviceCheck::uniquePartition(
    const QVector<swt::edl::PartitionInfo>& partitions, const QString& name)
{
    const swt::edl::PartitionInfo* found = nullptr;
    for (const swt::edl::PartitionInfo& partition : partitions) {
        if (partition.name != name) continue;
        if (found) return nullptr; // 重名
        found = &partition;
    }
    return found;
}

// ── GPT 布局校验 ────────────────────────────────────────────────────────────

bool Y700DeviceCheck::validateCommon(const GptSnapshot& gpt, const QStringList& required,
                                     Y700Model model, QString* error)
{
    const LayoutTexts texts = textsFor(model);
    const QVector<swt::edl::PartitionInfo>& partitions = gpt.partitions;
    if (partitions.isEmpty()) {
        return fail(error, QStringLiteral("GPT 分区表为空。"));
    }

    // 1) 每 LUN 的分区不得超出 GPT 的 last_usable（原工具在读取循环里立即校验）。
    for (const swt::edl::PartitionInfo& partition : partitions) {
        const GptLunImage* image = gpt.lunImage(partition.lun);
        if (!image) continue;
        const quint64 count = partition.sectorCount();
        if (partition.firstLba > image->lastUsable
            || count > image->lastUsable - partition.firstLba + 1) {
            return fail(error, texts.rangeOutOfBounds);
        }
    }

    // 2) 跨 LUN 不允许重名。
    QHash<QString, int> nameCounts;
    for (const swt::edl::PartitionInfo& partition : partitions) {
        ++nameCounts[partition.name];
    }
    for (auto it = nameCounts.constBegin(); it != nameCounts.constEnd(); ++it) {
        if (it.value() > 1) return fail(error, texts.duplicateName);
    }

    // 3) 必需分区各恰好 1 个。
    for (const QString& name : required) {
        if (nameCounts.value(name) != 1) {
            return fail(error, texts.missingPartition.arg(name));
        }
    }

    // 4) 每 LUN 内按 Start 排序后：Count != 0、不溢出、不重叠。
    QHash<quint32, QVector<swt::edl::PartitionInfo>> byLun;
    for (const swt::edl::PartitionInfo& partition : partitions) {
        byLun[partition.lun].push_back(partition);
    }
    for (auto it = byLun.begin(); it != byLun.end(); ++it) {
        QVector<swt::edl::PartitionInfo>& list = it.value();
        std::sort(list.begin(), list.end(),
                  [](const swt::edl::PartitionInfo& lhs, const swt::edl::PartitionInfo& rhs) {
                      return lhs.firstLba < rhs.firstLba;
                  });
        const quint64 max = std::numeric_limits<quint64>::max();
        for (qsizetype index = 0; index < list.size(); ++index) {
            const quint64 count = list.at(index).sectorCount();
            const quint64 start = list.at(index).firstLba;
            if (count == 0 || start > max - count
                || (index > 0 && list.at(index - 1).firstLba + list.at(index - 1).sectorCount()
                                      > start)) {
                return fail(error, texts.overlap);
            }
        }
    }

    // 5) efisp 容量：>= 最小字节数，且扇区数不超过 16384。
    const swt::edl::PartitionInfo* efisp = uniquePartition(partitions, QStringLiteral("efisp"));
    if (!efisp || partitionBytes(*efisp) < texts.efispMinBytes
        || efisp->sectorCount() > texts.efispMaxSectors) {
        return fail(error, texts.efispCapacity);
    }

    // 6) 无极：abl_a / abl_b 必须各恰好 1 MiB。
    if (texts.hasAbl) {
        for (const QString& name : { QStringLiteral("abl_a"), QStringLiteral("abl_b") }) {
            const swt::edl::PartitionInfo* abl = uniquePartition(partitions, name);
            if (!abl || partitionBytes(*abl) != 1048576) {
                return fail(error, texts.ablCapacity);
            }
        }
    }

    // 7) misc 必须在 LUN 0（--reset 的启动标记写法依赖该布局）。
    const swt::edl::PartitionInfo* misc = uniquePartition(partitions, QStringLiteral("misc"));
    if (!misc || misc->lun != 0) {
        return fail(error, texts.miscLun);
    }
    return true;
}

bool Y700DeviceCheck::validateGen5(const GptSnapshot& gpt, QString* error)
{
    return validateCommon(gpt, gen5RequiredPartitions(), Y700Model::Gen5, error);
}

bool Y700DeviceCheck::validateWuji(const GptSnapshot& gpt, QString* error)
{
    return validateCommon(gpt, wujiRequiredPartitions(), Y700Model::Wuji, error);
}

bool Y700DeviceCheck::validate(const GptSnapshot& gpt, Y700Model model, QString* error)
{
    if (model == Y700Model::Wuji) return validateWuji(gpt, error);
    if (model == Y700Model::Gen5) return validateGen5(gpt, error);
    return fail(error, QStringLiteral("未识别受支持的 Y700 机型，请重新选择；自动免解仅提供 Y700 机型。"));
}

Y700Model Y700DeviceCheck::detectFromGpt(const QVector<swt::edl::PartitionInfo>& partitions)
{
    auto hasAll = [&partitions](const QStringList& names) {
        for (const QString& name : names) {
            if (!uniquePartition(partitions, name)) return false;
        }
        return true;
    };
    if (hasAll(wujiRequiredPartitions())) return Y700Model::Wuji;
    if (hasAll(gen5RequiredPartitions())) return Y700Model::Gen5;
    return Y700Model::Unknown;
}

QString Y700DeviceCheck::crossModelMessage(Y700Model requested)
{
    switch (requested) {
    case Y700Model::Gen5:
        return QStringLiteral(
            "实际机型未确认为 Y700 五代 TB323FU，不能使用五代 efisp 和引导。");
    case Y700Model::Wuji:
        return QStringLiteral(
            "实际机型未确认为 TB324ZC，不能使用无极专用 ABL、EFI 和引导。");
    case Y700Model::Fourth:
        return QStringLiteral("尚未核验 TB322FC 身份，不能仅凭手动选择使用四代资源。");
    case Y700Model::Gen1:
    case Y700Model::Gen2:
    case Y700Model::Gen3:
        return QStringLiteral(
            "缺少本机型已核验的引导、免解 ABL 和内核适配资源，暂不能执行免解 Root。");
    case Y700Model::Unknown: break;
    }
    return QStringLiteral(
        "未识别受支持的 Y700 机型，请重新选择；自动免解仅提供 Y700 机型。");
}

bool Y700DeviceCheck::requireModel(Y700Model requested, const GptSnapshot& gpt, QString* error)
{
    if (requested != Y700Model::Gen5 && requested != Y700Model::Wuji) {
        return validate(gpt, requested, error);
    }

    QString detail;
    const bool ok = (requested == Y700Model::Wuji) ? validateWuji(gpt, &detail)
                                                   : validateGen5(gpt, &detail);
    if (ok) return true;

    // 布局校验失败时，如果 GPT 明显属于另一代（或根本不是这两代的布局），
    // 用「实际机型未确认」的文案立即停止（SPEC-FLOWS §6.2）。
    const swt::edl::PartitionInfo* efisp = uniquePartition(gpt.partitions, QStringLiteral("efisp"));
    const quint64 efispBytes = efisp ? partitionBytes(*efisp) : 0;
    if (requested == Y700Model::Gen5) {
        // 五代 efisp.efi 固定 819200 B，分区容量必然 >= 819200。
        if (efispBytes < 819200) return fail(error, crossModelMessage(requested));
    } else {
        // 无极 efisp 只需要 200704 B；>= 819200 是无极不会出现的容量。
        if (efispBytes > 200704 && efispBytes >= 819200
            && !uniquePartition(gpt.partitions, QStringLiteral("abl_a"))) {
            return fail(error, crossModelMessage(requested));
        }
    }

    if (error) *error = detail;
    return false;
}

// ── A/B 同系统校验 ──────────────────────────────────────────────────────────

bool Y700DeviceCheck::verifySameSystem(const QHash<QString, QString>& imageSha256,
                                       Y700Model model, QString* error)
{
    QString message;
    QVector<QPair<QString, QString>> pairs;
    switch (model) {
    case Y700Model::Fourth:
        // 四代（SPEC-FLOWS §6.3.3）：只比 vbmeta_system_a/b。
        message = QStringLiteral("A/B 底层系统不同，所选槽位不属于当前系统；未写入 Root。");
        pairs = { { QStringLiteral("vbmeta_system_a"), QStringLiteral("vbmeta_system_b") } };
        break;
    case Y700Model::Wuji:
        message = QStringLiteral("无极 A/B 启动链或系统不同，所选槽位与当前系统不匹配；未写入 Root。");
        pairs = { { QStringLiteral("boot_a"), QStringLiteral("boot_b") },
                  { QStringLiteral("vbmeta_system_a"), QStringLiteral("vbmeta_system_b") } };
        break;
    case Y700Model::Gen1:
    case Y700Model::Gen2:
    case Y700Model::Gen3:
    case Y700Model::Gen5:
    case Y700Model::Unknown:
        message = QStringLiteral("五代 A/B 启动链或系统不同，所选槽位与当前系统不匹配；未写入 Root。");
        pairs = { { QStringLiteral("boot_a"), QStringLiteral("boot_b") },
                  { QStringLiteral("vbmeta_system_a"), QStringLiteral("vbmeta_system_b") } };
        break;
    }
    for (const auto& pair : pairs) {
        const auto first = imageSha256.constFind(pair.first);
        const auto second = imageSha256.constFind(pair.second);
        if (first == imageSha256.constEnd() || second == imageSha256.constEnd()
            || first.value().isEmpty() || first.value() != second.value()) {
            return fail(error, message);
        }
    }
    return true;
}

// ── 资源结构校验 ────────────────────────────────────────────────────────────

bool Y700DeviceCheck::validateEfispEfi(const QByteArray& efi, Y700Model model, QString* error)
{
    const bool wuji = (model == Y700Model::Wuji);
    const QString message =
        wuji ? QStringLiteral("无极 EFI 格式或固定校验值不符。")
             : QStringLiteral("五代 EFI 文件长度、架构或校验不符。");
    const qint64 expectedSize = wuji ? 200704 : 819200;

    if (efi.size() != expectedSize || efi.size() < 128) return fail(error, message);

    const qint32 peOffset = readI32(efi, 60);
    if (peOffset < 64 || peOffset > efi.size() - 96) return fail(error, message);
    if (std::memcmp(efi.constData() + peOffset, "PE\0\0", 4) != 0) return fail(error, message);
    if (readU16(efi, peOffset + 4) != 0xAA64) return fail(error, message);        // ARM64
    if (!wuji && readU16(efi, peOffset + 24) != 0x020B) return fail(error, message); // PE32+
    if (readU16(efi, peOffset + 24 + 68) != 10) return fail(error, message);       // EFI Application
    return true;
}

bool Y700DeviceCheck::validateWujiAblImage(const QByteArray& abl, QString* error)
{
    const QString message = QStringLiteral("无极 ABL 容器或固定校验值不符。");
    if (abl.size() != 1048576 || abl.size() < 64) return fail(error, message);
    if (static_cast<uchar>(abl.at(0)) != 0x7F || std::memcmp(abl.constData() + 1, "ELF", 3) != 0) {
        return fail(error, message);
    }
    if (static_cast<uchar>(abl.at(4)) != 1 || static_cast<uchar>(abl.at(5)) != 1) {
        return fail(error, message); // ELF32 / 小端
    }
    if (readU16(abl, 18) != 40) return fail(error, message); // EM_ARM
    return true;
}

// ── ADB 身份校验 ────────────────────────────────────────────────────────────

bool Y700DeviceCheck::checkAdbIdentity(Y700Model model, const AdbIdentityFacts& facts,
                                       QString* error)
{
    const bool wuji = (model == Y700Model::Wuji);
    const QString expectedModel = wuji ? QStringLiteral("TB324ZC") : QStringLiteral("TB323FU");
    const QString needAndroid =
        wuji ? QStringLiteral("无极自动 Root 需要先进入 Android 并授权 USB 调试。")
             : QStringLiteral("五代自动 Root 需要在 Android 中授权 ADB 并识别实际设备。");
    const QString kernelMessage =
        wuji ? QStringLiteral("无极当前只内置 android16-6.12 的 KernelSU / SukiSU LKM；实际内核不匹配，"
                             "未请求进入9008。")
             : QStringLiteral("五代当前只内置 android16-6.12 的 KSU / SukiSU LKM；实际内核不匹配，"
                             "未请求重启或刷写。");
    const QString pageSizeMessage =
        wuji ? QStringLiteral("无极需要确认 4 KiB 内核页大小，未请求进入9008。")
             : QStringLiteral("五代当前配套 LKM 为 4 KiB 页大小；未确认实际页大小或为 16 KiB，"
                             "未请求重启或刷写。");
    const QString abiMessage = wuji ? QStringLiteral("无极内核架构不匹配。")
                                    : QStringLiteral("五代处理器架构不符合 AArch64 LKM。");

    const QRegularExpression recoveryMode(QStringLiteral("recovery|sideload"),
                                          QRegularExpression::CaseInsensitiveOption);
    if (!facts.valid || !facts.bootCompleted
        || recoveryMode.match(facts.bootMode).hasMatch()) {
        return fail(error, needAndroid);
    }

    // 所有型号类属性中出现的 TBxxx 必须是目标型号（防止跨机型误刷）。
    const QRegularExpression modelPattern(QStringLiteral("\\bTB[0-9]{3}[A-Z]{1,3}\\b"),
                                          QRegularExpression::CaseInsensitiveOption);
    bool hasForeignModel = false;
    for (const QString& value : facts.modelPropertyValues) {
        auto it = modelPattern.globalMatch(value);
        while (it.hasNext()) {
            const QString match = it.next().captured(0);
            if (match.compare(expectedModel, Qt::CaseInsensitive) != 0) {
                hasForeignModel = true;
                break;
            }
        }
        if (hasForeignModel) break;
    }
    if (hasForeignModel || facts.reported.compare(expectedModel, Qt::CaseInsensitive) != 0) {
        return fail(error, crossModelMessage(model));
    }

    const QRegularExpression kernelPattern(
        QStringLiteral("\\A6\\.12\\.[0-9]+-android16-[0-9]+(?:[-+].*)?\\z"));
    if (!kernelPattern.match(facts.kernelRelease).hasMatch()) {
        return fail(error, kernelMessage);
    }
    if (facts.pageSize != QStringLiteral("4096")) {
        return fail(error, pageSizeMessage);
    }
    if (!facts.cpuAbi.isEmpty() && facts.cpuAbi != QStringLiteral("arm64-v8a")) {
        return fail(error, abiMessage);
    }
    return true;
}

} // namespace kc::root
