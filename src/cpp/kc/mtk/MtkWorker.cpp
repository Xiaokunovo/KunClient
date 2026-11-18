#include "kc/mtk/MtkWorker.h"

#include "kc/mtk/MtkDevice.h"
#include "kc/mtk/MtkDeviceSession.h"
#include "kc/mtk/MtkXflash.h"

#include <QFile>
#include <QSaveFile>
#include <QtEndian>

#include <limits>
#include <memory>
#include <vector>

namespace kc::mtk {
namespace {

QString humanBytes(quint64 bytes)
{
    static const char* units[] = { "B", "KB", "MB", "GB", "TB" };
    double value = static_cast<double>(bytes);
    int unit = 0;
    while (value >= 1024.0 && unit < 4) {
        value /= 1024.0;
        ++unit;
    }
    return unit == 0 ? QStringLiteral("%1 B").arg(bytes)
                     : QStringLiteral("%1 %2").arg(value, 0, 'f', 2).arg(QLatin1String(units[unit]));
}

bool validateJobs(const QVector<MtkJob>& jobs, QVector<DaTarget>* targets,
                  int* failedRow, QString* error)
{
    if (jobs.isEmpty()) {
        *error = QStringLiteral("作业列表为空");
        return false;
    }
    for (const MtkJob& job : jobs) {
        *failedRow = job.row;
        DaTarget target;
        if (!regionToTarget(job.region, job.storage, &target)) {
            *error = QStringLiteral("%1：无法把 region「%2」映射到 DA 目标").arg(job.name, job.region);
            return false;
        }
        if (job.size == 0 || job.addr % 512 != 0 || job.size % 512 != 0
            || job.size > static_cast<quint64>(std::numeric_limits<qint64>::max())
            || job.size > std::numeric_limits<quint64>::max() - job.addr) {
            *error = QStringLiteral("%1：分区容量为零、未按 512 对齐或地址/长度溢出").arg(job.name);
            return false;
        }
        targets->append(target);
    }
    *failedRow = -1;
    return true;
}

bool isSparse(QFile& file)
{
    const QByteArray magic = file.peek(4);
    return magic.size() == 4 && qFromLittleEndian<quint32>(magic.constData()) == 0xED26FF3Au;
}

} // namespace

MtkWorker::MtkWorker(QObject* parent)
    : QObject(parent)
{
}

MtkWorker::~MtkWorker()
{
    delete m_session;
}

void MtkWorker::closeSession()
{
    delete m_session;
    m_session = nullptr;
    m_daReady = false;
    resetCancel();
}

void MtkWorker::releaseFailedSession()
{
    if (m_session) {
        delete m_session;
        m_session = nullptr;
        emit logLine(QStringLiteral("warning"),
                     QStringLiteral("MTK 会话已释放，禁止复用失败/取消后的 RAW 通道；请重新连接设备"));
    }
    m_daReady = false;
    // 🔴 m_comPort 在这里**故意不清空**，但也不能再当成"设备还在那儿"的证据：
    //    失败/取消后设备可能已经从 BROM 变成 DA（PID 0x2001），也可能掉线后换了
    //    口号重新枚举回来。旧版把它当成可信端口复用 → ensureReady() 拿它去跑
    //    BROM 握手，在 DA 口上必然失败（那已经不是 BROM 了）。端口只在"发现到
    //    设备"时刷新，见 ensureReady() 对 m_comPort 的重新发现：
    //       · 发现到 BROM/Preloader → 用新口号重来一次（用户不必物理拔插）；
    //       · 发现到 DA            → 明确拒绝，因为没有任何通道能回到 BROM；
    //       · 什么都没发现        → 用旧口号兜底试一次，报错信息才有意义。
}

bool MtkWorker::bootDaInternal(QString* error)
{
    if (m_experimentalXmlDa) {
        emit logLine(QStringLiteral("warning"),
                     QStringLiteral("XML DA（实验性，未真机验证）引导中 —— "
                                    "失败后设备必须重新拔插回 BROM"));
        return m_session->bootDaXml(m_daPath, m_preloaderPath, error);
    }
    return m_session->bootDa(m_daPath, m_preloaderPath, error);
}

void MtkWorker::openAndBoot(const QString& comPort, const QString& daPath, const QString& preloaderPath)
{
    resetCancel();
    m_comPort = comPort;
    if (!daPath.isEmpty()) m_daPath = daPath;
    m_preloaderPath = preloaderPath;
    delete m_session;
    m_session = nullptr;
    m_daReady = false;

    QString error;
    m_session = MtkDeviceSession::openBrom(comPort, &error, [this] { return cancelled(); });
    if (!m_session) {
        emit logLine(QStringLiteral("error"), error);
        emit connectionResult(false, 0, comPort, error);
        return;
    }
    m_session->setCancelFn([this] { return cancelled(); });
    connect(m_session, &MtkDeviceSession::logLine, this, &MtkWorker::logLine);
    connect(m_session, &MtkDeviceSession::progressChanged, this, &MtkWorker::progressChanged);
    emit logLine(QStringLiteral("success"),
                 QStringLiteral("BROM 握手成功：%1（HW code 0x%2）")
                     .arg(comPort).arg(m_session->hwCode(), 4, 16, QLatin1Char('0')));
    emit connectionResult(true, m_session->hwCode(), comPort, QString());

    if (m_daPath.isEmpty()) {
        emit logLine(QStringLiteral("info"), QStringLiteral("尚未指定 DA 文件，无法刷写分区"));
        return;
    }
    const bool ok = bootDaInternal(&error);
    if (!ok && cancelled()) error = QStringLiteral("已取消");
    m_daReady = ok;
    if (!ok) releaseFailedSession();
    emit daResult(ok, ok ? QString() : error);
}

void MtkWorker::setExperimentalXmlDa(bool enabled)
{
    if (m_experimentalXmlDa == enabled) return;
    m_experimentalXmlDa = enabled;
    emit logLine(QStringLiteral("warning"),
                 enabled
                     ? QStringLiteral("已启用 XML DA（实验性，未真机验证）：引导失败后设备需重新拔插回 BROM")
                     : QStringLiteral("已关闭 XML DA，恢复 XFlash（二进制 DA）路径"));
}

void MtkWorker::bootDa(const QString& daPath, const QString& preloaderPath)
{
    resetCancel();
    if (!daPath.isEmpty()) m_daPath = daPath;
    m_preloaderPath = preloaderPath;
    QString error;
    const bool ok = ensureReady(&error);
    m_daReady = ok;
    if (!ok) emit logLine(QStringLiteral("error"), error);
    emit daResult(ok, ok ? QString() : error);
}

bool MtkWorker::ensureReady(QString* error)
{
    if (cancelled()) {
        if (error) *error = QStringLiteral("已取消");
        releaseFailedSession();
        return false;
    }
    if (m_session && m_session->xflash() && !m_session->xflash()->isUsable())
        releaseFailedSession();
    if (!m_session) {
        if (m_comPort.isEmpty()) {
            if (error) *error = QStringLiteral("尚未连接设备");
            return false;
        }
        // 🔴 重新发现端口，不要直接复用 m_comPort。
        //    走到这里意味着会话刚刚被释放（DA 引导失败 / 取消 / DA 通道失效），
        //    此刻 m_comPort 是**上一次连接时**看到的那个口号 —— 它对现在毫无保证：
        //      · 失败后设备可能已跳进 DA（PID 0x2001），旧口号留在 DA 口上 →
        //        对 DA 口做 BROM 握手，必失败（握手字节会被 DA 当垃圾数据）；
        //      · 设备掉线后重新枚举，Windows 常常分配**不同**口号 → 旧口号打不开；
        //      · 设备掉回 BROM 且口号不变 → 这正是能自动恢复的那一类。
        //    所以先扫一次现状再决定，而不是赌旧值。这就是"DA 死掉后不必物理拔插
        //    就能重来"的关键一步：只要设备已经回到 BROM，新口号会被自动接上，
        //    用户什么都不用做。
        //
        //    ⚠️ 这里传 DeviceStage::Disconnected 而不是 Brom：findMtkDevice 的
        //       Disconnected 口径已被收敛成"BROM 侧可用设备"（跳过 Da、BROM 优先于
        //       Preloader，见 MtkDevice.h 的说明），正好是本处要的语义。传 Brom 反而
        //       会把 Da 也算进来（Da 的枚举值 >= Brom），那就又回到缺陷 ③ 了。
        MtkUsbDevice fresh;
        if (findMtkDevice(DeviceStage::Disconnected, &fresh)) {
            if (fresh.comPort.isEmpty()) {
                // 看到 BROM 侧设备却拿不到口号 = 驱动没装好（与 UI 侧同口径的提示）。
                if (error) {
                    *error = QStringLiteral("已看到 MTK 设备（%1）但取不到 COM 口："
                                            "请先安装 MTK USB 驱动（设备管理器里不应有感叹号）")
                                 .arg(deviceStageName(fresh.stage));
                }
                return false;
            }
            if (fresh.comPort.compare(m_comPort, Qt::CaseInsensitive) != 0) {
                emit logLine(QStringLiteral("info"),
                             QStringLiteral("重新发现设备：%1 在 %2（上次是 %3），按新口号重连")
                                 .arg(deviceStageName(fresh.stage), fresh.comPort, m_comPort));
                m_comPort = fresh.comPort;
            }
        } else {
            // 没有 BROM 侧设备。若设备正卡在 DA（0x2001），BROM 握手接不上它，而
            // 本函数能做的所有事都必须经 BROM —— 这条路只能靠物理断电重插。明确
            // 说出来，别让用户对着"打开 COMx 失败"猜。
            MtkUsbDevice daOnly;
            if (findMtkDevice(DeviceStage::Da, &daOnly)) {
                if (error) {
                    *error = QStringLiteral("设备当前停在 DA 模式（%1），无法直接回到 BROM 握手："
                                            "请把设备断电重插（关机后按住音量键插入）进入 BROM 后重试")
                                 .arg(daOnly.comPort.isEmpty() ? QStringLiteral("无 COM 口")
                                                               : daOnly.comPort);
                }
                return false;
            }
            // 连 DA 都没有：扫描不到任何设备。沿用旧口号兜底试一次，让 openBrom()
            // 给出真实的端口级错误（而不是凭空断言"未连接"—— 也可能是设备刚拔掉、
            // 枚举还没完成）。
        }
        m_session = MtkDeviceSession::openBrom(m_comPort, error, [this] { return cancelled(); });
        if (!m_session) return false;
        m_session->setCancelFn([this] { return cancelled(); });
        connect(m_session, &MtkDeviceSession::logLine, this, &MtkWorker::logLine);
        connect(m_session, &MtkDeviceSession::progressChanged, this, &MtkWorker::progressChanged);
        // 这一行是"自动恢复"的可见证据：用户不需要拔插，也能看到会话确实重建了。
        // 措辞刻意与 openAndBoot() 的"BROM 握手成功"区分，免得误以为是重复日志。
        emit logLine(QStringLiteral("success"),
                     QStringLiteral("已自动重连 BROM：%1（HW code 0x%2）")
                         .arg(m_comPort).arg(m_session->hwCode(), 4, 16, QLatin1Char('0')));
    }
    if (!m_session->daReady()) {
        if (m_daPath.isEmpty()) {
            if (error) *error = QStringLiteral("刷写分区需要 DA 高速通道，请先选择 DA 文件");
            return false;
        }
        if (!bootDaInternal(error)) {
            if (cancelled() && error) *error = QStringLiteral("已取消");
            releaseFailedSession();
            return false;
        }
    }
    m_daReady = true;
    return true;
}

void MtkWorker::writeJobs(const QVector<MtkJob>& jobs)
{
    resetCancel();
    QString error;
    int failedRow = -1;
    QVector<DaTarget> targets;
    auto fail = [&](const QString& message, int row) {
        if (row >= 0) emit rowStatus(row, QStringLiteral("失败"));
        emit logLine(QStringLiteral("error"), message);
        emit jobsFinished(false, message);
    };
    if (!validateJobs(jobs, &targets, &failedRow, &error)) {
        fail(error, failedRow);
        return;
    }

    // 整批镜像在任何 WRITE_DATA 之前检查并保持打开，避免后续路径被替换。
    struct Source {
        std::unique_ptr<QFile> file;
        quint64 size;
    };
    std::vector<Source> sources;
    sources.reserve(static_cast<size_t>(jobs.size()));
    for (const MtkJob& job : jobs) {
        if (cancelled()) {
            releaseFailedSession();
            fail(QStringLiteral("已取消（写入前预检）"), job.row);
            return;
        }
        auto file = std::make_unique<QFile>(job.filePath);
        if (job.filePath.isEmpty() || !file->open(QIODevice::ReadOnly)) {
            fail(QStringLiteral("%1：无法读取镜像 %2").arg(job.name, job.filePath), job.row);
            return;
        }
        const qint64 length = file->size();
        if (length <= 0 || file->isSequential()
            || static_cast<quint64>(length) > static_cast<quint64>(std::numeric_limits<qint64>::max()) - 511) {
            fail(QStringLiteral("%1：镜像为空或长度无效").arg(job.name), job.row);
            return;
        }
        const quint64 size = static_cast<quint64>(length);
        const quint64 padded = (size + 511) & ~quint64(511);
        if (padded > job.size || padded > std::numeric_limits<quint64>::max() - job.addr) {
            fail(QStringLiteral("%1：镜像含 512 补齐后为 %2 字节，超过分区容量 %3")
                     .arg(job.name).arg(padded).arg(job.size), job.row);
            return;
        }
        if (file->peek(qMin<qint64>(4, length)).size() != qMin<qint64>(4, length)) {
            fail(QStringLiteral("%1：无法读取镜像头").arg(job.name), job.row);
            return;
        }
        if (isSparse(*file)) {
            fail(QStringLiteral("%1：不支持 Android sparse 镜像，请先解码为 raw；不可将 sparse 容器直接写入")
                     .arg(job.name), job.row);
            return;
        }
        sources.push_back(Source{std::move(file), size});
    }
    if (!ensureReady(&error)) {
        fail(error, -1);
        return;
    }

    int done = 0;
    for (int i = 0; i < jobs.size(); ++i) {
        const MtkJob& job = jobs.at(i);
        Source& source = sources.at(static_cast<size_t>(i));
        if (cancelled()) {
            releaseFailedSession();
            fail(QStringLiteral("已取消（完成 %1/%2）").arg(done).arg(jobs.size()), job.row);
            return;
        }
        if (source.file->size() != static_cast<qint64>(source.size)
            || !source.file->seek(0) || isSparse(*source.file)) {
            fail(QStringLiteral("%1：镜像在预检后发生变化或无法定位").arg(job.name), job.row);
            return;
        }
        const DaTarget& target = targets.at(i);
        if (job.row >= 0) emit rowStatus(job.row, QStringLiteral("写入中…"));
        emit logLine(QStringLiteral("info"),
                     QStringLiteral("[%1] 开始写入：0x%2，%3 字节 → %4（parttype=%5）")
                         .arg(job.name).arg(job.addr, 16, 16, QLatin1Char('0'))
                         .arg(source.size).arg(target.label).arg(target.partType));
        if (!m_session->xflash()->writeFromDevice(job.addr, source.size, target.storage,
                                                   target.partType, source.file.get(), &error)) {
            if (cancelled()) error = QStringLiteral("已取消");
            releaseFailedSession();
            fail(QStringLiteral("%1：%2").arg(job.name, error), job.row);
            return;
        }
        ++done;
        if (job.row >= 0) emit rowStatus(job.row, QStringLiteral("完成"));
        emit logLine(QStringLiteral("success"),
                     QStringLiteral("[%1] 写入完成（%2 字节，末扇区补零）").arg(job.name).arg(source.size));
    }
    emit jobsFinished(true, QStringLiteral("下载完成：%1 个分区").arg(done));
}

void MtkWorker::readJobs(const QVector<MtkJob>& jobs)
{
    resetCancel();
    QString error;
    int failedRow = -1;
    QVector<DaTarget> targets;
    auto fail = [&](const QString& message, int row) {
        if (row >= 0) emit rowStatus(row, QStringLiteral("失败"));
        emit logLine(QStringLiteral("error"), message);
        emit jobsFinished(false, message);
    };
    if (!validateJobs(jobs, &targets, &failedRow, &error)) {
        fail(error, failedRow);
        return;
    }
    for (const MtkJob& job : jobs) {
        if (job.filePath.isEmpty()) {
            fail(QStringLiteral("%1：读回目标路径为空").arg(job.name), job.row);
            return;
        }
    }
    if (!ensureReady(&error)) {
        fail(error, -1);
        return;
    }
    int done = 0;
    for (int i = 0; i < jobs.size(); ++i) {
        const MtkJob& job = jobs.at(i);
        if (cancelled()) {
            releaseFailedSession();
            fail(QStringLiteral("已取消（完成 %1/%2）").arg(done).arg(jobs.size()), job.row);
            return;
        }
        QSaveFile out(job.filePath);
        out.setDirectWriteFallback(false);
        if (!out.open(QIODevice::WriteOnly)) {
            fail(QStringLiteral("%1：无法原子保存到 %2：%3")
                     .arg(job.name, job.filePath, out.errorString()), job.row);
            return;
        }
        const DaTarget& target = targets.at(i);
        if (job.row >= 0) emit rowStatus(job.row, QStringLiteral("读取中…"));
        emit logLine(QStringLiteral("info"),
                     QStringLiteral("[%1] 开始读回：0x%2，%3 字节 ← %4")
                         .arg(job.name).arg(job.addr, 16, 16, QLatin1Char('0'))
                         .arg(job.size).arg(target.label));
        if (!m_session->xflash()->readToDevice(job.addr, job.size, target.storage,
                                                target.partType, &out, &error)) {
            if (cancelled()) error = QStringLiteral("已取消");
            out.cancelWriting();
            releaseFailedSession();
            fail(QStringLiteral("%1：%2").arg(job.name, error), job.row);
            return;
        }
        if (cancelled()) {
            out.cancelWriting();
            releaseFailedSession();
            fail(QStringLiteral("已取消（未提交读回文件）"), job.row);
            return;
        }
        if (!out.commit()) {
            fail(QStringLiteral("%1：读回文件提交失败：%2").arg(job.name, out.errorString()), job.row);
            return;
        }
        ++done;
        if (job.row >= 0) emit rowStatus(job.row, QStringLiteral("已读回"));
        emit logLine(QStringLiteral("success"),
                     QStringLiteral("[%1] 读回 %2 字节 → %3").arg(job.name).arg(job.size).arg(job.filePath));
    }
    emit jobsFinished(true, QStringLiteral("读回完成：%1 个分区").arg(done));
}

void MtkWorker::formatJobs(const QVector<MtkJob>& jobs)
{
    resetCancel();
    QString error;
    int failedRow = -1;
    QVector<DaTarget> targets;
    auto fail = [&](const QString& message, int row) {
        if (row >= 0) emit rowStatus(row, QStringLiteral("失败"));
        emit logLine(QStringLiteral("error"), message);
        emit jobsFinished(false, message);
    };
    if (!validateJobs(jobs, &targets, &failedRow, &error)) {
        fail(error, failedRow);
        return;
    }
    if (!ensureReady(&error)) {
        fail(error, -1);
        return;
    }
    int done = 0;
    for (int i = 0; i < jobs.size(); ++i) {
        const MtkJob& job = jobs.at(i);
        if (cancelled()) {
            releaseFailedSession();
            fail(QStringLiteral("已取消（完成 %1/%2）").arg(done).arg(jobs.size()), job.row);
            return;
        }
        const DaTarget& target = targets.at(i);
        if (job.row >= 0) emit rowStatus(job.row, QStringLiteral("擦除中…"));
        emit logLine(QStringLiteral("warning"),
                     QStringLiteral("[%1] 开始擦除：0x%2，%3 → %4（parttype=%5）")
                         .arg(job.name).arg(job.addr, 16, 16, QLatin1Char('0'))
                         .arg(humanBytes(job.size)).arg(target.label).arg(target.partType));
        if (!m_session->xflash()->format(job.addr, job.size, target.storage, target.partType, &error)) {
            if (cancelled()) error = QStringLiteral("已取消");
            releaseFailedSession();
            fail(QStringLiteral("%1：%2").arg(job.name, error), job.row);
            return;
        }
        ++done;
        if (job.row >= 0) emit rowStatus(job.row, QStringLiteral("已擦除"));
        emit logLine(QStringLiteral("success"),
                     QStringLiteral("[%1] 擦除完成（%2）").arg(job.name).arg(humanBytes(job.size)));
    }
    emit jobsFinished(true, QStringLiteral("擦除完成：%1 个分区").arg(done));
}

void MtkWorker::readGpt(quint32 lun, quint32 sectorSize, quint32 storageType)
{
    resetCancel();

    // 每次调用**恰好**发一次 gptRead —— 用 lambda 收口，避免新增分支时漏发/多发。
    auto fail = [&](const QString& message) {
        emit gptRead(false, lun, sectorSize, QByteArray(), message);
    };

    QString error;
    if (!ensureReady(&error)) {
        // 与 writeJobs 的 fail() 不同：这里不额外打 error 级日志，只把原因交给信号，
        // 由 UI 决定怎么呈现（重复打日志只会让同一句话出现两次）。
        fail(error);
        return;
    }

    // storageType 是 UI 的「存储」下拉框：0 = 未知 → 判断；其余值权威。
    //
    // 🔴 这里**绝不猜测**存储类型。旧实现在探测失败时静默 `storage = Emmc`，
    //    而 UFS 的 USER parttype 是 3、eMMC 是 8 —— 猜错时 DA 会干净地拒绝
    //    READ_DATA，用户只看到一句"读分区表失败"，完全看不出根因。
    //
    //    2.3.1 起：DA 干净拒绝（status≠0 但通道完好）不再毒化会话，探测失败后
    //    resolveReadStorage() 会自动试读反证（先 UFS LBA0、被拒换 eMMC）；都判不出来
    //    才明确报错，把选择权交回「存储」下拉框 —— 仍然**绝不静默猜 eMMC**。
    //    详细口径见 MtkXflash.cpp 的 resolveReadStorage() 上方注释。
    StorageType storage = StorageType::None;
    QString storageError;
    if (!resolveReadStorage(m_session ? m_session->xflash() : nullptr,
                            static_cast<StorageType>(storageType), &storage, &storageError)) {
        fail(storageError);
        return;
    }

    DaTarget target;
    if (!lunToTarget(storage, lun, &target)) {
        fail(QStringLiteral("LUN 越界或不支持的存储类型"));
        return;
    }

    constexpr quint64 kGptReadBytes = 1024 * 1024; // 1 MiB：LBA0 的 GPT 头 + 条目表足够
    QByteArray data;
    const QString label = target.label;
    const bool ok = m_session->xflash()->readData(0, kGptReadBytes, target.storage,
                                                  target.partType, &data, &error);
    if (!ok) {
        // 读失败分两种，对用户的意义完全不同：
        //   ① 命令级拒绝（LUN 不对 / 该分区没有 GPT / 存储类型选错）→ 会话**仍然可用**，
        //      换个 LUN 或存储类型直接重试即可，不必重连；
        //   ② 帧边界已不可信（StorageTransfer 置 m_usable=false）→ 必须重新引导 DA。
        const bool sessionStillUsable = m_session && m_session->xflash()
                                        && m_session->xflash()->isUsable();
        if (sessionStillUsable) {
            fail(QStringLiteral("%1：%2 —— DA 会话仍可用，可换 LUN 或存储类型后直接重试，"
                                "无需重新连接")
                     .arg(label, error));
        } else {
            releaseFailedSession();
            fail(QStringLiteral("%1：%2 —— DA 会话已失效，请重新连接并引导 DA")
                     .arg(label, error));
        }
        return;
    }

    emit logLine(QStringLiteral("success"),
                 QStringLiteral("%1：已读取分区表 %2 字节（LUN %3）")
                     .arg(label).arg(humanBytes(static_cast<quint64>(data.size()))).arg(lun));
    // sectorSize 只透传给 UI 用（GptParser 要它算 entryLba × sector），这里不校验。
    emit gptRead(true, lun, sectorSize, data, QString());
}

void MtkWorker::shutdownDevice()
{
    resetCancel();
    // xflash() 在 DA 引导失败/会话刚释放时可能为空 —— 与 m_daReady 一起双重把门。
    if (!m_session || !m_session->xflash() || !m_daReady) {
        emit logLine(QStringLiteral("warning"),
                     QStringLiteral("尚未连接设备，无法发送重启命令"));
        return;
    }
    QString error;
    if (!m_session->xflash()->shutdown(&error)) {
        emit logLine(QStringLiteral("error"), QStringLiteral("重启失败：%1").arg(error));
        return;
    }
    // 设备收到 SHUTDOWN 后会自己断电重启，随后从 PID 0x2001 消失。
    // 🔴 这里**不** delete m_session（也没把 m_daReady 置 false）：
    //    ① 会话对象的销毁统一由 closeSession / 析构负责，这里删了会让 UI 侧的
    //       BlockingQueued closeSession 走进已释放的对象；
    //    ② 但注意 isUsable() 在 SHUTDOWN 成功后**仍是 true**（它不是"设备还在"
    //       的探针），所以本对象不能靠 ensureReady() 自己发现设备已走 ——
    //       重新接线必须走 openAndBoot()（它会先 delete 旧会话再重建）。
    emit logLine(QStringLiteral("success"), QStringLiteral("已发送重启命令，设备将回到系统"));
}

} // namespace kc::mtk
