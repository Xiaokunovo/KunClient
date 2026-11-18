#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  UpdateService —— 检查更新 → 下载 → 校验 → 提示重启
//
//  🔴 这个文件的安全前提写在 kc/update/UpdateVerifier.h：**先有校验，才有更新**。
//     SECURITY.md 把「更新包无签名校验」列为严重问题（旧代码只查文件头是不是 MZ）。
//     本类在下载完成后**必须**走 UpdateVerifier::verifyPackage()，
//     校验不过就删掉文件、绝不执行。
//
//  ── 流程 ────────────────────────────────────────────────────────────────
//    ① ApiClient 握手（拿签名会话）
//    ② GET /api/v2/app/version  —— 带签名
//       注意：服务端要求「已登录」才下发 downloadTicket。本项目登录界面已移除，
//       所以拿不到票据时会退化成「只检查更新、给下载链接」——
//       这是有意的降级，不是 bug：**不自动替换可执行文件**本来就比自动替换安全。
//    ③ 有新版本 → 下载到临时目录（带进度）
//    ④ 校验：SHA-256 完整性 + ECDSA P-256 真实性
//    ⑤ 校验通过 → 提示用户「新版本已下载，是否立即安装」
//       安装 = 启动一个替换脚本（重命名旧 exe → 移入新 exe → 重启），
//       因为 Windows 上**运行中的 exe 不能被覆盖**。
//
//  ── 为什么用「外部脚本替换」而不是自己替换 ──────────────────────────────
//    进程自己删不掉/覆盖不了正在运行的 exe。标准做法是起一个 cmd 脚本：
//    等本进程退出 → 移动旧文件 → 复制新文件 → 启动新进程 → 自删。
//    这是 Windows 上更新器的通用形态（Chrome / VS Code 都这么干）。
// ─────────────────────────────────────────────────────────────────────────────

#include <QObject>
#include <QString>

#include <functional>

namespace kc::update {

/// 检查更新的结果。
struct UpdateCheckResult {
    bool ok = false;              ///< 检查动作本身成功（不代表有新版本）
    bool hasUpdate = false;       ///< 服务端版本 > 当前版本
    bool updateEnabled = true;    ///< 服务端是否开放了自更新通道
    QString closedReason;         ///< 通道关闭时的原因（中文）
    QString latestVersion;
    QString currentVersion;
    QString changelog;
    QString downloadUrl;          ///< 可能是站内相对路径
    QString sha256;               ///< 服务器下发的包哈希（可能为空 → 无法校验）
    QString signatureBase64;      ///< 服务器下发的签名（可能为空）
    bool forceUpdate = false;

    // ── 分发形态（决定下载哪个包、怎么安装）──────────────────────────────
    /// 当前是安装包安装的版本吗？
    ///   true  → 下载 Setup 安装包，用 /S 静默升级（能同时更新资源与卸载项）
    ///   false → 便携版，下载单个 exe，替换后重启
    /// 🔴 这个判断错了会把用户的安装弄坏：安装版只换 exe 会留下**不完整的安装**
    ///    （随包资源不更新、卸载项里的版本与实际不符）。
    bool isInstallerEdition = false;
    /// 安装版专用：安装包下载地址（服务端 zipUrl 字段）。
    /// 便携版为空；为空时安装版会退回走 exe 更新并提示用户。
    QString setupUrl;

    // ── 下载鉴权（2026-10-12「更新鉴权」，2026-11-07 接上消费端）───────────
    /// 服务端确认本次 /api/v2/app/version 请求已通过「v2 签名 + 已登录」。
    /// false 时服务端**不会**签发下载票据。
    bool verified = false;
    /// 站内下载票据（HMAC base64url，服务端为 /assets 直链与
    /// /api/v2/app/download/<file> 两者核验）。空 = 本次没拿到（未签名 /
    /// 未登录 / 云端更新通道关闭）。downloadAndVerify() 会把它拼成 `?t=` 附上。
    QString downloadTicket;
    /// 票据相对有效期（秒，服务端 DL_TICKET_TTL）。0 = 服务端没下发（不做过期判断）。
    qint64 ticketExpiresInSec = 0;
    /// 本结果生成的时刻（本机毫秒）。与 ticketExpiresInSec 一起判断票据是否过期。
    qint64 checkedAtMs = 0;
    /// 过期判定用的安全余量（占有效期的比例余量提前作废）。
    /// 🔴 宁可不用票据也不能带一张必死的票走 strict 档 —— 服务端「票据过期 →
    ///    403」与「没带票据 → 403」的结局一样，但带票失败更难排查。
    static constexpr double kTicketFreshRatio = 0.9;

    QString error;                ///< ok=false 时的原因
};

/// 下载进度回调：(已收字节, 总字节)。总字节未知时 -1。
using ProgressFn = std::function<void(qint64, qint64)>;

class UpdateService : public QObject {
    Q_OBJECT

public:
    explicit UpdateService(QObject* parent = nullptr);
    ~UpdateService() override;

    /// 服务端根地址（如 https://kunawa.cn）。
    void setBaseUrl(const QString& base);

    /// 当前客户端版本（默认取 kc::kVersionString）。
    void setCurrentVersion(const QString& version);

    /// 检查更新（异步）。回调在 UI 线程执行。
    void check(std::function<void(const UpdateCheckResult&)> done);

    /// 下载并校验（异步）。
    /// 成功时 *savedPath 是**已通过校验**的临时文件路径。
    /// 校验失败会删除文件并返回 ok=false。
    void downloadAndVerify(const UpdateCheckResult& info,
                           ProgressFn progress,
                           std::function<void(bool ok, const QString& savedPath,
                                              const QString& error)> done);

    /// 应用更新：写一个替换脚本、启动它、然后让调用方退出程序。
    /// 🔴 只在 downloadAndVerify 成功之后调用。
    /// 返回 false = 无法创建脚本（error 说明原因），此时**不要**退出程序。
    static bool applyUpdate(const QString& verifiedPackagePath, QString* error);

    // ── 安装版（安装包安装的）与便携版的区分 ──────────────────────────────
    //
    // 两种分发形态的**升级方式完全不同**，混用会把用户的安装弄坏：
    //   · 便携版（单个 exe，用户自己放的）：替换 exe 即可 —— 走 applyUpdate()；
    //   · 安装版（由 Setup 安装）：exe 只是安装目录里的一部分，还有随包资源、
    //     卸载项、快捷方式。**只替换 exe 会让安装残缺**（资源不更新、
    //     卸载信息与实际不符）。必须重新跑安装包做静默升级。
    //
    // 判定依据：安装器在 HKCU 的卸载项里写了 InstallLocation，且该目录里
    // 确实有一个 exe 与我们同名 —— 两者都满足才算安装版，避免"注册表里
    // 残留一个旧路径"就误判。
    struct InstallInfo {
        bool installed = false;     ///< 是否由安装包安装
        QString installDir;         ///< 安装目录（原生分隔符）
        QString registeredVersion;  ///< 注册表里记录的版本（可能为空）
    };
    static InstallInfo detectInstallation();

    /// 用安装包做静默升级（安装版专用）。
    /// 安装包会自己覆盖安装目录、更新资源与卸载项；本方法另外启动一个等待脚本，
    /// 在安装器退出后**自动重新拉起主程序**（否则用户看到程序消失、不知成功与否）。
    /// 🔴 只在 downloadAndVerify 成功之后调用；返回 false 时**不要**退出程序。
    static bool applyUpdateViaSetup(const QString& verifiedSetupPath, QString* error);

    // ── 更新结果标记（重启后确认成功 / 失败）─────────────────────────────
    /// 退出前记录本次目标版本；新进程启动时用 consumeUpdatePending() 对版本号。
    static void markUpdatePending(const QString& targetVersion);
    /// 读取并清除标记（没有标记返回空串）。**启动时调用一次**。
    static QString consumeUpdatePending();
    /// 放弃本次更新（下载/校验/启动安装器失败时清掉，避免下次启动误报）。
    static void clearUpdatePending();

    /// 临时下载目录（%LOCALAPPDATA%\KunClientState\update）
    static QString updateTempDir();

private:
    class Impl;
    Impl* d = nullptr;
};

} // namespace kc::update
