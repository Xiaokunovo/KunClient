// 无界面 Root 引擎里的 PlatformToolsManager 精简实现
//
// 原实现（kc/tools/PlatformToolsManager.cpp）带云端下载 / 缓存管理 / 网络状态机，
// 对 headless CLI 是多余的依赖。这里只实现 Root 流程实际用到的几个方法：
//   - 从 exe 旁 y700root/platform-tools 找 adb（或环境变量 KC_ADB）
//   - 同步执行 adb 命令并合并 stdout/stderr
// 逻辑保持与原实现一致：ADB 路径找不到时返回空，由上层如实报错。
#include "kc/tools/PlatformToolsManager.h"

#include <QCoreApplication>
#include <QDir>
#include <QFileInfo>
#include <QProcess>
#include <QProcessEnvironment>
#include <QStandardPaths>

namespace kc {

PlatformToolsManager::PlatformToolsManager(const std::function<void(const QString&)>& log)
    : m_log(log)
{
    const QString envAdb = QProcessEnvironment::systemEnvironment().value(QStringLiteral("KC_ADB"));
    if (!envAdb.isEmpty()) {
        m_toolsDirectory = QFileInfo(envAdb).absolutePath();
    } else {
        m_toolsDirectory = QDir(QCoreApplication::applicationDirPath())
                               .filePath(QStringLiteral("y700root/platform-tools"));
    }
}

void PlatformToolsManager::log(const QString& message) const
{
    if (m_log) m_log(message);
}

void PlatformToolsManager::ensureToolsDirectory()
{
    QDir().mkpath(m_toolsDirectory);
}

QString PlatformToolsManager::adbPath() const
{
    const QString envAdb = QProcessEnvironment::systemEnvironment().value(QStringLiteral("KC_ADB"));
    if (!envAdb.isEmpty()) return envAdb;
    return QDir(m_toolsDirectory).filePath(QStringLiteral("adb.exe"));
}

QString PlatformToolsManager::fastbootPath() const
{
    return QDir(m_toolsDirectory).filePath(QStringLiteral("fastboot.exe"));
}

bool PlatformToolsManager::ensureToolsExist(const ProgressFn& onProgress)
{
    Q_UNUSED(onProgress);
    const bool ok = QFileInfo::exists(adbPath());
    if (!ok) log(QStringLiteral("未找到 adb：%1").arg(adbPath()));
    return ok;
}

PlatformToolsManager::ExecResult PlatformToolsManager::executeAdb(
    const QString& arguments, int timeoutMs, const QString& deviceSerial)
{
    ExecResult result;
    const QString adb = adbPath();
    if (!QFileInfo::exists(adb)) {
        result.error = QStringLiteral("未找到 adb：%1").arg(adb);
        return result;
    }
    QStringList cmd;
    if (!deviceSerial.isEmpty()) cmd << QStringLiteral("-s") << deviceSerial;
    cmd += QProcess::splitCommand(arguments);

    QProcess process;
    process.setProgram(adb);
    process.setArguments(cmd);
    process.start();
    if (!process.waitForStarted(5000)) {
        result.error = QStringLiteral("无法启动 adb：%1").arg(adb);
        return result;
    }
    const bool finished = timeoutMs > 0 ? process.waitForFinished(timeoutMs)
                                        : process.waitForFinished(-1);
    if (!finished) process.kill();
    result.output = QString::fromLocal8Bit(process.readAllStandardOutput());
    result.error = QString::fromLocal8Bit(process.readAllStandardError());
    result.success = finished && process.exitCode() == 0;
    return result;
}

} // namespace kc
