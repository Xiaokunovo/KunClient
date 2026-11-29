#include "app/EdlWorker.h"

#include "core/BootSlotSelector.h"
#include "core/DeviceIdentity.h"
#include "core/EdlMaintenance.h"
#include "core/PartitionProtection.h"
#include "core/PatchExpression.h"
#include "kc/config/AppSettings.h"
#include "protocol/Firehose.h"
#include "protocol/Sahara.h"
#include "storage/GptParser.h"
#include "storage/DynamicSuper.h"
#include "storage/LunCapacity.h"
#include "storage/RawProgramParser.h"
#include "app/PostRebootWatch.h"
#include "storage/BackupResume.h"
#include "storage/PartitionSampler.h"
#include "storage/RawProgramWriter.h"
#include "storage/SparseImage.h"
#include "storage/SystemVersionReader.h"
#include "transport/SerialTransport.h"

#include <QFile>
#include <QFileInfo>
#include <QElapsedTimer>
#include <QBuffer>
#include <QDir>
#include <QSaveFile>
#include <QThread>
#include <QRegularExpression>
#include <QXmlStreamReader>
#include <QtEndian>

#include <algorithm>
#include <cstring>
#include <functional>
#include <limits>
#include <utility>

namespace swt::edl {
namespace {

/// 每次 program 命令的分片大小：正常 64 MB，兼容模式 8 MB（见 AppSettings 注释）。
/// 每次调用都读一次配置，用户改完设置不必重启就能生效。
quint64 sliceBytes()
{
    return kc::AppSettings::current().edlSliceBytes();
}

/// rawprogram 里 GPT 条目的 label 通常是 PrimaryGPT / BackupGPT，filename
/// 常是 gpt_main0.bin；两者任一命中即按 GPT 对待，写入前重算 CRC。
bool looksLikeGptImage(const QString& label, const QString& filename)
{
    return label.contains(QLatin1String("gpt"), Qt::CaseInsensitive) ||
           filename.contains(QLatin1String("gpt"), Qt::CaseInsensitive);
}

/// 擦除路径的字节数展示（EdlWorker 没有 MainWindow::formatBytes 可用）。
QString describeBytes(quint64 bytes)
{
    static const char* units[] = {"B", "KB", "MB", "GB", "TB"};
    double value = static_cast<double>(bytes);
    int unit = 0;
    while (value >= 1024.0 && unit < 4) {
        value /= 1024.0;
        ++unit;
    }
    return QStringLiteral("%1 %2").arg(value, 0, 'f', unit == 0 ? 0 : 2).arg(units[unit]);
}

/// 「开始 → 收尾」守卫（TMF 风格的 Start xxx.... → OK/Error）。
///
/// 为什么用 RAII 而不是在每个 return 前手写一次收尾：XML 刷写那条循环里有十几处
/// 失败 return（META 计划错误 / 容量越界 / extent 未对齐 / 写入失败…），漏一处就会
/// 留下一条永远停在「....」的日志行。守卫析构时统一补 Error，成功路径显式 ok()。
class OperationScope
{
public:
    /// body 是「开始行」的正文（带进度序号），endBody 是「收尾行」的正文（简短，
    /// 默认与 body 相同）。两行分开是为了不让收尾行重复一遍长串进度信息 ——
    /// 收尾行真正要读的是末尾那个 OK / Error 和耗时。
    OperationScope(std::function<void(const QString&)> begin,
                   std::function<void(const QString&, bool)> end, QString body,
                   QString endBody = QString())
        : m_end(std::move(end))
        , m_body(std::move(body))
        , m_endBody(endBody.isEmpty() ? m_body : std::move(endBody))
    {
        if (begin) begin(m_body);
    }
    ~OperationScope()
    {
        if (m_end) m_end(m_endBody, m_ok);
    }
    OperationScope(const OperationScope&) = delete;
    OperationScope& operator=(const OperationScope&) = delete;

    /// 标记成功（必须在作用域结束前调用，否则析构时补的是 Error）。
    void ok() { m_ok = true; }

private:
    std::function<void(const QString&, bool)> m_end;
    QString m_body;
    QString m_endBody;
    bool m_ok = false;
};

/// 按 32 位重复模式填充 [data, data+count)，字节相位从 phase（0..3）起。
/// 原实现逐字节移位拼图案：4 GB 的 FILL extent 就是 40 亿次循环。
/// 现在先把 4 字节图案摊成 4 KB 瓦片，再整块 memcpy —— 语义逐字节等价
/// （位置 p 的字节恒为 (value >> ((p & 3) * 8)) & 0xFF）。
void fillPattern(char* data, quint64 count, quint32 value, unsigned phase)
{
    if (count == 0) return;
    char tile[4096];
    for (qsizetype index = 0; index < static_cast<qsizetype>(sizeof(tile)); index += 4) {
        tile[index] = static_cast<char>(value & 0xFFU);
        tile[index + 1] = static_cast<char>((value >> 8) & 0xFFU);
        tile[index + 2] = static_cast<char>((value >> 16) & 0xFFU);
        tile[index + 3] = static_cast<char>((value >> 24) & 0xFFU);
    }
    // 头部：补到 4 字节对齐（最多 3 字节，逐字节无损失）
    const quint64 head = qMin<quint64>(count, (4U - phase) & 3U);
    for (quint64 index = 0; index < head; ++index) {
        data[index] = tile[(phase + index) & 3U];
    }
    // 主体：相位已归零，瓦片按 4 字节周期重复；末段不足整瓦时取瓦片前缀即可
    quint64 written = head;
    while (written < count) {
        const quint64 run = qMin<quint64>(static_cast<quint64>(sizeof(tile)),
                                          count - written);
        std::memcpy(data + written, tile, static_cast<size_t>(run));
        written += run;
    }
}

/// 擦除结果里「校验状态」的统一后缀 —— 报「完成」时必须让用户看见结果可信度。
QString eraseVerificationSuffix(FirehoseClient::EraseOutcome outcome)
{
    return outcome == FirehoseClient::EraseOutcome::Verified
        ? QStringLiteral("（多点哨兵已变化或为零，仍不代表整段逐字节校验）")
        : QStringLiteral("（结果未校验：哨兵扇区回读失败或擦除前即为全零，无证明力）");
}

class FillDevice final : public QIODevice {
public:
    FillDevice(quint32 value, quint64 length)
        : m_value(value), m_remaining(length)
    {
        open(QIODevice::ReadOnly);
    }

    bool isSequential() const override { return true; }
    qint64 size() const override { return static_cast<qint64>(m_remaining + m_position); }

protected:
    qint64 readData(char* data, qint64 maxSize) override
    {
        if (maxSize <= 0 || m_remaining == 0) return 0;
        const quint64 count = qMin<quint64>(static_cast<quint64>(maxSize), m_remaining);
        fillPattern(data, count, m_value, static_cast<unsigned>(m_position & 3ULL));
        m_position += count;
        m_remaining -= count;
        return static_cast<qint64>(count);
    }

    qint64 writeData(const char*, qint64) override { return -1; }

private:
    quint32 m_value = 0;
    quint64 m_remaining = 0;
    quint64 m_position = 0;
};

class DynamicImageDevice final : public QIODevice {
public:
    explicit DynamicImageDevice(const DynamicSuperImage& image)
        : m_file(image.sourcePath), m_totalLength(image.allocatedSize),
          m_sourceLength(image.expandedSize), m_sparse(image.sparse)
    {
    }

    bool initialize(QString* error)
    {
        if (!m_file.open(QIODevice::ReadOnly)) {
            if (error) *error = QStringLiteral("打开动态分区镜像失败：%1")
                                    .arg(m_file.errorString());
            return false;
        }
        if (m_sparse && !SparseImage::inspect(m_file, &m_sparseInfo, error)) return false;
        open(QIODevice::ReadOnly);
        return true;
    }

    bool isSequential() const override { return true; }
    qint64 size() const override { return static_cast<qint64>(m_totalLength); }

protected:
    qint64 readData(char* data, qint64 maxSize) override
    {
        if (maxSize <= 0 || m_position >= m_totalLength) return 0;
        quint64 requested = qMin<quint64>(static_cast<quint64>(maxSize),
                                          m_totalLength - m_position);
        quint64 produced = 0;
        while (produced < requested) {
            if (m_position >= m_sourceLength) {
                const quint64 zeros = requested - produced;
                std::memset(data + produced, 0, static_cast<size_t>(zeros));
                produced += zeros;
                m_position += zeros;
                continue;
            }
            if (!m_sparse) {
                const quint64 count = qMin(requested - produced,
                                           m_sourceLength - m_position);
                if (!m_file.seek(static_cast<qint64>(m_position))) return -1;
                const qint64 read = m_file.read(data + produced, static_cast<qint64>(count));
                if (read != static_cast<qint64>(count)) return -1;
                produced += count;
                m_position += count;
                continue;
            }

            while (m_extentIndex < m_sparseInfo.extents.size()) {
                const SparseExtent& extent = m_sparseInfo.extents.at(m_extentIndex);
                const quint64 start = extent.outputBlock * m_sparseInfo.blockSize;
                const quint64 end = start + extent.blockCount * m_sparseInfo.blockSize;
                if (m_position < end) break;
                ++m_extentIndex;
            }
            if (m_extentIndex >= m_sparseInfo.extents.size()) return -1;
            const SparseExtent& extent = m_sparseInfo.extents.at(m_extentIndex);
            const quint64 extentStart = extent.outputBlock * m_sparseInfo.blockSize;
            const quint64 extentBytes = extent.blockCount * m_sparseInfo.blockSize;
            if (m_position < extentStart) return -1;
            const quint64 within = m_position - extentStart;
            const quint64 count = qMin(requested - produced, extentBytes - within);
            if (extent.type == SparseExtentType::Raw) {
                if (!m_file.seek(static_cast<qint64>(extent.fileOffset + within))) return -1;
                const qint64 read = m_file.read(data + produced, static_cast<qint64>(count));
                if (read != static_cast<qint64>(count)) return -1;
            } else if (extent.type == SparseExtentType::Fill) {
                fillPattern(data + produced, count, extent.fillValue,
                            static_cast<unsigned>(within & 3ULL));
            } else {
                std::memset(data + produced, 0, static_cast<size_t>(count));
            }
            produced += count;
            m_position += count;
        }
        return static_cast<qint64>(produced);
    }

    qint64 writeData(const char*, qint64) override { return -1; }

private:
    QFile m_file;
    quint64 m_totalLength = 0;
    quint64 m_sourceLength = 0;
    quint64 m_position = 0;
    bool m_sparse = false;
    SparseImageInfo m_sparseInfo;
    qsizetype m_extentIndex = 0;
};

quint64 saturatingAdd(quint64 left, quint64 right)
{
    return right > std::numeric_limits<quint64>::max() - left
        ? std::numeric_limits<quint64>::max() : left + right;
}

bool parseUnsignedText(QString text, quint64* value)
{
    text = text.trimmed();
    while (text.endsWith(QLatin1Char('.'))) text.chop(1);
    bool ok = false;
    const quint64 parsed = text.toULongLong(
        &ok, text.startsWith(QStringLiteral("0x"), Qt::CaseInsensitive) ? 16 : 10);
    if (ok) *value = parsed;
    return ok;
}

} // namespace

EdlWorker::EdlWorker(QObject* parent)
    : QObject(parent)
{
}

EdlWorker::~EdlWorker() = default;

void EdlWorker::setState(SessionState state, const QString& detail)
{
    emit stateChanged(state, detail.isEmpty() ? stateText(state) : detail);
}

quint32 EdlWorker::sectorSize() const
{
    return m_storage == StorageType::Ufs ? 4096U : 512U;
}

bool EdlWorker::resolveLunCapacity(quint32 lun, quint64* sectors)
{
    const quint64 cached = m_lunSectorCounts.value(lun, 0);
    if (cached > 0) {
        if (sectors) *sectors = cached;
        return true;
    }
    // 已经确认这个 LUN 拿不到容量（空盘 + loader 不返回 storage_info）时不要再问。
    // 失败路径单次 getstorageinfo 自带两轮 20s 超时；一个 UFS 有 6 个 LUN，
    // 每个 XML 条目都重试一遍会让「空盘刷写」先卡几分钟才拒绝。
    if (m_lunCapacityUnavailable.contains(lun)) return false;
    // GPT 没给出容量（该 LUN 为空 / 分区表损坏 / 还没读过分区表）时，向 loader
    // 逐 LUN 问一次 getstorageinfo —— 空设备刷机包时 NUM_DISK_SECTORS 的唯一
    // 合法来源。问不到就返回 false：动态表达式必须中止，绝对起始扇区则由调用方
    // 跳过容量校验继续写入。
    if (!m_firehose) return false;
    quint64 bytes = 0;
    QString error;
    if (!m_firehose->getStorageInfo(lun, &bytes, &error) || bytes == 0) {
        m_lunCapacityUnavailable.insert(lun);
        return false;
    }
    const quint64 size = sectorSize();
    if (bytes < size) {
        m_lunCapacityUnavailable.insert(lun);
        return false;
    }
    const quint64 resolved = bytes / size;
    m_lunSectorCounts.insert(lun, resolved);
    m_lunCapacityUnavailable.remove(lun);
    if (sectors) *sectors = resolved;
    return true;
}

void EdlWorker::harvestLunCapacity(quint32 lun)
{
    if (m_lunSectorCounts.value(lun, 0) > 0) return; // GPT 已给出更权威的容量
    quint64 sectors = 0;
    if (!resolveLunCapacity(lun, &sectors)) return; // loader 没返回：静默，刷写时会报错
    emit logMessage(QStringLiteral("LUN %1 容量已由 getstorageinfo 解析：%2 扇区")
                        .arg(lun).arg(sectors));
}

void EdlWorker::fail(const QString& message, bool closeTransport)
{
    restoreProgressCallback();
    emit logMessage(QStringLiteral("错误：%1").arg(message));
    if (closeTransport) {
        m_firehose.reset();
        if (m_transport) m_transport->close();
        m_deviceInfo = {};
        m_lunSectorCounts.clear();
        m_lunCapacityUnavailable.clear();
        m_currentPartitions.clear();
        emit deviceInfoChanged(m_deviceInfo);
        emit partitionsReady(QVector<PartitionInfo>{});
        setState(SessionState::Failed, message);
    } else {
        // Parameter, source-file and local-save failures leave the established
        // Firehose channel usable, so keep the UI in the connected Ready state.
        setState(SessionState::Ready, message);
    }
    m_busy = false;
    emit operationFinished(false, message);
}

void EdlWorker::finish(const QString& message)
{
    if (m_cancelled.load(std::memory_order_relaxed)) {
        fail(QStringLiteral("操作已停止，任务未报告成功"));
        return;
    }
    restoreProgressCallback();
    emit logMessage(message);
    setState(SessionState::Ready);
    m_busy = false;
    emit operationFinished(true, message);
}

void EdlWorker::restoreProgressCallback()
{
    if (!m_firehose) return;
    m_firehose->setProgressCallback([this](quint64 current, quint64 total) {
        emit progressChanged(current, total);
    });
}

bool EdlWorker::ensureReady(const QString& operation)
{
    if (m_busy) {
        emit operationFinished(false, QStringLiteral("当前已有任务正在执行"));
        return false;
    }
    if (!m_transport || !m_transport->isOpen() || !m_firehose) {
        emit operationFinished(false, QStringLiteral("请先连接 EDL 设备再执行%1").arg(operation));
        return false;
    }
    m_busy = true;
    m_cancelled.store(false, std::memory_order_relaxed);
    emit progressChanged(0, 0);
    emit overallProgressChanged(0, 0);
    return true;
}

void EdlWorker::connectDevice(const QString& portName, const QString& programmerPath,
                              StorageType storage, const OplusVipPackage& vipPackage)
{
    if (m_busy) return;
    m_busy = true;
    m_cancelled.store(false, std::memory_order_relaxed);
    emit progressChanged(0, 0);
    emit overallProgressChanged(0, 3);
    m_storage = storage;
    // LUN 容量是**按设备**的：换设备 / 重连必须清空，否则上一台的容量会被
    // 当成这一台的 NUM_DISK_SECTORS 分母用（读分区表也会清，这里补上
    // 「没读分区表就直接刷写」的路径）。
    m_lunSectorCounts.clear();
    m_lunCapacityUnavailable.clear();
    m_deviceInfo = {};
    m_deviceInfo.portName = portName;
    m_deviceInfo.storage = storageName(storage).toUpper();
    m_deviceInfo.programmer = QFileInfo(programmerPath).fileName();
    m_deviceInfo.vipMode = vipPackage.enabled ? QStringLiteral("OPPO VIP")
                                              : QStringLiteral("标准 EDL");
    if (vipPackage.enabled) m_deviceInfo.brand = QStringLiteral("OPLUS");
    const QString initialChip = detectProgrammerChip(
        programmerPath, QStringList{vipPackage.packageDirectory});
    if (!initialChip.isEmpty()) {
        m_deviceInfo.model = qualcommChipDisplayName(initialChip);
    }

    if (portName.isEmpty()) {
        fail(QStringLiteral("请选择 Qualcomm 9008 串口"));
        return;
    }

    m_firehose.reset();
    m_transport = std::make_unique<SerialTransport>(&m_cancelled);
    QString error;

    setState(SessionState::OpeningPort);
    emit logMessage(QStringLiteral("打开端口 %1").arg(portName));
    // 端口刚枚举出来时，偶尔会有一次瞬时打开失败（驱动还在初始化/上一次
    // 句柄尚未释放）。这里重试一次，避免把「早 100ms」当成通信故障。
    bool portOpened = m_transport->open(portName, &error);
    if (!portOpened && m_cancelled.load(std::memory_order_relaxed) == false) {
        emit logMessage(QStringLiteral("首次打开端口失败（%1），150ms 后重试一次…").arg(error));
        QThread::msleep(150);
        error.clear();
        portOpened = m_transport->open(portName, &error);
    }
    if (!portOpened) {
        fail(error);
        return;
    }
    emit logMessage(QStringLiteral("串口配置：%1").arg(m_transport->openDiagnostics()));
    if (!initialChip.isEmpty()) {
        emit logMessage(QStringLiteral("Programmer 芯片标识：%1（本地元数据）")
                            .arg(initialChip));
    }

    const auto log = [this](const QString& line) { emit logMessage(line); };
    const auto progress = [this](quint64 current, quint64 total) {
        emit progressChanged(current, total);
    };

    emit logMessage(QStringLiteral("检测设备当前通信状态…"));
    QByteArray probeHeader;
    QString probeError;
    bool saharaDetected = false;
    bool pendingSaharaTransfer = false;
    // Most BootROMs either expose HELLO immediately or wait for a host kick.
    // Keep this passive window short; the active Sahara recovery below handles
    // delayed qcusbser delivery without adding several seconds to every connect.
    const int peekMs = 400;
    if (m_transport->peekExactly(8, &probeHeader, peekMs, &probeError)) {
        const auto* bytes = reinterpret_cast<const uchar*>(probeHeader.constData());
        const quint32 command = qFromLittleEndian<quint32>(bytes);
        const quint32 length = qFromLittleEndian<quint32>(bytes + 4);
        saharaDetected = command == 0x01 && length >= 48 && length <= 1024 * 1024;
        pendingSaharaTransfer = command == 0x04 && length >= 16 && length <= 1024 * 1024;
    } else if (m_transport->bufferedBytes() > 0) {
        // 只到部分字节：**必须用命令字确认**它是 Sahara（0x01 HELLO / 0x04
        // END_TRANSFER）。不能「见字节即 Sahara」—— 设备真在 Firehose 模式时，
        // programmer 启动日志/上一次句柄残留字节会让这里误判，随后向活着的
        // Firehose 会话写 Sahara 唤醒包，真机表现就是「连接失败」。
        const QByteArray prefix = m_transport->bufferedPreview(8);
        if (prefix.size() >= 4) {
            const auto* bytes = reinterpret_cast<const uchar*>(prefix.constData());
            const quint32 command = qFromLittleEndian<quint32>(bytes);
            const quint32 length = prefix.size() >= 8
                ? qFromLittleEndian<quint32>(bytes + 4) : 0;
            if (command == 0x01 && (prefix.size() < 8 || (length >= 48 && length <= 1024 * 1024))) {
                saharaDetected = true;
                emit logMessage(QStringLiteral("检测到 Sahara HELLO 部分帧（%1 字节），跳过 Firehose 探测")
                                    .arg(prefix.size()));
            } else if (command == 0x04 &&
                       (prefix.size() < 8 || (length >= 16 && length <= 1024 * 1024))) {
                pendingSaharaTransfer = true;
                emit logMessage(QStringLiteral("检测到 Sahara END_TRANSFER 部分帧（%1 字节），按「Programmer 已传输」处理")
                                    .arg(prefix.size()));
            } else {
                emit logMessage(QStringLiteral(
                    "端口有 %1 字节未读数据，但前缀命令字 0x%2 不是 Sahara，按 Firehose 流程处理")
                    .arg(prefix.size()).arg(command, 0, 16));
            }
        } else {
            emit logMessage(QStringLiteral(
                "端口仅到 %1 字节未读数据（不足 4 字节，无法判定 Sahara 命令字），按 Firehose 流程处理")
                .arg(prefix.size()));
        }
    }

    if (!saharaDetected && !pendingSaharaTransfer) {
        setState(SessionState::WaitingForFirehose, QStringLiteral("检测 Firehose 模式"));
        auto firehose = std::make_unique<FirehoseClient>(
            *m_transport, m_cancelled, log, progress);
        QString firehoseError;
        // 直连探测给 2s：programmer 刚启动/慢固件/后置 Hub 时，首个 <nop/> 的
        // ACK 可能晚于 1.2s。判负后再走 Sahara 流程，代价只是多等不到 1s。
        if (firehose->ping(&firehoseError, 2000)) {
            emit logMessage(QStringLiteral("状态检测：设备已处于 Firehose 模式，跳过引导传输"));
            m_firehose = std::move(firehose);
            if (vipPackage.enabled) m_firehose->resumeOplusVip(vipPackage.digestPath);

            QString storageError;
            quint64 storageBytes = 0;
            if (!m_firehose->getStorageInfo(0, &storageBytes, &storageError)) {
                emit logMessage(QStringLiteral("Firehose 存储尚未就绪，自动执行 Configure"));
                setState(SessionState::Configuring);
                if (!m_firehose->configure(storage, &error)) {
                    fail(error);
                    return;
                }
                storageError.clear();
                storageBytes = 0;
                if (!m_firehose->getStorageInfo(0, &storageBytes, &storageError)) {
                    emit logMessage(QStringLiteral("存储信息查询跳过：%1").arg(storageError));
                }
            } else {
                emit logMessage(QStringLiteral("Firehose 存储已配置，可直接读取分区表"));
            }
            // 同主链路：连接期收下 LUN0 容量，供「不读分区表直接刷 XML」用。
            const quint64 detectedSize = sectorSize();
            if (storageBytes >= detectedSize) {
                m_lunSectorCounts.insert(0, storageBytes / detectedSize);
                m_lunCapacityUnavailable.remove(0);
                emit logMessage(QStringLiteral("LUN0 容量已由 getstorageinfo 解析：%1 扇区")
                                    .arg(storageBytes / detectedSize));
            }

            if (m_deviceInfo.programmer.isEmpty()) {
                m_deviceInfo.programmer = QStringLiteral("已加载 Firehose");
            }
            m_firehose->enrichDeviceInfo(&m_deviceInfo);
            emit deviceInfoChanged(m_deviceInfo);
            emit overallProgressChanged(3, 3);
            m_busy = false;
            setState(SessionState::Ready);
            // 不再改 AppSettings：edlLastConnectMode 目前没有任何读取方，
            // worker 线程写共享单例只会引入无同步的跨线程写（见 EdlFlashPage
            // 里的模式记忆逻辑说明）。
            emit logMessage(QStringLiteral("EDL 通道接管完成"));
            emit operationFinished(true, QStringLiteral("设备连接成功"));
            return;
        }

        emit logMessage(QStringLiteral(
            "Firehose 探测未响应（2s）：设备可能不在 Firehose 模式，或 Programmer 启动较慢；"
            "切换为 Sahara 引导流程（若设备本就在 Firehose，重连一次通常可恢复）"));
        m_transport->close();
        QThread::msleep(220);
        if (!m_transport->open(portName, &error)) {
            fail(error);
            return;
        }
        emit logMessage(QStringLiteral("串口已按 Sahara 参数重新打开：%1")
                            .arg(m_transport->openDiagnostics()));
    } else if (saharaDetected) {
        emit logMessage(QStringLiteral("状态检测：设备处于 Sahara 模式，需要发送引导"));
    }

    bool programmerUploaded = false;
    if (pendingSaharaTransfer) {
        emit logMessage(QStringLiteral("状态检测：Programmer 已传输，正在完成 Sahara 交接"));
        setState(SessionState::SaharaHandshake, QStringLiteral("确认 Sahara DONE"));
        SaharaClient sahara(*m_transport, m_cancelled, log, progress);
        programmerUploaded = sahara.finishPendingTransfer(&error);
        if (!programmerUploaded) {
            // 🔴 旧行为：这一支失败就直接 fail()。设备会一直停在「已发 END_TRANSFER
            // 等主机回 DONE」的状态，下次连接 probe 又读到 0x04、又进同一分支、
            // 又同样失败 —— 形成「一次失败后再也发不了引导」的死路（而 else 分支
            // 有「候选轮询 + 重试 2 次 + 重开端口」三层恢复，结构本身不对称）。
            // 逃生口：重开端口后交给下面的完整 uploadProgrammer()，它自带
            // HELLO_RESPONSE + SWITCH_MODE + RESET_STATE_MACHINE 三轮唤醒。
            emit logMessage(QStringLiteral("Sahara 交接失败：%1").arg(error));
            emit logMessage(QStringLiteral(
                "重开端口并把状态机推回 HELLO，回退到完整引导流程"));
            m_transport->close();
            QThread::msleep(220);
            error.clear();
            if (!m_transport->open(portName, &error)) {
                fail(error);
                return;
            }
            emit logMessage(QStringLiteral("串口已重开：%1")
                                .arg(m_transport->openDiagnostics()));
        }
    }
    if (!programmerUploaded) {
        if (programmerPath.isEmpty() || !QFileInfo(programmerPath).isFile()) {
            fail(QStringLiteral("设备处于 Sahara 模式，请选择有效的 Firehose Programmer"));
            return;
        }

        QStringList programmerCandidates{programmerPath};
        if (vipPackage.enabled && !vipPackage.programmerCandidates.isEmpty()) {
            programmerCandidates = vipPackage.programmerCandidates;
            if (!programmerCandidates.contains(programmerPath, Qt::CaseInsensitive)) {
                programmerCandidates.prepend(programmerPath);
            }
        }

        bool terminalSaharaFailure = false;
        for (int candidateIndex = 0;
             candidateIndex < programmerCandidates.size() && !programmerUploaded &&
             !terminalSaharaFailure;
             ++candidateIndex) {
            const QString candidate = programmerCandidates.at(candidateIndex);
            m_deviceInfo.programmer = QFileInfo(candidate).fileName();
            const QString candidateChip = detectProgrammerChip(
                candidate, QStringList{vipPackage.packageDirectory});
            if (!candidateChip.isEmpty()) {
                m_deviceInfo.model = qualcommChipDisplayName(candidateChip);
            }
            if (candidateIndex > 0) {
                emit logMessage(QStringLiteral("Sahara 自动切换候选 Programmer：%1")
                                    .arg(m_deviceInfo.programmer));
            }

            for (int attempt = 0; attempt < 2; ++attempt) {
                setState(SessionState::SaharaHandshake);
                SaharaClient sahara(*m_transport, m_cancelled, log, progress);
                setState(SessionState::UploadingProgrammer);
                error.clear();
                quint32 saharaStatus = 0;
                if (sahara.uploadProgrammer(candidate, &m_deviceInfo,
                                            !vipPackage.enabled, &error,
                                            &saharaStatus)) {
                    programmerUploaded = true;
                    emit deviceInfoChanged(m_deviceInfo);
                    break;
                }

                const bool authenticationNak = saharaStatus == 0x21 ||
                                               saharaStatus == 0x22;
                const bool hasNextCandidate = candidateIndex + 1 < programmerCandidates.size();
                const bool retrySameCandidate = attempt == 0 && !authenticationNak;
                if ((retrySameCandidate || (authenticationNak && hasNextCandidate)) &&
                    !m_cancelled.load(std::memory_order_relaxed)) {
                    emit logMessage(authenticationNak
                        ? QStringLiteral("当前 Programmer 被 BootROM 校验拒绝，重新打开端口后尝试下一签名版本")
                        : QStringLiteral("Sahara 首次握手未完成，重新打开端口再试一次"));
                    m_transport->close();
                    QThread::msleep(800);
                    if (!m_transport->open(portName, &error)) break;
                    emit logMessage(QStringLiteral("串口重连参数：%1")
                                        .arg(m_transport->openDiagnostics()));
                }
                if (authenticationNak) break;
                if (attempt == 1) terminalSaharaFailure = true;
            }
        }
    }
    if (!programmerUploaded) {
        fail(error);
        return;
    }
    emit overallProgressChanged(1, 3);

    setState(SessionState::WaitingForFirehose);
    // 交接不再靠固定睡眠：programmer 从 Sahara DONE 到能应答 <nop> 的时间随固件
    // 差异很大，睡 700ms 对快固件是纯浪费，对慢固件又不够。改成下方按短超时
    // 递进试探，由设备实际响应决定何时继续。
    m_firehose = std::make_unique<FirehoseClient>(*m_transport, m_cancelled, log, progress);

    if (vipPackage.enabled) {
        setState(SessionState::OplusVipVerification);
        if (!m_firehose->initializeOplusVip(vipPackage.digestPath, vipPackage.signaturePath,
                                            storage, &error)) {
            fail(QStringLiteral("OPPO VIP 原生协议失败：%1").arg(error));
            return;
        }
    } else {
        // programmer 从 Sahara DONE 到能应答 <nop> 有一段不确定的启动时间。
        // 用短超时快速试探 + 逐次退避，快固件通常第一次就过，慢固件也不会
        // 因为「只等了一次」就判失败。总预算 ≈ 原来的 700ms 固定睡眠。
        static constexpr int kPingTimeouts[] = {120, 180, 300, 600, 1200};
        bool pinged = false;
        for (const int timeout : kPingTimeouts) {
            if (m_cancelled.load(std::memory_order_relaxed)) break;
            error.clear();
            if (m_firehose->ping(&error, timeout)) {
                pinged = true;
                break;
            }
        }
        if (!pinged) {
            fail(QStringLiteral("Firehose 启动检查失败：%1").arg(error));
            return;
        }
        setState(SessionState::Configuring);
        if (!m_firehose->configure(storage, &error)) {
            fail(error);
            return;
        }
    }

    emit overallProgressChanged(2, 3);
    QString infoError;
    quint64 storageBytes = 0;
    if (!m_firehose->getStorageInfo(0, &storageBytes, &infoError)) {
        emit logMessage(QStringLiteral("存储信息查询跳过：%1").arg(infoError));
    } else {
        // 连接期就把 LUN0 容量收下来：「connect → flashXml」不读分区表也能解析
        // NUM_DISK_SECTORS；其余 LUN 在读分区表 / 刷写时按需探测。
        const quint64 size = sectorSize();
        if (storageBytes >= size) {
            m_lunSectorCounts.insert(0, storageBytes / size);
            m_lunCapacityUnavailable.remove(0);
            emit logMessage(QStringLiteral("LUN0 容量已由 getstorageinfo 解析：%1 扇区")
                                .arg(storageBytes / size));
        }
    }
    emit overallProgressChanged(3, 3);

    if (m_deviceInfo.programmer.isEmpty()) {
        m_deviceInfo.programmer = QStringLiteral("已加载 Firehose");
    }
    m_firehose->enrichDeviceInfo(&m_deviceInfo);
    const QString identity = !m_deviceInfo.serial.isEmpty()
        ? m_deviceInfo.serial : m_deviceInfo.hwid;
    emit logMessage(QStringLiteral("设备信息：%1，CPUID %2，存储 %3%4")
                        .arg(m_deviceInfo.model.isEmpty() ? QStringLiteral("Qualcomm")
                                                         : m_deviceInfo.model,
                             identity.isEmpty() ? QStringLiteral("—") : identity,
                             m_deviceInfo.storage.isEmpty() ? storageName(storage).toUpper()
                                                            : m_deviceInfo.storage,
                             m_deviceInfo.storageProduct.isEmpty()
                                 ? QString()
                                 : QStringLiteral(" / %1%2").arg(
                                       m_deviceInfo.storageVendor.isEmpty()
                                           ? QString() : m_deviceInfo.storageVendor + QLatin1Char(' '),
                                       m_deviceInfo.storageProduct)));
    emit deviceInfoChanged(m_deviceInfo);

    m_busy = false;
    setState(SessionState::Ready);
    emit logMessage(QStringLiteral("EDL 通道初始化完成"));
    emit operationFinished(true, QStringLiteral("设备连接成功"));
}

void EdlWorker::disconnectDevice()
{
    m_cancelled.store(true, std::memory_order_relaxed);
    m_firehose.reset();
    if (m_transport) m_transport->close();
    m_busy = false;
    m_deviceInfo = {};
    m_lunSectorCounts.clear();
    m_lunCapacityUnavailable.clear();
    m_currentPartitions.clear();
    emit deviceInfoChanged(m_deviceInfo);
    emit partitionsReady(QVector<PartitionInfo>{});
    setState(SessionState::Disconnected);
    emit logMessage(QStringLiteral("EDL 连接已关闭"));
    emit operationFinished(true, QStringLiteral("连接已断开"));
}

void EdlWorker::readPartitionTable()
{
    if (!ensureReady(QStringLiteral("读取分区表"))) return;
    setState(SessionState::Reading, QStringLiteral("读取 GPT 分区表"));

    QVector<PartitionInfo> allPartitions;
    m_lunSectorCounts.clear();
    m_lunCapacityUnavailable.clear();
    const quint32 lunCount = m_storage == StorageType::Ufs ? 6U : 1U;
    const quint64 gptSectors = m_storage == StorageType::Ufs ? 6ULL : 34ULL;
    QString lastError;
    bool streamDesynced = false;
    emit overallProgressChanged(0, lunCount);

    for (quint32 lun = 0; lun < lunCount; ++lun) {
        emit progressChanged(0, 0);
        emit overallProgressChanged(lun, lunCount);
        if (m_cancelled.load(std::memory_order_relaxed)) {
            fail(QStringLiteral("操作已停止"));
            return;
        }
        emit logMessage(QStringLiteral("读取 LUN %1 主 GPT").arg(lun));
        QByteArray gpt;
        QString error;
        if (!m_firehose->readToByteArray(&gpt, 0, gptSectors, lun, sectorSize(), &error)) {
            emit logMessage(QStringLiteral("LUN %1：%2").arg(lun).arg(error));
            lastError = error;
            if (error.contains(QStringLiteral("串口读取超时")) ||
                error.contains(QStringLiteral("等待协议帧超时"))) {
                emit logMessage(QStringLiteral("RAW 数据流已失去同步，停止继续读取后续 LUN"));
                streamDesynced = true;
                break;
            }
            harvestLunCapacity(lun);
            continue;
        }
        QVector<PartitionInfo> partitions;
        QString crcWarning;
        if (!GptParser::parse(gpt, sectorSize(), lun, &partitions, &error, &crcWarning)) {
            emit logMessage(QStringLiteral("LUN %1 GPT：%2").arg(lun).arg(error));
            lastError = error;
            harvestLunCapacity(lun);
            continue;
        }
        if (!crcWarning.isEmpty()) {
            emit logMessage(QStringLiteral("LUN %1：%2").arg(lun).arg(crcWarning));
        }
        // 只有通过 GPT 结构解析的头才可提供容量，垃圾 backupLba 不能污染缓存。
        const quint64 backupLba = qFromLittleEndian<quint64>(
            reinterpret_cast<const uchar*>(gpt.constData() + sectorSize() + 32));
        if (backupLba > 0 && backupLba < std::numeric_limits<quint64>::max()) {
            const quint64 gptSectors = backupLba + 1;
            // Loader getstorageinfo is the authoritative capacity source;
            // GPT backupLba is only a cross-check for logging. Vendor
            // 'placeholder GPT + patch0' firmware images ship a stale
            // backupLba smaller than real capacity, so patch0 expands the
            // placeholder GPT afterwards. Taking min() poisons the cache
            // and blocks all reflash preflight checks from then on.
            quint64 chosen = gptSectors;
            quint64 infoBytes = 0;
            QString infoError;
            if (m_firehose->getStorageInfo(lun, &infoBytes, &infoError) &&
                infoBytes >= sectorSize()) {
                const quint64 infoSectors = infoBytes / sectorSize();
                if (infoSectors > 0) {
                    chosen = infoSectors;
                    if (infoSectors != gptSectors) {
                        emit logMessage(QStringLiteral(
                        "LUN%1 capacity mismatch: loader=%2 sectors, GPT backupLba+1=%3 sectors; using loader")
                                .arg(lun).arg(infoSectors).arg(gptSectors));
                    }
                }
            }
            m_lunSectorCounts.insert(lun, chosen);
        } else {
            harvestLunCapacity(lun);
        }
        allPartitions += partitions;
    }

    if (allPartitions.isEmpty()) {
        if (streamDesynced) {
            // 协议失步：后续帧全部不可信，必须拆连接（fail-closed）。
            fail(lastError.isEmpty() ? QStringLiteral("没有读取到有效 GPT") : lastError);
            return;
        }
        // 设备上就是没有 GPT（空设备 / 分区表被清 / LUN 从未分区）。这不是协议
        // 错误，Firehose 会话本身是好的 —— **保持连接**，让用户直接「选择资料」
        // 载入刷机包写入。
        // 🔴 旧行为在这里 fail(closeTransport=true) 拆连接，而 toggleConnection
        //    又置了「连上自动读 GPT」→ connect → 读 GPT → 失败 → 断开 无限循环，
        //    空设备永远刷不进去（2026-10-13 用户报修：lun0-5 分区没数据时无法
        //    选择刷机并写入刷机包）。
        m_currentPartitions.clear();
        const QString reason = lastError.isEmpty()
            ? QStringLiteral("各 LUN 均无有效分区数据")
            : lastError;
        // 空盘不是协议失败：分区表为空只是设备当前状态，Firehose 会话完全正常。
        // 用独立信号告诉 UI「没有 GPT，但可以按 XML 绝对扇区刷写」，并按成功语义
        // 收尾 —— 否则一键刷机在 onWorkerFinished 里被重置回 Idle，空盘永远走不到
        // XML 刷写；headless 客户端也会把「未分区」误判成通信错误。
        emit partitionTableUnavailable(reason);
        emit partitionsReady(QVector<PartitionInfo>{});
        emit overallProgressChanged(lunCount, lunCount);
        finish(QStringLiteral("未检测到 GPT 分区表（%1）；设备可能为空或分区表已损坏，"
                              "Firehose 会话保持连接，可按 rawprogram XML 的绝对扇区刷写。")
                   .arg(reason));
        return;
    }
    emit overallProgressChanged(lunCount, lunCount);
    m_currentPartitions = allPartitions;
    emit partitionsReady(allPartitions);
    finish(QStringLiteral("分区表读取完成，共 %1 个分区").arg(allPartitions.size()));
}

bool EdlWorker::readGptForActivation(QVector<PartitionInfo>* output) const
{
    if (!output || !m_firehose) return false;
    output->clear();
    const quint32 lunCount = m_storage == StorageType::Ufs ? 6U : 1U;
    const quint64 gptSectors = m_storage == StorageType::Ufs ? 6ULL : 34ULL;
    QVector<PartitionInfo> merged;
    for (quint32 lun = 0; lun < lunCount; ++lun) {
        if (m_cancelled.load(std::memory_order_relaxed)) return false;
        QByteArray gpt;
        QString error;
        if (!m_firehose->readToByteArray(&gpt, 0, gptSectors, lun, sectorSize(), &error)) {
            return false;
        }
        QVector<PartitionInfo> partitions;
        // 某个 LUN 没有 GPT（空盘 / 单槽）不是失败，跳过即可；只有所有 LUN
        // 都没读到有效表才算回读失败。
        if (!GptParser::parse(gpt, sectorSize(), lun, &partitions, &error)) continue;
        merged += partitions;
    }
    if (merged.isEmpty()) return false;
    *output = std::move(merged);
    return true;
}

void EdlWorker::readSystemVersionInfo()
{
    if (!ensureReady(QStringLiteral("读取系统版本信息"))) return;
    if (m_currentPartitions.isEmpty()) {
        fail(QStringLiteral("请先读取 GPT 分区表"), false);
        return;
    }
    setState(SessionState::Reading, QStringLiteral("读取系统版本信息"));
    emit progressChanged(0, 0);
    emit overallProgressChanged(0, 1);
    emit logMessage(QStringLiteral("开始从设备分区读取系统版本信息…"));

    const auto findPartition = [this](const QStringList& names) -> const PartitionInfo* {
        for (const QString& name : names) {
            for (const PartitionInfo& partition : std::as_const(m_currentPartitions)) {
                if (partition.name.compare(name, Qt::CaseInsensitive) == 0) return &partition;
            }
        }
        return nullptr;
    };
    const auto byteReader = [this](const PartitionInfo& partition) {
        return [this, partition](quint64 offset, quint32 length, QString* error) -> QByteArray {
            if (length == 0 || offset > partition.sectorCount() * sectorSize() ||
                length > partition.sectorCount() * sectorSize() - offset) return {};
            const quint64 alignedStart = offset / sectorSize() * sectorSize();
            const quint64 end = offset + length;
            const quint64 alignedEnd = ((end + sectorSize() - 1) / sectorSize()) * sectorSize();
            const quint64 count = (alignedEnd - alignedStart) / sectorSize();
            QByteArray raw;
            if (!m_firehose->readToByteArray(&raw,
                    partition.firstLba + alignedStart / sectorSize(), count,
                    partition.lun, sectorSize(), error, partition.name,
                    partition.name + QStringLiteral(".img"))) return {};
            return raw.mid(static_cast<qsizetype>(offset - alignedStart), length);
        };
    };

    SystemVersionInfo version;
    QString error;
    bool found = false;
    if (const PartitionInfo* super = findPartition(
            {QStringLiteral("super"), QStringLiteral("super_a")})) {
        emit logMessage(QStringLiteral("解析 super 动态分区元数据…"));
        found = SystemVersionReader::readSuper(
            byteReader(*super), super->sectorCount() * sectorSize(), &version, &error,
            [this](const QString& status) { emit logMessage(status); });
    }
    if (!found) {
        const QStringList candidates{QStringLiteral("my_manifest"), QStringLiteral("odm"),
            QStringLiteral("my_product"), QStringLiteral("vendor"),
            QStringLiteral("product"), QStringLiteral("system_ext"),
            QStringLiteral("system")};
        for (const QString& base : candidates) {
            const PartitionInfo* partition = findPartition(
                {base, base + QStringLiteral("_a"), base + QStringLiteral("_b")});
            if (!partition) continue;
            emit logMessage(QStringLiteral("解析 %1 版本信息…").arg(partition->name));
            QString localError;
            if (SystemVersionReader::readPhysical(
                    byteReader(*partition), partition->sectorCount() * sectorSize(),
                    &version, &localError)) found = true;
        }
    }
    if (!found || version.isEmpty()) {
        fail(error.isEmpty() ? QStringLiteral("设备分区中未识别到系统版本属性") : error,
             false);
        return;
    }

    if (!version.brand.isEmpty()) m_deviceInfo.brand = version.brand.toUpper();
    m_deviceInfo.productName = !version.marketName.isEmpty()
        ? version.marketName : version.model;
    m_deviceInfo.androidVersion = version.androidVersion;
    m_deviceInfo.systemVersion = version.systemVersion;
    m_deviceInfo.securityPatch = version.securityPatch;
    m_deviceInfo.buildFingerprint = version.fingerprint;
    emit deviceInfoChanged(m_deviceInfo);

    const auto logField = [this](const QString& title, const QString& value) {
        if (!value.isEmpty()) emit logMessage(QStringLiteral("%1：%2").arg(title, value));
    };
    logField(QStringLiteral("设备名称"), m_deviceInfo.productName);
    logField(QStringLiteral("品牌"), version.brand);
    logField(QStringLiteral("设备代号"), version.device);
    logField(QStringLiteral("平台"), version.platform);
    logField(QStringLiteral("Android"), version.androidVersion);
    logField(QStringLiteral("系统版本"), version.systemVersion);
    logField(QStringLiteral("OTA 版本"), version.otaVersion);
    logField(QStringLiteral("安全补丁"), version.securityPatch);
    logField(QStringLiteral("地区"), version.region);
    logField(QStringLiteral("编译日期"), version.buildDate);
    logField(QStringLiteral("系统指纹"), version.fingerprint);
    if (!version.fileSystems.isEmpty())
        emit logMessage(QStringLiteral("文件系统：%1").arg(version.fileSystems.join(QStringLiteral(" / "))));
    emit overallProgressChanged(1, 1);
    finish(QStringLiteral("系统版本信息读取完成"));
}

void EdlWorker::backupPartition(const PartitionInfo& partition, const QString& outputPath)
{
    if (!ensureReady(QStringLiteral("备份分区"))) return;
    setState(SessionState::Reading, QStringLiteral("备份 %1").arg(partition.name));
    emit overallProgressChanged(0, 1);

    QSaveFile output(outputPath);
    if (!output.open(QIODevice::WriteOnly)) {
        fail(QStringLiteral("创建备份文件失败：%1").arg(output.errorString()), false);
        return;
    }

    QString error;
    if (!m_firehose->readToDevice(output, partition.firstLba, partition.sectorCount(),
                                  partition.lun, sectorSize(), &error,
                                  partition.name, partition.name + QStringLiteral(".bin"))) {
        output.cancelWriting();
        fail(error);
        return;
    }
    if (m_cancelled.load(std::memory_order_relaxed)) {
        output.cancelWriting();
        fail(QStringLiteral("操作已停止，未提交备份文件"));
        return;
    }
    if (!output.commit()) {
        fail(QStringLiteral("保存备份失败：%1").arg(output.errorString()), false);
        return;
    }
    emit overallProgressChanged(1, 1);
    finish(QStringLiteral("分区 %1 已备份到 %2").arg(partition.name, outputPath));
}

void EdlWorker::backupPartitions(const QVector<PartitionInfo>& partitions,
                                 const QString& outputDirectory, bool generateXml)
{
    if (!ensureReady(QStringLiteral("批量读取分区"))) return;
    if (partitions.isEmpty() || outputDirectory.isEmpty()) {
        fail(QStringLiteral("批量读取参数为空"), false);
        return;
    }
    QDir directory(outputDirectory);
    if (!directory.exists() && !QDir().mkpath(outputDirectory)) {
        fail(QStringLiteral("创建备份目录失败：%1").arg(outputDirectory), false);
        return;
    }
    runBackupPartitions(partitions, outputDirectory, generateXml);
}

bool EdlWorker::readPartitionWithResume(QFile& output, BackupResumeState& resume,
                                        const PartitionInfo& partition, quint64 alreadyBytes,
                                        quint64* writtenSectors, QString* error)
{
    if (writtenSectors) *writtenSectors = 0;
    const quint32 xmlSectorSize = sectorSize();
    if (xmlSectorSize == 0 || partition.sectorCount() == 0) {
        if (error) *error = QStringLiteral("分区几何无效");
        return false;
    }

    // 分片读取：一次 readToDevice 覆盖整分区会让「已落盘」的粒度变成整分区，
    // 断线就全丢。按固定片长切分，每片写完立刻记进 sidecar。
    // 片长取 sectorCount 与 sliceBytes() 的较小者，至少 1 片，保证不会除零。
    const quint64 sliceSectors = qMax<quint64>(
        1, sliceBytes() / xmlSectorSize);
    const quint64 totalSectors = partition.sectorCount();
    QElapsedTimer saveThrottle;
    quint64 written = 0;

    for (quint64 offset = resume.nextPendingOffset(); offset < totalSectors;) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            if (error) *error = QStringLiteral("操作已停止");
            return false;
        }
        // 跳过已完成的区间：续传时可能有多段（中间失败过多次）。
        bool alreadyDone = false;
        for (const SectorRange& range : resume.ranges()) {
            if (range.contains(offset)) {
                offset = range.end();
                alreadyDone = true;
                break;
            }
        }
        if (alreadyDone) continue;

        const quint64 chunk = qMin(sliceSectors, totalSectors - offset);
        const quint64 absolute = partition.firstLba + offset;
        if (!output.seek(static_cast<qint64>(offset * xmlSectorSize))) {
            if (error) *error = QStringLiteral("定位备份文件失败：%1").arg(output.errorString());
            return false;
        }
        QString readError;
        if (!m_firehose->readToDevice(output, absolute, chunk, partition.lun, xmlSectorSize,
                                      &readError, partition.name,
                                      partition.name + QStringLiteral(".bin"))) {
            if (error) *error = readError;
            return false;
        }
        // 每片写完立刻落盘 + 记 sidecar，否则崩溃时这片等于白读。
        output.flush();
        resume.markCompleted(offset, chunk);
        written += chunk;
        if (writtenSectors) *writtenSectors = written;

        // sidecar 不必每片都写（tiny slice 场景会放大 IO），但不能拖太久：
        // 掉电时最多丢 1 秒的进度，重读成本可控。
        if (!saveThrottle.isValid() || saveThrottle.elapsed() >= 1000
            || offset + chunk >= totalSectors) {
            QString saveError;
            if (!resume.save(BackupResumeState::sidecarPath(output.fileName()), &saveError)) {
                // 记录失败不该中断备份本身，但必须让用户看见。
                emit logMessage(QStringLiteral("续传记录写入失败（不影响本次备份）：%1")
                                    .arg(saveError));
            }
            if (!saveThrottle.isValid()) saveThrottle.start();
            else saveThrottle.restart();
        }

        const quint64 doneBytes = (alreadyBytes + written) * xmlSectorSize;
        const quint64 totalBytes = totalSectors * xmlSectorSize;
        emit progressChanged(doneBytes, totalBytes);
        offset += chunk;
    }
    return true;
}

void EdlWorker::runBackupPartitions(const QVector<PartitionInfo>& partitions,
                                    const QString& outputDirectory, bool generateXml)
{
    const QDir directory(outputDirectory);
    quint64 totalBytes = 0;
    for (const PartitionInfo& partition : partitions) {
        totalBytes = saturatingAdd(totalBytes, partition.sectorCount() * sectorSize());
    }
    quint64 completed = 0;
    QStringList usedNames;
    QStringList outputNames;
    setState(SessionState::Reading,
             QStringLiteral("批量读取 %1 个分区").arg(partitions.size()));
    emit logMessage(QStringLiteral("回读任务：%1 个分区，总计 %2 字节，保存到 %3")
                        .arg(partitions.size()).arg(totalBytes).arg(outputDirectory));
    emit progressChanged(0, 0);
    emit overallProgressChanged(0, totalBytes);
    QElapsedTimer progressThrottle;

    for (qsizetype index = 0; index < partitions.size(); ++index) {
        const PartitionInfo& partition = partitions.at(index);
        QString outputName = partition.name;
        outputName.replace(QRegularExpression(QStringLiteral("[<>:\"/\\\\|?*]")),
                           QStringLiteral("_"));
        outputName += QStringLiteral(".img");
        if (usedNames.contains(outputName, Qt::CaseInsensitive)) {
            outputName = QStringLiteral("%1_lun%2.img").arg(partition.name).arg(partition.lun);
        }
        usedNames.push_back(outputName);
        outputNames.push_back(outputName);
        const QString outputPath = directory.filePath(outputName);
        // TMF 风格操作行（Start Read xxx.... → OK）
        const QString opBody = QStringLiteral("读取 %1（%2/%3，LUN %4）")
                                   .arg(partition.name)
                                   .arg(index + 1)
                                   .arg(partitions.size())
                                   .arg(partition.lun);
        emit logOperationBegin(opBody);
        const QString opEndBody = QStringLiteral("读取 %1").arg(partition.name);
        const auto opEnd = [this, &opEndBody](bool ok) {
            emit logOperationEnd(opEndBody, ok);
        };

        const quint64 partitionBytes = partition.sectorCount() * sectorSize();

        // 续传状态：几何指纹 + 已完成区间。sidecar 与镜像同目录，进程崩溃后
        // 仍可恢复。几何不一致（刷过机/换了 LUN）时 load 返回 false，按全新备份处理。
        BackupResumeState::Geometry geometry;
        geometry.partition = partition.name;
        geometry.lun = partition.lun;
        geometry.firstLba = partition.firstLba;
        geometry.sectorCount = partition.sectorCount();
        geometry.sectorSize = sectorSize();
        const QString sidecar = BackupResumeState::sidecarPath(outputPath);
        BackupResumeState resume;
        const bool resumed = resume.load(sidecar, geometry) && !resume.ranges().isEmpty();
        if (resumed) {
            const quint64 doneBytes = resume.completedSectors() * geometry.sectorSize;
            emit logMessage(QStringLiteral("续传 %1：已完成 %2 / %3 字节，从断点继续")
                                .arg(partition.name)
                                .arg(doneBytes).arg(partitionBytes));
        } else {
            resume.reset(geometry);
        }

        // 🔴 这里不能用 QSaveFile：它只在 commit() 时落盘，中途失败等于全部丢弃，
        //    断点续传就没有可续的东西了。改成普通文件 + 预分配到完整大小，让
        //    已读出的分片立刻落盘，崩溃后仍可校验续传。
        QFile output(outputPath);
        const QIODevice::OpenMode openMode = resumed
            ? (QIODevice::ReadWrite) : (QIODevice::ReadWrite | QIODevice::Truncate);
        if (!output.open(openMode)) {
            opEnd(false);
            fail(QStringLiteral("创建备份文件失败：%1").arg(output.errorString()), false);
            return;
        }
        if (!resumed && !output.resize(static_cast<qint64>(partitionBytes))) {
            opEnd(false);
            fail(QStringLiteral("预分配备份文件失败：%1").arg(output.errorString()), false);
            return;
        }

        const quint64 base = completed;
        // 续传时基准进度扣掉已完成部分，避免进度条从 0 开始跳。
        const quint64 resumedBytes = resume.completedSectors() * geometry.sectorSize;
        emit progressChanged(resumedBytes, partitionBytes);
        emit overallProgressChanged(saturatingAdd(base, resumedBytes), totalBytes);
        progressThrottle.invalidate();
        m_firehose->setProgressCallback([this, base, totalBytes, resumedBytes, &progressThrottle](
                                            quint64 current, quint64 currentTotal) {
            const bool finalUpdate = current >= currentTotal;
            if (progressThrottle.isValid() && !finalUpdate &&
                progressThrottle.elapsed() < 33) {
                return;
            }
            if (progressThrottle.isValid()) progressThrottle.restart();
            else progressThrottle.start();
            emit progressChanged(saturatingAdd(resumedBytes, current), currentTotal);
            emit overallProgressChanged(saturatingAdd(base, saturatingAdd(resumedBytes, current)),
                                        totalBytes);
        });
        QString error;
        quint64 writtenSectors = 0;
        if (!readPartitionWithResume(output, resume, partition, resumedBytes, &writtenSectors,
                                     &error)) {
            output.close();
            opEnd(false);
            // 保留 sidecar 与半成品文件：下次进来能接着读，这是续传的全部意义。
            fail(QStringLiteral("读取分区 %1 失败（已完成 %2 字节，可续传）：%3")
                     .arg(partition.name)
                     .arg(resumedBytes + writtenSectors * geometry.sectorSize)
                     .arg(error));
            return;
        }
        if (m_cancelled.load(std::memory_order_relaxed)) {
            output.close();
            opEnd(false);
            fail(QStringLiteral("操作已停止（已完成 %1 字节，可续传）")
                     .arg(resumedBytes + writtenSectors * geometry.sectorSize));
            return;
        }
        if (!output.flush()) {
            output.close();
            opEnd(false);
            fail(QStringLiteral("保存备份失败：%1").arg(output.errorString()), false);
            return;
        }
        output.close();
        BackupResumeState::remove(sidecar);
        completed = saturatingAdd(completed, partition.sectorCount() * sectorSize());
        emit progressChanged(partitionBytes, partitionBytes);
        emit overallProgressChanged(completed, totalBytes);
        opEnd(true);
    }

    m_firehose->setProgressCallback([this](quint64 current, quint64 total) {
        emit progressChanged(current, total);
    });
    if (generateXml) {
        QStringList generatedPaths;
        QString xmlError;
        if (!RawProgramWriter::writeBackup(outputDirectory, partitions, outputNames,
                                           sectorSize(), &generatedPaths, &xmlError)) {
            fail(xmlError, false);
            return;
        }
        for (const QString& path : generatedPaths) {
            emit logMessage(QStringLiteral("已生成回读 XML：%1").arg(path));
        }
    } else {
        emit logMessage(QStringLiteral("生成 XML 已关闭，本次仅保存分区镜像"));
    }
    finish(QStringLiteral("批量读取完成：%1 个分区，保存到 %2")
               .arg(partitions.size()).arg(outputDirectory));
}

void EdlWorker::flashPartition(const PartitionInfo& partition, const QString& imagePath)
{
    // 单分区与批量共用 sparse 解码、容量校验和默认保护策略。
    flashPartitions({partition}, {imagePath}, false);
}

void EdlWorker::flashPartitions(const QVector<PartitionInfo>& requestedPartitions,
                                const QStringList& requestedImagePaths,
                                bool allowProtected)
{
    if (!ensureReady(QStringLiteral("批量写入分区"))) return;
    if (requestedPartitions.isEmpty() || requestedPartitions.size() != requestedImagePaths.size()) {
        fail(QStringLiteral("分区与镜像数量不匹配，拒绝部分执行"), false);
        return;
    }
    QVector<PartitionInfo> partitions;
    QStringList imagePaths;
    for (qsizetype index = 0; index < requestedPartitions.size() &&
                              index < requestedImagePaths.size(); ++index) {
        if (!allowProtected && isProtectedPartitionName(requestedPartitions.at(index).name)) {
            emit logMessage(QStringLiteral("保护分区：跳过写入 %1")
                                .arg(requestedPartitions.at(index).name));
            continue;
        }
        partitions.push_back(requestedPartitions.at(index));
        imagePaths.push_back(requestedImagePaths.at(index));
    }
    if (partitions.isEmpty() || partitions.size() != imagePaths.size()) {
        fail(QStringLiteral("分区与镜像数量不匹配"), false);
        return;
    }

    QString rangeError;
    if (!validateEraseRanges(partitions, &rangeError)) {
        fail(QStringLiteral("写入范围校验失败：%1").arg(rangeError), false);
        return;
    }
    quint64 totalBytes = 0;
    QVector<bool> sparseImages;
    QVector<qint64> sourceSizes;
    sparseImages.reserve(imagePaths.size());
    sourceSizes.reserve(imagePaths.size());
    for (qsizetype index = 0; index < imagePaths.size(); ++index) {
        const QFileInfo image(imagePaths.at(index));
        if (!image.isFile() || image.size() <= 0) {
            fail(QStringLiteral("镜像文件错误：%1").arg(imagePaths.at(index)), false);
            return;
        }
        QFile probe(image.absoluteFilePath());
        if (!probe.open(QIODevice::ReadOnly)) {
            fail(QStringLiteral("打开镜像失败：%1").arg(probe.errorString()), false);
            return;
        }
        sourceSizes.push_back(probe.size());
        const bool sparse = SparseImage::hasSparseMagic(probe);
        sparseImages.push_back(sparse);
        if (sparse) {
            SparseImageInfo sparseInfo;
            QString sparseError;
            if (!SparseImage::inspect(probe, &sparseInfo, &sparseError)) {
                fail(QStringLiteral("%1：%2").arg(image.fileName(), sparseError), false);
                return;
            }
            if (sparseInfo.blockSize % sectorSize() != 0 ||
                sparseInfo.expandedSize() > partitions.at(index).sectorCount() * sectorSize()) {
                fail(QStringLiteral("Sparse 镜像 %1 展开后超过分区 %2 容量")
                         .arg(image.fileName(), partitions.at(index).name), false);
                return;
            }
            for (const SparseExtent& extent : sparseInfo.extents) {
                if (extent.type != SparseExtentType::Skip) {
                    totalBytes = saturatingAdd(
                        totalBytes, extent.blockCount * sparseInfo.blockSize);
                }
            }
        } else {
            const quint64 bytes = static_cast<quint64>(image.size());
            if (bytes > partitions.at(index).sectorCount() * sectorSize()) {
                fail(QStringLiteral("镜像 %1 超过分区 %2 容量")
                         .arg(image.fileName(), partitions.at(index).name), false);
                return;
            }
            totalBytes = saturatingAdd(totalBytes, bytes);
        }
    }
    if (totalBytes == 0) {
        fail(QStringLiteral("镜像中没有可传输的数据"), false);
        return;
    }

    quint64 completed = 0;
    setState(SessionState::Writing,
             QStringLiteral("批量写入 %1 个分区").arg(partitions.size()));
    emit progressChanged(0, 0);
    emit overallProgressChanged(0, totalBytes);
    for (qsizetype index = 0; index < partitions.size(); ++index) {
        const PartitionInfo& partition = partitions.at(index);
        const QString& imagePath = imagePaths.at(index);
        QFile input(imagePath);
        if (!input.open(QIODevice::ReadOnly)) {
            fail(QStringLiteral("打开镜像失败：%1").arg(input.errorString()), false);
            return;
        }
        if (input.size() != sourceSizes.at(index) ||
            SparseImage::hasSparseMagic(input) != sparseImages.at(index)) {
            fail(QStringLiteral("镜像在预检后发生变化，拒绝部分写入：%1").arg(imagePath), false);
            return;
        }
        // TMF 风格操作行：先起一行「写入 boot（1/12，LUN 0）....」，写完后在同一处
        // 补 OK / Error 并带耗时。原来是「写完才打一行」，中途卡住时看不出在写哪个分区。
        const QString opBody = QStringLiteral("写入 %1（%2/%3，LUN %4）")
                                   .arg(partition.name)
                                   .arg(index + 1)
                                   .arg(partitions.size())
                                   .arg(partition.lun);
        emit logOperationBegin(opBody);
        // 收尾行只写短名：长串进度信息在开始行已经有了，收尾行要读的是 OK/Error 和耗时。
        const QString opEndBody = QStringLiteral("写入 %1").arg(partition.name);
        const auto opEnd = [this, &opEndBody](bool ok) {
            emit logOperationEnd(opEndBody, ok);
        };
        QString error;
        if (sparseImages.at(index)) {
            SparseImageInfo sparseInfo;
            if (!SparseImage::inspect(input, &sparseInfo, &error)) {
                opEnd(false);
                fail(QStringLiteral("%1：%2").arg(QFileInfo(imagePath).fileName(), error), false);
                return;
            }
            if (sparseInfo.blockSize % sectorSize() != 0 ||
                sparseInfo.expandedSize() > partition.sectorCount() * sectorSize()) {
                opEnd(false);
                fail(QStringLiteral("Sparse 镜像在预检后变化或超过分区容量：%1")
                         .arg(partition.name), false);
                return;
            }
            const QVector<SparseExtent> mergedExtents =
                SparseImage::coalesce(sparseInfo.extents, sparseInfo.blockSize);
            emit logMessage(QStringLiteral("Android Sparse：%1 个块，展开 %2 字节")
                                .arg(sparseInfo.totalBlocks).arg(sparseInfo.expandedSize()));
            for (const SparseExtent& extent : mergedExtents) {
                if (extent.type == SparseExtentType::Skip) continue;
                const quint64 extentBytes = extent.blockCount * sparseInfo.blockSize;
                const quint64 targetSector = partition.firstLba +
                    extent.outputBlock * sparseInfo.blockSize / sectorSize();
                const bool ok = extent.type == SparseExtentType::Raw
                    ? programFileRange(input, extent.fileOffset, extentBytes, targetSector,
                                       partition.lun, sectorSize(), partition.name,
                                       QFileInfo(imagePath).fileName(), &completed,
                                       totalBytes, &error)
                    : programFillRange(extent.fillValue, extentBytes, targetSector,
                                       partition.lun, sectorSize(), partition.name,
                                       QFileInfo(imagePath).fileName(), &completed,
                                       totalBytes, &error);
                if (!ok) {
                    opEnd(false);
                    fail(QStringLiteral("写入分区 %1 失败：%2").arg(partition.name, error));
                    return;
                }
            }
        } else {
            const quint64 imageBytes = static_cast<quint64>(input.size());
            const quint64 base = completed;
            m_firehose->setProgressCallback([this, base, totalBytes](quint64 current,
                                                                     quint64 currentTotal) {
                emit progressChanged(current, currentTotal);
                emit overallProgressChanged(saturatingAdd(base, current), totalBytes);
            });
            if (!m_firehose->program(input, imageBytes, partition.firstLba,
                                     partition.sectorCount(), partition.lun, sectorSize(), &error,
                                     partition.name, QFileInfo(imagePath).fileName())) {
                opEnd(false);
                fail(QStringLiteral("写入分区 %1 失败：%2").arg(partition.name, error));
                return;
            }
            completed = saturatingAdd(completed, imageBytes);
            emit progressChanged(imageBytes, imageBytes);
            emit overallProgressChanged(completed, totalBytes);
        }
        opEnd(true);
    }

    m_firehose->setProgressCallback([this](quint64 current, quint64 total) {
        emit progressChanged(current, total);
    });
    finish(QStringLiteral("批量写入完成：%1 个分区").arg(partitions.size()));
}

bool EdlWorker::programFileRange(QFile& input, quint64 fileOffset, quint64 byteCount,
                                 quint64 targetStartSector, quint32 lun,
                                 quint32 xmlSectorSize, const QString& label,
                                 const QString& filename, quint64* completed,
                                 quint64 total, QString* error)
{
    if (input.size() < 0 || fileOffset > static_cast<quint64>(input.size()) ||
        byteCount == 0 || byteCount > static_cast<quint64>(input.size()) - fileOffset) {
        if (error) *error = QStringLiteral("镜像偏移或读取长度越界，文件可能在预检后发生变化");
        return false;
    }
    if (!input.seek(static_cast<qint64>(fileOffset))) {
        if (error) *error = QStringLiteral("定位镜像数据失败：%1").arg(input.errorString());
        return false;
    }
    // GPT 镜像在 program 前重算 CRC：与独立「写入 GPT」入口同一策略。厂商包里的
    // GPT 分区项常被 patch0 改过而 CRC 没更新，loader 会按 CRC 判定表损坏。
    if (looksLikeGptImage(label, filename) && byteCount <= 8ULL * 1024 * 1024) {
        QByteArray gptBytes = input.read(static_cast<qint64>(byteCount));
        if (static_cast<quint64>(gptBytes.size()) != byteCount) {
            if (error) *error = QStringLiteral("读取 GPT 镜像失败：%1").arg(input.errorString());
            return false;
        }
        const GptCrcStatus before = GptParser::checkCrcs(gptBytes, xmlSectorSize);
        QString crcError;
        if (!GptParser::updatePrimaryCrcs(&gptBytes, xmlSectorSize, &crcError)) {
            if (error) *error = QStringLiteral("GPT 镜像 CRC 重算失败：%1").arg(crcError);
            return false;
        }
        const qsizetype backupHeader =
            gptBytes.size() - static_cast<qsizetype>(xmlSectorSize);
        if (backupHeader >= static_cast<qsizetype>(xmlSectorSize) &&
            std::memcmp(gptBytes.constData() + backupHeader, "EFI PART", 8) == 0) {
            QString backupError;
            if (!GptParser::updateBackupRegionCrcs(&gptBytes, xmlSectorSize,
                                                   targetStartSector, &backupError)) {
                emit logMessage(QStringLiteral("备份 GPT CRC 未重算：%1").arg(backupError));
            }
        }
        if (before.structureValid && (!before.headerCrcOk || !before.entriesCrcOk)) {
            emit logMessage(QStringLiteral("GPT 镜像 %1 的 CRC 已重算后写入").arg(filename));
        }
        QBuffer gptBuffer;
        gptBuffer.setData(gptBytes);
        gptBuffer.open(QIODevice::ReadOnly);
        // 内容已被 CRC 修正，不再登记源文件映射，避免刷后内容校验误报。
        return programDeviceRange(gptBuffer, byteCount, targetStartSector, lun,
                                  xmlSectorSize, label, filename, completed, total, error);
    }
    if (!programDeviceRange(input, byteCount, targetStartSector, lun, xmlSectorSize,
                            label, filename, completed, total, error)) {
        return false;
    }
    // 记录「设备扇区 ← 源文件偏移」映射，供刷后内容比对（见 runPostFlashContentVerify）。
    recordWrittenSegment(lun, targetStartSector, byteCount, xmlSectorSize,
                         input.fileName(), fileOffset, label);
    return true;
}

bool EdlWorker::programDeviceRange(QIODevice& input, quint64 byteCount,
                                   quint64 targetStartSector, quint32 lun,
                                   quint32 xmlSectorSize, const QString& label,
                                   const QString& filename, quint64* completed,
                                   quint64 total, QString* error)
{
    if (xmlSectorSize == 0 || byteCount == 0 || !completed ||
        byteCount > std::numeric_limits<quint64>::max() - (xmlSectorSize - 1)) {
        if (error) *error = QStringLiteral("写入分片参数错误或长度溢出");
        return false;
    }
    const quint64 sectors = byteCount / xmlSectorSize + (byteCount % xmlSectorSize != 0);
    if (sectors > std::numeric_limits<quint64>::max() - targetStartSector) {
        if (error) *error = QStringLiteral("写入分片扇区范围溢出");
        return false;
    }
    quint64 rangeCompleted = 0;
    while (rangeCompleted < byteCount) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            if (error) *error = QStringLiteral("操作已停止");
            return false;
        }
        const quint64 chunkBytes = qMin(sliceBytes(), byteCount - rangeCompleted);
        const quint64 chunkSectors = (chunkBytes + xmlSectorSize - 1) / xmlSectorSize;
        const quint64 overallBase = *completed;
        const quint64 taskBase = rangeCompleted;
        m_firehose->setProgressCallback([this, overallBase, taskBase, byteCount, total](
                                            quint64 current, quint64) {
            emit progressChanged(saturatingAdd(taskBase, current), byteCount);
            emit overallProgressChanged(saturatingAdd(overallBase, current), total);
        });
        if (!m_firehose->program(input, chunkBytes,
                                 targetStartSector + rangeCompleted / xmlSectorSize,
                                 chunkSectors, lun, xmlSectorSize, error, label, filename)) {
            return false;
        }
        rangeCompleted += chunkBytes;
        *completed = saturatingAdd(*completed, chunkBytes);
        emit progressChanged(rangeCompleted, byteCount);
        emit overallProgressChanged(*completed, total);
    }
    return true;
}

bool EdlWorker::programFillRange(quint32 fillValue, quint64 byteCount,
                                 quint64 targetStartSector, quint32 lun,
                                 quint32 xmlSectorSize, const QString& label,
                                 const QString& filename, quint64* completed,
                                 quint64 total, QString* error)
{
    FillDevice fill(fillValue, byteCount);
    return programDeviceRange(fill, byteCount, targetStartSector, lun, xmlSectorSize,
                              label, filename, completed, total, error);
}

void EdlWorker::flashXml(const QStringList& xmlPaths, bool allowProtected, bool keepUserData)
{
    if (!ensureReady(QStringLiteral("XML 刷机"))) return;

    RawProgramPlan plan;
    QString error;
    if (!RawProgramParser::parse(xmlPaths, &plan, &error)) {
        fail(error, false);
        return;
    }
    // 「保留用户数据」（移植自 TMFTool 的「保数据」）：把 userdata / metadata 从
    // 计划里摘掉，等价于「刷系统但不清数据」。必须在重复目标检查与保护分区过滤
    // **之前**做 —— 否则日志里会出现「userdata 被写两次」这种不存在的警告。
    if (keepUserData) {
        QStringList skipped;
        int removed = 0;
        for (qsizetype index = plan.entries.size(); index > 0; --index) {
            const RawProgramEntry& entry = plan.entries.at(index - 1);
            const QString name = normalizedPartitionName(
                !entry.label.isEmpty() ? entry.label : entry.filename);
            if (name != QLatin1String("userdata") && name != QLatin1String("metadata")) continue;
            plan.entries.removeAt(index - 1);
            ++removed;
            if (!skipped.contains(name, Qt::CaseInsensitive)) skipped.push_back(name);
        }
        if (removed > 0) {
            emit logMessage(QStringLiteral(
                "保留用户数据：已从刷写计划中移除 %1 条（%2），用户数据不会被清除。")
                                .arg(removed)
                                .arg(skipped.join(QStringLiteral("、"))));
        } else {
            emit logMessage(QStringLiteral(
                "保留用户数据：计划中没有 userdata / metadata 条目，本次无额外跳过。"));
        }
    }
    // 标准 XML 与非标准 XML 可混选，混选/包内重复时同一 LUN+起始扇区会被写两次。
    // 这里按**最终执行顺序**报一次，事后才能解释「为什么这个分区是另一份镜像」。
    {
        QHash<QString, QString> owners;
        QStringList duplicates;
        for (const RawProgramEntry& entry : std::as_const(plan.entries)) {
            if (!entry.startSectorResolved) continue;
            const QString key = QStringLiteral("%1/%2").arg(entry.lun).arg(entry.startSector);
            const QString owner = QStringLiteral("%1(%2)")
                                      .arg(QFileInfo(entry.xmlPath).fileName(),
                                           entry.label.isEmpty() ? entry.filename : entry.label);
            auto it = owners.constFind(key);
            if (it == owners.constEnd()) {
                owners.insert(key, owner);
            } else if (it.value() != owner) {
                duplicates.push_back(QStringLiteral("LUN %1 起始扇区 %2：%3 → 后被 %4 覆盖")
                                         .arg(entry.lun).arg(entry.startSector)
                                         .arg(it.value(), owner));
            }
        }
        if (!duplicates.isEmpty()) {
            QStringList shown = duplicates.mid(0, 10);
            if (duplicates.size() > shown.size()) {
                shown.push_back(QStringLiteral("……另有 %1 处未列出")
                                    .arg(duplicates.size() - shown.size()));
            }
            emit logMessage(QStringLiteral(
                "【注意】计划中有 %1 处同一目标被重复写入，按 XML 顺序后者覆盖前者：%2")
                                .arg(duplicates.size())
                                .arg(shown.join(QStringLiteral("；"))));
        }
    }
    QVector<RawProgramEntry> protectedRanges;
    QHash<QString, int> removedProtected;
    for (qsizetype index = plan.entries.size(); index > 0; --index) {
        const RawProgramEntry& entry = plan.entries.at(index - 1);
        if (!allowProtected && isProtectedPartitionMapping(entry.label, entry.filename)) {
            protectedRanges.push_back(entry);
            removedProtected[normalizedPartitionName(
                !entry.label.isEmpty() ? entry.label : entry.filename)]++;
            plan.entries.removeAt(index - 1);
        }
    }
    if (!allowProtected) {
        for (const PartitionInfo& partition : std::as_const(m_currentPartitions)) {
            if (!isProtectedPartitionName(partition.name)) continue;
            RawProgramEntry range;
            range.label = partition.name;
            range.lun = partition.lun;
            range.startSector = partition.firstLba;
            range.startSectorResolved = true;
            range.sectorCount = partition.sectorCount();
            range.sectorSize = sectorSize();
            protectedRanges.push_back(range);
        }
    }
    for (auto it = removedProtected.cbegin(); it != removedProtected.cend(); ++it) {
        emit logMessage(QStringLiteral("保护分区：已跳过 %1 的 %2 个 XML program 条目")
                            .arg(it.key()).arg(it.value()));
    }

    const auto entryStartSector = [this](const RawProgramEntry& entry,
                                         quint64* startSector) {
        if (entry.startSectorResolved) {
            *startSector = entry.startSector;
            return true;
        }
        // 动态扇区表达式先要该 LUN 的总扇区数：读分区表时从 GPT 备份头拿到的值
        // 优先；空设备（该 LUN 没有 GPT）时 resolveLunCapacity 向 loader 逐 LUN
        // 问 getstorageinfo。两条路都断 → false → 调用方 fail-closed 中止，
        // 绝不允许把 0 当容量算偏移。
        quint64 diskSectors = 0;
        if (!resolveLunCapacity(entry.lun, &diskSectors)) return false;
        return resolveSectorExpression(entry.startSectorExpression, diskSectors,
                                       startSector);
    };

    const auto rangeEnd = [](quint64 start, quint64 count) {
        if (count == 0) return start;
        return count - 1 > std::numeric_limits<quint64>::max() - start
            ? std::numeric_limits<quint64>::max() : start + count - 1;
    };
    const auto protectedConflict = [&](const RawProgramEntry& entry, quint64 start,
                                       QString* protectedName) {
        const quint64 end = rangeEnd(start, entry.sectorCount);
        for (const RawProgramEntry& protectedEntry : std::as_const(protectedRanges)) {
            if (entry.lun != protectedEntry.lun) continue;
            quint64 protectedStart = 0;
            if (!entryStartSector(protectedEntry, &protectedStart)) continue;
            const quint64 protectedEnd = rangeEnd(protectedStart,
                                                  protectedEntry.sectorCount);
            if (start <= protectedEnd && protectedStart <= end) {
                if (protectedName) *protectedName = protectedEntry.label;
                return true;
            }
        }
        return false;
    };

    for (const RawProgramEntry& protectedEntry : std::as_const(protectedRanges)) {
        quint64 start = 0;
        if (entryStartSector(protectedEntry, &start)) {
            emit logMessage(QStringLiteral("保护范围已锁定：%1，LUN %2，扇区 %3-%4")
                                .arg(protectedEntry.label).arg(protectedEntry.lun)
                                .arg(start).arg(rangeEnd(start, protectedEntry.sectorCount)));
        }
    }

    if (!allowProtected) {
        for (qsizetype index = plan.entries.size(); index > 0; --index) {
            const RawProgramEntry& entry = plan.entries.at(index - 1);
            quint64 start = 0;
            if (!entryStartSector(entry, &start)) continue;
            QString protectedName;
            if (!protectedConflict(entry, start, &protectedName)) continue;
            emit logMessage(QStringLiteral("保护分区：XML 条目 %1 与 %2 的物理范围重叠，已跳过")
                                .arg(entry.label, protectedName));
            plan.entries.removeAt(index - 1);
        }
    }

    QStringList preflightDetails;
    if (!RawProgramParser::inspect(plan, sectorSize(), &preflightDetails, &error)) {
        fail(QStringLiteral("刷写前源包预检失败：%1").arg(error), false);
        return;
    }
    quint64 totalBytes = 0;
    QSet<quint32> capacityWarned;
    for (RawProgramEntry& entry : plan.entries) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            fail(QStringLiteral("操作已停止（尚未开始写入）"), false);
            return;
        }
        // 记下解析前是否为动态表达式：动态起点必须依赖 LUN 容量，绝对扇区则不需要。
        const bool dynamicStart = !entry.startSectorResolved;
        quint64 resolvedStart = 0;
        if (!entryStartSector(entry, &resolvedStart)) {
            fail(QStringLiteral("LUN %1 容量未知，未能解析动态扇区 %2：请重新读取分区表，"
                                "或确认设备已返回该 LUN 的存储容量。")
                     .arg(entry.lun).arg(entry.startSectorExpression), false);
            return;
        }
        if (entry.sectorCount == 0) {
            fail(QStringLiteral("XML 条目 %1 的写入扇区数为 0").arg(entry.filename), false);
            return;
        }
        quint64 diskSectors = 0;
        const bool capacityKnown = resolveLunCapacity(entry.lun, &diskSectors);
        if (capacityKnown) {
            if (resolvedStart >= diskSectors ||
                entry.sectorCount > diskSectors - resolvedStart) {
                fail(QStringLiteral("XML 条目 %1 的写入范围越界：LUN %2 起始扇区 %3，"
                                    "长度 %4，容量 %5 扇区")
                         .arg(entry.filename).arg(entry.lun).arg(resolvedStart)
                         .arg(entry.sectorCount).arg(diskSectors), false);
                return;
            }
        } else if (dynamicStart) {
            // entryStartSector 已经会因容量未知失败；这里兜底，避免未来改动后
            // 把未解析的动态表达式当成 0 写出去。
            fail(QStringLiteral("LUN %1 容量未知，无法解析动态扇区 %2")
                     .arg(entry.lun).arg(entry.startSectorExpression), false);
            return;
        } else if (!capacityWarned.contains(entry.lun)) {
            // 空盘 / 分区表损坏时 loader 常常不返回 storage_info。此时 XML 里的
            // 绝对起始扇区本身就可以直接写，不能因为「无法校验上界」而拒绝整包。
            // 只对每个 LUN 警告一次，避免几百个条目刷屏。
            capacityWarned.insert(entry.lun);
            emit logMessage(QStringLiteral(
                "LUN %1 容量未知：按 XML 中的绝对起始扇区直接写入，跳过该 LUN 的越界校验"
                "（空盘/未分区设备属正常情况）。")
                                .arg(entry.lun));
        }
        entry.startSector = resolvedStart;
        entry.startSectorResolved = true;
        QString protectedName;
        if (protectedConflict(entry, resolvedStart, &protectedName)) {
            fail(QStringLiteral("XML 条目 %1 与受保护分区 %2 的物理范围重叠，任务已终止")
                     .arg(entry.label, protectedName), false);
            return;
        }
        if (entry.sectorSize != sectorSize()) {
            fail(QStringLiteral("%1 的扇区大小为 %2，当前存储配置为 %3")
                     .arg(entry.filename).arg(entry.sectorSize).arg(sectorSize()), false);
            return;
        }
        if (entry.sectorCount > std::numeric_limits<quint64>::max() / entry.sectorSize) {
            fail(QStringLiteral("XML 写入范围溢出：%1").arg(entry.filename), false);
            return;
        }

        if (entry.dynamicSuper) {
            DynamicSuperPlan dynamicPlan;
            if (!DynamicSuperPlanner::create(entry.xmlPath, entry.sourcePath,
                                             &dynamicPlan, &error)) {
                fail(QStringLiteral("super META 计划错误：%1").arg(error), false);
                return;
            }
            if (dynamicPlan.blockDeviceSize > entry.sectorCount * entry.sectorSize) {
                fail(QStringLiteral("super_def 容量大于 XML 中的 super 分区"), false);
                return;
            }
            totalBytes = saturatingAdd(totalBytes, dynamicPlan.totalWriteBytes());
            continue;
        }

        QFile file(entry.sourcePath);
        if (!file.open(QIODevice::ReadOnly)) {
            fail(QStringLiteral("打开镜像失败：%1").arg(file.errorString()), false);
            return;
        }
        entry.sourceSizeAtPreflight = file.size();
        const bool sparse = entry.sparse || SparseImage::hasSparseMagic(file);
        if (sparse) {
            if (entry.fileSectorOffset != 0) {
                fail(QStringLiteral("sparse 镜像要求 file_sector_offset 为 0：%1")
                         .arg(entry.filename), false);
                return;
            }
            SparseImageInfo sparseInfo;
            if (!SparseImage::inspect(file, &sparseInfo, &error)) {
                fail(QStringLiteral("%1：%2").arg(entry.filename, error), false);
                return;
            }
            if (sparseInfo.blockSize % entry.sectorSize != 0 ||
                sparseInfo.expandedSize() > entry.sectorCount * entry.sectorSize) {
                fail(QStringLiteral("sparse 展开范围超出 XML 目标：%1").arg(entry.filename), false);
                return;
            }
            // 相邻同类 extent 先合并：逐 chunk 一次 program 命令 = 逐 chunk 一次
            // XML 往返 + 一次 ACK 等待，万级 chunk 的镜像上这是主要额外耗时。
            const QVector<SparseExtent> mergedExtents =
                SparseImage::coalesce(sparseInfo.extents, sparseInfo.blockSize);
            quint64 sparseTransferBytes = 0;
            for (const SparseExtent& extent : sparseInfo.extents) {
                if (extent.type == SparseExtentType::Skip) continue;
                sparseTransferBytes = saturatingAdd(
                    sparseTransferBytes, extent.blockCount * sparseInfo.blockSize);
            }
            totalBytes = saturatingAdd(totalBytes, sparseTransferBytes);
        } else {
            const quint64 offset = entry.fileSectorOffset * entry.sectorSize;
            if (file.size() <= 0 || offset >= static_cast<quint64>(file.size())) {
                fail(QStringLiteral("镜像偏移超出当前文件：%1").arg(entry.filename), false);
                return;
            }
            const quint64 available = static_cast<quint64>(file.size()) - offset;
            totalBytes = saturatingAdd(totalBytes,
                                       qMin(available, entry.sectorCount * entry.sectorSize));
        }
    }
    if (totalBytes == 0) {
        fail(QStringLiteral("XML 中没有可传输的数据"), false);
        return;
    }

    setState(SessionState::Writing, QStringLiteral("按 rawprogram XML 刷写"));
    // 这一行在界面上是**区段标题**（居中带横线），标记「这批刷写从哪开始」。
    // plan.warnings 不在这里重复 —— 选包时 MainWindow 已经逐条打过，
    // 同一条「混选重复目标」在日志里出现两遍只会让用户以为出了两次问题。
    emit logMessage(QStringLiteral("开始刷写：%1 个 XML，%2 个 program 条目")
                        .arg(plan.xmlPaths.size()).arg(plan.entries.size()));
    if (plan.dynamicSuperCount > 0) {
        emit logMessage(QStringLiteral("检测到 %1 个 super 条目：其中 %2 个走 META 免合并写入")
                            .arg(plan.superEntryCount).arg(plan.dynamicSuperCount));
    } else if (plan.superEntryCount > 1) {
        emit logMessage(QStringLiteral("检测到 %1 个 super 分段条目：按 XML 逐段直写")
                            .arg(plan.superEntryCount));
    }

    emit progressChanged(0, 0);
    emit overallProgressChanged(0, totalBytes);
    quint64 completed = 0;
    int activeIndex = 0;
    const int activeCount = plan.entries.size();

    // 刷写末尾的 GPT 修复 / 启动激活决策输入：只统计**实际执行**的条目。
    // A/B 计数用分区名后缀（label 优先），不依赖当前设备 GPT（可能是旧表/空盘）。
    int wroteACount = 0;
    int wroteBCount = 0;
    int gptEntries = 0;
    for (const RawProgramEntry& entry : std::as_const(plan.entries)) {
        const QString name = entry.label.isEmpty() ? entry.filename : entry.label;
        if (name.endsWith(QLatin1String("_a"), Qt::CaseInsensitive)) ++wroteACount;
        else if (name.endsWith(QLatin1String("_b"), Qt::CaseInsensitive)) ++wroteBCount;
        if (looksLikeGptImage(entry.label, entry.filename)) ++gptEntries;
    }

    const auto restoreProgress = [this] {
        if (!m_firehose) return;
        m_firehose->setProgressCallback([this](quint64 current, quint64 total) {
            emit progressChanged(current, total);
        });
    };

    for (const RawProgramEntry& entry : plan.entries) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            restoreProgress();
            fail(QStringLiteral("操作已停止"));
            return;
        }
        quint64 targetStartSector = 0;
        if (!entryStartSector(entry, &targetStartSector)) {
            restoreProgress();
            fail(QStringLiteral("解析动态扇区失败：%1").arg(entry.startSectorExpression), false);
            return;
        }
        ++activeIndex;
        QString sourceName = entry.filename;
        const QString resolvedFileName = QFileInfo(entry.sourcePath).fileName();
        if (!entry.dynamicSuper && !resolvedFileName.isEmpty() &&
            resolvedFileName.compare(entry.filename, Qt::CaseInsensitive) != 0) {
            sourceName += QStringLiteral(" [%1]").arg(resolvedFileName);
        }
        // TMF 风格操作行（Start Write xxx.... → OK）。这一层是**最外层**：super 的
        // 多个子镜像 / 多个 extent 都落在同一次操作里，所以只能在这一层起收尾对，
        // 内部细节继续走普通日志行（嵌套 begin 会把 LogView 的计时覆盖掉）。
        OperationScope op(
            [this](const QString& body) { emit logOperationBegin(body); },
            [this](const QString& body, bool ok) { emit logOperationEnd(body, ok); },
            QStringLiteral("刷写 %1（%2/%3，LUN %4）")
                .arg(entry.label.isEmpty() ? sourceName : entry.label)
                .arg(activeIndex)
                .arg(activeCount)
                .arg(entry.lun),
            QStringLiteral("刷写 %1").arg(entry.label.isEmpty() ? sourceName : entry.label));
        emit logMessage(QStringLiteral("XML %1/%2：%3 → %4，LUN %5，起始扇区 %6")
                            .arg(activeIndex).arg(activeCount)
                            .arg(sourceName, entry.label.isEmpty()
                                                       ? QStringLiteral("(无标签)") : entry.label)
                            .arg(entry.lun).arg(targetStartSector));

        if (entry.dynamicSuper) {
            DynamicSuperPlan dynamicPlan;
            if (!DynamicSuperPlanner::create(entry.xmlPath, entry.sourcePath,
                                             &dynamicPlan, &error)) {
                restoreProgress();
                fail(QStringLiteral("super META 计划错误：%1").arg(error), false);
                return;
            }
            if (dynamicPlan.blockDeviceSize > entry.sectorCount * entry.sectorSize) {
                restoreProgress();
                fail(QStringLiteral("super META 在预检后发生变化或容量越界"), false);
                return;
            }
            emit logMessage(QStringLiteral(
                "super 走 META 免合并写入：LP %1.%2，%3 个槽位，%4 个镜像，共 %5 字节")
                .arg(dynamicPlan.metadataMajorVersion).arg(dynamicPlan.metadataMinorVersion)
                .arg(dynamicPlan.metadataSlotCount).arg(dynamicPlan.images.size())
                .arg(dynamicPlan.totalWriteBytes()));
            emit logMessage(QStringLiteral("写入 super metadata：%1 字节")
                                .arg(dynamicPlan.metadataImage.size()));
            QBuffer metadataBuffer(&dynamicPlan.metadataImage);
            metadataBuffer.open(QIODevice::ReadOnly);
            if (!programDeviceRange(metadataBuffer,
                                    static_cast<quint64>(dynamicPlan.metadataImage.size()),
                                    targetStartSector, entry.lun, entry.sectorSize,
                                    QStringLiteral("super"), dynamicPlan.metadataFilename,
                                    &completed, totalBytes, &error)) {
                restoreProgress();
                fail(QStringLiteral("super metadata 写入失败：%1").arg(error));
                return;
            }

            for (qsizetype imageIndex = 0; imageIndex < dynamicPlan.images.size();
                 ++imageIndex) {
                const DynamicSuperImage& image = dynamicPlan.images.at(imageIndex);
                emit logMessage(QStringLiteral("super %1/%2：%3 ← %4，分配 %5 字节")
                                    .arg(imageIndex + 1).arg(dynamicPlan.images.size())
                                    .arg(image.partitionName, QFileInfo(image.sourcePath).fileName())
                                    .arg(image.allocatedSize));
                DynamicImageDevice source(image);
                if (!source.initialize(&error)) {
                    restoreProgress();
                    fail(QStringLiteral("动态分区 %1：%2").arg(image.partitionName, error),
                         false);
                    return;
                }
                for (const DynamicSuperExtent& extent : image.extents) {
                    if (extent.physicalOffset % entry.sectorSize != 0 ||
                        extent.byteCount % entry.sectorSize != 0 ||
                        extent.physicalOffset > dynamicPlan.blockDeviceSize ||
                        extent.byteCount > dynamicPlan.blockDeviceSize - extent.physicalOffset) {
                        restoreProgress();
                        fail(QStringLiteral("动态分区 extent 未按 Firehose 扇区对齐：%1")
                                 .arg(image.partitionName), false);
                        return;
                    }
                    const quint64 targetSector = targetStartSector +
                        extent.physicalOffset / entry.sectorSize;
                    if (!programDeviceRange(source, extent.byteCount, targetSector,
                                            entry.lun, entry.sectorSize,
                                            QStringLiteral("super"),
                                            dynamicPlan.metadataFilename,
                                            &completed, totalBytes, &error)) {
                        restoreProgress();
                        fail(QStringLiteral("动态分区 %1 写入失败：%2")
                                 .arg(image.partitionName, error));
                        return;
                    }
                }
            }
            op.ok();
            continue;
        }

        QFile file(entry.sourcePath);
        if (!file.open(QIODevice::ReadOnly)) {
            restoreProgress();
            fail(QStringLiteral("打开镜像失败：%1").arg(file.errorString()), false);
            return;
        }
        if (file.size() != entry.sourceSizeAtPreflight) {
            restoreProgress();
            fail(QStringLiteral("镜像长度在预检后发生变化，拒绝部分写入：%1")
                     .arg(entry.filename), false);
            return;
        }
        const QString payloadFilename = QFileInfo(entry.sourcePath).fileName().isEmpty()
            ? entry.filename : QFileInfo(entry.sourcePath).fileName();
        const bool sparse = entry.sparse || SparseImage::hasSparseMagic(file);
        if (sparse) {
            SparseImageInfo sparseInfo;
            if (!SparseImage::inspect(file, &sparseInfo, &error)) {
                restoreProgress();
                fail(QStringLiteral("%1：%2").arg(entry.filename, error), false);
                return;
            }
            if (entry.fileSectorOffset != 0 || sparseInfo.blockSize % entry.sectorSize != 0 ||
                sparseInfo.expandedSize() > entry.sectorCount * entry.sectorSize) {
                restoreProgress();
                fail(QStringLiteral("sparse 在预检后发生变化或展开范围越界：%1")
                         .arg(entry.filename), false);
                return;
            }
            // 与规划循环（上方 totalBytes 统计）同一口径：相邻同类 extent
            // 先合并再逐段 program —— 两处必须用同一个 coalesce，否则按
            // 合并后的段数估的进度和实际传输量对不上。
            const QVector<SparseExtent> mergedExtents =
                SparseImage::coalesce(sparseInfo.extents, sparseInfo.blockSize);
            emit logMessage(QStringLiteral(
                "Android sparse：%1 个块 / %2 个 chunk（相邻同类合并为 %3 段传输），展开 %4 字节，不生成临时 raw 文件")
                .arg(sparseInfo.totalBlocks).arg(sparseInfo.extents.size())
                .arg(mergedExtents.size()).arg(sparseInfo.expandedSize()));
            for (const SparseExtent& extent : mergedExtents) {
                const quint64 extentBytes = extent.blockCount * sparseInfo.blockSize;
                const quint64 targetSector = targetStartSector +
                    extent.outputBlock * sparseInfo.blockSize / entry.sectorSize;
                bool ok = true;
                if (extent.type == SparseExtentType::Skip) {
                    continue;
                } else if (extent.type == SparseExtentType::Raw) {
                    ok = programFileRange(file, extent.fileOffset, extentBytes, targetSector,
                                          entry.lun, entry.sectorSize, entry.label,
                                          payloadFilename, &completed, totalBytes, &error);
                } else {
                    ok = programFillRange(extent.fillValue, extentBytes, targetSector,
                                          entry.lun, entry.sectorSize, entry.label,
                                          payloadFilename, &completed, totalBytes, &error);
                }
                if (!ok) {
                    restoreProgress();
                    fail(QStringLiteral("XML 条目 %1 写入失败：%2").arg(entry.filename, error));
                    return;
                }
            }
        } else {
            const quint64 offset = entry.fileSectorOffset * entry.sectorSize;
            if (file.size() <= 0 || offset >= static_cast<quint64>(file.size())) {
                restoreProgress();
                fail(QStringLiteral("镜像在预检后发生变化，偏移超出当前文件：%1")
                         .arg(entry.filename), false);
                return;
            }
            const quint64 bytes = qMin(static_cast<quint64>(file.size()) - offset,
                                       entry.sectorCount * entry.sectorSize);
            if (!programFileRange(file, offset, bytes, targetStartSector, entry.lun,
                                  entry.sectorSize, entry.label, payloadFilename,
                                  &completed, totalBytes, &error)) {
                restoreProgress();
                fail(QStringLiteral("XML 条目 %1 写入失败：%2").arg(entry.filename, error));
                return;
            }
        }
        op.ok();
    }
    QStringList patchPaths;
    const QRegularExpression rawprogramName(
        QStringLiteral("^rawprogram([0-9]+)\\.xml$"),
        QRegularExpression::CaseInsensitiveOption);
    const auto addPatch = [&](const QDir& dir, quint32 lun) {
        const QString patchPath = dir.filePath(QStringLiteral("patch%1.xml").arg(lun));
        if (!patchPaths.contains(patchPath, Qt::CaseInsensitive) && QFileInfo::exists(patchPath)) {
            patchPaths.push_back(patchPath);
        }
    };
    for (const QString& xmlPath : plan.xmlPaths) {
        const QDir xmlDirectory(QFileInfo(xmlPath).absolutePath());
        // patchN.xml 的 N 是 **LUN 号**，不是 rawprogram 的文件名序号。
        // rawprogram_unsparse0.xml 这类「非标准命名」也会覆盖 LUN 0 —— 只按文件名
        // 匹配会漏掉 patch0.xml（真实包：联想 QPST，LUN 0 只有 unsparse 这一个文件，
        // LUN 1..5 才有标准命名的 rawprogram1..5.xml）。以 plan 里的 physical
        // partition_number 为准找 patch，两个口径都覆盖。
        QSet<quint32> lunsFromXml;
        for (const RawProgramEntry& entry : plan.entries) {
            if (entry.xmlPath == xmlPath) lunsFromXml.insert(entry.lun);
        }
        for (const RawProgramEntry& entry : plan.eraseOnlyEntries) {
            if (entry.xmlPath == xmlPath) lunsFromXml.insert(entry.lun);
        }
        for (quint32 lun : lunsFromXml) addPatch(xmlDirectory, lun);
        const QRegularExpressionMatch match = rawprogramName.match(QFileInfo(xmlPath).fileName());
        if (match.hasMatch()) addPatch(xmlDirectory, match.captured(1).toUInt());
    }

    int appliedPatches = 0;
    int crcPatches = 0;
    QStringList skippedPatches;
    for (const QString& patchPath : patchPaths) {
        emit logMessage(QStringLiteral("Patch：%1").arg(QFileInfo(patchPath).fileName()));
        // 先嗅探：LUN 容量未知时，含 NUM_DISK_SECTORS 的 DISK patch 无法下发。
        // rawprogram 已经写完，这里再 fail 只会把「刷完了」显示成「刷失败」。
        // 跳过这类 patch，结束时统一提示用户先读 GPT 让容量就位。
        QString patchContent;
        {
            QFile probe(patchPath);
            if (!probe.open(QIODevice::ReadOnly)) {
                restoreProgress();
                fail(QStringLiteral("打开 Patch XML 失败：%1").arg(patchPath), false);
                return;
            }
            patchContent = QString::fromUtf8(probe.readAll());
        }
        const QRegularExpression diskPatchPattern(
            QStringLiteral("<patch\\b[^>]*filename=\"DISK\"[^>]*>"),
            QRegularExpression::CaseInsensitiveOption);
        const QRegularExpression lunPattern(
            QStringLiteral("physical_partition_number=\"([0-9]+)\""),
            QRegularExpression::CaseInsensitiveOption);
        bool needsCapacity = false;
        quint32 patchLun = 0;
        bool lunParsed = false;
        for (auto it = diskPatchPattern.globalMatch(patchContent); it.hasNext();) {
            const QString element = it.next().captured(0);
            if (element.contains(QStringLiteral("NUM_DISK_SECTORS"), Qt::CaseInsensitive)) {
                needsCapacity = true;
            }
            const QRegularExpressionMatch lunMatch = lunPattern.match(element);
            if (lunMatch.hasMatch()) {
                patchLun = lunMatch.captured(1).toUInt();
                lunParsed = true;
            }
        }
        if (needsCapacity && lunParsed) {
            quint64 scratch = 0;
            if (!resolveLunCapacity(patchLun, &scratch)) {
                skippedPatches.push_back(patchPath);
                continue;
            }
        }
        QFile patchFile(patchPath);
        if (!patchFile.open(QIODevice::ReadOnly)) {
            restoreProgress();
            fail(QStringLiteral("打开 Patch XML 失败：%1").arg(patchPath), false);
            return;
        }
        QXmlStreamReader reader(&patchFile);
        while (!reader.atEnd()) {
            reader.readNext();
            if (!reader.isStartElement() ||
                reader.name().compare(QLatin1String("patch"), Qt::CaseInsensitive) != 0) {
                continue;
            }
            const QXmlStreamAttributes attrs = reader.attributes();
            if (attrs.value(QLatin1String("filename")).toString().compare(
                    QStringLiteral("DISK"), Qt::CaseInsensitive) != 0) {
                continue;
            }
            quint64 patchSectorSize = 0;
            quint64 byteOffset = 0;
            quint64 lun = 0;
            quint64 sizeInBytes = 0;
            if (!parseUnsignedText(attrs.value(QLatin1String("SECTOR_SIZE_IN_BYTES")).toString(),
                                   &patchSectorSize) ||
                !parseUnsignedText(attrs.value(QLatin1String("byte_offset")).toString(),
                                   &byteOffset) ||
                !parseUnsignedText(attrs.value(QLatin1String("physical_partition_number")).toString(),
                                   &lun) ||
                !parseUnsignedText(attrs.value(QLatin1String("size_in_bytes")).toString(),
                                   &sizeInBytes) || lun > std::numeric_limits<quint32>::max()) {
                restoreProgress();
                fail(QStringLiteral("Patch XML 参数错误：%1").arg(QFileInfo(patchPath).fileName()),
                     false);
                return;
            }
            quint64 diskSectors = 0;
            const bool capacityKnown =
                resolveLunCapacity(static_cast<quint32>(lun), &diskSectors);
            const QString startExpression =
                attrs.value(QLatin1String("start_sector")).toString();
            const QString valueExpression = attrs.value(QLatin1String("value")).toString();
            QString startSector;
            QString value;
            // 绝对表达式（纯数字）不依赖 NUM_DISK_SECTORS，LUN 容量未知时也能应用；
            // 只有动态表达式会在 diskSectors == 0 时返回 false。空盘刷写必须先让
            // 这类 patch 通过，否则 rawprogram 写了、patch 却把整次任务判失败。
            if (!resolvePatchExpression(startExpression, diskSectors, &startSector)) {
                restoreProgress();
                fail(capacityKnown
                         ? QStringLiteral("Patch start_sector 解析失败：LUN %1（%2）")
                               .arg(lun).arg(QFileInfo(patchPath).fileName())
                         : QStringLiteral("Patch start_sector 依赖 LUN 容量（NUM_DISK_SECTORS），"
                                          "但 LUN %1 容量未知：%2")
                               .arg(lun).arg(QFileInfo(patchPath).fileName()),
                     false);
                return;
            }
            // value 可能是常量 / NUM_DISK_SECTORS 表达式，也可能是设备侧 CRC32。
            // CRC32 必须按 XML 顺序回读**设备此刻**的内容：前面的 patch 已经落盘，
            // 这样算出来的才是最终该写进 GPT 头的值（历史实现直接判失败）。
            const PatchValuePlan valuePlan = planPatchValue(valueExpression);
            if (valuePlan.kind == PatchValueKind::Crc32) {
                QString crcStartText;
                if (!resolvePatchExpression(valuePlan.start, diskSectors, &crcStartText)) {
                    restoreProgress();
                    fail(capacityKnown
                             ? QStringLiteral("CRC32 起点解析失败：LUN %1（%2）")
                                   .arg(lun).arg(QFileInfo(patchPath).fileName())
                             : QStringLiteral("CRC32 起点依赖 LUN 容量（NUM_DISK_SECTORS），"
                                              "但 LUN %1 容量未知：%2")
                                   .arg(lun).arg(QFileInfo(patchPath).fileName()),
                         false);
                    return;
                }
                bool startOk = false;
                const quint64 crcStart = crcStartText.toULongLong(&startOk);
                const std::optional<quint64> crcSectors =
                    startOk ? sectorsForBytes(valuePlan.numBytes,
                                              static_cast<quint32>(patchSectorSize))
                            : std::nullopt;
                if (!crcSectors.has_value()) {
                    restoreProgress();
                    fail(QStringLiteral("CRC32 参数非法：LUN %1（%2）")
                             .arg(lun).arg(QFileInfo(patchPath).fileName()),
                         false);
                    return;
                }
                QByteArray crcSource;
                if (!m_firehose->readToByteArray(&crcSource, crcStart, *crcSectors,
                                                 static_cast<quint32>(lun),
                                                 static_cast<quint32>(patchSectorSize), &error)) {
                    restoreProgress();
                    fail(QStringLiteral("回读设备计算 CRC32 失败：LUN %1 扇区 %2（%3）")
                             .arg(lun).arg(crcStart).arg(error));
                    return;
                }
                if (static_cast<quint64>(crcSource.size()) < valuePlan.numBytes) {
                    restoreProgress();
                    fail(QStringLiteral("回读字节不足：需要 %1 字节，只拿到 %2（LUN %3）")
                             .arg(valuePlan.numBytes).arg(crcSource.size()).arg(lun));
                    return;
                }
                value = QString::number(crc32Ieee(
                    QByteArrayView(crcSource.constData(),
                                   static_cast<qsizetype>(valuePlan.numBytes))));
            } else if (!resolvePatchExpression(valuePlan.start, diskSectors, &value)) {
                restoreProgress();
                fail(capacityKnown
                         ? QStringLiteral("Patch value 表达式解析失败：LUN %1（%2）")
                               .arg(lun).arg(QFileInfo(patchPath).fileName())
                         : QStringLiteral("Patch value 依赖 LUN 容量（NUM_DISK_SECTORS），"
                                          "但 LUN %1 容量未知：%2")
                               .arg(lun).arg(QFileInfo(patchPath).fileName()),
                     false);
                return;
            }
            if (!m_firehose->patch(static_cast<quint32>(patchSectorSize), byteOffset,
                                   static_cast<quint32>(lun), sizeInBytes,
                                   startSector, value, &error)) {
                restoreProgress();
                fail(QStringLiteral("Patch %1 应用失败：%2")
                         .arg(QFileInfo(patchPath).fileName(), error));
                return;
            }
            if (valuePlan.kind == PatchValueKind::Crc32) ++crcPatches;
            ++appliedPatches;
        }
        if (reader.hasError()) {
            restoreProgress();
            fail(QStringLiteral("Patch XML 解析失败：%1").arg(reader.errorString()), false);
            return;
        }
    }
    if (appliedPatches > 0) {
        emit logMessage(crcPatches > 0
                            ? QStringLiteral("GPT Patch 应用完成：%1 条 DISK patch"
                                             "（含 %2 条设备侧 CRC32）")
                                  .arg(appliedPatches).arg(crcPatches)
                            : QStringLiteral("GPT Patch 应用完成：%1 条 DISK patch")
                                  .arg(appliedPatches));
    }

    // GPT 修复（主备同步 + CRC）：只在确实写过 GPT 或应用过 DISK patch 时尝试。
    // 多策略回退全部失败也不是致命错误 —— 分区数据已经落地，报告给用户决定。
    if (gptEntries > 0 || appliedPatches > 0) {
        emit logMessage(QStringLiteral("修复 GPT（主备同步 + CRC）…"));
        if (!m_firehose->fixGpt(-1, false, &error)) {
            emit logMessage(QStringLiteral("GPT 修复未完成：%1").arg(error));
        }
    }

    // 启动激活安全策略（移植 SakuraEDL）：只在 patch XML 成功应用后才允许激活；
    // 激活前回读 GPT 判断 A/B 槽位，无 A/B 分区时不发 setbootablestoragedrive ——
    // UFS 上强行 LUN0 会让刷完的设备起不来。
    if (appliedPatches > 0) {
        emit logMessage(QStringLiteral("检测到已应用 patch：回读 GPT 后判定启动槽位…"));
        QVector<PartitionInfo> gptForActivation;
        if (!readGptForActivation(&gptForActivation)) {
            emit logMessage(QStringLiteral("安全模式回读 GPT 失败：已跳过刷写末尾启动分区激活"));
        } else {
            const BootSlotDecision decision = BootSlotSelector::decide(
                m_storage, gptForActivation, wroteACount, wroteBCount);
            emit logMessage(QStringLiteral("启动槽位判定：%1").arg(decision.detail));
            if (decision.bootLun < 0) {
                emit logMessage(QStringLiteral("跳过启动分区激活（无 A/B 或槽位无法判定）"));
            } else if (m_firehose->setBootableStorageDrive(
                           static_cast<quint32>(decision.bootLun), &error)) {
                emit logMessage(QStringLiteral("启动分区激活完成：LUN %1").arg(decision.bootLun));
            } else {
                emit logMessage(QStringLiteral("启动分区激活未确认，保留已完成刷写：%1").arg(error));
            }
        }
    } else {
        emit logMessage(QStringLiteral("本次未应用 patch XML，按安全策略跳过刷写末尾启动分区激活"));
    }

    restoreProgress();
    // 刷后自动校验（off/sample/full，默认 sample）。只读操作，不改变刷写结果；
    // 🔴 校验失败/通信异常**不并入成功消息**：finish 的消息只表达「刷写是否成功」，
    //    否则用户会把「校验读回失败」误判成刷机/EDL 通信失败（日志里单独说明）。
    QString verifySummary;
    try {
        verifySummary = runPostFlashVerify(false);
    } catch (...) { verifySummary = QStringLiteral("异常（不影响刷写结果）"); }
    QString doneMsg = QStringLiteral("XML 刷机完成：%1 个 program 条目，super 全程免合并").arg(activeCount);
    if (verifySummary.contains(QStringLiteral("通过")))
        doneMsg += QStringLiteral("；刷后校验通过");
    else if (!verifySummary.isEmpty() && verifySummary != QStringLiteral("已关闭"))
        emit logMessage(QStringLiteral("刷后校验未完成：%1（不影响本次刷写结果）")
                            .arg(verifySummary));
    if (!skippedPatches.isEmpty()) {
        // 以前只报一个总数，用户无从判断「哪个 patch 没应用、GPT 是不是被写坏了」。
        for (const QString& skipped : skippedPatches) {
            emit logMessage(QStringLiteral("  跳过 patch：%1").arg(QFileInfo(skipped).fileName()));
        }
        emit logMessage(QStringLiteral(
            "警告：%1 个 patch 因 LUN 容量未知未应用；写入已完成，但这些 GPT 字段补丁未落地。"
            "请先读取分区表（或连接设备后重新刷写）让容量就位后再刷一次")
                            .arg(skippedPatches.size()));
    }
    finish(doneMsg);
}

bool EdlWorker::validateEraseRange(const PartitionInfo& partition, QString* error)
{
    const quint64 bytesPerSector =
        partition.sectorSizeBytes ? partition.sectorSizeBytes : sectorSize();
    const quint64 requested = partition.sectorCount();
    if (requested == 0 || partition.lastLba < partition.firstLba || bytesPerSector == 0 ||
        requested > std::numeric_limits<quint64>::max() / bytesPerSector) {
        if (error) {
            *error = QStringLiteral("分区 %1 的范围为空、倒置或字节长度溢出，已拒绝操作").arg(partition.name);
        }
        return false;
    }
    quint64 capacity = 0;
    const bool capacityKnown = resolveLunCapacity(partition.lun, &capacity) && capacity > 0;
    if (!capacityKnown) {
        if (partition.absoluteSectorRange) {
            // rawprogram XML absolute sectors are part of the package, same policy as
            // absolute-start-sector rawprogram writes on blank LUNs.
            emit logMessage(QStringLiteral(
                "LUN %1 capacity unknown; erasing XML absolute range [%2, %3] (%4 sectors)")
                                .arg(partition.lun).arg(partition.firstLba)
                                .arg(partition.lastLba).arg(requested));
            return true;
        }
        if (error) {
            *error = QStringLiteral(
                "无法确定 LUN %1 的容量，已中止擦除 %2（不允许在容量未知时下发 erase）")
                .arg(partition.lun).arg(partition.name);
        }
        return false;
    }
    if (partition.firstLba >= capacity || requested > capacity - partition.firstLba) {
        if (error) {
            *error = QStringLiteral(
                "分区 %1 的擦除范围越界，已中止：LUN %2 容量 %3 扇区，"
                "请求擦除 [%4, %5)（%6 扇区 / %7）")
                .arg(partition.name).arg(partition.lun).arg(capacity)
                .arg(partition.firstLba).arg(partition.firstLba + requested)
                .arg(requested).arg(describeBytes(requested * bytesPerSector));
        }
        return false;
    }
    return true;
}

void EdlWorker::erasePartition(const PartitionInfo& partition)
{
    if (!ensureReady(QStringLiteral("擦除分区"))) return;

    QString error;
    if (!validateEraseRange(partition, &error)) {
        fail(error, false); // 本地范围问题：Firehose 会话本身是好的，别拆连接
        return;
    }

    setState(SessionState::Erasing, QStringLiteral("擦除 %1").arg(partition.name));
    const quint64 bytesPerSector = partition.sectorSizeBytes ? partition.sectorSizeBytes : sectorSize();
    const quint64 totalBytes = partition.sectorCount() * bytesPerSector;
    emit progressChanged(0, totalBytes);
    emit overallProgressChanged(0, totalBytes);

    const FirehoseClient::EraseOutcome outcome = m_firehose->erase(
        partition.firstLba, partition.sectorCount(), partition.lun, static_cast<quint32>(bytesPerSector),
        &error, partition.name, partition.name + QStringLiteral(".bin"));
    if (outcome == FirehoseClient::EraseOutcome::Failed) {
        fail(error);
        return;
    }
    if (outcome == FirehoseClient::EraseOutcome::NotLanded) {
        // 「假擦除」：loader 回了 ACK 但数据还在。绝不能显示「擦除完成」。
        fail(error, false);
        return;
    }
    emit progressChanged(totalBytes, totalBytes);
    emit overallProgressChanged(totalBytes, totalBytes);
    finish(QStringLiteral("分区 %1 擦除完成%2")
               .arg(partition.name, eraseVerificationSuffix(outcome)));
}

void EdlWorker::erasePartitions(const QVector<PartitionInfo>& requestedPartitions,
                                bool allowProtected)
{
    if (!ensureReady(QStringLiteral("批量擦除分区"))) return;
    QVector<PartitionInfo> partitions;
    for (const PartitionInfo& partition : requestedPartitions) {
        if (!allowProtected && isProtectedPartitionName(partition.name)) {
            emit logMessage(QStringLiteral("保护分区：跳过擦除 %1").arg(partition.name));
        } else {
            partitions.push_back(partition);
        }
    }
    if (partitions.isEmpty()) {
        fail(QStringLiteral("批量擦除列表为空"), false);
        return;
    }

    // 范围校验必须一次性做完再动手：擦到一半才发现越界，会留下「擦了一半」的
    // 半成品状态，比直接拒绝更危险。
    QString rangeError;
    if (!validateEraseRanges(partitions, &rangeError)) {
        fail(rangeError, false);
        return;
    }
    runErasePartitions(partitions);
}

bool EdlWorker::validateEraseRanges(const QVector<PartitionInfo>& partitions, QString* error)
{
    for (const PartitionInfo& partition : partitions) {
        QString rangeError;
        if (!validateEraseRange(partition, &rangeError)) {
            if (error) *error = rangeError;
            return false;
        }
    }
    return true;
}

void EdlWorker::runErasePartitions(const QVector<PartitionInfo>& partitions)
{
    quint64 plannedBytes = 0;
    for (const PartitionInfo& partition : partitions) {
        const quint64 bytesPerSector = partition.sectorSizeBytes ? partition.sectorSizeBytes : sectorSize();
        const quint64 bytes = partition.sectorCount() * bytesPerSector;
        plannedBytes = bytes > std::numeric_limits<quint64>::max() - plannedBytes
            ? std::numeric_limits<quint64>::max()
            : plannedBytes + bytes;
    }

    setState(SessionState::Erasing,
             QStringLiteral("批量擦除 %1 个分区，共 %2")
                 .arg(partitions.size()).arg(describeBytes(plannedBytes)));
    // 旧行为在这里 setProgressCallback({}) —— 整个擦除只剩 0% 与 100% 两个状态，
    // 界面看起来像「点一下就完成」，是「假擦除」观感的来源之一。现在按分区字节
    // 数推进，并保留回调。
    m_firehose->setProgressCallback([this](quint64 current, quint64 total) {
        emit progressChanged(current, total);
    });
    emit progressChanged(0, plannedBytes);
    emit overallProgressChanged(0, static_cast<quint64>(partitions.size()));

    quint64 doneBytes = 0;
    quint64 unverifiedCount = 0;
    for (qsizetype index = 0; index < partitions.size(); ++index) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            fail(QStringLiteral("操作已停止"), false);
            return;
        }
        const PartitionInfo& partition = partitions.at(index);
        const quint64 bytesPerSector = partition.sectorSizeBytes ? partition.sectorSizeBytes : sectorSize();
        const quint64 bytes = partition.sectorCount() * bytesPerSector;
        emit progressChanged(doneBytes, plannedBytes);
        // TMF 风格操作行（Start Erase xxx.... → OK）
        const QString opBody = QStringLiteral("擦除 %1（%2/%3，LUN %4，%5 扇区）")
                                   .arg(partition.name)
                                   .arg(index + 1)
                                   .arg(partitions.size())
                                   .arg(partition.lun)
                                   .arg(partition.sectorCount());
        emit logOperationBegin(opBody);
        const QString opEndBody = QStringLiteral("擦除 %1").arg(partition.name);
        const auto opEnd = [this, &opEndBody](bool ok) {
            emit logOperationEnd(opEndBody, ok);
        };
        QString error;
        const FirehoseClient::EraseOutcome outcome = m_firehose->erase(
            partition.firstLba, partition.sectorCount(), partition.lun, static_cast<quint32>(bytesPerSector),
            &error, partition.name, partition.name + QStringLiteral(".bin"));
        if (outcome == FirehoseClient::EraseOutcome::Failed) {
            opEnd(false);
            fail(QStringLiteral("擦除分区 %1 失败：%2").arg(partition.name, error));
            return;
        }
        if (outcome == FirehoseClient::EraseOutcome::NotLanded) {
            opEnd(false);
            fail(QStringLiteral("已处理 %1/%2 个分区后中止（%3）——%4")
                     .arg(index).arg(partitions.size()).arg(partition.name, error),
                 false);
            return;
        }
        if (outcome == FirehoseClient::EraseOutcome::Unverified) ++unverifiedCount;
        doneBytes += bytes;
        emit progressChanged(doneBytes, plannedBytes);
        emit overallProgressChanged(static_cast<quint64>(index + 1),
                                    static_cast<quint64>(partitions.size()));
        opEnd(true);
    }
    finish(QStringLiteral("批量擦除完成：%1 个分区%2")
               .arg(partitions.size())
               .arg(unverifiedCount == 0
                        ? QStringLiteral("（全部已回读校验）")
                        : QStringLiteral("（其中 %1 个结果未校验）").arg(unverifiedCount)));
}

void EdlWorker::rebootDevice(bool toEdl)
{
    const QString destination = toEdl ? QStringLiteral("9008 模式")
                                      : QStringLiteral("系统");
    if (!ensureReady(QStringLiteral("重启到%1").arg(destination))) return;
    setState(SessionState::Rebooting, QStringLiteral("重启到%1").arg(destination));
    emit progressChanged(0, 1);
    emit overallProgressChanged(0, 1);
    QString error;
    bool acknowledged = false;
    if (!m_firehose->reboot(toEdl, &error, &acknowledged)) {
        fail(error);
        return;
    }
    emit progressChanged(1, 1);
    emit overallProgressChanged(1, 1);
    closeSessionAfterReboot(destination, acknowledged);
}

void EdlWorker::closeSessionAfterReboot(const QString& destination, bool acknowledged)
{
    if (!acknowledged) {
        // fire-and-close：命令已写出但设备没回最终 ACK。不能承诺「设备一定在
        // 重启」——否则用户会拿这个前提去判断下一步还能不能发引导。
        emit logMessage(QStringLiteral(
            "重启命令已提交但未获设备确认（设备可能切换端口时直接断开）。"
            "若设备仍停留在 EDL，可直接重新点击连接重新下发引导。"));
    }
    m_firehose.reset();
    m_transport->close();
    m_deviceInfo = {};
    m_lunSectorCounts.clear();
    m_lunCapacityUnavailable.clear();
    m_currentPartitions.clear();
    emit deviceInfoChanged(m_deviceInfo);
    emit partitionsReady(QVector<PartitionInfo>{});
    m_busy = false;
    setState(SessionState::Disconnected, QStringLiteral("设备正在重启到%1").arg(destination));

    // 命令已发出之后的确认阶段：会话已拆、设备已放手，这里只观测。
    // 超时不算失败（见 PostRebootWatch 的说明），所以始终按「已提交」收尾，
    // 额外把观测结论写进日志和结果文本。
    const QString submitted = QStringLiteral("重启到%1命令已提交%2")
                                  .arg(destination,
                                       acknowledged ? QStringLiteral("（设备已确认）")
                                                    : QStringLiteral("（未获确认）"));
    emit logMessage(QStringLiteral("等待设备重新枚举（目标：%1）…")
                        .arg(PostRebootWatch::expectedTypeText(destination)));
    RebootOutcome outcome;
    {
        // watcher 只在本函数内活着：重启确认是「一次性观测」，没有理由让它
        // 常驻并持续轮询 USB（那会在整场刷写里反复唤醒）。
        kc::DeviceWatcher watcher;
        watcher.start();
        outcome = PostRebootWatch::await(
            watcher, destination, PostRebootWatch::kDefaultTimeoutMs,
            [this] { return m_cancelled.load(std::memory_order_relaxed); },
            [this](int elapsedMs) {
                if (elapsedMs > 0 && elapsedMs % 5000 < PostRebootWatch::kPollIntervalMs) {
                    emit logMessage(QStringLiteral("等待设备进入目标模式…已 %1 秒")
                                        .arg(elapsedMs / 1000));
                }
            });
        watcher.stop();
    }
    if (outcome.reached() && !outcome.observed.portName.isEmpty()) {
        emit logMessage(QStringLiteral("设备端口：%1").arg(outcome.observed.portName));
    }
    emit logMessage(outcome.describe(destination));
    emit operationFinished(true, QStringLiteral("%1；%2").arg(submitted,
                                                             outcome.describe(destination)));
}

const PartitionInfo* EdlWorker::findPartition(const QStringList& names) const
{
    for (const QString& name : names) {
        for (const PartitionInfo& partition : m_currentPartitions) {
            if (partition.name.compare(name, Qt::CaseInsensitive) == 0) return &partition;
        }
    }
    return nullptr;
}

QVector<PartitionInfo> EdlWorker::matchPartitionsByPreset(const QStringList& preset) const
{
    QVector<PartitionInfo> matched;
    for (const PartitionInfo& partition : m_currentPartitions) {
        const QString normalized = normalizedPartitionName(partition.name);
        for (const QString& candidate : preset) {
            if (normalized.compare(candidate, Qt::CaseInsensitive) == 0) {
                matched.push_back(partition);
                break;
            }
        }
    }
    return matched;
}

void EdlWorker::rebootWithBcb(const QString& bcbCommand)
{
    // BCB 命令 → 人话目标名。只认这两个；别的命令 ensureReady 前就拒绝，
    // 绝不把一个看不懂的串写进 misc（写错目标的代价是设备起不来）。
    const QString destination = bcbCommand == QLatin1String("boot-fastboot")
        ? QStringLiteral("FastbootD")
        : QStringLiteral("Recovery");
    if (bcbCommand != QLatin1String("boot-recovery") &&
        bcbCommand != QLatin1String("boot-fastboot")) {
        emit operationFinished(false, QStringLiteral("不支持的 BCB 命令：%1").arg(bcbCommand));
        return;
    }
    if (!ensureReady(QStringLiteral("重启到%1").arg(destination))) return;
    const PartitionInfo* misc = findPartition({QStringLiteral("misc")});
    if (!misc) {
        fail(QStringLiteral("未找到 misc 分区——请先读取 GPT 分区表"), false);
        return;
    }
    const QByteArray payload = buildBcbPayload(bcbCommand);
    if (payload.isEmpty()) {
        fail(QStringLiteral("BCB 载荷构造失败：%1").arg(bcbCommand), false);
        return;
    }

    setState(SessionState::Writing, QStringLiteral("写入 BCB（重启到%1）").arg(destination));
    emit progressChanged(0, 1);
    emit overallProgressChanged(0, 1);
    QBuffer buffer;
    buffer.setData(payload);
    buffer.open(QIODevice::ReadOnly);
    QString error;
    if (!m_firehose->program(buffer, static_cast<quint64>(payload.size()),
                             misc->firstLba, misc->sectorCount(), misc->lun,
                             sectorSize(), &error, QStringLiteral("misc"),
                             QStringLiteral("bcb.bin"))) {
        fail(error);
        return;
    }
    emit logMessage(QStringLiteral("BCB 已写入 misc 分区（命令 %1），发送重启命令…")
                        .arg(bcbCommand));
    bool acknowledged = false;
    if (!m_firehose->reboot(false, &error, &acknowledged)) {
        fail(error);
        return;
    }
    emit progressChanged(1, 1);
    emit overallProgressChanged(1, 1);
    closeSessionAfterReboot(destination, acknowledged);
}

void EdlWorker::factoryReset()
{
    if (!ensureReady(QStringLiteral("恢复出厂"))) return;
    const QVector<PartitionInfo> targets =
        matchPartitionsByPreset(factoryResetPartitionNames());
    if (targets.isEmpty()) {
        fail(QStringLiteral("未找到 userdata / metadata 分区——请先读取 GPT 分区表"),
             false);
        return;
    }
    QString rangeError;
    if (!validateEraseRanges(targets, &rangeError)) {
        fail(rangeError, false);
        return;
    }
    emit logMessage(QStringLiteral(
        "恢复出厂：将擦除 %1 个分区（userdata / metadata），其余分区不动")
            .arg(targets.size()));
    runErasePartitions(targets);
}

void EdlWorker::enableOemUnlock()
{
    if (!ensureReady(QStringLiteral("强开 OEM 解锁"))) return;
    const PartitionInfo* devinfo = findPartition({QStringLiteral("devinfo")});
    if (!devinfo) {
        fail(QStringLiteral("未找到 devinfo 分区——该功能仅支持带 devinfo 的机型"),
             false);
        return;
    }
    setState(SessionState::Reading, QStringLiteral("读取 devinfo 分区"));
    emit overallProgressChanged(0, 1);
    QByteArray sector;
    QString error;
    if (!m_firehose->readToByteArray(&sector, devinfo->firstLba, 1, devinfo->lun,
                                     sectorSize(), &error, QStringLiteral("devinfo"),
                                     QStringLiteral("devinfo.bin"))) {
        fail(error);
        return;
    }
    const DevinfoUnlockResult result = applyDevinfoUnlock(&sector, &error);
    if (result == DevinfoUnlockResult::Rejected) {
        fail(error, false);
        return;
    }
    if (result == DevinfoUnlockResult::AlreadyUnlocked) {
        finish(QStringLiteral("OEM 解锁已处于开启状态，无需修改"));
        return;
    }

    setState(SessionState::Writing, QStringLiteral("写入 devinfo 解锁开关"));
    QBuffer buffer;
    buffer.setData(sector);
    buffer.open(QIODevice::ReadOnly);
    if (!m_firehose->program(buffer, static_cast<quint64>(sector.size()),
                             devinfo->firstLba, 1, devinfo->lun, sectorSize(), &error,
                             QStringLiteral("devinfo"), QStringLiteral("devinfo.bin"))) {
        fail(error);
        return;
    }
    emit logMessage(QStringLiteral("devinfo 解锁字节（偏移 0x%1）已置 1")
                        .arg(DevinfoUnlockByteOffset, 0, 16));
    bool acknowledged = false;
    if (!m_firehose->reboot(false, &error, &acknowledged)) {
        // 解锁字节已落盘：重启失败不否定解锁结果。报「失败」会让用户以为没生效，
        // 悄悄吞掉又丢了重启错误 —— 两者都取中间态：明说已开启、需手动重启。
        emit logMessage(QStringLiteral("警告：解锁字节已写入，但重启命令失败：%1")
                            .arg(error));
        finish(QStringLiteral("OEM 解锁已开启，但自动重启失败（%1）——请手动重启设备")
                   .arg(error));
        return;
    }
    closeSessionAfterReboot(QStringLiteral("系统"), acknowledged);
}

void EdlWorker::backupBasebandPartitions(const QString& outputDirectory)
{
    if (!ensureReady(QStringLiteral("备份基带分区"))) return;
    if (outputDirectory.isEmpty()) {
        fail(QStringLiteral("备份目录为空"), false);
        return;
    }
    const QVector<PartitionInfo> targets =
        matchPartitionsByPreset(basebandBackupPartitionNames());
    if (targets.isEmpty()) {
        fail(QStringLiteral("未找到基带相关分区（modem / modemst1 / modemst2 / fsg / "
                            "fsc / bluetooth）——请先读取 GPT 分区表"),
             false);
        return;
    }
    QDir directory(outputDirectory);
    if (!directory.exists() && !QDir().mkpath(outputDirectory)) {
        fail(QStringLiteral("创建备份目录失败：%1").arg(outputDirectory), false);
        return;
    }
    emit logMessage(QStringLiteral("基带备份：%1 个分区 → %2")
                        .arg(targets.size()).arg(outputDirectory));
    // 不生成 XML：这是抢救性备份，镜像原样落盘比可重刷 XML 更重要。
    runBackupPartitions(targets, outputDirectory, false);
}

void EdlWorker::readStorageInfo()
{
    if (!ensureReady(QStringLiteral("读取存储信息"))) return;
    setState(SessionState::Reading, QStringLiteral("读取存储信息"));
    const quint32 lunCount = m_storage == StorageType::Ufs ? 6U : 1U;
    emit overallProgressChanged(0, lunCount);
    quint64 totalBytes = 0;
    quint32 okCount = 0;
    for (quint32 lun = 0; lun < lunCount; ++lun) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            fail(QStringLiteral("操作已停止"));
            return;
        }
        emit progressChanged(0, 0);
        emit overallProgressChanged(lun, lunCount);
        quint64 bytes = 0;
        QString error;
        if (!m_firehose->getStorageInfo(lun, &bytes, &error)) {
            emit logMessage(QStringLiteral("LUN %1 存储信息读取失败：%2")
                                .arg(lun).arg(error));
            continue;
        }
        ++okCount;
        totalBytes = saturatingAdd(totalBytes, bytes);
        const QString type = m_firehose->detectedStorageType();
        const QString product = m_firehose->detectedStorageProduct();
        emit logMessage(QStringLiteral("LUN %1：%2 %3，容量 %4 字节（%5）")
                            .arg(lun)
                            .arg(type.isEmpty() ? QStringLiteral("存储") : type,
                                 product.isEmpty() ? QStringLiteral("型号未知") : product)
                            .arg(bytes)
                            .arg(describeBytes(bytes)));
        // 顺手把容量灌进缓存：后面写 GPT / 擦 LUN 还要用（resolveLunCapacity 命中即用）。
        if (bytes >= sectorSize()) {
            m_lunSectorCounts.insert(lun, bytes / sectorSize());
            m_lunCapacityUnavailable.remove(lun);
        }
    }
    emit overallProgressChanged(lunCount, lunCount);
    if (okCount == 0) {
        fail(QStringLiteral("所有 LUN 的存储信息均读取失败"), false);
        return;
    }
    finish(QStringLiteral("存储信息读取完成：%1/%2 个 LUN，合计 %3")
               .arg(okCount).arg(lunCount).arg(describeBytes(totalBytes)));
}

void EdlWorker::checkResidualBcb()
{
    if (!ensureReady(QStringLiteral("检查 BCB 残留"))) return;
    const PartitionInfo* misc = findPartition({QStringLiteral("misc")});
    if (!misc) {
        // 没有 misc 分区（部分老机型）就没有 BCB 机制，不是问题。
        emit logMessage(QStringLiteral("未找到 misc 分区，跳过 BCB 残留检查"));
        emit operationFinished(true, QStringLiteral("BCB 检查跳过：该机型没有 misc 分区"));
        return;
    }

    QByteArray sector;
    QString error;
    if (!m_firehose->readToByteArray(&sector, misc->firstLba, 1, misc->lun, sectorSize(),
                                     &error, QStringLiteral("misc"),
                                     QStringLiteral("misc.bin"))) {
        fail(QStringLiteral("读取 misc 失败，无法判断 BCB 残留：%1").arg(error), false);
        return;
    }

    // BCB 的结构：command[32] + status[32] + ...。这里只看 command 区，
    // 与 buildBcbPayload 写入口径一致（它把命令写在 [0,32)）。
    const qsizetype commandBytes = qMin<qsizetype>(32, sector.size());
    const QByteArray command = sector.left(commandBytes);
    const int nul = command.indexOf('\0');
    const QByteArray trimmed = nul >= 0 ? command.left(nul) : command;
    if (trimmed.isEmpty()) {
        emit logMessage(QStringLiteral("misc 无 BCB 残留，开机将正常进入系统"));
        emit operationFinished(true, QStringLiteral("BCB 检查完成：无残留标记"));
        return;
    }

    const QString text = QString::fromLatin1(trimmed);
    emit logMessage(QStringLiteral(
        "⚠️ misc 分区残留 BCB 标记「%1」：设备下次开机会直接进入对应模式，"
        "而不是正常系统。这通常是上一次「重启到 Recovery/FastbootD」失败留下的。"
        "可用「清除 BCB 残留」一键清除。")
            .arg(text));
    emit operationFinished(true, QStringLiteral("发现 BCB 残留：%1（下次开机会进入对应模式）")
                                   .arg(text));
}

void EdlWorker::clearResidualBcb()
{
    if (!ensureReady(QStringLiteral("清除 BCB 残留"))) return;
    const PartitionInfo* misc = findPartition({QStringLiteral("misc")});
    if (!misc) {
        fail(QStringLiteral("未找到 misc 分区"), false);
        return;
    }

    setState(SessionState::Writing, QStringLiteral("清除 BCB 残留"));
    emit progressChanged(0, 1);
    emit overallProgressChanged(0, 1);

    QByteArray sector;
    QString error;
    if (!m_firehose->readToByteArray(&sector, misc->firstLba, 1, misc->lun, sectorSize(),
                                     &error, QStringLiteral("misc"),
                                     QStringLiteral("misc.bin"))) {
        fail(QStringLiteral("读取 misc 失败：%1").arg(error), false);
        return;
    }
    if (sector.isEmpty()) {
        fail(QStringLiteral("misc 读取结果为空，拒绝写入"), false);
        return;
    }

    // 只清 BCB 的命令/状态区（前 1088 字节，与 AOSP bootloader.cpp 的
    // struct bootloader_message 尺寸对齐），分区其余内容原样保留 ——
    // misc 里还有别的系统在用（如 A/B 槽位元数据），整扇区清零会误伤。
    constexpr qsizetype kBcbBytes = 1088;
    const qsizetype clearBytes = qMin(kBcbBytes, sector.size());
    bool dirty = false;
    for (qsizetype i = 0; i < clearBytes; ++i) {
        if (sector.at(i) != 0) {
            sector[i] = 0;
            dirty = true;
        }
    }
    if (!dirty) {
        emit progressChanged(1, 1);
        emit overallProgressChanged(1, 1);
        finish(QStringLiteral("misc 已无 BCB 标记，无需清除"));
        return;
    }

    QBuffer buffer;
    buffer.setData(sector);
    buffer.open(QIODevice::ReadOnly);
    if (!m_firehose->program(buffer, static_cast<quint64>(sector.size()), misc->firstLba, 1,
                             misc->lun, sectorSize(), &error, QStringLiteral("misc"),
                             QStringLiteral("misc.bin"))) {
        fail(QStringLiteral("写回 misc 失败：%1").arg(error));
        return;
    }

    // 回读确认真的清掉了：loader 对 program 回 ACK 不等于数据落地
    // （本项目在 erase 路径上已经踩过这个坑，这里沿用同一判据）。
    QByteArray verify;
    QString verifyErrorText;
    if (!m_firehose->readToByteArray(&verify, misc->firstLba, 1, misc->lun, sectorSize(),
                                     &verifyErrorText, QStringLiteral("misc"),
                                     QStringLiteral("misc.bin"))) {
        fail(QStringLiteral("回读 misc 失败，清除结果未确认：%1").arg(verifyErrorText), false);
        return;
    }
    for (qsizetype i = 0; i < clearBytes && i < verify.size(); ++i) {
        if (verify.at(i) != 0) {
            fail(QStringLiteral("BCB 清除后回读仍有非零字节（偏移 %1），清除未落地").arg(i),
                 false);
            return;
        }
    }

    emit progressChanged(1, 1);
    emit overallProgressChanged(1, 1);
    finish(QStringLiteral("BCB 残留已清除并回读确认，设备下次开机将正常进入系统"));
}

void EdlWorker::verifyPartitionSampled(const PartitionInfo& partition, int randomProbes)
{
    if (!ensureReady(QStringLiteral("采样校验分区"))) return;

    QString error;
    if (!validateEraseRange(partition, &error)) {
        fail(error, false);
        return;
    }

    const quint32 xmlSectorSize = sectorSize();
    setState(SessionState::Reading, QStringLiteral("采样校验 %1").arg(partition.name));

    // 分片长度用于「片边界采样」：边界处的衔接错位是刷写最常见的失败形态。
    const quint64 sliceSectors = qMax<quint64>(1, sliceBytes() / xmlSectorSize);
    const QVector<PartitionSampler::Probe> probes =
        PartitionSampler::plan(partition.sectorCount(), sliceSectors, randomProbes);

    if (probes.isEmpty()) {
        fail(QStringLiteral("分区 %1 无法生成采样计划").arg(partition.name), false);
        return;
    }

    const quint64 covered = PartitionSampler::coveredSectors(probes);
    const quint64 totalSectors = partition.sectorCount();
    emit logMessage(QStringLiteral("采样校验 %1：%2 个采样点，覆盖 %3 / %4 扇区（%5%）")
                        .arg(partition.name)
                        .arg(probes.size())
                        .arg(covered)
                        .arg(totalSectors)
                        .arg(totalSectors ? 100.0 * static_cast<double>(covered)
                                                / static_cast<double>(totalSectors)
                                          : 0.0,
                             0, 'f', 3));

    emit progressChanged(0, probes.size());
    emit overallProgressChanged(0, probes.size());

    quint64 done = 0;
    QStringList failures;
    for (const PartitionSampler::Probe& probe : probes) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            fail(QStringLiteral("采样校验已停止"), false);
            return;
        }
        QByteArray block;
        QString readError;
        const quint64 absolute = partition.firstLba + probe.offset;
        if (!m_firehose->readToByteArray(&block, absolute, probe.sectors, partition.lun,
                                         xmlSectorSize, &readError, partition.name,
                                         partition.name + QStringLiteral(".bin"))) {
            failures.push_back(QStringLiteral("%1（偏移 %2）：读取失败 %3")
                                   .arg(probe.reason).arg(probe.offset).arg(readError));
        } else if (block.size() != static_cast<qsizetype>(probe.sectors * xmlSectorSize)) {
            // 长度不对本身就是信号：要么 loader 少给了，要么分区尾部越界。
            failures.push_back(QStringLiteral("%1（偏移 %2）：长度 %3，期望 %4")
                                   .arg(probe.reason).arg(probe.offset).arg(block.size())
                                   .arg(probe.sectors * xmlSectorSize));
        }
        ++done;
        emit progressChanged(done, probes.size());
        emit overallProgressChanged(done, probes.size());
    }

    const double ratio = totalSectors
        ? 100.0 * static_cast<double>(covered) / static_cast<double>(totalSectors) : 0.0;
    if (!failures.isEmpty()) {
        // 采样失败是「有问题」的强信号：采样点都读不出来/读不全，不能当成通过。
        fail(QStringLiteral("采样校验失败：%1 个采样点异常\n%2")
                 .arg(failures.size()).arg(failures.join(QStringLiteral("\n"))),
             false);
        return;
    }
    // 措辞必须诚实：这是采样，不是整盘结论。
    finish(QStringLiteral("分区 %1 采样校验完成：%2 个采样点全部可读（覆盖 %3%，"
                         "非完整校验，不能证明整盘正确）")
               .arg(partition.name).arg(probes.size()).arg(ratio, 0, 'f', 3));
}

void EdlWorker::eraseLun(quint32 lun)
{
    if (!ensureReady(QStringLiteral("擦除磁盘 LUN"))) return;
    quint64 sectors = 0;
    if (!resolveLunCapacity(lun, &sectors)) {
        fail(QStringLiteral("无法获取 LUN %1 的容量——请先读取 GPT 分区表，"
                            "或确认该 LUN 存在").arg(lun),
             false);
        return;
    }
    setState(SessionState::Erasing, QStringLiteral("擦除 LUN %1（整盘）").arg(lun));
    const quint64 totalBytes = sectors * sectorSize();
    emit progressChanged(0, totalBytes);
    emit overallProgressChanged(0, 1);
    m_firehose->setProgressCallback([this](quint64 current, quint64 total) {
        emit progressChanged(current, total);
    });

    // 分片交给协议层：FirehoseClient::erase 会按 2 GiB 切片并逐片做多点哨兵
    // 校验。以前这里自己切一遍，两处口径迟早走岔（分区擦除就一直没分片，
    // 10 GiB 的 super 因此「ACK 了却没擦到尾部」）。
    const QString label = QStringLiteral("LUN %1").arg(lun);
    const QString filename = QStringLiteral("lun%1.bin").arg(lun);
    QString error;
    const FirehoseClient::EraseOutcome outcome = m_firehose->erase(
        0, sectors, lun, sectorSize(), &error, label, filename);
    if (outcome == FirehoseClient::EraseOutcome::Failed) {
        fail(QStringLiteral("擦除 LUN %1 失败：%2").arg(lun).arg(error));
        return;
    }
    if (outcome == FirehoseClient::EraseOutcome::NotLanded) {
        fail(QStringLiteral("整盘擦除 LUN %1 未落地——%2").arg(lun).arg(error), false);
        return;
    }
    emit progressChanged(totalBytes, totalBytes);
    emit overallProgressChanged(1, 1);
    // 分区表（如果这一盘有的话）已经跟着没了：缓存必须作废，否则界面还挂着
    // 一串「分区」实际上扇区全是 0，用户点擦除/备份会打到空气上。
    m_currentPartitions.clear();
    m_lunSectorCounts.remove(lun);
    m_lunCapacityUnavailable.remove(lun);
    emit partitionsReady(QVector<PartitionInfo>{});
    finish(QStringLiteral("LUN %1 整盘擦除完成（%2，含分区表）%3")
               .arg(lun)
               .arg(describeBytes(totalBytes))
               .arg(outcome == FirehoseClient::EraseOutcome::Unverified
                        ? QStringLiteral("（部分分片未校验）")
                        : QStringLiteral("（全部已回读校验）")));
}

void EdlWorker::formatDisk(quint32 lun)
{
    // 「格式化磁盘（保留分区表）」：分区表原样留着，把分区数据区整段清掉。
    //
    // 为什么单开一个动作：「擦除磁盘 LUN」连 GPT 一起清，清完设备就读不到分区，
    // 要么立刻重写 GPT、要么按 XML 绝对扇区硬刷；而绝大多数「想干净重来」的人
    // 只想清数据、让分区结构还在。两件事的破坏半径差一整张分区表，必须分开给。
    if (!ensureReady(QStringLiteral("格式化磁盘"))) return;
    quint64 sectors = 0;
    if (!resolveLunCapacity(lun, &sectors) || sectors == 0) {
        fail(QStringLiteral("无法获取 LUN %1 的容量——请先读取 GPT 分区表，"
                            "或确认该 LUN 存在").arg(lun),
             false);
        return;
    }
    setState(SessionState::Erasing, QStringLiteral("格式化 LUN %1（保留分区表）").arg(lun));

    // 保留区：主 GPT 头部 + 备份 GPT。
    //   主 GPT：UFS 6 扇区 / eMMC 34 扇区（= 读分区表时读的那一段）；
    //   备份 GPT：优先按 GPT 头里的 backupLba 精确定位，读不到头就按同样大小
    //   从盘尾倒扣 —— 宁可多留几个扇区，也不能把备份表擦掉（那等于摔坏了
    //   「分区表还在」这个前提，用户下次读表会一头雾水）。
    quint64 headKeep = (m_storage == StorageType::Ufs) ? 6ULL : 34ULL;
    quint64 tailKeep = headKeep;
    QByteArray header;
    QString headerError;
    if (m_firehose->readToByteArray(&header, 1, 1, lun, sectorSize(), &headerError,
                                    QStringLiteral("PrimaryGPT"),
                                    QStringLiteral("gpt_main%1.bin").arg(lun)) &&
        header.size() == static_cast<qsizetype>(sectorSize()) &&
        header.mid(0, 8) == QByteArrayLiteral("EFI PART")) {
        const quint64 backupLba = qFromLittleEndian<quint64>(header.constData() + 32);
        if (backupLba > headKeep && backupLba < sectors) {
            tailKeep = sectors - backupLba;
        }
    } else {
        emit logMessage(QStringLiteral(
            "格式化：未能从 LBA1 读到有效的 GPT 头（%1），按默认大小保留首尾保留区")
                            .arg(headerError));
    }
    // 🔴 backupLba 是**设备返回的字段**，刚才只做了「在盘内」的粗校验。它能
    //    把 tailKeep 顶到接近整盘（备份表写在盘头附近）或压到 1 扇区（贴着
    //    盘尾），两种都会让「保留分区表」这句话失真：前者几乎什么都没擦，
    //    后者会把备份 GPT 的后半截一起擦掉。GPT 规范里备份表是从 backupLba
    //    到盘尾的一整段，正常就是 33/34 扇区量级，因此这里给一个合理上界：
    //    超过 headKeep 的 8 倍（eMMC 34×8=272 扇区）一律按默认值处理并告警。
    const quint64 maxTailKeep = qMax<quint64>(headKeep * 8, 64);
    if (tailKeep > maxTailKeep) {
        emit logMessage(QStringLiteral(
            "格式化：GPT 头里的 backupLba 异常（会保留 %1 扇区，超过合理上界 %2），"
            "已按默认 %3 扇区保留盘尾")
                            .arg(tailKeep).arg(maxTailKeep).arg(headKeep));
        tailKeep = headKeep;
    }
    if (headKeep >= sectors || tailKeep >= sectors - headKeep) {
        fail(QStringLiteral("LUN %1 太小（%2 扇区），保留分区表后没有可格式化的范围")
                 .arg(lun).arg(sectors),
             false);
        return;
    }
    const quint64 startSector = headKeep;
    const quint64 usableSectors = sectors - headKeep - tailKeep;
    const quint64 totalBytes = usableSectors * sectorSize();
    emit logMessage(QStringLiteral(
        "格式化 LUN %1：保留首 %2 扇区（主 GPT）与尾 %3 扇区（备份 GPT），"
        "擦除 %4 ~ %5（%6）")
                        .arg(lun).arg(headKeep).arg(tailKeep)
                        .arg(startSector).arg(startSector + usableSectors - 1)
                        .arg(describeBytes(totalBytes)));
    emit progressChanged(0, totalBytes);
    emit overallProgressChanged(0, 1);
    m_firehose->setProgressCallback([this](quint64 current, quint64 total) {
        emit progressChanged(current, total);
    });

    QString error;
    const FirehoseClient::EraseOutcome outcome = m_firehose->erase(
        startSector, usableSectors, lun, sectorSize(), &error,
        QStringLiteral("LUN %1").arg(lun), QStringLiteral("lun%1.bin").arg(lun));
    if (outcome == FirehoseClient::EraseOutcome::Failed) {
        fail(QStringLiteral("格式化 LUN %1 失败：%2").arg(lun).arg(error));
        return;
    }
    if (outcome == FirehoseClient::EraseOutcome::NotLanded) {
        fail(QStringLiteral("格式化 LUN %1 未落地——%2").arg(lun).arg(error), false);
        return;
    }
    emit progressChanged(totalBytes, totalBytes);
    emit overallProgressChanged(1, 1);
    finish(QStringLiteral("LUN %1 格式化完成（%2，分区表已保留）%3")
               .arg(lun)
               .arg(describeBytes(totalBytes))
               .arg(outcome == FirehoseClient::EraseOutcome::Unverified
                        ? QStringLiteral("（部分分片未校验）")
                        : QStringLiteral("（全部已回读校验）")));
}

void EdlWorker::writeGptFile(const QString& path, quint32 lun)
{
    if (!ensureReady(QStringLiteral("写入 GPT"))) return;
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        fail(QStringLiteral("打开 GPT 文件失败：%1").arg(file.errorString()), false);
        return;
    }
    const qint64 fileSize = file.size();
    if (fileSize < 2 * static_cast<qint64>(sectorSize()) ||
        fileSize % static_cast<qint64>(sectorSize()) != 0) {
        fail(QStringLiteral("GPT 文件大小非法：%1 字节（需为 %2 的整数倍且至少 2 扇区）")
                 .arg(fileSize).arg(sectorSize()),
             false);
        return;
    }
    QByteArray data = file.readAll();
    // fail-closed：LBA1 必须是 "EFI PART" 签名。选错文件（比如拿 rawprogram 当
    // GPT）会把分区表写花，而这类损坏在日志里毫无痕迹 —— 宁可拒绝。
    if (data.mid(static_cast<qsizetype>(sectorSize()), 8) !=
        QByteArrayLiteral("EFI PART")) {
        fail(QStringLiteral("不是有效的 GPT 文件：LBA1 缺少 EFI PART 签名"), false);
        return;
    }
    // 写入前重算 GPT CRC（参考 SakuraEDL edl_gpt_update_primary_crcs）。厂商
    // 备份包里的 GPT 经常是「先改分区项、后补 patch0」留下的陈旧 CRC，某些
    // loader 会直接拒写或写完主备不一致；重算是纯内存操作，失败则 fail-closed。
    const GptCrcStatus before = GptParser::checkCrcs(data, sectorSize());
    QString crcError;
    if (!GptParser::updatePrimaryCrcs(&data, sectorSize(), &crcError)) {
        fail(QStringLiteral("GPT CRC 重算失败，已拒绝写入：%1").arg(crcError), false);
        return;
    }
    if (before.structureValid && (!before.headerCrcOk || !before.entriesCrcOk)) {
        emit logMessage(QStringLiteral(
            "GPT CRC 已重算：原文件头 CRC=%1 / 分区数组 CRC=%2（不匹配），写入前已修正")
                .arg(before.headerCrcOk ? QStringLiteral("正确")
                                        : QString::number(before.storedHeaderCrc, 16))
                .arg(before.entriesCrcOk ? QStringLiteral("正确")
                                         : QString::number(before.storedEntriesCrc, 16)));
    }

    setState(SessionState::Writing,
             QStringLiteral("写入 GPT 到 LUN %1").arg(lun));
    emit progressChanged(0, 1);
    emit overallProgressChanged(0, 1);
    QBuffer buffer;
    buffer.setData(data);
    buffer.open(QIODevice::ReadOnly);
    const quint64 sectors = static_cast<quint64>(data.size()) / sectorSize();
    QString error;
    if (!m_firehose->program(buffer, static_cast<quint64>(data.size()), 0, sectors,
                             lun, sectorSize(), &error, QStringLiteral("GPT"),
                             QFileInfo(path).fileName())) {
        fail(error);
        return;
    }
    // 分区表已经变了：缓存的分区列表和 LUN 容量全部作废，逼后续操作重新读表。
    m_currentPartitions.clear();
    m_lunSectorCounts.remove(lun);
    m_lunCapacityUnavailable.remove(lun);
    emit partitionsReady(QVector<PartitionInfo>{});
    emit progressChanged(1, 1);
    emit overallProgressChanged(1, 1);
    finish(QStringLiteral("GPT 已写入 LUN %1（%2 扇区，来自 %3）——请重新读取分区表")
               .arg(lun)
               .arg(sectors)
               .arg(QFileInfo(path).fileName()));
}

void EdlWorker::readGptFile(const QString& path, quint32 lun)
{
    if (!ensureReady(QStringLiteral("读取 GPT"))) return;
    setState(SessionState::Reading, QStringLiteral("读取 LUN %1 的 GPT").arg(lun));
    emit progressChanged(0, 1);
    emit overallProgressChanged(0, 1);
    const quint64 gptSectors = m_storage == StorageType::Ufs ? 6ULL : 34ULL;
    QSaveFile output(path);
    if (!output.open(QIODevice::WriteOnly)) {
        fail(QStringLiteral("创建 GPT 文件失败：%1").arg(output.errorString()), false);
        return;
    }
    QString error;
    if (!m_firehose->readToDevice(output, 0, gptSectors, lun, sectorSize(), &error,
                                  QStringLiteral("GPT"), QFileInfo(path).fileName())) {
        output.cancelWriting();
        fail(error);
        return;
    }
    if (m_cancelled.load(std::memory_order_relaxed)) {
        output.cancelWriting();
        fail(QStringLiteral("操作已停止，未提交备份文件"));
        return;
    }
    if (!output.commit()) {
        fail(QStringLiteral("保存 GPT 文件失败：%1").arg(output.errorString()), false);
        return;
    }
    emit progressChanged(1, 1);
    emit overallProgressChanged(1, 1);
    finish(QStringLiteral("LUN %1 的 GPT 已导出到 %2（%3 扇区）")
               .arg(lun)
               .arg(QDir::toNativeSeparators(path))
               .arg(gptSectors));
}

void EdlWorker::requestStop()
{
    m_cancelled.store(true, std::memory_order_relaxed);
}

} // namespace swt::edl

QVector<QPair<quint64, quint64>> swt::edl::EdlWorker::planSegmentProbes(
    quint64 segmentSectors, int perSegment, quint64 maxProbeSectors)
{
    QVector<QPair<quint64, quint64>> probes;
    if (segmentSectors == 0 || perSegment <= 0 || maxProbeSectors == 0) return probes;
    // 均匀取样：把段按 perSegment 等分，每等分取起点。段尾部必须被覆盖到 ——
    // 越界写错最常出现在末尾补齐区，只取「前 3 个点」是发现不了的。
    const quint64 step = qMax<quint64>(1, segmentSectors / quint64(perSegment));
    for (quint64 offset = 0; offset < segmentSectors; offset += step) {
        const quint64 count = qMin<quint64>(maxProbeSectors, segmentSectors - offset);
        probes.push_back({offset, count});
        if (probes.size() >= perSegment) break;
    }
    // 保证最后一个采样点落在段尾（前面的均匀点可能刚好停在尾前一个步长）。
    if (!probes.isEmpty()) {
        const quint64 tailCount = qMin<quint64>(maxProbeSectors, segmentSectors);
        const quint64 tailOffset = segmentSectors - tailCount;
        if (probes.last().first != tailOffset)
            probes.push_back({tailOffset, tailCount});
    }
    return probes;
}


void swt::edl::EdlWorker::recordWrittenSegment(quint32 lun, quint64 startSector,
                                               quint64 byteCount, quint32 sectorSize,
                                               const QString& sourcePath,
                                               quint64 fileOffset, const QString& label)
{
    if (byteCount == 0 || sectorSize == 0) return;
    WrittenSegment segment;
    segment.lun = lun;
    segment.startSector = startSector;
    segment.byteCount = byteCount;
    segment.sectorSize = sectorSize;
    segment.sourcePath = sourcePath;
    segment.fileOffset = fileOffset;
    segment.label = label;
    m_writtenSegments.push_back(segment);
    // 兜底：正常刷机包几百条，这里防一个畸形计划把内存吃满。
    if (m_writtenSegments.size() > 20000) m_writtenSegments.removeFirst();
}

bool swt::edl::EdlWorker::isCommunicationError(const QString& text)
{
    // 通信失步/超时一旦出现，继续读只会让主机与设备彻底错帧，必须立刻中止。
    return text.contains(QStringLiteral("串口读取超时")) ||
           text.contains(QStringLiteral("等待协议帧超时")) ||
           text.contains(QStringLiteral("串口读取失败")) ||
           text.contains(QStringLiteral("接收帧超过限制")) ||
           text.contains(QStringLiteral("等待 Firehose ACK 超时")) ||
           text.contains(QStringLiteral("Firehose 日志帧累计超限"));
}

QString swt::edl::EdlWorker::runPostFlashVerify(bool full)
{
    if (!m_firehose) return QStringLiteral("跳过（Firehose 未就绪）");
    const QString mode = kc::AppSettings::current().edlPostFlashVerify.trimmed().toLower();
    if (mode == QLatin1String("off")) return QStringLiteral("已关闭");
    const bool doFull = (mode == QLatin1String("full")) || full;

    // ① 首选「内容比对」：刷写时记下了「设备扇区 ← 源镜像偏移」映射，回读同一段
    //    再与源镜像同偏移字节比 SHA-256 —— 这才能证明「写对了」，而不只是
    //    「读得回来」。没有映射时（刚连上设备就点校验）才退化到 ②。
    if (!m_writtenSegments.isEmpty()) return runPostFlashContentVerify(doFull);

    const QStringList preferredNames{QStringLiteral("super"), QStringLiteral("boot_a"),
                                     QStringLiteral("boot"), QStringLiteral("system_a"),
                                     QStringLiteral("system"), QStringLiteral("vbmeta_a"),
                                     QStringLiteral("vbmeta")};
    PartitionInfo target;
    bool found = false;
    for (const QString& name : preferredNames) {
        for (const PartitionInfo& partition : std::as_const(m_currentPartitions)) {
            if (partition.name.compare(name, Qt::CaseInsensitive) == 0) {
                target = partition;
                found = true;
                break;
            }
        }
        if (found) break;
    }
    if (!found) {
        if (m_currentPartitions.isEmpty())
            return QStringLiteral("跳过（未加载分区表，无法定位采样分区）");
        target = m_currentPartitions.first();
    }
    QString rangeError;
    if (!validateEraseRange(target, &rangeError))
        return QStringLiteral("跳过（%1：%2）").arg(target.name, rangeError);

    // ② 退化为可读性检查。结果文案必须写明「仅验证可读性」，不能让人以为
    //    镜像内容核对过了。
    const quint32 blockSectorSize = sectorSize();
    const quint64 sliceSectors = qMax<quint64>(1, sliceBytes() / blockSectorSize);
    const auto probes = PartitionSampler::plan(target.sectorCount(), sliceSectors,
                                               doFull ? 256 : 32);
    if (probes.isEmpty()) return QStringLiteral("跳过（无法生成采样计划）");
    const quint64 covered = PartitionSampler::coveredSectors(probes);
    const double ratio = target.sectorCount()
        ? 100.0 * double(covered) / double(target.sectorCount()) : 0.0;
    emit logMessage(QStringLiteral("刷后抽样回读（%1）：%2，%3 点，覆盖 %4%（无源镜像映射，"
                                   "仅验证可读性）")
                        .arg(doFull ? QStringLiteral("full") : QStringLiteral("sample"),
                             target.name)
                        .arg(probes.size())
                        .arg(ratio, 0, 'f', 3));
    for (const auto& probe : probes) {
        if (m_cancelled.load(std::memory_order_relaxed))
            return QStringLiteral("中止（操作已停止）");
        QByteArray block;
        QString readError;
        if (!m_firehose->readToByteArray(&block, target.firstLba + probe.offset,
                                         probe.sectors, target.lun, blockSectorSize,
                                         &readError, target.name,
                                         target.name + QStringLiteral(".bin"))) {
            if (isCommunicationError(readError)) {
                emit logMessage(QStringLiteral("刷后抽样回读中止（通信异常）：%1").arg(readError));
                return QStringLiteral("中止（通信异常：%1）").arg(readError);
            }
            return QStringLiteral("失败（%1@%2 读取失败：%3）")
                .arg(probe.reason).arg(probe.offset).arg(readError);
        }
        if (block.size() != qsizetype(probe.sectors * blockSectorSize))
            return QStringLiteral("失败（%1@%2 长度异常 %3/%4）")
                .arg(probe.reason).arg(probe.offset)
                .arg(block.size()).arg(probe.sectors * blockSectorSize);
    }
    const QString summary = QStringLiteral("通过（%1 点，覆盖 %2%，仅验证可读性）")
                                .arg(probes.size()).arg(ratio, 0, 'f', 3);
    emit logMessage(QStringLiteral("刷后抽样回读%1").arg(summary));
    return summary;
}

QString swt::edl::EdlWorker::runPostFlashContentVerify(bool full)
{
    if (!m_firehose || m_writtenSegments.isEmpty()) return {};
    // 只比对有源镜像的段：FILL 图案段和运行时生成的 super metadata 没有可比对的
    // 源文件，强行比对只会制造假失败。
    QVector<WrittenSegment> candidates;
    for (const WrittenSegment& segment : std::as_const(m_writtenSegments)) {
        if (segment.sourcePath.isEmpty()) continue;
        if (!QFileInfo::exists(segment.sourcePath)) continue;
        candidates.push_back(segment);
    }
    if (candidates.isEmpty())
        return QStringLiteral("跳过（本次刷写没有可比对的源镜像段）");

    // 每段至少查 3 个点（首/中/尾），full 模式每段最多 64 点；总点数封顶，
    // 避免「刷完了再等十分钟」。单点最多读 128 扇区（512B 扇区下 64 KiB）。
    const int maxPoints = full ? 2048 : 256;
    const int perSegment = full ? 64 : 3;
    const quint64 kMaxProbeSectors = 128;
    int points = 0;
    int checkedSegments = 0;
    quint64 comparedBytes = 0;
    QStringList failures;
    emit logMessage(QStringLiteral("刷后内容校验（%1）：%2 段源镜像映射，最多 %3 个采样点")
                        .arg(full ? QStringLiteral("full") : QStringLiteral("sample"))
                        .arg(candidates.size())
                        .arg(maxPoints));

    for (const WrittenSegment& segment : std::as_const(candidates)) {
        if (points >= maxPoints) break;
        if (m_cancelled.load(std::memory_order_relaxed))
            return QStringLiteral("中止（操作已停止）");
        const quint64 segmentSectors = segment.byteCount / segment.sectorSize;
        if (segmentSectors == 0) continue;
        QFile source(segment.sourcePath);
        ++checkedSegments;
        if (!source.open(QIODevice::ReadOnly)) {
            failures.push_back(QStringLiteral("%1：源镜像不可读（%2）").arg(segment.label,
                                                                          source.errorString()));
            continue;
        }
        const auto probes = planSegmentProbes(segmentSectors, perSegment, kMaxProbeSectors);
        bool segmentOk = true;
        for (const auto& probe : probes) {
            if (!segmentOk || points >= maxPoints) break;
            const quint64 offsetSector = probe.first;
            const quint64 sectorCount = probe.second;
            const quint64 byteOffset = offsetSector * segment.sectorSize;
            const qint64 expectedBytes = qint64(sectorCount * segment.sectorSize);
            if (!source.seek(qint64(segment.fileOffset + byteOffset))) {
                failures.push_back(QStringLiteral("%1@%2：源镜像定位失败")
                                       .arg(segment.label).arg(byteOffset));
                segmentOk = false;
                break;
            }
            const QByteArray expected = source.read(expectedBytes);
            if (expected.size() != qsizetype(expectedBytes)) {
                failures.push_back(QStringLiteral("%1@%2：源镜像长度不足（%3/%4）")
                                       .arg(segment.label).arg(byteOffset)
                                       .arg(expected.size()).arg(expectedBytes));
                segmentOk = false;
                break;
            }
            QByteArray actual;
            QString readError;
            if (!m_firehose->readToByteArray(&actual, segment.startSector + offsetSector,
                                             sectorCount, segment.lun, segment.sectorSize,
                                             &readError, segment.label,
                                             segment.label + QStringLiteral(".bin"))) {
                if (isCommunicationError(readError)) {
                    emit logMessage(QStringLiteral("刷后内容校验中止（通信异常）：%1")
                                        .arg(readError));
                    return QStringLiteral("中止（通信异常：%1）").arg(readError);
                }
                failures.push_back(QStringLiteral("%1@%2：回读失败（%3）")
                                       .arg(segment.label).arg(byteOffset).arg(readError));
                segmentOk = false;
                break;
            }
            ++points;
            if (actual == expected) {
                comparedBytes += quint64(expected.size());
                continue;
            }
            // 差异定位到第一个字节：能区分「整段没写进去（差异在 0）」
            // 与「末尾补齐区/空洞差异」。
            qsizetype diffAt = 0;
            const qsizetype limit = qMin(actual.size(), expected.size());
            while (diffAt < limit && actual.at(diffAt) == expected.at(diffAt)) ++diffAt;
            failures.push_back(QStringLiteral("%1@%2：内容不一致（首个差异字节 %3，回读 %4 字节）")
                                   .arg(segment.label).arg(byteOffset).arg(diffAt)
                                   .arg(actual.size()));
            segmentOk = false;
        }
    }

    if (!failures.isEmpty()) {
        for (int i = 0; i < failures.size() && i < 5; ++i)
            emit logMessage(QStringLiteral("刷后内容校验异常：%1").arg(failures.at(i)));
        if (failures.size() > 5)
            emit logMessage(QStringLiteral("刷后内容校验：另有 %1 处异常未逐条列出")
                                .arg(failures.size() - 5));
        const QString summary = QStringLiteral("失败（%1 处异常 / %2 段，%3 个采样点）")
                                    .arg(failures.size()).arg(checkedSegments).arg(points);
        emit logMessage(QStringLiteral("刷后内容校验%1").arg(summary));
        return summary;
    }
    const QString summary =
        QStringLiteral("通过（%1/%2 段，%3 个采样点，比对 %4 字节，抽样非全量）")
            .arg(checkedSegments)
            .arg(candidates.size())
            .arg(points)
            .arg(comparedBytes);
    emit logMessage(QStringLiteral("刷后内容校验%1").arg(summary));
    return summary;
}
