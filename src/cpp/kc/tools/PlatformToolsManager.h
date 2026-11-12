#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  PlatformToolsManager —— adb / fastboot 平台工具的下载、管理与执行
//  移植自 KunFlashTool.Core.PlatformTools.PlatformToolsManager.cs（587 行）。
//
//  职责：
//    · 确保 adb.exe / fastboot.exe 及两个 AdbWin*.dll 存在
//      （程序目录随包优先 → 云端下载兜底）
//    · 执行 adb / fastboot 命令并捕获 stdout/stderr
//    · 流式执行 .bat 脚本（小米线刷：把工具目录前置进 PATH）
//    · 用系统自带 tar.exe 解压 .tgz / .tar.gz 线刷包
//    · 关闭随本工具启动的 adb 服务进程
//
//  ── 2026-11-08 随包优先（本次调整）────────────────────────────────────────
//  安装包 / 分发包从本版起随包携带 platform-tools（打包时放到 exe 旁的
//  platform-tools / y700root/platform-tools / tools / resources 等目录）。
//  本地复制是纯文件操作：毫秒级、离线可用；云端下载要几十 MB 且依赖网络。
//  所以 ensureToolsExist 的顺序改为：
//    ① 程序目录随包（copyFromAppDir，本地复制）
//    ② 云端下载（downloadFromCloud，仅作兜底）
//  且四个文件（adb.exe / fastboot.exe / AdbWinApi.dll / AdbWinUsbApi.dll）
//  **全部**就位才算成功 —— 只查 adb/fastboot 会让 DLL 缺失在半套状态下被当成就绪。
//
//  ── 2026-11-01 恢复云端下载（历史背景，现为兜底）──────────────────────────
//  2.0.6「停更离线版」曾把这里砍成「只从程序目录拷贝」（当时服务器要关停）。
//  现在服务器回来了（云端更新 / 驱动 / 工具包都在线）——单文件便携版 exe 旁边
//  不带 adb / fastboot 时，云端仍是拿不到随包工具时的最后一条路。
//
//  云端兜底端点顺序（逐级回落，全部实测在线）：
//    ① {ServerUrl}/api/v2/tools/<name>        （逐文件二进制，下载量最小；优先）
//    ② {ServerUrl}/assets/tools.zip           （整包，CDN 边缘缓存）
//    ③ {ServerUrl}/api/v2/packages/tools/file （整包二进制 API）
//
//  工具目录 = %LOCALAPPDATA%\KunClientState\cache\platform-tools（跨会话保留），
//  用 AppStatePaths::ResolveCache("platform-tools","tools","adb.exe") 迁移老位置。
//
//  ⚠️ 线程模型：本项目「一个 worker 线程跑一条流程」。下载用 QNetworkAccessManager
//    + 局部 QEventLoop 阻塞当前线程，子进程执行用 QProcess 的同步 waitForFinished
//    —— 因此**不要**在 GUI 线程直接调用这些阻塞方法。
// ─────────────────────────────────────────────────────────────────────────────

#include <QString>
#include <QStringList>

#include <functional>

namespace kc {

class PlatformToolsManager
{
public:
    struct ExecResult
    {
        bool success = false;
        QString output;
        QString error;
    };

    struct ScriptResult
    {
        int exitCode = -1;
        bool cancelled = false;
    };

    // 下载进度回调：(已下载字节, 总字节)；总长未知时为 -1。
    using ProgressFn = std::function<void(qint64 received, qint64 total)>;
    // 逐行输出回调（子进程 stdout/stderr 每行触发）。
    using LineFn = std::function<void(const QString& line)>;
    // 取消令牌：与 ChunkedDownloader::CancelToken 语义一致（原子标志）。
    using CancelFn = std::function<bool()>;

    // log 可为空；构造时解析并创建工具目录。
    explicit PlatformToolsManager(const std::function<void(const QString&)>& log = nullptr);

    // 工具目录（= ResolveCache("platform-tools","tools","adb.exe")）。
    QString toolsDirectory() const { return m_toolsDirectory; }
    QString adbPath() const;
    QString fastbootPath() const;

    // 确保工具目录存在。
    void ensureToolsDirectory();

    // adb.exe 与 fastboot.exe 是否都已就位。
    bool checkToolsExist();

    // 确保平台工具存在。已就绪 → 立即返回 true。
    // 顺序（2026-11-08 反转）：① 程序目录随包（copyFromAppDir，本地复制、离线可用）
    //                        → ② 云端下载（downloadFromCloud，兜底）。
    // 四个文件（adb.exe / fastboot.exe / AdbWinApi.dll / AdbWinUsbApi.dll）
    // **全部**到位才算成功；只差一个 DLL 也会继续尝试下一级来源。
    // 🔴 阻塞方法（云端兜底内含局部 QEventLoop）：只允许在 worker 线程调用。
    bool ensureToolsExist(const ProgressFn& onProgress = nullptr);

    // 云端服务根地址（如 https://kunawa.cn，不带尾斜杠）。为空时取
    // kc::ClientConfig::ServerUrl()（环境变量 / 用户配置 / 内嵌默认值）。
    void setServerUrl(const QString& base);
    QString serverUrl() const;

    // 执行 adb 命令（同步阻塞）。deviceSerial 非空时前置 `-s <serial>`。
    // timeoutMs <= 0 表示不限时。
    ExecResult executeAdb(const QString& arguments, int timeoutMs = 30000,
                          const QString& deviceSerial = QString());

    // 执行 fastboot 命令（同步阻塞）。
    ExecResult executeFastboot(const QString& arguments, int timeoutMs = 30000,
                               const QString& deviceSerial = QString());

    // 流式执行一个 Windows 批处理脚本（cmd /c call），每行输出实时回调。
    // 工具目录前置进 PATH，脚本里的 fastboot/adb 才会命中我们自带的工具。
    // workingDirectory 为空时使用工具目录。ct 为可选的取消判定（返回 true 即取消）。
    // timeoutMs = 0 表示不限时。
    ScriptResult executeScriptStreaming(const QString& scriptPath,
                                        const QString& workingDirectory,
                                        const LineFn& onLine,
                                        const CancelFn& ct = nullptr,
                                        int timeoutMs = 0);

    // 用系统自带 tar.exe（Windows 10 1803+）解压 .tgz / .tar.gz 线刷包。
    struct TarResult
    {
        bool success = false;
        QString error;
    };
    TarResult extractTarGz(const QString& archivePath, const QString& destDir,
                           const LineFn& onLine, const CancelFn& ct = nullptr,
                           int timeoutMs = 15 * 60 * 1000);

    // 关闭随本工具启动的 adb 服务进程（adb kill-server + 按路径精确杀 adb.exe）。
    void killAdbServer();

    // ── adb 服务（127.0.0.1:5037）接管 ──────────────────────────────────────
    //  根因：adb 的 server 是**单例**，先起来的那个当服务端。机器上往往同时躺着
    //  好几个 adb.exe（System32 里被别的工具塞进去的旧版、Android Studio 的、
    //  其它刷机工具的），谁先占住 5037，后来者只能当客户端：
    //    · 版本不同 → 「adb server version (33) doesn't match this client (37)」，
    //      adb 会尝试 kill 旧 server，权限不足时直接失败；
    //    · 客户端连不上 → 设备明明插着，界面永远「未连接」。
    //  这里把服务端强制换回**随包 adb**：只杀 adb.exe，绝不碰其它占用端口的程序。
    struct AdbServerInfo
    {
        bool reachable = false;    // 5037 是否有监听者
        bool ownedByUs = false;    // 监听者是否就是随包 adb.exe
        qint64 pid = 0;            // 监听者 PID（0 = 无）
        QString exePath;           // 监听者可执行文件全路径（可能为空：权限不足读不到）
        QString detail;            // 可直接展示的说明
    };

    struct TakeoverResult
    {
        bool attempted = false;    // 是否真的动了手（服务已归我们 / 冷却中 / 被拒 → false）
        bool ok = false;           // 结束时 5037 是否归随包 adb
        bool killedForeign = false;// 是否终止了外来的 adb 服务
        qint64 killedPid = 0;
        QString killedExe;
        AdbServerInfo before;
        AdbServerInfo after;
        QString detail;            // 可直接展示的说明
    };

    // 查看 5037 当前由谁提供（只读，不改变任何状态）。
    AdbServerInfo inspectAdbServer();

    // 抢回 adb 服务：外来 adb 占用 5037 → 终止它 → 随包 adb start-server → 复核。
    // 非 adb 进程占用端口时**不杀**（可能是用户正经在用的程序），只返回原因。
    // minIntervalMs 为冷却窗口（默认 30s）：设备轮询每 1.5s 一轮，不能每轮都重启服务。
    TakeoverResult takeOverAdbServer(int minIntervalMs = 30000);

    // ── 起进程前的组件完整性闸门（移植自 YukiClient `Core/ToolReadinessGate.cs`）──
    //  根因：adb.exe / fastboot.exe 启动时，Windows 加载器只在 **exe 自己所在目录**
    //  找 AdbWinApi.dll；缺失 → 0xC0000135 系统弹窗「找不到 AdbWinApi.dll」。
    //  开发机上往往被 System32 里某个历史安装兜住，换台机器就每次 spawn 都弹一次。
    //  所以：组件不齐**绝不 spawn**，先尝试从别处补齐一次，仍不齐就返回可读失败。
    //
    //  返回空串 = 就绪；否则为可展示的原因。纯静态，可单测。
    static QString binaryReadinessError(const QString& exePath);
    // 检查 + 尽力修复（把缺失的 DLL 从 System32 / PATH / 程序目录拷到 exe 旁）。
    static bool ensureBinaryReady(const QString& exePath, QString* error = nullptr);
    // 平台工具三件套是否齐全（adb.exe + 两个 DLL）。
    static bool platformToolsReady(QString* error = nullptr);

    // 便捷探测。
    bool checkAdbDevice();
    bool checkFastbootDevice();
    QStringList getAdbDevices();
    QStringList getFastbootDevices();

private:
    void log(const QString& message) const;

    // 从云端下载并解出 needed 里的文件。成功返回 true（已落到工具目录）。
    // 内部按「逐文件 → tools.zip → packages/tools/file」逐级回落。
    bool downloadFromCloud(const QStringList& needed, const ProgressFn& onProgress);
    // 从程序目录（随包 / 绿色版）把 needed 里**缺失**的文件逐项复制到工具目录。
    // 候选来源目录（按顺序找）：exe 目录本身、exe/platform-tools、
    // exe/y700root/platform-tools、exe/tools、exe/resources/platform-tools
    // （另兼容 exe/resources/y700root/platform-tools 这种老布局）。
    // 🔴 返回 true 仅当 needed 的每个文件最终都在工具目录里 ——
    //    「复制了几个」不算成功（DLL 缺失会让 spawn 时弹 0xC0000135）。
    bool copyFromAppDir(const QStringList& needed, const ProgressFn& onProgress);
    // 阻塞式单文件下载（内部局部 QEventLoop）。成功返回 true 且文件非空。
    bool httpDownloadToFile(const QString& url, const QString& localPath,
                            const ProgressFn& onProgress);

    std::function<void(const QString&)> m_log;
    QString m_toolsDirectory;
    QString m_serverUrl;
};

} // namespace kc
