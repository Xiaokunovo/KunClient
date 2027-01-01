// Y700 一键 Root 专用 EDL 会话实现（移植自 Y700Remote 的 QSaharaServer +
// fh_loader 等价能力，但走本项目原生 Sahara/Firehose 协议栈）。
#include "kc/root/RootEdlSession.h"

#include "kc/security/Sha256.h"
#include "protocol/Firehose.h"
#include "protocol/Sahara.h"
#include "storage/GptParser.h"
#include "transport/SerialTransport.h"

#include <QBuffer>
#include <QFileInfo>
#include <QHash>
#include <QThread>
#include <QtEndian>

#include <limits>
#include <utility>

namespace kc::root {
namespace {

constexpr quint32 kSaharaHello = 0x01;
constexpr quint32 kSaharaEndTransfer = 0x04;

quint32 readU32(const QByteArray& data, qsizetype offset)
{
    return qFromLittleEndian<quint32>(reinterpret_cast<const uchar*>(data.constData() + offset));
}

QString sha256Hex(const QByteArray& data)
{
    const QByteArray digest = kc::crypto::sha256(data);
    return QString::fromLatin1(digest.toHex());
}

} // namespace

RootEdlSession::RootEdlSession(std::atomic_bool& cancelled, swt::edl::LogCallback log,
                               swt::edl::ProgressCallback progress)
    : m_cancelled(cancelled), m_log(std::move(log)), m_progress(std::move(progress))
{
}

RootEdlSession::~RootEdlSession()
{
    close();
}

bool RootEdlSession::isConnected() const
{
    return m_transport && m_transport->isOpen() && m_firehose != nullptr;
}

quint32 RootEdlSession::sectorSize() const
{
    return m_storage == swt::edl::StorageType::Ufs ? 4096U : 512U;
}

void RootEdlSession::close()
{
    m_firehose.reset();
    if (m_transport) {
        m_transport->close();
        m_transport.reset();
    }
    m_partitions.clear();
    m_lunSectors.clear();
}

bool RootEdlSession::connect(const Config& config, swt::edl::DeviceInfo* info, QString* error)
{
    if (m_log) m_log(QStringLiteral("Root：开始建立 9008 会话（端口 %1）").arg(config.portName));
    close();
    m_storage = config.storage;
    m_deviceInfo = {};
    m_deviceInfo.portName = config.portName;

    if (config.portName.isEmpty()) {
        if (error) *error = QStringLiteral("未指定 9008 串口");
        return false;
    }
    if (config.saharaImages.isEmpty()) {
        if (error) *error = QStringLiteral("Root 引导镜像为空，无法建立 9008 会话");
        return false;
    }

    m_transport = std::make_unique<swt::edl::SerialTransport>(&m_cancelled);
    if (!m_transport->open(config.portName, error)) {
        m_transport.reset();
        return false;
    }
    if (m_log) m_log(QStringLiteral("串口已打开：%1").arg(m_transport->openDiagnostics()));

    // ① 先看设备是不是已经在 Firehose（上一次流程中断/复连场景）。
    bool alreadyFirehose = false;
    {
        QByteArray probeHeader;
        QString probeError;
        bool saharaState = false;
        if (m_transport->peekExactly(8, &probeHeader, 500, &probeError)) {
            const quint32 probeCommand = readU32(probeHeader, 0);
            saharaState = probeCommand == kSaharaHello || probeCommand == kSaharaEndTransfer;
        }
        if (!saharaState) {
            auto firehose = std::make_unique<swt::edl::FirehoseClient>(
                *m_transport, m_cancelled, m_log, m_progress);
            QString pingError;
            if (firehose->ping(&pingError, 1200)) {
                m_firehose = std::move(firehose);
                alreadyFirehose = true;
                if (m_log) m_log(QStringLiteral("设备已处于 Firehose 模式，跳过引导传输"));
            }
        }
    }

    // ② 不处于 Firehose：走 Sahara 多镜像引导。
    if (!alreadyFirehose) {
        swt::edl::SaharaClient sahara(*m_transport, m_cancelled, m_log, m_progress);
        QString saharaError;
        if (m_log) {
            m_log(QStringLiteral("发送 Sahara 引导（%1 个镜像）…")
                      .arg(config.saharaImages.size()));
        }
        if (!sahara.uploadFirmwareImages(config.saharaImages, &m_deviceInfo, true,
                                         &saharaError)) {
            if (error) *error = QStringLiteral("Sahara 引导失败：%1").arg(saharaError);
            return false;
        }
        if (m_log) m_log(QStringLiteral("Sahara 引导传输完成，等待 Firehose 就绪…"));

        m_firehose = std::make_unique<swt::edl::FirehoseClient>(
            *m_transport, m_cancelled, m_log, m_progress);
        static constexpr int kPingTimeouts[] = {200, 300, 500, 800, 1200, 1500, 2000};
        bool pinged = false;
        QString lastError;
        for (const int timeout : kPingTimeouts) {
            if (m_cancelled.load(std::memory_order_relaxed)) {
                if (error) *error = QStringLiteral("操作已停止");
                return false;
            }
            lastError.clear();
            if (m_firehose->ping(&lastError, timeout)) {
                pinged = true;
                break;
            }
        }
        if (!pinged) {
            if (error) *error = QStringLiteral("Firehose 启动检查失败：%1").arg(lastError);
            return false;
        }
    }

    // ③ 配置存储（UFS）并取 LUN0 容量。
    QString configureError;
    if (!m_firehose->configure(m_storage, &configureError)) {
        if (error) *error = QStringLiteral("Firehose 存储配置失败：%1").arg(configureError);
        return false;
    }
    quint64 storageBytes = 0;
    QString infoError;
    if (m_firehose->getStorageInfo(0, &storageBytes, &infoError) && storageBytes > 0) {
        const quint64 sector = sectorSize();
        if (storageBytes >= sector) m_lunSectors.insert(0, storageBytes / sector);
    } else if (m_log) {
        m_log(QStringLiteral("LUN0 容量查询跳过：%1").arg(infoError));
    }

    m_firehose->enrichDeviceInfo(&m_deviceInfo);
    if (info) *info = m_deviceInfo;
    if (m_log) {
        m_log(QStringLiteral("9008 会话就绪：Sahara %1，%2，存储 %3")
                  .arg(m_deviceInfo.saharaVersion.isEmpty()
                           ? QStringLiteral("—") : m_deviceInfo.saharaVersion,
                       m_deviceInfo.model.isEmpty() ? QStringLiteral("Qualcomm")
                                                    : m_deviceInfo.model,
                       m_deviceInfo.storage.isEmpty()
                           ? QStringLiteral("UFS") : m_deviceInfo.storage));
    }
    return true;
}

bool RootEdlSession::readLunGpt(quint32 lun, QVector<swt::edl::PartitionInfo>* out,
                                QString* error)
{
    if (!m_firehose) {
        if (error) *error = QStringLiteral("EDL 会话未连接");
        return false;
    }
    const quint32 sector = sectorSize();
    const quint64 gptSectors = m_storage == swt::edl::StorageType::Ufs ? 6ULL : 34ULL;
    QByteArray gpt;
    QString readError;
    if (!m_firehose->readToByteArray(&gpt, 0, gptSectors, lun, sector, &readError)) {
        if (m_log) m_log(QStringLiteral("LUN %1 GPT 读取失败：%2").arg(lun).arg(readError));
        if (error) *error = readError;
        return false;
    }
    QVector<swt::edl::PartitionInfo> partitions;
    QString parseError;
    if (!swt::edl::GptParser::parse(gpt, sector, lun, &partitions, &parseError)) {
        if (m_log) m_log(QStringLiteral("LUN %1 GPT 解析失败：%2").arg(lun).arg(parseError));
        if (error) *error = parseError;
        return false;
    }
    if (gpt.size() >= static_cast<qsizetype>(sector + 40)) {
        const quint64 backupLba = qFromLittleEndian<quint64>(
            reinterpret_cast<const uchar*>(gpt.constData() + sector + 32));
        if (backupLba > 0 && backupLba < std::numeric_limits<quint64>::max()) {
            m_lunSectors.insert(lun, backupLba + 1);
        }
    }
    if (out) *out = partitions;
    return true;
}

bool RootEdlSession::readGpt(QVector<swt::edl::PartitionInfo>* partitions, QString* error)
{
    if (!m_firehose) {
        if (error) *error = QStringLiteral("EDL 会话未连接");
        return false;
    }
    const quint32 lunCount = m_storage == swt::edl::StorageType::Ufs ? 6U : 1U;
    QVector<swt::edl::PartitionInfo> all;
    QStringList failures;
    for (quint32 lun = 0; lun < lunCount; ++lun) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            if (error) *error = QStringLiteral("操作已停止");
            return false;
        }
        QVector<swt::edl::PartitionInfo> lunPartitions;
        QString lunError;
        if (!readLunGpt(lun, &lunPartitions, &lunError)) {
            failures << QStringLiteral("LUN%1：%2").arg(lun).arg(lunError);
            continue;
        }
        all += lunPartitions;
    }
    if (all.isEmpty()) {
        if (error) {
            *error = QStringLiteral("未读取到有效 GPT（%1）")
                         .arg(failures.isEmpty() ? QStringLiteral("各 LUN 均无分区表")
                                                 : failures.join(QStringLiteral("；")));
        }
        return false;
    }
    m_partitions = all;
    if (m_log) {
        m_log(QStringLiteral("GPT 读取完成：%1 个分区（%2 个 LUN）")
                  .arg(m_partitions.size()).arg(lunCount));
    }
    if (partitions) *partitions = m_partitions;
    return true;
}

const swt::edl::PartitionInfo* RootEdlSession::findPartition(const QString& name) const
{
    for (const swt::edl::PartitionInfo& partition : m_partitions) {
        if (partition.name.compare(name, Qt::CaseInsensitive) == 0) return &partition;
    }
    return nullptr;
}

bool RootEdlSession::readPartition(const QString& name, QByteArray* out, QString* error)
{
    const swt::edl::PartitionInfo* partition = findPartition(name);
    if (!partition) {
        if (error) *error = QStringLiteral("GPT 中不存在分区：%1").arg(name);
        return false;
    }
    return readPartition(*partition, out, error);
}

bool RootEdlSession::readPartition(const swt::edl::PartitionInfo& partition, QByteArray* out,
                                   QString* error)
{
    return readRegion(partition.firstLba, partition.sectorCount(), partition.lun, out, error);
}

bool RootEdlSession::readRegion(quint64 startSector, quint64 sectorCount, quint32 lun,
                                QByteArray* out, QString* error)
{
    if (!m_firehose) {
        if (error) *error = QStringLiteral("EDL 会话未连接");
        return false;
    }
    if (sectorCount == 0) {
        if (error) *error = QStringLiteral("读取扇区数为 0");
        return false;
    }
    QString readError;
    if (!m_firehose->readToByteArray(out, startSector, sectorCount, lun, sectorSize(),
                                     &readError)) {
        if (error) *error = readError;
        return false;
    }
    return true;
}

bool RootEdlSession::padToPartition(const swt::edl::PartitionInfo& partition,
                                    const QByteArray& data, QByteArray* padded,
                                    QString* error) const
{
    if (partition.sectorCount() == 0 ||
        partition.sectorCount() > std::numeric_limits<quint64>::max() / sectorSize()) {
        if (error) *error = QStringLiteral("分区 %1 的扇区范围异常").arg(partition.name);
        return false;
    }
    const quint64 capacity = partition.sectorCount() * static_cast<quint64>(sectorSize());
    if (static_cast<quint64>(data.size()) > capacity) {
        if (error) {
            *error = QStringLiteral("镜像超过分区容量：%1（镜像 %2 字节 / 分区 %3 字节）")
                         .arg(partition.name).arg(data.size()).arg(capacity);
        }
        return false;
    }
    *padded = data;
    padded->append(static_cast<int>(capacity - static_cast<quint64>(data.size())), '\0');
    return true;
}

bool RootEdlSession::writePartitionVerified(const swt::edl::PartitionInfo& partition,
                                            const QByteArray& data, QString* error,
                                            const QString& label)
{
    QByteArray padded;
    if (!padToPartition(partition, data, &padded, error)) return false;
    const QString name = label.isEmpty() ? partition.name : label;
    if (m_log) {
        m_log(QStringLiteral("写入 %1（分区 %2，%3 字节，LUN%4 @扇区 %5）…")
                  .arg(name, partition.name).arg(padded.size())
                  .arg(partition.lun).arg(partition.firstLba));
    }
    QBuffer buffer(&padded);
    buffer.open(QIODevice::ReadOnly);
    QString writeError;
    if (!m_firehose->program(buffer, static_cast<quint64>(padded.size()), partition.firstLba,
                             partition.sectorCount(), partition.lun, sectorSize(),
                             &writeError, name, partition.name)) {
        if (error) *error = QStringLiteral("写入 %1 失败：%2").arg(name, writeError);
        return false;
    }
    if (m_log) m_log(QStringLiteral("回读 %1 并核对 SHA256…").arg(name));
    QByteArray readback;
    QString readError;
    if (!m_firehose->readToByteArray(&readback, partition.firstLba, partition.sectorCount(),
                                     partition.lun, sectorSize(), &readError)) {
        if (error) *error = QStringLiteral("%1 完整回读失败：%2").arg(name, readError);
        return false;
    }
    if (readback.size() != padded.size()) {
        if (error) {
            *error = QStringLiteral("%1 回读长度不符：期望 %2，实际 %3")
                         .arg(name).arg(padded.size()).arg(readback.size());
        }
        return false;
    }
    const QString expected = sha256Hex(padded);
    const QString actual = sha256Hex(readback);
    if (expected != actual) {
        if (error) {
            *error = QStringLiteral("%1 完整回读 SHA256 不一致（写入 %2 / 回读 %3）")
                         .arg(name, expected, actual);
        }
        return false;
    }
    if (m_log) {
        m_log(QStringLiteral("%1 写入并完整回读校验通过：%2").arg(name, expected));
    }
    return true;
}

bool RootEdlSession::writeRegionVerified(quint64 startSector, const QByteArray& data,
                                         quint32 lun, QString* error, const QString& label)
{
    if (!m_firehose) {
        if (error) *error = QStringLiteral("EDL 会话未连接");
        return false;
    }
    if (data.isEmpty()) {
        if (error) *error = QStringLiteral("%1：写入数据为空").arg(label);
        return false;
    }
    const quint32 sector = sectorSize();
    QByteArray padded = data;
    const qsizetype remainder = padded.size() % static_cast<qsizetype>(sector);
    if (remainder != 0) padded.append(static_cast<int>(sector - remainder), '\0');
    const quint64 sectors = static_cast<quint64>(padded.size()) / sector;
    const QString name = label.isEmpty() ? QStringLiteral("区域") : label;
    if (m_log) {
        m_log(QStringLiteral("写入 %1（%2 字节，LUN%3 @扇区 %4）…")
                  .arg(name).arg(padded.size()).arg(lun).arg(startSector));
    }
    QBuffer buffer(&padded);
    buffer.open(QIODevice::ReadOnly);
    QString writeError;
    if (!m_firehose->program(buffer, static_cast<quint64>(padded.size()), startSector, sectors,
                             lun, sector, &writeError, name, name)) {
        if (error) *error = QStringLiteral("写入 %1 失败：%2").arg(name, writeError);
        return false;
    }
    QByteArray readback;
    QString readError;
    if (!m_firehose->readToByteArray(&readback, startSector, sectors, lun, sector, &readError)) {
        if (error) *error = QStringLiteral("%1 回读失败：%2").arg(name, readError);
        return false;
    }
    if (readback.size() != padded.size() || sha256Hex(readback) != sha256Hex(padded)) {
        if (error) *error = QStringLiteral("%1 回读校验不一致").arg(name);
        return false;
    }
    if (m_log) m_log(QStringLiteral("%1 写入并回读校验通过").arg(name));
    return true;
}

bool RootEdlSession::setActiveSlot(int oneBasedSlot, QString* error)
{
    if (!m_firehose) {
        if (error) *error = QStringLiteral("EDL 会话未连接");
        return false;
    }
    if (oneBasedSlot != 1 && oneBasedSlot != 2) {
        if (error) *error = QStringLiteral("设置启动槽参数无效：%1").arg(oneBasedSlot);
        return false;
    }
    if (m_log) m_log(QStringLiteral("设置活动启动槽：%1 槽").arg(oneBasedSlot == 1 ? "A" : "B"));
    return m_firehose->setBootableStorageDrive(static_cast<quint32>(oneBasedSlot), error);
}

bool RootEdlSession::rebootToSystem(QString* error)
{
    if (!m_firehose) {
        if (error) *error = QStringLiteral("EDL 会话未连接");
        return false;
    }
    if (m_log) m_log(QStringLiteral("请求重启进入 Android…"));
    bool acknowledged = false;
    const bool ok = m_firehose->reboot(false, error, &acknowledged);
    if (m_log) {
        m_log(acknowledged ? QStringLiteral("设备已确认重启请求")
                           : QStringLiteral("重启请求已提交（设备切换端口时未回最终 ACK）"));
    }
    return ok;
}

bool RootEdlSession::uploadSaharaImages(QString* error)
{
    if (error) *error = QStringLiteral("内部错误：uploadSaharaImages 不应被直接调用");
    return false;
}

bool RootEdlSession::startFirehose(QString* error)
{
    if (error) *error = QStringLiteral("内部错误：startFirehose 不应被直接调用");
    return false;
}

} // namespace kc::root
