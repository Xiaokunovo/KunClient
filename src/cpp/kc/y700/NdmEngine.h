#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  kc::y700::NdmEngine —— 用内置 NDM（Neat Download Manager 1.4.10）下载固件
//
//  移植自 Y700Remote（cold v3.2.3）A\aQ.cs / A\aO.cs / A\aP.cs 三处：
//    · 注册表 HKCU\Software\NeatDM：确保 MaxConnections=32；用户指定下载目录时
//      写 DownloadDirectory=<dir>\ 与 TempDirectory=<dir>\ndm_temp\（原工具同款）；
//    · 10007 端口已有监听 → 校验该进程映像 SHA256 必须是内置 NeatDM
//      （f19d3dda…c8dd2），否则报「10007 端口由其他程序或不同 NDM 版本占用」；
//    · 没有监听 → 启动随包 NeatDM.exe -autostart（隐藏窗口），最多等 15 秒；
//    · WebSocket 提交链接（见 NdmProtocol.h）→ 轮询 NDM 任务库
//      %APPDATA%\NeatDM\NeatDB.db：
//        SELECT id,url,filename,status,folderpath,temppath,filesize,errortext
//        FROM downloads WHERE url=? ORDER BY id DESC LIMIT 1
//      （winsqlite3.dll 通过 QLibrary 运行时加载，不引入链接依赖）；
//    · 完成判定：status 为空 && folderpath/filename 文件存在 && 大小 == 目录里的
//      length；完成文件**原地使用，不复制**（与原工具一致）；
//    · 下载等待可取消（NDM 会继续下载；暂停/续传请在 NDM 窗口操作）。
//
//  ⚠️ 阻塞式（内部有轮询/等待），必须在后台线程调用，不要卡 UI。
// ─────────────────────────────────────────────────────────────────────────────

#include "kc/y700/DownloadTypes.h"

#include <QString>

#include <atomic>
#include <functional>

namespace kc::y700 {

struct DownloadProgress {
    int percent = -1;    ///< -1 = 未知（NDM 尚未给出百分比）
    qint64 bytes = 0;    ///< 已下载字节（来自临时文件大小；未知 = 0）
    qint64 total = 0;    ///< 目标总字节（目录条目 length）
    QString status;      ///< 原样透传 NDM 的状态/速度文本（"NDM · …"）
};

class NdmEngine {
public:
    /// resourceRoot 为空时由调用方保证 exe 旁有 y700root（这里只负责拼路径）。
    explicit NdmEngine(QString resourceRoot = QString());

    /// 完整下载流程（阻塞）。成功后 outPath 为 NDM 完成的压缩包绝对路径。
    /// destDir 为空 = DownloadCatalog::defaultDownloadDir()。
    bool download(const DownloadCatalogItem& item, const QString& destDir,
                  std::atomic_bool* cancelled,
                  const std::function<void(const DownloadProgress&)>& progress,
                  const std::function<void(const QString&)>& log,
                  QString* outPath, QString* error);

    /// 127.0.0.1:10007 是否已有监听（NDM 是否在运行）。
    static bool portOpen();
    /// 找到 NDM 主窗口并还原/前置（原工具「打开 NDM」= EnumWindows + ShowWindow）。
    static bool openNdmWindow();
    /// %APPDATA%\NeatDM（NDM 数据库/配置目录）。
    static QString ndmConfigDir();
    /// 校验随包 NeatDM.exe（resources/y700root/download/NeatDM.exe）。返回绝对路径。
    bool verifyBundledNdm(QString* path, QString* error);

private:
    QString m_resourceRoot;
};

} // namespace kc::y700
