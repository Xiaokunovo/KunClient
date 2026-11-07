#include "kc/root/flow/GptSlot.h"

#include "kc/root/RootEdlSession.h"

#include <QDir>
#include <QFile>
#include <QHash>
#include <QSet>
#include <QUuid>

#include <algorithm>
#include <cstring>

namespace kc::root {

namespace {

// ── 小端读写 ────────────────────────────────────────────────────────────────
quint32 readU32(const QByteArray& data, qsizetype offset)
{
    const auto* p = reinterpret_cast<const uchar*>(data.constData() + offset);
    return static_cast<quint32>(p[0]) | (static_cast<quint32>(p[1]) << 8)
           | (static_cast<quint32>(p[2]) << 16) | (static_cast<quint32>(p[3]) << 24);
}

quint64 readU64(const QByteArray& data, qsizetype offset)
{
    return static_cast<quint64>(readU32(data, offset))
           | (static_cast<quint64>(readU32(data, offset + 4)) << 32);
}

void writeU32(QByteArray& data, qsizetype offset, quint32 value)
{
    auto* p = reinterpret_cast<uchar*>(data.data() + offset);
    p[0] = static_cast<uchar>(value & 0xFF);
    p[1] = static_cast<uchar>((value >> 8) & 0xFF);
    p[2] = static_cast<uchar>((value >> 16) & 0xFF);
    p[3] = static_cast<uchar>((value >> 24) & 0xFF);
}

bool allZero(const QByteArray& data, qsizetype offset, qsizetype length)
{
    for (qsizetype i = 0; i < length; ++i) {
        if (data.at(offset + i) != '\0') return false;
    }
    return true;
}

/// GPT 分区名：UTF-16LE @ +56，72 字节，去尾部 '\0'（原工具 TrimEnd('\0')）。
QString utf16Name(const QByteArray& data, qsizetype offset)
{
    QString name;
    name.reserve(36);
    for (qsizetype i = 0; i + 1 < 72; i += 2) {
        const quint16 value = static_cast<quint16>(static_cast<uchar>(data.at(offset + i))
                                                   | (static_cast<uchar>(data.at(offset + i + 1)) << 8));
        if (value == 0) break;
        name.append(QChar(value));
    }
    return name;
}

/// 与 swt::edl::GptParser 的输出形式保持一致（大写、无花括号）。
QString guidString(const QByteArray& data, qsizetype offset)
{
    QByteArray rfc = data.mid(offset, 16);
    if (rfc.size() != 16) return {};
    std::reverse(rfc.begin(), rfc.begin() + 4);
    std::reverse(rfc.begin() + 4, rfc.begin() + 6);
    std::reverse(rfc.begin() + 6, rfc.begin() + 8);
    return QUuid::fromRfc4122(rfc).toString(QUuid::WithoutBraces).toUpper();
}

bool setError(QString* error, const QString& message)
{
    if (error) *error = message;
    return false;
}

QString slotUpperLocal(const QString& slot)
{
    return slot.isEmpty() ? slot : slot.toUpper();
}

/// 校验 GPT 头（offset 起 4096 字节）：签名/版本/头长/保留字段/头 CRC。
/// 文案照原工具 BP.A(byte[], int)。
bool validateGptHeader(const QByteArray& image, qsizetype offset, QString* error)
{
    if (offset < 0 || offset + 4096 > image.size()
        || std::memcmp(image.constData() + offset, "EFI PART", 8) != 0
        || readU32(image, offset + 8) != 0x00010000) {
        return setError(error, QStringLiteral("槽位 GPT 头无效。"));
    }
    const quint32 headerSize = readU32(image, offset + 12);
    if (headerSize < 92 || headerSize > 4096 || readU32(image, offset + 20) != 0) {
        return setError(error, QStringLiteral("槽位 GPT 头格式不支持。"));
    }
    const quint32 storedCrc = readU32(image, offset + 16);
    QByteArray header = image.mid(offset, static_cast<qsizetype>(headerSize));
    std::memset(header.data() + 16, 0, 4);
    if (GptSlot::crc32(header.constData(), header.size()) != storedCrc) {
        return setError(error, QStringLiteral("槽位 GPT 头 CRC 错误。"));
    }
    return true;
}

/// 只写 Stage 内的排障产物（失败只记日志；不影响刷写判定）。
void writeArtifact(const QString& stageDir, const QString& name, const QByteArray& data,
                   const std::function<void(const QString&)>& log)
{
    if (stageDir.isEmpty()) return;
    QFile file(QDir(stageDir).filePath(name));
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        if (log) log(QStringLiteral("写入排障文件失败：%1").arg(name));
        return;
    }
    if (file.write(data) != data.size()) {
        if (log) log(QStringLiteral("写入排障文件不完整：%1").arg(name));
    }
}

} // namespace

// ── GptSnapshot ─────────────────────────────────────────────────────────────

const GptLunImage* GptSnapshot::lunImage(quint32 lun) const
{
    for (const GptLunImage& image : luns) {
        if (image.lun == lun) return &image;
    }
    return nullptr;
}

const swt::edl::PartitionInfo* GptSnapshot::find(const QString& name) const
{
    for (const swt::edl::PartitionInfo& partition : partitions) {
        if (partition.name == name) return &partition;
    }
    return nullptr;
}

// ── 槽位选择（Bp）纯函数 ─────────────────────────────────────────────────────

QStringList slotTargets(SlotTarget slotTarget)
{
    switch (slotTarget) {
    case SlotTarget::B: return { QStringLiteral("b") };
    case SlotTarget::Both: return { QStringLiteral("a"), QStringLiteral("b") };
    case SlotTarget::A: break;
    }
    return { QStringLiteral("a") };
}

QString targetSlotForCurrent(SlotTarget slotTarget, const QString& currentSlot)
{
    if (slotTarget == SlotTarget::Both) return currentSlot;
    return slotKey(slotTarget);
}

bool slotNeedsOtherSide(SlotTarget slotTarget, const QString& currentSlot)
{
    if (slotTarget == SlotTarget::Both) return true;
    return slotKey(slotTarget) != currentSlot;
}

QString writtenSlotsText(SlotTarget slotTarget)
{
    switch (slotTarget) {
    case SlotTarget::A: return QStringLiteral("A 槽");
    case SlotTarget::B: return QStringLiteral("B 槽");
    case SlotTarget::Both: return QStringLiteral("双槽 A + B");
    }
    return QStringLiteral("A 槽");
}

QString slotUpper(const QString& slot)
{
    return slot.isEmpty() ? slot : slot.toUpper();
}

// ── 构造 ────────────────────────────────────────────────────────────────────

GptSlot::GptSlot(RootEdlSession& session, QString stageDir, LogFn log)
    : m_session(session), m_stageDir(std::move(stageDir)), m_log(std::move(log))
{
}

// ── CRC32（反射版 0xEDB88320，与 zlib / 原工具一致）──────────────────────────

quint32 GptSlot::crc32(const char* data, qsizetype length)
{
    quint32 crc = 0xFFFFFFFFu;
    for (qsizetype i = 0; i < length; ++i) {
        crc ^= static_cast<uchar>(data[i]);
        for (int bit = 0; bit < 8; ++bit) {
            crc = (crc >> 1) ^ ((crc & 1u) ? 0xEDB88320u : 0u);
        }
    }
    return crc ^ 0xFFFFFFFFu;
}

int GptSlot::activePartitionNumber(const QString& slot)
{
    return slot.compare(QStringLiteral("b"), Qt::CaseInsensitive) == 0 ? 2 : 1;
}

// ── GPT 解析（A.b.A(byte[], int) 的严格版）──────────────────────────────────

bool GptSlot::parseLunImage(const QByteArray& raw, quint32 lun,
                            QVector<swt::edl::PartitionInfo>* partitions,
                            GptLunImage* lunImage, QString* error)
{
    if (raw.size() < kGptImageBytes
        || std::memcmp(raw.constData() + 4096, "EFI PART", 8) != 0) {
        return setError(error, QStringLiteral("LUN %1 GPT 签名无效。").arg(lun));
    }

    const quint32 headerSize = readU32(raw, 4096 + 12);
    const quint32 numEntries = readU32(raw, 4096 + 80);
    const quint32 entrySize = readU32(raw, 4096 + 84);
    const quint64 entriesLba = readU64(raw, 4096 + 72);
    if (headerSize < 92 || headerSize > 4096 || numEntries == 0 || numEntries > 128
        || entrySize != 128 || entriesLba != 2) {
        return setError(error, QStringLiteral("GPT 格式不受支持，停止刷写。"));
    }

    // 头 CRC（清零 +16..+19 后对 header_size 字节求 CRC32）。
    QByteArray header = raw.mid(4096, static_cast<qsizetype>(headerSize));
    const quint32 storedHeaderCrc = readU32(header, 16);
    std::memset(header.data() + 16, 0, 4);
    const quint32 entriesBytes = numEntries * entrySize;
    if (crc32(header.constData(), header.size()) != storedHeaderCrc
        || crc32(raw.constData() + 8192, static_cast<qsizetype>(entriesBytes))
               != readU32(raw, 4096 + 88)) {
        return setError(error, QStringLiteral("GPT CRC 校验失败。"));
    }

    QVector<swt::edl::PartitionInfo> list;
    list.reserve(static_cast<qsizetype>(numEntries));
    for (quint32 index = 0; index < numEntries; ++index) {
        const qsizetype offset = 8192 + static_cast<qsizetype>(index) * 128;
        if (allZero(raw, offset, 16)) continue;

        const QString name = utf16Name(raw, offset + 56);
        const quint64 firstLba = readU64(raw, offset + 32);
        const quint64 lastLba = readU64(raw, offset + 40);
        if (firstLba < 6 || lastLba < firstLba) {
            return setError(error, QStringLiteral("LUN %1 GPT 分区范围无效：%2 [%3, %4]。")
                                       .arg(lun)
                                       .arg(name)
                                       .arg(firstLba)
                                       .arg(lastLba));
        }

        swt::edl::PartitionInfo partition;
        partition.name = name;
        partition.typeGuid = guidString(raw, offset);
        partition.uniqueGuid = guidString(raw, offset + 16);
        partition.lun = lun;
        partition.firstLba = firstLba;
        partition.lastLba = lastLba;
        partition.attributes = readU64(raw, offset + 48);
        list.push_back(std::move(partition));
    }

    QSet<QString> seen;
    for (const swt::edl::PartitionInfo& partition : list) {
        if (seen.contains(partition.name)) {
            return setError(error, QStringLiteral("GPT 出现重复分区名。"));
        }
        seen.insert(partition.name);
    }

    if (partitions) *partitions = list;
    if (lunImage) {
        lunImage->lun = lun;
        lunImage->raw = raw;
        lunImage->lastLba = readU64(raw, 4096 + 32);
        lunImage->firstUsable = readU64(raw, 4096 + 40);
        lunImage->lastUsable = readU64(raw, 4096 + 48);
        lunImage->numEntries = numEntries;
        lunImage->entrySize = entrySize;
    }
    return true;
}

// ── 活动槽判定（SPEC-FLOWS §2.5.1）──────────────────────────────────────────

bool GptSlot::activeSlot(const QVector<swt::edl::PartitionInfo>& partitions,
                         QString* current, QString* error)
{
    const swt::edl::PartitionInfo* bootA = nullptr;
    const swt::edl::PartitionInfo* bootB = nullptr;
    for (const swt::edl::PartitionInfo& partition : partitions) {
        if (partition.name == QStringLiteral("boot_a")) bootA = &partition;
        if (partition.name == QStringLiteral("boot_b")) bootB = &partition;
    }
    if (!bootA || !bootB) {
        return setError(error, QStringLiteral("GPT 中 A/B 活动槽标记不明确，未写入。"));
    }

    const bool flagA = (bootA->attributes & kSlotActiveAttribute) != 0;
    const bool flagB = (bootB->attributes & kSlotActiveAttribute) != 0;
    if (flagA == flagB) {
        return setError(error, QStringLiteral("GPT 中 A/B 活动槽标记不明确，未写入。"));
    }
    const QString active = flagA ? QStringLiteral("a") : QStringLiteral("b");

    if ((flagA && (bootA->attributes & kSlotUnbootableAttribute) != 0)
        || (flagB && (bootB->attributes & kSlotUnbootableAttribute) != 0)) {
        return setError(error, QStringLiteral("当前槽位被标记为不可启动，停止 Root 更新。"));
    }

    // 所有 LUN（跳过 1/2 的 xbl 槽）的 _a/_b 配对必须与 boot 的活动标记一致。
    for (const swt::edl::PartitionInfo& partition : partitions) {
        if (!partition.name.endsWith(QLatin1String("_a"))) continue;
        if (partition.lun == 1 || partition.lun == 2) continue;

        QString partnerName = partition.name;
        partnerName[partnerName.size() - 1] = QLatin1Char('b');
        const swt::edl::PartitionInfo* partner = nullptr;
        for (const swt::edl::PartitionInfo& candidate : partitions) {
            if (candidate.name == partnerName) {
                partner = &candidate;
                break;
            }
        }
        if (!partner || partner->lun != partition.lun
            || ((partition.attributes & kSlotActiveAttribute) != 0) != flagA
            || ((partner->attributes & kSlotActiveAttribute) != 0) != flagB) {
            return setError(error, QStringLiteral("GPT 槽位标记不一致：%1，未写入。")
                                       .arg(partition.name));
        }
    }

    if (current) *current = active;
    return true;
}

bool GptSlot::imagesEqual(const QVector<GptLunImage>& a, const QVector<GptLunImage>& b,
                          const QString& mismatchMessage, QString* error)
{
    if (a.size() != b.size()) return setError(error, mismatchMessage);
    for (const GptLunImage& image : a) {
        const GptLunImage* other = nullptr;
        for (const GptLunImage& candidate : b) {
            if (candidate.lun == image.lun) {
                other = &candidate;
                break;
            }
        }
        if (!other || other->raw != image.raw) return setError(error, mismatchMessage);
    }
    return true;
}

// ── 读 GPT ──────────────────────────────────────────────────────────────────

bool GptSlot::readLuns(QVector<GptLunImage>* out, QString* error)
{
    if (!m_session.isConnected()) {
        return setError(error, QStringLiteral("9008 会话尚未连接，未读取 GPT。"));
    }
    if (m_session.sectorSize() != 0 && m_session.sectorSize() != kGptSectorBytes) {
        return setError(error, QStringLiteral("分区扇区大小不是 4096，未写入。"));
    }

    out->clear();
    for (quint32 lun = 0; lun < kGptLunCount; ++lun) {
        QByteArray raw;
        QString ioError;
        if (!m_session.readRegion(0, kGptSectorsPerLun, lun, &raw, &ioError)) {
            return setError(error, ioError.isEmpty()
                                       ? QStringLiteral("读取 LUN %1 GPT 失败。").arg(lun)
                                       : ioError);
        }
        if (raw.size() != kGptImageBytes) {
            return setError(error, QStringLiteral("LUN %1 GPT 回读长度不符。").arg(lun));
        }
        GptLunImage image;
        if (!parseLunImage(raw, lun, nullptr, &image, error)) return false;
        out->push_back(std::move(image));
    }
    return true;
}

bool GptSlot::readSnapshot(QString* error)
{
    m_snapshot = GptSnapshot{};
    m_current.clear();
    m_prepared = false;
    m_disks.clear();

    QVector<GptLunImage> luns;
    if (!readLuns(&luns, error)) return false;

    QVector<swt::edl::PartitionInfo> all;
    for (const GptLunImage& image : luns) {
        QVector<swt::edl::PartitionInfo> partitions;
        if (!parseLunImage(image.raw, image.lun, &partitions, nullptr, error)) return false;
        all += partitions;
        writeArtifact(m_stageDir, QStringLiteral("root_gpt_%1.bin").arg(image.lun), image.raw,
                      m_log);
    }
    m_snapshot.luns = luns;
    m_snapshot.partitions = all;
    return true;
}

bool GptSlot::verifyUnchanged(const QString& artifactPrefix, const QString& mismatchMessage,
                              QString* error)
{
    if (m_snapshot.isEmpty()) {
        return setError(error, QStringLiteral("尚未读取 GPT，无法复核。"));
    }
    QVector<GptLunImage> fresh;
    if (!readLuns(&fresh, error)) return false;
    for (const GptLunImage& image : fresh) {
        if (!artifactPrefix.isEmpty()) {
            writeArtifact(m_stageDir, QStringLiteral("%1_%2.bin").arg(artifactPrefix).arg(image.lun),
                          image.raw, m_log);
        }
    }
    return imagesEqual(m_snapshot.luns, fresh, mismatchMessage, error);
}

bool GptSlot::determineCurrent(QString* error)
{
    if (m_snapshot.isEmpty()) {
        return setError(error, QStringLiteral("尚未读取 GPT，无法判定活动槽。"));
    }
    QString current;
    if (!activeSlot(m_snapshot.partitions, &current, error)) return false;
    m_current = current;
    if (m_log) {
        m_log(QStringLiteral("GPT 活动槽：%1；写入前将核对目标槽位。").arg(slotUpperLocal(current)));
    }
    if (!m_expectedCurrent.isEmpty()
        && m_expectedCurrent.compare(current, Qt::CaseInsensitive) != 0) {
        return setError(error, m_expectedMismatch.isEmpty()
                                   ? QStringLiteral("ADB 槽位与 GPT 活动槽不一致，未写入。")
                                   : m_expectedMismatch);
    }
    return true;
}

void GptSlot::setExpectedCurrentSlot(const QString& adbSlot, QString mismatchMessage)
{
    m_expectedCurrent = adbSlot.trimmed().toLower();
    m_expectedMismatch = std::move(mismatchMessage);
}

// ── 切槽：准备（只读）───────────────────────────────────────────────────────

bool GptSlot::validateBackup(const Disk& disk, QString* error)
{
    // 备 GPT 头位于备份区偏移 16384。
    if (!validateGptHeader(disk.backup, 16384, error)) return false;

    const quint32 numEntries = readU32(disk.primary, 80);
    const auto entriesBytes = static_cast<qsizetype>(numEntries) * 128;
    const auto backupEntriesCrc = static_cast<quint32>(readU32(disk.backup, 16472));

    const bool ok = readU64(disk.backup, 16408) == disk.lastLba
                    && readU64(disk.backup, 16416) == 1
                    && readU64(disk.backup, 16456) == disk.lastLba - 4
                    && disk.primary.mid(40, 32) == disk.backup.mid(16424, 32)
                    && disk.primary.mid(80, 12) == disk.backup.mid(16464, 12)
                    && disk.primary.mid(4096, entriesBytes) == disk.backup.left(entriesBytes)
                    && crc32(disk.backup.constData(), entriesBytes) == backupEntriesCrc;
    if (!ok) {
        return setError(error, QStringLiteral("主 / 备用 GPT 不一致，停止切槽。"));
    }
    return true;
}

bool GptSlot::buildNextGpt(Disk* disk, QString* error)
{
    const QByteArray& primary = disk->primary;
    QByteArray next = primary;
    const quint32 numEntries = readU32(primary, 80);
    const auto entriesBytes = static_cast<qsizetype>(numEntries) * 128;

    // 分区名 → 分区项在 primary 内的偏移（分区项数组从 4096 起，每项 128 字节）。
    QHash<QString, qsizetype> offsets;
    for (quint32 index = 0; index < numEntries; ++index) {
        const qsizetype offset = 4096 + static_cast<qsizetype>(index) * 128;
        if (allZero(primary, offset, 16)) continue;
        offsets.insert(utf16Name(primary, offset + 56), offset);
    }

    for (auto it = offsets.constBegin(); it != offsets.constEnd(); ++it) {
        if (!it.key().endsWith(QLatin1String("_a"))) continue;

        QString partnerName = it.key();
        partnerName[partnerName.size() - 1] = QLatin1Char('b');
        const auto partner = offsets.constFind(partnerName);
        if (partner == offsets.constEnd()) {
            return setError(error, QStringLiteral("缺少配对 B 分区：%1").arg(it.key()));
        }
        const qsizetype offsetA = it.value();
        const qsizetype offsetB = partner.value();

        // 交换分区类型 GUID（16 字节）＝槽位路由切换。
        const QByteArray guidA = primary.mid(offsetA, 16);
        const QByteArray guidB = primary.mid(offsetB, 16);
        next.replace(offsetA, 16, guidB);
        next.replace(offsetB, 16, guidA);

        // 活动标记位（分区项 +54 这一字节，即 attributes 的 bit48..55 段）。
        const qsizetype activeOffset =
            (m_target == QStringLiteral("a")) ? offsetA : offsetB;
        const qsizetype inactiveOffset =
            (m_target == QStringLiteral("a")) ? offsetB : offsetA;
        const auto originalActive = static_cast<uchar>(primary.at(activeOffset + 54));
        const auto originalInactive = static_cast<uchar>(primary.at(inactiveOffset + 54));
        next[activeOffset + 54] = static_cast<char>(originalActive | 0x04);
        next[inactiveOffset + 54] = static_cast<char>(originalInactive & ~0x04);
        if (it.key() == QStringLiteral("boot_a")) {
            // 原工具特例：boot 的活动槽字节直接写 0x3F，另一槽 (原值 & ~7) | 2。
            next[activeOffset + 54] = static_cast<char>(0x3F);
            next[inactiveOffset + 54] = static_cast<char>((originalInactive & ~0x07) | 0x02);
        }
    }

    // 重算分区项 CRC（分区项数组 +88）与头 CRC（清零 +16 后对 header_size 求值）。
    writeU32(next, 88, crc32(next.constData() + 4096, entriesBytes));
    const quint32 headerSize = readU32(next, 12);
    std::memset(next.data() + 16, 0, 4);
    writeU32(next, 16, crc32(next.constData(), static_cast<qsizetype>(headerSize)));

    // 备用 GPT：分区项数组在前（16384），头在后（16384 起）。
    QByteArray backup = disk->backup;
    std::memcpy(backup.data(), next.constData() + 4096, static_cast<size_t>(entriesBytes));
    writeU32(backup, 16472, crc32(backup.constData(), entriesBytes));
    std::memset(backup.data() + 16400, 0, 4);
    writeU32(backup, 16400,
             crc32(backup.constData() + 16384, static_cast<qsizetype>(headerSize)));

    // 重建后再按原工具 A.b.A(next, lun) 做一次最终结构/CRC/重名校验。
    QByteArray rebuilt(4096, '\0');
    rebuilt.append(next);
    if (!parseLunImage(rebuilt, disk->lun, nullptr, nullptr, error)) return false;
    if (!validateGptHeader(backup, 16384, error)) return false;

    disk->nextPrimary = next;
    disk->nextBackup = backup;
    return true;
}

bool GptSlot::prepareSwitch(const QString& targetSlot, QString* error)
{
    const QString target = targetSlot.trimmed().toLower();
    if (target != QStringLiteral("a") && target != QStringLiteral("b")) {
        return setError(error, QStringLiteral("目标槽位无效或已经开始准备切槽。"));
    }
    if (m_snapshot.isEmpty()) {
        return setError(error, QStringLiteral("切槽前尚未读取 GPT。"));
    }
    if (m_current.isEmpty() && !determineCurrent(error)) return false;

    m_target = target;
    m_disks.clear();
    m_prepared = false;
    if (m_current == m_target) {
        m_prepared = true; // 当前槽即目标槽：无需改写 GPT。
        return true;
    }

    // 1) 收集需要切槽的 LUN（跳过 1/2；只有含 `_a` 分区的 LUN 参与）。
    for (quint32 lun = 0; lun < kGptLunCount; ++lun) {
        if (lun == 1 || lun == 2) continue;
        const GptLunImage* image = m_snapshot.lunImage(lun);
        if (!image) continue;

        QVector<swt::edl::PartitionInfo> partitions;
        if (!parseLunImage(image->raw, lun, &partitions, nullptr, error)) return false;

        bool hasSlotA = false;
        for (const swt::edl::PartitionInfo& partition : partitions) {
            if (partition.name.endsWith(QLatin1String("_a"))) {
                hasSlotA = true;
                break;
            }
        }
        if (!hasSlotA) continue;

        bool outOfRange = false;
        for (const swt::edl::PartitionInfo& partition : partitions) {
            if (partition.lastLba > image->lastUsable) {
                outOfRange = true;
                break;
            }
        }
        const bool layoutUnsupported =
            image->raw.size() != kGptImageBytes || readU64(image->raw, 4096 + 24) != 1
            || readU64(image->raw, 4096 + 72) != 2 || image->numEntries == 0
            || image->numEntries > 128 || image->entrySize != 128 || image->lastLba <= 6
            || image->firstUsable < 6 || image->lastUsable >= image->lastLba - 4 || outOfRange;
        if (layoutUnsupported) {
            return setError(error, QStringLiteral("切槽所需 GPT 布局不支持，未写入。"));
        }

        Disk disk;
        disk.lun = lun;
        disk.lastLba = image->lastLba;
        disk.primary = image->raw.mid(4096, kSlotGptRegionSectors * 4096);
        m_disks.push_back(std::move(disk));
    }
    if (m_disks.isEmpty()) {
        return setError(error, QStringLiteral("未找到可切换的 boot 槽位表。"));
    }

    // 2) 读全部备份 GPT → 校验主/备一致 → 生成新主/备 GPT。
    for (Disk& disk : m_disks) {
        QString ioError;
        if (!m_session.readRegion(disk.lastLba - 4, kSlotGptRegionSectors, disk.lun, &disk.backup,
                                  &ioError)) {
            return setError(error, ioError.isEmpty()
                                       ? QStringLiteral("读取 LUN %1 备用 GPT 失败。").arg(disk.lun)
                                       : ioError);
        }
        if (disk.backup.size() != kGptImageBytes - 4096) {
            return setError(error, QStringLiteral("备用 GPT 回读长度不符。"));
        }
        writeArtifact(m_stageDir, QStringLiteral("slot_backup_before_%1.bin").arg(disk.lun),
                      disk.backup, m_log);

        if (!validateBackup(disk, error)) return false;
        if (!buildNextGpt(&disk, error)) return false;

        writeArtifact(m_stageDir, QStringLiteral("slot_primary_request_%1.bin").arg(disk.lun),
                      disk.nextPrimary, m_log);
        writeArtifact(m_stageDir, QStringLiteral("slot_backup_request_%1.bin").arg(disk.lun),
                      disk.nextBackup, m_log);
    }

    m_prepared = true;
    return true;
}

// ── 切槽：执行（写主/备 GPT + setActiveSlot）────────────────────────────────

bool GptSlot::executeSwitch(QString* error)
{
    if (m_target.isEmpty()) {
        return setError(error, QStringLiteral("目标槽位无效或已经开始准备切槽。"));
    }
    if (!m_prepared) {
        return setError(error, QStringLiteral("切槽尚未完成校验。"));
    }

    if (m_current == m_target) {
        // 当前槽 == 目标槽：只需复核 GPT 未变 + 设置启动 LUN。
        QVector<GptLunImage> fresh;
        if (!readLuns(&fresh, error)) return false;
        for (const GptLunImage& image : fresh) {
            writeArtifact(m_stageDir, QStringLiteral("slot_current_%1.bin").arg(image.lun),
                          image.raw, m_log);
        }
        if (!imagesEqual(m_snapshot.luns, fresh,
                         QStringLiteral("确认期间 GPT / 当前槽位已改变，停止 Root 写入。"), error)) {
            return false;
        }
        if (m_beforeWrite) m_beforeWrite();
        if (!m_session.setActiveSlot(activePartitionNumber(m_target), error)) return false;
        if (m_log) {
            m_log(QStringLiteral("已在 %1 槽；GPT 再次核对一致，已设置对应启动 LUN。")
                      .arg(slotUpperLocal(m_target)));
        }
        return true;
    }

    if (m_disks.isEmpty()) {
        return setError(error, QStringLiteral("切槽尚未完成校验。"));
    }

    // 1) 复核主/备 GPT 在准备之后没有被改动。
    for (const Disk& disk : m_disks) {
        QByteArray primaryNow;
        QByteArray backupNow;
        QString ioError;
        if (!m_session.readRegion(kSlotPrimaryStart, kSlotGptRegionSectors, disk.lun, &primaryNow,
                                  &ioError)
            || !m_session.readRegion(disk.lastLba - 4, kSlotGptRegionSectors, disk.lun, &backupNow,
                                     &ioError)) {
            return setError(error, ioError.isEmpty()
                                       ? QStringLiteral("复核 LUN %1 GPT 失败。").arg(disk.lun)
                                       : ioError);
        }
        writeArtifact(m_stageDir, QStringLiteral("slot_primary_fresh_%1.bin").arg(disk.lun),
                      primaryNow, m_log);
        writeArtifact(m_stageDir, QStringLiteral("slot_backup_fresh_%1.bin").arg(disk.lun),
                      backupNow, m_log);
        if (primaryNow != disk.primary || backupNow != disk.backup) {
            return setError(error, QStringLiteral("确认期间 GPT 已变化，未切槽或刷 Root。"));
        }
    }

    if (m_beforeWrite) m_beforeWrite();

    // 2) 先写备 GPT、再写主 GPT（顺序与原工具一致）；各自回读逐字节校验。
    const QVector<QString> sides = { QStringLiteral("backup"), QStringLiteral("primary") };
    for (const QString& side : sides) {
        const bool isBackup = (side == QStringLiteral("backup"));
        for (const Disk& disk : m_disks) {
            const QByteArray& data = isBackup ? disk.nextBackup : disk.nextPrimary;
            const quint64 start = isBackup ? disk.lastLba - 4 : kSlotPrimaryStart;
            QString ioError;
            if (!m_session.writeRegionVerified(
                    start, data, disk.lun, &ioError,
                    QStringLiteral("slot_%1_%2").arg(side).arg(disk.lun))) {
                return setError(error,
                                ioError.isEmpty()
                                    ? QStringLiteral(
                                          "切换目标槽位的 GPT 回读失败，停止 Root 写入和启动。")
                                    : QStringLiteral("切换目标槽位的 GPT 回读失败，停止 Root 写入和"
                                                     "启动。（%1）")
                                          .arg(ioError));
            }
        }
        for (const Disk& disk : m_disks) {
            const QByteArray& expected = isBackup ? disk.nextBackup : disk.nextPrimary;
            const quint64 start = isBackup ? disk.lastLba - 4 : kSlotPrimaryStart;
            QByteArray readback;
            QString ioError;
            if (!m_session.readRegion(start, kSlotGptRegionSectors, disk.lun, &readback, &ioError)) {
                return setError(error, ioError.isEmpty()
                                           ? QStringLiteral("回读 LUN %1 GPT 失败。").arg(disk.lun)
                                           : ioError);
            }
            writeArtifact(m_stageDir,
                          QStringLiteral("slot_%1_verify_%2.bin").arg(side).arg(disk.lun),
                          readback, m_log);
            if (readback != expected) {
                return setError(error,
                                QStringLiteral("切换目标槽位的 GPT 回读失败，停止 Root 写入和启动。"));
            }
        }
    }

    // 3) 设置活动启动 LUN。
    if (!m_session.setActiveSlot(activePartitionNumber(m_target), error)) return false;
    m_current = m_target;
    if (m_log) {
        m_log(QStringLiteral("%1 槽主 / 备用 GPT 完整回读一致，已设置对应启动 LUN，继续仅写目标槽 "
                             "Root 镜像。")
                  .arg(slotUpperLocal(m_target)));
    }
    return true;
}

} // namespace kc::root
