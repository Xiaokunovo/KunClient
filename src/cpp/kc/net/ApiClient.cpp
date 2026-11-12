#include "kc/net/ApiClient.h"

#include "kc/net/ChunkedDownloader.h"
#include "kc/security/AesGcm.h"
#include "kc/security/Sha256.h"
#include "kc/version.h"

#include <QDateTime>
#include <QFile>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMetaObject>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QNetworkRequest>
#include <QRandomGenerator>
#include <QUrl>

#include <functional>
#include <thread>

namespace kc::net {

namespace {

/// 生成一次性 nonce（服务端记 usedNonces 防重放，所以必须每次不同）。
/// 16 字节随机 → hex。QRandomGenerator::global() 是线程安全的。
QString makeNonce()
{
    QByteArray raw(16, Qt::Uninitialized);
    for (int i = 0; i < raw.size(); ++i) {
        raw[i] = static_cast<char>(QRandomGenerator::global()->bounded(256));
    }
    return QString::fromLatin1(raw.toHex());
}

QString sha256Hex(const QByteArray& data)
{
    return QString::fromLatin1(kc::crypto::sha256(data).toHex());
}

/// 把 Qt 的网络错误翻成中文（见 ApiClient.h 的 friendlyNetworkError 注释）。
/// 只覆盖现实中真的会遇到的几类；其余一律走「网络异常」兜底，绝不把英文原串甩给用户。
QString friendlyNetworkErrorText(QNetworkReply* reply)
{
    if (!reply) return QStringLiteral("网络异常，请稍后重试");

    const QNetworkReply::NetworkError code = reply->error();
    switch (code) {
    case QNetworkReply::NoError:
        return {};
    // ── 连接被对端/中间设备关掉：Qt 对这三类都只给英文 "Connection closed" 之类 ──
    case QNetworkReply::RemoteHostClosedError:
        return QStringLiteral("连接被服务器或网络设备中断，请检查网络后重试");
    case QNetworkReply::ConnectionRefusedError:
        return QStringLiteral("服务器拒绝连接，请稍后重试");
    case QNetworkReply::HostNotFoundError:
        return QStringLiteral("找不到服务器，请检查网络连接");
    // ── 超时 ────────────────────────────────────────────────────────────────
    case QNetworkReply::TimeoutError:
        return QStringLiteral("连接服务器超时，请检查网络后重试");
    case QNetworkReply::TemporaryNetworkFailureError:
    case QNetworkReply::NetworkSessionFailedError:
        return QStringLiteral("网络暂时不可用，请检查网络后重试");
    // ── TLS：静态包若漏了 TLS 后端插件，所有 HTTPS 都会走到这里 ──────────────
    case QNetworkReply::SslHandshakeFailedError:
        return QStringLiteral("安全连接（HTTPS）建立失败，请检查系统时间是否正确，或稍后重试");
    // ── 代理 ────────────────────────────────────────────────────────────────
    case QNetworkReply::ProxyConnectionClosedError:
    case QNetworkReply::ProxyConnectionRefusedError:
    case QNetworkReply::ProxyNotFoundError:
    case QNetworkReply::ProxyTimeoutError:
    case QNetworkReply::ProxyAuthenticationRequiredError:
        return QStringLiteral("代理服务器不可用，请检查系统代理设置");
    // ── HTTP 层（4xx/5xx 时 error() 也是非 NoError）──────────────────────────
    case QNetworkReply::ProtocolInvalidOperationError:
    case QNetworkReply::ProtocolUnknownError:
    case QNetworkReply::ProtocolFailure:
        return QStringLiteral("服务器返回了无法识别的响应，请稍后重试");
    default:
        break;
    }

    // 兜底：**不拼接 errorString() 的英文原文**。
    // 用户看到 "Connection closed" / "Error transferring ..." 这类英文只会一脸茫然，
    // 也无法据此做任何判断（这正是这次用户报障里最扎眼的部分）。
    // 要保留可诊断性，就给出错误码数字 —— 同一条信息，但不需要读英文。
    return QStringLiteral("网络异常（错误码 %1），请检查网络后重试")
        .arg(static_cast<int>(code));
}

/// 把服务端返回的 JSON 错误体转成给人看的中文。
/// 服务端错误体形如 { success:false, code:"SIG_EXPIRED", message:"..." }。
void fillErrorFromBody(ApiResult& r)
{
    const QJsonDocument doc = QJsonDocument::fromJson(r.body);
    if (!doc.isObject()) return;
    const QJsonObject o = doc.object();
    const QString msg = o.value(QStringLiteral("message")).toString();
    const QString code = o.value(QStringLiteral("code")).toString();
    if (!code.isEmpty()) r.errorCode = code;
    if (!msg.isEmpty()) r.error = msg;
}

} // namespace

ApiClient::ApiClient(QObject* parent) : QObject(parent)
{
    m_nam = new QNetworkAccessManager(this);
}

ApiClient::~ApiClient()
{
    // secret 只存在内存里，析构时主动擦一遍（避免残留在堆页里被 dump 到）。
    m_secret.fill('\0');
}

void ApiClient::setBaseUrl(const QString& base)
{
    m_base = base;
    while (m_base.endsWith(QLatin1Char('/'))) m_base.chop(1);
}

qint64 ApiClient::correctedNowMs() const
{
    return QDateTime::currentMSecsSinceEpoch() + m_serverSkewMs;
}

void ApiClient::signRequest(QNetworkRequest& req, const QByteArray& method,
                            const QString& path, const QByteArray& body)
{
    if (!signedIn()) return;

    const QString ts = QString::number(correctedNowMs());
    const QString nonce = makeNonce();
    // 🔴 签名串的分隔符是 \n，顺序固定：ts / nonce / METHOD / path / bodyHash。
    //    与 server.js 的 sigGuard 逐字对应，改任何一处都要两边同时改。
    const QString toSign = ts + QLatin1Char('\n') + nonce + QLatin1Char('\n')
                           + QString::fromLatin1(method) + QLatin1Char('\n')
                           + path + QLatin1Char('\n') + sha256Hex(body);
    const QByteArray mac = kc::crypto::hmacSha256(m_secret, toSign.toUtf8());

    // 🔴 头名必须是 X-Sig-*，不是 X-KC-*（2026-11-02 修）。
    //    服务端 sigGuard 读的是 req.headers['x-sig-sid'|'x-sig-ts'|'x-sig-nonce'|'x-sig']，
    //    C# 参考 RequestSigner.cs 也是 X-Sig-*。这一层写错**不会报签名无效**，
    //    而是服务端根本看不到头 → 直接 SIG_REQUIRED「客户端版本过旧」，
    //    排查时极容易被误导成「版本闸门」问题。已用 curl 实测两套头名对照确认。
    req.setRawHeader("X-Sig-Sid", m_sid.toUtf8());
    req.setRawHeader("X-Sig-Ts", ts.toUtf8());
    req.setRawHeader("X-Sig-Nonce", nonce.toUtf8());
    req.setRawHeader("X-Sig", mac.toBase64());
}

void ApiClient::handshake(std::function<void(bool, const QString&)> done)
{
    if (m_base.isEmpty()) {
        done(false, QStringLiteral("服务器地址为空"));
        return;
    }

    const qint64 localSentMs = QDateTime::currentMSecsSinceEpoch();
    QNetworkRequest req(QUrl(m_base + QStringLiteral("/api/v2/client/handshake")));
    req.setHeader(QNetworkRequest::ContentTypeHeader, QStringLiteral("application/json"));
    applyCommonHeaders(req);
    // 握手是公开端点，**不需要**签名（服务端把它放在 SIG_REQUIRED_PATHS 之外）。
    QNetworkReply* reply = m_nam->post(req, QByteArray("{}"));

    connect(reply, &QNetworkReply::finished, this, [this, reply, done, localSentMs] {
        reply->deleteLater();
        const QByteArray body = reply->readAll();

        if (reply->error() != QNetworkReply::NoError) {
            // 429 = 握手限流（30 次/小时/IP），这条要单独说明，
            // 否则用户只会看到「连接失败」然后反复重试。
            const int status = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
            const QString why = (status == 429)
                                    ? QStringLiteral("请求太频繁，请稍后再试")
                                    : friendlyNetworkErrorText(reply);
            done(false, why);
            return;
        }

        const QJsonDocument doc = QJsonDocument::fromJson(body);
        if (!doc.isObject()) {
            done(false, QStringLiteral("服务器返回格式异常"));
            return;
        }
        const QJsonObject root = doc.object();
        if (!root.value(QStringLiteral("success")).toBool()) {
            done(false, root.value(QStringLiteral("message"))
                            .toString(QStringLiteral("握手失败")));
            return;
        }
        const QJsonObject data = root.value(QStringLiteral("data")).toObject();
        m_sid = data.value(QStringLiteral("sid")).toString();
        m_secret = data.value(QStringLiteral("secret")).toString().toUtf8();

        // ── 报文体加密能力协商 + 子密钥派生 ──────────────────────────────
        // 服务端只有启用加密时才下发 enc 字段；没有它（旧服务端）就保持明文，
        // 这样新客户端可以对旧/新服务端双兼容。派生口径必须与 server.js
        // apiEncKeysOf 逐字一致：HKDF-SHA256(hex(secret), salt=sid, info=...)。
        m_encAvailable = false;
        m_encKeyC2S.clear();
        m_encKeyS2C.clear();
        const QJsonObject enc = data.value(QStringLiteral("enc")).toObject();
        if (enc.value(QStringLiteral("alg")).toString() == QLatin1String("A256GCM")) {
            const QByteArray ikm = QByteArray::fromHex(m_secret);
            if (ikm.size() == 32) {
                m_encKeyC2S = kc::crypto::hkdfSha256(
                    ikm, m_sid.toUtf8(), QByteArrayLiteral("kunclient-enc-v1/c2s"), 32);
                m_encKeyS2C = kc::crypto::hkdfSha256(
                    ikm, m_sid.toUtf8(), QByteArrayLiteral("kunclient-enc-v1/s2c"), 32);
                m_encAvailable = m_encKeyC2S.size() == 32 && m_encKeyS2C.size() == 32;
            }
            if (!m_encAvailable) {
                done(false, QStringLiteral("服务器加密会话初始化失败"));
                return;
            }
        }

        const qint64 expiresIn = static_cast<qint64>(
            data.value(QStringLiteral("expiresIn")).toDouble());
        const qint64 serverTime = static_cast<qint64>(
            data.value(QStringLiteral("serverTime")).toDouble());

        // 🔴 时钟偏差校正：服务端只接受 ±窗口内的时间戳，本机时钟不准会直接
        //    401 SIG_EXPIRED。这里用「服务端时间 - 本机时间」的差值，之后每次
        //    签名都用校正后的时间。用「发送时刻」而不是「收到时刻」估本机时间，
        //    把往返延迟的一半误差也算进去了。
        if (serverTime > 0) m_serverSkewMs = serverTime - localSentMs;
        m_secretExpiresAtMs = correctedNowMs() + expiresIn * 1000;

        if (m_sid.isEmpty() || m_secret.isEmpty()) {
            done(false, QStringLiteral("服务器未下发签名会话"));
            return;
        }
        done(true, QString());
    });
}

void ApiClient::setAuthToken(const QString& authorizationHeaderValue)
{
    // 只存整串（含 "Bearer "），不做任何拼接 —— 调用方传的就是
    // AuthSession::authorizationHeader() 的返回值，两处口径必须一致。
    m_authHeader = authorizationHeaderValue.trimmed();
}

void ApiClient::applyAuthHeader(QNetworkRequest& req) const
{
    // 🔴 为什么单独抽一个函数而不是塞进 signRequest()：
    //    signRequest() 在 !signedIn() 时**开头就 return** —— 那时 token 反而更需要带上
    //    （比如「会话过期了但用户还登录着，要拿 401 的 code 走重新握手」）。
    //    两件事分开，谁也不会被谁短路掉。
    if (!m_authHeader.isEmpty())
        req.setRawHeader("Authorization", m_authHeader.toUtf8());
}

void ApiClient::applyCommonHeaders(QNetworkRequest& req) const
{
    // UA：服务端版本闸门 / download_guard / CF 机器人规则都看它（见头文件注释）。
    // 用 kUserAgent 而不是现场拼串：set-version.js 只改 version.h 一处。
    req.setRawHeader("User-Agent", QByteArray(kc::kUserAgent));

    // 传输超时 30s：按「无任何传输」计，不会误杀正常的大文件下载。
    // 已有调用点（如整包下载）如果确实需要更长，自己在构造请求后覆盖本属性。
    req.setTransferTimeout(30 * 1000);
}

bool ApiClient::sealRequestBody(const QByteArray& plaintext, QByteArray* wireBody,
                                QString* error) const
{
    if (!wireBody) {
        if (error) *error = QStringLiteral("请求加密失败：输出参数为空");
        return false;
    }

    // 12 字节随机 IV：每条报文独立生成，绝不复用（GCM 的硬性要求）。
    QByteArray iv;
    const quint64 hi = QRandomGenerator::system()->generate64();
    const quint64 lo = QRandomGenerator::system()->generate64();
    iv.append(reinterpret_cast<const char*>(&hi), sizeof(hi));
    iv.append(reinterpret_cast<const char*>(&lo), 4);

    QByteArray sealed;
    if (!kc::crypto::aesGcmEncrypt(m_encKeyC2S, iv, plaintext,
                                   QByteArrayLiteral("KunClient-ENC-v1"), &sealed, error)) {
        return false;
    }

    QJsonObject envelope;
    envelope.insert(QStringLiteral("enc"), QStringLiteral("A256GCM"));
    envelope.insert(QStringLiteral("v"), 1);
    envelope.insert(QStringLiteral("iv"), QString::fromLatin1(iv.toBase64()));
    envelope.insert(QStringLiteral("data"), QString::fromLatin1(sealed.toBase64()));
    *wireBody = QJsonDocument(envelope).toJson(QJsonDocument::Compact);
    return true;
}

bool ApiClient::openResponseBody(const QByteArray& raw, QByteArray* plaintext,
                                 QString* error) const
{
    if (!plaintext) return false;
    *plaintext = raw;
    if (!encryptionActive()) return true;

    // 明文 JSON / HTML / 二进制响应不含 enc 字段，原样返回；只有服务端明确
    // 回了 GCM 信封才解密。这样错误页、公开接口和旧服务端都不受影响。
    QJsonParseError parseError{};
    const QJsonDocument doc = QJsonDocument::fromJson(raw, &parseError);
    if (parseError.error != QJsonParseError::NoError || !doc.isObject()) return true;
    const QJsonObject envelope = doc.object();
    if (envelope.value(QStringLiteral("enc")).toString() != QLatin1String("A256GCM"))
        return true;

    const QByteArray iv = QByteArray::fromBase64(
        envelope.value(QStringLiteral("iv")).toString().toLatin1());
    const QByteArray data = QByteArray::fromBase64(
        envelope.value(QStringLiteral("data")).toString().toLatin1());
    if (iv.size() != 12 || data.size() < 16) {
        if (error) *error = QStringLiteral("服务器响应格式异常，请重新连接后重试");
        return false;
    }

    QByteArray decoded;
    QString why;
    if (!kc::crypto::aesGcmDecrypt(m_encKeyS2C, iv, data,
                                   QByteArrayLiteral("KunClient-ENC-v1"), &decoded, &why)) {
        // 不把 CNG 内部状态抛给用户；重新握手通常能解决（会话密钥/时钟问题）。
        if (error) *error = QStringLiteral("响应解密失败，请重新连接后重试");
        return false;
    }
    *plaintext = decoded;
    return true;
}

QString ApiClient::friendlyNetworkError(QNetworkReply* reply)
{
    return friendlyNetworkErrorText(reply);
}

bool ApiClient::isTransientNetworkError(QNetworkReply* reply)
{
    if (!reply) return false;
    switch (reply->error()) {
    case QNetworkReply::RemoteHostClosedError:
    case QNetworkReply::ConnectionRefusedError:
    case QNetworkReply::TimeoutError:
    case QNetworkReply::TemporaryNetworkFailureError:
    case QNetworkReply::NetworkSessionFailedError:
    case QNetworkReply::ProxyConnectionClosedError:
    case QNetworkReply::ProxyConnectionRefusedError:
    case QNetworkReply::ProxyTimeoutError:
        return true;
    case QNetworkReply::ProtocolInvalidOperationError:
    case QNetworkReply::ProtocolUnknownError:
    case QNetworkReply::ProtocolFailure:
        // HTTP/2 连接被对端 RST / GOAWAY 时 Qt 会归到 ProtocolFailure，
        // 这跟「服务端真的回了 4xx」是两回事，属于典型的重试可用场景。
        return reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).isNull();
    default:
        return false;
    }
}

void ApiClient::get(const QString& path, std::function<void(const ApiResult&)> done)
{
    QNetworkRequest req(QUrl(m_base + path));
    applyCommonHeaders(req);
    // GET 没有请求体；X-Enc 只是告诉服务端「响应请用 GCM 信封」。
    if (encryptionActive()) {
        req.setRawHeader("X-Enc", "A256GCM");
        req.setRawHeader("X-Enc-V", "1");
    }
    signRequest(req, "GET", path, QByteArray());
    applyAuthHeader(req);

    QNetworkReply* reply = m_nam->get(req);
    connect(reply, &QNetworkReply::finished, this, [this, reply, done] {
        reply->deleteLater();
        ApiResult r;
        r.httpStatus = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        const QByteArray raw = reply->readAll();
        QString decodeError;
        if (!openResponseBody(raw, &r.body, &decodeError)) {
            r.ok = false;
            r.error = decodeError;
            done(r);
            return;
        }
        r.ok = (reply->error() == QNetworkReply::NoError) && r.httpStatus >= 200
               && r.httpStatus < 300;
        if (!r.ok) {
            fillErrorFromBody(r);
            if (r.error.isEmpty()) r.error = friendlyNetworkErrorText(reply);
        }
        done(r);
    });
}

void ApiClient::post(const QString& path, const QByteArray& jsonBody,
                     std::function<void(const ApiResult&)> done)
{
    QNetworkRequest req(QUrl(m_base + path));
    req.setHeader(QNetworkRequest::ContentTypeHeader, QStringLiteral("application/json"));
    applyCommonHeaders(req);

    // 🔴 加密必须在签名之前：服务端 sigGuard 对**收到的原始报文**算 sha256，
    //    所以签名覆盖的是密文信封，而不是明文 JSON。
    QByteArray wireBody = jsonBody;
    if (encryptionActive()) {
        QString sealError;
        if (!sealRequestBody(jsonBody, &wireBody, &sealError)) {
            ApiResult r;
            r.error = sealError.isEmpty()
                          ? QStringLiteral("请求加密失败，请稍后重试")
                          : sealError;
            done(r);
            return;
        }
        req.setRawHeader("X-Enc", "A256GCM");
        req.setRawHeader("X-Enc-V", "1");
    }
    signRequest(req, "POST", path, wireBody);
    applyAuthHeader(req);

    QNetworkReply* reply = m_nam->post(req, wireBody);
    connect(reply, &QNetworkReply::finished, this, [this, reply, done] {
        reply->deleteLater();
        ApiResult r;
        r.httpStatus = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        const QByteArray raw = reply->readAll();
        QString decodeError;
        if (!openResponseBody(raw, &r.body, &decodeError)) {
            r.ok = false;
            r.error = decodeError;
            done(r);
            return;
        }
        r.ok = (reply->error() == QNetworkReply::NoError) && r.httpStatus >= 200
               && r.httpStatus < 300;
        if (!r.ok) {
            fillErrorFromBody(r);
            if (r.error.isEmpty()) r.error = friendlyNetworkErrorText(reply);
        }
        done(r);
    });
}

void ApiClient::download(const QString& url, const QString& localPath,
                         std::function<void(qint64, qint64)> progress,
                         std::function<void(const ApiResult&)> done)
{
    // 站内相对路径（/assets/x.exe）要补全成绝对地址。
    const QString abs = url.startsWith(QLatin1String("http"))
                            ? url
                            : m_base + (url.startsWith(QLatin1Char('/')) ? url : (QLatin1Char('/') + url));

    QNetworkRequest req{QUrl(abs)};
    // 下载**不签名**（票据在 query 里，是另一套鉴权）。
    // 但 UA 一定要带：服务端 download_guard 收紧到 strict 后，没有
    // `KunClient/` UA 的请求会被 403，表现为「更新下载失败」。
    applyCommonHeaders(req);
    // 整包下载动辄几十 MB，30s 无传输超时偏紧（弱网首包慢），单独放宽到 120s。
    req.setTransferTimeout(120 * 1000);
    req.setAttribute(QNetworkRequest::RedirectPolicyAttribute,
                     QNetworkRequest::NoLessSafeRedirectPolicy);

    QNetworkReply* reply = m_nam->get(req);
    QFile* out = new QFile(localPath);
    if (!out->open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        const QString why = out->errorString();
        delete out;
        reply->abort();
        reply->deleteLater();
        ApiResult r;
        r.error = QStringLiteral("无法写入文件：%1").arg(why);
        done(r);
        return;
    }

    connect(reply, &QNetworkReply::readyRead, this, [reply, out] {
        out->write(reply->readAll());
    });
    connect(reply, &QNetworkReply::downloadProgress, this, [progress](qint64 got, qint64 total) {
        if (progress) progress(got, total);
    });
    connect(reply, &QNetworkReply::finished, this, [reply, out, done] {
        out->write(reply->readAll());
        out->flush();
        out->close();
        const QString ioError = out->errorString();
        const bool ioOk = (out->error() == QFile::NoError);
        delete out;
        reply->deleteLater();

        ApiResult r;
        r.httpStatus = reply->attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt();
        r.ok = (reply->error() == QNetworkReply::NoError) && r.httpStatus >= 200
               && r.httpStatus < 300 && ioOk;
        if (!r.ok) {
            r.error = ioOk ? friendlyNetworkErrorText(reply)
                           : QStringLiteral("写入失败：%1").arg(ioError);
        }
        done(r);
    });
}

void ApiClient::downloadChunked(const QString& url, const QString& localPath,
                               std::function<void(qint64 received, qint64 total)> progress,
                               std::function<void(const ApiResult&)> done)
{
    // 站内相对路径（/assets/x.exe）补全成绝对地址。
    const QString abs = url.startsWith(QLatin1String("http"))
                           ? url
                           : m_base + (url.startsWith(QLatin1Char('/')) ? url : (QLatin1Char('/') + url));

    // 🔴 ChunkedDownloader 是阻塞式，必须离开 UI 线程跑；progress/done 都要投回
    //    UI 线程（this 属于 UI 线程，invokeMethod 即投到它）。🔴 重点：progress 不能
    //    直接让 ChunkedDownloader 在 worker 线程里回调页面 lambda（那样会碰 UI 控件），
    //    必须包一层 Queued 投递。
    std::thread worker([this, abs, localPath, progress, done] {
        const QByteArray ua = QByteArray("KunClient/") + kc::kVersionString;
        const auto r = kc::net::ChunkedDownloader::download(
            abs, localPath, /*parallel=*/8, /*minChunkBytes=*/1 << 20, ua,
            [this, progress](qint64 received, qint64 total) {
                if (progress) {
                    QMetaObject::invokeMethod(this, [progress, received, total] {
                        progress(received, total);
                    }, Qt::QueuedConnection);
                }
            },
            /*cancelled=*/nullptr);

        ApiResult result;
        result.ok = r.ok;
        result.httpStatus = r.ok ? 200 : 0;
        if (!r.ok) result.error = r.error;

        // 失败要清掉半成品，和 download() 行为对齐。
        if (!r.ok) QFile::remove(localPath);

        QMetaObject::invokeMethod(this, [progress, done, result] {
            if (progress) progress(result.ok ? -1 : 0, -1);
            done(result);
        }, Qt::QueuedConnection);
    });
    worker.detach();
}

} // namespace kc::net
