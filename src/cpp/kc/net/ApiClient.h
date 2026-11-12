#pragma once

// ─────────────────────────────────────────────────────────────────────────────
//  ApiClient —— v2 接口客户端（握手 + HMAC 签名 + 统一错误口径）
//
//  为什么要有这一层：自动更新 / 联网功能都需要「带签名的请求」，而签名协议
//  有 5 个容易写错的细节，散在各处一定会漂。集中在这里一次写对。
//
//  ── 协议（与服务端 _archive/server/server.js 的 sigGuard 逐字对应）──
//    ① POST /api/v2/client/handshake
//       → { sid, secret, expiresIn, serverTime }
//       secret 只在内存里，**不落盘**（它是本次会话的签名密钥）。
//    ② 每个请求带四个头：
//         X-Sig-Sid   : sid
//         X-Sig-Ts    : 毫秒时间戳
//         X-Sig-Nonce : 一次性随机串（服务端记 usedNonces，重放直接 401）
//         X-Sig       : base64(HMAC-SHA256(secret,
//                           ts + "\n" + nonce + "\n" + METHOD + "\n" + path + "\n" + bodyHash))
//       🔴 头名必须与服务端 sigGuard 读的 'x-sig-*' 一致（C# RequestSigner 同）。
//          写错不会报「签名无效」，而是服务端看不到头 → SIG_REQUIRED，
//          看起来像版本闸门问题（2026-11-02 实测踩到并修正）。
//       其中 bodyHash = sha256hex(rawBody)，无 body 时是空串的 sha256。
//    ③ 时间戳窗口：服务端允许 ±SIG_TS_WINDOW（默认 5 分钟）。本机时钟不准会
//       直接 401 SIG_EXPIRED —— 所以握手时记下 serverTime 与本机时间的差，
//       之后发请求用「校正后的时间戳」。这是很多人踩过的坑.
//
//  🔴 密钥不落盘、不写日志。secret 只存在对象内存里，析构即失效.
// ─────────────────────────────────────────────────────────────────────────────

#include <QByteArray>
#include <QObject>
#include <QString>

#include <functional>

class QNetworkAccessManager;
class QNetworkReply;
class QNetworkRequest;

namespace kc::net {

// ⭐ ApiResult：一次请求的结果
struct ApiResult {
    bool ok = false;
    int httpStatus = 0;
    QByteArray body;      ///< 原始响应体（JSON 由调用方解析）
    QString error;        ///< 失败原因（中文，可直接展示）
    QString errorCode;    ///< 服务端 code 字段（SIG_EXPIRED / BANNED 等），可能为空
};

// ─────────────────────────────────────────────────────────────────────────────
//  ApiClient：v2 客户端
// ─────────────────────────────────────────────────────────────────────────────

class ApiClient : public QObject {
    Q_OBJECT

public:
    // ⭐ 协议模式。kOld=沿用原有 v2 协议，kNew=启用带体加密的新协议。
    enum class ApiMode {
        kOld,   ///< 兼容原有 v2 协议
        kNew    ///< 新协议
    };
    Q_ENUM(ApiMode)

    explicit ApiClient(QObject* parent = nullptr);
    ~ApiClient() override;

    /// 服务端根地址，如 "https://kunawa.cn"（不带尾斜杠）。
    void setBaseUrl(const QString& base);
    QString baseUrl() const { return m_base; }

    /// 是否已完成握手且 secret 未过期。
    bool signedIn() const { return !m_sid.isEmpty() && !m_secret.isEmpty(); }

    /// 兼容旧调用：会话是否仍可用。
    bool hasFreshSession() const { return signedIn(); }

    /// 返回当前使用的协议模式。
    ApiMode apiMode() const { return m_apiMode; }

    /// 切换协议模式。默认沿用旧协议（kOld）。
    /// 若改为 kNew，请确保服务端已同步实现新协议（/api/new/ 路径、体加密等）。
    void setApiMode(ApiMode mode) { m_apiMode = mode; }

    /// 是否允许报文体加密（默认开启）。
    /// 握手响应里没有 enc 字段（旧服务端）时会自动退回明文，无需调用方处理。
    void setEncryptionEnabled(bool enabled) { m_encEnabled = enabled; }
    bool encryptionEnabled() const { return m_encEnabled; }

    /// 当前会话是否已成功派生 AES-256-GCM 双向密钥。
    bool sessionEncryptionReady() const
    {
        return m_encAvailable && m_encKeyC2S.size() == 32 && m_encKeyS2C.size() == 32;
    }

    /// 本请求是否会带 X-Enc / 加密请求体。
    bool encryptionActive() const { return m_encEnabled && sessionEncryptionReady(); }

    /// 登录态（Bearer token）。传 AuthSession::authorizationHeader() 的整串
    /// （含 "Bearer " 前缀）；传空串 = 清除。
    ///
    /// 为什么需要它：服务端有**两道独立守卫** ──
    ///   · sigGuard（X-Sig-*）：证明「这是可信客户端」；
    ///   · authMiddleware（Authorization: Bearer）：证明「这是哪个用户」。
    /// 需要登录的端点（日志上传 / 反馈 / 环境上报 / profile）两道都要过。
    /// 以前只有签名，没有 token，等于只有「客户端身份」没有「用户身份」。
    ///
    /// 🔴 这是**内存态**：不落盘、不写日志。落盘由 AuthSession 负责。
    void setAuthToken(const QString& authorizationHeaderValue);
    QString authToken() const { return m_authHeader; }

    /// 握手（拿 sid + secret）。失败时 error 说明原因。
    /// 回调在 UI 线程执行。
    void handshake(std::function<void(bool ok, const QString& error)> done);
    /// 兼容重载：force 参数当前由底层会话策略处理，保留签名以兼容调用方。
    void handshake(std::function<void(bool ok, const QString& error)> done, bool /*force*/) { handshake(std::move(done)); }

    /// 发一个 GET 请求（自动签名）。
    void get(const QString& path, std::function<void(const ApiResult&)> done);

    /// 发一个 POST 请求（自动签名；body 参与 bodyHash）。
    void post(const QString& path, const QByteArray& jsonBody,
              std::function<void(const ApiResult&)> done);

    /// 下载一个文件到本地（带票据时拼 ?t=...）。
    /// progress 回调：(已收字节, 总字节)；总字节未知时为 -1。
    /// 返回的 ApiResult.body 为空，成败看 ok / error。
    void download(const QString& url, const QString& localPath,
                  std::function<void(qint64 received, qint64 total)> progress,
                  std::function<void(const ApiResult&)> done);

    /// 与 download() 同签名，但走 ChunkedDownloader（HTTP/1.1 + 多段并发 Range），
    /// 适合大文件（驱动 / 安装包，几 MB～几十 MB）。🔴 内部仍是阻塞下载，只是
    /// 搬到 worker 线程跑，progress/done 都**回到 UI 线程**回调，页面无需改线程模型。
    void downloadChunked(const QString& url, const QString& localPath,
                         std::function<void(qint64 received, qint64 total)> progress,
                         std::function<void(const ApiResult&)> done);

private:
    // ⭐ 新旧协议模式：kOld=沿用原有 v2 协议，kNew=启用带体加密的新协议
    ApiMode m_apiMode = ApiMode::kOld;

    /// 组装签名头。path 必须是「参与签名的那一段」（与服务器 req.path 同口径：
    /// 含 query 的完整 path）。
    void signRequest(QNetworkRequest& req, const QByteArray& method,
                     const QString& path, const QByteArray& body);

    /// 用握手得到的 serverTime 偏差校正本机时间戳。
    qint64 correctedNowMs() const;

    /// 把 Authorization 头注入请求（有 token 时才加）。
    /// 与 signRequest() 分开：签名可能因未握手而跳过，但 token 该带还是要带。
    void applyAuthHeader(QNetworkRequest& req) const;

    /// 每个请求都要带上的公共头：User-Agent + 传输超时。
    ///
    /// 🔴 UA 不是可选项。服务端 `clientVersionGate` 靠 `KunClient/<ver>` 认客户端，
    ///    `download_guard` 与 Cloudflare 侧的机器人规则也会看它。以前四个发请求的
    ///    函数（handshake/get/post/download）**一个都没设 UA**，于是请求在网上是
    ///    「无 UA 的裸请求」—— 被中间设备/网关掐掉时 Qt 只给一句 RemoteHostClosed，
    ///    表现出来就是登录框里跳出英文 "Connection closed"。
    ///
    /// 🔴 传输超时同样不是可选项。没有它，一条半开连接会让 reply 永不结束：
    ///    登录框只能靠 30s 看门狗解锁，而且解锁后状态是「超时」而不是真实原因。
    ///    这里按「无传输间隔」计，正常大文件下载不受影响；需要更长的调用点自己覆盖。
    void applyCommonHeaders(QNetworkRequest& req) const;

    /// 把明文 JSON 封成 AES-256-GCM 信封（与服务端 apiEncGuard 同协议）。
    /// 失败时返回 false，error 为中文原因。
    bool sealRequestBody(const QByteArray& plaintext, QByteArray* wireBody,
                         QString* error) const;

    /// 响应体是 GCM 信封时解密；明文 JSON / HTML / 二进制原样返回。
    /// 认证失败返回 false（绝不把半截明文交给调用方）。
    bool openResponseBody(const QByteArray& raw, QByteArray* plaintext,
                          QString* error) const;

    /// 把 Qt 的网络错误翻成能给用户看的中文。
    /// 为什么必须翻：QNetworkReply::errorString() 是英文的（"Connection closed" /
    /// "Error transferring ... - server replied: ..."），直接塞进登录框等于把
    /// 内部实现细节丢给用户，而且他们完全无法据此判断该怎么办。
    static QString friendlyNetworkError(QNetworkReply* reply);

    /// 这类错误是「过一会儿再试可能就好了」的：对端关连接 / 临时网络故障 / 超时。
    static bool isTransientNetworkError(QNetworkReply* reply);

    QNetworkAccessManager* m_nam = nullptr;
    QString m_base;
    QString m_sid;
    QByteArray m_secret;
    qint64 m_serverSkewMs = 0;   ///< 服务端时间 - 本机时间
    qint64 m_secretExpiresAtMs = 0;
    QString m_authHeader;        ///< "Bearer <token>"；空 = 不带 Authorization

    // ── 报文体加密（AES-256-GCM）─────────────────────────────────────────
    bool m_encEnabled = true;    ///< 本地开关；服务端未宣告能力时自动退回明文
    bool m_encAvailable = false; ///< 本次握手服务端是否宣告 A256GCM
    QByteArray m_encKeyC2S;      ///< 请求方向子密钥（客户端 → 服务端）
    QByteArray m_encKeyS2C;      ///< 响应方向子密钥（服务端 → 客户端）
};

} // namespace kc::net