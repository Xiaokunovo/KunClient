// Y700 一键免解 Root 的流程编排：参数/资源/工作目录校验 → 建 9008 会话 →
// 分派到四代/五代/无极具体流程 → 记录结果。（移植 Y700Remote Bj 的骨架）
#include "kc/root/RootWorker.h"

#include "kc/root/RootEdlSession.h"
#include "kc/root/RootFlow.h"
#include "kc/root/Y700Resources.h"
#include "kc/version.h"

#include <QCoreApplication>
#include <QDateTime>
#include <QElapsedTimer>
#include <QProcess>
#include <QRegularExpression>
#include <QSerialPortInfo>
#include <QThread>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QStorageInfo>
#include <QUuid>

#include <atomic>

namespace kc::root {
namespace {

QString newStageDirectory(const RootRequest& request, const QString& basePath)
{
    QString suffix;
    switch (request.model) {
    case Y700Model::Gen5: suffix = QStringLiteral("_gen5_root_"); break;
    // 四代 Root 与「恢复原版」都用 _root_ 前缀（与原工具一致）。
    case Y700Model::Fourth: suffix = QStringLiteral("_root_"); break;
    case Y700Model::Wuji: suffix = QStringLiteral("_root_"); break;
    // 一代/二代/三代不支持 Root（入口已拒绝），这里只是穷举，保持编译零警告。
    case Y700Model::Gen1:
    case Y700Model::Gen2:
    case Y700Model::Gen3:
    case Y700Model::Unknown: suffix = QStringLiteral("_root_"); break;
    }
    const QString stamp =
        QDateTime::currentDateTime().toString(QStringLiteral("yyyyMMdd_HHmmss"));
    const QString guid =
        QUuid::createUuid().toString(QUuid::WithoutBraces).left(8).toLower();
    const QString root = QStorageInfo(basePath).rootPath();
    const QString base = root.isEmpty() ? basePath : root;
    return QDir(base).filePath(
        QStringLiteral("Y700FlashWork/%1%2%3").arg(stamp, suffix, guid));
}

bool checkWorkingDisk(const QString& basePath, QString* error)
{
    const QStorageInfo storage(basePath);
    if (!storage.isValid()) {
        if (error) *error = QStringLiteral("无法识别工作磁盘信息：%1").arg(basePath);
        return false;
    }
    if (storage.fileSystemType().toUpper() != QByteArrayLiteral("NTFS")) {
        if (error) {
            *error = QStringLiteral("现场修补工作磁盘需要 NTFS 和至少 3 GiB 空闲（当前 %1：%2）")
                         .arg(basePath, storage.fileSystemType());
        }
        return false;
    }
    constexpr qint64 kRequired = 3LL * 1024 * 1024 * 1024;
    if (storage.bytesAvailable() < kRequired) {
        if (error) {
            *error = QStringLiteral("现场修补工作磁盘需要 NTFS 和至少 3 GiB 空闲（当前剩余 %1 MiB）")
                         .arg(storage.bytesAvailable() / (1024 * 1024));
        }
        return false;
    }
    return true;
}

bool writeSessionMarker(const QString& stageDir, QString* error)
{
    QJsonObject marker;
    marker.insert(QStringLiteral("schema"), 1);
    marker.insert(QStringLiteral("version"), QStringLiteral("2.9.21"));
    marker.insert(QStringLiteral("directory"), QDir::toNativeSeparators(stageDir));
    marker.insert(QStringLiteral("tool"), QStringLiteral("KunClient ").append(kc::kVersionString));
    QFile file(QDir(stageDir).filePath(QStringLiteral(".y700-session.json")));
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        if (error) *error = QStringLiteral("写入会话标记失败：%1").arg(file.errorString());
        return false;
    }
    file.write(QJsonDocument(marker).toJson(QJsonDocument::Indented));
    return true;
}

/// 枚举当前 9008（EDL）串口：优先 VID/PID 05C6:9008，描述串兜底。
QString findQualcommEdlPort()
{
    const auto ports = QSerialPortInfo::availablePorts();
    for (const QSerialPortInfo& port : ports) {
        const bool vidPid = port.hasVendorIdentifier() && port.hasProductIdentifier()
                            && port.vendorIdentifier() == 0x05C6
                            && port.productIdentifier() == 0x9008;
        const QString text = (port.portName() + QLatin1Char(' ') + port.description()
                              + QLatin1Char(' ') + port.manufacturer()).toLower();
        const bool described = text.contains(QStringLiteral("9008"))
                               || text.contains(QStringLiteral("qdloader"))
                               || text.contains(QStringLiteral("qusb_bulk"));
        if (vidPid || described) return port.portName();
    }
    return {};
}

/// 跑一次 adb（同步，超时杀进程）。返回 stdout+stderr 合并文本。
bool runProcess(const QString& program, const QStringList& arguments, int timeoutMs,
                QString* output, int* exitCode)
{
    QProcess process;
    process.setProgram(program);
    process.setArguments(arguments);
    process.start();
    if (!process.waitForStarted(5000)) {
        if (output) *output = QStringLiteral("无法启动：%1").arg(program);
        return false;
    }
    const bool finished = process.waitForFinished(timeoutMs);
    if (!finished) process.kill();
    if (output) {
        *output = QString::fromLocal8Bit(process.readAllStandardOutput())
                  + QString::fromLocal8Bit(process.readAllStandardError());
    }
    if (exitCode) *exitCode = finished ? process.exitCode() : -1;
    return finished;
}

/// 未指定 9008 端口时：通过 ADB 让平板重启进 EDL，并轮询等待 9008 端口出现。
/// 对应原工具「进入 9008」步骤（aG.A）：优先 root 权限 reboot edl，失败退化为普通 adb。
bool enterEdlAndWait(Y700Resources& resources, bool preferRoot,
                     const std::function<void(const QString&)>& log,
                     const std::function<void(const QString&)>& status,
                     const std::atomic_bool& cancelled,
                     QString* portName, QString* error)
{
    QString adb = resources.resolve(QStringLiteral("platform-tools/adb.exe"), nullptr);
    if (adb.isEmpty()) {
        const QString appDir = QCoreApplication::applicationDirPath();
        const QStringList candidates = {
            QDir(appDir).filePath(QStringLiteral("adb.exe")),
            QDir(appDir).filePath(QStringLiteral("platform-tools/adb.exe")),
        };
        for (const QString& candidate : candidates) {
            if (QFileInfo::exists(candidate)) { adb = candidate; break; }
        }
    }
    if (adb.isEmpty()) adb = QStringLiteral("adb");
    log(QStringLiteral("使用 ADB：%1").arg(QDir::toNativeSeparators(adb)));

    QString output;
    int exitCode = -1;
    if (!runProcess(adb, { QStringLiteral("devices") }, 15000, &output, &exitCode)) {
        if (error) {
            *error = QStringLiteral("执行 adb devices 失败（%1）。请确认平板已开机并打开 USB 调试，"
                                    "或手动进入 9008 后选择端口。")
                         .arg(output.trimmed());
        }
        return false;
    }
    int deviceCount = 0;
    bool unauthorized = false;
    const QStringList lines = output.split(QRegularExpression(QStringLiteral("[\\r\\n]+")),
                                           Qt::SkipEmptyParts);
    for (const QString& raw : lines) {
        const QString line = raw.trimmed();
        if (line.isEmpty() || line.startsWith(QStringLiteral("List of devices"))) continue;
        // adb devices 的格式是「<serial>\t<state>」，state 可能是 device /
        // unauthorized / offline 等；按空白切分再取第二列，别依赖具体分隔符。
        const QStringList tokens =
            line.split(QRegularExpression(QStringLiteral("\\s+")), Qt::SkipEmptyParts);
        if (tokens.size() < 2) continue;
        const QString state = tokens.at(1);
        if (state == QStringLiteral("unauthorized")) {
            unauthorized = true;
        } else if (state == QStringLiteral("device")) {
            ++deviceCount;
        }
    }
    if (unauthorized) {
        if (error) {
            *error = QStringLiteral("平板已连接但未授权 USB 调试：请在平板上点「允许」后重试。");
        }
        return false;
    }
    if (deviceCount != 1) {
        if (error) {
            *error = QStringLiteral("需要恰好 1 台已开机并已授权的平板（当前 %1 台）。"
                                    "请只连接目标 Y700，或手动进入 9008 后选择端口。")
                         .arg(deviceCount);
        }
        return false;
    }

    status(QStringLiteral("通过 ADB 重启进入 9008…"));
    bool rebootRequested = false;
    if (preferRoot) {
        log(QStringLiteral("尝试用 root 权限执行 reboot edl（%1）。").arg(QStringLiteral("su -c")));
        int suExit = -1;
        QString suOutput;
        if (runProcess(adb, { QStringLiteral("shell"), QStringLiteral("su"), QStringLiteral("-c"),
                              QStringLiteral("reboot edl") },
                       15000, &suOutput, &suExit)) {
            rebootRequested = suExit == 0;
        }
        if (!rebootRequested) {
            log(QStringLiteral("root 重启不可用（%1），退化为普通 adb reboot edl。")
                    .arg(suOutput.trimmed()));
        }
    }
    if (!rebootRequested) {
        QString rebootOutput;
        int rebootExit = -1;
        runProcess(adb, { QStringLiteral("reboot"), QStringLiteral("edl") }, 15000,
                   &rebootOutput, &rebootExit);
        rebootRequested = rebootExit == 0;
        if (!rebootRequested) {
            log(QStringLiteral("adb reboot edl 返回：%1").arg(rebootOutput.trimmed()));
        }
    }
    log(QStringLiteral("已请求重启进入 9008，等待设备枚举（最多 90 秒）…"));

    QElapsedTimer timer;
    timer.start();
    while (timer.elapsed() < 90000) {
        if (cancelled.load(std::memory_order_relaxed)) {
            if (error) *error = QStringLiteral("操作已停止");
            return false;
        }
        const QString found = findQualcommEdlPort();
        if (!found.isEmpty()) {
            *portName = found;
            log(QStringLiteral("已发现 Qualcomm 9008 端口：%1").arg(found));
            return true;
        }
        QThread::msleep(1500);
    }
    if (error) {
        *error = QStringLiteral("等待 9008 端口超时（90 秒）。请确认驱动已安装、数据线支持传输，"
                                "或手动进入 9008 后选择端口再试。");
    }
    return false;
}

} // namespace

RootWorker::RootWorker(QObject* parent) : QObject(parent)
{
    qRegisterMetaType<kc::root::RootRequest>("kc::root::RootRequest");
    qRegisterMetaType<kc::root::RootResult>("kc::root::RootResult");
}

RootWorker::~RootWorker() = default;

void RootWorker::cancel()
{
    m_cancelled.store(true, std::memory_order_relaxed);
}

void RootWorker::run(const RootRequest& request)
{
    RootResult result;
    result.model = request.model;
    auto finishWith = [this, &result](bool ok, const QString& message) {
        m_running = false;
        result.success = ok;
        if (!ok) result.error = message;
        emit finished(ok, message, result);
    };
    if (m_running) {
        finishWith(false, QStringLiteral("已有 Root 任务正在执行"));
        return;
    }
    m_running = true;
    m_cancelled.store(false, std::memory_order_relaxed);

    const auto log = [this](const QString& line) {
        if (m_callbacks.log) m_callbacks.log(line);
    };
    const auto status = [this](const QString& text) {
        if (m_callbacks.status) m_callbacks.status(text);
    };
    // 进度单调守卫：flow 的阶段进度与 RootEdlSession 的传输进度都会回调 UI，
    // 两者交错时不能回退（进度条倒退会被用户当成"卡住了/又开始了"）。
    int lastProgress = -1;
    const auto reportProgress = [this, &lastProgress](int value) {
        if (!m_callbacks.progress) return;
        const int clamped = qBound(0, value, 100);
        if (clamped < lastProgress) return;
        lastProgress = clamped;
        m_callbacks.progress(clamped);
    };
    const auto fail = [&](const QString& message) {
        log(QStringLiteral("错误：%1").arg(message));
        finishWith(false, message);
    };

    // ── ① 参数检查 ─────────────────────────────────────────────────────────
    if (request.model == Y700Model::Unknown) {
        fail(QStringLiteral("请先选择机型"));
        return;
    }
    // 一代/二代/三代：原工具只做机型识别，没有已核验的引导/免解 ABL/内核适配资源。
    // 文案沿用原工具 Bd.ResourceStatus，别让用户以为是本移植漏做。
    if (!modelRootAvailable(request.model)) {
        fail(QStringLiteral("%1：%2")
                 .arg(modelDisplayName(request.model),
                      modelResourceStatus(request.model)));
        return;
    }
    const bool standaloneInstall = request.action == RootAction::InstallManager;
    if (!standaloneInstall) {
        if (request.action == RootAction::Root) {
            if (request.manager == RootManagerKind::None) {
                fail(QStringLiteral("请先选择 Root 管理器"));
                return;
            }
            if (request.manager == RootManagerKind::APatch
                && request.model != Y700Model::Fourth) {
                fail(request.model == Y700Model::Gen5
                         ? QStringLiteral("五代 android16-6.12 先提供 KernelSU 与 SukiSU LKM；"
                                          "APatch 当前配套内核修补尚未核验，未进入 9008。")
                         : QStringLiteral("无极目前支持配套 KernelSU / SukiSU LKM；"
                                          "APatch 尚未核验，未请求进入 9008。"));
                return;
            }
        } else if (request.model != Y700Model::Fourth) {
            fail(QStringLiteral("当前机型尚无配套原版恢复资源，不会使用四代镜像。"));
            return;
        }
    } else {
        // 单独安装管理器：不进 9008，只需要机型（解析资源）+ 管理器 + 已开机的 ADB 设备。
        if (request.manager == RootManagerKind::None) {
            fail(QStringLiteral("请先选择要安装的管理器"));
            return;
        }
        if (request.manager == RootManagerKind::APatch && request.model != Y700Model::Fourth) {
            fail(QStringLiteral("该机型不支持 APatch 管理器。"));
            return;
        }
    }
    if (m_cancelled.load(std::memory_order_relaxed)) {
        fail(QStringLiteral("操作已停止"));
        return;
    }

    // ── ② 资源清单 ─────────────────────────────────────────────────────────
    status(QStringLiteral("校验随包 Root 资源…"));
    Y700Resources resources;
    QString error;
    const QString resourceRoot = request.resourceRoot.trimmed();
    const bool loaded = resourceRoot.isEmpty() ? resources.loadDefault(&error)
                                               : resources.load(resourceRoot, &error);
    if (!loaded) {
        fail(QStringLiteral("Root 资源不可用：%1").arg(error));
        return;
    }
    log(QStringLiteral("Root 资源目录：%1（%2 个文件）")
            .arg(QDir::toNativeSeparators(resources.rootDir()))
            .arg(resources.entryCount()));

    // ── ③ 9008 端口：未指定时通过 ADB 自动重启进入 EDL（原工具「进入 9008」）──
    QString portName = request.portName.trimmed();
    if (!standaloneInstall && portName.isEmpty()) {
        status(QStringLiteral("未选择 9008 端口，尝试通过 ADB 进入 9008…"));
        if (!enterEdlAndWait(resources, request.preferRoot, log, status, m_cancelled,
                             &portName, &error)) {
            fail(error);
            return;
        }
    }

    RootManagerProfile profile;
    if (request.action == RootAction::Root || standaloneInstall) {
        status(QStringLiteral("解析管理器资源…"));
        if (!resources.resolveManagerAssets(request.model, request.manager, &profile, &error)) {
            fail(error);
            return;
        }
        log(QStringLiteral("管理器：%1（%2）").arg(profile.label, profile.packageName));
        result.managerLabel = profile.label;
    }

    RootRequest effective = request;
    effective.portName = portName;

    // ── ④ 工作目录 ─────────────────────────────────────────────────────────
    QString stageDir = request.stageOverride.trimmed();
    const QString basePath = QCoreApplication::applicationDirPath();
    if (stageDir.isEmpty()) {
        if (standaloneInstall) {
            // 只装管理器不写分区：不需要 NTFS/3GiB 的工作盘，临时目录即可。
            stageDir = QDir(QDir::tempPath()).filePath(
                QStringLiteral("Y700FlashWork/%1_install_manager")
                    .arg(QDateTime::currentDateTime().toString(
                        QStringLiteral("yyyyMMdd_HHmmss"))));
        } else {
            if (!checkWorkingDisk(basePath, &error)) {
                fail(error);
                return;
            }
            stageDir = newStageDirectory(effective, basePath);
        }
    }
    if (!QDir().mkpath(stageDir)) {
        fail(QStringLiteral("创建 Root 工作目录失败：%1").arg(QDir::toNativeSeparators(stageDir)));
        return;
    }
    if (!writeSessionMarker(stageDir, &error)) {
        fail(error);
        return;
    }
    log(QStringLiteral("Root 工作目录：%1").arg(QDir::toNativeSeparators(stageDir)));
    result.stageDir = stageDir;
    emit stageReady(stageDir);

    // ── ⑤ 会话 + 分派 ──────────────────────────────────────────────────────
    RootEdlSession session(m_cancelled, log, [&reportProgress](quint64 current, quint64 total) {
        if (total > 0) {
            reportProgress(static_cast<int>(qMin<quint64>(100, current * 100 / total)));
        }
    });
    RootContext ctx;
    ctx.request = effective;
    ctx.resources = &resources;
    ctx.session = &session;
    ctx.callbacks = m_callbacks;
    ctx.callbacks.progress = reportProgress;
    ctx.result = &result;
    ctx.cancelled = &m_cancelled;
    ctx.stageDir = stageDir;
    ctx.profile = profile;

    status(QStringLiteral("准备现场修补…"));
    bool ok = false;
    switch (request.action) {
    case RootAction::Root:
        switch (request.model) {
        case Y700Model::Fourth: ok = runFourthDynamicRoot(ctx, &error); break;
        case Y700Model::Gen5: ok = runGen5Root(ctx, &error); break;
        case Y700Model::Wuji: ok = runWujiRoot(ctx, &error); break;
        case Y700Model::Gen1:
        case Y700Model::Gen2:
        case Y700Model::Gen3:
        case Y700Model::Unknown:
            error = QStringLiteral("该机型暂不支持免解 Root");
            ok = false;
            break;
        }
        break;
    case RootAction::RestoreOriginal:
        ok = runRestoreOriginal(ctx, &error);
        break;
    case RootAction::InstallManager:
        status(QStringLiteral("通过 ADB 安装管理器…"));
        ok = installManagerApk(ctx, &error);
        break;
    }

    session.close();
    if (!ok) {
        if (m_cancelled.load(std::memory_order_relaxed)) {
            fail(QStringLiteral("操作已停止，任务未报告成功"));
        } else {
            fail(error.isEmpty() ? QStringLiteral("Root 流程失败") : error);
        }
        return;
    }

    result.writesStarted = ctx.result->writesStarted;
    result.imagesWritten = ctx.result->imagesWritten;
    result.imagesVerified = ctx.result->imagesVerified;
    result.systemRequested = ctx.result->systemRequested;
    result.androidBootConfirmed = ctx.result->androidBootConfirmed;
    result.managerInstalled = ctx.result->managerInstalled;
    result.installedManagerSerial = ctx.result->installedManagerSerial;
    result.writtenSlots = ctx.result->writtenSlots;
    result.currentSlot = ctx.result->currentSlot;
    result.systemName = ctx.result->systemName;
    result.writtenHashes = ctx.result->writtenHashes;

    QString summary;
    if (request.action == RootAction::InstallManager) {
        summary = QStringLiteral("管理器已安装：%1").arg(result.managerLabel);
        if (!result.installedManagerSerial.isEmpty()) {
            summary += QStringLiteral("（设备 %1）").arg(result.installedManagerSerial);
        }
    } else if (request.action == RootAction::RestoreOriginal) {
        summary = QStringLiteral("已恢复原版启动镜像并进入系统（槽位 %1）")
                      .arg(result.writtenSlots.isEmpty() ? result.currentSlot
                                                         : result.writtenSlots);
    } else {
        summary = QStringLiteral("%1 Root 完成：%2")
                      .arg(modelDisplayName(request.model), result.managerLabel);
        if (!result.writtenSlots.isEmpty()) {
            summary += QStringLiteral("，已写入 %1 槽").arg(result.writtenSlots);
        }
        if (result.managerInstalled) summary += QStringLiteral("，管理器已安装");
    }
    log(summary);
    finishWith(true, summary);
}

} // namespace kc::root
