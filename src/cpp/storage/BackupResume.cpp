#include "storage/BackupResume.h"

#include <QFile>
#include <QFileInfo>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QSaveFile>

#include <algorithm>

namespace swt::edl {

namespace {

constexpr int kFormatVersion = 1;

QString geometryKey() { return QStringLiteral("geometry"); }

} // namespace

QString BackupResumeState::sidecarPath(const QString& imagePath)
{
    return imagePath + QStringLiteral(".resume");
}

void BackupResumeState::reset(const Geometry& geometry)
{
    m_geometry = geometry;
    m_ranges.clear();
}

void BackupResumeState::markCompleted(quint64 start, quint64 sectors)
{
    if (sectors == 0) return;
    SectorRange range{start, sectors};
    if (!range.valid()) return;
    m_ranges.push_back(range);
    mergeRanges();
}

void BackupResumeState::mergeRanges()
{
    if (m_ranges.size() < 2) return;
    std::sort(m_ranges.begin(), m_ranges.end(),
              [](const SectorRange& a, const SectorRange& b) { return a.start < b.start; });
    QVector<SectorRange> merged;
    merged.reserve(m_ranges.size());
    for (const SectorRange& range : m_ranges) {
        if (merged.isEmpty()) {
            merged.push_back(range);
            continue;
        }
        SectorRange& last = merged.last();
        // 相邻或重叠都合并：断点续传关心的是「覆盖到哪」，不是「分几次读」。
        if (range.start <= last.end()) {
            const quint64 end = std::max(last.end(), range.end());
            last.sectors = end - last.start;
        } else {
            merged.push_back(range);
        }
    }
    m_ranges = std::move(merged);
}

quint64 BackupResumeState::completedSectors() const
{
    quint64 total = 0;
    for (const SectorRange& range : m_ranges) total += range.sectors;
    return total;
}

quint64 BackupResumeState::nextPendingOffset() const
{
    if (!m_geometry.valid()) return 0;
    quint64 cursor = 0;
    for (const SectorRange& range : m_ranges) {
        if (range.start > cursor) break;          // 遇到第一个洞
        if (range.end() > cursor) cursor = range.end();
    }
    return std::min(cursor, m_geometry.sectorCount);
}

bool BackupResumeState::hasGap() const
{
    if (!m_geometry.valid()) return false;
    if (m_ranges.isEmpty()) return false;
    // 前缀之外还有已完成段 => 中间有洞
    return completedSectors() > nextPendingOffset();
}

bool BackupResumeState::complete() const
{
    if (!m_geometry.valid()) return false;
    return completedSectors() >= m_geometry.sectorCount;
}

bool BackupResumeState::load(const QString& sidecarPath, const Geometry& expected)
{
    m_geometry = expected;
    m_ranges.clear();
    if (!expected.valid()) return false;

    QFile file(sidecarPath);
    if (!file.open(QIODevice::ReadOnly)) return false;
    const QByteArray raw = file.readAll();
    file.close();
    if (raw.isEmpty()) return false;

    QJsonParseError parseError{};
    const QJsonDocument doc = QJsonDocument::fromJson(raw, &parseError);
    if (parseError.error != QJsonParseError::NoError || !doc.isObject()) return false;
    const QJsonObject root = doc.object();

    // 版本不符按「不能续传」处理，不要猜测旧格式的语义。
    if (root.value(QStringLiteral("version")).toInt() != kFormatVersion) return false;

    const QJsonObject geo = root.value(geometryKey()).toObject();
    Geometry stored;
    stored.partition = geo.value(QStringLiteral("partition")).toString();
    stored.lun = static_cast<quint32>(geo.value(QStringLiteral("lun")).toInt());
    stored.firstLba = static_cast<quint64>(geo.value(QStringLiteral("firstLba")).toDouble());
    stored.sectorCount = static_cast<quint64>(geo.value(QStringLiteral("sectorCount")).toDouble());
    stored.sectorSize = static_cast<quint32>(geo.value(QStringLiteral("sectorSize")).toInt());

    // 几何不一致 => 这不是同一个备份（刷过机 / 分区被重建）。继续拼会把两次
    // 不同布局的数据混进一个镜像里，比直接失败危险得多。
    if (!stored.matches(expected)) return false;

    for (const QJsonValue& value : root.value(QStringLiteral("ranges")).toArray()) {
        const QJsonObject item = value.toObject();
        SectorRange range;
        range.start = static_cast<quint64>(item.value(QStringLiteral("start")).toDouble());
        range.sectors = static_cast<quint64>(item.value(QStringLiteral("sectors")).toDouble());
        if (!range.valid()) continue;
        // 相对偏移越界直接丢弃：说明 sidecar 与目标分区不符或被人改过。
        // 放进去会让后续读取跳过根本没写过的区域，镜像出现静默空洞。
        if (range.end() > expected.sectorCount) continue;
        m_ranges.push_back(range);
    }
    mergeRanges();
    return true;
}

bool BackupResumeState::save(const QString& sidecarPath, QString* error) const
{
    QJsonObject geo;
    geo.insert(QStringLiteral("partition"), m_geometry.partition);
    geo.insert(QStringLiteral("lun"), static_cast<int>(m_geometry.lun));
    geo.insert(QStringLiteral("firstLba"), static_cast<double>(m_geometry.firstLba));
    geo.insert(QStringLiteral("sectorCount"), static_cast<double>(m_geometry.sectorCount));
    geo.insert(QStringLiteral("sectorSize"), static_cast<int>(m_geometry.sectorSize));

    QJsonArray ranges;
    for (const SectorRange& range : m_ranges) {
        QJsonObject item;
        item.insert(QStringLiteral("start"), static_cast<double>(range.start));
        item.insert(QStringLiteral("sectors"), static_cast<double>(range.sectors));
        ranges.append(item);
    }

    QJsonObject root;
    root.insert(QStringLiteral("version"), kFormatVersion);
    root.insert(geometryKey(), geo);
    root.insert(QStringLiteral("ranges"), ranges);

    // QSaveFile：写一半掉电不会留下半个 sidecar（那会被当成有效进度）。
    QSaveFile file(sidecarPath);
    if (!file.open(QIODevice::WriteOnly)) {
        if (error) *error = QStringLiteral("无法写入续传记录：%1").arg(file.errorString());
        return false;
    }
    const QByteArray body = QJsonDocument(root).toJson(QJsonDocument::Compact);
    if (file.write(body) != body.size()) {
        if (error) *error = QStringLiteral("写入续传记录失败：%1").arg(file.errorString());
        file.cancelWriting();
        return false;
    }
    if (!file.commit()) {
        if (error) *error = QStringLiteral("提交续传记录失败：%1").arg(file.errorString());
        return false;
    }
    return true;
}

bool BackupResumeState::remove(const QString& sidecarPath)
{
    if (!QFileInfo::exists(sidecarPath)) return true;
    return QFile::remove(sidecarPath);
}

} // namespace swt::edl
