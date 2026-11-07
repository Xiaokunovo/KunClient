#include "kc/root/flow/RootAndroid.h"

#include "kc/root/Y700Resources.h"

#include "kc/root/RootEdlSession.h"
#include "kc/root/RootFlow.h"
#include "kc/root/flow/GptSlot.h"
#include "kc/tools/PlatformToolsManager.h"

#include <QDir>
#include <QElapsedTimer>
#include <QFile>
#include <QFileInfo>
#include <QRegularExpression>
#include <QThread>

#include <algorithm>

namespace kc::root {

namespace {

constexpr int kAndroidBootTimeoutMs = 10 * 60 * 1000; ///< 原工具：最多 10 分钟
constexpr int kAndroidPollIntervalMs = 2500;          ///< 原工具：每 2.5 秒轮询

void logLine(RootContext& ctx, const QString& line)
{
    if (ctx.callbacks.log) ctx.callbacks.log(line);
}

void setStatus(RootContext& ctx, const QString& text)
{
    if (ctx.callbacks.status) ctx.callbacks.status(text);
}

void setProgress(RootContext& ctx, int value)
{
    if (ctx.callbacks.progress) ctx.callbacks.progress(value);
}

bool fail(QString* error, const QString& message)
{
    if (error) *error = message;
    return false;
}

/// adb 输出的 stdout + stderr（原工具把两路合并进同一个输出缓冲）。
QString combinedOutput(const kc::PlatformToolsManager::ExecResult& result)
{
    QString text = result.output;
    if (!result.error.isEmpty()) text += result.error;
    return text;
}

bool writeArtifact(const QString& stageDir, const QString& name, const QByteArray& data,
                   RootContext& ctx)
{
    if (stageDir.isEmpty()) return true;
    QFile file(QDir(stageDir).filePath(name));
    if (!file.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        logLine(ctx, QStringLiteral("写入排障文件失败：%1").arg(name));
        return false;
    }
    if (file.write(data) != data.size()) {
        logLine(ctx, QStringLiteral("写入排障文件不完整：%1").arg(name));
        return false;
    }
    return true;
}

/// 一次 ADB 会话封装：懒创建 PlatformToolsManager，统一带日志。
class AdbRunner {
public:
    explicit AdbRunner(RootContext& ctx)
        : m_ctx(ctx),
          m_tools([&ctx](const QString& line) {
              if (ctx.callbacks.log) ctx.callbacks.log(line);
          })
    {
    }

    bool prepare(QString* error)
    {
        m_tools.ensureToolsDirectory();
        // 离线兜底：引擎的 ensureToolsExist() 会从 exe 同目录部署 adb/fastboot，
        // 但本项目分发形态里 platform-tools 放在 resources/y700root/platform-tools，
        // 且原服务器已停（不能联网下载）。这里先把随包 platform-tools 复制进
        // PlatformToolsManager 的缓存目录，安装管理器/等待启动才能在纯离线环境工作。
        if (!QFileInfo::exists(m_tools.adbPath())) {
            bootstrapBundledPlatformTools(error);
        }
        m_tools.ensureToolsExist();
        if (!QFileInfo::exists(m_tools.adbPath())) {
            return fail(error, QStringLiteral(
                                   "未找到可用的 adb（platform-tools）。随包资源缺失或被移动："
                                   "请确认 y700root\\platform-tools\\adb.exe 存在，"
                                   "或把 adb.exe / fastboot.exe 及两个 AdbWin*.dll 放到程序同目录。"));
        }
        return true;
    }

    kc::PlatformToolsManager::ExecResult run(const QString& arguments, int timeoutMs,
                                             const QString& serial = QString())
    {
        return m_tools.executeAdb(arguments, timeoutMs, serial);
    }

private:
    /// 把 resources/y700root/platform-tools 下的 adb/fastboot/DLL 复制到工具缓存目录。
    /// 失败不算致命（后面的 ensureToolsExist 会再试程序同目录），只在日志里留痕。
    void bootstrapBundledPlatformTools(QString* error)
    {
        Q_UNUSED(error);
        if (!m_ctx.resources) return;
        const QString dstDir = m_tools.toolsDirectory();
        if (dstDir.isEmpty()) return;
        QDir().mkpath(dstDir);
        static const char* const kFiles[] = {
            "adb.exe", "fastboot.exe", "AdbWinApi.dll", "AdbWinUsbApi.dll",
        };
        int copied = 0;
        for (const char* name : kFiles) {
            const QString src = m_ctx.resources->resolve(
                QStringLiteral("platform-tools/%1").arg(QLatin1String(name)), nullptr);
            if (src.isEmpty()) continue;
            const QString dst = QDir(dstDir).filePath(QString::fromLatin1(name));
            if (QFileInfo::exists(dst)) {
                ++copied;
                continue;
            }
            if (QFile::copy(src, dst)) ++copied;
        }
        if (copied > 0 && m_ctx.callbacks.log) {
            m_ctx.callbacks.log(QStringLiteral(
                "已部署随包 platform-tools（%1 个文件，离线可用）。").arg(copied));
        }
    }

    RootContext& m_ctx;
    kc::PlatformToolsManager m_tools;
};

/// 轮询直到「恰好 1 台 ADB 设备且 sys.boot_completed == 1」。
/// announce = 是否触发一次性的 androidWait 提示（流程里只提示一次）。
bool waitBootedDevice(RootContext& ctx, int timeoutMs, const QString& expectedSerial,
                      bool managerOnly, bool announce, QString* serial, QString* error)
{
    if (timeoutMs <= 0) timeoutMs = kAndroidBootTimeoutMs;

    AdbRunner adb(ctx);
    if (!adb.prepare(error)) return false;

    if (announce && ctx.callbacks.androidWait) {
        ctx.callbacks.androidWait(QStringLiteral("接下来等待系统启动；请在平板上解锁屏幕并允许这台电脑调试。"));
    }
    setStatus(ctx, QStringLiteral("等待系统启动和 USB 调试授权…"));
    logLine(ctx, QStringLiteral(
                     "等待系统启动及 USB 调试授权（最多 10 分钟）。请在平板上解锁屏幕并允许这台电脑调试。"));

    const QString multiDevice =
        QStringLiteral("发现多台 ADB 设备，停止安装。请只连接刚刷机的 Y700，然后点击“安装管理器”。");
    const QString serialChanged =
        QStringLiteral("系统启动后 ADB 序列号发生变化，停止安装管理器，请核对目标平板。");

    QElapsedTimer timer;
    timer.start();
    bool sawSerialMismatch = false;
    while (timer.elapsed() < timeoutMs) {
        const auto devicesResult = adb.run(QStringLiteral("devices"), 60000);
        const QVector<AdbDeviceEntry> devices = parseAdbDevicesOutput(
            devicesResult.output + devicesResult.error);
        if (devices.size() > 1) return fail(error, multiDevice);

        if (devices.size() == 1 && devices.first().state == QStringLiteral("device")) {
            const QString foundSerial = devices.first().serial;
            if (!expectedSerial.isEmpty() && foundSerial != expectedSerial) {
                sawSerialMismatch = true;
            } else {
                const auto bootResult =
                    adb.run(QStringLiteral("shell getprop sys.boot_completed"), 60000, foundSerial);
                if (adbBootCompleted(bootResult.output + bootResult.error)) {
                    if (serial) *serial = foundSerial;
                    return true;
                }
            }
        }
        if (sawSerialMismatch) return fail(error, serialChanged);
        QThread::msleep(kAndroidPollIntervalMs);
    }

    return fail(error, managerOnly
                           ? QStringLiteral("尚未确认目标平板启动及 ADB 授权。进入系统、开启 USB 调试并允许"
                                            "后再安装管理器。")
                           : QStringLiteral("刷写已完成，但尚未获得 ADB 授权。完成平板初始化并开启 USB "
                                            "调试后，点击“安装管理器”，不用重刷。"));
}

} // namespace

// ── 纯函数 ──────────────────────────────────────────────────────────────────

QVector<AdbDeviceEntry> parseAdbDevicesOutput(const QString& output)
{
    QVector<AdbDeviceEntry> devices;
    static const QRegularExpression pattern(
        QStringLiteral("^([^\\s]+)\\s+(device|unauthorized|offline|recovery|sideload)\\s*$"),
        QRegularExpression::MultilineOption);
    auto it = pattern.globalMatch(output);
    while (it.hasNext()) {
        const QRegularExpressionMatch match = it.next();
        AdbDeviceEntry entry;
        entry.serial = match.captured(1);
        entry.state = match.captured(2);
        devices.push_back(std::move(entry));
    }
    return devices;
}

bool adbBootCompleted(const QString& getpropOutput)
{
    return getpropOutput.trimmed() == QStringLiteral("1");
}

bool adbVersionCodeMatches(const QString& dumpsysOutput, int versionCode)
{
    if (versionCode <= 0) return false;
    const QRegularExpression pattern(
        QStringLiteral("versionCode=%1\\b").arg(versionCode));
    return pattern.match(dumpsysOutput).hasMatch();
}

AdbInstallOutcome classifyAdbInstallOutput(const QString& output)
{
    if (output.contains(QStringLiteral("Success"))) return AdbInstallOutcome::Success;
    if (output.contains(QStringLiteral("VERSION_DOWNGRADE"))
        || output.contains(QStringLiteral("UPDATE_INCOMPATIBLE"))) {
        return AdbInstallOutcome::NeedsUninstall;
    }
    return AdbInstallOutcome::Failed;
}

QString quoteAdbPath(const QString& path, QString* error)
{
    if (path.contains(QLatin1Char('"')) || path.contains(QLatin1Char('\n'))
        || path.contains(QLatin1Char('\r'))) {
        fail(error, QStringLiteral("刷机包引用路径无效：%1").arg(path));
        return {};
    }
    return QStringLiteral("\"%1\"").arg(path);
}

// ── 等待系统启动 ────────────────────────────────────────────────────────────

bool waitForAndroidBootDevice(RootContext& ctx, int timeoutMs, const QString& expectedSerial,
                              bool managerOnly, QString* serial, QString* error)
{
    if (!waitBootedDevice(ctx, timeoutMs, expectedSerial, managerOnly, true, serial, error)) {
        return false;
    }
    if (ctx.result) {
        ctx.result->androidBootConfirmed = true;
        if (serial && !serial->isEmpty()) ctx.result->installedManagerSerial = *serial;
    }
    return true;
}

bool waitForAndroidBoot(RootContext& ctx, int timeoutMs, QString* error)
{
    QString serial;
    return waitForAndroidBootDevice(ctx, timeoutMs, QString(), false, &serial, error);
}

// ── 安装管理器 ──────────────────────────────────────────────────────────────

bool installManagerApkForSlot(RootContext& ctx, const QString& targetSlot,
                              const QString& expectedSerial, QString* error)
{
    const RootManagerProfile profile = ctx.profile;
    if (profile.packageName.isEmpty() || profile.apkPath.isEmpty() || profile.versionCode <= 0) {
        return fail(error, QStringLiteral("现场 Root 的管理器或目标槽位不符"));
    }
    if (!QFileInfo::exists(profile.apkPath)) {
        return fail(error, QStringLiteral(
                               "Root 配套文件缺失或损坏：%1。请重新下载或导入配套资源。")
                               .arg(profile.apkPath));
    }
    const QString quotedApk = quoteAdbPath(profile.apkPath, error);
    if (quotedApk.isEmpty()) {
        if (error && error->isEmpty()) *error = QStringLiteral("Root 配套路径无效。");
        return false;
    }

    const bool alreadyBooted = (ctx.result && ctx.result->androidBootConfirmed);
    QString serial;
    if (!waitBootedDevice(ctx, kAndroidBootTimeoutMs, expectedSerial, false, !alreadyBooted,
                          &serial, error)) {
        return false;
    }
    if (ctx.result) {
        ctx.result->androidBootConfirmed = true;
        ctx.result->installedManagerSerial = serial;
    }

    AdbRunner adb(ctx);
    if (!adb.prepare(error)) return false;

    // 启动槽复核（原工具 BP.A(C,serial)）：必须 _a/_b，且与本次 Root 目标槽一致。
    const auto slotResult = adb.run(QStringLiteral("shell getprop ro.boot.slot_suffix"), 20000, serial);
    const QString suffix = combinedOutput(slotResult).trimmed();
    if (suffix != QStringLiteral("_a") && suffix != QStringLiteral("_b")) {
        return fail(error, QStringLiteral("无法识别 Android A/B 槽位，已停止 Root 更新。"));
    }
    const QString bootedSlot = suffix.mid(1);
    if (!targetSlot.isEmpty() && bootedSlot != targetSlot) {
        return fail(error, QStringLiteral("启动后槽位 %1 与本次 Root 目标 %2 不一致，停止安装管理器，"
                                          "请检查启动链。")
                               .arg(bootedSlot.toUpper(), targetSlot.toUpper()));
    }
    logLine(ctx, QStringLiteral("目标 ADB 序列号：%1；槽位：%2。")
                     .arg(serial, bootedSlot.toUpper()));

    setStatus(ctx, QStringLiteral("正在安装 %1 管理器…").arg(profile.label));

    QString installOutput;
    const auto installResult =
        adb.run(QStringLiteral("install -r %1").arg(quotedApk), 180000, serial);
    installOutput = combinedOutput(installResult);
    AdbInstallOutcome outcome = classifyAdbInstallOutput(installOutput);

    if (outcome == AdbInstallOutcome::NeedsUninstall) {
        const QString confirmText =
            QStringLiteral("平板上已有高版本或不同签名的同包名管理器。\n需要卸载 %1，再安装 %2。\n"
                           "此操作会清除原管理器应用的本地设置。\n\n是否继续卸载并安装？")
                .arg(profile.packageName, profile.label);
        const bool confirmed = ctx.callbacks.confirm ? ctx.callbacks.confirm(confirmText) : false;
        if (confirmed) {
            const auto uninstallResult =
                adb.run(QStringLiteral("uninstall %1").arg(profile.packageName), 60000, serial);
            if (!combinedOutput(uninstallResult).contains(QStringLiteral("Success"))) {
                return fail(error, QStringLiteral("卸载管理器失败，请在平板上处理后补装。"));
            }
            const auto reinstallResult =
                adb.run(QStringLiteral("install %1").arg(quotedApk), 180000, serial);
            installOutput = combinedOutput(reinstallResult);
            outcome = classifyAdbInstallOutput(installOutput);
        }
    }
    if (outcome != AdbInstallOutcome::Success) {
        return fail(error, QStringLiteral("刷写已完成，管理器安装失败：%1。处理提示后点击"
                                          "“安装管理器”。")
                               .arg(installOutput.trimmed()));
    }

    // versionCode 核对（安装成功 ≠ 版本正确）。
    const auto dumpsysResult = adb.run(
        QStringLiteral("shell dumpsys package %1").arg(profile.packageName), 60000, serial);
    if (!adbVersionCodeMatches(combinedOutput(dumpsysResult), profile.versionCode)) {
        return fail(error, QStringLiteral("管理器版本核对失败，请查看平板。"));
    }

    if (ctx.result) ctx.result->managerInstalled = true;
    adb.run(QStringLiteral("shell monkey -p %1 -c android.intent.category.LAUNCHER 1")
                .arg(profile.packageName),
            60000, serial);
    setProgress(ctx, 100);
    logLine(ctx, QStringLiteral("%1 管理器已安装并打开。请在平板首页确认 root 状态。")
                     .arg(profile.label));
    return true;
}

bool installManagerApk(RootContext& ctx, QString* error)
{
    return installManagerApkForSlot(ctx, QString(), QString(), error);
}

// ── misc 启动标记（av.a 的 Android 变体）────────────────────────────────────

bool clearAndroidBootFlags(RootContext& ctx, const swt::edl::PartitionInfo& miscPartition,
                           QString* error)
{
    if (!ctx.session) {
        return fail(error, QStringLiteral("misc 分区无效，未请求启动 Recovery。"));
    }
    if (miscPartition.name != QStringLiteral("misc") || miscPartition.lun != 0
        || miscPartition.sectorCount() < 1) {
        return fail(error, QStringLiteral("misc 分区无效，未请求启动 Recovery。"));
    }

    const QStringList workFiles = { QStringLiteral("recovery_misc_before.bin"),
                                    QStringLiteral("recovery_misc_request.bin"),
                                    QStringLiteral("recovery_misc_readback.bin") };
    for (const QString& name : workFiles) {
        if (QFileInfo::exists(QDir(ctx.stageDir).filePath(name))) {
            return fail(error, QStringLiteral("Recovery 工作文件已存在，停止以避免使用旧回读。"));
        }
    }

    QByteArray before;
    QString ioError;
    if (!ctx.session->readRegion(miscPartition.firstLba, 1, miscPartition.lun, &before, &ioError)) {
        return fail(error, ioError.isEmpty() ? QStringLiteral("读取 misc 启动标记失败。") : ioError);
    }
    if (before.size() != static_cast<qsizetype>(kGptSectorBytes)) {
        return fail(error, QStringLiteral("Recovery 启动标记读取长度不符，未请求重启。"));
    }
    writeArtifact(ctx.stageDir, QStringLiteral("recovery_misc_before.bin"), before, ctx);

    // Android 变体：清 [0,32) 与 [64,832)，其余字段（含 A/B 元数据）原样保留。
    QByteArray request = before;
    std::fill(request.begin(), request.begin() + 32, '\0');
    std::fill(request.begin() + 64, request.begin() + 832, '\0');
    writeArtifact(ctx.stageDir, QStringLiteral("recovery_misc_request.bin"), request, ctx);

    if (!ctx.session->writeRegionVerified(miscPartition.firstLba, request, miscPartition.lun,
                                          &ioError, QStringLiteral("recovery_misc"))) {
        return fail(error, ioError.isEmpty()
                               ? QStringLiteral("Recovery 启动标记回读不一致，保持当前状态，未发送重启命令。")
                               : QStringLiteral("Recovery 启动标记回读不一致，保持当前状态，未发送"
                                                "重启命令。（%1）")
                                     .arg(ioError));
    }

    QByteArray readback;
    if (!ctx.session->readRegion(miscPartition.firstLba, 1, miscPartition.lun, &readback,
                                 &ioError)) {
        return fail(error, ioError.isEmpty() ? QStringLiteral("回读 misc 启动标记失败。") : ioError);
    }
    writeArtifact(ctx.stageDir, QStringLiteral("recovery_misc_readback.bin"), readback, ctx);
    if (readback != request) {
        return fail(error, QStringLiteral("Recovery 启动标记回读不一致，保持当前状态，未发送重启命令。"));
    }

    setStatus(ctx, QStringLiteral("Android 启动标记完整回读一致；保留 misc 其他字段和 A/B 元数据，"
                                  "未设置清除数据参数。"));
    return true;
}

// ── 重启并等待 ──────────────────────────────────────────────────────────────

bool rebootToAndroidAndWait(RootContext& ctx, QString* error)
{
    if (!ctx.session) {
        return fail(error, QStringLiteral("9008 会话缺失，无法请求重启。"));
    }
    if (!ctx.session->rebootToSystem(error)) return false;
    if (ctx.result) ctx.result->systemRequested = true;
    logLine(ctx, QStringLiteral("已请求重启进入 Android 系统。"));
    return waitForAndroidBoot(ctx, kAndroidBootTimeoutMs, error);
}

bool rebootAndWaitAndroid(RootContext& ctx, QString* error)
{
    return rebootToAndroidAndWait(ctx, error);
}

} // namespace kc::root
