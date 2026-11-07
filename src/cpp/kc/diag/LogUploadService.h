#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  LogUploadService —— 「上传日志给开发者」的编排层（2026-11-02 恢复）
//
//  2.0.6 离线化把这一层和服务器一起删了（没有接收端）。现在服务端回来了，
//  这里负责把 LogCollector 采到的日志真正发出去。
//
//  ── 为什么和 LogCollector 分成两层 ──────────────────────────────────────
//    LogCollector 是**纯函数**（不摸网络、不摸时钟、不依赖登录态），可以进单测；
//    这一层要碰 HTTP / 鉴权 / 裁剪 / 错误分类，两者混在一起就没法单独测了。
//
//  ── 服务端契约（_archive/server/server.js:5600，已逐行核对）─────────────
//    POST /api/v2/client/logs
//      两道守卫**都要过**：
//        · sigGuard      → X-Sig-* 四头（ApiClient::signRequest 负责）
//        · authMiddleware → Authorization: Bearer <token>（ApiClient::setAuthToken）
//      body  { build, note, meta, files: [{ name, size, content(base64) }] }
//      限制   files ≤ 5；单个 name 必须匹配 ^[\w.-]{1,64}$；
//             单个文件解码后 ≤ 1MB（超了 **400 硬失败**，不是静默截断）；
//             合计 ≤ 2MB；note ≤ 500 字。
//      限流   同账号 1 小时 5 份，超了 429。
//      成功   { success: true, message, data: { id, size } }
//
//  ── 线程模型（🔴 最容易写错的一处）───────────────────────────────────────
//    ApiClient 是 **Qt 异步**模型（QNetworkAccessManager）：必须在 **UI 线程**
//    构造与调用，回调也在 UI 线程回来。它**没有**阻塞调用，所以**不能**丢进
//    QThreadPool —— worker 线程没有事件循环，回调永远不触发。
//    真正阻塞的只有「读日志文件 + base64 编码」那一段（几 MB 文本），
//    在 UI 线程做会让窗口卡一下；所以采集/裁剪/编码走线程池（见 LogUploadDialog），
//    网络那一段回到 UI 线程用 ApiClient。
//    这正是本类只收**已经采集好的 plan**、不自己去读磁盘的原因。
//
//  ── 裁剪口径（与 C# LogLineQueue/SessionLogFile 的取舍一致）──────────────
//    日志的价值在**最近的部分**：一次刷机失败，最后几十行才是原因。
//    所以超限时保留**尾部**而不是头部（不是截断成「开头 + 省略号」）。
//    🔴 先按字节裁再 base64，绝不在 base64 串上截断 —— 那样解出来是乱码，
//       而且服务端 Buffer.from(..., 'base64') 不会报错，是**静默损坏**。
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QJsonObject>
#include <QObject>
#include <QString>
#include <QVector>

#include <functional>

namespace kc::net {
class ApiClient;
}

namespace kc::diag {

// ── 与服务端限制同源的常量（改一处必须两边一起改）─────────────────────────
/// 一次最多上传几个日志文件（server.js:5600 `files.length > 5`）。
constexpr int kLogUploadMaxFiles = 5;
/// 单个文件解码后的字节上限（server.js `buf.length > 1024 * 1024` → 400）。
constexpr qint64 kLogUploadMaxFileBytes = 1024 * 1024;
/// 全部文件解码后的合计上限（server.js `total > 2 * 1024 * 1024` → 400）。
constexpr qint64 kLogUploadMaxTotalBytes = 2 * 1024 * 1024;
/// 备注字数上限（server.js `String(body.note).slice(0, 500)`）。
constexpr int kLogUploadMaxNoteLength = 500;

/// 上传失败的原因分类。
///
/// 🔴 **必须分类**而不是只给一句话：429 是「等一会儿再点」（重试有意义）、
///    401 是「去重新登录」（重试永远没用）、网络错是「检查网络」（重试有意义），
///    三者的处置完全不同。混成一个字符串就只能靠文案猜，而文案随时会改。
enum class LogUploadOutcome {
    Ok,             ///< 成功
    NotLoggedIn,    ///< 401 / 无本地 token：未登录或登录已过期
    Banned,         ///< 403 + code=BANNED：账号被封
    RateLimited,    ///< 429：同账号 1 小时 5 份
    TooLarge,       ///< 400：内容超限（本地已裁过，走到这里说明服务端口径变了）
    NoLogs,         ///< 本地没有可上传的日志
    ServerBusy,     ///< 5xx：服务端故障
    Protocol,       ///< 签名会话（SIG_*）或响应格式异常
    Network,        ///< 连不上 / 超时 / 握不了手
    Unknown,        ///< 其它非 2xx
};

/// 一个准备上传的日志文件（已裁剪、待 base64）。
struct LogUploadFile {
    QString name;        ///< 文件名（已过服务端 ^[\w.-]{1,64}$ 校验）
    qint64 bytes = 0;    ///< 裁剪后的字节数（**不是**原始大小）
    qint64 originalBytes = 0;   ///< 原始大小；> bytes 表示被裁过
    QByteArray content;  ///< 裁剪后的原始字节（base64 在 buildLogUploadPayload 里做）

    bool trimmed() const { return originalBytes > bytes; }
};

/// 采集 + 裁剪的结果。给 UI 显示「将要上传哪些文件、各自多大」。
struct LogUploadPlan {
    QVector<LogUploadFile> files;
    qint64 totalBytes = 0;       ///< 裁剪后合计
    int trimmedCount = 0;        ///< 有几个文件被裁过（UI 据此明示「只上传了最近部分」）
    QString warning;             ///< 需要提示用户的话（中文，空 = 无需提示）
};

/// 一次上传的结果。
struct LogUploadResult {
    LogUploadOutcome outcome = LogUploadOutcome::Unknown;
    /// 给人看的中文说明，**可直接展示**（服务端下发的 message 优先，缺省时本地兜底）。
    QString message;
    /// 服务端 code 字段（NO_TOKEN / TOKEN_INVALID / BANNED / SIG_* …），可能为空。
    QString code;
    int httpStatus = 0;
    qint64 uploadedBytes = 0;    ///< 请求体大小（服务端 data.size 口径可能不同）
    int fileCount = 0;

    bool ok() const { return outcome == LogUploadOutcome::Ok; }
    /// 重试有意义吗？（限流 / 网络 / 服务端故障 → 是；未登录 / 被封 / 超限 → 否）
    bool retryable() const
    {
        return outcome == LogUploadOutcome::RateLimited
               || outcome == LogUploadOutcome::Network
               || outcome == LogUploadOutcome::ServerBusy;
    }
};

/// 上传回调。在 **UI 线程**执行；无论成败都**恰好调用一次**。
using LogUploadCallback = std::function<void(const LogUploadResult&)>;

// ─────────────────────────────────────────────────────────────────────────────
//  纯逻辑层（可在任意线程跑，单测直接断言）
// ─────────────────────────────────────────────────────────────────────────────

/// 把采集到的原始日志裁成「服务端一定收得下」的形状。
///
///   · 单文件超 1MB → 保留**尾部** 1MB（日志价值在最近的部分）；
///   · 文件数超 5   → 丢最旧的（保留新的）；
///   · 合计超 2MB   → 从最旧的文件开始丢，直到装得下；
///   · 文件名过不了服务端正则 → 整条丢掉（服务端会 400 掉整包，不是跳过一个）。
///
/// 纯函数：不碰磁盘、不摸网络，只做裁剪与记账。输入顺序按「旧 → 新」。
LogUploadPlan planLogUpload(const QVector<LogUploadFile>& raw);

/// 采集本机日志并裁剪。dir 为空用 SessionLog::logDir()。
/// **会读磁盘**（几 MB 文本），别在 UI 线程对大目录调用 —— 见 LogUploadDialog。
LogUploadPlan collectAndPlan(const QString& dir = QString());

/// 构建请求体 JSON。files 的 content 在这里做 base64（唯一一处编码点）。
/// build 截 40 字、note 截 500 字 —— 与服务端 slice 口径一致。
/// meta 原样带上（版本 / 系统环境 / 账号名，见 LogCollector 的采集口径）。
QJsonObject buildLogUploadPayload(const QVector<LogUploadFile>& files, const QString& build,
                                  const QString& note, const QJsonObject& meta = {});

// ─────────────────────────────────────────────────────────────────────────────
//  编排层（必须在 UI 线程）
// ─────────────────────────────────────────────────────────────────────────────

/// 一次上传的编排。
///
/// 为什么是 QObject：请求在飞的时候窗口可能被关掉（用户点了取消 / 按了 Esc），
/// 回调必须能发现「目标已经不在了」。QPointer 只认 QObject，所以这里必须是。
class LogUploadService : public QObject {
    Q_OBJECT

public:
    /// @param api  已 setBaseUrl 的客户端（**不接管所有权**，由调用方持有）。
    ///             通常由对话框 new 出来、parent 设成对话框。
    /// @param parent QObject 父（一般传对话框，生命周期自动跟随）。
    LogUploadService(kc::net::ApiClient* api, QObject* parent = nullptr);
    ~LogUploadService() override;

    LogUploadService(const LogUploadService&) = delete;
    LogUploadService& operator=(const LogUploadService&) = delete;

    /// 上传（异步）。plan 是 collectAndPlan() 的结果，note 是用户备注。
    ///
    /// 流程：① 本地有 token 吗 → 没有直接 NotLoggedIn（不白跑一趟网络）
    ///       ② 需要时握手（拿签名会话）
    ///       ③ POST /api/v2/client/logs
    ///       ④ 分类结果
    ///
    /// done 保证**恰好调用一次**，且在 UI 线程。
    /// 🔴 调用前请先 setAuthToken（见 LogUploadDialog::submit）。
    void upload(const LogUploadPlan& plan, const QString& note, LogUploadCallback done);

    /// 正在上传中（防重复提交：按钮 + 回车可能连点两下）。
    bool busy() const { return m_busy; }

    /// 把失败响应翻译成分类（公开给单测钉口径）。
    /// transportError 是 ApiClient 在拿不到 HTTP 状态码时给的传输层原因，可为空。
    static LogUploadResult classifyFailure(int httpStatus, const QString& code,
                                           const QString& serverMessage,
                                           const QString& transportError);

    /// 服务端文件名规则 ^[\w.-]{1,64}$ 的本地等价实现。
    /// \w 在服务端（JS）是 [A-Za-z0-9_]，**不含**中文 —— 我们的日志名是
    /// session-YYYYMMDD.log，天然合规；这道校验是为了防止将来换命名时静默 400。
    static bool isValidFileName(const QString& name);

private:
    void postNow(const LogUploadPlan& plan, const QString& note, LogUploadCallback done,
                 bool retried);

    kc::net::ApiClient* m_api = nullptr;   ///< 不持有所有权
    bool m_busy = false;
};

} // namespace kc::diag
