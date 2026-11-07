#include "kc/y700/NdmEngine.h"

#include "kc/y700/NdmProtocol.h"
#include "kc/security/Digest.h"

#include <QByteArray>
#include <QCoreApplication>
#include <QDir>
#include <QElapsedTimer>
#include <QEventLoop>
#include <QFileInfo>
#include <QHostAddress>
#include <QLibrary>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QNetworkRequest>
#include <QScopeGuard>
#include <QSettings>
#include <QStorageInfo>
#include <QTcpSocket>
#include <QThread>
#include <QTimer>
#include <QUrl>

#ifdef Q_OS_WIN
#  define WIN32_LEAN_AND_MEAN
   // 顺序有讲究：winsock2.h 必须早于 windows.h；iphlpapi.h 的 TCP 表结构依赖 winsock2。
#  include <winsock2.h>
#  include <windows.h>
#  include <iphlpapi.h>
#else
#  error "kc::y700::NdmEngine 只实现了 Windows 后端（本工程只出 Windows 产物）"
#endif

#include <utility>
#include <vector>

namespace kc::y700 {
namespace {

// ── 常量（Y700Remote cold v3.2.3：A\aP.cs / A\aQ.cs / A\aO.cs）───────────────
constexpr int kNdmPort = 10007;
constexpr int kSocketTimeoutMs = 5000;
constexpr int kStartTimeoutMs = 15000;
constexpr int kTaskCreateTimeoutMs = 45000;
constexpr int kEmptyTaskTimeoutMs = 45000;
constexpr int kErrorGraceMs = 5000;
constexpr int kPollIntervalMs = 1000;
constexpr int kHandshakeMaxFrames = 8;
constexpr int kHandshakeMaxBytes = 8192;
constexpr int kCloudTimeoutMs = 20000;
// 源站预检的重试间隔：这些第三方源站会间歇性 500，隔几秒重试通常就恢复了。
constexpr int kProbeRetryDelayMs = 2500;
constexpr qint64 kDiskReserveBytes = 1024LL * 1024 * 1024;   // 1 GiB
constexpr char kExpectedNdmSha256[] =
    "f19d3dda1904e95c81e5f319056757066844f082be8840d1b721afd1429c8dd2";
constexpr char kCloudHost[] = "47.107.164.148";

bool fail(QString* error, const QString& message)
{
    if (error) *error = message;
    return false;
}

const QString& cancelMessage()
{
    static const QString message =
        QStringLiteral("助手已停止等待，NDM 会继续下载。暂停/续传请在 NDM 窗口中操作。");
    return message;
}

const QString& portOccupiedMessage()
{
    static const QString message = QStringLiteral(
        "10007 端口由其他程序或不同 NDM 版本占用。请关闭后再试；没有发送下载链接。");
    return message;
}

bool isCancelled(std::atomic_bool* cancelled)
{
    return cancelled != nullptr && cancelled->load();
}

/// 可被取消打断的轮询等待（每次 200ms 检查原子取消位）。
bool sleepInterruptible(int milliseconds, std::atomic_bool* cancelled)
{
    constexpr int kStepMs = 200;
    int slept = 0;
    while (slept < milliseconds) {
        if (isCancelled(cancelled)) return false;
        QThread::msleep(static_cast<unsigned long>(kStepMs));
        slept += kStepMs;
    }
    return !isCancelled(cancelled);
}

QString sha256OfFile(const QString& path)
{
    return kc::crypto::hashFile(path, kc::crypto::HashAlgo::Sha256, nullptr);
}

// ─────────────────────────────────────────────────────────────────────────────
//  NDM 任务库（%APPDATA%\NeatDM\NeatDB.db，只读；winsqlite3.dll 运行时加载）
//  记录字段对应 A\aO.cs 的 aO 模型：
//    id, url, filename, status, folderpath, temppath, filesize, errortext
// ─────────────────────────────────────────────────────────────────────────────
struct NdmTask {
    qint64 id = 0;
    QString url;
    QString filename;
    QString status;
    QString folderPath;
    QString tempPath;
    qint64 length = 0;
    QString errorText;
};

enum class QueryResult {
    Found,
    NotFound,
    Error,
};

struct SqliteApi {
    using OpenV2 = int (*)(const char* filename, void** database, int flags, const char* vfs);
    using Close = int (*)(void* database);
    using PrepareV2 = int (*)(void* database, const char* sql, int length, void** statement,
                              const char** tail);
    using BindText = int (*)(void* statement, int index, const char* text, int length,
                             void* destructor);
    using Step = int (*)(void* statement);
    using Finalize = int (*)(void* statement);
    using ColumnText = const unsigned char* (*)(void* statement, int column);
    using ColumnBytes = int (*)(void* statement, int column);
    using ColumnInt64 = long long (*)(void* statement, int column);

    QLibrary library{ QStringLiteral("winsqlite3.dll") };
    OpenV2 open = nullptr;
    Close close = nullptr;
    PrepareV2 prepare = nullptr;
    BindText bind = nullptr;
    Step step = nullptr;
    Finalize finalize = nullptr;
    ColumnText columnText = nullptr;
    ColumnBytes columnBytes = nullptr;
    ColumnInt64 columnInt64 = nullptr;

    SqliteApi()
    {
        if (!library.load()) return;
        open = reinterpret_cast<OpenV2>(library.resolve("sqlite3_open_v2"));
        close = reinterpret_cast<Close>(library.resolve("sqlite3_close"));
        prepare = reinterpret_cast<PrepareV2>(library.resolve("sqlite3_prepare_v2"));
        bind = reinterpret_cast<BindText>(library.resolve("sqlite3_bind_text"));
        step = reinterpret_cast<Step>(library.resolve("sqlite3_step"));
        finalize = reinterpret_cast<Finalize>(library.resolve("sqlite3_finalize"));
        columnText = reinterpret_cast<ColumnText>(library.resolve("sqlite3_column_text"));
        columnBytes = reinterpret_cast<ColumnBytes>(library.resolve("sqlite3_column_bytes"));
        columnInt64 = reinterpret_cast<ColumnInt64>(library.resolve("sqlite3_column_int64"));
    }

    [[nodiscard]] bool valid() const
    {
        return open != nullptr && close != nullptr && prepare != nullptr && bind != nullptr
               && step != nullptr && finalize != nullptr && columnText != nullptr
               && columnBytes != nullptr && columnInt64 != nullptr;
    }
};

const SqliteApi& sqliteApi()
{
    static const SqliteApi api;
    return api;
}

QString sqliteColumnText(const SqliteApi& api, void* statement, int column)
{
    const unsigned char* text = api.columnText(statement, column);
    const int bytes = api.columnBytes(statement, column);
    if (text == nullptr || bytes <= 0) return {};
    return QString::fromUtf8(reinterpret_cast<const char*>(text), bytes);
}

/// 只读查询「某 URL 最新一条 NDM 任务」；NotFound 表示数据库里还没有该链接的任务。
QueryResult queryNdmTask(const QString& url, NdmTask* task, QString* error)
{
    if (task) *task = NdmTask{};
    if (error) error->clear();
    if (!task) {
        fail(error, QStringLiteral("NDM 任务输出为空。"));
        return QueryResult::Error;
    }

    const SqliteApi& api = sqliteApi();
    if (!api.valid()) {
        fail(error, QStringLiteral("NDM 任务数据库接口不可用（winsqlite3.dll 加载失败）。"));
        return QueryResult::Error;
    }

    const QString databasePath = NdmEngine::ndmConfigDir() + QStringLiteral("/NeatDB.db");
    if (!QFileInfo::exists(databasePath)) return QueryResult::NotFound;

    const QByteArray databaseUtf8 = databasePath.toUtf8();   // 已含结尾 NUL
    void* database = nullptr;
    // 0x1 = SQLITE_OPEN_READONLY：NDM 自己写库，我们绝不动它的文件。
    if (api.open(databaseUtf8.constData(), &database, 0x1, nullptr) != 0 || database == nullptr) {
        if (database != nullptr) api.close(database);
        fail(error, QStringLiteral("无法只读打开 NDM 任务数据库。"));
        return QueryResult::Error;
    }
    [[maybe_unused]] const auto closeDatabase =
        qScopeGuard([&api, database]() { api.close(database); });

    const QByteArray statementSql = QByteArrayLiteral(
        "SELECT id,url,filename,status,folderpath,temppath,filesize,errortext "
        "FROM downloads WHERE url=? ORDER BY id DESC LIMIT 1");
    void* statement = nullptr;
    if (api.prepare(database, statementSql.constData(), -1, &statement, nullptr) != 0
        || statement == nullptr) {
        fail(error, QStringLiteral("NDM 任务查询准备失败。"));
        return QueryResult::Error;
    }
    [[maybe_unused]] const auto finalizeStatement =
        qScopeGuard([&api, statement]() { api.finalize(statement); });

    const QByteArray urlUtf8 = url.toUtf8();   // 已含结尾 NUL
    if (api.bind(statement, 1, urlUtf8.constData(), -1, nullptr) != 0) {
        fail(error, QStringLiteral("NDM 任务查询绑定链接失败。"));
        return QueryResult::Error;
    }

    const int stepResult = api.step(statement);
    if (stepResult == 101) return QueryResult::NotFound;   // SQLITE_DONE
    if (stepResult != 100) {                               // 100 = SQLITE_ROW
        fail(error, QStringLiteral("NDM 任务状态暂时无法读取（%1）。").arg(stepResult));
        return QueryResult::Error;
    }

    task->id = api.columnInt64(statement, 0);
    task->url = sqliteColumnText(api, statement, 1);
    task->filename = sqliteColumnText(api, statement, 2);
    task->status = sqliteColumnText(api, statement, 3);
    task->folderPath = sqliteColumnText(api, statement, 4);
    task->tempPath = sqliteColumnText(api, statement, 5);
    task->length = api.columnInt64(statement, 6);
    task->errorText = sqliteColumnText(api, statement, 7);
    return QueryResult::Found;
}

// ─────────────────────────────────────────────────────────────────────────────
//  10007 端口 / 进程映像 / 启动 NDM / 窗口查找（Win32）
// ─────────────────────────────────────────────────────────────────────────────
DWORD listeningPidForPort(quint16 port)
{
    DWORD size = 0;
    if (::GetExtendedTcpTable(nullptr, &size, FALSE, AF_INET, TCP_TABLE_OWNER_PID_LISTENER, 0)
        != ERROR_INSUFFICIENT_BUFFER) {
        return 0;
    }
    std::vector<char> buffer(size, '\0');
    auto* table = reinterpret_cast<PMIB_TCPTABLE_OWNER_PID>(buffer.data());
    if (::GetExtendedTcpTable(table, &size, FALSE, AF_INET, TCP_TABLE_OWNER_PID_LISTENER, 0)
        != NO_ERROR) {
        return 0;
    }
    for (DWORD index = 0; index < table->dwNumEntries; ++index) {
        const MIB_TCPROW_OWNER_PID& row = table->table[index];
        const quint16 localPort = ntohs(static_cast<quint16>(row.dwLocalPort));
        if (localPort != port) continue;
        // 只认本机回环 / 通配监听（aP.cs：0x0100007F 或 0）。
        if (row.dwLocalAddr == htonl(INADDR_LOOPBACK) || row.dwLocalAddr == 0) {
            return row.dwOwningPid;
        }
    }
    return 0;
}

QString processImagePath(DWORD pid)
{
    if (pid == 0) return {};
    HANDLE handle = ::OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
    if (handle == nullptr) return {};
    wchar_t path[MAX_PATH] = {};
    DWORD length = static_cast<DWORD>(MAX_PATH);
    const bool ok = ::QueryFullProcessImageNameW(handle, 0, path, &length) != 0;
    ::CloseHandle(handle);
    if (!ok || length == 0) return {};
    return QString::fromWCharArray(path, static_cast<int>(length));
}

bool launchNdmProcess(const QString& executablePath, QString* error)
{
    const QString workingDirectory = QFileInfo(executablePath).absolutePath();
    std::wstring applicationName = executablePath.toStdWString();
    QString commandLine = QStringLiteral("\"%1\" -autostart").arg(QDir::toNativeSeparators(executablePath));
    std::wstring command = commandLine.toStdWString();
    std::wstring workingDir = workingDirectory.toStdWString();

    STARTUPINFOW startupInfo{};
    startupInfo.cb = sizeof(startupInfo);
    startupInfo.dwFlags = STARTF_USESHOWWINDOW;
    startupInfo.wShowWindow = SW_HIDE;
    PROCESS_INFORMATION processInfo{};
    const BOOL created = ::CreateProcessW(applicationName.c_str(), command.data(), nullptr, nullptr,
                                          FALSE, CREATE_NO_WINDOW, nullptr, workingDir.c_str(),
                                          &startupInfo, &processInfo);
    if (!created) {
        return fail(error, QStringLiteral("内置 NDM 启动失败（错误码 %1）。").arg(::GetLastError()));
    }
    ::CloseHandle(processInfo.hThread);
    ::CloseHandle(processInfo.hProcess);
    return true;
}

struct WindowSearch {
    HWND handle = nullptr;
};

BOOL CALLBACK findNdmWindowProc(HWND window, LPARAM parameter)
{
    auto* search = reinterpret_cast<WindowSearch*>(parameter);
    if (search == nullptr) return FALSE;
    wchar_t title[512] = {};
    const int length = ::GetWindowTextW(window, title, 512);
    if (length > 0) {
        const QString text = QString::fromWCharArray(title, length);
        if (text.startsWith(QStringLiteral("Neat Download Manager 1.4"))) {
            search->handle = window;
            return FALSE;   // 找到即停止枚举
        }
    }
    return TRUE;
}

// ─────────────────────────────────────────────────────────────────────────────
//  注册表 / 磁盘 / 云盘兜底
// ─────────────────────────────────────────────────────────────────────────────
QString trailingBackslash(const QString& path)
{
    QString native = QDir::toNativeSeparators(path);
    if (!native.endsWith(QLatin1Char('\\'))) native.append(QLatin1Char('\\'));
    return native;
}

bool configureNdm(QString* error, const QString& destDir,
                  const std::function<void(const QString&)>& log)
{
    QSettings settings(QStringLiteral("HKEY_CURRENT_USER\\Software\\NeatDM"),
                       QSettings::NativeFormat);
    if (settings.status() != QSettings::NoError) {
        return fail(error, QStringLiteral("无法打开 NDM 注册表设置。"));
    }
    // 🔴 连接数是客户端唯一能调的下载杠杆。这些 Y700 固件源站的行为并不一致：
    //    联通 CDN（zsk-cdn.lenovows.com）与云盘直链（47.107.164.148:5244）实测
    //    单连接就能跑到几十 MB/s，而经 zy.ansng.cn 跳转的天翼云 OBS 会带
    //    x-obs-traffic-limit=409600（单连接 400 KB/s）；且同一台源站时快时慢、
    //    偶发 500，属于源站不稳定而非带宽不足。
    //    原工具装机时可能留下 1/4/8 这类小值，若只在「键不存在」时才写 32，
    //    老机器会一直用小并发下载。这里做「只升不降」：低于 32 抬到 32，
    //    高于 32 保留用户自己的设定。
    const int kMinNdmConnections = 32;
    bool needsWrite = true;
    if (settings.contains(QStringLiteral("MaxConnections"))) {
        const int current = settings.value(QStringLiteral("MaxConnections")).toInt();
        needsWrite = current < kMinNdmConnections;
        if (!needsWrite && log) {
            log(QStringLiteral("NDM 连接数：%1（沿用既有设置）。").arg(current));
        }
    }
    if (needsWrite) {
        settings.setValue(QStringLiteral("MaxConnections"), kMinNdmConnections);
        if (log) log(QStringLiteral("NDM 连接数：%1（并发下载，源站单连接限速）。").arg(kMinNdmConnections));
    }
    if (!destDir.trimmed().isEmpty()) {
        const QString directory = QDir::cleanPath(QFileInfo(destDir.trimmed()).absoluteFilePath());
        const QString tempDirectory = directory + QStringLiteral("/ndm_temp");
        if (!QDir().mkpath(directory) || !QDir().mkpath(tempDirectory)) {
            return fail(error, QStringLiteral("无法创建 NDM 下载目录：%1。").arg(directory));
        }
        settings.setValue(QStringLiteral("DownloadDirectory"), trailingBackslash(directory));
        settings.setValue(QStringLiteral("TempDirectory"), trailingBackslash(tempDirectory));
        settings.sync();
        if (log) {
            log(QStringLiteral("NDM 保存目录：%1；临时文件：ndm_temp。")
                    .arg(QDir::toNativeSeparators(directory)));
        }
    } else {
        settings.sync();
    }
    if (settings.status() != QSettings::NoError) {
        return fail(error, QStringLiteral("无法写入 NDM 注册表设置。"));
    }
    return true;
}

/// 目录所在磁盘（目录不存在时向上找第一个已存在祖先）。
QStorageInfo storageForPath(const QString& path)
{
    QString probe = QFileInfo(path).absoluteFilePath();
    while (!probe.isEmpty() && !QFileInfo::exists(probe)) {
        const QString parent = QFileInfo(probe).absolutePath();
        if (parent == probe) break;
        probe = parent;
    }
    return QStorageInfo(probe);
}

bool checkDiskSpace(qint64 length, const QString& downloadDir, const QString& tempDir,
                    QString* error)
{
    const qint64 required = (length > 0 ? length : 0) + kDiskReserveBytes;
    const QStringList directories{ downloadDir, tempDir };
    QStringList checkedRoots;
    for (const QString& directory : directories) {
        if (directory.trimmed().isEmpty()) continue;
        const QStorageInfo storage = storageForPath(directory);
        if (!storage.isValid() || !storage.isReady()) continue;   // 探测不到就别误伤用户
        const QString root = storage.rootPath();
        if (checkedRoots.contains(root, Qt::CaseInsensitive)) continue;
        checkedRoots.append(root);
        if (storage.bytesAvailable() < required) {
            return fail(error,
                        QStringLiteral("NDM 的下载 / 临时目录所在盘空间不足，"
                                       "请在内置 NDM 设置里改到空间充足的磁盘。至少需 %1 GiB。")
                            .arg(QString::number(static_cast<double>(required) / (1024.0 * 1024.0 * 1024.0),
                                                 'f', 1)));
        }
    }
    return true;
}

bool isCloudUrl(const QString& url)
{
    const QUrl parsed(url);
    return parsed.host().compare(QString::fromLatin1(kCloudHost), Qt::CaseInsensitive) == 0;
}

qint64 totalFromContentRange(const QByteArray& value)
{
    const int slash = value.lastIndexOf('/');
    if (slash < 0) return -1;
    bool ok = false;
    const qint64 total = value.mid(slash + 1).trimmed().toLongLong(&ok);
    return ok && total >= 0 ? total : -1;
}

enum class CloudResult {
    Resolved,
    Failed,
    Cancelled,
};

/// 云盘链接兜底：GET + Range: bytes=0-5 跟随重定向，取最终 URL。
/// 与 aQ.cs 的 A(P_0,P_1,P_2) 对齐：校验返回内容是 7z/zip、总大小与目录一致。
CloudResult resolveCloudUrl(const QString& url, qint64 expectedLength,
                            std::atomic_bool* cancelled,
                            const std::function<void(const QString&)>& log,
                            QString* resolved, QString* detail)
{
    if (resolved) resolved->clear();
    if (detail) detail->clear();

    QNetworkAccessManager manager;
    QNetworkRequest request{ QUrl(url) };
    request.setRawHeader(QByteArrayLiteral("Range"), QByteArrayLiteral("bytes=0-5"));
    request.setRawHeader(QByteArrayLiteral("User-Agent"), QByteArrayLiteral("Mozilla/5.0"));
    request.setAttribute(QNetworkRequest::RedirectPolicyAttribute,
                         QNetworkRequest::NoLessSafeRedirectPolicy);

    QNetworkReply* reply = manager.get(request);
    QEventLoop loop;
    QTimer timeout;
    timeout.setSingleShot(true);
    QTimer cancelPoll;
    cancelPoll.setInterval(200);
    QByteArray head;
    qint64 totalLength = -1;
    int statusCode = 0;
    bool headParsed = false;
    bool abortRequested = false;
    bool timedOut = false;

    const auto readHeadersOnce = [&]() {
        if (headParsed) return;
        headParsed = true;
        statusCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (statusCode == 206) {
            totalLength = totalFromContentRange(reply->rawHeader(QByteArrayLiteral("Content-Range")));
        }
        if (totalLength < 0) {
            totalLength = reply->header(QNetworkRequest::ContentLengthHeader).toLongLong();
        }
    };

    QObject::connect(reply, &QNetworkReply::readyRead, &loop, [&]() {
        readHeadersOnce();
        if (head.size() < 6) head.append(reply->read(6 - head.size()));
        if (head.size() >= 6) {
            abortRequested = true;
            reply->abort();   // 只取前 6 字节，避免把 10 GiB 包整份拖下来
        }
    });
    QObject::connect(reply, &QNetworkReply::finished, &loop, &QEventLoop::quit);
    QObject::connect(&timeout, &QTimer::timeout, &loop, [&]() {
        timedOut = true;
        loop.quit();
    });
    QObject::connect(&cancelPoll, &QTimer::timeout, &loop, [&]() {
        if (isCancelled(cancelled)) {
            abortRequested = true;
            reply->abort();
            loop.quit();
        }
    });
    timeout.start(kCloudTimeoutMs);
    cancelPoll.start();
    if (!reply->isFinished()) loop.exec();
    cancelPoll.stop();
    timeout.stop();

    if (!headParsed) readHeadersOnce();
    const bool finished = reply->isFinished();
    const QNetworkReply::NetworkError networkError = reply->error();
    const QString networkDetail = reply->errorString();
    const QUrl finalUrl = reply->url();
    if (!finished) reply->abort();
    // reply 是 manager 的子对象，随 manager 析构回收（不需要手写 delete）。

    if (isCancelled(cancelled)) return CloudResult::Cancelled;
    if (timedOut) {
        if (detail) *detail = QStringLiteral("云盘地址探测超时。");
        return CloudResult::Failed;
    }
    if (!finished) {
        if (detail) *detail = QStringLiteral("云盘地址探测中断。");
        return CloudResult::Failed;
    }
    const bool abortedByUs = abortRequested
                             || networkError == QNetworkReply::OperationCanceledError;
    if (networkError != QNetworkReply::NoError && !abortedByUs) {
        if (detail) *detail = QStringLiteral("云盘地址探测失败：%1").arg(networkDetail);
        return CloudResult::Failed;
    }

    // aQ.cs：7z 头 6 字节 "7z\xBC\xAF\x27\x1C"，或 ZIP 头 "PK\x03\x04"。
    const QByteArray sevenZipMagic = QByteArray::fromHex("377abcaf271c");
    const QByteArray zipMagic = QByteArray::fromHex("504b0304");
    if (!head.startsWith(sevenZipMagic) && !head.startsWith(zipMagic)) {
        if (detail) *detail = QStringLiteral("下载地址返回的内容不是压缩包。");
        return CloudResult::Failed;
    }
    if (totalLength < 6) {
        if (detail) *detail = QStringLiteral("下载地址没有返回完整文件大小。");
        return CloudResult::Failed;
    }
    if (expectedLength > 0 && totalLength != expectedLength) {
        if (detail) *detail = QStringLiteral("下载源文件大小发生变化，请核对下载版本。");
        return CloudResult::Failed;
    }

    const QString finalAddress = QString::fromLatin1(finalUrl.toEncoded());
    QString urlError;
    if (finalAddress.isEmpty() || !ndm::validateDownloadUrl(finalAddress, &urlError)) {
        if (detail) *detail = QStringLiteral("云盘返回的下载地址无效：%1").arg(urlError);
        return CloudResult::Failed;
    }
    if (resolved) *resolved = finalAddress;
    if (log) log(QStringLiteral("云盘链接探测通过（%1）。").arg(finalAddress));
    return CloudResult::Resolved;
}

// ─────────────────────────────────────────────────────────────────────────────
//  源站预检（提交给 NDM 之前跑一次）
//
//  Y700 的固件全在第三方源站上，实测这些源站**会抽风**：同一台机器几分钟前
//  还 60 MB/s，过一会儿就 500；个别条目直接 404。NDM 拿到死链后不会立刻报错，
//  而是静默重试到超时，用户看到的就是「进度条不动 = 特别慢」。
//  所以这里在提交前先做一次 Range: bytes=0-5 预检，把「死链 / 非压缩包 /
//  大小不符」三类问题在几秒内变成一条明确的错误，而不是让用户干等。
//
//  注意：预检**不做速度判定**。源站时快时慢是网络常态，凭一次探测就拦下
//  用户的下载反而误伤；预检只回答「这个链接现在还能不能用」。
// ─────────────────────────────────────────────────────────────────────────────
enum class ProbeResult {
    Ok,
    Unreachable,   ///< 网络层失败 / 超时 / HTTP 错误码
    NotArchive,    ///< 返回内容不是 7z / zip
    LengthMismatch ///< 源站文件大小与清单声明不一致
};

ProbeResult probeSourceUrl(const QString& url, qint64 expectedLength,
                           std::atomic_bool* cancelled,
                           const std::function<void(const QString&)>& log, QString* detail)
{
    if (detail) detail->clear();

    QNetworkAccessManager manager;
    QNetworkRequest request{ QUrl(url) };
    request.setRawHeader(QByteArrayLiteral("Range"), QByteArrayLiteral("bytes=0-5"));
    request.setRawHeader(QByteArrayLiteral("User-Agent"), QByteArrayLiteral("Mozilla/5.0"));
    request.setAttribute(QNetworkRequest::RedirectPolicyAttribute,
                         QNetworkRequest::NoLessSafeRedirectPolicy);
    request.setAttribute(QNetworkRequest::Http2AllowedAttribute, false);

    QNetworkReply* reply = manager.get(request);
    QEventLoop loop;
    QTimer timeout;
    timeout.setSingleShot(true);
    QTimer cancelPoll;
    cancelPoll.setInterval(200);
    QByteArray head;
    qint64 totalLength = -1;
    int statusCode = 0;
    bool headParsed = false;
    bool abortRequested = false;
    bool timedOut = false;

    const auto readHeadersOnce = [&]() {
        if (headParsed) return;
        headParsed = true;
        statusCode = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        if (statusCode == 206) {
            totalLength = totalFromContentRange(reply->rawHeader(QByteArrayLiteral("Content-Range")));
        }
        if (totalLength < 0) {
            totalLength = reply->header(QNetworkRequest::ContentLengthHeader).toLongLong();
        }
    };

    QObject::connect(reply, &QNetworkReply::readyRead, &loop, [&]() {
        readHeadersOnce();
        if (head.size() < 6) head.append(reply->read(6 - head.size()));
        if (head.size() >= 6) {
            abortRequested = true;
            reply->abort();   // 只取前 6 字节，绝不把 10 GiB 包整份拖下来
        }
    });
    QObject::connect(reply, &QNetworkReply::finished, &loop, &QEventLoop::quit);
    QObject::connect(&timeout, &QTimer::timeout, &loop, [&]() {
        timedOut = true;
        loop.quit();
    });
    QObject::connect(&cancelPoll, &QTimer::timeout, &loop, [&]() {
        if (isCancelled(cancelled)) {
            abortRequested = true;
            reply->abort();
            loop.quit();
        }
    });

    timeout.start(kCloudTimeoutMs);
    cancelPoll.start();
    if (!reply->isFinished()) loop.exec();
    cancelPoll.stop();
    timeout.stop();

    if (!headParsed) readHeadersOnce();
    const bool finished = reply->isFinished();
    const QNetworkReply::NetworkError networkError = reply->error();
    const QString networkDetail = reply->errorString();
    if (!finished) reply->abort();

    if (isCancelled(cancelled)) {
        if (detail) *detail = QStringLiteral("已取消。");
        return ProbeResult::Unreachable;
    }
    if (timedOut) {
        if (detail) *detail = QStringLiteral("源站响应超时（%1 秒内没有返回）。")
                                  .arg(kCloudTimeoutMs / 1000);
        return ProbeResult::Unreachable;
    }
    if (!finished) {
        if (detail) *detail = QStringLiteral("源站探测中断：%1").arg(networkDetail);
        return ProbeResult::Unreachable;
    }

    const bool abortedByUs = abortRequested
                             || networkError == QNetworkReply::OperationCanceledError;
    if (networkError != QNetworkReply::NoError && !abortedByUs) {
        if (detail) {
            *detail = statusCode >= 400
                          ? QStringLiteral("源站返回 HTTP %1。").arg(statusCode)
                          : QStringLiteral("源站无法访问：%1").arg(networkDetail);
        }
        return ProbeResult::Unreachable;
    }
    // 明确的服务端错误码：409/410/404 这类即便 Qt 没判成错误也要拦下。
    if (statusCode >= 400) {
        if (detail) *detail = QStringLiteral("源站返回 HTTP %1（资源可能已下架）。").arg(statusCode);
        return ProbeResult::Unreachable;
    }

    // 7z 头 6 字节 "7z\xBC\xAF\x27\x1C"，或 ZIP 头 "PK\x03\x04"。
    const QByteArray sevenZipMagic = QByteArray::fromHex("377abcaf271c");
    const QByteArray zipMagic = QByteArray::fromHex("504b0304");
    if (!head.startsWith(sevenZipMagic) && !head.startsWith(zipMagic)) {
        if (detail) {
            *detail = QStringLiteral("源站返回的不是压缩包（可能被劫持或已失效）。");
        }
        return ProbeResult::NotArchive;
    }
    if (expectedLength > 0 && totalLength > 0 && totalLength != expectedLength) {
        if (detail) {
            *detail = QStringLiteral("源站文件大小（%1）与清单声明（%2）不一致，可能已换版。")
                          .arg(totalLength)
                          .arg(expectedLength);
        }
        return ProbeResult::LengthMismatch;
    }

    if (log) {
        log(totalLength > 0
                ? QStringLiteral("源站预检通过（源站声明 %1 字节）。").arg(totalLength)
                : QStringLiteral("源站预检通过。"));
    }
    return ProbeResult::Ok;
}

// ─────────────────────────────────────────────────────────────────────────────
//  WebSocket：提交下载链接（同步 QTcpSocket）
// ─────────────────────────────────────────────────────────────────────────────
bool readNextFrame(QTcpSocket& socket, QByteArray* buffer, int timeoutMs, QByteArray* frame,
                   QString* error)
{
    QElapsedTimer timer;
    timer.start();
    while (true) {
        int consumed = 0;
        QByteArray payload;
        bool isText = false;
        QString decodeError;
        if (ndm::decodeFrame(*buffer, &consumed, &payload, &isText, &decodeError)) {
            *frame = buffer->left(consumed);
            buffer->remove(0, consumed);
            return true;
        }
        if (!decodeError.contains(QStringLiteral("不完整"))) {
            if (error) *error = decodeError;
            return false;
        }
        const int remaining = timeoutMs - static_cast<int>(timer.elapsed());
        if (remaining <= 0) {
            return fail(error, QStringLiteral("NDM 接口消息等待超时。"));
        }
        if (!socket.waitForReadyRead(remaining)) {
            return fail(error, QStringLiteral("NDM 接口已断开。"));
        }
        buffer->append(socket.readAll());
    }
}

/// 握手 + 等 WinVersion1410 + 提交 URL（对齐 aP.cs；提交后不要求 ACK，断开即可）。
bool submitDownloadUrl(const QString& url, qint64 length,
                       const std::function<void(const QString&)>& log, QString* error)
{
    QTcpSocket socket;
    socket.connectToHost(QHostAddress::LocalHost, static_cast<quint16>(kNdmPort));
    if (!socket.waitForConnected(kSocketTimeoutMs)) {
        return fail(error, QStringLiteral("NDM 本地接口连接超时。"));
    }

    const QByteArray clientKey = ndm::makeClientKey();
    QByteArray request = QByteArrayLiteral("GET /download HTTP/1.1\r\n"
                                           "Host: 127.0.0.1:10007\r\n"
                                           "Upgrade: websocket\r\n"
                                           "Connection: Upgrade\r\n"
                                           "Sec-WebSocket-Key: ");
    request += clientKey;
    request += QByteArrayLiteral("\r\nSec-WebSocket-Version: 13\r\n"
                                 "Sec-WebSocket-Protocol: neatextension.v1\r\n\r\n");
    socket.write(request);
    if (!socket.waitForBytesWritten(kSocketTimeoutMs)) {
        return fail(error, QStringLiteral("NDM 接口已断开。"));
    }

    QByteArray buffer;
    QElapsedTimer headerTimer;
    headerTimer.start();
    while (!buffer.contains(QByteArrayLiteral("\r\n\r\n"))) {
        if (buffer.size() > kHandshakeMaxBytes) {
            return fail(error, QStringLiteral("NDM 扩展接口握手不符。"));
        }
        const int remaining = kSocketTimeoutMs - static_cast<int>(headerTimer.elapsed());
        if (remaining <= 0) {
            return fail(error, QStringLiteral("NDM 扩展接口握手超时。"));
        }
        if (!socket.waitForReadyRead(remaining)) {
            return fail(error, QStringLiteral("NDM 接口已断开。"));
        }
        buffer.append(socket.readAll());
    }
    const int headerEnd = buffer.indexOf(QByteArrayLiteral("\r\n\r\n")) + 4;
    const QByteArray responseHeaders = buffer.left(headerEnd);
    buffer.remove(0, headerEnd);
    if (!ndm::validateHandshakeResponse(responseHeaders, clientKey, error)) return false;

    bool versionMatched = false;
    for (int index = 0; index < kHandshakeMaxFrames; ++index) {
        QByteArray frame;
        if (!readNextFrame(socket, &buffer, kSocketTimeoutMs, &frame, error)) return false;

        int consumed = 0;
        QByteArray payload;
        bool isText = false;
        QString decodeError;
        if (!ndm::decodeFrame(frame, &consumed, &payload, &isText, &decodeError)) {
            if (error) *error = decodeError;
            return false;
        }
        if (payload == QByteArray(ndm::kSupportedVersionMessage)) {
            versionMatched = true;
            break;
        }
    }
    if (!versionMatched) {
        return fail(error, QStringLiteral("只支持配套的 NDM 1.4.10，未发送下载链接。"));
    }

    const QString payloadText = ndm::buildSubmitPayload(url, length, error);
    if (payloadText.isEmpty()) return false;
    const QByteArray frame = ndm::encodeClientTextFrame(payloadText.toUtf8());
    socket.write(frame);
    if (!socket.waitForBytesWritten(kSocketTimeoutMs)) {
        return fail(error, QStringLiteral("NDM 接口已断开。"));
    }
    socket.disconnectFromHost();
    socket.close();
    if (log) log(QStringLiteral("已连接 NDM 1.4.10 下载引擎。"));
    return true;
}

// ─────────────────────────────────────────────────────────────────────────────
//  进度 / 完成判定
// ─────────────────────────────────────────────────────────────────────────────
QString unescapeNdmFilename(const QString& filename)
{
    const QByteArray encoded = filename.toUtf8();
    return QUrl::fromPercentEncoding(encoded);
}

qint64 tempFileSize(const NdmTask& task, const QString& filename)
{
    QStringList candidates;
    if (!task.tempPath.trimmed().isEmpty()) {
        candidates.append(QDir::fromNativeSeparators(task.tempPath.trimmed()));
    }
    if (!task.folderPath.trimmed().isEmpty() && !filename.isEmpty()) {
        const QString folder = QDir::fromNativeSeparators(task.folderPath.trimmed());
        candidates.append(QDir(folder).filePath(filename + QStringLiteral(".ndm")));
    }
    for (const QString& candidate : candidates) {
        const QFileInfo info(candidate);
        if (info.exists() && info.isFile()) return info.size();
    }
    return 0;
}

QString completedFilePath(const NdmTask& task, const QString& filename)
{
    if (task.folderPath.trimmed().isEmpty() || filename.isEmpty()) return {};
    const QString folder = QDir::fromNativeSeparators(task.folderPath.trimmed());
    return QDir::cleanPath(QDir(folder).filePath(filename));
}

} // namespace

// ─────────────────────────────────────────────────────────────────────────────
//  NdmEngine 公共接口
// ─────────────────────────────────────────────────────────────────────────────

NdmEngine::NdmEngine(QString resourceRoot)
    : m_resourceRoot(std::move(resourceRoot))
{
}

QString NdmEngine::ndmConfigDir()
{
    QString appData = qEnvironmentVariable("APPDATA").trimmed();
    if (appData.isEmpty()) {
        appData = QDir::homePath() + QStringLiteral("/AppData/Roaming");
    }
    return QDir::cleanPath(appData + QStringLiteral("/NeatDM"));
}

bool NdmEngine::verifyBundledNdm(QString* path, QString* error)
{
    if (path) path->clear();
    if (error) error->clear();
    QString root = m_resourceRoot.trimmed();
    if (root.isEmpty()) root = QCoreApplication::applicationDirPath() + QStringLiteral("/y700root");
    const QString executable =
        QDir::cleanPath(QDir(root).filePath(QStringLiteral("download/NeatDM.exe")));
    const QFileInfo info(executable);
    if (!info.exists() || !info.isFile()) {
        return fail(error, QStringLiteral("内置 NDM 校验失败，未启动下载。"));
    }
    const QString digest = sha256OfFile(executable);
    if (digest.isEmpty()
        || digest.compare(QString::fromLatin1(kExpectedNdmSha256), Qt::CaseInsensitive) != 0) {
        return fail(error, QStringLiteral("内置 NDM 校验失败，未启动下载。"));
    }
    if (path) *path = executable;
    return true;
}

bool NdmEngine::portOpen()
{
    QTcpSocket socket;
    socket.connectToHost(QHostAddress::LocalHost, static_cast<quint16>(kNdmPort));
    return socket.waitForConnected(1000);
}

bool NdmEngine::openNdmWindow()
{
    WindowSearch search;
    ::EnumWindows(&findNdmWindowProc, reinterpret_cast<LPARAM>(&search));
    if (search.handle == nullptr) return false;
    ::ShowWindow(search.handle, SW_RESTORE);
    ::SetForegroundWindow(search.handle);
    return true;
}

bool NdmEngine::download(const DownloadCatalogItem& item, const QString& destDir,
                         std::atomic_bool* cancelled,
                         const std::function<void(const DownloadProgress&)>& progress,
                         const std::function<void(const QString&)>& log,
                         QString* outPath, QString* error)
{
    if (outPath) outPath->clear();
    if (error) error->clear();

    if (!item.isValid(error)) return false;
    if (isCancelled(cancelled)) return fail(error, cancelMessage());

    // ⓪ 源站预检：NDM 拿到死链只会静默重试到超时，用户看到的是「进度条不动」。
    //    先探测一次，把死链/非压缩包/大小不符变成明确错误。
    //
    //    🔴 必须重试：实测这些源站会**间歇性 500**——同一台云盘几分钟前 60 MB/s，
    //    这次就 500了。一次探测失败就拦下用户，等于把偶发抖动变成必然失败。
    //    所以 Unreachable 最多试 kProbeAttempts 次（每次间隔递增），只有连续失败
    //    才认定为真死链；NotArchive / LengthMismatch 是确定性判据，不重试。
    //
    //    预检失败**不阻断**云盘链接（它本来就要靠 resolveCloudUrl 换新地址），
    //    只对非云盘链接直接报错。
    {
        constexpr int kProbeAttempts = 3;
        QString probeDetail;
        ProbeResult probe = ProbeResult::Unreachable;
        for (int attempt = 1; attempt <= kProbeAttempts; ++attempt) {
            if (isCancelled(cancelled)) return fail(error, cancelMessage());
            if (log) {
                log(attempt == 1 ? QStringLiteral("正在预检下载源站…")
                                 : QStringLiteral("源站无响应，第 %1 次重试…").arg(attempt - 1));
            }
            probe = probeSourceUrl(item.url, item.length, cancelled, log, &probeDetail);
            if (probe == ProbeResult::Ok) break;
            if (probe != ProbeResult::Unreachable) break;   // 确定性失败，重试无意义
            if (attempt < kProbeAttempts && !sleepInterruptible(kProbeRetryDelayMs, cancelled)) {
                return fail(error, cancelMessage());
            }
        }
        if (probe != ProbeResult::Ok && !isCloudUrl(item.url)) {
            QString why = QStringLiteral("下载源站不可用：%1").arg(probeDetail);
            if (probe == ProbeResult::LengthMismatch) {
                why = QStringLiteral("下载源站校验失败：%1").arg(probeDetail);
            }
            why += QStringLiteral(
                "\n\n资源清单里的下载地址可能已经失效。可以试试：\n"
                "· 在下面的列表里换一个版本的固件包；\n"
                "· 点「打开 NDM」把它当作普通下载器，手动粘贴新地址。");
            return fail(error, why);
        }
        if (probe != ProbeResult::Ok && log && !probeDetail.isEmpty()) {
            log(QStringLiteral("云盘链接预检未通过（%1），稍后将尝试解析新地址。").arg(probeDetail));
        }
    }

    // ① 校验随包 NeatDM.exe（SHA256 必须是原工具硬编码的那个版本）。
    QString ndmExecutable;
    if (!verifyBundledNdm(&ndmExecutable, error)) return false;

    // ② 10007 端口已有监听 → 校验监听进程映像 SHA256，必须是同一个 NDM。
    if (portOpen()) {
        const DWORD owner = listeningPidForPort(static_cast<quint16>(kNdmPort));
        const QString imagePath = owner != 0 ? processImagePath(owner) : QString();
        const QString digest = imagePath.isEmpty() ? QString() : sha256OfFile(imagePath);
        const bool sameNdm = !digest.isEmpty()
                             && digest.compare(QString::fromLatin1(kExpectedNdmSha256),
                                               Qt::CaseInsensitive)
                                    == 0;
        if (!sameNdm) return fail(error, portOccupiedMessage());
        if (log) log(QStringLiteral("10007 端口已有配套 NDM 在运行，直接复用。"));
    }

    // ③ 注册表 HKCU\Software\NeatDM：连接数缺省 32；指定目录时写下载/临时目录。
    if (!configureNdm(error, destDir, log)) return false;

    // ④ 磁盘空间预检：下载目录与临时目录所在盘各需 item.length + 1 GiB。
    QString downloadDir;
    QString tempDir;
    if (!destDir.trimmed().isEmpty()) {
        downloadDir = QDir::cleanPath(QFileInfo(destDir.trimmed()).absoluteFilePath());
        tempDir = downloadDir + QStringLiteral("/ndm_temp");
    } else {
        QSettings settings(QStringLiteral("HKEY_CURRENT_USER\\Software\\NeatDM"),
                           QSettings::NativeFormat);
        const QString configuredDownload =
            QDir::fromNativeSeparators(settings.value(QStringLiteral("DownloadDirectory")).toString().trimmed());
        downloadDir = configuredDownload.isEmpty() ? DownloadCatalog::defaultDownloadDir()
                                                   : configuredDownload;
        const QString configuredTemp =
            QDir::fromNativeSeparators(settings.value(QStringLiteral("TempDirectory")).toString().trimmed());
        tempDir = configuredTemp.isEmpty() ? downloadDir + QStringLiteral("/ndm_temp") : configuredTemp;
    }
    if (!checkDiskSpace(item.length, downloadDir, tempDir, error)) return false;

    // ⑤ 没在跑就启动随包 NeatDM.exe -autostart（隐藏窗口），最多等 15 秒。
    if (!portOpen()) {
        if (log) log(QStringLiteral("正在启动内置 NDM…"));
        if (!launchNdmProcess(ndmExecutable, error)) {
            return fail(error, QStringLiteral("NDM 下载接口未启动；检查 10007 端口是否被占用。"));
        }
        QElapsedTimer startTimer;
        startTimer.start();
        while (!portOpen()) {
            if (isCancelled(cancelled)) return fail(error, cancelMessage());
            if (startTimer.elapsed() > kStartTimeoutMs) {
                return fail(error, QStringLiteral("NDM 下载接口未启动；检查 10007 端口是否被占用。"));
            }
            QThread::msleep(200);
        }
    }
    if (isCancelled(cancelled)) return fail(error, cancelMessage());

    // ⑥ WebSocket 握手 → 等 WinVersion1410 → 提交链接（提交后不要求 ACK）。
    QString currentUrl = item.url;
    if (!submitDownloadUrl(currentUrl, item.length, log, error)) return false;
    if (log) {
        log(QStringLiteral("链接已直接交给 NDM；使用 NDM 当前连接数、UA，保存到指定的移植包目录。"));
    }

    // ⑦ 轮询 NDM 任务库并回传进度；⑧ 云盘链接兜底。
    QElapsedTimer taskTimer;
    taskTimer.start();
    bool cloudAttempted = false;
    NdmTask task;
    QString lastReadError;
    int consecutiveReadErrors = 0;

    while (true) {
        if (isCancelled(cancelled)) return fail(error, cancelMessage());

        QString queryError;
        const QueryResult result = queryNdmTask(currentUrl, &task, &queryError);
        if (result == QueryResult::Error) {
            ++consecutiveReadErrors;
            lastReadError = queryError;
            if (consecutiveReadErrors >= 5) return fail(error, lastReadError);
            if (!sleepInterruptible(kPollIntervalMs, cancelled)) return fail(error, cancelMessage());
            continue;
        }
        consecutiveReadErrors = 0;

        if (result == QueryResult::NotFound) {
            if (taskTimer.elapsed() > kTaskCreateTimeoutMs) {
                // 云盘链接（47.107.164.148）解析一次有效地址后重新提交。
                if (!cloudAttempted && isCloudUrl(currentUrl)) {
                    cloudAttempted = true;
                    QString resolvedUrl;
                    QString cloudDetail;
                    const CloudResult cloud =
                        resolveCloudUrl(currentUrl, item.length, cancelled, log, &resolvedUrl,
                                        &cloudDetail);
                    if (cloud == CloudResult::Cancelled) return fail(error, cancelMessage());
                    if (cloud == CloudResult::Resolved) {
                        if (log) log(QStringLiteral("已获取当前有效云盘下载地址。"));
                        currentUrl = resolvedUrl;
                        if (!submitDownloadUrl(currentUrl, item.length, log, error)) return false;
                        taskTimer.restart();
                        continue;
                    }
                    if (log && !cloudDetail.isEmpty()) {
                        log(QStringLiteral("云盘链接解析失败：%1").arg(cloudDetail));
                    }
                }
                return fail(error, QStringLiteral(
                                       "NDM 没有创建下载任务。请关闭其设置/新建 URL 对话框后再试。"));
            }
            if (progress) {
                DownloadProgress waiting;
                waiting.percent = -1;
                waiting.total = item.length;
                waiting.status = QStringLiteral("等待 NDM 创建下载任务…");
                progress(waiting);
            }
            if (!sleepInterruptible(kPollIntervalMs, cancelled)) return fail(error, cancelMessage());
            continue;
        }

        // 查到任务：文件名必须安全；filesize 与目录声明不一致立即停止。
        const QString filename = unescapeNdmFilename(task.filename);
        if (!ndm::isSafeFileName(filename)) {
            return fail(error, QStringLiteral("NDM 返回的文件名无效，停止处理。"));
        }
        if (item.length > 0 && task.length > 0 && task.length != item.length) {
            return fail(error,
                        QStringLiteral("NDM 返回的文件大小与所选压缩包不一致，停止处理。"));
        }

        const qint64 taskElapsed = taskTimer.elapsed();
        if (taskElapsed > kErrorGraceMs && !task.errorText.trimmed().isEmpty()) {
            return fail(error, QStringLiteral("NDM 下载报告错误：%1。在内置 NDM 中重试/更新链接后继续。")
                                   .arg(task.errorText.trimmed()));
        }

        const bool emptyTask = task.length == 0 && task.status.trimmed().isEmpty()
                               && task.folderPath.trimmed().isEmpty();
        if (emptyTask && taskElapsed > kEmptyTaskTimeoutMs) {
            return fail(error, QStringLiteral("NDM 未能取得文件信息，请在 NDM 窗口检查链接或重试。"
                                              "旧空任务不会一直卡住助手。"));
        }

        const qint64 total = item.length > 0 ? item.length : task.length;
        const qint64 bytes = tempFileSize(task, filename);
        int percent = -1;
        if (total > 0 && bytes > 0) {
            percent = static_cast<int>(
                qBound<qint64>(qint64(0), bytes * 100 / total, qint64(99)));
        }
        if (percent < 0) percent = ndm::percentFromStatusText(task.status);
        if (progress) {
            DownloadProgress current;
            current.percent = percent;
            current.bytes = bytes;
            current.total = total;
            current.status = task.status.trimmed().isEmpty()
                                 ? QStringLiteral("NDM 正在下载 / 合并；速度与百分比请查看 NDM 窗口。")
                                 : task.status.trimmed();
            progress(current);
        }

        // 完成判定：status 为空、folderpath 非空、文件存在且大小与目录声明一致。
        if (task.status.trimmed().isEmpty() && !task.folderPath.trimmed().isEmpty()) {
            const QString fullPath = completedFilePath(task, filename);
            const QFileInfo completedInfo(fullPath);
            if (!fullPath.isEmpty() && completedInfo.exists() && completedInfo.isFile()) {
                const qint64 expectedLength = item.length > 0 ? item.length : task.length;
                if (expectedLength <= 0 || completedInfo.size() != expectedLength) {
                    return fail(error, QStringLiteral("NDM 完成文件大小不符，停止处理。"));
                }
                if (progress) {
                    DownloadProgress done;
                    done.percent = 100;
                    done.bytes = expectedLength;
                    done.total = expectedLength;
                    done.status = QStringLiteral("下载完成");
                    progress(done);
                }
                if (log) {
                    log(QStringLiteral("NDM 下载完成，直接使用原文件：%1；未生成副本。")
                            .arg(QDir::toNativeSeparators(fullPath)));
                }
                if (outPath) *outPath = fullPath;
                return true;
            }
        }

        if (!sleepInterruptible(kPollIntervalMs, cancelled)) return fail(error, cancelMessage());
    }
}

} // namespace kc::y700
