#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  ChunkedDownloader —— 分段并发下载（HTTP Range）
//
//  为什么要有这个（2026-11-04 用户反馈「下载速度太慢」）：
//  原来的下载全是**单连接串行**（QNetworkAccessManager 一个 get 到底）。
//  实测 kunawa.cn 上的 scrcpy 包（11.3 MB）：
//    · 单连接         182 KB/s（约 62 秒）
//    · 4 段并发       合计 714 KB/s（约 16 秒）
//  快 4 倍，且**服务端零改动** —— 它本来就支持 Range（返回 206 + Content-Range）。
//  瓶颈不在服务端带宽总量，而在「单个 TCP 连接的吞吐上限」。
//
//  设计要点：
//   · 先 HEAD/GET 探一次总长度（拿 Content-Length），失败就退回单连接整包；
//   · 按总长切成 N 段，每段带 `Range: bytes=a-b` 并发拉，各自写到
//     `<目标>.partN`，全部到齐后按序拼成最终文件；
//   · **任何一段失败 → 整体失败**，并清掉所有临时片（不留半成品）；
//   · 服务端不支持 Range（返回 200 而不是 206）→ 自动退回单连接，功能不受影响；
//   · 小文件（< 阈值）不分段 —— 建连开销比省下的时间还多。
//
//  ── 2026-11-09 提速：4 段 → 8 段（服务端 clamp 上限同为 8）────────────────
//  实测同一时刻 kunawa.cn 上的 56 MB 安装包：
//    · 单连接 352 KB/s；4 段 ~1.6 MB/s；8 段 ~3.2 MB/s。
//  8 段已接近「单 IP 在 Cloudflare 边缘拿到的总带宽」，再堆连接收益迅速递减，
//  反而更容易触发源站/网关的连接数限制。所以默认与上限都定在 8。
//
//  ⚠️ 阻塞式（内部局部 QEventLoop），只允许在 worker 线程调用。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QString>

#include <atomic>
#include <functional>

namespace kc::net {

class ChunkedDownloader
{
public:
    /// 进度回调：(已收字节合计, 总字节)；总长未知时为 -1。
    using ProgressFn = std::function<void(qint64 received, qint64 total)>;
    /// 取消令牌：返回 true 即中止（已下好的临时片会被清掉）。
    using CancelFn = std::function<bool()>;

    struct Result
    {
        bool ok = false;
        qint64 bytes = 0;         ///< 落盘的实际字节数
        int segments = 1;         ///< 实际用了几个连接（1 = 未分段/回落单连接）
        bool usedRange = false;   ///< 是否真的走了分段并发
        QString error;            ///< 失败原因（中文，可直接展示）
    };

    /// 下载 url 到 localPath。
    ///
    /// @param parallel   分段数（默认 8；<= 1 表示不分段）
    /// @param minChunk   小于这个大小的文件不分段（默认 1 MiB）
    /// @param userAgent  自定义 UA（服务端按 UA 区分客户端时用；可为空）
    ///
    /// 🔴 阻塞调用，只在 worker 线程用。
    static Result download(const QString& url, const QString& localPath,
                           int parallel = 8,
                           qint64 minChunkBytes = 1024 * 1024,
                           const QByteArray& userAgent = QByteArray(),
                           const ProgressFn& progress = nullptr,
                           const CancelFn& cancelled = nullptr);

private:
    ChunkedDownloader() = delete;
};

} // namespace kc::net
